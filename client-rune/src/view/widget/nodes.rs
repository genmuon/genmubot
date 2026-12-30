//! The 29 parts of docs/widgets.md, drawn with the workbench's own components. A part has no
//! colour, size or spacing of its own; only `draw`'s shapes carry colours.
use super::super::badge::{Tone, badge};
use super::super::{connector_widget as cw, island_dock, list_row as lr, panels};
use super::*;
use crate::theme::{self as T, radius as R};
use rune::{Align, Cursor, LineCap, Phase, Shape, SurfaceFit, TextEdit, TextStyle, canvas};
use std::cell::OnceCell;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

const SELECT_PREFIX: &str = "widget-select:";
const GAP: f32 = 8.0;
const SIDE: f32 = 14.0;
const CHART: f32 = 64.0;
const DRAWN: f32 = 360.0;
const BAR_GAP: f32 = 4.0;
const MAX_BARS: usize = 64;
const MAX_LINE_POINTS: usize = 512;
const DRAW_CACHE_CAP: usize = 64;
const LEGEND: [&str; 4] = ["accent", "success", "warning", "danger"];
const FIELD_KINDS: &[&str] = &[
    "input", "select", "filter", "stat", "toggle", "check", "slider", "details", "line", "bars",
    "ring", "progress", "steps", "row", "pairs",
];

thread_local! {
    static REPLY_TREES: RefCell<HashMap<String, Arc<Value>>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy)]
struct Cx<'a> {
    s: &'a State,
    k: &'a Kit,
    id: &'a str,
    reply: Option<(&'a Arc<Value>, &'a str)>,
    shared_caption: f32,
    card_facts: answers::CardFacts,
    connector_kind: Option<&'static str>,
    read_only: bool,
    pane: bool,
    handle: Option<&'a El>,
    card: Option<&'a Value>,
    room: f32,
    in_row: bool,
    /// Figures around it are pressed, so each stands on a key of its own.
    keys: bool,
    rows: Option<RowFit>,
}

/// What the rows of one list share, so their columns line up and they fold together.
#[derive(Clone, Copy, Default)]
struct RowFit {
    value: f32,
    /// The width of the text or badge rows end with.
    end: f32,
    /// Whether a figure keeps the place of an end its own row lacks.
    hold: bool,
    under: bool,
}

impl<'a> Cx<'a> {
    fn base(s: &'a State, k: &'a Kit, id: &'a str, room: f32) -> Self {
        Self {
            s,
            k,
            id,
            room,
            reply: None,
            shared_caption: 0.0,
            card_facts: answers::CardFacts::default(),
            connector_kind: None,
            read_only: false,
            pane: false,
            handle: None,
            card: None,
            in_row: false,
            keys: false,
            rows: None,
        }
    }
    fn widget(s: &'a State, k: &'a Kit, id: &'a str, room: f32, card: Option<&'a Value>) -> Self {
        let item = (!id.is_empty()).then(|| island(s, id)).flatten();
        Self {
            connector_kind: item.and_then(cw::kind),
            read_only: item.is_some_and(cw::read_only),
            card,
            ..Self::base(s, k, id, room)
        }
    }
    fn is_reply(&self) -> bool {
        self.reply.is_some()
    }
    /// What a group of parts stands on: a card, or a tinted block when a bubble is around it.
    fn block(&self) -> El {
        if self.in_bubble() {
            T::inset(self.k)
        } else {
            T::card(self.k)
        }
    }
    fn in_bubble(&self) -> bool {
        self.is_reply() && !self.pane
    }
    fn with_room(&self, room: f32) -> Self {
        Self { room, ..*self }
    }
    fn clamp_text(&self, e: El, n: usize) -> El {
        if self.is_reply() {
            e.wrap_anywhere()
        } else {
            e.max_lines(n)
        }
    }
}

fn hrow(gap: f32) -> El {
    row().w_full().gap(gap).center_y()
}
fn wrap_row(gap: f32) -> El {
    hrow(gap).flex_wrap()
}
fn vcol(gap: f32) -> El {
    col().w_full().gap(gap)
}
fn flex(e: El) -> El {
    e.grow(1.0).min_w(0.0).w(0.0)
}
fn grow(e: El) -> El {
    e.grow(1.0).min_w(0.0)
}
fn rounded_box(e: El, r: f32, fill: Color) -> El {
    e.radius(r).clip_rounded(r).fill(fill)
}
fn dot(sz: f32, c: Color) -> El {
    el().size(sz, sz).radius(R::PILL).fill(c)
}
fn ico(g: &'static rune::Icon, sz: f32, c: Color) -> El {
    rune::icon(g, sz).color(c)
}
fn stxt(face: TextStyle, c: Color, s: impl rune::el::IntoTextStr) -> El {
    text(s).font(face).color(c)
}
fn txt(k: &Kit, sz: f32, w: f32, c: Color, s: impl rune::el::IntoTextStr) -> El {
    stxt(font(k, sz, w), c, s)
}
fn wtxt(k: &Kit, sz: f32, w: f32, c: Color, s: impl rune::el::IntoTextStr) -> El {
    txt(k, sz, w, c, s).wrap_anywhere()
}
fn ntxt(k: &Kit, sz: f32, w: f32, c: Color, s: impl rune::el::IntoTextStr) -> El {
    stxt(tnum_font(k, sz, w), c, s)
}
fn muted(k: &Kit, sz: f32, s: impl rune::el::IntoTextStr) -> El {
    txt(k, sz, 400.0, k.c.text_muted, s)
}
fn wmuted(k: &Kit, sz: f32, s: impl rune::el::IntoTextStr) -> El {
    muted(k, sz, s).wrap_anywhere()
}
fn tnum_font(k: &Kit, sz: f32, w: f32) -> TextStyle {
    T::tnum(font(k, sz, w))
}
fn label_font(k: &Kit) -> TextStyle {
    panels::general::label_font(k)
}
fn text_width(s: &str, face: TextStyle) -> f32 {
    rune::text::measure(s, &[], face, None).0
}
fn text_width_ceil(s: &str, face: TextStyle) -> f32 {
    text_width(s, face).ceil()
}
fn keeps_typing(cx: &Cx, key: El) -> El {
    crate::view::conversation::goes_on_typing(cx.s, key)
}
fn pressable_box(cx: &Cx, e: El) -> El {
    lr::states(cx.k, keeps_typing(cx, e).focusable(true), false)
}
fn each_of(cx: &Cx, n: usize) -> f32 {
    (cx.room - GAP * (n.max(1) as f32 - 1.0)) / n.max(1) as f32
}
fn tag(n: &Value) -> &str {
    n["t"].as_str().unwrap_or_default()
}
/// A part that is a drawing or a table of its own, not a line of words or a field.
fn is_block(n: &Value) -> bool {
    matches!(
        tag(n),
        "pairs" | "steps" | "bars" | "line" | "ring" | "progress" | "draw" | "image" | "stat"
    ) || figures(n)
}
/// Nothing but figures side by side.
fn figures(n: &Value) -> bool {
    let cells = n.list("c");
    is_group(tag(n)) && !cells.is_empty() && cells.iter().all(|c| tag(c) == "stat")
}
fn is_group(k: &str) -> bool {
    matches!(k, "columns" | "spread" | "grid")
}
fn props(n: &Value) -> &Value {
    &n["p"]
}
fn s_or(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn str_of<'a>(n: &'a Value, k: &str) -> Option<&'a str> {
    props(n)[k].as_nonempty_str()
}
fn prop_str(n: &Value, k: &str) -> String {
    str_of(n, k).unwrap_or_default().to_owned()
}
fn handler(n: &Value, k: &str) -> Option<u64> {
    props(n)[k]["$h"].as_u64()
}
fn f32_prop(v: &Value, k: &str, d: f32) -> f32 {
    v[k].as_f64().map_or(d, |n| n as f32)
}
fn point(v: &Value) -> Option<[f32; 2]> {
    Some([v[0].as_f64()? as f32, v[1].as_f64()? as f32])
}
fn root_path(base: &str, n: &Value) -> String {
    str_of(n, "key").map_or_else(|| base.to_owned(), |k| format!("{base}:k:{k}"))
}
fn child_path(parent: &str, i: usize, c: &Value) -> String {
    str_of(c, "key").map_or_else(|| format!("{parent}.{i}"), |k| format!("{parent}:k:{k}"))
}

fn f32_tuple<const N: usize>(item: &Value, key: &str) -> Option<[f32; N]> {
    let arr = item[key].as_array()?;
    let mut out = [0.0f32; N];
    for (slot, v) in out.iter_mut().zip(arr) {
        *slot = v.as_f64()? as f32;
    }
    (arr.len() == N).then_some(out)
}

fn intersperse(mut box_el: El, items: impl IntoIterator<Item = El>, sep: impl Fn() -> El) -> El {
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            box_el = box_el.child(sep());
        }
        box_el = box_el.child(item);
    }
    box_el
}

pub(super) fn image_key(run: &Run, url: &str) -> String {
    format!(
        "widget-image:{:?}:{}:{}:{url}",
        run.session, run.serial, run.version
    )
}

pub(super) fn tree(s: &State, k: &Kit, id: &str, node: &Value) -> El {
    // The pane is measured with the strip its scroll bar takes; the parts stand beside it.
    let room = s
        .widgets
        .live
        .get(id)
        .map_or(super::UNMEASURED, |l| l.width)
        - super::super::parts::SCROLL_ROOM;
    part(
        &Cx::widget(s, k, id, room, None),
        node,
        &root_path("r", node),
    )
}

fn widest_caption(k: &Kit, node: &Value) -> f32 {
    let own = matches!(tag(node), "slider" | "input" | "select")
        .then(|| str_of(node, "label").map(|l| caption_width(k, l)))
        .flatten()
        .unwrap_or(0.0);
    node.list("c")
        .iter()
        .map(|c| widest_caption(k, c))
        .fold(own, f32::max)
}

pub(super) fn answer(
    s: &State,
    k: &Kit,
    (node, owner): (&Arc<Value>, &str),
    id: &str,
    path: &str,
    room: f32,
    handle: Option<El>,
) -> El {
    REPLY_TREES.with(|trees| {
        let mut map = trees.borrow_mut();
        if map.len() >= 128 && !map.contains_key(id) {
            map.clear();
        }
        map.insert(id.to_owned(), Arc::clone(node));
    });
    let mut cx = Cx {
        reply: Some((node, owner)),
        shared_caption: widest_caption(k, node),
        card_facts: answers::card_facts(s, node, owner),
        pane: path != id,
        ..Cx::base(s, k, id, room)
    };
    let (root, kind) = (root_path(path, node), tag(node));
    let content = |cx: &Cx| {
        if let Some(b) = board(cx, node) {
            b.key(format!("widget-{kind}-{root}"))
        } else if field_row(node) {
            let mut rows = Vec::new();
            push_fields(&mut rows, cx, node, &root);
            let list = panels::list_rows(k, cx.block(), rows);
            if matches!(kind, "pairs" | "rows" | "spread") {
                list.key(format!("widget-{kind}-{root}"))
            } else {
                list
            }
        } else {
            part(cx, node, &root)
        }
    };
    if cx.pane
        && answers::titled(node).is_some()
        && let (Some(pin), Some(title)) = (s.replies.pin(id), str_of(node, "title"))
        && pin["name"] == title
        && text_width(title, font(k, 15.0, 600.0))
            <= room + 6.0 - 2.0 * (island_dock::key_size(s, id) + 2.0)
    {
        return card(&cx, node, &root, None);
    }
    let Some(handle) = handle else {
        return content(&cx);
    };
    if kind == "card" && str_of(node, "title").is_some() {
        cx.handle = Some(&handle);
        return part(&cx, node, &root);
    }
    if !one_line(node) {
        return vcol(GAP * 1.5)
            .child(handle.self_start())
            .child(content(&cx).w_full());
    }
    cx.room = (room - 36.0).max(80.0);
    hrow(GAP).child(flex(content(&cx))).child(handle)
}

fn one_line(node: &Value) -> bool {
    match (tag(node), node.list("c")) {
        (t, [only]) if is_group(t) || matches!(t, "card" | "stack" | "rows") => one_line(only),
        ("pairs", _) => props(node).list("items").len() == 1,
        ("stat" | "text" | "badge" | "link" | "progress" | "row", _) => true,
        _ => false,
    }
}

#[cfg(test)]
pub(super) fn still(s: &State, k: &Kit, node: &Value, path: &str) -> El {
    answer(s, k, (&Arc::new(node.clone()), ""), "", path, 460.0, None)
}

fn placed(cx: &Cx, part: &Value) -> bool {
    !cx.is_reply()
        || match tag(part) {
            "button" => answers::drawn(cx.s, props(part)),
            t if is_group(t) || t == "stack" => part
                .list("c")
                .iter()
                .any(|i| tag(i) != "spacer" && placed(cx, i)),
            _ => true,
        }
}

fn title_reset(cx: &Cx, node: &Value) -> bool {
    cx.is_reply()
        && !cx.pane
        && tag(node) == "card"
        && str_of(node, "title").is_some()
        && node
            .list("c")
            .last()
            .is_some_and(|l| tag(l) == "button" && l["p"]["action"] == "reset")
}

fn field_row(node: &Value) -> bool {
    let field = |v: &Value| FIELD_KINDS.contains(&tag(v));
    let cells = node.list("c");
    match tag(node) {
        t if is_group(t) => {
            cells.iter().any(|v| field(v) || named_pairs(v).is_some())
                && cells.iter().all(|v| {
                    field(v)
                        || named_pairs(v).is_some()
                        || matches!(tag(v), "button" | "spacer" | "text" | "badge" | "icon")
                })
        }
        "rows" => {
            props(node)["lined"] != false
                && !cells.is_empty()
                && cells.iter().all(|v| tag(v) == "row")
        }
        _ => field(node),
    }
}

fn push_fields(rows: &mut Vec<El>, cx: &Cx, node: &Value, path: &str) {
    let (cells, kind, inset) = (
        node.list("c"),
        tag(node),
        cx.with_room((cx.room - 20.0).max(0.0)),
    );
    if is_group(kind)
        && let Some(groups) = pair_groups(cells)
    {
        let columns = field_columns(&inset, node, &groups);
        groups
            .into_iter()
            .for_each(|g| push_pairs(rows, &inset, g, &columns));
        return;
    }
    if rows.is_empty()
        && let Some(figs) = stat_pairs(node)
        && let Some(line) = glance(cx, &figs, 10.0)
    {
        rows.push(line);
        return;
    }
    let flatten = kind == "rows"
        || (is_group(kind)
            && (kind == "spread"
                || cells
                    .iter()
                    .any(|v| matches!(tag(v), "input" | "select" | "button" | "spacer"))
                || cells.iter().all(|v| tag(v) == "stat")
                || each_of(&inset, if kind == "grid" { 2 } else { cells.len() })
                    < reply_cell(&inset, node, 128.0)));
    if flatten {
        let mut buttons = Vec::new();
        for (i, cell) in cells.iter().enumerate() {
            let at = child_path(path, i, cell);
            match tag(cell) {
                "button" if placed(cx, cell) => buttons.push(part(&inset, cell, &at)),
                "button" | "spacer" => {}
                _ => push_fields(rows, cx, cell, &at),
            }
        }
        if !buttons.is_empty() {
            rows.push(
                panels::settings_line()
                    .py(4.0)
                    .gap(GAP)
                    .flex_wrap()
                    .justify_end()
                    .children(buttons),
            );
        }
        return;
    }
    if let Some(group) = named_pairs(node) {
        push_pairs(rows, &inset, group, &field_columns(&inset, node, &[group]));
        return;
    }
    let line = match kind {
        "columns" | "grid" | "input" | "select" | "filter" | "stat" | "text" => {
            panels::settings_line().py(4.0)
        }
        "steps" | "ring" | "progress" | "bars" | "line" => panels::settings_line().py(8.0),
        "details" if props(node)["value"] == true => panels::settings_line().pb(8.0),
        _ => panels::settings_line(),
    };
    rows.push(line.child(grow(part(&inset, node, path))));
}

type Group<'a> = (Option<&'a str>, &'a [Value]);

struct PairRow<'a> {
    label: &'a str,
    value: String,
    notes: Vec<String>,
    tone: Option<Color>,
    label_w: f32,
    value_w: f32,
    dot_w: f32,
}

impl<'a> PairRow<'a> {
    fn new(k: &Kit, label: &'a str, raw_val: &str, tone: Option<Color>, min_w: f32) -> Self {
        let (value, notes) = figure_note(raw_val);
        Self {
            label,
            label_w: text_width_ceil(label, font(k, 13.0, 400.0)),
            value_w: amount_width(k, &value, 13.0).max(min_w),
            dot_w: if tone.is_some() { 8.0 + GAP } else { 0.0 },
            value,
            notes,
            tone,
        }
    }

    /// `reach` is the space above and below the row, which the lines between columns cross.
    fn render(self, cx: &Cx, columns: &Columns, reach: f32) -> El {
        let (k, room) = (cx.k, cx.room - self.dot_w);
        let note = join_notes(&self.notes);
        let name = wmuted(k, 13.0, self.label.to_owned());
        if columns.name > 0.0 && !columns.over {
            let after = if columns.note { "" } else { &note };
            let value = if columns.words && after.is_empty() {
                wtxt(k, 13.0, 400.0, k.c.text_base, self.value)
            } else {
                amount(k, self.value, after, 13.0)
            };
            let name = match self.tone {
                Some(ink) => row()
                    .gap(GAP)
                    .items_start()
                    .child(dot(8.0, ink).mt(5.0))
                    .child(name.shrink()),
                None => name,
            };
            return columns.line(k, name, value, || note_text(k, note), reach);
        }
        let line = if columns.over || self.value_w + self.label_w + GAP > room {
            vcol(2.0)
                .children((!self.label.is_empty()).then_some(name))
                .child(amount(k, self.value, &note, 13.0).w_full())
        } else {
            let wide = self.value_w + note_width(k, &note);
            hrow(GAP).child(name.grow(1.0).shrink()).child(
                amount(k, self.value, &note, 13.0)
                    .w(wide.min(room - self.label_w - GAP))
                    .align(Align::End),
            )
        };
        match self.tone {
            Some(ink) => hrow(GAP).child(dot(8.0, ink)).child(flex(line)),
            None => line,
        }
    }
}

/// How a table of names and values lays its rows out, and what its columns are called. A note
/// stands in a column of its own, never as small print under its figure; `note` is off when there
/// is none, or no room, and it follows the figure on the figure's own line. The default is a
/// plain list of facts, without columns.
#[derive(Clone, Default)]
struct Columns {
    names: [String; 3],
    over: bool,
    folded_note: bool,
    /// The values are words rather than figures.
    words: bool,
    /// 0 for a list without columns. The last column takes what is left.
    name: f32,
    value: f32,
    note: bool,
}

/// The space `ruled` puts between two columns: a line with room on each side.
const COLUMN_GAP: f32 = 2.0 * GAP * 1.5 + 1.0;

fn join_notes(notes: &[String]) -> String {
    notes.join("\u{2003}")
}

impl Columns {
    /// The same columns for every list, so the lines of two tables one above the other meet.
    /// Every cell and every name starts at the left of its column, figures too.
    fn of(cx: &Cx, lists: &[Group], names: [String; 3]) -> Self {
        let rows: Vec<_> = lists.iter().flat_map(|l| pair_rows(cx.k, l.1)).collect();
        let most =
            |of: fn(&PairRow, &Kit) -> f32| rows.iter().map(|r| of(r, cx.k)).fold(0.0, f32::max);
        let head = |name: &str| text_width_ceil(name, font(cx.k, 13.0, 600.0));
        let room = cx.room;
        let value = most(|r, _| r.value_w).max(head(&names[1]));
        let noted = most(|r, k| note_width(k, &join_notes(&r.notes)));
        let figures = rows.iter().filter(|r| plain_figure(&r.value)).count();
        // A name is whole while the others leave it the room, and a third of the table if not.
        let named = most(|r, _| r.label_w + r.dot_w).max(head(&names[0]));
        let name = |rest: f32| {
            let free = (room - rest).max(room / 3.0);
            named.max(room * 0.28).min(free)
        };
        let columns = Self {
            words: figures * 2 < rows.len(),
            value,
            ..Self::default()
        };
        let least = noted.min(96.0).max(head(&names[2]));
        let first = name(value + noted.max(least) + 2.0 * COLUMN_GAP);
        if noted > 0.0 && room - first - value - 2.0 * COLUMN_GAP >= least {
            return Self {
                names,
                name: first,
                note: true,
                ..columns
            };
        }
        let [first, second, third] = names;
        let folded_note = noted > 0.0;
        let head_second = if folded_note {
            head(&second) + GAP + text_width_ceil(&third, font(cx.k, 13.0, 500.0))
        } else {
            head(&second)
        };
        let whole = most(|r, k| r.value_w + note_width(k, &join_notes(&r.notes))).max(head_second);
        let name = name(whole + COLUMN_GAP);
        Self {
            over: room - name - COLUMN_GAP < whole.min(96.0),
            folded_note,
            names: [first, second, third],
            name,
            ..columns
        }
    }

    /// Without the notes' column when none of these rows has a note.
    fn for_rows(&self, k: &Kit, items: &[Value]) -> Self {
        let noted = pair_rows(k, items).iter().any(|r| !r.notes.is_empty());
        Self {
            note: self.note && noted,
            folded_note: self.folded_note && noted,
            ..self.clone()
        }
    }

    fn line(&self, k: &Kit, name: El, value: El, note: impl FnOnce() -> El, reach: f32) -> El {
        let value = if self.note {
            value.w(self.value)
        } else {
            flex(value)
        };
        let note = self.note.then(|| flex(note()));
        let cells = [name.w(self.name), value].into_iter().chain(note);
        ruled(k, row().w_full(), cells, [reach; 2])
    }

    /// The columns' names, over the columns.
    fn head(&self, k: &Kit) -> Option<El> {
        let [name, value, note] = &self.names;
        (self.name > 0.0 && !self.over).then(|| {
            let name = group_name(k, name);
            let value = if self.folded_note {
                row()
                    .gap(GAP)
                    .center_y()
                    .child(group_name(k, value))
                    .child(wtxt(k, 13.0, 500.0, k.c.text_muted, note.clone()))
            } else {
                group_name(k, value)
            };
            self.line(k, name, value, || group_name(k, note), 8.0)
        })
    }
}

/// The names a Bot gave a table's columns.
fn given_names(node: &Value) -> Option<&Value> {
    let own = &props(node)["heads"];
    if own.is_null() {
        node.list("c").iter().find_map(given_names)
    } else {
        Some(own)
    }
}

/// What to call a column of values nobody named: true of every value in it.
fn value_name<'a>(values: impl Iterator<Item = &'a str> + Clone) -> String {
    let money = |v: &str| {
        v.trim_start_matches(['+', '-', '−', ' '])
            .starts_with(['$', '¥', '￥', '€', '£', '₩', '₹'])
    };
    tr(if values.clone().all(money) {
        "金额"
    } else if values.clone().all(plain_figure) {
        "数值"
    } else {
        "内容"
    })
}

fn plain_figure(value: &str) -> bool {
    let num = value.trim_start_matches(['$', '¥', '￥', '€', '£', '+', '-', '−', ' ']);
    num.starts_with(|c: char| c.is_ascii_digit())
        && !num.contains(['-', ':', '：', '年', '月'])
        && !num.replace(" / ", "").contains('/')
}

fn pair_names(node: &Value, groups: &[Group]) -> [String; 3] {
    let given = given_names(node);
    let named = |i: usize| Some(given?.get(i)?.as_nonempty_str()?.to_owned());
    let values: Vec<_> = groups
        .iter()
        .flat_map(|g| g.1)
        .map(|p| figure_note(s_or(&p[1])).0)
        .collect();
    [
        named(0).unwrap_or_else(|| tr("名称")),
        named(1).unwrap_or_else(|| value_name(values.iter().map(String::as_str))),
        named(2).unwrap_or_else(|| tr("说明")),
    ]
}

/// Facts among a form's fields are a plain list; with notes or names they are a table there too.
fn field_columns(cx: &Cx, node: &Value, groups: &[Group]) -> Columns {
    let noted = groups
        .iter()
        .flat_map(|g| pair_rows(cx.k, g.1))
        .any(|r| !r.notes.is_empty());
    if noted || given_names(node).is_some() {
        Columns::of(cx, groups, pair_names(node, groups))
    } else {
        Columns::default()
    }
}

fn pair_rows<'a>(k: &Kit, items: &'a [Value]) -> Vec<PairRow<'a>> {
    items
        .iter()
        .map(|p| PairRow::new(k, s_or(&p[0]), s_or(&p[1]), color(k, p[2].as_str()), 0.0))
        .collect()
}

fn named_pairs(node: &Value) -> Option<Group<'_>> {
    let unnamed = |p: &Value| str_of(p, "title").is_none();
    match (tag(node), node.list("c")) {
        ("pairs", _) => Some((
            str_of(node, "title").or_else(|| str_of(node, "label")),
            node["p"].list("items"),
        )),
        ("card", [pairs]) if tag(pairs) == "pairs" && unnamed(pairs) => ["hero", "source", "icon"]
            .iter()
            .all(|k| props(node)[k].is_null())
            .then(|| str_of(node, "title"))
            .flatten()
            .map(|t| (Some(t), pairs["p"].list("items"))),
        ("stack", [name, pairs])
            if matches!(tag(name), "text" | "badge") && tag(pairs) == "pairs" && unnamed(pairs) =>
        {
            Some((str_of(name, "value"), pairs["p"].list("items")))
        }
        _ => None,
    }
}

fn pair_groups(cells: &[Value]) -> Option<Vec<Group<'_>>> {
    (cells.len() > 1)
        .then(|| cells.iter().map(named_pairs).collect())
        .flatten()
}

fn group_name(k: &Kit, name: &str) -> El {
    wtxt(k, 13.0, 600.0, k.c.text_base, name.to_owned())
}

fn push_pairs(rows: &mut Vec<El>, cx: &Cx, (name, items): Group, columns: &Columns) {
    rows.extend(name.map(|n| {
        panels::settings_line()
            .py(8.0)
            .child(group_name(cx.k, n).role("heading"))
    }));
    let columns = columns.for_rows(cx.k, items);
    let head = columns.head(cx.k);
    rows.extend(
        head.into_iter()
            .chain(pair_lines(cx, items, &columns, 8.0))
            .map(|l| panels::settings_line().py(8.0).child(l)),
    );
}

fn aside(value: &str) -> Option<(String, Vec<String>)> {
    let (mut main, mut notes, mut open) = (String::new(), Vec::new(), None::<(char, String)>);
    for c in value.chars() {
        match &mut open {
            Some((close, note)) if c == *close => {
                notes.push(std::mem::take(note).trim().to_owned());
                open = None;
            }
            Some(_) if matches!(c, '(' | '（') => return None,
            Some((_, note)) => note.push(c),
            None if c == '（' => open = Some(('）', String::new())),
            None if c == '(' && main.ends_with(' ') => open = Some((')', String::new())),
            None => main.push(c),
        }
    }
    let main = main.split_whitespace().collect::<Vec<_>>().join(" ");
    notes.retain(|n| !n.is_empty());
    (open.is_none() && !main.is_empty() && !notes.is_empty()).then_some((main, notes))
}

fn figure_note(value: &str) -> (String, Vec<String>) {
    let has_digit = |s: &String| s.contains(|c: char| c.is_ascii_digit());
    match aside(value) {
        Some((main, note)) if has_digit(&main) || note.iter().any(has_digit) => (main, note),
        _ => (value.to_owned(), Vec::new()),
    }
}

fn note_text(k: &Kit, note: String) -> El {
    ntxt(k, 13.0, 400.0, k.c.text_muted, note).wrap_anywhere()
}

fn note_width(k: &Kit, note: &str) -> f32 {
    if note.is_empty() {
        return 0.0;
    }
    text_width_ceil(&format!("\u{2002}{note}"), tnum_font(k, 13.0, 400.0))
}

fn amount_rest(k: &Kit, value: &str, size: f32) -> Vec<rune::text::Span> {
    let at = value.find(" / ").unwrap_or_else(|| {
        let end = value
            .rfind(|c: char| c.is_ascii_digit() || matches!(c, '%' | '％'))
            .map_or(value.len(), |i| {
                i + value[i..].chars().next().map_or(0, char::len_utf8)
            });
        if value[..end].chars().filter(|c| c.is_alphabetic()).count() <= 3
            && value[end..].trim().chars().count() <= 4
        {
            end
        } else {
            value.len()
        }
    });
    if at == value.len() {
        return Vec::new();
    }
    let mut rest = rune::text::Span::new(at, value.len()).weight(400.0);
    if !value[at..].contains(|c: char| c.is_ascii_digit()) {
        rest = rest.color(k.c.text_muted);
        rest.size = Some(size.min(T::line(k, 13.0)));
    }
    vec![rest]
}

fn amount_width(k: &Kit, value: &str, size: f32) -> f32 {
    rune::text::measure(
        value,
        &amount_rest(k, value, size),
        tnum_font(k, size, 600.0),
        None,
    )
    .0
    .ceil()
}

/// A figure, and its `note` after it on the same line.
fn amount(k: &Kit, mut value: String, note: &str, size: f32) -> El {
    let mut rest = amount_rest(k, &value, size);
    if !note.is_empty() {
        let at = value.len();
        value.push('\u{2002}');
        value.push_str(note);
        let mut said = rune::text::Span::new(at, value.len())
            .weight(400.0)
            .color(k.c.text_muted);
        said.size = Some(T::line(k, 13.0));
        rest.push(said);
    }
    ntxt(k, size, 600.0, k.c.text_base, value)
        .wrap_anywhere()
        .spans(rest)
}

fn compared(node: &Value) -> bool {
    is_group(tag(node)) && pair_groups(node.list("c")).is_some()
}

fn ruled(k: &Kit, line: El, cells: impl IntoIterator<Item = El>, reach: [f32; 2]) -> El {
    intersperse(line.gap(GAP * 1.5).items_start(), cells, || {
        T::column_rule(k, 0.0).mt(-reach[0]).mb(-reach[1])
    })
}

fn frame(cx: &Cx, head: Option<El>, lines: Vec<El>) -> El {
    intersperse(cx.block().children(head), lines, || T::hairline(cx.k))
}

/// The tinted top of a table: what it is about, then the names of its columns.
fn band(cx: &Cx, lines: impl IntoIterator<Item = El>) -> Option<El> {
    let mut lines = lines
        .into_iter()
        .map(|l| row().w_full().px(SIDE).py(8.0).child(l))
        .peekable();
    lines.peek()?;
    let top = col()
        .w_full()
        .corners([R::MD, R::MD, 0.0, 0.0])
        .fill(if cx.in_bubble() {
            T::inset_fill(cx.k)
        } else {
            T::well_fill(cx.k)
        });
    Some(intersperse(top, lines, || T::hairline(cx.k)))
}

fn board(cx: &Cx, node: &Value) -> Option<El> {
    let inset = cx.with_room((cx.room - 2.0 * SIDE).max(0.0));
    // Tables that belong together are drawn alike: only one on its own shows large figures.
    let list = |(name, items): &Group, columns: &Columns, alone: bool| {
        let large = alone.then(|| glance(cx, items, SIDE)).flatten();
        let columns = if items.len() > 1 {
            columns.for_rows(cx.k, items)
        } else {
            Columns::default()
        };
        let named = if large.is_none() {
            columns.head(cx.k)
        } else {
            None
        };
        let head = band(
            cx,
            name.map(|n| group_name(cx.k, n).role("heading"))
                .into_iter()
                .chain(named),
        );
        let lines = large.map_or_else(
            || {
                pair_lines(&inset, items, &columns, 10.0)
                    .into_iter()
                    .map(|l| row().w_full().px(SIDE).py(10.0).child(l))
                    .collect()
            },
            |f| vec![f],
        );
        frame(cx, head, lines)
    };
    if compared(node) {
        let groups = pair_groups(node.list("c"))?;
        let names = pair_names(node, &groups);
        return Some(compare(cx, &groups, &names).unwrap_or_else(|| {
            let columns = Columns::of(&inset, &groups, names);
            vcol(if cx.is_reply() { GAP * 1.5 } else { GAP })
                .children(groups.iter().map(|g| list(g, &columns, false)))
        }));
    }
    if let Some(figs) = stat_pairs(node) {
        let group = (None, figs.as_slice());
        let names = pair_names(node, &[group]);
        return (figs.len() > 1).then(|| list(&group, &Columns::of(&inset, &[group], names), true));
    }
    if listed(node) && node.list("c").len() > 1 {
        return Some(roster(cx, &[node]));
    }
    if !gauges(node).is_empty() {
        return Some(meters(cx, &[node]));
    }
    let group = named_pairs(node)?;
    let names = pair_names(node, &[group]);
    (!group.1.is_empty()).then(|| list(&group, &Columns::of(&inset, &[group], names), true))
}

fn stat_pairs(node: &Value) -> Option<Vec<Value>> {
    let cells = node.list("c");
    let plain = |c: &Value| tag(c) == "stat" && props(c)["when"].is_null();
    (is_group(tag(node)) && cells.iter().all(plain)).then(|| {
        cells
            .iter()
            .map(|c| json!([str_of(c, "label"), stat_amount(c, true), props(c)["tone"]]))
            .collect()
    })
}

fn strip_aside(raw: &str) -> (String, Vec<String>) {
    aside(raw).unwrap_or_else(|| (raw.to_owned(), Vec::new()))
}

fn glance(cx: &Cx, items: &[Value], side: f32) -> Option<El> {
    let k = cx.k;
    if !(2..=4).contains(&items.len()) {
        return None;
    }
    let room = cx.room / items.len() as f32 - 2.0 * side;
    let mut cells = Vec::with_capacity(items.len());
    for pair in items {
        let (name, mut notes) = strip_aside(s_or(&pair[0]));
        let (value, more) = figure_note(s_or(&pair[1]));
        notes.extend(more);
        let note = join_notes(&notes);
        if !plain_figure(&value)
            || value.contains(" / ")
            || amount_width(k, &value, 20.0) + note_width(k, &note) > room
        {
            return None;
        }
        cells.push((name, value, note, color(k, pair[2].as_str())));
    }
    let built = cells.into_iter().map(|(name, value, note, mark)| {
        let head = row()
            .gap(6.0)
            .center_y()
            .children(mark.map(|c| dot(8.0, c)))
            .child(wmuted(k, 13.0, name.clone()).shrink());
        flex(col())
            .px(side)
            .gap(4.0)
            .role("group")
            .label(format!("{name}: {value} {note}").trim_end().to_owned())
            .child(head)
            .child(amount(k, value, &note, 20.0))
    });
    Some(intersperse(
        row().w_full().py(12.0).items_start(),
        built,
        || T::column_rule(k, 0.0),
    ))
}

fn compare(cx: &Cx, groups: &[Group], names_of: &[String; 3]) -> Option<El> {
    let (k, [first, value_head, note_head]) = (cx.k, names_of);
    type Cell<'a> = (&'a Value, Vec<String>);
    let mut rows: Vec<(String, Vec<Option<Cell<'_>>>)> = Vec::new();
    for (ci, (_, items)) in groups.iter().enumerate() {
        for pair in *items {
            let (name, notes) = strip_aside(s_or(&pair[0]));
            let at = rows.iter().position(|r| r.0 == name).unwrap_or_else(|| {
                rows.push((name, vec![None; groups.len()]));
                rows.len() - 1
            });
            if rows[at].1[ci].replace((pair, notes)).is_some() {
                return None;
            }
        }
    }
    if rows.is_empty()
        || rows
            .iter()
            .filter(|r| r.1.iter().all(Option::is_some))
            .count()
            * 2
            < rows.len()
    {
        return None;
    }
    let lines: Vec<_> = rows
        .into_iter()
        .map(|(name, cells)| {
            let mut asides = cells.iter().flatten().map(|(_, a)| a);
            let first = asides.next().cloned().unwrap_or_default();
            let same = asides.all(|a| a == &first);
            let whole = same
                .then(|| {
                    cells
                        .iter()
                        .flatten()
                        .next()
                        .and_then(|(p, _)| p[0].as_str())
                })
                .flatten()
                .unwrap_or(&name)
                .to_owned();
            let built: Vec<_> = cells
                .into_iter()
                .map(|c| match c {
                    None => ("–".to_owned(), Vec::new(), None),
                    Some((p, ln)) => {
                        let (val, vn) = figure_note(s_or(&p[1]));
                        let mut own = if same { Vec::new() } else { ln };
                        own.extend(vn);
                        (val, own, color(k, p[2].as_str()))
                    }
                })
                .collect();
            (whole, built)
        })
        .collect();
    let (gap, count, room) = (COLUMN_GAP, groups.len() as f32, cx.room - 2.0 * SIDE);
    let names = lines
        .iter()
        .map(|(n, _)| text_width_ceil(n, font(k, 13.0, 400.0)))
        .fold(text_width_ceil(first, font(k, 13.0, 600.0)), f32::max)
        .min(room / (count + 1.0));
    let head_w = |name: &str| text_width_ceil(name, font(k, 13.0, 600.0));
    // Each group's figures, and the notes that stand beside them in a column of their own.
    let mut parts: Vec<(f32, f32)> = (0..groups.len())
        .map(|i| {
            let cells = lines.iter().map(|r| &r.1[i]);
            cells.fold((0f32, 0f32), |(v, n), (val, notes, mark)| {
                let dot = if mark.is_some() { 8.0 + GAP } else { 0.0 };
                (
                    v.max(amount_width(k, val, 13.0) + dot),
                    n.max(note_width(k, &join_notes(notes))),
                )
            })
        })
        .collect();
    let noted = parts.iter().any(|p| p.1 > 0.0);
    let figures = parts.iter().map(|p| p.0).fold(72f32, f32::max);
    let beside = room - names - gap * count;
    let widths: Vec<f32> = if noted {
        let mut asked = 0.0;
        for (figure, note) in &mut parts {
            *figure = figure.max(head_w(value_head));
            if *note > 0.0 {
                *note = note.max(head_w(note_head));
                asked += gap;
            }
            asked += *figure + *note;
        }
        // Without room for the notes' columns, each group is a table of its own.
        if asked > beside {
            return None;
        }
        let spare = (beside - asked) / count;
        for (figure, note) in &mut parts {
            *(if *note > 0.0 { note } else { figure }) += spare;
        }
        let whole = |(v, n): &(f32, f32)| if *n > 0.0 { v + gap + n } else { *v };
        parts.iter().map(whole).collect()
    } else if figures <= beside / count {
        vec![beside / count; groups.len()]
    } else {
        return None;
    };
    let named = groups.iter().any(|(n, _)| n.is_some());
    let head = named.then(|| {
        let heads = groups
            .iter()
            .zip(&widths)
            .map(|((n, _), w)| group_name(k, n.unwrap_or_default()).w(*w));
        ruled(
            k,
            row().w_full(),
            std::iter::once(group_name(k, if noted { "" } else { first }).w(names)).chain(heads),
            [8.0; 2],
        )
    });
    // Two columns under each name need names of their own.
    let below = noted.then(|| {
        let cells = parts.iter().flat_map(|(figure, note)| {
            let value = group_name(k, value_head).w(*figure);
            let note = (*note > 0.0).then(|| group_name(k, note_head).w(*note));
            std::iter::once(value).chain(note)
        });
        let cells = std::iter::once(group_name(k, first).w(names)).chain(cells);
        ruled(k, row().w_full(), cells, [8.0; 2])
    });
    let head = band(cx, head.into_iter().chain(below));
    let built = lines
        .into_iter()
        .map(|(name, cells)| {
            let mut said = String::new();
            for (i, ((cn, _), (val, notes, _))) in groups.iter().zip(&cells).enumerate() {
                if i > 0 {
                    said.push_str(", ");
                }
                for w in [cn.unwrap_or_default(), val.as_str(), &notes.join(" ")] {
                    if !w.is_empty() {
                        if !said.is_empty() && !said.ends_with(", ") {
                            said.push(' ');
                        }
                        said.push_str(w);
                    }
                }
            }
            let line_box = row()
                .w_full()
                .px(SIDE)
                .py(10.0)
                .label(format!("{name}: {said}"));
            let named = wmuted(k, 13.0, name);
            let cells = cells.into_iter().zip(&parts).zip(&widths).flat_map(
                |(((val, notes, mark), (figure, note)), w)| {
                    let e = amount(k, val, "", 13.0);
                    let e = match mark {
                        Some(ink) => row()
                            .gap(GAP)
                            .items_start()
                            .child(dot(8.0, ink).mt(5.0))
                            .child(e.shrink()),
                        None => e,
                    };
                    let said = (*note > 0.0).then(|| note_text(k, join_notes(&notes)).w(*note));
                    std::iter::once(e.w(if noted { *figure } else { *w })).chain(said)
                },
            );
            ruled(
                k,
                line_box,
                std::iter::once(named.w(names)).chain(cells),
                [10.0; 2],
            )
        })
        .collect();
    Some(frame(cx, head, built))
}

fn pair_lines(cx: &Cx, items: &[Value], columns: &Columns, reach: f32) -> Vec<El> {
    pair_rows(cx.k, items)
        .into_iter()
        .map(|r| r.render(cx, columns, reach))
        .collect()
}

/// Rows that only say something make a table. One with a control of its own is a setting.
fn listed(node: &Value) -> bool {
    let plain = |r: &Value| tag(r) == "row" && r.list("c").iter().all(|c| tag(c) == "badge");
    match tag(node) {
        "rows" => !node.list("c").is_empty() && node.list("c").iter().all(plain),
        _ => plain(node),
    }
}

/// What a row says: its name, its state, what there is to say of it, how much.
fn row_said(r: &Value) -> [String; 4] {
    let states = str_of(r, "tag")
        .into_iter()
        .chain(r.list("c").iter().filter_map(|c| str_of(c, "value")));
    let notes = props(r).list("notes").iter();
    let said = notes
        .filter_map(|n| n[0].as_nonempty_str())
        .chain(str_of(r, "meta"));
    [
        str_of(r, "title").unwrap_or_default().to_owned(),
        states.collect::<Vec<_>>().join("\u{2003}"),
        said.collect::<Vec<_>>().join("\u{2003}"),
        str_of(r, "value").unwrap_or_default().to_owned(),
    ]
}

/// The rows of a run of lists, and the names the Bot gave their columns.
fn listed_rows<'a>(nodes: &[&'a Value]) -> (Vec<&'a Value>, Option<&'a Value>) {
    let rows = nodes.iter().flat_map(|n| match tag(n) {
        "rows" => n.list("c").iter().collect(),
        _ => vec![*n],
    });
    (rows.collect(), nodes.iter().find_map(|n| given_names(n)))
}

/// How far a thing has come, in the shapes of `steps`: an open ring is still to do, a half-filled
/// one is under way, a barred one is stuck, a full one with a tick is done.
fn state_mark(k: &Kit, tone: Option<&str>) -> El {
    const D: f32 = 18.0;
    let ink = ink(k, tone).unwrap_or(k.c.text_muted);
    if tone == Some("success") {
        return row()
            .size(D, D)
            .radius(R::PILL)
            .center()
            .fill(ink)
            .child(ico(k.glyph.check, 13.0, k.c.knob_on));
    }
    let circle = |r: f32, to: f32| arc(D / 2.0, D / 2.0, r, -FRAC_PI_2, -FRAC_PI_2 + to);
    let mut shape =
        Shape::new()
            .view_box(D, D)
            .stroke_with(circle(7.5, TAU), true, 1.75, LineCap::Round, ink);
    shape = match tone {
        None | Some("muted" | "text") => shape,
        Some("info") => shape.rounded_rect([D / 2.0 - 2.5, D / 2.0 - 2.5, 5.0, 5.0], R::PILL, ink),
        Some("danger") => shape.stroke(vec![[6.0, D / 2.0], [D - 6.0, D / 2.0]], 1.75, ink),
        _ => shape.fill(circle(4.5, PI), ink),
    };
    canvas(shape).size(D, D)
}

/// Things under way, gathered by how they stand: the state once, with its mark, and under it a
/// line for each thing. It is a progress report and not a table, so it has no columns to name.
/// None for a list whose rows have no states, or nearly as many states as rows to tell apart.
fn progress_list(cx: &Cx, nodes: &[&Value]) -> Option<El> {
    const INDENT: f32 = 18.0 + GAP;
    const SPACE: f32 = 16.0;
    let (k, room) = (cx.k, cx.room - 2.0 * SIDE - INDENT);
    let (rows, given) = listed_rows(nodes);
    let said: Vec<_> = rows.iter().map(|r| row_said(r)).collect();
    let mut states: Vec<&str> = Vec::new();
    for s in &said {
        if !states.contains(&s[1].as_str()) {
            states.push(&s[1]);
        }
    }
    if rows.len() < 2 || states.contains(&"") || states.len() > 4 {
        return None;
    }
    // The figure says what it is: nothing above it does.
    let unit = given.and_then(|g| g["value"].as_nonempty_str());
    let unit_w = unit.map_or(0.0, |u| text_width_ceil(u, font(k, 13.0, 400.0)) + 6.0);
    let most = |i: usize, face: TextStyle| {
        said.iter()
            .map(|s| text_width_ceil(&s[i], face))
            .fold(0.0, f32::max)
    };
    let name = most(0, font(k, 13.0, 500.0));
    let note = most(2, font(k, 13.0, 400.0));
    let figure = Some(most(3, tnum_font(k, 13.0, 600.0)))
        .filter(|w| *w > 0.0)
        .map_or(0.0, |w| (w + unit_w).min(room / 2.0));
    let gap = |w: f32| if w > 0.0 { SPACE } else { 0.0 };
    // In one line while the names are whole; if not, what is said of a thing goes under its name.
    let wide = name + gap(note) + note.min(160.0) + gap(figure) + figure <= room;
    let line = |node: &Value, s: &[String; 4]| {
        let title = wtxt(k, 13.0, 500.0, k.c.text_base, s[0].clone()).wrap_anywhere();
        let title = match str_of(node, "icon").and_then(glyph) {
            Some(g) => row()
                .gap(6.0)
                .items_start()
                .child(ico(g, 16.0, k.c.icon_base))
                .child(title.shrink()),
            None => title,
        };
        let says = wmuted(k, 13.0, s[2].clone()).wrap_anywhere();
        let much = (!s[3].is_empty()).then(|| {
            hrow(6.0)
                .children(unit.map(|u| wmuted(k, 13.0, u.to_owned())))
                .child(amount(k, s[3].clone(), "", 13.0).shrink())
        });
        let facts = s[1..].iter().filter(|s| !s.is_empty()).cloned();
        let label = format!("{}: {}", s[0], facts.collect::<Vec<_>>().join(", "));
        let body = row().w_full().gap(SPACE).items_start();
        if wide {
            body.child(title.w(name))
                .child(flex(says))
                .children(much.map(|m| m.w(figure)))
                .label(label)
        } else {
            let under = (!s[2].is_empty() || much.is_some()).then(|| {
                body.children((!s[2].is_empty()).then(|| flex(says)))
                    .children(much.map(|m| m.w(figure)))
            });
            vcol(2.0).child(title).children(under).label(label)
        }
    };
    let groups = states.iter().map(|state| {
        let mine: Vec<_> = (rows.iter().zip(&said))
            .filter(|(_, s)| s[1] == *state)
            .collect();
        let tone = mine.iter().find_map(|(n, _)| props(n)["tone"].as_str());
        let head = hrow(GAP).child(state_mark(k, tone)).child(wtxt(
            k,
            13.0,
            600.0,
            ink(k, tone).unwrap_or(k.c.text_muted),
            (*state).to_owned(),
        ));
        let lines = mine.iter().map(|(n, s)| line(n, s).role("listitem"));
        col()
            .w_full()
            .px(SIDE)
            .py(12.0)
            .gap(8.0)
            .child(head.role("heading"))
            .child(vcol(10.0).pl(INDENT).children(lines))
    });
    Some(frame(cx, None, groups.collect()).role("list"))
}

/// A list as a table: what it is, how it stands, what there is to say, how much. Every cell is
/// one size, and a state is a word in its colour rather than a pill.
fn roster(cx: &Cx, nodes: &[&Value]) -> El {
    let (k, room) = (cx.k, cx.room - 2.0 * SIDE);
    let (rows, given) = listed_rows(nodes);
    let cells: Vec<[String; 4]> = rows.iter().map(|r| row_said(r)).collect();
    let face = |i: usize| match i {
        0 => font(k, 13.0, 500.0),
        3 => tnum_font(k, 13.0, 500.0),
        _ => font(k, 13.0, 400.0),
    };
    let has = |i: usize| cells.iter().any(|c| !c[i].is_empty());
    let name = |i: usize| {
        let own = given.and_then(|g| g[["title", "tag", "meta", "value"][i]].as_nonempty_str());
        own.map(str::to_owned).unwrap_or_else(|| match i {
            0 => tr("名称"),
            1 => tr("状态"),
            2 => tr("说明"),
            _ => value_name(
                cells
                    .iter()
                    .map(|c| c[3].as_str())
                    .filter(|v| !v.is_empty()),
            ),
        })
    };
    let marks = if rows.iter().any(|r| str_of(r, "icon").is_some()) {
        16.0 + GAP
    } else {
        0.0
    };
    let wants: [f32; 4] = std::array::from_fn(|i| {
        let words = cells.iter().map(|c| text_width_ceil(&c[i], face(i)));
        let own = if i == 0 { marks } else { 0.0 };
        words.fold(text_width_ceil(&name(i), font(k, 13.0, 600.0)), f32::max) + own
    });
    let mut shown: Vec<usize> = (0..4).filter(|i| *i == 0 || has(*i)).collect();
    let mut widths = wants;
    widths[1] = wants[1].min(120.0);
    widths[3] = wants[3].min(room / 3.0);
    let gaps = COLUMN_GAP * (shown.len() - 1) as f32;
    let fixed: f32 = [1, 3].iter().filter(|i| has(**i)).map(|i| widths[*i]).sum();
    // The name and the note share what the state and the figure leave.
    let free = room - gaps - fixed;
    let least = [
        wants[0].min(96.0),
        if has(2) { wants[2].min(96.0) } else { 0.0 },
    ];
    let over = shown.len() > 1 && free < least[0] + least[1];
    if over {
        // Without room for that, a name has a line of the table to itself.
        shown.remove(0);
        let rest: f32 = shown.iter().filter(|i| **i != 2).map(|i| widths[*i]).sum();
        let grows = if has(2) { 2 } else { shown[0] };
        let own = if grows == 2 { 0.0 } else { widths[grows] };
        widths[grows] = room - gaps + COLUMN_GAP - rest + own;
    } else if has(2) {
        let share = free * wants[0] / (wants[0] + wants[2]);
        widths[0] = if wants[0] + wants[2] <= free {
            wants[0]
        } else {
            share
                .clamp(least[0], (free - least[1]).max(least[0]))
                .min(wants[0])
        };
        widths[2] = free - widths[0];
    } else {
        // The last column takes what the name leaves.
        widths[0] = wants[0].max(room * 0.28).min(free);
        widths[shown[shown.len() - 1]] += free - widths[0];
    }
    let mut names = Vec::new();
    if rows.len() > 1 && (shown.len() > 1 || over || given.is_some()) {
        names.extend(over.then(|| group_name(k, &name(0))));
        let heads = shown.iter().map(|i| group_name(k, &name(*i)).w(widths[*i]));
        names.push(ruled(k, row().w_full(), heads, [8.0; 2]));
    }
    let lines = rows.iter().zip(&cells).map(|(node, said)| {
        let tone = ink(k, props(node)["tone"].as_str());
        let cell = |i: usize| {
            let color = match i {
                0 => k.c.text_base,
                1 => tone.unwrap_or(k.c.text_muted),
                3 if said[1].is_empty() => tone.unwrap_or(k.c.text_base),
                3 => k.c.text_base,
                _ => k.c.text_muted,
            };
            let words = stxt(face(i), color, said[i].clone()).wrap_anywhere();
            match str_of(node, "icon").and_then(glyph).filter(|_| i == 0) {
                Some(g) => row()
                    .gap(GAP)
                    .items_start()
                    .child(ico(g, 16.0, k.c.icon_base))
                    .child(words.shrink()),
                None => words,
            }
        };
        let facts = said[1..].iter().filter(|s| !s.is_empty()).cloned();
        let label = format!("{}: {}", said[0], facts.collect::<Vec<_>>().join(", "));
        let line = row().w_full().px(SIDE).py(10.0);
        let cols = shown.iter().map(|i| cell(*i).w(widths[*i]));
        let line = ruled(k, line, cols, [10.0; 2]);
        if over {
            let named = row().w_full().px(SIDE).py(10.0);
            col()
                .w_full()
                .label(label)
                .child(named.child(cell(0).shrink()))
                .child(T::hairline(k))
                .child(line)
        } else {
            line.label(label)
        }
    });
    let lines = lines.collect();
    frame(cx, band(cx, names), lines)
}

/// The rings and bars in a part that holds nothing else.
fn gauges(node: &Value) -> Vec<&Value> {
    let one = |n: &Value| matches!(tag(n), "ring" | "progress");
    let cells = node.list("c");
    match tag(node) {
        t if is_group(t) && cells.iter().all(one) => cells.iter().collect(),
        _ if one(node) => vec![node],
        _ => Vec::new(),
    }
}

/// Every share of a whole, whether it was sent as a ring or as a bar: a block that fills up, with
/// its name and its figure on it.
fn meters(cx: &Cx, nodes: &[&Value]) -> El {
    let (k, room) = (cx.k, cx.room - 2.0 * SIDE);
    let items: Vec<&Value> = nodes.iter().flat_map(|n| gauges(n)).collect();
    let name = items
        .iter()
        .map(|n| text_width_ceil(str_of(n, "label").unwrap_or_default(), font(k, 13.0, 500.0)));
    let name = name.fold(0.0, f32::max).min(room * 0.5);
    col().w_full().gap(6.0).children(items.iter().map(|n| {
        let label = str_of(n, "label");
        let share = share_figure(n);
        let (said, figure) = match &share {
            Some((_, v)) => (v.clone(), amount(k, v.clone(), "", 13.0)),
            None => {
                let unknown = tr("未知");
                let dash = amount(k, "—".into(), "", 13.0).help(unknown.clone());
                (unknown, dash)
            }
        };
        let tone = series_color(k, props(n)["tone"].as_str());
        let filled = share.as_ref().map(|(frac, _)| {
            el().absolute(0.0, 0.0)
                .w_frac(*frac)
                .h_full()
                .fill(tone.alpha(if k.dark { 0.3 } else { 0.22 }))
                .a11y_hidden()
        });
        let words = label.map(|l| {
            wtxt(k, 13.0, 500.0, k.c.text_base, l.to_owned())
                .wrap_anywhere()
                .w(name)
        });
        let line = row().w_full().gap(16.0).px(SIDE).py(10.0).items_start();
        cx.block()
            .clip_rounded(R::MD)
            .children(filled)
            .child(line.children(words).child(flex(figure)))
            .role(if share.is_some() {
                "progressbar"
            } else {
                "group"
            })
            .label(progress_a11y_label(cx, label, &said))
    }))
}

fn pairs(cx: &Cx, node: &Value) -> El {
    let k = cx.k;
    if cx.is_reply() {
        let mut rows = Vec::new();
        if let Some(group @ (name, items)) = named_pairs(node) {
            let columns = field_columns(cx, node, &[group]);
            rows.extend(name.map(|n| group_name(k, n).role("heading")));
            let head = columns.head(k);
            rows.extend(
                head.into_iter()
                    .chain(pair_lines(cx, items, &columns, 6.0))
                    .map(|l| row().w_full().min_h(32.0).py(6.0).center_y().child(l)),
            );
        }
        return panels::list_rows(k, col().w_full(), rows);
    }
    let digits = tnum_font(k, 13.0, 500.0);
    vcol(4.0).children(props(node).list("items").iter().map(|p| {
        let mark = color(k, p[2].as_str());
        let dotted = mark.map_or(0.0, |_| 8.0 + GAP);
        let least = text_width_ceil(s_or(&p[0]), font(k, 13.0, 400.0))
            .min(120.0)
            .min((cx.room - dotted).max(0.0));
        let lbl = wmuted(k, 13.0, s_or(&p[0]).to_owned())
            .min_w(least)
            .shrink();
        let lbl = match mark {
            Some(ink) => row()
                .min_w(least + dotted)
                .gap(GAP)
                .center_y()
                .shrink()
                .child(dot(8.0, ink))
                .child(lbl),
            None => lbl,
        };
        // Side by side while both fit whole, else the value takes a line of its own.
        let whole = text_width_ceil(s_or(&p[1]), digits);
        let val = stxt(digits, k.c.text_base, s_or(&p[1]).to_owned())
            .min_w(if whole <= cx.room { whole } else { 0.0 })
            .wrap_anywhere()
            .shrink()
            .grow(1.0)
            .align(Align::End);
        row()
            .w_full()
            .gaps(0.0, GAP)
            .flex_wrap()
            .center_y()
            .child(lbl.grow(1.0))
            .child(val)
    }))
}

fn readout(cx: &Cx, label: &str, value: String, reserve: f32) -> El {
    if cx.is_reply() {
        return PairRow::new(cx.k, label, &value, None, reserve).render(
            cx,
            &Columns::default(),
            0.0,
        );
    }
    let k = cx.k;
    hrow(GAP)
        .child(
            muted(k, 12.0, label.to_owned())
                .max_lines(1)
                .grow(1.0)
                .shrink(),
        )
        .child(
            ntxt(k, 12.0, 500.0, k.c.text_base, value)
                .min_w(reserve)
                .align(Align::End),
        )
}

fn children(cx: &Cx, node: &Value, path: &str) -> Vec<El> {
    let reply = cx.is_reply();
    let nested = reply && tag(node) == "details";
    let vertical = nested || matches!(tag(node), "card" | "stack");
    // A field with a box of its own needs no line to set it apart.
    let is_ctrl = |p: &Value| matches!(tag(p), "toggle" | "check" | "slider");
    let (mut prev_field, mut items, visible) = (false, Vec::new(), node.list("c"));
    let has_empty = vertical
        && reply
        && visible
            .iter()
            .any(|v| tag(v) == "empty" && str_of(v, "value").is_some());
    let btn_row = reply && reply_actions(node);
    let mut parts = visible[..visible.len() - usize::from(title_reset(cx, node))]
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            placed(cx, p)
                && !(has_empty
                    && matches!(tag(p), "line" | "bars")
                    && props(p).list("values").is_empty())
                && !(btn_row && tag(p) == "spacer")
        })
        .peekable();
    // A table of its own: a comparison, a list of figures or of things, or how far they are.
    let apart = |n: &Value| {
        let figures = || {
            named_pairs(n).is_some_and(|g| g.1.len() > 1)
                || stat_pairs(n).is_some_and(|figs| figs.len() > 1)
        };
        compared(n) || !nested && (figures() || listed(n) || !gauges(n).is_empty())
    };
    while let Some((i, child)) = parts.next() {
        if vertical && reply && !nested && (listed(child) || !gauges(child).is_empty()) {
            let list = listed(child);
            let same = |n: &Value| {
                if list {
                    listed(n)
                } else {
                    !gauges(n).is_empty()
                }
            };
            let mut run = vec![child];
            // Columns with other names are another table.
            let names = given_names(child);
            let named = |n: &Value| given_names(n).is_none_or(|own| Some(own) == names);
            while let Some((_, next)) = parts.next_if(|(_, n)| same(n) && named(n)) {
                run.push(next);
            }
            let table = if list {
                progress_list(cx, &run).unwrap_or_else(|| roster(cx, &run))
            } else {
                meters(cx, &run)
            };
            items.push(table.key(format!("reply-table-{path}-{i}")));
            continue;
        }
        if vertical && reply && field_row(child) {
            let leads = parts.peek().is_some_and(|(_, n)| field_row(n) && !apart(n));
            if !nested
                && (apart(child) || !leads)
                && let Some(b) = board(cx, child)
            {
                items.push(b.key(format!("reply-fields-{path}-{i}")));
                continue;
            }
            let (mut rows, group) = (
                Vec::new(),
                if nested {
                    cx.with_room(cx.room + 10.0)
                } else {
                    *cx
                },
            );
            push_fields(&mut rows, &group, child, &child_path(path, i, child));
            while let Some((j, next)) = parts.next_if(|(_, n)| field_row(n) && !apart(n)) {
                push_fields(&mut rows, &group, next, &child_path(path, j, next));
            }
            if !rows.is_empty() {
                let list = if nested {
                    panels::list_rows(cx.k, col().self_stretch().mr(-10.0), rows)
                } else {
                    panels::list_rows(cx.k, cx.block(), rows)
                };
                items.push(list.key(format!("reply-fields-{path}-{i}")));
            }
            continue;
        }
        if vertical
            && actions(child)
            && let Some((j, link)) = parts.next_if(|(_, n)| tag(n) == "link")
        {
            let group = child_path(path, i, child);
            items.push(
                action_group(cx, child, &group, Some((child_path(path, j, link), link)))
                    .key(format!("widget-{}-{group}", tag(child))),
            );
            prev_field = false;
            continue;
        }
        if vertical && reply && (tag(child) == "button" || reply_actions(child)) {
            let at = child_path(path, i, child);
            let mut group = if tag(child) == "button" {
                wrap_row(GAP).child(part(cx, child, &at))
            } else {
                wrap_row(GAP)
                    .key(format!("widget-{}-{at}", tag(child)))
                    .children(children(cx, child, &at))
            };
            while let Some((j, next)) = parts.next_if(|(_, n)| tag(n) == "button") {
                group = group.child(part(cx, next, &child_path(path, j, next)));
            }
            items.push(group);
            prev_field = false;
            continue;
        }
        let field = vertical
            && (is_ctrl(child)
                || (matches!(tag(child), "columns" | "spread")
                    && child.list("c").iter().any(is_ctrl)));
        if field && prev_field && !reply {
            items.push(T::hairline(cx.k).my(-(GAP + 1.0) * 0.5).a11y_hidden());
        }
        let drawn = part(cx, child, &child_path(path, i, child));
        // Another kind of content starts a little further down than the next of the same kind.
        let turns = !reply
            && vertical
            && i > 0
            && tag(&visible[i - 1]) != tag(child)
            && (is_block(child) || is_block(&visible[i - 1]));
        items.push(if turns { drawn.mt(GAP) } else { drawn });
        prev_field = field;
    }
    items
}

fn fire_on(cx: &Cx, h: u64, value: Value) -> impl Fn(&mut State) + Clone + 'static {
    let (id, run) = (cx.id.to_owned(), run_scope(cx.s, cx.id));
    move |s: &mut State| super::fire(s, run.as_ref(), &id, h, value.clone())
}

fn field_event(
    cx: &Cx,
    node: &Value,
    event: &str,
) -> Option<impl Fn(&mut State, Value) + Clone + 'static + use<>> {
    let (id, session) = (cx.id.to_owned(), cx.s.backend_session);
    let name = (cx.is_reply() && event == "change")
        .then(|| str_of(node, "key").map(str::to_owned))
        .flatten();
    let script = handler(node, event).filter(|_| !cx.is_reply());
    if name.is_none() && script.is_none() {
        return None;
    }
    let run = run_scope(cx.s, cx.id);
    Some(move |s: &mut State, value: Value| {
        if s.backend_session != session {
            return;
        }
        if let Some(field) = &name {
            s.replies.set(&id, field, value);
        } else if let Some(h) = script {
            super::fire(s, run.as_ref(), &id, h, value);
        }
    })
}

fn maybe_min_h(reply: bool, e: El) -> El {
    if reply { e.min_h(32.0) } else { e }
}

fn part(cx: &Cx, node: &Value, path: &str) -> El {
    let (k, reply) = (cx.k, cx.is_reply());
    let kind = node["t"].as_str().unwrap_or("part");
    let key = format!("widget-{kind}-{path}");
    let e = match kind {
        "card" => card(cx, node, path, str_of(node, "title")),
        "details" if reply => {
            let (open, label, change) = (
                props(node)["value"] == true,
                str_of(node, "label").map_or_else(|| tr("详情"), str::to_owned),
                field_event(cx, node, "change"),
            );
            let title = pressable_box(cx, row().w_full().px(4.0).radius(R::MD))
                .min_h(32.0)
                .center_y()
                .gap(GAP)
                .label(label.clone())
                .expanded(open)
                .child(
                    txt(k, 13.0, 500.0, k.c.text_base, label)
                        .wrap_anywhere()
                        .shrink()
                        .grow(1.0),
                )
                .child(crate::view::disclosure_chevron(k, open));
            let title = crate::view::readable::on_key(title)
                .role("button")
                .on_press(move |s: &mut State| {
                    if let Some(f) = &change {
                        f(s, Value::Bool(!open));
                    }
                });
            vcol(GAP).child(title).children(children(cx, node, path))
        }
        "diff" if reply => {
            let diff = crate::view::diff::render_body(
                k,
                str_of(node, "patch").unwrap_or_default(),
                true,
                |_, _, _, e| (e, Vec::new()),
            );
            if cx.in_bubble() {
                cx.block().clip_rounded(R::MD).min_w(0.0).child(diff)
            } else {
                crate::view::diff::wrap_card(k, diff, true)
            }
        }
        "text" => words(cx, node),
        "rows" if reply && listed(node) => roster(cx, &[node]),
        "rows" => rows_part(cx, node, path, &key),
        "row" => list_row(cx, node, path),
        "pairs" => pairs(cx, node),
        "steps" => steps(cx, node),
        "badge" => row().shrink().child(status(cx, node, "value")),
        "icon" => row().child(icon(k, node)),
        "stat" => stat(cx, node),
        "stack" => vcol(GAP).children(children(cx, node, path)),
        "columns" | "spread"
            if node.list("c").len() > 1 && node.list("c").iter().all(|c| tag(c) == "badge") =>
        {
            status_group(cx, node, path)
        }
        _ if reply && reply_actions(node) => wrap_row(GAP).children(children(cx, node, path)),
        "columns"
            if reply
                && !icon_caption(node)
                && each_of(cx, node.list("c").len()) < reply_cell(cx, node, 128.0) =>
        {
            vcol(GAP).children(children(cx, node, path))
        }
        "columns" | "spread" if actions(node) => action_group(cx, node, path, None),
        _ if !reply && figures(node) => figure_group(cx, node, path),
        "columns" | "spread"
            if kind == "columns" || (kind == "spread" && reply && icon_caption(node)) =>
        {
            let cells = node.list("c");
            let inside = cx.with_room(each_of(cx, cells.len().max(1)));
            row().w_full().gap(GAP).children(
                node.list("c")
                    .iter()
                    .filter(|p| placed(cx, p))
                    .zip(children(&inside, node, path))
                    .map(|(c, e)| match tag(c) {
                        "button" if reply => e.self_end(),
                        "button" | "icon" => e.self_center(),
                        "image" if c["p"]["size"].as_str().is_some_and(|s| s != "full") => e,
                        "draw" | "image" => flex(col()).child(e),
                        _ => flex(e),
                    }),
            )
        }
        "spread" => wrap_row(GAP).justify_between().children(
            children(cx, node, path)
                .into_iter()
                .map(|e| if reply { e.max_w(cx.room).shrink() } else { e }),
        ),
        "grid" => {
            let min = f32_prop(props(node), "min", 120.0).max(40.0);
            let min = if reply {
                reply_cell(cx, node, min)
            } else {
                min
            };
            let cols =
                (((cx.room + GAP) / (min + GAP)) as usize).clamp(1, node.list("c").len().max(1));
            el().w_full().gap(GAP).equal_columns(cols).children(
                children(&cx.with_room(each_of(cx, cols)), node, path)
                    .into_iter()
                    .map(|c| c.min_w(0.0)),
            )
        }
        "spacer" => el().grow(1.0),
        "button" if reply => button(cx, node).self_start(),
        "button" => return row().child(button(cx, node).key(key)),
        "input" => input(cx, node, &key),
        "select" => select(cx, node, &key),
        "toggle" => maybe_min_h(reply, keeps_typing(cx, toggle(cx, node).build(k)).w_full()),
        "check" => check(cx, node, true),
        "slider" => slider(cx, node, &key),
        "tabs" | "filter" => tabs(cx, node, &key),
        "bars" => bars(cx, node, &key),
        "line" => line(cx, node, &key),
        "ring" => ring(cx, node),
        "progress" => progress(cx, node),
        "draw" => draw(cx, node, &key),
        "image" => image(cx, node),
        "link" => {
            let (url, id) = (prop_str(node, "url"), cx.id.to_owned());
            let lbl = str_of(node, "label").unwrap_or(&url).to_owned();
            keeps_typing(cx, txt(k, 13.0, 500.0, k.c.text_accent, lbl))
                .role("link")
                .focusable(true)
                .focus_halo(k, R::XS)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State| super::open_url(s, &id, url.clone()))
        }
        "empty" => {
            let msg = wmuted(k, 13.0, prop_str(node, "value"));
            if reply {
                cx.block().px(SIDE).py(10.0).child(msg)
            } else if cx.card.is_some() {
                msg
            } else {
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .py(20.0)
                    .center()
                    .child(msg.w_full().min_w(0.0).align(Align::Center))
            }
        }
        _ => el(),
    };
    e.key(key)
}

fn rows_part(cx: &Cx, node: &Value, path: &str, key: &str) -> El {
    let k = cx.k;
    // Rows bring room of their own around their words, which the list takes back from the card.
    let roomy = !cx.is_reply() && node.list("c").iter().any(|n| tag(n) == "row");
    let inset = if roomy { 8.0 } else { 0.0 };
    // What stands among them gets the same.
    let among = move |n: &Value, e: El| {
        if roomy && tag(n) != "row" {
            col().w_full().px(8.0).py(4.0).child(e)
        } else {
            e
        }
    };
    let lined = props(node)["lined"].as_bool().unwrap_or_else(|| {
        node["c"]
            .as_array()
            .is_some_and(|xs| xs.iter().all(|i| tag(i) == "row"))
    });
    // A row's own margin is not added to the card's.
    let above = if cx.card.is_some() { inset / 2.0 } else { 0.0 };
    let stack = |c: El| c.self_stretch().mx(-inset).my(-above);
    let build = || {
        let cx = &Cx {
            rows: (!cx.is_reply()).then(|| row_fit(cx, node.list("c"))),
            ..*cx
        };
        if let Some(rows) = node["c"].as_array()
            && rows.len() > 32
            && cx.connector_kind.is_some()
        {
            let (id, kit, room) = (cx.id.to_owned(), k.clone(), cx.room);
            let card = cx.card.map(|c| json!({"p": props(c)}));
            let (path, key_path, rows) = (path.to_owned(), path.to_owned(), Arc::new(rows.clone()));
            let fit = cx.rows;
            return stack(crate::view::virtual_column()).virtual_rows(
                rows.len(),
                46.0,
                move |_: &State, i| format!("widget-slot-{key_path}.{i}").into(),
                move |s: &State, i| {
                    let cx = Cx {
                        rows: fit,
                        ..Cx::widget(s, &kit, &id, room, card.as_ref())
                    };
                    let r = &rows[i];
                    crate::view::readable::readable(
                        col()
                            .w_full()
                            .children(
                                (lined && i > 0)
                                    .then(|| el().w_full().px(8.0).child(T::hairline(&kit))),
                            )
                            .child(among(r, part(&cx, r, &child_path(&path, i, r)))),
                    )
                },
            );
        }
        let parts = children(cx, node, path);
        let parts = if roomy {
            node.list("c")
                .iter()
                .filter(|n| placed(cx, n))
                .zip(parts)
                .map(|(n, e)| among(n, e))
                .collect()
        } else {
            parts
        };
        if lined {
            intersperse(stack(col()), parts, || {
                el().w_full().px(inset).child(T::hairline(k))
            })
        } else {
            stack(col()).children(parts)
        }
    };
    if !cx.is_reply()
        && let Some(card) = cx.card
    {
        cw::project_rows(cx.s, k, cx.id, card, key, build)
    } else {
        build()
    }
}

fn status_group(cx: &Cx, node: &Value, path: &str) -> El {
    let (k, face, items) = (cx.k, font(cx.k, 13.0, 500.0), node.list("c"));
    let width = items
        .iter()
        .map(|i| text_width(str_of(i, "value").unwrap_or_default(), face) + 25.0)
        .fold(64.0, f32::max);
    // A name a few points too wide folds: that reads better than one state to a line.
    let fold = if cx.is_reply() { 0.0 } else { GAP };
    let fit = ((cx.room + fold + GAP) / (width + GAP)) as usize;
    let cols = if fit >= items.len()
        && (items.len() < 4 || !cx.id.is_empty() && !island_dock::narrow(cx.s))
    {
        items.len()
    } else {
        fit.clamp(1, 2)
    };
    let line =
        el().w_full()
            .gaps(3.0, GAP)
            .equal_columns(cols)
            .children(items.iter().enumerate().map(|(i, item)| {
                status_line(
                    k,
                    str_of(item, "value").unwrap_or_default(),
                    str_of(item, "tone"),
                )
                .key(format!("widget-badge-{}", child_path(path, i, item)))
            }));
    if cx.in_bubble() {
        cx.block().px(10.0).py(8.0).child(line)
    } else {
        line
    }
}

fn status(cx: &Cx, node: &Value, field: &str) -> El {
    let (label, color) = (
        str_of(node, field).unwrap_or_default(),
        str_of(node, "tone"),
    );
    if cx.is_reply() {
        status_line(cx.k, label, color)
    } else {
        badge(label, tone(color), cx.k)
    }
}

/// A state beside the mark a progress list gives it.
fn status_line(k: &Kit, label: &str, color: Option<&str>) -> El {
    row()
        .shrink()
        .min_h(20.0)
        .gap(6.0)
        .center_y()
        .role("status")
        .label(label.to_owned())
        .child(state_mark(k, color).a11y_hidden())
        .child(
            wtxt(k, 13.0, 500.0, k.c.text_base, label.to_owned())
                .shrink()
                .a11y_hidden(),
        )
}

fn reply_actions(node: &Value) -> bool {
    let cells = node.list("c");
    is_group(tag(node))
        && cells.iter().any(|v| tag(v) == "button")
        && cells.iter().all(|v| matches!(tag(v), "button" | "spacer"))
}

fn actions(node: &Value) -> bool {
    matches!(tag(node), "columns" | "spread")
        && node["c"].as_array().is_some_and(|items| {
            let cells = if items.last().is_some_and(|l| tag(l) == "spacer") {
                &items[..items.len() - 1]
            } else {
                items
            };
            cells.len() > 1 && cells.iter().all(|i| matches!(tag(i), "button" | "link"))
        })
}

fn action_group(cx: &Cx, node: &Value, path: &str, tail: Option<(String, &Value)>) -> El {
    let (k, face) = (cx.k, font(cx.k, 12.0, 550.0));
    let label = |i| {
        str_of(i, "label")
            .or_else(|| str_of(i, "url"))
            .unwrap_or_default()
    };
    let actions: Vec<_> = node
        .list("c")
        .iter()
        .enumerate()
        .filter(|(_, i)| tag(i) != "spacer")
        .map(|(idx, i)| (child_path(path, idx, i), i))
        .chain(tail)
        .map(|(key, item)| {
            let icon_w = if str_of(item, "icon").is_some() {
                19.0
            } else {
                0.0
            };
            let w = (text_width(label(item), face) + 12.0 + icon_w)
                .clamp(48.0, 160.0)
                .min(cx.room.max(0.0));
            (key, item, w)
        })
        .collect();
    let one_line = actions.iter().map(|(_, _, w)| w).sum::<f32>() <= cx.room;
    let count = actions.len();
    let mut group = wrap_row(0.0)
        .fill(T::tint(k))
        .radius(R::MD)
        .clip_rounded(R::MD);
    for (index, (key, item, width)) in actions.into_iter().enumerate() {
        let link = tag(item) == "link";
        let (kind, words) = (if link { "link" } else { "button" }, label(item).to_owned());
        let color = if props(item)["tone"] == "danger" {
            T::danger(k)
        } else if link || props(item)["variant"] == "primary" {
            k.c.text_accent
        } else {
            k.c.text_base
        };
        let sep = (one_line && index > 0).then(|| {
            el().absolute(0.0, 9.0)
                .size(1.0, 14.0)
                .fill(T::separator(k))
                .a11y_hidden()
        });
        let corners = if !one_line {
            [0.0; 4]
        } else if count <= 1 {
            [R::MD; 4]
        } else if index == 0 {
            [R::MD, 0.0, 0.0, R::MD]
        } else if index + 1 == count {
            [0.0, R::MD, R::MD, 0.0]
        } else {
            [0.0; 4]
        };
        let cell = flex(
            row()
                .key(format!("widget-{kind}-{key}"))
                .role(kind)
                .label(words.clone()),
        )
        .min_w(width)
        .min_h(32.0)
        .px(6.0)
        .gap(5.0)
        .center()
        .children(sep)
        .children(
            str_of(item, "icon")
                .and_then(glyph)
                .map(|g| ico(g, 14.0, color)),
        )
        .children((!words.is_empty()).then(|| stxt(face, color, words).min_w(0.0).wrap_anywhere()));
        let active_cell =
            |cell: El| lr::boxed(k, keeps_typing(cx, cell).focusable(true)).corners(corners);
        group = group.child(if link {
            let (url, id) = (prop_str(item, "url"), cx.id.to_owned());
            active_cell(cell).on_press(move |s: &mut State| super::open_url(s, &id, url.clone()))
        } else if let Some(h) = handler(item, "press")
            && props(item)["disabled"] != true
        {
            active_cell(cell).on_press(fire_on(cx, h, Value::Null))
        } else {
            cell.corners(corners).disabled(true).opacity(0.45)
        });
    }
    group
}

fn tone(name: Option<&str>) -> Tone {
    match name {
        Some("success") => Tone::Success,
        Some("warning") => Tone::Warning,
        Some("danger") => Tone::Danger,
        Some("iris" | "info") => Tone::Iris,
        _ => Tone::Plain,
    }
}

fn card(cx: &Cx, node: &Value, path: &str, title: Option<&str>) -> El {
    let (k, reply) = (cx.k, cx.is_reply());
    let mut body = if reply {
        col()
    } else {
        T::raise_on(k, col(), T::face_fill(k))
            .padding(12.0)
            .radius(R::MD)
    }
    .w_full()
    .gap(if reply { GAP * 1.5 } else { GAP });
    if let Some(cover) = str_of(node, "cover") {
        let f = el()
            .self_stretch()
            .aspect_ratio(16.0 / 9.0)
            .fill(mat(k, false))
            .mx(-12.0)
            .mt(-12.0)
            .corners([R::MD, R::MD, 0.0, 0.0])
            .clip_corners([R::MD, R::MD, 0.0, 0.0]);
        body = body.child(shown(f, fetched(cx, cover), SurfaceFit::Fill, None));
    }
    let hero = str_of(node, "hero");
    let mark = str_of(node, "icon").and_then(glyph);
    // What a card is about stands over it: without a title that is its source.
    let named = str_of(node, "source").filter(|_| !reply && title.is_none());
    // The card is dragged by the words over it.
    let held = |words: El| {
        if carries(cx) {
            words.unselectable()
        } else {
            words
        }
    };
    if let Some(name) = named {
        body = body.child(
            hrow(6.0)
                .children(str_of(node, "logo").map(|l| logo(cx, l, false, None)))
                .children(mark.map(|g| ico(g, 14.0, k.c.icon_base)))
                .child(grow(held(wtxt(
                    k,
                    14.0,
                    600.0,
                    k.c.text_base,
                    name.to_owned(),
                )))),
        );
    }
    let mut shut = false;
    if let Some(title) = title {
        let words = held(wtxt(k, 14.0, 600.0, k.c.text_base, title.to_owned()));
        let reset = title_reset(cx, node).then(|| answers::reset_icon(cx.s, k, cx.id));
        let title_row = match answers::folds(node).then(|| str_of(node, "fold").unwrap_or(path)) {
            None if reply => match cx.handle {
                Some(h) => hrow(GAP).justify_between().child(h.clone()).children(reset),
                None => panels::heading_text(k, title.to_owned(), reset),
            },
            None => words,
            Some(fold) => {
                let (toggled, flip) = cw::folding(cx.s, cx.id, fold);
                shut = (props(node)["folded"] == true) ^ toggled;
                keeps_typing(cx, row())
                    .key(format!("widget-fold-{path}"))
                    .role("button")
                    .label(title.to_owned())
                    .expanded(!shut)
                    .focusable(true)
                    .px(6.0)
                    .gap(8.0)
                    .center_y()
                    .radius(R::XS)
                    .hover(T::hover_fill(k))
                    .focus_halo(k, R::XS)
                    .child(grow(words))
                    .child(crate::view::disclosure_chevron(k, !shut))
                    .on_press(flip)
                    .mx(-6.0)
                    .self_stretch()
            }
        };
        let pin = str_of(node, "repository").filter(|r| {
            cx.connector_kind
                .is_some_and(|kind| cw::has_project(cx.s, kind, r))
        });
        body = body.child(match pin {
            Some(repo) => row().center_y().gap(8.0).child(grow(title_row)).child(
                island_dock::glance::pin_button(
                    cx.s,
                    k,
                    &format!("widget-project-bookmark-{path}"),
                    island_dock::glance::Destination::Repository {
                        pane: cx.id.into(),
                        repo: repo.into(),
                    },
                ),
            ),
            None => title_row,
        });
    }
    if let Some(hero) = hero {
        body = body.child(
            ntxt(
                k,
                if reply { 20.0 } else { 32.0 },
                600.0,
                k.c.text_base,
                hero.to_owned(),
            )
            .wrap_anywhere(),
        );
    }
    if !shut {
        let inside = Cx {
            card: Some(node),
            handle: None,
            room: cx.room - if reply { 0.0 } else { 24.0 },
            ..*cx
        };
        body = body.children(children(&inside, node, path));
    }
    if reply && (mark.is_some() || str_of(node, "source").is_some()) {
        body = body.child(
            cx.block().px(SIDE).py(8.0).child(
                hrow(6.0)
                    .children(mark.map(|g| ico(g, 14.0, k.c.icon_base)))
                    .child(grow(wmuted(k, 13.0, prop_str(node, "source")))),
            ),
        );
    } else if !reply
        && named.is_none()
        && ["source", "logo", "icon"]
            .iter()
            .any(|k| str_of(node, k).is_some())
    {
        body = body.child(
            row()
                .gap(6.0)
                .center_y()
                .children(str_of(node, "logo").map(|l| logo(cx, l, false, None)))
                .children(mark.map(|g| ico(g, 14.0, k.c.icon_base)))
                .children(str_of(node, "source").map(|w| {
                    txt(k, 12.0, 500.0, k.c.text_muted, w.to_owned())
                        .min_w(0.0)
                        .max_lines(1)
                })),
        );
    }
    let press = handler(node, "press");
    if let Some(h) = press {
        body = keeps_typing(cx, crate::view::readable::on_key(body))
            .role("button")
            .focusable(true)
            .focus_halo(k, R::MD)
            .hover(T::hover_fill(k))
            .on_press(fire_on(cx, h, Value::Null));
    }
    let source = if cx.s.widgets.live.contains_key(cx.id) {
        CarrySource::LivePath(format!("widget-card-{path}"))
    } else {
        CarrySource::Card(node.clone())
    };
    carry(cx, body, source, None, press.is_none())
}

fn card_title(card: &Value) -> Option<&str> {
    str_of(card, "title").or_else(|| str_of(card, "source"))
}

enum CarrySource {
    LivePath(String),
    Card(Value),
    Row { source: Option<String>, node: Value },
}

type CarryPayload = (
    String,
    String,
    [String; 3],
    crate::composition::WidgetCard,
    Option<String>,
);

fn build_carry(src: &CarrySource, s: &State, id: &str) -> CarryPayload {
    let owned;
    let card: &Value = match src {
        CarrySource::LivePath(key) => s
            .widgets
            .live
            .get(id)
            .and_then(|l| find(&l.tree, key))
            .unwrap_or(&Value::Null),
        CarrySource::Card(v) => v,
        CarrySource::Row { source, node } => {
            owned = json!({"t": "card", "p": {"source": source}, "c": [node]});
            &owned
        }
    };
    let item = island(s, id);
    let name = item.map_or("", |i| s_or(&i["name"])).to_owned();
    let kind = item
        .and_then(crate::view::connector_widget::kind)
        .unwrap_or("widget");
    let mut face = ["source", "title", "hero"].map(|k| prop_str(card, k));
    if let Some(t) = card["c"][0]["p"]["title"]
        .as_str()
        .filter(|_| face[1].is_empty())
    {
        face[1] = t.to_owned();
    }
    if face.iter().all(String::is_empty) {
        face[1] = name.clone();
    }
    let repo = matches!(kind, "github" | "team-github")
        .then(|| str_of(card, "repository").map(str::to_owned))
        .flatten();
    let desc = crate::view::source_card::describe(kind, card, &name);
    (name, markdown(card), face, desc, repo)
}

fn carry_card(cx: &Cx, e: El, node: &Value, inert: bool) -> El {
    let Some(card) = (!cx.is_reply() && !cx.id.is_empty() && !cx.read_only)
        .then_some(cx.card)
        .flatten()
    else {
        return e;
    };
    carry(
        cx,
        e,
        CarrySource::Row {
            source: card_title(card).map(str::to_owned),
            node: node.clone(),
        },
        handler(card, "press").filter(|_| inert),
        inert,
    )
}

/// Whether a card here can be dragged into the chat.
fn carries(cx: &Cx) -> bool {
    !(cx.is_reply() || cx.id.is_empty() || cx.read_only)
}

/// `inert`: nothing opens when `body` is clicked.
fn carry(cx: &Cx, body: El, source: CarrySource, press: Option<u64>, inert: bool) -> El {
    if !carries(cx) {
        return body;
    }
    let (id, run, session) = (
        cx.id.to_owned(),
        run_scope(cx.s, cx.id),
        cx.s.backend_session,
    );
    let payload: OnceCell<CarryPayload> = OnceCell::new();
    // Words in a card that opens stay part of its press: a mouse drag there carries it.
    let body = if inert && press.is_none() {
        crate::view::readable::words_before_drag(body)
    } else {
        body
    };
    body.touch_drag_axis(true)
        .on_drag(move |s: &mut State, d, tx| {
            let loc = chat_drop::locate(s, d, tx);
            match d.phase {
                Phase::Move if d.dx.hypot(d.dy) >= 6.0 || s.card_carried.is_some() => {
                    let (name, quote, face, card, _) =
                        payload.get_or_init(|| build_carry(&source, s, &id));
                    chat_drop::track_cross(s, loc.workbench, d, tx, |_| {
                        Some(chat_drop::Item::Card {
                            island: id.clone(),
                            name: name.clone(),
                            quote: quote.clone(),
                            card: card.clone(),
                        })
                    });
                    s.carry_window = Some(loc.owner);
                    s.card_carried = Some((loc.chip, face.clone()));
                    tx.instant();
                }
                Phase::Up => {
                    let carried = s.card_carried.take().is_some();
                    s.carry_window = None;
                    if !carried {
                        if !d.cancelled()
                            && let Some(h) = press
                        {
                            super::fire(s, run.as_ref(), &id, h, Value::Null);
                        }
                        return;
                    }
                    let mut cancelled = d.cancelled() || session != s.backend_session;
                    if !cancelled
                        && let Some(repo) = payload
                            .get_or_init(|| build_carry(&source, s, &id))
                            .4
                            .as_deref()
                        && let Some(at) = loc.workbench
                    {
                        cancelled = island_dock::glance::drop_repository(s, &id, repo, at);
                    }
                    chat_drop::finish(s, loc.workbench, d, cancelled, tx);
                }
                _ => {}
            }
        })
}

pub(in crate::view) fn carried(s: &State, k: &Kit, width: f32) -> Option<[El; 2]> {
    let (point, [source, title, hero]) = s.card_carried.as_ref()?;
    let line = |w: &String, style, c, lines| {
        (!w.is_empty()).then(|| {
            stxt(style, c, w.clone())
                .wrap_anywhere()
                .max_lines(lines)
                .max_w((width - 24.0).max(0.0))
        })
    };
    Some(super::super::drag_preview(
        s,
        k,
        "widget-card-carried",
        *point,
        col()
            .gap(2.0)
            .max_w(width)
            .px(12.0)
            .py(10.0)
            .radius(R::MD)
            .fill(T::raised_fill(k))
            .children(line(source, font(k, 12.0, 500.0), k.c.text_muted, 1))
            .children(line(title, font(k, 13.0, 600.0), k.c.text_base, 2))
            .children(line(hero, tnum_font(k, 20.0, 600.0), k.c.text_base, 1)),
    ))
}

// ---------------------------------------------------------------------------
// Text, icons, checkboxes, toggles, list rows, stats, buttons
// ---------------------------------------------------------------------------

fn words(cx: &Cx, node: &Value) -> El {
    let (k, reply, p) = (cx.k, cx.is_reply(), props(node));
    let (size, weight, figures) = match p["size"].as_str() {
        Some("small") => (12.0, 400.0, false),
        Some("stat") => (if reply { 15.0 } else { 20.0 }, 600.0, true),
        Some("hero") => (if reply { 20.0 } else { 32.0 }, 600.0, true),
        _ => (13.0, 400.0, false),
    };
    let face = font(k, size, if p["tone"] == "strong" { 600.0 } else { weight });
    let mut e = text(p["value"].as_str().unwrap_or_default().to_owned())
        .font(if figures { T::tnum(face) } else { face })
        .color(match p["tone"].as_str() {
            Some("muted") => k.c.text_muted,
            Some("strong") | None => k.c.text_base,
            tone => ink(k, tone).unwrap_or(k.c.text_base),
        })
        .wrap_anywhere();
    if let Some(lines) = p["clamp"].as_u64().filter(|n| *n > 0) {
        e = e.max_lines(lines as usize);
    }
    match p["align"].as_str() {
        Some("center") => e.w_full().align(rune::Align::Center),
        Some("end") => e.w_full().align(rune::Align::End),
        _ => e,
    }
}

macro_rules! icon_table {
    ($name:expr; $($k:literal => $v:expr),* $(,)?) => {
        match $name { $($k => Some(&$v),)* _ => None }
    };
}

/// The names `icon` takes; widget/prelude.js lists the same ones.
fn glyph(name: &str) -> Option<&'static rune::Icon> {
    use super::super::{icons as i, panels::icons as p};
    icon_table!(name;
        "search" => i::SEARCH, "plus" => i::PLUS, "check" => i::CHECK, "x" => i::X,
        "sparkles" => i::STAR, "star" => i::STAR, "smile" => i::SMILE,
        "thumbs-up" => i::THUMBS_UP, "thumbs-down" => i::THUMBS_DOWN, "gift" => i::GIFT,
        "trophy" => i::TROPHY, "zap" => i::ZAP, "snowflake" => i::SNOWFLAKE, "paw" => i::PAW,
        "user" => i::USER, "bot" => p::BOT, "calendar" => i::CALENDAR_DAYS,
        "calendar-clock" => p::CALENDAR_CLOCK, "chart" => i::CHART_COLUMN,
        "trending-up" => i::TRENDING_UP, "dashboard" => i::LAYOUT_DASHBOARD,
        "grid" => i::GRID2_X2, "list-checks" => i::LIST_CHECKS, "sliders" => i::SLIDERS_HORIZONTAL,
        "mail" => p::MAIL, "inbox" => i::INBOX, "send" => i::SEND, "reply" => i::REPLY,
        "archive" => i::ARCHIVE, "trash" => i::TRASH_2, "file" => i::FILE,
        "file-text" => p::FILE_TEXT, "folder" => p::FOLDER, "paperclip" => i::PAPERCLIP,
        "copy" => i::COPY, "pencil" => p::PENCIL, "newspaper" => i::NEWSPAPER,
        "download" => i::DOWNLOAD, "upload" => i::UPLOAD, "refresh" => i::REFRESH,
        "repeat" => i::REPEAT, "store" => i::STORE, "credit-card" => i::CARD, "boxes" => p::BOXES,
        "palette" => p::PALETTE, "shield-check" => p::SHIELD_CHECK, "globe" => i::GLOBE,
        "terminal" => i::TERMINAL, "alert" => i::TRIANGLE_ALERT, "alert-circle" => i::CIRCLE_ALERT,
        "arrow-left" => i::ARROW_LEFT, "arrow-up" => i::ARROW_UP, "chevron-left" => p::CHEVRON_LEFT,
        "chevron-right" => i::CHEVRON_RIGHT, "chevron-down" => i::CHEVRON_DOWN,
        "clock" => i::CLOCK, "play" => i::PLAY, "pause" => i::PAUSE, "bell" => i::BELL,
        "flame" => i::FLAME, "heart" => i::HEART, "sun" => i::SUN, "moon" => i::MOON,
        "bookmark" => i::BOOKMARK, "filter" => i::FILTER, "link" => i::HYPERLINK,
        "volume" => i::VOLUME,
    )
}

fn icon(k: &Kit, node: &Value) -> El {
    let p = props(node);
    let Some(g) = str_of(node, "name").and_then(glyph) else {
        return el();
    };
    let size = match p["size"].as_str() {
        Some("small") => 14.0,
        Some("large") => 24.0,
        _ => 16.0,
    };
    rune::icon(g, size).color(ink(k, p["tone"].as_str()).unwrap_or(k.c.text_base))
}

fn toggle(cx: &Cx, node: &Value) -> T::Toggle {
    let on = props(node)["value"] == true;
    let t = T::Toggle::new(on).label(str_of(node, "label").unwrap_or_default());
    match field_event(cx, node, "change") {
        Some(f) => t.on_toggle(move |s: &mut State| f(s, Value::Bool(!on))),
        None => t.disabled(true),
    }
}

fn check(cx: &Cx, node: &Value, worded: bool) -> El {
    let (k, reply, on) = (cx.k, cx.is_reply(), props(node)["value"] == true);
    let label = str_of(node, "label").unwrap_or_default();
    let done = on && !(reply && node["p"]["option"] == true);
    let mut e = row()
        .role("checkbox")
        .label(label.to_owned())
        .checked(on)
        .gap(8.0)
        .center_y()
        .radius(R::MD)
        .child(super::super::checkbox::mark(k, on));
    if worded {
        let color = if done { k.c.text_muted } else { k.c.text_base };
        let mut words =
            grow(txt(k, 13.0, 400.0, color, label.to_owned()).wrap_anywhere()).a11y_hidden();
        if done {
            words = words.strike(0, label.len(), None);
        }
        e = e
            .w_full()
            .min_h(if reply { 32.0 } else { 28.0 })
            .child(words.shrink());
        if !reply {
            // Its box lines up with the words around it; what the pointer lights stands wider.
            e = e.px(4.0).ml(-4.0);
        }
    } else if reply {
        e = e.size(32.0, 32.0).center();
    }
    match field_event(cx, node, "change") {
        Some(f) => pressable_box(cx, e).on_press(move |s: &mut State| f(s, Value::Bool(!on))),
        None => e,
    }
}

/// The text of the one text or badge a row ends with, and its width.
fn row_end(cx: &Cx, row: &Value) -> Option<f32> {
    let end = match row.list("c") {
        [] => return Some(0.0),
        [end] => end,
        _ => return None,
    };
    let words = str_of(end, "value")?;
    match tag(end) {
        "text" => Some(text_width_ceil(words, font(cx.k, 13.0, 500.0))),
        "badge" => Some(text_width_ceil(words, font(cx.k, 12.0, 600.0)) + 14.0),
        _ => None,
    }
}

fn row_fit(cx: &Cx, rows: &[Value]) -> RowFit {
    let (k, small) = (cx.k, font(cx.k, 12.0, 400.0));
    let width = |n: &Value, key: &str, face| {
        str_of(n, key).map_or(0.0, |words| text_width_ceil(words, face))
    };
    let rows = || rows.iter().filter(|n| tag(n) == "row");
    // Words too long for a column keep to their own row, or every title would pay for them.
    let most = cx.room * 0.4;
    let column = |w: f32, n: f32| if n <= most { w.max(n) } else { w };
    let figure = |n: &Value| width(n, "value", tnum_font(k, 13.0, 500.0));
    let value = rows().map(figure).fold(0.0, column);
    let ends: Option<Vec<f32>> = rows().map(|n| row_end(cx, n)).collect();
    let end = ends.map_or(0.0, |ends| ends.into_iter().fold(0.0, column));
    // A figure keeps the place of an end its row lacks, unless a title would be cut for it.
    let lacks = |n: &Value| row_end(cx, n) == Some(0.0) && str_of(n, "value").is_some();
    let marks = |n: &Value| -> f32 {
        [("icon", 24.0), ("logo", 28.0), ("image", 48.0)]
            .iter()
            .filter(|(key, _)| str_of(n, key).is_some())
            .map(|(_, w)| w)
            .sum()
    };
    let tag_w = |n: &Value| match width(n, "tag", small) {
        0.0 => 0.0,
        w => w + 24.0,
    };
    let title = |n: &Value| width(n, "title", font(k, 13.0, 500.0));
    let hold = end > 0.0
        && rows()
            .filter(|n| lacks(n))
            .all(|n| marks(n) + tag_w(n) + title(n) + figure(n).max(value) + end + 24.0 <= cx.room);
    let holds = |n: &Value| hold && lacks(n);
    let under = rows().any(|n| {
        let notes: f32 = props(n)
            .list("notes")
            .iter()
            .filter_map(|note| note[0].as_nonempty_str())
            .map(|note| text_width_ceil(note, small) + 8.0)
            .sum();
        let said = width(n, "meta", small) + notes;
        let tail = match row_end(cx, n) {
            // Only a figure keeps the place of an end its row does not have.
            Some(w) if w > 0.0 || holds(n) => w.max(end) + 8.0,
            Some(_) => 0.0,
            None => 48.0 * n.list("c").len() as f32,
        };
        // Where a place is kept, what is said folds before the title is cut.
        let least = if holds(n) {
            title(n)
        } else {
            title(n).min(120.0)
        };
        let value = figure(n).max(value) + 8.0;
        said > 0.0 && cx.room - marks(n) - tag_w(n) - tail - value - (said + 8.0) < least
    });
    RowFit {
        value,
        end,
        hold,
        under,
    }
}

fn list_row(cx: &Cx, node: &Value, path: &str) -> El {
    let (k, reply) = (cx.k, cx.is_reply());
    let fit = cx.rows.unwrap_or_default();
    let (press, open) = (
        handler(node, "press"),
        str_of(node, "open").map(str::to_owned),
    );
    let inert = press.is_none() && open.is_none();
    let (mut ends, mut has_btn, mut all_btns) = (Vec::new(), false, true);
    for (i, p) in node.list("c").iter().enumerate() {
        if placed(cx, p) {
            let b = tag(p) == "button";
            has_btn |= b;
            all_btns &= b;
            ends.push((i, p));
        }
    }
    let min_h = if !reply {
        36.0
    } else if !ends.is_empty() {
        40.0
    } else {
        32.0
    };
    let row_corner = if cx.card.is_some() && !reply {
        R::XS
    } else {
        R::MD
    };
    let mut e = if !inert {
        let row = lr::pressable_with_corner(k, false, row_corner);
        let name = row_said(node)
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        if name.is_empty() {
            row
        } else {
            row.label(name)
        }
    } else {
        hrow(8.0).px(if reply { 0.0 } else { 8.0 })
    }
    .min_h(min_h)
    .py(4.0)
    .children(str_of(node, "image").map(|img| {
        let c = if props(node)["round"] == true {
            R::PILL
        } else {
            R::XS
        };
        shown(
            rounded_box(el().size(40.0, 40.0), c, mat(k, false)),
            fetched(cx, img),
            SurfaceFit::Fill,
            None,
        )
    }))
    .children(str_of(node, "logo").map(|l| logo(cx, l, false, None)))
    .children(str_of(node, "icon").and_then(glyph).map(|g| {
        if inert {
            rune::icon(g, 16.0).color(k.c.icon_base)
        } else {
            super::super::icons::hover_glyph(g, 16.0, 1.8, [k.c.icon_base, k.c.text_accent], false)
        }
    }));
    let tag_str = str_of(node, "tag");
    let tag_el = tag_str.map(|t| {
        if reply {
            let color = ink(k, props(node)["tone"].as_str()).unwrap_or(k.c.text_muted);
            wtxt(k, 13.0, 400.0, color, t.to_owned()).shrink()
        } else {
            status(cx, node, "tag")
        }
    });
    let (words, title_face, small) = (
        str_of(node, "title").unwrap_or_default(),
        font(k, 13.0, 500.0),
        font(k, if reply { 13.0 } else { 12.0 }, 400.0),
    );
    let mut asides: Vec<_> = props(node)
        .list("notes")
        .iter()
        .filter_map(|n| {
            Some((
                n[0].as_nonempty_str()?,
                small,
                ink(k, n[1].as_str()).unwrap_or(k.c.text_muted),
            ))
        })
        .chain(str_of(node, "meta").map(|m| (m, small, k.c.text_muted)))
        .collect();
    let (mut end, mut end_w) = (None, 0.0);
    if let Some(val) = str_of(node, "value") {
        let c = ink(k, props(node)["tone"].as_str())
            .filter(|_| tag_str.is_none())
            .unwrap_or(k.c.text_base);
        let face = tnum_font(k, 13.0, 500.0);
        let vw = text_width_ceil(val, face);
        if reply && vw + 128.0 > cx.room {
            asides.push((val, face, c));
        } else {
            (end, end_w) = (Some((val, face, c)), vw + 8.0);
        }
    }
    let tag_w = tag_str.map_or(0.0, |s| text_width_ceil(s, small) + 24.0);
    let taken: f32 = [("icon", 24.0), ("logo", 40.0), ("image", 48.0)]
        .iter()
        .filter(|(p, _)| str_of(node, p).is_some())
        .map(|(_, w)| w)
        .sum::<f32>()
        + end_w
        + tag_w
        + 48.0 * ends.len() as f32;
    let left = cx.room - taken - text_width_ceil(words, title_face) - 8.0;
    let wide = |asides: &[(&str, TextStyle, Color)]| {
        asides
            .iter()
            .map(|(w, f, _)| text_width_ceil(w, *f) + 8.0)
            .sum::<f32>()
    };
    let apart = wide(&asides).min(cx.room * 0.38);
    let least = text_width_ceil(words, title_face).min(120.0);
    // Its facts fold into a narrow column of their own before they go under the title.
    let narrow = apart.min(cx.room * 0.28);
    let under = !asides.is_empty()
        && if reply {
            left < apart && cx.room - taken - narrow < least
        } else {
            // The rows of a list fold together or not at all.
            cx.rows
                .map_or_else(|| cx.room - taken - wide(&asides) < least, |fit| fit.under)
        };
    while !reply
        && asides.len() > 1
        && wide(&asides)
            > if under {
                (cx.room - taken).max(cx.room * 0.5)
            } else {
                cx.room * 0.5
            }
    {
        asides.remove(1);
    }
    let title = cx.clamp_text(
        stxt(title_face, k.c.text_base, words.to_owned()).shrink(),
        if asides.is_empty() { 2 } else { 1 },
    );
    // A short title stays in one piece; what stands beside it folds.
    let title = if reply && !under {
        title.min_w(least)
    } else {
        title
    };
    let mut line = grow(if under {
        col().gap(2.0)
    } else {
        row().gap(8.0).center_y()
    })
    .shrink()
    .child(title);
    if reply && !under {
        line = line.min_w(least + tag_w);
    }
    let aside_text =
        |(w, face, c): (&str, TextStyle, Color)| stxt(face, c, w.to_owned()).shrink().min_w(0.0);
    let tag_el = if under {
        let said = asides.drain(..).map(|(w, face, c)| {
            if reply {
                let size = title_face.size;
                aside_text((w, TextStyle { size, ..face }, c)).wrap_anywhere()
            } else {
                aside_text((w, face, c)).truncate()
            }
        });
        line = line.child(
            row()
                .w_full()
                .gaps(2.0, 8.0)
                .flex_wrap()
                .center_y()
                .children(tag_el)
                .children(said),
        );
        None
    } else {
        tag_el
    };
    let aside = (!asides.is_empty()).then(|| {
        // Up to half the row the title is the one cut.
        let whole = !reply && wide(&asides) <= cx.room * 0.5;
        let most = left.max(if whole { wide(&asides) } else { cx.room * 0.38 });
        let said = asides
            .into_iter()
            .map(|i| cx.clamp_text(aside_text(i).align(Align::End), 1));
        let box_el = row().gaps(0.0, 8.0).justify_end().children(said);
        let box_el = (if reply { box_el.flex_wrap() } else { box_el }).max_w(most);
        if whole {
            box_el.shrink_by(0.0)
        } else {
            box_el.shrink()
        }
    });
    e = e
        .child(line.children(tag_el))
        .children(aside)
        .children(end.map(|(v, face, c)| {
            stxt(face, c, v.to_owned())
                .max_lines(1)
                .min_w(fit.value)
                .align(Align::End)
        }));
    if ends.is_empty() && fit.hold && end_w > 0.0 {
        e = e.child(el().w(fit.end).shrink_by(0.0));
    }
    let separate = reply && (ends.len() > 1 || (has_btn && cx.room < 320.0));
    let (mut line, above) = if separate {
        (
            if all_btns {
                hrow(GAP).flex_wrap().justify_end()
            } else {
                col().w_full()
            },
            Some(e),
        )
    } else {
        (e, None)
    };
    for (i, child) in ends {
        let at = child_path(path, i, child);
        let control = match tag(child) {
            "toggle" if !separate => maybe_min_h(
                reply,
                keeps_typing(cx, toggle(cx, child).hide_label().build(k))
                    .key(format!("widget-toggle-{at}")),
            ),
            "check" if !separate => check(cx, child, false).key(format!("widget-check-{at}")),
            _ => part(
                &Cx {
                    in_row: !inert,
                    rows: None,
                    ..*cx
                },
                child,
                &at,
            ),
        };
        line = line.child(
            if matches!(tag(child), "toggle" | "check")
                && str_of(child, "label").is_none_or(|s| s.trim().is_empty())
                && !words.is_empty()
            {
                control.label(words.to_owned())
            } else {
                control
            },
        );
        if fit.end > 0.0
            && let Some(last) = line.children.pop()
        {
            line = line.child(
                row()
                    .min_w(fit.end)
                    .justify_end()
                    .shrink_by(0.0)
                    .child(last),
            );
        }
    }
    let e = match above {
        Some(t) => col().w_full().child(t).child(line).pb(4.0),
        None => line,
    }
    .preserve_focus_on_press(crate::view::conversation::typing(
        cx.s,
        crate::view::quota::PHONE,
    ));
    let e = if inert {
        e
    } else {
        crate::view::readable::on_key(e)
    };
    let e = match (press, open) {
        (Some(h), _) => e.on_press(fire_on(cx, h, Value::Null)),
        (None, Some(url)) => {
            let (id, row) = (cx.id.to_owned(), props(node).clone());
            e.on_press(move |s: &mut State| {
                if !cw::open(s, &id, &row) {
                    super::open_url(s, &id, url.clone());
                }
            })
        }
        _ => e,
    };
    carry_card(cx, e, node, inert)
}

fn steps(cx: &Cx, node: &Value) -> El {
    let (k, p) = (cx.k, props(node));
    let (current, items) = (
        p["current"].as_f64().unwrap_or(0.0) as usize,
        p.list("items"),
    );
    let (last, cell, face) = (
        items.len().saturating_sub(1),
        cx.room / items.len().max(1) as f32,
        font(k, 12.0, 600.0),
    );
    let vertical = cx.is_reply()
        && (cell < 40.0
            || items
                .iter()
                .any(|i| text_width(s_or(i), face) > (cell - GAP) * 2.0));
    let rail = |on: bool, shown: bool| {
        let c = if !shown {
            Color::TRANSPARENT
        } else if on {
            T::accent_line(k, k.c.bg_accent)
        } else {
            k.c.text_muted.alpha(0.22)
        };
        el().grow(1.0).h(2.0).fill(c).a11y_hidden()
    };
    let d = if cx.is_reply() && items.len() >= 10 {
        (text_width_ceil(&items.len().to_string(), T::tnum(face)) + 6.0).max(18.0)
    } else {
        18.0
    };
    let mut list = if vertical { col() } else { row().items_start() }.w_full();
    for (i, name) in items.iter().enumerate() {
        let reached = i <= current;
        let step_dot = row()
            .size(d, d)
            .radius(R::PILL)
            .center()
            .fill(if reached { k.c.bg_accent } else { T::tint(k) })
            .child(if i < current {
                ico(k.glyph.check, 13.0, k.c.knob_on)
            } else {
                ntxt(
                    k,
                    12.0,
                    600.0,
                    if reached { k.c.knob_on } else { k.c.text_muted },
                    (i + 1).to_string(),
                )
            });
        let (w, c) = if i == current {
            (600.0, k.c.text_base)
        } else {
            (400.0, k.c.text_muted)
        };
        let label = wtxt(k, 12.0, w, c, s_or(name).to_owned());
        list = list.child(if vertical {
            hrow(GAP).min_h(32.0).child(step_dot).child(label.shrink())
        } else {
            flex(col())
                .gap(4.0)
                .child(
                    hrow(4.0)
                        .child(rail(reached, i > 0))
                        .child(step_dot)
                        .child(rail(i < current, i < last)),
                )
                .child(cx.clamp_text(label, 2).w_full().align(Align::Center))
        });
    }
    list.role("list")
}

fn icon_caption(node: &Value) -> bool {
    matches!(node.list("c"), [a, b] if matches!((tag(a), tag(b)), ("icon", "text") | ("text", "icon")))
}

fn reply_cell(cx: &Cx, node: &Value, min: f32) -> f32 {
    node.list("c").iter().fold(min, |w, cell| match tag(cell) {
        "stat" => w.max(128.0).max(text_width_ceil(
            &stat_amount(cell, true),
            tnum_font(cx.k, 13.0, 400.0),
        )),
        "input" => w.max(128.0).max(
            text_width_ceil(str_of(cell, "label").unwrap_or_default(), label_font(cx.k)).min(240.0),
        ),
        "slider" | "select" | "filter" | "toggle" | "check" | "details" | "progress" | "ring" => {
            w.max(128.0)
        }
        "line" | "bars" => w.max(160.0),
        _ => w,
    })
}

fn stat_amount(node: &Value, reply: bool) -> String {
    let value = str_of(node, "value").unwrap_or_default();
    if reply
        && let Some((number, unit)) = value.split_once(' ')
        && unit.len() == 3
        && unit.bytes().all(|b| b.is_ascii_uppercase())
        && let digits = number.strip_prefix('-').unwrap_or(number)
        && digits.split('.').next().is_some_and(|n| n.len() > 3)
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && digits.parse::<f64>().is_ok()
    {
        format!(
            "{}{} {unit}",
            if number.starts_with('-') { "-" } else { "" },
            super::super::money::grouped(digits)
        )
    } else {
        value.to_owned()
    }
}

fn stat_key(node: &Value) -> bool {
    props(node)["selected"] == true || handler(node, "press").is_some()
}

/// Figures side by side, as many to a line as their words need. Lines are even where they can
/// be; on keys a short last line fills up, so no place is left open.
fn figure_group(cx: &Cx, node: &Value, path: &str) -> El {
    let (k, cells) = (cx.k, node.list("c"));
    let keys = cx.card.is_none() || cells.iter().any(stat_key);
    let need = cells
        .iter()
        .map(|c| {
            text_width_ceil(&stat_amount(c, false), tnum_font(k, 20.0, 600.0)).max(text_width_ceil(
                str_of(c, "label").unwrap_or_default(),
                font(k, 12.0, 400.0),
            ))
        })
        .fold(0.0, f32::max)
        + if keys { 20.0 } else { 0.0 };
    let need = if keys { need.max(72.0) } else { need };
    let fit = ((cx.room + GAP) / (need + GAP)) as usize;
    let count = cells.len();
    // As few lines as they fit on, and of those the ones that leave the fewest places open.
    let cols = (1..=fit.clamp(1, count))
        .rev()
        .min_by_key(|c| (count.div_ceil(*c), (c - count % c) % c))
        .unwrap_or(1);
    let inside = Cx {
        keys,
        ..cx.with_room(each_of(cx, cols))
    };
    // The cells stay direct children, so one keeps its focus when their number to a line changes.
    let cells = children(&inside, node, path).into_iter();
    if keys {
        let least = (inside.room - 0.5).max(0.0);
        row()
            .w_full()
            .gap(GAP)
            .flex_wrap()
            .children(cells.map(|c| c.min_w(least).grow(1.0)))
    } else {
        el().w_full()
            .gaps(GAP * 1.5, GAP)
            .equal_columns(cols)
            .children(cells.map(|c| c.min_w(0.0)))
    }
}

fn stat(cx: &Cx, node: &Value) -> El {
    let (k, amount, label, selected) = (
        cx.k,
        stat_amount(node, cx.is_reply()),
        str_of(node, "label").unwrap_or_default(),
        props(node)["selected"] == true,
    );
    if cx.is_reply() {
        return readout(cx, label, amount, 0.0);
    }
    let fill = if selected {
        T::accent_wash(k, T::face_fill(k))
    } else {
        T::face_fill(k)
    };
    // On a card a figure is read, not pressed: no second card under it.
    let flat = cx.card.is_some() && !cx.keys && !stat_key(node);
    let corner = if cx.card.is_some() { R::XS } else { R::MD };
    let mut e = if flat {
        col().min_w(0.0)
    } else {
        T::raise_on(k, col(), fill)
            .px(10.0)
            .py(8.0)
            .radius(corner)
            .min_w(72.0)
    }
    .shrink()
    .gap(2.0)
    .child(muted(k, 12.0, label.to_owned()).max_lines(1))
    .child({
        let whole = text_width_ceil(&amount, tnum_font(k, 20.0, 600.0));
        let room = cx.room - if flat { 0.0 } else { 20.0 };
        ntxt(k, 20.0, 600.0, k.c.text_base, amount)
            .min_w(if whole <= room { whole } else { 0.0 })
            .wrap_anywhere()
    });
    if selected {
        e = e.border(1.0, k.c.border_focus);
    }
    match handler(node, "press") {
        Some(h) => carry_card(
            cx,
            lr::states_with_corner(
                k,
                keeps_typing(cx, crate::view::readable::on_key(e).role("button")).focusable(true),
                false,
                corner,
            )
            .on_press(fire_on(cx, h, Value::Null)),
            node,
            false,
        ),
        None => e,
    }
}

fn button(cx: &Cx, node: &Value) -> El {
    use rune_kit::ButtonVariant as V;
    let p = props(node);
    if let Some((root, owner)) = cx.reply {
        return keeps_typing(
            cx,
            answers::button(cx.s, cx.k, (cx.id, cx.pane), root, owner, p, cx.card_facts),
        );
    }
    let variant = if p["tone"] == "danger" {
        V::Danger
    } else if p["variant"] == "primary" {
        V::Submit
    } else {
        V::Neutral
    };
    let label = prop_str(node, "label");
    let mut b = T::Button::new(label.clone())
        .variant(variant)
        .control_size(rune_kit::ControlSize::Small);
    if let Some(g) = str_of(node, "icon").and_then(glyph) {
        b = b.label_with(move |style, c| {
            row()
                .gap(5.0)
                .center_y()
                .child(rune::icon(g, 14.0).color(c))
                .children((!label.is_empty()).then(|| stxt(style, c, label).max_lines(1)))
        });
    }
    match handler(node, "press") {
        Some(h) if p["disabled"] != true => b = b.on_press(fire_on(cx, h, Value::Null)),
        _ if cx.in_row => return b.disabled(true).build(cx.k),
        _ => b = b.disabled(true),
    }
    keeps_typing(cx, b.build(cx.k))
}

fn edit_key(cx: &Cx, key: &str) -> String {
    format!("{}\n{key}", cx.id)
}
fn caption_width(k: &Kit, label: &str) -> f32 {
    text_width_ceil(label, label_font(k)).max(88.0)
}

fn follows(
    store: String,
    value: String,
) -> impl for<'a> Fn(&'a mut State) -> &'a mut TextEdit + Clone + 'static {
    move |s| {
        let edit = s
            .edits
            .entry(store.clone())
            .or_insert_with(|| TextEdit::new(&value));
        if !edit.focused && edit.text != value {
            *edit = TextEdit::new(&value);
        }
        edit
    }
}

const FIELD_GAP: f32 = super::super::field::BETWEEN;
const CONTROL_FLOOR: f32 = super::super::field::CONTROL;

fn caption_column(cx: &Cx, label: &str, minimum: f32) -> f32 {
    let minimum = minimum.max(CONTROL_FLOOR);
    let s = cx.shared_caption;
    if s > 0.0 && s + FIELD_GAP + minimum <= cx.room && s <= cx.room * 0.4 {
        s
    } else if 88.0 + FIELD_GAP + minimum <= cx.room {
        caption_width(cx.k, label)
    } else {
        text_width_ceil(label, label_font(cx.k)).max(56.0)
    }
}

fn captioned(cx: &Cx, title: Option<&str>, field: El, minimum: f32) -> El {
    let Some(label) = title.filter(|l| !l.trim().is_empty()) else {
        return field;
    };
    let minimum = minimum.max(CONTROL_FLOOR);
    let words = stxt(label_font(cx.k), cx.k.c.text_base, label.to_owned())
        .wrap_anywhere()
        .a11y_hidden();
    let caption = caption_column(cx, label, minimum);
    if cx.room >= caption + FIELD_GAP + minimum {
        let line = |e: El| e.min_h(32.0).center_y();
        return row()
            .w_full()
            .gap(FIELD_GAP)
            .items_start()
            .child(line(row().w(caption)).child(words.min_w(0.0)))
            .child(line(grow(row())).justify_end().child(field));
    }
    vcol(4.0).child(words).child(field)
}

fn input(cx: &Cx, node: &Value, key: &str) -> El {
    let p = props(node);
    let value = match &p["value"] {
        Value::String(v) => v.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let store = edit_key(cx, key);
    let edit =
        cx.s.edits
            .get(&store)
            .filter(|e| e.focused)
            .cloned()
            .unwrap_or_else(|| TextEdit::new(&value));
    let (local, multiline) = (cx.is_reply(), p["kind"] == "multiline");
    let number = !local && p["kind"] == "number";
    let (edit_store, change_store, submit_store) = (store.clone(), store.clone(), store);
    let fb = str_of(node, "placeholder")
        .or_else(|| str_of(node, "label"))
        .unwrap_or_default();
    let (hint, inside) = if local {
        (
            str_of(node, "label").unwrap_or(fb).to_owned(),
            prop_str(node, "placeholder"),
        )
    } else {
        (fb.to_owned(), fb.to_owned())
    };
    let editing = follows(edit_store, value);
    let fire_with = |event: &str, store: String| {
        field_event(cx, node, event).map(move |f| {
            move |s: &mut State, _: &mut rune::Tx| {
                let text = s
                    .edits
                    .get(&store)
                    .map(|e| e.text.clone())
                    .unwrap_or_default();
                let value = match text.trim().parse::<f64>() {
                    Ok(n) if number => json!(n),
                    _ => Value::String(text),
                };
                if local
                    && let Some(t) = value.as_str()
                    && (t.len() > reply::INPUT_BYTES || crate::composition::protected_chat_text(t))
                {
                    s.edits.remove(&store);
                    s.error = Some(if t.len() > reply::INPUT_BYTES {
                        genmubot_client_core::i18n::t_server(&format!(
                            "太长了，最多 {} KB",
                            reply::INPUT_BYTES / 1024
                        ))
                    } else {
                        crate::composition::protected_chat_notice()
                    });
                    return;
                }
                f(s, value);
            }
        })
    };
    let (changed, submitted) = (
        fire_with("change", change_store),
        fire_with("submit", submit_store),
    );
    macro_rules! wire {
        ($field:expr) => {{
            let mut f = $field
                .label(hint)
                .placeholder(inside)
                .width(None)
                .on_edit(editing);
            if let Some(cb) = changed {
                f = f.on_change(cb);
            }
            if let Some(cb) = submitted {
                f = f.on_submit(cb);
            }
            f
        }};
    }
    let built = if multiline {
        let (line, typing) = (editing.clone(), changed.clone());
        let mut area = wire!(rune_kit::TextArea::new(&edit).auto_grow(3, 8)).on_key(
            move |s: &mut State, ev, tx| {
                if ev.key != rune::Key::Enter || ev.mods.cmd || ev.mods.ctrl {
                    return false;
                }
                line(s).insert("\n");
                if let Some(t) = &typing {
                    t(s, tx);
                }
                true
            },
        );
        if local {
            area = area.wrap_anywhere().plain();
        }
        area.build(cx.k)
    } else {
        let mut field = wire!(TextInput::new(&edit));
        if p["kind"] == "password" {
            field = field.secure();
        }
        if local {
            field = field.plain();
        }
        // As tall as the buttons and menus it stands beside.
        field.height(32.0).build(cx.k)
    };
    if local {
        let mut well = T::well(cx.k, built.w_full(), edit.focused);
        if multiline {
            well = well.px(10.0);
        }
        if cx.in_bubble() && !edit.focused {
            // Paper on the tint: a grey well would look soiled on it.
            well = well.fill(T::raised_fill(cx.k).alpha(1.0));
        }
        captioned(cx, str_of(node, "label"), well, CONTROL_FLOOR)
    } else {
        built.w_full()
    }
}

fn options(node: &Value) -> Vec<(String, String)> {
    let p = props(node);
    let raw = p.list("options");
    let raw = if raw.is_empty() { p.list("items") } else { raw };
    raw.iter()
        .filter_map(|o| match o {
            Value::String(s) if !s.is_empty() => Some((s.clone(), s.clone())),
            Value::Number(n) => {
                let s = n.to_string();
                Some((s.clone(), s))
            }
            Value::Object(_) => {
                let v = s_or(&o["value"]);
                let l = s_or(&o["label"]);
                let (v, l) = (
                    if v.is_empty() { l } else { v },
                    if l.is_empty() { v } else { l },
                );
                (!v.is_empty() || !l.is_empty()).then(|| (v.to_owned(), l.to_owned()))
            }
            _ => None,
        })
        .collect()
}

fn select_current<'a>(
    s: &'a State,
    id: &str,
    is_reply: bool,
    node: &'a Value,
    fallback_key: &str,
) -> &'a str {
    if is_reply {
        let field = str_of(node, "key").unwrap_or(fallback_key);
        if let Some(saved) = s
            .replies
            .values(id)
            .and_then(|v| v.get(field))
            .and_then(Value::as_str)
        {
            return saved;
        }
    }
    s_or(&props(node)["value"])
}

fn select(cx: &Cx, node: &Value, key: &str) -> El {
    let (choices, cur, mine) = (
        options(node),
        select_current(cx.s, cx.id, cx.is_reply(), node, key),
        format!("{SELECT_PREFIX}{}\n{key}", cx.id),
    );
    let shown = choices
        .iter()
        .find(|(v, _)| v == cur)
        .or(choices.first())
        .map(|(_, l)| l.clone())
        .unwrap_or_default();
    let label = str_of(node, "label")
        .filter(|l| !l.trim().is_empty())
        .unwrap_or(&shown);
    let interactive = !cx.read_only && (cx.is_reply() || handler(node, "change").is_some());
    let field = super::super::select_field(
        cx.k,
        &format!("{mine}-trigger"),
        label,
        &shown,
        super::super::select_open(cx.s, &mine),
        !interactive || choices.is_empty(),
        move |s: &mut State| super::super::toggle_select(s, &mine),
    );
    let control = row().w_full().child(keeps_typing(cx, field));
    if cx.is_reply() {
        captioned(cx, str_of(node, "label"), control, CONTROL_FLOOR)
    } else {
        control
    }
}

pub(in crate::view) fn overlays(s: &State, k: &Kit) -> Vec<El> {
    overlays_for(s, k, None)
}

pub(in crate::view) fn overlays_for(s: &State, k: &Kit, owner: Option<&str>) -> Vec<El> {
    (|| -> Option<[El; 2]> {
        let open = s.edits.get(super::super::SELECT_OPEN)?;
        let (id, key) = open.text.strip_prefix(SELECT_PREFIX)?.split_once('\n')?;
        let (live, pane) = (s.widgets.live.get(id), format!("pane-{id}"));
        let in_pane = live.is_some() || key.strip_prefix("widget-select-")?.starts_with(&pane);
        if in_pane && !island_dock::is_shown(s, id)
            || owner != (in_pane && island_dock::detached(s, id)).then_some(id)
        {
            return None;
        }
        let tree;
        let (node, reply, room, least) = if let Some(live) = live {
            (find(&live.tree, key)?, None, live.width, 120.0)
        } else {
            tree = REPLY_TREES.with(|trees| trees.borrow().get(id).cloned())?;
            let base: &str = if in_pane { &pane } else { id };
            let room = s.widgets.reply_room.get();
            (find_at(&tree, base, key)?, Some((&tree, "")), room, 132.0)
        };
        let cx = Cx {
            reply,
            ..Cx::base(s, k, id, room)
        };
        let change = field_event(&cx, node, "change")?;
        let choices = options(node);
        let labels: Vec<String> = choices.iter().map(|(_, l)| l.clone()).collect();
        let current = select_current(s, id, cx.is_reply(), node, key);
        let cur = choices.iter().position(|(v, _)| v == current);
        let shown = str_of(node, "label")
            .filter(|l| !l.trim().is_empty())
            .or(labels.get(cur.unwrap_or(0)).map(String::as_str))
            .unwrap_or_default();
        Some(super::super::select_menu(
            s,
            k,
            &open.text,
            shown,
            &labels,
            cur,
            (room - 24.0).clamp(least, 280.0),
            move |s, i, _| {
                if let Some((v, _)) = choices.get(i) {
                    change(s, Value::String(v.clone()));
                }
            },
        ))
    })()
    .into_iter()
    .flatten()
    .collect()
}

pub(super) fn find<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    find_at(tree, "r", key)
}

fn find_at<'a>(tree: &'a Value, base: &str, key: &str) -> Option<&'a Value> {
    let (_, target) = key.strip_prefix("widget-")?.split_once('-')?;
    fn walk<'a>(node: &'a Value, path: &str, target: &str) -> Option<&'a Value> {
        if path == target {
            return Some(node);
        }
        let rest = target.strip_prefix(path)?;
        if !rest.starts_with('.') && !rest.starts_with(":k:") {
            return None;
        }
        node["c"]
            .as_array()?
            .iter()
            .enumerate()
            .find_map(|(i, c)| walk(c, &child_path(path, i, c), target))
    }
    walk(tree, &root_path(base, tree), target)
}

/// Without `decimals`, nine figures and never fewer than two decimals: a sum of decimals loses the
/// noise at its end and nothing else.
fn format_grouped_number(value: f64, decimals: Option<usize>) -> String {
    if !value.is_finite() || value == 0.0 || (decimals.is_some() && value.abs() < 1e-6) {
        return "0".into();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let d = decimals.unwrap_or_else(|| (8 - value.abs().log10().floor() as i32).max(2) as usize);
    let raw = format!("{:.d$}", value.abs());
    let trimmed = if d > 0 {
        raw.trim_end_matches('0').trim_end_matches('.')
    } else {
        &raw
    };
    if trimmed == "0" || trimmed.is_empty() {
        "0".into()
    } else {
        format!("{sign}{}", super::super::money::grouped(trimmed))
    }
}

fn format_slider_value(v: f32, step: f32) -> String {
    let d = if step >= 1.0 && (v - v.round()).abs() < 1e-4 {
        0
    } else if step < 0.01 {
        4
    } else {
        2
    };
    format_grouped_number(f64::from(v), Some(d))
}

fn slider(cx: &Cx, node: &Value, key: &str) -> El {
    let (k, p) = (cx.k, props(node));
    let (min, max) = (f32_prop(p, "min", 0.0), f32_prop(p, "max", 100.0));
    let step = p["step"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0) as f32;
    let value = f32_prop(p, "value", min);
    let value_text = format_slider_value(value, step);
    let label = str_of(node, "label").filter(|l| !l.trim().is_empty());
    let (digits, want_inline) = (tnum_font(k, 13.0, 500.0), cx.is_reply() && label.is_some());
    let figures = if want_inline {
        [min, max]
            .into_iter()
            .map(|n| text_width_ceil(&format_slider_value(n, step), digits))
            .fold(48.0, f32::max)
    } else {
        0.0
    };
    let caption = if want_inline {
        caption_column(cx, label.unwrap_or_default(), 120.0 + GAP + figures)
    } else {
        0.0
    };
    let avail = cx.room - caption - 2.0 * GAP - figures;
    let inline = want_inline && avail >= 120.0;
    let width = if inline {
        avail
    } else if cx.is_reply() {
        cx.room
    } else {
        cx.room.clamp(80.0, 480.0)
    };
    let change = field_event(cx, node, "change");
    let disabled = change.is_none();
    let send = move |s: &mut State, v: f32| {
        if let Some(f) = &change {
            // The shortest decimal the stop can stand for: 0.3, not 0.30000001192092896.
            let near = f64::from(v.abs().max(min.abs()).max(step) * 2.0 * f32::EPSILON);
            let v = f64::from(v);
            let stop = (0..=12)
                .map(|d| {
                    let unit = 10f64.powi(d);
                    (v * unit).round() / unit
                })
                .find(|stop| (stop - v).abs() <= near);
            f(s, json!(stop.unwrap_or(v)));
        }
    };
    let control = super::super::parts::Slider {
        key: format!("{key}-control"),
        label: label
            .or_else(|| cx.card.and_then(card_title))
            .or_else(|| island(cx.s, cx.id)?["name"].as_str())
            .filter(|n| !n.trim().is_empty())
            .map_or_else(|| tr("挂件"), str::to_owned),
        value,
        min,
        max: max.max(min),
        step,
        width,
        value_text: value_text.clone(),
        ticks: None,
        disabled,
    }
    .build(k, send.clone(), send);
    if inline {
        return hrow(GAP)
            .child(
                stxt(
                    label_font(k),
                    k.c.text_base,
                    label.unwrap_or_default().to_owned(),
                )
                .w(caption),
            )
            .child(control)
            .child(
                stxt(digits, k.c.text_base, value_text)
                    .w(figures)
                    .align(Align::End),
            );
    }
    match label.or_else(|| cx.is_reply().then_some("")) {
        Some(lbl) => if cx.is_reply() {
            col().w(width).max_w(width).py(4.0)
        } else {
            col().w_full()
        }
        .gap(4.0)
        .child(readout(cx, lbl, value_text, figures))
        .child(control),
        None => control,
    }
}

fn tabs(cx: &Cx, node: &Value, key: &str) -> El {
    let (cur, change, strip_id, title) = (
        s_or(&props(node)["value"]),
        field_event(cx, node, "change"),
        format!("{key}-strip"),
        str_of(node, "label").unwrap_or_default(),
    );
    let name = if title.is_empty() {
        tr("筛选")
    } else {
        title.to_owned()
    };
    let choices: Vec<(String, String)> = if tag(node) == "filter" {
        props(node)
            .list("items")
            .iter()
            .filter_map(Value::as_str)
            .map(|s| (s.to_owned(), s.to_owned()))
            .collect()
    } else {
        options(node)
    };
    let choose = |v: String| {
        let change = change.clone();
        move |s: &mut State| {
            if let Some(f) = &change {
                f(s, Value::String(v.clone()));
            }
        }
    };
    let (disabled, need) = (
        change.is_none(),
        super::super::tabs::text_width(cx.k, choices.iter().map(|(_, s)| s.as_str())),
    );
    let stacked = cx.is_reply() && need > cx.room;
    let field = if stacked {
        use super::super::choice_group::{Choice, ChoiceGroup};
        choices
            .into_iter()
            .enumerate()
            .fold(
                ChoiceGroup::new(&strip_id, name)
                    .keeps_focus(crate::view::conversation::typing(
                        cx.s,
                        crate::view::quota::PHONE,
                    ))
                    .disabled(disabled),
                |g, (i, (v, l))| {
                    g.choice(Choice::new(format!("{key}-{i}"), l, v == cur, choose(v)))
                },
            )
            .build(cx.k)
    } else {
        let strip = choices.into_iter().enumerate().fold(
            super::super::tabs::choices(cx.k, &strip_id, &name),
            |s, (i, (v, l))| {
                let tab = super::super::tabs::choice_on(
                    cx.k,
                    &strip_id,
                    &format!("{key}-{i}"),
                    &l,
                    v == cur,
                    disabled,
                    choose(v),
                );
                s.child(keeps_typing(cx, tab))
            },
        );
        if !cx.is_reply() {
            return row().w_full().child(strip.shrink().min_w(0.0).scroll_x());
        }
        strip
    };
    captioned(
        cx,
        Some(title),
        field,
        if stacked { CONTROL_FLOOR } else { need },
    )
}

/// Drawn as f32, printed as given.
fn optional_series(v: &Value, limit: usize) -> Vec<Option<f64>> {
    v.as_list()
        .iter()
        .take(limit)
        .map(reply::chart_value)
        .collect()
}

fn format_with_unit(num: String, unit: Option<&str>) -> String {
    match unit.map(str::trim).filter(|u| !u.is_empty()) {
        None => num,
        Some(u) if u.starts_with(['%', '％', '°', '℃', '℉']) => format!("{num}{u}"),
        Some(u) => format!("{num} {u}"),
    }
}

fn chart_point_help(node: &Value, val: &str, idx: usize, count: usize) -> String {
    let labels = props(node).list("labels");
    match labels.get(idx).and_then(Value::as_nonempty_str) {
        Some(n) if labels.len() == count => format!("{n}: {val}"),
        _ => val.to_owned(),
    }
}

fn f32_clamped(p: &Value, k: &str, d: f32, lo: f32, hi: f32) -> f32 {
    p[k].as_f64()
        .filter(|v| v.is_finite())
        .map_or(d, |v| (v as f32).clamp(lo, hi))
}

/// A reply's chart grows taller with its width, so its shape does not flatten.
fn chart_height(cx: &Cx, node: &Value) -> f32 {
    let usual = if cx.is_reply() {
        (cx.room / 5.0).clamp(96.0, 136.0)
    } else {
        CHART
    };
    f32_clamped(props(node), "height", usual, 48.0, 220.0)
}

struct ChartScale {
    top: f32,
    low: f32,
    scale: f32,
    span: f32,
}

impl ChartScale {
    fn from_bounds(top: f32, low: f32) -> Self {
        let scale = if (top - low).is_finite() { 1.0 } else { 0.5 };
        Self {
            top,
            low,
            scale,
            span: (top * scale - low * scale).max(f32::EPSILON),
        }
    }
    fn is_flat(&self) -> bool {
        self.top == self.low
    }
    fn normalize(&self, v: f32) -> f32 {
        ((v * self.scale - self.low * self.scale) / self.span).clamp(0.0, 1.0)
    }
    fn bar_box(&self, v: f32, h: f32, flat: bool) -> (f32, f32) {
        let bh = ((v.abs() * self.scale) / self.span * h).clamp(2.0, h);
        let y = if flat {
            h
        } else {
            ((self.top * self.scale - v.max(0.0) * self.scale) / self.span * h).clamp(0.0, h)
        };
        (bh, y.min(h - bh))
    }
}

/// The scale down the left of a reply's chart: round figures, a hairline across at each, and the
/// line they stand on. A desktop widget is too small for one.
struct Axis {
    ticks: Vec<(f32, String)>,
    gutter: f32,
}

/// Round steps from at or under `low` to at or over `top`, as many as `h` has room for.
fn round_ticks(low: f32, top: f32, h: f32) -> Vec<f64> {
    // Nothing to compare: the one figure is read against zero.
    let (low, top) = if low == top {
        (low.min(0.0), if top == 0.0 { 1.0 } else { top.max(0.0) })
    } else {
        (low, top)
    };
    let (low, top) = (f64::from(low), f64::from(top));
    let raw = (top - low) / f64::from((h / 32.0).floor().clamp(1.0, 4.0));
    let unit = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|n| n * unit)
        .find(|step| *step >= raw * 0.999)
        .unwrap_or(raw);
    let (first, last) = (
        (low / step + 1e-6).floor() as i64,
        (top / step - 1e-6).ceil() as i64,
    );
    (first..=last).map(|i| i as f64 * step).collect()
}

impl Axis {
    fn new(cx: &Cx, node: &Value, low: f32, top: f32, h: f32) -> Option<Self> {
        if !cx.is_reply() || !(top - low).is_finite() {
            return None;
        }
        let unit = str_of(node, "unit");
        let ticks = round_ticks(low, top, h);
        let step = ticks.get(1)? - ticks[0];
        let decimals = (0..6)
            .find(|d| {
                let shown = step * 10f64.powi(*d);
                (shown - shown.round()).abs() < 1e-6 * shown
            })
            .unwrap_or(6) as usize;
        let ticks: Vec<_> = ticks
            .into_iter()
            .map(|v| {
                (
                    v as f32,
                    format_with_unit(format_grouped_number(v, Some(decimals)), unit),
                )
            })
            .collect();
        let widest = ticks
            .iter()
            .map(|(_, words)| text_width_ceil(words, tnum_font(cx.k, 12.0, 400.0)))
            .fold(0.0, f32::max);
        let gutter = (widest + 8.0).max(36.0);
        (gutter <= cx.room * 0.4).then_some(Self { ticks, gutter })
    }
    fn scale(&self) -> ChartScale {
        ChartScale::from_bounds(self.ticks[self.ticks.len() - 1].0, self.ticks[0].0)
    }
    /// The hairlines behind the plot, each where `y` puts its figure, and the axis itself.
    fn rules(&self, k: &Kit, h: f32, y: impl Fn(f32) -> f32) -> Vec<El> {
        let ink = T::separator(k);
        let (low, top) = (self.ticks[0].0, self.ticks[self.ticks.len() - 1].0);
        self.ticks
            .iter()
            .map(|(v, _)| {
                el().absolute(0.0, (y(*v) - 0.5).clamp(0.0, h - 1.0))
                    .w_full()
                    .h(1.0)
                    .fill(if *v == 0.0 { k.c.border_base } else { ink })
            })
            .chain([el()
                .absolute(0.0, y(top))
                .w(1.0)
                .h(y(low) - y(top))
                .fill(k.c.border_base)])
            .collect()
    }
    /// `plot` with the figures beside it.
    fn beside(&self, k: &Kit, h: f32, y: impl Fn(f32) -> f32, plot: El) -> El {
        let line = T::line(k, 16.0);
        row()
            .w_full()
            .items_start()
            .pt(line / 2.0)
            .child(
                el().w(self.gutter)
                    .h(h)
                    .a11y_hidden()
                    .children(self.ticks.iter().map(|(v, words)| {
                        el().absolute(0.0, y(*v) - line / 2.0)
                            .w(self.gutter - 8.0)
                            .child(
                                stxt(
                                    tnum_font(k, 12.0, 400.0).lh(line),
                                    k.c.text_muted,
                                    words.clone(),
                                )
                                .w_full()
                                .align(Align::End)
                                .truncate(),
                            )
                    })),
            )
            .child(plot.grow(1.0).min_w(0.0))
    }
}

fn series_color(k: &Kit, tone: Option<&str>) -> Color {
    color(k, tone).unwrap_or(k.c.bg_accent)
}
fn chart_hovered(cx: &Cx, hk: &str, len: usize) -> Option<usize> {
    cx.s.widgets
        .chart_hover
        .get(hk)
        .copied()
        .filter(|i| *i < len)
}
fn bar_gap(cx: &Cx, n: usize) -> f32 {
    if cx.is_reply() {
        BAR_GAP.min(cx.room / n.max(1) as f32 / 3.0)
    } else {
        BAR_GAP
    }
}

fn bind_chart_hover(e: El, hk: String, idx: usize) -> El {
    e.on_hover_change(move |s: &mut State, inside, _| {
        if inside {
            s.widgets.chart_hover.insert(hk.clone(), idx);
        } else if s.widgets.chart_hover.get(&hk) == Some(&idx) {
            s.widgets.chart_hover.remove(&hk);
        }
    })
}

/// Keep one native hint per slot, including the gaps between observations.
fn chart_point(e: El, tip: String) -> El {
    e.help(tip).help_above().help_delay(0.0)
}

fn labels(cx: &Cx, node: &Value, bars: Option<usize>) -> Option<El> {
    let (k, labels) = (
        cx.k,
        props(node)["labels"].as_array().filter(|l| !l.is_empty())?,
    );
    let shown = &labels[..labels.len().min(if bars.is_some() {
        MAX_BARS
    } else {
        MAX_LINE_POINTS
    })];
    let (each, face) = (bars == Some(shown.len()), font(k, 12.0, 400.0));
    let label = |v: &Value| stxt(face, k.c.text_muted, s_or(v).to_owned());
    let widest = shown
        .iter()
        .map(|v| text_width_ceil(s_or(v), face))
        .fold(1.0, f32::max);
    if !cx.is_reply() {
        let line = row().w_full().gap(BAR_GAP);
        if shown.len() <= 1 {
            return Some(line.child(label(&shown[0]).min_w(0.0).shrink().truncate()));
        }
        let total = shown.len() as f32 * widest + (shown.len() - 1) as f32 * BAR_GAP;
        if total <= cx.room {
            return Some(if each {
                line.children(
                    shown.iter().map(|v| {
                        flex(label(v).min_w(0.0).shrink().truncate()).align(Align::Center)
                    }),
                )
            } else {
                line.justify_between().children(
                    shown
                        .iter()
                        .map(|v| label(v).min_w(0.0).shrink().truncate()),
                )
            });
        }
        let cap = ((cx.room + BAR_GAP) / (widest.min(cx.room * 0.45).max(24.0) + BAR_GAP))
            .floor()
            .max(2.0) as usize;
        let slots = cap.min(shown.len());
        let last = shown.len() - 1;
        let mut indices = Vec::with_capacity(slots);
        for s in 0..slots {
            let idx = (s * last + (slots - 1) / 2) / (slots - 1);
            if indices.last() != Some(&idx) {
                indices.push(idx);
            }
        }
        return Some(
            line.justify_between().children(
                indices
                    .into_iter()
                    .map(|idx| label(&shown[idx]).min_w(0.0).shrink().truncate()),
            ),
        );
    }
    let last = shown.len() - 1;
    if last != 0 && cx.room <= BAR_GAP {
        return None;
    }
    let bg = bar_gap(cx, shown.len());
    let pitch = if each {
        (cx.room + bg) / shown.len() as f32
    } else {
        cx.room / last.max(1) as f32
    };
    let width = widest.min(if last == 0 {
        cx.room
    } else {
        (cx.room - BAR_GAP) / 2.0
    });
    let x_at = |i: usize| {
        let mid = if each {
            pitch * (i as f32 + 0.5) - bg / 2.0
        } else {
            pitch * i as f32
        };
        (mid - width / 2.0).clamp(0.0, cx.room - width)
    };
    let mut gaps = (last / ((width + BAR_GAP) / pitch).ceil().max(1.0) as usize).max(1);
    while gaps > 1 && x_at(last / gaps) < x_at(0) + width + BAR_GAP {
        gaps -= 1;
    }
    let (mut line, mut edge) = (row().w_full().items_start(), 0.0);
    for slot in 0..=gaps.min(last) {
        let x = x_at((slot * last + gaps / 2) / gaps);
        line = line.child(
            label(&shown[(slot * last + gaps / 2) / gaps])
                .w(width)
                .ml(x - edge)
                .align(Align::Center)
                .wrap_anywhere(),
        );
        edge = x + width;
    }
    Some(line)
}

fn chart_label(cx: &Cx, node: &Value, values: &[Option<f64>], count: usize) -> String {
    let labels = props(node).list("labels");
    let labels = if cx.is_reply() && labels.len() == count {
        labels
    } else {
        &[]
    };
    let unit = str_of(node, "unit");
    (0..count)
        .map(|i| {
            let v = values.get(i).copied().flatten().map_or_else(
                || tr("未知"),
                |v| format_with_unit(format_grouped_number(v, None).replace(',', ""), unit),
            );
            labels
                .get(i)
                .and_then(Value::as_nonempty_str)
                .map_or_else(|| v.clone(), |n| format!("{n}: {v}"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn sample(cx: &Cx, node: &Value, key: &str, values: &[(usize, f64)]) -> El {
    if values.is_empty() {
        let message = if props(node).list("values").is_empty() {
            wmuted(cx.k, 13.0, tr("暂无记录"))
        } else {
            let unknown = tr("未知");
            wmuted(cx.k, 13.0, "—").label(unknown.clone()).help(unknown)
        };
        return named_chart(cx, node, message);
    }
    let labels = props(node).list("labels");
    let name = labels
        .get(values[0].0)
        .or_else(|| labels.first())
        .and_then(Value::as_str)
        .unwrap_or_default();
    let unit = str_of(node, "unit");
    let fig = values
        .iter()
        .map(|(_, v)| format_with_unit(format_grouped_number(*v, None), unit))
        .collect::<Vec<_>>()
        .join(", ");
    let desc = if name.is_empty() {
        fig.clone()
    } else {
        format!("{name}: {fig}")
    };
    let mut item = readout(cx, name, fig, 0.0);
    if tag(node) == "bars" {
        item = item.key(format!("{key}-bar-0"));
    }
    named_chart(
        cx,
        node,
        col()
            .w_full()
            .role("img")
            .label(desc)
            .child(crate::view::readable::readable(item)),
    )
}

fn named_chart(cx: &Cx, node: &Value, chart: El) -> El {
    match str_of(node, "label").or_else(|| str_of(node, "title")) {
        Some(n) => vcol(GAP).child(group_name(cx.k, n)).child(chart),
        None => chart,
    }
}

fn bars(cx: &Cx, node: &Value, key: &str) -> El {
    let (k, values) = (cx.k, optional_series(&props(node)["values"], MAX_BARS));
    let present: Vec<(usize, f64)> = values
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.map(|n| (i, n)))
        .collect();
    // Keep the time axis when a single measurement sits between missing days.
    if present.is_empty() || present.len() == 1 && (!cx.is_reply() || values.len() == 1) {
        return sample(cx, node, key, &present);
    }
    let (top, low) = (
        present.iter().map(|(_, v)| *v as f32).fold(0.0, f32::max),
        present.iter().map(|(_, v)| *v as f32).fold(0.0, f32::min),
    );
    let flat = cx.is_reply() && top == low;
    let bh = if flat { 40.0 } else { chart_height(cx, node) };
    let axis = Axis::new(cx, node, low, top, bh).filter(|_| !flat);
    let scale = axis
        .as_ref()
        .map_or_else(|| ChartScale::from_bounds(top, low), Axis::scale);
    let inner;
    let cx = match &axis {
        Some(axis) => {
            inner = cx.with_room(cx.room - axis.gutter);
            &inner
        }
        None => cx,
    };
    let y = |v: f32| (1.0 - scale.normalize(v)) * bh;
    // With figures down the side a bar is as wide as reads well and no wider.
    let slim = axis.as_ref().map(|_| {
        let pitch = cx.room / values.len().max(1) as f32;
        (pitch * 0.6).min(36.0)
    });
    let (show_zeros, accent, hk, unit) = (
        flat && cx.room >= 16.0 * values.len() as f32,
        k.c.bg_accent,
        edit_key(cx, key),
        str_of(node, "unit"),
    );
    let ground = if cx.in_bubble() {
        T::inset_paper(k)
    } else {
        T::face_fill(k).alpha(1.0)
    };
    let rest_fill = T::over(ground, accent.alpha(0.68));
    let hovered = chart_hovered(cx, &hk, values.len());
    let count = values.len();
    let mut band = row()
        .w_full()
        .h(bh)
        .gap(if slim.is_some() {
            0.0
        } else {
            bar_gap(cx, count)
        })
        .role("img")
        .label(chart_label(cx, node, &values, count));
    band = band.children(values.iter().enumerate().map(|(i, opt_v)| {
        let val_str = opt_v.map_or_else(
            || tr("未知"),
            |v| format_with_unit(format_grouped_number(v, None), unit),
        );
        let tip = chart_point_help(node, &val_str, i, count);
        let slot = chart_point(
            flex(el().key(format!("{key}-bar-{i}")).center_y()).h(bh),
            tip,
        );
        let Some(v) = opt_v else {
            return bind_chart_hover(slot, hk.clone(), i);
        };
        let (h, y) = scale.bar_box(*v as f32, bh, flat);
        let fill = match hovered {
            Some(at) if at == i => accent,
            // Solid opaque resting tone across all bars so hairlines never bleed through.
            _ => rest_fill,
        };
        // Beside an axis nothing is drawn for nothing.
        let h = if slim.is_some() && *v == 0.0 { 0.0 } else { h };
        let bar = el().h(h).fill(fill);
        bind_chart_hover(
            slot.children(show_zeros.then(|| {
                ntxt(k, 12.0, 400.0, k.c.text_muted, "0")
                    .w_full()
                    .align(rune::Align::Center)
                    .self_center()
                    .a11y_hidden()
            }))
            .child(match slim {
                Some(w) => row()
                    .absolute(0.0, y)
                    .w_full()
                    .justify_center()
                    .child(bar.w(w)),
                None => bar.absolute(0.0, y).w_full(),
            }),
            hk.clone(),
            i,
        )
    }));
    let plot = el()
        .w_full()
        .h(bh)
        .children(axis.iter().flat_map(|axis| axis.rules(k, bh, y)))
        .child(band);
    let plot = vcol(4.0)
        .child(plot)
        .children(labels(cx, node, Some(count)));
    let shown = match &axis {
        Some(axis) => axis.beside(k, bh, y, plot),
        None => plot,
    };
    named_chart(cx, node, shown)
}

fn line(cx: &Cx, node: &Value, key: &str) -> El {
    let (k, bh, given) = (cx.k, chart_height(cx, node), &props(node)["values"]);
    let series: Vec<Vec<Option<f64>>> = match given.as_array() {
        Some(lists) if lists.first().is_some_and(Value::is_array) => lists
            .iter()
            .take(LEGEND.len())
            .map(|v| optional_series(v, MAX_LINE_POINTS))
            .collect(),
        _ => vec![optional_series(given, MAX_LINE_POINTS)],
    };
    let max_present = series
        .iter()
        .map(|s| s.iter().filter(|v| v.is_some()).count())
        .max()
        .unwrap_or(0);
    let max_len = series.iter().map(Vec::len).max().unwrap_or(0);
    if max_present == 0 || max_present == 1 && (!cx.is_reply() || max_len == 1) {
        let present: Vec<(usize, f64)> = series
            .iter()
            .flat_map(|s| s.iter().enumerate().filter_map(|(i, v)| v.map(|n| (i, n))))
            .collect();
        return sample(cx, node, key, &present);
    }
    let (top, low) = (
        series
            .iter()
            .flat_map(|s| s.iter().flatten().map(|v| *v as f32))
            .fold(f32::MIN, f32::max),
        series
            .iter()
            .flat_map(|s| s.iter().flatten().map(|v| *v as f32))
            .fold(f32::MAX, f32::min),
    );
    // Figures that reach down half way to zero are read from zero, so a change keeps its size.
    let from = if low > 0.0 && low < top / 2.0 {
        0.0
    } else {
        low
    };
    let axis = Axis::new(cx, node, from, top, bh);
    let scale = axis
        .as_ref()
        .map_or_else(|| ChartScale::from_bounds(top, low), Axis::scale);
    let inner;
    let cx = match &axis {
        Some(axis) => {
            inner = cx.with_room(cx.room - axis.gutter);
            &inner
        }
        None => cx,
    };
    let end = max_len.max(2) as f32 - 1.0;
    let (mut shape, mut marks) = (Shape::new().view_box(end, 1.0), Vec::new());
    let ord = |v: f32| {
        if scale.is_flat() && cx.is_reply() {
            0.5
        } else {
            (1.0 - scale.normalize(v)) * 0.88 + 0.06
        }
    };
    let y = |v: f32| ord(v) * bh;
    let floor = axis.as_ref().map_or(1.0, |axis| ord(axis.ticks[0].0));
    for (si, values) in series.iter().enumerate().rev() {
        let ink = series_color(k, Some(LEGEND[si]));
        if values.is_empty() {
            continue;
        }
        let mut run: Vec<(usize, f32)> = Vec::new();
        let flush_run = |run: &mut Vec<(usize, f32)>, shape: &mut Shape, marks: &mut Vec<El>| {
            if run.is_empty() {
                return;
            }
            if run.len() == 1 {
                let (idx, v) = run[0];
                let x_norm = idx as f32 / end;
                let x_px = (x_norm * cx.room - 3.0).clamp(0.0, (cx.room - 6.0).max(0.0));
                let y_px = (ord(v) * bh - 3.0).clamp(0.0, (bh - 6.0).max(0.0));
                let sample_key = if idx == 0 {
                    format!("{key}-sample-{si}")
                } else {
                    format!("{key}-sample-{si}-{idx}")
                };
                marks.push(
                    el().size(6.0, 6.0)
                        .fill(ink)
                        .key(sample_key)
                        .absolute(x_px, y_px)
                        .a11y_hidden(),
                );
            } else {
                let pts: Vec<[f32; 2]> = run.iter().map(|&(idx, v)| [idx as f32, ord(v)]).collect();
                if series.len() == 1 {
                    let (x0, x1) = (pts[0][0], pts[pts.len() - 1][0]);
                    let mut wash = pts.clone();
                    wash.extend([[x1, floor], [x0, floor]]);
                    *shape = std::mem::take(shape).fill(wash, ink.alpha(0.12));
                }
                *shape = std::mem::take(shape).stroke_with(pts, false, 2.0, LineCap::Butt, ink);
            }
            run.clear();
        };
        for (idx, opt_v) in values.iter().enumerate() {
            match opt_v {
                Some(v) => run.push((idx, *v as f32)),
                None => flush_run(&mut run, &mut shape, &mut marks),
            }
        }
        flush_run(&mut run, &mut shape, &mut marks);
    }
    let shape = shape.view_box(end, 1.0);
    let said = series
        .iter()
        .map(|v| chart_label(cx, node, v, max_len))
        .collect::<Vec<_>>()
        .join("; ");
    let mut plot = el()
        .w_full()
        .h(bh)
        .children(axis.iter().flat_map(|axis| axis.rules(k, bh, y)))
        .child(canvas(shape).w_full().h(bh).role("img").label(said))
        .children(marks);
    let unit = str_of(node, "unit");
    if max_len > 0 {
        let slots = max_len.min(64);
        plot = plot.child(
            row()
                .absolute(0.0, 0.0)
                .w_full()
                .h(bh)
                .children((0..slots).map(|slot| {
                    let idx = if slots == max_len || slots <= 1 {
                        slot
                    } else {
                        (slot * (max_len - 1) + (slots - 1) / 2) / (slots - 1)
                    };
                    let edge = cx.is_reply() && (slot == 0 || slot + 1 == slots);
                    let vals: Vec<_> = series
                        .iter()
                        .map(|s| {
                            s.get(idx).copied().flatten().map_or_else(
                                || tr("未知"),
                                |v| format_with_unit(format_grouped_number(v, None), unit),
                            )
                        })
                        .collect();
                    let hit = el()
                        .key(format!("{key}-pt-{slot}"))
                        .grow(if edge { 0.5 } else { 1.0 })
                        .w(0.0)
                        .min_w(0.0)
                        .h(bh);
                    chart_point(hit, chart_point_help(node, &vals.join(", "), idx, max_len))
                })),
        );
    }
    let plot = vcol(4.0).child(plot).children(labels(cx, node, None));
    let shown = match &axis {
        Some(axis) => axis.beside(k, bh, y, plot),
        None => plot,
    };
    named_chart(cx, node, shown)
}

pub(crate) fn arc(cx: f32, cy: f32, r: f32, from: f32, to: f32) -> Vec<[f32; 2]> {
    let steps = (((to - from).abs() / TAU) * 64.0).ceil().max(2.0) as usize;
    (0..=steps)
        .map(|i| {
            let a = from + (to - from) * i as f32 / steps as f32;
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect()
}

/// A missing measurement takes precedence over even a supplied center caption.
fn share_figure(node: &Value) -> Option<(f32, String)> {
    let (value, max) = reply::share_values(props(node))?;
    let frac = (value / max).clamp(0.0, 1.0);
    let fig = str_of(node, "center")
        .map_or_else(|| format!("{}%", (frac * 100.0).round()), str::to_owned);
    Some((frac as f32, fig))
}

fn progress_a11y_label(cx: &Cx, caption: Option<&str>, value: &str) -> String {
    if cx.is_reply()
        && let Some(t) = caption
    {
        format!("{t}: {value}")
    } else {
        value.to_owned()
    }
}

fn missing_share(cx: &Cx, caption: Option<&str>) -> El {
    let unknown = tr("未知");
    let label = caption.map_or_else(|| unknown.clone(), |name| format!("{name}: {unknown}"));
    readout(cx, caption.unwrap_or_default(), "—".into(), 0.0)
        .role("group")
        .label(label)
        .help(unknown)
}

fn ring(cx: &Cx, node: &Value) -> El {
    if cx.is_reply() {
        return meters(cx, &[node]);
    }
    let (k, p) = (cx.k, props(node));
    let Some((share, center)) = share_figure(node) else {
        return missing_share(cx, str_of(node, "label"));
    };
    let size = f32_clamped(p, "size", 56.0, 44.0, 128.0);
    let (stroke, half) = ((size * 6.0 / 56.0).clamp(4.5, 10.0), size / 2.0);
    let track = el()
        .absolute(1.0, 1.0)
        .size(size - 2.0, size - 2.0)
        .radius(R::PILL)
        .border(stroke, k.c.text_muted.alpha(0.18));
    let mut shape = Shape::new().view_box(size, size);
    if share > 0.0 {
        let r = half - stroke / 2.0 - 1.0;
        let (from, to) =
            crate::view::parts::capped_arc(-FRAC_PI_2, -FRAC_PI_2 + share * TAU, stroke, r);
        let pts = arc(half, half, r, from, to);
        shape = shape.stroke_with(
            pts,
            false,
            stroke,
            LineCap::Round,
            series_color(k, p["tone"].as_str()),
        );
    }
    let face = tnum_font(k, if size >= 84.0 { 15.0 } else { 12.0 }, 600.0);
    let circle = row()
        .size(size, size)
        .center()
        .child(track)
        .child(canvas(shape).absolute(0.0, 0.0).size(size, size))
        .child(stxt(face, k.c.text_base, center.clone()).max_lines(1));
    let caption = str_of(node, "label");
    row()
        .gap(GAP)
        .center_y()
        .child(circle)
        .children(caption.map(|l| {
            muted(k, 13.0, l.to_owned())
                .wrap_anywhere()
                .grow(1.0)
                .shrink()
        }))
        .role("progressbar")
        .label(progress_a11y_label(cx, caption, &center))
}

fn share_bar(k: &Kit, node: &Value, share: f32) -> El {
    T::groove(k, row())
        .w_full()
        .h(6.0)
        .radius(R::PILL)
        .clip_rounded(R::PILL)
        .child(
            T::groove_fill(k, el(), series_color(k, props(node)["tone"].as_str()))
                .w_frac(share)
                .h(6.0)
                .radius(R::PILL),
        )
}

fn progress(cx: &Cx, node: &Value) -> El {
    if cx.is_reply() {
        return meters(cx, &[node]);
    }
    let caption = str_of(node, "label");
    let Some((share, fig)) = share_figure(node) else {
        return missing_share(cx, caption);
    };
    vcol(6.0)
        .children(caption.map(|l| readout(cx, l, fig.clone(), 0.0)))
        .child(share_bar(cx.k, node, share))
        .role("progressbar")
        .label(progress_a11y_label(cx, caption, &fig))
}

fn ink(k: &Kit, name: Option<&str>) -> Option<Color> {
    if name == Some("accent") {
        Some(k.c.text_accent)
    } else {
        color(k, name)
    }
}

fn color(k: &Kit, name: Option<&str>) -> Option<Color> {
    match name? {
        "text" => Some(k.c.text_base),
        "muted" => Some(k.c.text_muted),
        "accent" => Some(k.c.bg_accent),
        "surface" => Some(T::face_fill(k)),
        "success" => Some(k.c.success.fg),
        "warning" => Some(k.c.warning.fg),
        "danger" => Some(T::danger(k)),
        "info" => Some(k.c.info.fg),
        "iris" => Some(k.c.text_accent),
        hex => {
            let base = T::parse(hex.get(..7)?)?;
            match hex.get(7..9) {
                Some(a) => Some(base.alpha(u8::from_str_radix(a, 16).ok()? as f32 / 255.0)),
                None => Some(base),
            }
        }
    }
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<[f32; 2]> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    if r == 0.0 {
        return vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    }
    let mut pts = arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    pts.extend(arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2));
    pts.extend(arc(x + r, y + h - r, r, FRAC_PI_2, PI));
    pts.extend(arc(x + r, y + r, r, PI, PI + FRAC_PI_2));
    pts
}

type DrawCacheKey = (String, String, u8, u64, u64, u32, u64);
// The reply a drawing came from: its address is in the key, so it stays alive with the entry.
type DrawCacheEntry = (Option<Arc<Value>>, Shape, Vec<DrawLabel>);
type DrawLabel = ([f32; 2], String, Color, f32);

thread_local! {
    static DRAW_CACHE: RefCell<HashMap<DrawCacheKey, DrawCacheEntry>> = RefCell::new(HashMap::new());
}

pub(super) fn clear_draw_cache() {
    DRAW_CACHE.with(|c| c.borrow_mut().clear());
}

fn tessellate_draw(
    k: &Kit,
    p: &Value,
    width: f32,
    height: f32,
    scale: f32,
) -> (Shape, Vec<DrawLabel>) {
    let (mut shape, mut labels) = (Shape::new(), Vec::new());
    for item in p.list("shapes") {
        let op = f32_prop(item, "opacity", 1.0).clamp(0.0, 1.0);
        let fade = |c: Option<Color>| c.map(|c| c.alpha(c.a * op));
        let (fill, stroke, line) = (
            fade(color(k, item["fill"].as_str())),
            fade(color(k, item["stroke"].as_str())),
            f32_prop(item, "width", 1.0),
        );
        let outline = |s: Shape, pts: Vec<[f32; 2]>, closed: bool| match stroke {
            Some(c) => s.stroke_with(pts, closed, line, LineCap::Round, c),
            None => s,
        };
        let (fill_ink, draw_fill) = (
            fill.unwrap_or(k.c.text_base),
            fill.is_some() || stroke.is_none(),
        );
        if let Some([x, y, w, h]) = f32_tuple::<4>(item, "rect") {
            let r = f32_prop(item, "radius", 0.0);
            if draw_fill {
                shape = if r <= 0.0 {
                    shape.rect([x, y, w, h], fill_ink)
                } else {
                    shape.fill(rounded(x, y, w, h, r), fill_ink)
                };
            }
            if stroke.is_some() {
                shape = outline(shape, rounded(x, y, w, h, r), true);
            }
        } else if let Some([x, y, r]) = f32_tuple::<3>(item, "circle") {
            if draw_fill {
                shape = shape.rounded_rect([x - r, y - r, 2.0 * r, 2.0 * r], R::PILL, fill_ink);
            }
            if let Some(ink) = stroke {
                let (half, aa) = (line / (2.0 * scale), 0.5 / scale);
                if ink.a < 1.0 && line >= 1.0 && half > 0.0 && r > half + aa {
                    let (outer, inner) = (r + half, r - half);
                    shape = shape.rounded_rect_gradient(
                        [x - outer, y - outer, 2.0 * outer, 2.0 * outer],
                        R::PILL,
                        rune::ShapeGradient::radial(
                            [x, y],
                            outer,
                            [
                                ((inner - aa) / outer, ink.alpha(0.0)),
                                ((inner + aa) / outer, ink),
                            ],
                        ),
                    );
                } else {
                    let mut pts = arc(x, y, r, 0.0, TAU);
                    pts.pop();
                    shape = outline(shape, pts, true);
                }
            }
        } else if let Some([x, y, r, from, to]) = f32_tuple::<5>(item, "arc") {
            let turn = |d: f32| (d - 90.0).to_radians();
            let pts = arc(
                x,
                y,
                r,
                turn(from),
                turn(from + (to - from).clamp(-360.0, 360.0)),
            );
            if let Some(fill) = fill {
                let mut slice = pts.clone();
                slice.push([x, y]);
                shape = shape.fill(slice, fill);
            }
            if stroke.is_some() || fill.is_none() {
                shape = shape.stroke_with(
                    pts,
                    false,
                    line,
                    LineCap::Round,
                    stroke.unwrap_or(k.c.text_base),
                );
            }
        } else if let Some(points) = item["line"].as_array() {
            shape = shape.stroke(
                points.iter().filter_map(point).collect::<Vec<_>>(),
                line,
                stroke.or(fill).unwrap_or(k.c.text_base),
            );
        } else if let Some(points) = item["polygon"].as_array() {
            let pts: Vec<_> = points.iter().filter_map(point).collect();
            if draw_fill {
                shape = shape.fill(pts.clone(), fill_ink);
            }
            shape = outline(shape, pts, true);
        } else if let Some(label) = item["label"].as_array() {
            labels.push((
                point(&item["label"]).unwrap_or_default(),
                s_or(&label[2]).to_owned(),
                fill.or(stroke).unwrap_or(k.c.text_base),
                f32_prop(item, "size", 12.0),
            ));
        }
    }
    (shape.view_box(width, height), labels)
}

fn draw(cx: &Cx, node: &Value, key: &str) -> El {
    let (k, p) = (cx.k, props(node));
    let (width, height, mkey) = (
        f32_prop(p, "width", 100.0).max(1.0),
        f32_prop(p, "height", 100.0).max(1.0),
        edit_key(cx, key),
    );
    // A reply's drawing fills the bubble, but not the whole screen with it.
    let drawn = (cx.room - 20.0).max(40.0).min(DRAWN * width / height);
    // Until it has been laid out, a widget's drawing takes the width its place has.
    let first = if cx.is_reply() {
        drawn
    } else if cx.s.widgets.live.contains_key(cx.id) {
        cx.room.max(1.0)
    } else {
        width
    };
    let scale =
        cx.s.widgets
            .cards
            .get(&mkey)
            .copied()
            .map_or(first / width, |r| r[2] / T::zoom(cx.s) / width);
    let rev = match cx.reply {
        Some((root, _)) => Some((1u8, cx.s.replies.revision, Arc::as_ptr(root) as u64)),
        None => {
            cx.s.widgets
                .live
                .get(cx.id)
                .map(|l| (0u8, l.run.serial, l.tree_rev))
        }
    };
    let (shape, labels) = match rev {
        Some((tag, a, b)) => {
            let ck = (
                cx.id.to_owned(),
                key.to_owned(),
                tag,
                a,
                b,
                scale.to_bits(),
                {
                    use std::hash::{Hash, Hasher};
                    let mut h = std::hash::DefaultHasher::new();
                    (k.dark, &k.c).hash(&mut h);
                    h.finish()
                },
            );
            DRAW_CACHE.with(|cache| {
                let mut c = cache.borrow_mut();
                if let Some((_, shape, labels)) = c.get(&ck) {
                    return (shape.clone(), labels.clone());
                }
                let built = tessellate_draw(k, p, width, height, scale);
                if c.len() >= DRAW_CACHE_CAP {
                    c.clear();
                }
                let root = cx.reply.map(|(root, _)| Arc::clone(root));
                c.insert(ck, (root, built.0.clone(), built.1.clone()));
                built
            })
        }
        None => tessellate_draw(k, p, width, height, scale),
    };
    let corner = if cx.card.is_some() && !cx.is_reply() {
        R::XS
    } else {
        R::MD
    };
    let (mut e, span) = (
        canvas(shape)
            .w_full()
            .aspect_ratio(width / height)
            .radius(corner)
            .clip_rounded(corner),
        width * scale,
    );
    // Words stay words at any width, and their centering box never extends outside the canvas.
    let letters = if cx.is_reply() { scale.min(1.5) } else { scale };
    let vspan = height * scale;
    for ([x, y], words, ink, size) in labels {
        let sz = (size * letters).clamp(6.0, 96.0);
        let tw = text_width_ceil(&words, font(k, sz, 500.0)).min(span.max(1.0));
        let box_h = (sz * 1.6).min(vspan.max(sz));
        let left = (x * scale - tw * 0.5).clamp(0.0, (span - tw).max(0.0));
        let top = (y * scale - box_h * 0.5).clamp(0.0, (vspan - box_h).max(0.0));
        e = e.child(
            row()
                .absolute(left, top)
                .size(tw, box_h)
                .center()
                .child(txt(k, sz, 500.0, ink, words).max_lines(1)),
        );
    }
    if cx.is_reply() {
        let e = e.max_w(drawn).label(prop_str(node, "label"));
        return cx.block().padding(10.0).items_center().child(e);
    }
    e = e.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
        if s.widgets
            .cards
            .insert(mkey.clone(), rect)
            .is_some_and(|old| old[2] == rect[2])
        {
            tx.live_only();
        }
    });
    let (press, drag) = (handler(node, "press"), handler(node, "move"));
    if press.is_some() || drag.is_some() {
        let (id, run) = (cx.id.to_owned(), run_scope(cx.s, cx.id));
        e = e
            .cursor(Cursor::Pointer)
            .on_drag(move |s: &mut State, d, _| {
                if d.cancelled() || d.w <= 0.0 || d.h <= 0.0 {
                    return;
                }
                let (x, y) = (
                    (d.x / d.w * width).clamp(0.0, width),
                    (d.y / d.h * height).clamp(0.0, height),
                );
                if let Some(h) = drag {
                    let phase = match d.phase {
                        Phase::Down => "down",
                        Phase::Move => "move",
                        Phase::Up => "up",
                    };
                    super::fire(
                        s,
                        run.as_ref(),
                        &id,
                        h,
                        json!({ "x": x, "y": y, "phase": phase }),
                    );
                } else if let Some(h) = press.filter(|_| d.phase == Phase::Up) {
                    super::fire(s, run.as_ref(), &id, h, json!({ "x": x, "y": y }));
                }
            });
    }
    if let Some(h) = handler(node, "key") {
        let (id, run) = (cx.id.to_owned(), run_scope(cx.s, cx.id));
        e = T::focus_ring(k, e.focusable(true), corner).on_key(
            move |s: &mut State, ev: &rune::KeyEvent, _| {
                use rune::Key;
                if ev.mods != rune::Mods::default() {
                    return false;
                }
                let name = match &ev.key {
                    Key::Left => "left".into(),
                    Key::Right => "right".into(),
                    Key::Up => "up".into(),
                    Key::Down => "down".into(),
                    Key::Enter => "enter".into(),
                    Key::Text(t) if t == " " => "space".into(),
                    Key::Text(t) if t.chars().count() == 1 => t.to_lowercase(),
                    _ => return false,
                };
                super::fire(s, run.as_ref(), &id, h, json!({ "key": name }));
                true
            },
        );
    }
    e
}

fn mat(k: &Kit, dark: bool) -> Color {
    if dark {
        T::parse("#1c1c1f").unwrap()
    } else {
        T::tint(k)
    }
}

fn image(cx: &Cx, node: &Value) -> El {
    let (k, p) = (cx.k, props(node));
    let (src, alt, dark) = (s_or(&p["src"]), p["alt"].as_str(), p["dark"] == true);
    if p["size"] == "logo" {
        return logo(cx, src, dark, alt);
    }
    let (found, round) = (fetched(cx, src), p["round"] == true);
    let width = match p["size"].as_str() {
        Some("small") => Some(48.0),
        Some("medium") => Some(96.0),
        _ => None,
    };
    let ratio = match p["ratio"].as_str() {
        Some("square") => 1.0,
        Some("wide") => 16.0 / 9.0,
        Some("tall") => 3.0 / 4.0,
        _ if round || width.is_some() => 1.0,
        _ => found
            .as_ref()
            .and_then(rune::Image::size)
            .map_or(16.0 / 9.0, |[w, h]| w as f32 / h.max(1) as f32),
    };
    let corner = if round {
        R::PILL
    } else if cx.card.is_some() {
        R::XS
    } else if width == Some(48.0) {
        R::SM
    } else {
        R::MD
    };
    let box_el = width.map_or_else(
        || el().w_full().aspect_ratio(ratio),
        |w| el().size(w, w / ratio),
    );
    let picture = shown(
        rounded_box(box_el, corner, mat(k, dark)),
        found,
        SurfaceFit::Fill,
        alt,
    );
    let Some(caption) = str_of(node, "caption") else {
        return picture;
    };
    width
        .map_or_else(|| col().w_full(), |w| col().w(w))
        .gap(4.0)
        .child(picture)
        .child(wmuted(k, 12.0, caption.to_owned()).max_lines(2))
}

fn logo(cx: &Cx, src: &str, dark: bool, alt: Option<&str>) -> El {
    let frame = rounded_box(
        el().size(20.0, 20.0),
        R::XS,
        if dark { mat(cx.k, true) } else { Color::WHITE },
    );
    shown(frame, fetched(cx, src), SurfaceFit::Fit, alt)
}

fn shown(frame: El, found: Option<rune::Image>, fit: SurfaceFit, alt: Option<&str>) -> El {
    match found {
        Some(i) => frame.pixels_fit(i.pixels(), fit),
        None => frame,
    }
    .role("img")
    .label(alt.unwrap_or_default().to_owned())
}

fn fetched(cx: &Cx, src: &str) -> Option<rune::Image> {
    let s = cx.s;
    let live = s.widgets.live.get(cx.id)?;
    let key = image_key(&live.run, src);
    let mut art = s.artwork.borrow_mut();
    if !art.contains_key(&key)
        && let Some(encoded) = src
            .strip_prefix("data:")
            .and_then(|r| r.split_once(";base64,"))
            .map(|(_, d)| d)
        && let Some(cache) = &s.images
    {
        use base64::Engine;
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) {
            crate::art::make_room(&mut art, &key);
            art.insert(key.clone(), cache.load(bytes));
        }
    }
    let found = art
        .get(&key)
        .cloned()
        .or_else(|| live.images.get(src).cloned());
    drop(art);
    if found.is_none() && src.starts_with("https://") {
        s.widgets
            .wanted
            .borrow_mut()
            .insert((cx.id.to_owned(), live.run.clone(), src.to_owned()));
    }
    found
}

/// A card as Markdown for the chat: source, conclusion, the hero, then its parts' words.
pub(super) use genmubot_widget::reply::markdown;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_rules_use_the_existing_gap_and_leave_widget_paths_intact() {
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                let node = json!({"t":"card","c":[
                    {"t":"text","p":{"value":"Settings"}},
                    {"t":"check","p":{"label":"One"}},
                    {"t":"check","p":{"label":"Two"}},
                    {"t":"columns","c":[
                        {"t":"input","p":{"label":"Name"}},
                        {"t":"button","p":{"label":"Add"}}
                    ]},
                    {"t":"button","p":{"label":"Save"}}
                ]});
                col()
                    .w_full()
                    .child(tree(s, &crate::theme::kit(false), "w", &node))
            },
            (280.0, 320.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let [_, y, _, height] = rt.presented("widget-check-r.1").unwrap().0;
        let [_, next, _, _] = rt.presented("widget-check-r.2").unwrap().0;
        let lines: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.rect[3] == 1.0 && e.rect[2] > 200.0 && e.fill.a > 0.0)
            .collect();
        // Between the two checks alone: a field with a box of its own takes no line.
        assert_eq!(lines.len(), 1);
        assert!(rt.presented("widget-input-r.3.0").is_some());
        assert!((next - y - height - GAP).abs() < 0.1);
        assert!((lines[0].rect[1] + 0.5 - (next - GAP / 2.0)).abs() < 0.1);
    }

    #[test]
    fn a_card_becomes_markdown_with_its_addresses() {
        let card = json!({"t":"card","p":{"source":"GitHub","title":"2 个 PR 等你看","hero":"2"},"c":[
            {"t":"rows","p":{},"c":[
                {"t":"row","p":{"title":"修登录","meta":"3分钟前","open":"https://github.com/o/r/pull/1"}},
                {"t":"row","p":{"title":"改文案","value":"+12"},"c":[
                    {"t":"badge","p":{"value":"待审","tone":"iris"}},
                    {"t":"toggle","p":{"label":"改文案","value":true}}]}]},
            {"t":"pairs","p":{"items":[["状态","待审"]]}},
            {"t":"progress","p":{"label":"进度","value":3,"max":7}},
            {"t":"button","p":{"label":"加一","press":{"$h":0}}},
            {"t":"link","p":{"label":"全部","url":"https://github.com/pulls"}}]});
        assert_eq!(
            markdown(&card),
            "GitHub\n**2 个 PR 等你看**\n# 2\n- [修登录](https://github.com/o/r/pull/1) · 3分钟前\n- 改文案 — +12 — 待审\n- 状态: 待审\n进度: 3/7\n[全部](https://github.com/pulls)"
        );
    }

    #[test]
    fn every_icon_the_rules_name_has_a_glyph() {
        let list = genmubot_widget::PRELUDE
            .split_once("const ICONS = new Set([")
            .and_then(|(_, rest)| rest.split_once("]);"))
            .expect("the icon list")
            .0;
        let names: Vec<&str> = list.split('"').skip(1).step_by(2).collect();
        assert!(names.len() > 40);
        for name in names {
            assert!(glyph(name).is_some(), "{name} has no glyph");
        }
    }

    #[test]
    fn an_arc_is_drawn_for_one_turn_however_far_it_is_told_to_sweep() {
        let node = json!({"t":"draw","p":{"width":100,"height":100,"shapes":[
            {"arc":[50, 50, 40, 0, 1e12],"stroke":"accent"},
            {"arc":[50, 50, 40, 0, -1e12],"fill":"accent"}]}});
        tree(&State::default(), &crate::theme::kit(false), "w", &node);
    }

    #[test]
    fn a_part_key_finds_its_node() {
        let tree = json!({"t":"stack","p":{},"c":[{"t":"text","p":{}},{"t":"card","p":{},"c":[{"t":"select","p":{"value":"b"}}]}]});
        assert_eq!(
            find(&tree, "widget-select-r.1.0").unwrap()["p"]["value"],
            "b"
        );
        assert!(find(&tree, "widget-select-r.4").is_none());

        let keyed = json!({"t":"stack","p":{},"c":[
            {"t":"card","p":{"key":"item-1"},"c":[{"t":"select","p":{"key":"pick-me","value":"v2"}}]}
        ]});
        assert_eq!(
            find(&keyed, "widget-select-r:k:item-1:k:pick-me").unwrap()["p"]["value"],
            "v2"
        );
    }

    #[test]
    fn all_twelve_new_icons_resolve() {
        for name in [
            "clock", "play", "pause", "bell", "flame", "heart", "sun", "moon", "bookmark",
            "filter", "link", "volume",
        ] {
            assert!(glyph(name).is_some(), "new icon {name} must resolve");
        }
    }

    #[test]
    fn slider_formats_negative_and_decimal_values_and_renders_label() {
        assert_eq!(format_slider_value(-15.0, 1.0), "-15");
        assert_eq!(format_slider_value(0.0, 1.0), "0");
        assert_eq!(format_slider_value(-0.0, 0.5), "0");
        assert_eq!(format_slider_value(-2.5, 0.5), "-2.5");
        assert_eq!(format_slider_value(1.25, 0.25), "1.25");
        assert_eq!(format_slider_value(3.10, 0.1), "3.1");
        assert_eq!(format_slider_value(1200.0, 1.0), "1,200");

        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let node = json!({
                "t": "slider",
                "p": {"label": "温度", "value": -2.5, "min": -10.0, "max": 10.0, "step": 0.5}
            });
            tree(s, &crate::theme::kit(false), "w", &node)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            view,
            (320.0, 160.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.contains(&"温度".to_owned()), "{texts:?}");
        assert!(texts.contains(&"-2.5".to_owned()), "{texts:?}");
    }

    #[test]
    fn brackets_become_a_note_only_beside_a_figure() {
        let split = |value: &str| {
            let (main, notes) = figure_note(value);
            (main, notes.join("|"))
        };
        let of = |main: &str, notes: &str| (main.to_owned(), notes.to_owned());
        assert_eq!(
            split("$156.69（约 25,305 日元）"),
            of("$156.69", "约 25,305 日元")
        );
        assert_eq!(
            split("$105.21（约 1 日元） / $300（约 2 日元）"),
            of("$105.21 / $300", "约 1 日元|约 2 日元")
        );
        assert_eq!(split("2.96 (about 3)"), of("2.96", "about 3"));
        assert_eq!(split("停投（消耗 $0）"), of("停投", "消耗 $0"));
        for whole in [
            "",
            "53",
            "正常（已恢复）",
            "f(x) = 2",
            "(1,200)",
            "（12）",
            "3（未完",
            "4 (a (b))",
            "5（）",
            "12 Long Road, Room 1205 W",
        ] {
            assert_eq!(split(whole), of(whole, ""));
        }
    }

    #[test]
    fn one_list_has_one_layout() {
        fn view(items: &Value, _: &mut rune::Cx<Value>) -> El {
            let s = State::default();
            let card = json!({"t":"card","p":{},"c":[{"t":"pairs","p":{"items":items}}]});
            let k = crate::theme::kit(false);
            answer(&s, &k, (&Arc::new(card), ""), "", "r", 300., None).w(300.)
        }
        let long = "A measure with a name that needs the line";
        for second in ["Rate", long] {
            let items = json!([
                ["Spend", "$1"],
                [second, "$3"],
                ["C", "4"],
                ["D", "5"],
                ["E", "6"]
            ]);
            let mut rt = rune::Runtime::new(items, view, (300., 600.), rune::Env::new(false, 1.));
            rt.frame(0.);
            let all = rt.elements();
            let at = |words: &str| all.iter().find(|e| e.text.as_deref() == Some(words));
            for (name, figure) in [("Spend", "$1"), (second, "$3"), ("C", "4"), ("D", "5")] {
                let (name, figure) = (at(name).unwrap().rect, at(figure).unwrap().rect);
                assert_eq!(figure[1], name[1], "{second}: {name:?} {figure:?}");
                assert!(name[0] + name[2] <= figure[0], "{name:?} {figure:?}");
            }
            // Every column is named, right over what it holds.
            let (name, value) = (at("名称").unwrap().rect, at("数值").unwrap().rect);
            let (first, figure) = (at("Spend").unwrap().rect, at("$3").unwrap().rect);
            assert_eq!(name[0], first[0]);
            assert_eq!(value[0] + value[2], figure[0] + figure[2]);
        }
    }

    #[test]
    fn named_pairs_side_by_side_are_one_table_and_stack_without_room() {
        fn shown(cells: Value, room: f32) -> Vec<(String, [f32; 4])> {
            struct App(Value, f32);
            let parts = match cells.as_array() {
                Some(one) if one.len() == 1 => cells,
                _ => json!([{"t":"columns","p":{},"c":cells}]),
            };
            let card = json!({"t":"card","p":{},"c":parts});
            let mut rt = rune::Runtime::new(
                App(card, room),
                |app: &App, _: &mut rune::Cx<App>| {
                    let k = crate::theme::kit(false);
                    let s = State::default();
                    answer(&s, &k, (&Arc::new(app.0.clone()), ""), "", "r", app.1, None).w(app.1)
                },
                (room, 900.),
                rune::Env::new(false, 1.),
            );
            rt.frame(0.);
            rt.elements()
                .into_iter()
                .filter_map(|e| {
                    let rule = (e.rect[2] == 1.).then(|| "|".to_owned());
                    Some((e.text.or(rule)?, e.rect))
                })
                .collect()
        }
        let joined = |all: &[(String, [f32; 4])]| {
            let mut rules: Vec<_> = all.iter().filter(|e| e.0 == "|").map(|e| e.1).collect();
            rules.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
            assert!(rules.len() > 4, "{all:?}");
            for pair in rules.windows(2).filter(|pair| pair[0][0] == pair[1][0]) {
                let space = pair[1][1] - pair[0][1] - pair[0][3];
                assert!(space <= 1.01, "{rules:?}");
            }
        };
        let at = |all: &[(String, [f32; 4])], words: &str| {
            let found: Vec<_> = all.iter().filter(|e| e.0 == words).map(|e| e.1).collect();
            assert_eq!(found.len(), 1, "{words}: {all:?}");
            found[0]
        };
        let count =
            |all: &[(String, [f32; 4])], words: &str| all.iter().filter(|e| e.0 == words).count();
        let ends = |r: [f32; 4]| r[0] + r[2];
        let android = json!([
            ["Spend", "$105.21 (about 16,991)"],
            ["Installs", "52"],
            ["Cost", "$2.02"]
        ]);
        let iphone = json!([
            ["Spend", "$51.48"],
            ["Installs (live)", "1 (late)"],
            ["Rate", "0.91%"]
        ]);
        // A figure's note is beside it, in the same size, and each table keeps it that way.
        let beside = |all: &[(String, [f32; 4])], figure: &str, note: &str| {
            let (figure, note) = (at(all, figure), at(all, note));
            assert!((figure[1] - note[1]).abs() < 1., "{all:?}");
            assert_eq!(figure[3], note[3]);
            assert!(ends(figure) <= note[0], "{all:?}");
        };
        let bare = json!([{"t":"pairs","p":{"title":"A","items":[["Spend","$105.21"],["Rate","1%"]]}},
            {"t":"pairs","p":{"title":"B","items":[["Spend","$51.48"],["Rate","2%"]]}}]);
        let stacked = shown(bare, 200.);
        assert_eq!(count(&stacked, "Spend"), 2);
        assert!(at(&stacked, "A")[1] < at(&stacked, "B")[1]);
        assert!((ends(at(&stacked, "$105.21")) - ends(at(&stacked, "$51.48"))).abs() < 1.);
        assert!(stacked.iter().all(|e| ends(e.1) <= 200.5), "{stacked:?}");
        for named in [
            json!([{"t":"pairs","p":{"title":"Android","items":android}},{"t":"pairs","p":{"label":"iPhone","items":iphone}}]),
            json!([{"t":"card","p":{"title":"Android"},"c":[{"t":"pairs","p":{"items":android}}]},
                {"t":"stack","p":{},"c":[{"t":"text","p":{"value":"iPhone"}},{"t":"pairs","p":{"items":iphone}}]}]),
        ] {
            let table = shown(named.clone(), 560.);
            for (name, figure, note) in [
                ("Android", "$105.21", "about 16,991"),
                ("iPhone", "1", "live\u{2003}late"),
            ] {
                assert!(at(&table, name)[1] < at(&table, figure)[1]);
                beside(&table, figure, note);
            }
            assert_eq!(at(&table, "$105.21")[1], at(&table, "$51.48")[1]);
            joined(&table);
            assert_eq!(count(&table, "–"), 2);
            // Without room for the notes' columns, two tables, their columns in line.
            let apart = shown(named.clone(), 340.);
            assert_eq!(count(&apart, "Spend"), 2);
            beside(&apart, "$105.21", "about 16,991");
            beside(&apart, "1", "late");
            assert!((ends(at(&apart, "$105.21")) - ends(at(&apart, "$51.48"))).abs() < 1.);
            assert!(apart.iter().all(|e| ends(e.1) <= 340.5), "{apart:?}");
            let narrow = shown(named, 160.);
            assert_eq!(count(&narrow, "Spend"), 2);
            // Not even room for that: on the figure's own line, in one piece of text.
            assert_eq!(count(&narrow, "$105.21\u{2002}about 16,991"), 1);
            assert!(at(&narrow, "$2.02")[1] < at(&narrow, "iPhone")[1]);
            assert!(narrow.iter().all(|e| ends(e.1) <= 160.5), "{narrow:?}");
        }
        let pairs = |items: Value| json!([{"t":"pairs","p":{"title":"Today","items":items}}]);
        let glance = shown(
            pairs(json!([
                ["Spend", "$156.69 (about 25,305)"],
                ["Used", "34.8%"],
                ["Installs", "53 次"]
            ])),
            520.,
        );
        beside(&glance, "$156.69", "about 25,305");
        assert!(at(&glance, "$156.69")[1] < at(&glance, "34.8%")[1]);
        let pair = json!([["Spend", "$156.69 (about 25,305)"], ["Used", "34.8%"]]);
        let glance = shown(pairs(pair), 520.);
        let spend = at(&glance, "$156.69\u{2002}about 25,305");
        assert!(at(&glance, "Spend")[1] < spend[1]);
        assert_eq!(spend[1], at(&glance, "34.8%")[1]);
        let timed = shown(pairs(json!([["Starts", "15:00"], ["Seats", "12"]])), 520.);
        assert!(at(&timed, "15:00")[1] < at(&timed, "12")[1]);
        let tight = json!([["Spend", "$156.69"], ["Used", "34.8%"], ["Installs", "53"]]);
        let tight = shown(pairs(tight), 200.);
        assert!(at(&tight, "$156.69")[1] < at(&tight, "34.8%")[1]);
        let apart = shown(
            json!([{"t":"pairs","p":{"title":"Disk","items":[["Free","12"]]}},{"t":"pairs","p":{"title":"Mail","items":[["Unread","3"]]}}]),
            520.,
        );
        assert_eq!(count(&apart, "–"), 0);
        assert!(at(&apart, "12")[1] < at(&apart, "Mail")[1]);
    }

    #[test]
    fn widget_row_names() {
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                let node = json!({"t":"rows","c":[
                    {"t":"row","p":{"title":"Report","meta":"Today","value":"+3","press":{"$h":1}}},
                    {"t":"row","p":{"title":"Reminders"},"c":[
                        {"t":"toggle","p":{"value":true,"change":{"$h":2}}}
                    ]},
                    {"t":"row","p":{"title":"Paid"},"c":[
                        {"t":"check","p":{"value":false,"change":{"$h":3}}}
                    ]},
                    {"t":"row","p":{"title":"Account"},"c":[
                        {"t":"toggle","p":{"label":"Sync","value":true}}
                    ]}
                ]});
                tree(s, &crate::theme::kit(false), "w", &node)
            },
            (320., 320.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        let nodes = rt.accessibility_tree().nodes;
        for (key, label) in [
            ("widget-row-r.0", "Report, Today, +3"),
            ("widget-toggle-r.1.0", "Reminders"),
            ("widget-check-r.2.0", "Paid"),
            ("widget-toggle-r.3.0", "Sync"),
        ] {
            let (_, node) = nodes
                .iter()
                .find(|(_, n)| n.author_id() == Some(key))
                .unwrap();
            assert_eq!(node.label(), Some(label), "{key}");
        }
        let elements = rt.elements();
        let can_focus = |key| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .focusable
        };
        assert!(can_focus("widget-toggle-r.1.0"));
        assert!(!can_focus("widget-toggle-r.3.0"));
    }

    #[test]
    fn a_slider_without_a_caption_keeps_the_card_name_for_screen_readers() {
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let node = json!({
                "t":"card", "p":{"source":"Mixer"}, "c":[
                    {"t":"slider","p":{"value":10,"change":{"$h":1}}},
                    {"t":"slider","p":{"value":20,"label":"Bass","change":{"$h":2}}}
                ]
            });
            tree(s, &crate::theme::kit(false), "w", &node)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            view,
            (320.0, 240.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let names: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "slider")
            .filter_map(|e| e.label)
            .collect();
        assert_eq!(names, ["Mixer", "Bass"]);
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|e| e.text.as_deref() == Some("Mixer"))
                .count(),
            1
        );
    }

    #[test]
    fn select_matches_by_value_and_index_with_duplicate_labels() {
        let code = r#"widget({
            view: ({ kept }) => select({
                value: kept?.picked ?? "first",
                options: [
                    { value: "first", label: "Same Label" },
                    { value: "second", label: "Same Label" }
                ],
                change: v => keep({ picked: v })
            })
        })"#;
        let mut s = State {
            ready: true,
            fixture: true,
            islands: vec![
                json!({"id":"w", "name":"Left", "version":"v1"}),
                json!({"id":"v", "name":"Right", "version":"v1"}),
            ],
            ..State::default()
        };
        super::fixture_load(&mut s, "w", code, json!({}));
        super::fixture_load(&mut s, "v", code, json!({}));
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                el().w_full()
                    .h_full()
                    .child(
                        row()
                            .w_full()
                            .child(el().w(320.).child(super::body(s, &k, "w")))
                            .child(el().w(320.).child(super::body(s, &k, "v"))),
                    )
                    .children(overlays(s, &k))
            },
            (640.0, 320.0),
            rune::Env::new(false, 1.0),
        );
        for (id, left) in [("v", 320.), ("w", 0.)] {
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let [x, y, w, h] = rt
                .elements()
                .into_iter()
                .find(|e| e.role == "combobox" && (left..left + 320.).contains(&e.rect[0]))
                .unwrap()
                .rect;
            rt.pointer_down(x + w / 2., y + h / 2.);
            rt.pointer_up(x + w / 2., y + h / 2.);
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            let (ox, oy) = rt.find("option1").unwrap();
            assert!(
                (x..x + w).contains(&ox) && oy > y + h,
                "{id}: {ox} {oy} vs {x} {y} {w} {h}"
            );
            rt.pointer_down(ox, oy);
            rt.pointer_up(ox, oy);
            rt.frame(0.);
            assert_eq!(rt.state.widgets.live[id].kept, json!({"picked": "second"}));
            if id == "v" {
                assert!(rt.state.widgets.live["w"].kept.get("picked").is_none());
            }
        }
    }

    #[test]
    fn node_key_stabilizes_input_state_when_items_are_inserted_above() {
        let mut s = State::default();
        let before = json!({"t":"stack","p":{},"c":[
            {"t":"input","p":{"key":"note-a","value":"alpha"}}
        ]});
        let kit = crate::theme::kit(false);
        let cx = Cx::widget(&s, &kit, "w", 270.0, None);
        let key_before = format!("widget-input-{}", child_path("r", 0, &before["c"][0]));
        let edit_store = edit_key(&cx, &key_before);
        let mut focused = TextEdit::new("typing");
        focused.focused = true;
        s.edits.insert(edit_store.clone(), focused);

        let after = json!({"t":"stack","p":{},"c":[
            {"t":"input","p":{"key":"note-new","value":"fresh"}},
            {"t":"input","p":{"key":"note-a","value":"alpha"}}
        ]});
        let key_after = format!("widget-input-{}", child_path("r", 1, &after["c"][1]));
        assert_eq!(key_before, key_after);
        assert_eq!(key_after, "widget-input-r:k:note-a");
        assert_eq!(s.edits[&edit_store].text, "typing");
        assert!(s.edits[&edit_store].focused);
    }

    #[test]
    fn card_folded_button_icon_disabled_and_chart_ring_custom_props() {
        fn card_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let node = json!({
                "t": "card",
                "p": {"title": "Details", "fold": "det", "folded": true},
                "c": [{"t": "text", "p": {"value": "Hidden body"}}]
            });
            tree(s, &crate::theme::kit(false), "w", &node)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            card_view,
            (320.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts = |rt: &rune::Runtime<State>| -> Vec<String> {
            rt.elements().into_iter().filter_map(|e| e.text).collect()
        };
        assert!(!texts(&rt).contains(&"Hidden body".to_owned()));
        let (fx, fy) = rt.find("widget-fold-r").unwrap();
        rt.pointer_down(fx, fy);
        rt.pointer_up(fx, fy);
        rt.frame(0.0);
        assert!(texts(&rt).contains(&"Hidden body".to_owned()));

        fn btn_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let node = json!({
                "t": "button",
                "p": {"label": "Run", "icon": "play", "disabled": true, "press": {"$h": 0}}
            });
            tree(s, &crate::theme::kit(false), "w", &node)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            btn_view,
            (320.0, 120.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("widget-button-r").is_some());

        fn ring_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let node = json!({
                "t": "ring",
                "p": {"value": 3, "max": 5, "size": 96, "center": "3/5", "label": "Tasks"}
            });
            col()
                .w_full()
                .child(tree(s, &crate::theme::kit(false), "w", &node))
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            ring_view,
            (320.0, 160.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.contains(&"3/5".to_owned()), "{texts:?}");
        assert!(!texts.contains(&"60%".to_owned()), "{texts:?}");
        let ring_rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("widget-ring-r"))
            .unwrap()
            .rect;
        assert!((ring_rect[3] - 96.0).abs() < 1.0, "{ring_rect:?}");

        let (s, k, root) = (
            State::default(),
            crate::theme::kit(false),
            Arc::new(json!({})),
        );
        let widget = Cx::base(&s, &k, "w", 720.0);
        let reply = |room| Cx {
            reply: Some((&root, "o")),
            ..Cx::base(&s, &k, "w", room)
        };
        let tall = |cx: &Cx, p: Value| chart_height(cx, &json!({ "p": p }));
        assert_eq!(tall(&widget, json!({})), 64.0);
        assert_eq!(tall(&widget, json!({"height": 20})), 48.0);
        assert_eq!(tall(&widget, json!({"height": 140})), 140.0);
        assert_eq!(tall(&widget, json!({"height": 500})), 220.0);
        // A reply as wide as the bubble keeps a chart's shape; a phone's has room for an axis.
        assert!(tall(&reply(720.0), json!({})) > 100.0);
        assert_eq!(tall(&reply(320.0), json!({})), 96.0);

        fn bars_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let node = json!({
                "t": "bars",
                "p": {"values": [10, 25, 40], "labels": ["Mon", "Tue", "Wed"], "height": 120}
            });
            tree(s, &crate::theme::kit(false), "w", &node)
        }
        let mut s = State::default();
        s.widgets
            .chart_hover
            .insert("w\nwidget-bars-r".to_owned(), 1);
        let mut rt = rune::Runtime::new(s, bars_view, (320.0, 200.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let helps: Vec<String> = rt.elements().into_iter().filter_map(|e| e.help).collect();
        assert!(helps.contains(&"Tue: 25".to_owned()), "{helps:?}");
        one_tip(&mut rt, "widget-bars-r-bar-1", "Tue: 25");

        fn line_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let node = json!({
                "t": "line",
                "p": {"values": [1.5, 4.25, 3.0], "labels": ["A", "B", "C"], "height": 110}
            });
            tree(s, &crate::theme::kit(false), "w", &node)
        }
        let mut s = State::default();
        s.widgets
            .chart_hover
            .insert("w\nwidget-line-r".to_owned(), 1);
        let mut rt = rune::Runtime::new(s, line_view, (320.0, 200.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let helps: Vec<String> = rt.elements().into_iter().filter_map(|e| e.help).collect();
        assert!(helps.contains(&"B: 4.25".to_owned()), "{helps:?}");
        one_tip(&mut rt, "widget-line-r-pt-1", "B: 4.25");

        fn one_tip(rt: &mut rune::Runtime<State>, key: &str, value: &str) {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_move(x, y);
            rt.frame(0.01);
            rt.frame(0.9);
            let native = rt.help_tooltip().is_some_and(|(text, _)| text == value);
            let inline = rt
                .elements()
                .iter()
                .filter(|e| e.text.as_deref() == Some(value))
                .count();
            assert_eq!(usize::from(native) + inline, 1, "{key}");
        }
    }

    #[test]
    fn card_boolean_fold_true_and_fold_false_override_folded() {
        fn fold_true_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let rendered = Widget::load(
                r#"widget({ view: () => card({ title: "Toggle Me", fold: true }, text("Body")) })"#,
            )
            .unwrap()
            .render()
            .unwrap();
            tree(s, &crate::theme::kit(false), "w", &rendered)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            fold_true_view,
            (320.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts = |rt: &rune::Runtime<State>| -> Vec<String> {
            rt.elements().into_iter().filter_map(|e| e.text).collect()
        };
        assert!(texts(&rt).contains(&"Body".to_owned()));
        let (fx, fy) = rt
            .find("widget-fold-r")
            .expect("fold: true must render fold toggle");
        rt.pointer_down(fx, fy);
        rt.pointer_up(fx, fy);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(!texts(&rt).contains(&"Body".to_owned()));

        fn fold_false_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let locked = Widget::load(
                r#"widget({ view: () => card({ title: "Always Open", fold: false, folded: true }, text("Visible")) })"#,
            )
            .unwrap()
            .render()
            .unwrap();
            tree(s, &crate::theme::kit(false), "w", &locked)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            fold_false_view,
            (320.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("widget-fold-r").is_none());
        assert!(texts(&rt).contains(&"Visible".to_owned()));
    }

    #[test]
    fn a_narrow_card_keeps_titles_readable_and_its_controls_in_line() {
        struct App(Value, f32);
        let shown = |card: Value, room: f32| {
            let mut rt = rune::Runtime::new(
                App(card, room),
                |app: &App, _: &mut rune::Cx<App>| {
                    let k = crate::theme::kit(false);
                    let s = State::default();
                    let pin = el().size(28., 28.).key("pin");
                    let root = Arc::new(app.0.clone());
                    answer(&s, &k, (&root, ""), "", "r", app.1, Some(pin)).w(app.1)
                },
                (room, 900.),
                rune::Env::new(false, 1.),
            );
            rt.frame(0.);
            rt
        };
        let words = |rt: &rune::Runtime<App>, words: &str| {
            let all = rt.elements();
            all.iter()
                .find(|e| e.text.as_deref() == Some(words))
                .unwrap_or_else(|| panic!("{words}: {all:?}"))
                .rect
        };
        let title = "A task with a very long title that runs into all it carries";
        let rows = json!({"t":"card","p":{"title":"Tasks"},"c":[{"t":"rows","p":{},"c":[
            {"t":"row","p":{"title":title,"tag":"Finance","meta":"a long note that also asks for its place","value":"$12,000.00"}}
        ]}]});
        let rt = shown(rows.clone(), 280.);
        let (name, note) = (
            words(&rt, title),
            words(&rt, "a long note that also asks for its place"),
        );
        assert!(
            name[2] > 110. && note[1] >= name[1] + name[3],
            "{name:?} {note:?}"
        );
        let rt = shown(rows, 560.);
        assert!(words(&rt, "a long note that also asks for its place")[0] > words(&rt, title)[0]);

        let pairs =
            |items: Value| json!({"t":"card","p":{},"c":[{"t":"pairs","p":{"items":items}}]});
        let rt = shown(pairs(json!([["Visits", "48"]])), 400.);
        assert!(rt.find("pin").unwrap().0 > words(&rt, "48")[0]);
        let rt = shown(pairs(json!([["Order", "A-1"], ["State", "Sent"]])), 400.);
        assert!(rt.find("pin").unwrap().1 < words(&rt, "Order")[1]);

        let slider = |name: &str, label: &str| json!({"t":"slider","p":{"name":name,"label":label,"min":0,"max":10,"value":5}});
        let card = json!({"t":"card","p":{"title":"Plan"},"c":[slider("a", "Daily spend"), slider("b", "Price")]});
        let rt = shown(card, 560.);
        let all = rt.elements();
        let starts: Vec<_> = all
            .iter()
            .filter(|e| e.role == "slider")
            .map(|e| e.rect[0])
            .collect();
        assert!(starts.len() == 2 && starts[0] == starts[1], "{starts:?}");
    }

    #[test]
    fn an_axis_counts_in_round_steps_around_every_value() {
        for (low, top, h, ticks) in [
            (
                0.0,
                8400.0,
                130.0,
                vec![0.0, 2500.0, 5000.0, 7500.0, 10000.0],
            ),
            (-3.0, 4.0, 130.0, vec![-4.0, -2.0, 0.0, 2.0, 4.0]),
            (0.1, 0.3, 64.0, vec![0.1, 0.2, 0.3]),
            (5.0, 5.0, 32.0, vec![0.0, 5.0]),
            (0.0, 0.0, 32.0, vec![0.0, 1.0]),
        ] {
            let shown = round_ticks(low, top, h);
            assert_eq!(shown.len(), ticks.len(), "{low}..{top}: {shown:?}");
            for (a, b) in shown.iter().zip(&ticks) {
                assert!((a - b).abs() < 1e-6, "{low}..{top}: {shown:?}");
            }
        }
    }

    #[test]
    fn a_shorter_line_ends_under_its_last_label() {
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                // A figure between two gaps is drawn as a dot.
                let values = json!([[1, null, 3], [5, null, 7, null, 9, 9, 9]]);
                let node = json!({"t":"line","p":{"values":values}});
                tree(s, &crate::theme::kit(false), "w", &node)
            },
            (320.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let [short, long] = [0, 1].map(|line| {
            let dot = format!("widget-line-r-sample-{line}-2");
            rt.presented(&dot).unwrap().0[0]
        });
        assert_eq!(short, long, "both stand for the third label");
    }

    #[test]
    fn a_reply_puts_a_subtitle_beside_its_title_and_names_its_charts() {
        struct App(Value, f32);
        let shown = |parts: Value, room: f32| -> Vec<(String, [f32; 4])> {
            let card = json!({"t":"card","p":{},"c":parts});
            let mut rt = rune::Runtime::new(
                App(card, room),
                |app: &App, _: &mut rune::Cx<App>| {
                    let k = crate::theme::kit(false);
                    let s = State::default();
                    answer(&s, &k, (&Arc::new(app.0.clone()), ""), "", "r", app.1, None).w(app.1)
                },
                (room, 900.),
                rune::Env::new(false, 1.),
            );
            rt.frame(0.);
            let all = rt.elements().into_iter();
            all.filter_map(|e| Some((e.text?, e.rect))).collect()
        };
        let at = |all: &[(String, [f32; 4])], words: &str| {
            all.iter()
                .find(|e| e.0 == words)
                .unwrap_or_else(|| panic!("{words}: {all:?}"))
                .1
        };
        let long = "waiting for the lawyer to send back the marked copy with all of the changes";
        let rows = json!([{"t":"rows","p":{},"c":[
            {"t":"row","p":{"title":"Quote","meta":"today, before 18:00"}},
            {"t":"row","p":{"title":"Contract","tag":"Open","meta":long,"value":"$5"}},
        ]}]);
        for room in [300., 560.] {
            let all = shown(rows.clone(), room);
            for (title, meta) in [("Quote", "today, before 18:00"), ("Contract", long)] {
                let (title, meta) = (at(&all, title), at(&all, meta));
                if room > 500. {
                    assert_eq!(title[1], meta[1], "{all:?}");
                    assert!(meta[0] >= title[0] + title[2], "{all:?}");
                } else {
                    assert!(meta[1] >= title[1] + title[3], "{all:?}");
                }
                assert!(meta[0] + meta[2] <= room, "{room}: {all:?}");
                assert_eq!(title[3], at(&all, "Open")[3], "one size: {all:?}");
            }
            // Four columns, four names, in line with what they hold; no pill, no second size.
            assert_eq!(at(&all, "名称")[0], at(&all, "Quote")[0]);
            assert_eq!(at(&all, "状态")[0], at(&all, "Open")[0]);
            assert_eq!(at(&all, "说明")[0], at(&all, long)[0]);
            let end = |r: [f32; 4]| r[0] + r[2];
            assert_eq!(end(at(&all, "金额")), end(at(&all, "$5")));
        }
        // Rows a card lists one by one are one table too, and the Bot's own names win.
        let mut rows = rows[0]["c"].clone();
        rows[0]["p"]["heads"] = json!({"title":"Task","meta":"Due"});
        let all = shown(rows, 560.);
        assert!(at(&all, "Task")[1] < at(&all, "Quote")[1]);
        assert_eq!(at(&all, "Due")[0], at(&all, "today, before 18:00")[0]);
        assert_eq!(all.iter().filter(|e| e.0 == "Task").count(), 1);

        // Lists whose columns have other names stay two tables.
        let list = |names: [&str; 2], title: &str| {
            json!({"t":"rows","p":{"heads":{"title":names[0],"meta":names[1]}},"c":[
            {"t":"row","p":{"title":title,"meta":"x"}}, {"t":"row","p":{"title":"other","meta":"y"}}]})
        };
        let two = json!([
            list(["Task", "Due"], "Quote"),
            list(["Person", "Role"], "Ann")
        ]);
        let all = shown(two, 560.);
        let order = ["Task", "Quote", "Person", "Ann"].map(|w| at(&all, w)[1]);
        assert!(order.is_sorted_by(|a, b| a < b), "{all:?}");

        // Things with a state are a progress report: each state once, its things under it, and
        // no names of columns. The figure says what it is by itself.
        let row = |title: &str, tag: &str, tone: &str, meta: &str| json!({"t":"row","p":{"title":title,"tag":tag,"tone":tone,"meta":meta,"value":"$5"}});
        let work = json!([{"t":"rows","p":{"heads":{"title":"Task","value":"Budget"}},"c":[
            row("Login", "Doing", "warning", "by Monday"),
            row("Export", "Done", "success", "shipped"),
            row("Billing", "Doing", "warning", long),
        ]}]);
        for room in [300., 640.] {
            let all = shown(work.clone(), room);
            let count = |w: &str| all.iter().filter(|e| e.0 == w).count();
            assert_eq!((count("Doing"), count("Done"), count("Task")), (1, 1, 0));
            assert_eq!(count("Budget"), 3);
            let order = ["Doing", "Login", "Billing", "Done", "Export"].map(|w| at(&all, w)[1]);
            assert!(order.is_sorted_by(|a, b| a < b), "{room}: {all:?}");
            for (title, meta) in [
                ("Login", "by Monday"),
                ("Billing", long),
                ("Export", "shipped"),
            ] {
                let (title, meta) = (at(&all, title), at(&all, meta));
                assert_eq!(title[0], at(&all, "Doing")[0]);
                assert_eq!(room > 600., title[1] == meta[1], "{all:?}");
                assert_eq!(room > 600., title[0] < meta[0], "{all:?}");
                assert!(meta[0] + meta[2] <= room, "{all:?}");
            }
        }

        // Rings and bars are one kind of block: the name and the figure stand on what fills it.
        let shares = json!([
            {"t":"columns","p":{},"c":[
                {"t":"ring","p":{"label":"Budget","value":72,"max":100,"center":"7,200 / 10,000"}},
                {"t":"ring","p":{"label":"Goal","value":40}},
            ]},
            {"t":"progress","p":{"label":"Daily","value":97}},
        ]);
        for room in [300., 560.] {
            let all = shown(shares.clone(), room);
            for (name, figure) in [
                ("Budget", "7,200 / 10,000"),
                ("Goal", "40%"),
                ("Daily", "97%"),
            ] {
                let (name, figure) = (at(&all, name), at(&all, figure));
                assert_eq!(name[1], figure[1], "{all:?}");
                assert_eq!(name[0], at(&all, "Budget")[0]);
                assert_eq!(figure[0], at(&all, "40%")[0]);
                assert!(name[0] + name[2] <= figure[0], "{all:?}");
            }
        }
        let figures = json!([{"t":"grid","p":{},"c":[
            {"t":"stat","p":{"label":"Orders","value":"128"}},
            {"t":"stat","p":{"label":"Refunds","value":"3"}},
        ]}]);
        let mut led = figures.clone();
        let quota = json!({"t":"progress","p":{"label":"Quota","value":62,"max":100}});
        led.as_array_mut().unwrap().push(quota);
        for figures in [figures, led] {
            let all = shown(figures, 560.);
            assert_eq!(at(&all, "128")[1], at(&all, "3")[1]);
            assert!(at(&all, "Orders")[1] < at(&all, "128")[1]);
        }
        for kind in ["bars", "line"] {
            let chart = json!([{"t":kind,"p":{"label":"Weekly orders","values":[1, 2, 3]}}]);
            at(&shown(chart, 560.), "Weekly orders");
        }
    }

    #[test]
    fn missing_card_values_leave_gaps_and_never_announce_zero() {
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                let card = json!({"t":"card","p":{},"c":[
                    {"t":"ring","p":{"label":"A","value":null,"center":"0%"}},
                    {"t":"progress","p":{"label":"B","value":0}},
                    {"t":"ring","p":{"label":"C","value":12,"max":0,"center":"12%"}},
                    {"t":"line","p":{"labels":["X","Y","Z"],"values":[12,null,37]}},
                {"t":"line","p":{"labels":["A","B","C"],"values":[null,0,null]}},
                {"t":"bars","p":{"labels":["A","B","C"],"values":[null,0,null]}},
                {"t":"line","p":{"labels":["D","E"],"values":[[12],[0,3]]}},
                    {"t":"bars","p":{"labels":["X","Y","Z"],"values":[12,null,37]}}
                ]});
                answer(s, &k, (&Arc::new(card), ""), "", "r", 400.0, None)
            },
            (400.0, 900.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.);
        let all = rt.elements();
        let labels: Vec<_> = all.iter().filter_map(|e| e.label.as_deref()).collect();
        let unknown = tr("未知");
        assert_eq!(
            all.iter()
                .filter(|e| e.text.as_deref() == Some("—") && e.help.as_ref() == Some(&unknown))
                .count(),
            2
        );
        assert!(
            labels.contains(&format!("A: {unknown}").as_str()),
            "{labels:?}"
        );
        assert!(labels.contains(&"B: 0%"));
        assert!(
            labels.contains(&format!("C: {unknown}").as_str()),
            "{labels:?}"
        );
        assert!(
            labels.contains(&format!("D: 12, E: {unknown}; D: 0, E: 3").as_str()),
            "{labels:?}"
        );
        assert_eq!(
            labels
                .iter()
                .filter(|v| **v == format!("A: {unknown}, B: 0, C: {unknown}"))
                .count(),
            2,
            "{labels:?}"
        );
        assert_eq!(
            labels
                .iter()
                .filter(|v| **v == format!("X: 12, Y: {unknown}, Z: 37"))
                .count(),
            2
        );
        assert_eq!(
            all.iter()
                .filter(|e| e.text.as_deref() == Some("0%"))
                .count(),
            1
        );
    }

    #[test]
    fn missing_widget_values_keep_spoken_names_and_show_dashes() {
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                let widget = json!({"t":"stack","c":[
                    {"t":"ring","p":{"label":"A","value":null,"center":"0%"}},
                    {"t":"progress","p":{"label":"B","value":8,"max":0}},
                    {"t":"line","p":{"values":[null]}},
                    {"t":"bars","p":{"values":[]}},
                    {"t":"progress","p":{"label":"C","value":0}}
                ]});
                tree(s, &crate::theme::kit(false), "w", &widget)
            },
            (320.0, 400.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let all = rt.elements();
        let text: Vec<_> = all.iter().filter_map(|e| e.text.as_deref()).collect();
        let unknown = tr("未知");
        assert_eq!(text.iter().filter(|v| **v == "—").count(), 3);
        assert!(text.contains(&tr("暂无记录").as_str()));
        assert!(
            all.iter()
                .any(|e| e.role == "progressbar" && e.label.as_deref() == Some("0%"))
        );
        for name in [
            format!("A: {unknown}"),
            format!("B: {unknown}"),
            unknown.clone(),
        ] {
            assert!(
                all.iter()
                    .any(|e| e.label.as_ref() == Some(&name) && e.help.as_ref() == Some(&unknown)),
                "{name}"
            );
        }
    }

    #[test]
    fn chart_figures_are_printed_as_given() {
        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let k = crate::theme::kit(false);
            let figures = json!([
                25305123,
                98765433,
                1234567.89,
                0.1 + 0.2,
                1.234e-5,
                1.0 / 3.0
            ]);
            let line = json!({"t":"line","p":{"values":figures}});
            let bars = json!({"t":"bars","p":{"values":figures}});
            let one = json!({"t":"bars","p":{"values":[25305123]}});
            let reply = json!({"t":"card","p":{},"c":[
                {"t":"bars","p":{"values":[3e9, 12e9]}}]});
            let reply = answer(s, &k, (&Arc::new(reply), ""), "", "r", 560.0, None);
            col()
                .w_full()
                .children([line, bars, one].iter().enumerate().map(|(n, node)| {
                    col()
                        .key(format!("chart-{n}"))
                        .child(tree(s, &k, "w", node))
                }))
                .child(reply)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            view,
            (600.0, 900.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let all = rt.elements();
        let helps: Vec<&str> = all.iter().filter_map(|e| e.help.as_deref()).collect();
        for figure in [
            "25,305,123",
            "98,765,433",
            "1,234,567.89",
            "0.3",
            "0.00001234",
            "0.333333333",
        ] {
            let shown = helps.iter().filter(|h| **h == figure).count();
            assert_eq!(shown, 2, "{figure}: {helps:?}");
        }
        let said = "25305123, 98765433, 1234567.89, 0.3, 0.00001234, 0.333333333";
        let named = all.iter().filter(|e| e.label.as_deref() == Some(said));
        assert_eq!(named.count(), 2);
        let has = |words: &str| all.iter().any(|e| e.text.as_deref() == Some(words));
        assert!(has("25,305,123") && has("15,000,000,000"));
    }

    #[test]
    fn list_row_preserves_tag_with_notes_and_handles_chart_overflow_and_cap() {
        fn rows_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let node = json!({
                "t": "rows",
                "p": {},
                "c": [
                    {
                        "t": "row",
                        "p": {
                            "title": "PR #42",
                            "tag": "Open",
                            "tone": "success",
                            "notes": [["review", "warning"], ["2 checks", ""]]
                        }
                    },
                    {
                        "t": "row",
                        "p": {
                            "title": "AAPL",
                            "value": "+3.2%",
                            "tone": "success"
                        }
                    }
                ]
            });
            tree(s, &crate::theme::kit(false), "w", &node)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            rows_view,
            (320.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.contains(&"Open".to_owned()), "{texts:?}");
        assert!(texts.iter().any(|t| t.contains("review")), "{texts:?}");
        assert!(texts.contains(&"+3.2%".to_owned()), "{texts:?}");

        fn chart_view(s: &State, _: &mut rune::Cx<State>) -> El {
            let mut many: Vec<Value> = (0..100).map(|i| json!(i)).collect();
            many.push(json!(1e308));
            let chart_node = json!({
                "t": "stack",
                "p": {},
                "c": [
                    {"t": "bars", "p": {"values": many}},
                    {"t": "bars", "p": {"values": [3e38_f64, -3e38_f64]}},
                    {"t": "line", "p": {"values": [1e308_f64, 3e38_f64, -3e38_f64]}}
                ]
            });
            tree(s, &crate::theme::kit(false), "w", &chart_node)
        }
        let mut rt = rune::Runtime::new(
            State::default(),
            chart_view,
            (320.0, 320.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let bar_count = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("widget-bars-r.0-bar-"))
            })
            .count();
        assert_eq!(bar_count, MAX_BARS);
    }

    #[test]
    fn charts_keep_null_slots_aligned_fall_back_for_single_datum_and_bound_labels() {
        let k = crate::theme::kit(false);
        let s = State::default();
        let single = tree(
            &s,
            &k,
            "w",
            &json!({"t":"bars","p":{"values":[null, 42],"labels":["Mon","Tue"],"unit":"ms"}}),
        );
        let mut rt = rune::Runtime::new(
            single,
            |e: &El, _| e.clone(),
            (270.0, 140.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            texts.contains(&"Tue".to_owned()) && texts.contains(&"42 ms".to_owned()),
            "{texts:?}"
        );

        // Line chart breaks across null gaps and draws a 6x6 square mark at an isolated datum.
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                let gapped = json!({
                    "t": "line",
                    "p": {
                        "values": [10, null, 25, null, 15, 30],
                        "labels": ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag"],
                        "unit": "%"
                    }
                });
                tree(s, &crate::theme::kit(false), "w", &gapped).w(246.0)
            },
            (246.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        let mark = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("widget-line-r-sample-0-2"))
            .expect("isolated point square mark");
        assert_eq!([mark.rect[2], mark.rect[3]], [6.0, 6.0]);
        for e in elements.iter().filter(|e| e.text.is_some()) {
            assert!(e.rect[0] + e.rect[2] <= 246.5, "label overflowed: {e:?}");
        }

        // Draw labels stay inside the canvas box.
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                let drawing = json!({
                    "t": "draw",
                    "p": {
                        "width": 200,
                        "height": 100,
                        "shapes": [{"label": [10, 50, "Night"]}]
                    }
                });
                tree(s, &crate::theme::kit(false), "w", &drawing).w(240.0)
            },
            (240.0, 160.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let canvas_rect = rt.presented("widget-draw-r").unwrap().0;
        for e in rt
            .elements()
            .into_iter()
            .filter(|e| e.path.contains("widget-draw-r"))
        {
            assert!(
                e.rect[0] >= canvas_rect[0] - 0.5
                    && e.rect[0] + e.rect[2] <= canvas_rect[0] + canvas_rect[2] + 0.5,
                "draw child overflowed canvas: {e:?} vs {canvas_rect:?}"
            );
        }
    }

    #[test]
    fn reply_select_updates_local_draft_and_source_moves_below_widget_card_body() {
        static CARD: std::sync::LazyLock<Arc<Value>> = std::sync::LazyLock::new(|| {
            Arc::new(json!({
                "t": "card",
                "p": {"title": "Plan"},
                "c": [{
                    "t": "select",
                    "p": {
                        "key": "tier",
                        "label": "Tier",
                        "value": "basic",
                        "options": [
                            {"value": "basic", "label": "Basic"},
                            {"value": "pro", "label": "Pro"}
                        ]
                    }
                }]
            }))
        });
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                let k = crate::theme::kit(false);
                el().w_full()
                    .h_full()
                    .child(
                        answer(s, &k, (&CARD, "bot"), "reply-sel", "reply-sel", 360.0, None)
                            .w(360.0),
                    )
                    .children(overlays(s, &k))
            },
            (400.0, 260.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let combo = rt
            .elements()
            .into_iter()
            .find(|e| e.role == "combobox")
            .expect("enabled reply select");
        assert!(!combo.disabled);
        let [x, y, w, h] = combo.rect;
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (ox, oy) = rt.find("option1").expect("open reply select option1");
        rt.pointer_down(ox, oy);
        rt.pointer_up(ox, oy);
        rt.frame(0.0);
        assert_eq!(rt.state.replies.values("reply-sel").unwrap()["tier"], "pro");

        // Desktop widget card puts source line at the bottom after children.
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                let desktop_card = json!({
                    "t": "card",
                    "p": {"source": "GitHub", "title": "Open PRs"},
                    "c": [{"t": "text", "p": {"value": "2 waiting"}}]
                });
                tree(s, &crate::theme::kit(false), "w", &desktop_card)
            },
            (280.0, 200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        let y_of = |t: &str| {
            elements
                .iter()
                .find(|e| e.text.as_deref() == Some(t))
                .unwrap()
                .rect[1]
        };
        assert!(y_of("Open PRs") < y_of("2 waiting") && y_of("2 waiting") < y_of("GitHub"));
    }
}
