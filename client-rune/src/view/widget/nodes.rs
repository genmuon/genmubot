//! The 29 parts of docs/widgets.md, drawn with the workbench's own components. A part has no
//! colour, size or spacing of its own; only `draw`'s shapes carry colours.
use super::super::badge::{Tone, badge};
use super::super::panels;
use super::*;
use rune::{Phase, Shape, SurfaceFit, TextEdit, canvas};

/// Prefix in `view::SELECT_OPEN` for an open widget select: `widget-select:{island}\n{key}`.
const SELECT_PREFIX: &str = "widget-select:";
const GAP: f32 = 8.0;

#[derive(Clone, Copy)]
struct Cx<'a> {
    s: &'a State,
    k: &'a Kit,
    id: &'a str,
    /// Only host-rendered reply data gets local bindings. A script cannot set this.
    reply: Option<(&'a Arc<Value>, &'a str)>,
    /// A pinned reply drawn in its own pane, away from the chat and its notices.
    pane: bool,
    handle: Option<&'a El>,
    /// The card this part sits in: pressable rows and stats carry it too.
    card: Option<&'a Value>,
    /// The width this part has to itself: the pane's, less what cards, columns and grids
    /// around it take.
    room: f32,
    /// Inside a row that is pressed as a whole.
    in_row: bool,
}

/// Pressing a control of a card leaves the keyboard in a message being typed.
fn keeps_typing(cx: &Cx, key: El) -> El {
    crate::view::conversation::goes_on_typing(cx.s, key)
}

fn typing(cx: &Cx) -> bool {
    crate::view::conversation::typing(cx.s, crate::view::quota::PHONE)
}

/// What each of `n` equal shares of `room` gets, with a gap between them.
fn each_of(cx: &Cx, n: usize) -> f32 {
    let n = n.max(1) as f32;
    (cx.room - GAP * (n - 1.0)) / n
}

pub(super) fn image_key(run: &Run, url: &str) -> String {
    format!(
        "widget-image:{:?}:{}:{}:{url}",
        run.session, run.serial, run.version
    )
}

pub(super) fn tree(s: &State, k: &Kit, id: &str, node: &Value) -> El {
    let root = root_path("r", node);
    part(
        &Cx {
            in_row: false,
            s,
            k,
            id,
            reply: None,
            pane: false,
            handle: None,
            card: None,
            room: s.widgets.live.get(id).map_or(270.0, |live| live.width),
        },
        node,
        &root,
    )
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
    let has_title = node["t"] == "card" && str_of(node, "title").is_some();
    let titled = answers::titled(node).is_some();
    let mut cx = Cx {
        in_row: false,
        s,
        k,
        id,
        reply: Some((node, owner)),
        pane: path != id,
        handle: None,
        card: None,
        room,
    };
    let root = root_path(path, node);
    let content = |cx: &Cx| {
        let kind = node["t"].as_str().unwrap_or_default();
        if let Some(board) = board(cx, node) {
            board.key(format!("widget-{kind}-{root}"))
        } else if field_row(node) {
            let mut rows = Vec::new();
            push_fields(&mut rows, cx, node, &root);
            let list = panels::list(k, rows);
            if matches!(kind, "pairs" | "rows" | "spread") {
                return list.key(format!("widget-{kind}-{root}"));
            }
            list
        } else {
            part(cx, node, &root)
        }
    };
    // Only omit a heading the pane can already show in full. Keep a renamed
    // snapshot's original heading, as well as nested headings and sources.
    if cx.pane
        && titled
        && let Some(pin) = s.replies.pin(id)
        && let Some(title) = str_of(node, "title")
        && pin["name"] == title
        && rune::text::measure(title, &[], font(k, 15., 600.), None).0
            <= room + 6. - 2. * (crate::view::island_dock::key_size(s, id) + 2.)
    {
        return card(&cx, node, &root, None);
    }
    if let Some(handle) = handle {
        if has_title {
            cx.handle = Some(&handle);
            return part(&cx, node, &root);
        }
        // Beside a single line the key takes no height. Beside more it would leave a bare
        // column under itself, so there it stands where a title would.
        if !one_line(node) {
            return col()
                .w_full()
                .gap(GAP * 1.5)
                .child(handle.self_start())
                .child(content(&cx).w_full());
        }
        cx.room = (room - 36.).max(80.);
        return row()
            .w_full()
            .gap(GAP)
            .center_y()
            .child(content(&cx).grow(1.).min_w(0.).w(0.))
            .child(handle);
    }
    content(&cx)
}

/// One figure or one short part, whatever wraps it.
fn one_line(node: &Value) -> bool {
    match (node["t"].as_str(), node.list("c")) {
        (Some("card" | "stack" | "rows" | "columns" | "spread" | "grid"), [only]) => one_line(only),
        (Some("pairs"), _) => props(node).list("items").len() == 1,
        (Some("stat" | "text" | "badge" | "link" | "progress" | "row"), _) => true,
        _ => false,
    }
}

#[cfg(test)]
pub(super) fn still(s: &State, k: &Kit, node: &Value, path: &str) -> El {
    answer(s, k, (&Arc::new(node.clone()), ""), "", path, 460.0, None)
}

fn props(node: &Value) -> &Value {
    &node["p"]
}

fn str_of<'a>(node: &'a Value, key: &str) -> Option<&'a str> {
    props(node)[key].as_nonempty_str()
}

fn handler(node: &Value, key: &str) -> Option<u64> {
    props(node)[key]["$h"].as_u64()
}

fn root_path(base: &str, node: &Value) -> String {
    match str_of(node, "key") {
        Some(k) => format!("{base}:k:{k}"),
        None => base.to_owned(),
    }
}

fn child_path(parent: &str, index: usize, child: &Value) -> String {
    match str_of(child, "key") {
        Some(k) => format!("{parent}:k:{k}"),
        None => format!("{parent}.{index}"),
    }
}

/// A reply's button that is not drawn takes no place, wherever the Bot put it.
fn placed(cx: &Cx, part: &Value) -> bool {
    if cx.reply.is_none() {
        return true;
    }
    match part["t"].as_str() {
        Some("button") => answers::drawn(cx.s, props(part)),
        Some("stack" | "columns" | "spread" | "grid") => part
            .list("c")
            .iter()
            .any(|item| item["t"] != "spacer" && placed(cx, item)),
        _ => true,
    }
}

/// A titled reply keeps the standard restore action beside its pin. A pinned
/// pane has its own chrome and keeps the inline button.
fn title_reset(cx: &Cx, node: &Value) -> bool {
    cx.reply.is_some()
        && !cx.pane
        && node["t"] == "card"
        && str_of(node, "title").is_some()
        && node
            .list("c")
            .last()
            .is_some_and(|last| last["t"] == "button" && last["p"]["action"] == "reset")
}

fn field_row(node: &Value) -> bool {
    let field = |v: &Value| {
        matches!(
            v["t"].as_str(),
            Some("input" | "filter" | "stat" | "toggle" | "check" | "slider" | "details")
                | Some("line" | "bars" | "ring" | "progress" | "steps" | "row" | "pairs")
        )
    };
    let cells = node.list("c");
    match node["t"].as_str() {
        Some("columns" | "spread" | "grid") => {
            let named = |v: &Value| named_pairs(v).is_some();
            cells.iter().any(|v| field(v) || named(v))
                && cells.iter().all(|v| {
                    field(v)
                        || named(v)
                        || matches!(
                            v["t"].as_str(),
                            Some("button" | "spacer" | "text" | "badge" | "icon")
                        )
                })
        }
        Some("rows") => {
            props(node)["lined"] != false
                && !cells.is_empty()
                && cells.iter().all(|v| v["t"] == "row")
        }
        _ => field(node),
    }
}

/// Keep group insets and separators at one level, even inside a disclosure.
/// Every value and every field has a row of its own, so their names stand in one column.
fn push_fields(rows: &mut Vec<El>, cx: &Cx, node: &Value, path: &str) {
    let cells = node.list("c");
    let kind = node["t"].as_str().unwrap_or_default();
    let inset = Cx {
        room: (cx.room - 20.).max(0.),
        ..*cx
    };
    if matches!(kind, "columns" | "spread" | "grid")
        && let Some(groups) = pair_groups(cells)
    {
        for (name, items) in groups {
            push_pairs(rows, &inset, name, items);
        }
        return;
    }
    // Figures that open a card are read at a glance. Further down they are lines of the list:
    // there a slider's result would change its layout under the hand that moves it.
    if rows.is_empty()
        && let Some(figures) = stat_pairs(node)
        && let Some(line) = glance(cx, &figures, 10.)
    {
        rows.push(line);
        return;
    }
    if kind == "rows"
        || (matches!(kind, "columns" | "spread" | "grid")
            && (kind == "spread"
                || cells.iter().any(|v| v["t"] == "input")
                || cells.iter().all(|v| v["t"] == "stat")
                || cells
                    .iter()
                    .any(|v| matches!(v["t"].as_str(), Some("button" | "spacer")))
                || each_of(&inset, if kind == "grid" { 2 } else { cells.len() })
                    < reply_cell(&inset, node, 128.)))
    {
        let mut buttons = Vec::new();
        for (i, cell) in cells.iter().enumerate() {
            let at = child_path(path, i, cell);
            match cell["t"].as_str() {
                Some("button") if placed(cx, cell) => buttons.push(part(&inset, cell, &at)),
                Some("button" | "spacer") => {}
                _ => push_fields(rows, cx, cell, &at),
            }
        }
        if !buttons.is_empty() {
            rows.push(
                panels::settings_line()
                    .py(4.)
                    .gap(GAP)
                    .flex_wrap()
                    .justify_end()
                    .children(buttons),
            );
        }
        return;
    }
    // Beside a button or a caption, a named group still arrives here on its own.
    if let Some((name, items)) = named_pairs(node) {
        push_pairs(rows, &inset, name, items);
        return;
    }
    let mut line = panels::settings_line();
    match kind {
        "columns" | "grid" | "input" | "filter" | "stat" | "text" => line = line.py(4.),
        "steps" | "ring" | "progress" | "bars" | "line" => line = line.py(8.),
        "details" if props(node)["value"] == true => line = line.pb(8.),
        _ => {}
    }
    rows.push(line.child(part(&inset, node, path).grow(1.).min_w(0.)));
}

/// `pairs` and the name it goes by: its own, or that of the card or the caption over it.
fn named_pairs(node: &Value) -> Option<(Option<&str>, &[Value])> {
    let cells = node.list("c");
    let named = |pairs: &'_ Value| str_of(pairs, "title").is_some();
    match (node["t"].as_str()?, cells) {
        ("pairs", _) => Some((
            str_of(node, "title").or_else(|| str_of(node, "label")),
            node["p"].list("items"),
        )),
        ("card", [pairs]) if pairs["t"] == "pairs" && !named(pairs) => {
            // Anything more the card says needs the card.
            let plain = ["hero", "source", "icon", "fold", "folded"]
                .iter()
                .all(|key| props(node)[key].is_null());
            (plain && str_of(node, "title").is_some())
                .then(|| (str_of(node, "title"), pairs["p"].list("items")))
        }
        ("stack", [name, pairs])
            if matches!(name["t"].as_str(), Some("text" | "badge"))
                && pairs["t"] == "pairs"
                && !named(pairs) =>
        {
            Some((str_of(name, "value"), pairs["p"].list("items")))
        }
        _ => None,
    }
}

type Group<'a> = (Option<&'a str>, &'a [Value]);

fn pair_groups(cells: &[Value]) -> Option<Vec<Group<'_>>> {
    (cells.len() > 1)
        .then(|| cells.iter().map(named_pairs).collect())
        .flatten()
}

/// The name over a group of figures, or over a column of them.
fn group_name(k: &Kit, name: &str) -> El {
    text(name.to_owned())
        .font(font(k, 13., 600.))
        .color(k.c.text_base)
        .wrap_anywhere()
}

fn push_pairs(rows: &mut Vec<El>, cx: &Cx, name: Option<&str>, items: &[Value]) {
    rows.extend(name.map(|name| {
        panels::settings_line()
            .py(8.)
            .child(group_name(cx.k, name).role("heading"))
    }));
    rows.extend(
        items
            .iter()
            .map(|pair| panels::settings_line().py(8.).child(pair_readout(cx, pair))),
    );
}

/// Splits what stands in brackets from the words around it: `$156.69 (about ¥25,305)` is the
/// figure and its note. ASCII brackets count only after a space, so `f(x)` stays whole.
fn aside(value: &str) -> Option<(String, Vec<String>)> {
    let (mut main, mut notes) = (String::new(), Vec::new());
    let mut open: Option<(char, String)> = None;
    for c in value.chars() {
        match &mut open {
            Some((close, note)) if c == *close => {
                notes.push(std::mem::take(note).trim().to_owned());
                open = None;
            }
            // Brackets within brackets are not a plain note.
            Some(_) if matches!(c, '(' | '（') => return None,
            Some((_, note)) => note.push(c),
            None if c == '（' => open = Some(('）', String::new())),
            None if c == '(' && main.ends_with(' ') => open = Some((')', String::new())),
            None => main.push(c),
        }
    }
    let main = main.split_whitespace().collect::<Vec<_>>().join(" ");
    notes.retain(|note| !note.is_empty());
    (open.is_none() && !main.is_empty() && !notes.is_empty()).then_some((main, notes))
}

/// A reply's figure, and the note that goes under it. Words keep their brackets, unless a
/// figure stands there: `Paused ($0 spent)`.
fn figure_note(value: &str) -> (String, Vec<String>) {
    let figure = |words: &String| words.contains(|c: char| c.is_ascii_digit());
    match aside(value) {
        Some((main, note)) if figure(&main) || note.iter().any(figure) => (main, note),
        _ => (value.to_owned(), Vec::new()),
    }
}

fn note_face(k: &Kit) -> rune::TextStyle {
    crate::theme::tnum(font(k, 12., 400.))
}

/// Each figure's notes on one line, or one to a line for all of them when any would break.
fn note_words(k: &Kit, notes: &[&[String]], room: f32) -> Vec<String> {
    let line = |notes: &[String]| notes.join(" / ");
    let long = notes.iter().any(|notes| {
        rune::text::measure(&line(notes), &[], note_face(k), None)
            .0
            .ceil()
            > room
    });
    notes
        .iter()
        .map(|notes| {
            if long {
                line(notes).replace(" / ", "\n")
            } else {
                line(notes)
            }
        })
        .collect()
}

fn figure_name(k: &Kit, label: &str) -> El {
    text(label.to_owned())
        .font(font(k, 13., 400.))
        .color(k.c.text_muted)
        .wrap_anywhere()
}

/// Where a figure's own number ends: what follows is its unit (`53 USD`) or a second figure
/// (`$105 / $300`), and stands lighter.
fn lead(value: &str) -> usize {
    if let Some(at) = value.find(" / ") {
        return at;
    }
    let digits = |c: char| c.is_ascii_digit() || matches!(c, '%' | '％');
    let end = value.rfind(digits).map_or(value.len(), |at| {
        at + value[at..].chars().next().map_or(0, char::len_utf8)
    });
    // `Room 1205 west` is an address, not a figure and its unit.
    let named = value[..end].chars().filter(|c| c.is_alphabetic()).count() > 3;
    if !named && value[end..].trim().chars().count() <= 4 {
        end
    } else {
        value.len()
    }
}

/// The lighter part of a figure at `size`: its unit, or its second number.
fn amount_rest(k: &Kit, value: &str, size: f32) -> Vec<rune::text::Span> {
    let (lead, len) = (lead(value), value.len());
    if lead == len {
        return Vec::new();
    }
    let mut rest = rune::text::Span::new(lead, len).weight(400.);
    if !value[lead..].contains(|c: char| c.is_ascii_digit()) {
        rest = rest.color(k.c.text_muted);
        rest.size = Some(size.min(crate::theme::line(k, 13.)));
    }
    vec![rest]
}

/// The room a figure takes as [`amount`] draws it: its lighter part can be the wider face.
fn amount_width(k: &Kit, value: &str, size: f32) -> f32 {
    let face = crate::theme::tnum(font(k, size, 600.));
    rune::text::measure(value, &amount_rest(k, value, size), face, None)
        .0
        .ceil()
}

/// A figure at `size`, its unit or second part lighter.
fn amount(k: &Kit, value: String, size: f32) -> El {
    let rest = amount_rest(k, &value, size);
    text(value)
        .font(crate::theme::tnum(font(k, size, 600.)))
        .color(k.c.text_base)
        .wrap_anywhere()
        .spans(rest)
}

fn note_text(k: &Kit, note: String) -> El {
    text(note)
        .font(note_face(k))
        .color(k.c.text_muted)
        .wrap_anywhere()
}

/// The figure over its note, both against the end of the line unless `start`.
fn figure(k: &Kit, value: String, note: String, start: bool) -> El {
    let align = if start {
        rune::Align::Start
    } else {
        rune::Align::End
    };
    col()
        .min_w(0.)
        .gap(2.)
        .child(amount(k, value, 13.).w_full().align(align))
        .children((!note.is_empty()).then(|| note_text(k, note).w_full().align(align)))
}

/// Several things measured side by side.
fn compared(node: &Value) -> bool {
    matches!(node["t"].as_str(), Some("columns" | "spread" | "grid"))
        && pair_groups(node.list("c")).is_some()
}

/// A reply's data on a card of its own: a few figures to take in at a glance, or several
/// things compared. `None` leaves the node to the list.
fn board(cx: &Cx, node: &Value) -> Option<El> {
    let list = |(name, items): &Group| {
        let inset = Cx {
            room: (cx.room - 2. * SIDE).max(0.),
            ..*cx
        };
        let head = name.map(|name| band(cx.k).child(group_name(cx.k, name).role("heading")));
        let lines = glance(cx, items, SIDE).map_or_else(
            || {
                let lines = pair_lines(&inset, items).into_iter();
                lines.map(|line| line_of().child(line)).collect()
            },
            |figures| vec![figures],
        );
        frame(cx.k, head, lines)
    };
    if compared(node) {
        let groups = pair_groups(node.list("c"))?;
        return Some(compare(cx, &groups).unwrap_or_else(|| {
            col()
                .w_full()
                .gap(GAP * 1.5)
                .children(groups.iter().map(list))
        }));
    }
    if let Some(figures) = stat_pairs(node) {
        return glance(cx, &figures, SIDE).map(|figures| frame(cx.k, None, vec![figures]));
    }
    let group = named_pairs(node)?;
    (!group.1.is_empty()).then(|| list(&group))
}

/// Plain figures side by side, as pairs: nothing to press, none picked out.
fn stat_pairs(node: &Value) -> Option<Vec<Value>> {
    let cells = node.list("c");
    let plain = |cell: &Value| {
        let p = props(cell);
        cell["t"] == "stat"
            && p["selected"] != true
            && ["press", "when"].iter().all(|key| p[key].is_null())
    };
    (matches!(node["t"].as_str(), Some("columns" | "spread" | "grid")) && cells.iter().all(plain))
        .then(|| {
            let pair = |cell| {
                serde_json::json!([
                    str_of(cell, "label"),
                    stat_amount(cell, true),
                    props(cell)["tone"]
                ])
            };
            cells.iter().map(pair).collect()
        })
}

/// The side inset of a card of data.
const SIDE: f32 = 14.;

fn line_of() -> El {
    row().w_full().px(SIDE).py(10.)
}

/// The names over a card of data, on their own ground.
fn band(k: &Kit) -> El {
    use crate::theme::radius::MD;
    row()
        .w_full()
        .px(SIDE)
        .py(8.)
        .corners([MD, MD, 0., 0.])
        .fill(crate::theme::well_fill(k))
}

/// Cells side by side with a rule between each two, carried over the line's own padding by
/// `reach` above and below so the rules join from line to line.
fn ruled(k: &Kit, line: El, cells: impl IntoIterator<Item = El>, reach: [f32; 2]) -> El {
    let mut line = line.gap(GAP * 1.5).items_start();
    for (i, cell) in cells.into_iter().enumerate() {
        if i > 0 {
            let rule = crate::theme::column_rule(k, 0.);
            line = line.child(rule.mt(-reach[0]).mb(-reach[1]));
        }
        line = line.child(cell);
    }
    line
}

/// Lines of data with a rule between them, from edge to edge as in every other list.
fn frame(k: &Kit, head: Option<El>, lines: Vec<El>) -> El {
    let mut card = crate::theme::card(k).w_full().children(head);
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 {
            card = card.child(crate::theme::hairline(k));
        }
        card = card.child(line);
    }
    card
}

/// Two to four short figures side by side, large. `None` when any is words, a date or a time,
/// or does not fit its share of the card. `side` is the inset of the lines it stands over.
fn glance(cx: &Cx, items: &[Value], side: f32) -> Option<El> {
    let k = cx.k;
    if !(2..=4).contains(&items.len()) {
        return None;
    }
    let each = cx.room / items.len() as f32;
    let room = each - 2. * side;
    let mut cells = Vec::new();
    for pair in items {
        let label = pair[0].as_str().unwrap_or_default();
        let (name, mut notes) = aside(label).unwrap_or_else(|| (label.to_owned(), Vec::new()));
        let (value, more) = figure_note(pair[1].as_str().unwrap_or_default());
        notes.extend(more);
        let number = value.trim_start_matches(['$', '¥', '￥', '€', '£', '+', '-', '−', ' ']);
        let plain = number.starts_with(|c: char| c.is_ascii_digit())
            && !number.contains(['-', ':', '：', '/', '年', '月']);
        if !plain || amount_width(k, &value, 20.) > room {
            return None;
        }
        cells.push((name, value, notes, color(k, pair[2].as_str())));
    }
    let notes: Vec<_> = cells.iter().map(|cell| cell.2.as_slice()).collect();
    let notes = note_words(k, &notes, room);
    let mut line = row().w_full().py(12.).items_start();
    for (i, ((name, value, _, mark), note)) in cells.into_iter().zip(notes).enumerate() {
        if i > 0 {
            line = line.child(crate::theme::column_rule(k, 0.));
        }
        line = line.child(
            col()
                .grow(1.)
                .w(0.)
                .min_w(0.)
                .px(side)
                .gap(4.)
                .role("group")
                .label(format!("{name}: {value} {note}").trim_end().to_owned())
                .child(
                    row()
                        .gap(6.)
                        .center_y()
                        .children(mark.map(tone_dot))
                        .child(figure_name(k, &name).shrink()),
                )
                .child(amount(k, value, 20.))
                .children((!note.is_empty()).then(|| note_text(k, note))),
        );
    }
    Some(line)
}

/// The same figures of several things, one column each: the names stand over the columns and
/// each measure is said once. `None` when they measure different things, or have no room.
fn compare(cx: &Cx, groups: &[Group]) -> Option<El> {
    let k = cx.k;
    // "Installs" and "Installs (live)" are one measure; what differs goes with the figure.
    let measure = |pair: &Value| {
        let label = pair[0].as_str().unwrap_or_default();
        aside(label).unwrap_or_else(|| (label.to_owned(), Vec::new()))
    };
    let mut lines: Vec<(String, Vec<Option<&Value>>)> = Vec::new();
    for (column, (_, items)) in groups.iter().enumerate() {
        for pair in *items {
            let name = measure(pair).0;
            let at = lines.iter().position(|line| line.0 == name);
            let at = at.unwrap_or_else(|| {
                lines.push((name, vec![None; groups.len()]));
                lines.len() - 1
            });
            // A measure said twice is not one line of a table.
            if lines[at].1[column].replace(pair).is_some() {
                return None;
            }
        }
    }
    let shared = lines
        .iter()
        .filter(|line| line.1.iter().all(Option::is_some));
    if lines.is_empty() || shared.count() * 2 < lines.len() {
        return None;
    }
    struct Line {
        name: String,
        /// The name as the Bot wrote it.
        whole: String,
        /// What the name says in brackets, when every column says the same.
        aside: String,
        cells: Vec<(String, Vec<String>, Option<Color>)>,
    }
    let lines: Vec<Line> = lines
        .into_iter()
        .map(|(name, cells)| {
            let mut asides = cells.iter().flatten().map(|pair| measure(pair).1);
            let first = asides.next().unwrap_or_default();
            let same = asides.all(|aside| aside == first);
            let whole = cells.iter().flatten().next();
            let whole = whole.filter(|_| same).and_then(|pair| pair[0].as_str());
            Line {
                whole: whole.unwrap_or(&name).to_owned(),
                name,
                cells: cells
                    .iter()
                    .map(|pair| match pair {
                        None => ("–".to_owned(), Vec::new(), None),
                        Some(pair) => {
                            let (value, notes) = figure_note(pair[1].as_str().unwrap_or_default());
                            let mut own = if same { Vec::new() } else { measure(pair).1 };
                            own.extend(notes);
                            (value, own, color(k, pair[2].as_str()))
                        }
                    })
                    .collect(),
                aside: if same {
                    first.join(" / ")
                } else {
                    String::new()
                },
            }
        })
        .collect();
    let wide = |words: &str, face| rune::text::measure(words, &[], face, None).0.ceil();
    // A rule with the same room on both sides stands between two columns.
    let gap = 2. * GAP * 1.5 + 1.;
    let count = groups.len() as f32;
    let room = cx.room - 2. * SIDE;
    let names = lines
        .iter()
        .map(|line| wide(&line.name, font(k, 13., 400.)).max(wide(&line.aside, note_face(k))))
        .fold(0f32, f32::max)
        // A long name takes a second line before it takes a figure's room.
        .min(room / (count + 1.));
    let figures = lines
        .iter()
        .flat_map(|line| &line.cells)
        .map(|(value, _, mark)| {
            amount_width(k, value, 13.) + if mark.is_some() { 8. + GAP } else { 0. }
        })
        .fold(72f32, f32::max);
    let beside = (room - names - gap * count) / count;
    let under = (room - gap * (count - 1.)) / count;
    // Without room beside its figures, a measure's name stands over them.
    let (cell, over) = if figures <= beside {
        (beside, false)
    } else if figures <= under {
        (under, true)
    } else {
        return None;
    };
    let align = if over {
        rune::Align::Start
    } else {
        rune::Align::End
    };
    let head = groups.iter().any(|(name, _)| name.is_some()).then(|| {
        let names = (!over).then(|| el().w(names)).into_iter();
        let heads = groups
            .iter()
            .map(|(name, _)| group_name(k, name.unwrap_or_default()).w(cell).align(align));
        ruled(k, band(k), names.chain(heads), [8.; 2])
    });
    let lines = lines
        .into_iter()
        .map(
            |Line {
                 name,
                 whole,
                 aside,
                 cells,
             }| {
                // One sentence for a screen reader, each figure under its column's name.
                let said = groups
                    .iter()
                    .zip(&cells)
                    .map(|((column, _), (value, notes, _))| {
                        [column.unwrap_or_default(), value, &notes.join(" ")]
                            .into_iter()
                            .filter(|words| !words.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let marked = cells.iter().any(|cell| cell.2.is_some());
                let room = cell - if marked { 8. + GAP } else { 0. };
                let notes: Vec<_> = cells.iter().map(|cell| cell.1.as_slice()).collect();
                let notes = note_words(k, &notes, room);
                let label = format!("{whole}: {said}");
                let named = col()
                    .gap(2.)
                    .child(figure_name(k, &name))
                    .children((!aside.is_empty()).then(|| note_text(k, aside)));
                let cells = cells
                    .into_iter()
                    .zip(notes)
                    .map(|((value, _, mark), note)| {
                        let e = figure(k, value, note, over);
                        match mark {
                            Some(ink) => {
                                let line = row().w(cell).gap(GAP).items_start();
                                if over { line } else { line.justify_end() }
                                    .child(tone_dot(ink).mt(5.))
                                    .child(e.shrink())
                            }
                            None => e.w(cell),
                        }
                    });
                if over {
                    // The name keeps to the first column, so the rules run on beside it.
                    let names = std::iter::once(named.w(cell).pb(4.));
                    let names = names.chain((1..groups.len()).map(|_| el().w(cell)));
                    line_of().label(label).child(
                        col()
                            .w_full()
                            .child(ruled(k, row().w_full(), names, [10., 0.]))
                            .child(ruled(k, row().w_full(), cells, [0., 10.])),
                    )
                } else {
                    let cells = std::iter::once(named.w(names)).chain(cells);
                    ruled(k, line_of().label(label), cells, [10.; 2])
                }
            },
        )
        .collect();
    Some(frame(k, head, lines))
}

fn tone_dot(ink: Color) -> El {
    el().size(8., 8.)
        .radius(crate::theme::radius::PILL)
        .fill(ink)
}

fn children(cx: &Cx, node: &Value, path: &str) -> Vec<El> {
    // A field beside its action counts as one row. Never put rules inside the columns.
    let nested = cx.reply.is_some() && node["t"] == "details";
    let vertical = nested || matches!(node["t"].as_str(), Some("card" | "stack"));
    let control = |part: &Value| {
        matches!(
            part["t"].as_str(),
            Some("input" | "select" | "toggle" | "check" | "slider")
        )
    };
    let mut previous_field = false;
    let mut items = Vec::new();
    let visible = node.list("c");
    let has_empty = vertical
        && cx.reply.is_some()
        && visible
            .iter()
            .any(|v| v["t"] == "empty" && str_of(v, "value").is_some());
    let button_row = cx.reply.is_some() && reply_actions(node);
    let mut parts = visible[..visible.len() - usize::from(title_reset(cx, node))]
        .iter()
        .enumerate()
        .filter(|(_, part)| {
            placed(cx, part)
                && !(has_empty
                    && matches!(part["t"].as_str(), Some("line" | "bars"))
                    && props(part).list("values").is_empty())
        })
        .filter(|(_, part)| !(button_row && part["t"] == "spacer"))
        .peekable();
    while let Some((i, child)) = parts.next() {
        if vertical && cx.reply.is_some() && field_row(child) {
            // Figures that lead into more fields are lines of that form.
            let leads = parts
                .peek()
                .is_some_and(|(_, next)| field_row(next) && !compared(next));
            if !nested
                && (compared(child) || !leads)
                && let Some(board) = board(cx, child)
            {
                items.push(board.key(format!("reply-fields-{path}-{i}")));
                continue;
            }
            let mut rows = Vec::new();
            let group = if nested {
                Cx {
                    room: cx.room + 10.,
                    ..*cx
                }
            } else {
                *cx
            };
            push_fields(&mut rows, &group, child, &child_path(path, i, child));
            while let Some((j, next)) =
                parts.next_if(|(_, next)| field_row(next) && !compared(next))
            {
                push_fields(&mut rows, &group, next, &child_path(path, j, next));
            }
            if !rows.is_empty() {
                let list = if nested {
                    panels::list_rows(cx.k, col().self_stretch().mr(-10.), rows)
                } else {
                    panels::list(cx.k, rows)
                };
                items.push(list.key(format!("reply-fields-{path}-{i}")));
            }
            continue;
        }
        // A trailing link belongs in the action bar. Retain each original key and handler.
        if vertical
            && actions(child)
            && let Some((j, link)) = parts.next_if(|(_, next)| next["t"] == "link")
        {
            let group = child_path(path, i, child);
            let kind = child["t"].as_str().unwrap_or_default();
            items.push(
                action_group(cx, child, &group, Some((child_path(path, j, link), link)))
                    .key(format!("widget-{kind}-{group}")),
            );
            previous_field = false;
            continue;
        }
        // Keep a trailing action (including the automatic reset) on the same track as
        // the Bot's buttons. The declared paths still identify each control.
        if vertical && cx.reply.is_some() && (child["t"] == "button" || reply_actions(child)) {
            let at = child_path(path, i, child);
            let mut group = row().w_full().flex_wrap().gap(GAP).center_y();
            group = if child["t"] == "button" {
                group.child(part(cx, child, &at))
            } else {
                let kind = child["t"].as_str().unwrap_or_default();
                group
                    .key(format!("widget-{kind}-{at}"))
                    .children(children(cx, child, &at))
            };
            while let Some((j, next)) = parts.next_if(|(_, next)| next["t"] == "button") {
                group = group.child(part(cx, next, &child_path(path, j, next)));
            }
            items.push(group);
            previous_field = false;
            continue;
        }
        let field = vertical
            && (control(child)
                || (matches!(child["t"].as_str(), Some("columns" | "spread"))
                    && child["c"]
                        .as_array()
                        .is_some_and(|cells| cells.iter().any(control))));
        if field && previous_field && cx.reply.is_none() {
            // Centre the rule in the existing gap without moving either control.
            items.push(
                crate::theme::hairline(cx.k)
                    .my(-(GAP + 1.0) * 0.5)
                    .a11y_hidden(),
            );
        }
        items.push(part(cx, child, &child_path(path, i, child)));
        previous_field = field;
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
    let id = cx.id.to_owned();
    let session = cx.s.backend_session;
    let local = cx.reply.is_some() && event == "change";
    let name = local
        .then(|| str_of(node, "key"))
        .flatten()
        .map(str::to_owned);
    let script = handler(node, event).filter(|_| cx.reply.is_none());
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

fn part(cx: &Cx, node: &Value, path: &str) -> El {
    let k = cx.k;
    let key = format!("widget-{}-{path}", node["t"].as_str().unwrap_or("part"));
    let e = match node["t"].as_str().unwrap_or_default() {
        "card" => card(cx, node, path, str_of(node, "title")),
        "details" if cx.reply.is_some() => {
            let open = props(node)["value"] == true;
            let label = str_of(node, "label")
                .map(str::to_owned)
                .unwrap_or_else(|| tr("详情"));
            let change = field_event(cx, node, "change");
            // The words start at the card's edge, as a check's do; the tint runs past them.
            let title = super::super::list_row::states(
                k,
                keeps_typing(cx, row())
                    .role("button")
                    .focusable(true)
                    .self_stretch()
                    .px(8.0)
                    .mx(-8.0)
                    .radius(crate::theme::radius::MD),
                false,
            )
            .min_h(32.0)
            .center_y()
            .gap(GAP)
            .label(label.clone())
            .expanded(open)
            .child(
                text(label)
                    .font(font(k, 13.0, 500.0))
                    .color(k.c.text_base)
                    .wrap_anywhere()
                    .shrink()
                    .grow(1.0),
            )
            .child(crate::view::disclosure_chevron(k, open))
            .on_press(move |s: &mut State| {
                if let Some(f) = &change {
                    f(s, Value::Bool(!open))
                }
            });
            col()
                .w_full()
                .gap(GAP)
                .child(title)
                .children(children(cx, node, path))
        }
        "diff" if cx.reply.is_some() => {
            let diff = crate::view::diff::render_body(
                k,
                str_of(node, "patch").unwrap_or_default(),
                true,
                |_, _, _, e| (e, Vec::new()),
            );
            crate::view::diff::wrap_card(k, diff, true)
        }
        "text" => words(cx, node),
        // Stretched, not `w_full`: with the margins out, a row's tint reaches both card edges.
        "rows" => {
            // Match the built-in lists for ordinary rows, leaving mixed layouts alone.
            let lined = props(node)["lined"].as_bool().unwrap_or_else(|| {
                node["c"]
                    .as_array()
                    .is_some_and(|items| items.iter().all(|item| item["t"] == "row"))
            });
            let stack = |column: El| {
                column
                    .self_stretch()
                    .mx(if cx.reply.is_some() { 0.0 } else { -8.0 })
            };
            // Only built-in connector lists have a guaranteed scrolling ancestor and
            // independent rows. Scripted and embedded reply cards can have arbitrary children.
            if let Some(rows) = node["c"].as_array()
                && rows.len() > 32
                && island(cx.s, cx.id)
                    .and_then(crate::view::connector_widget::kind)
                    .is_some()
            {
                let id = cx.id.to_owned();
                let kit = k.clone();
                let room = cx.room;
                // Dragging a single row needs its card header, never its siblings.
                let card = cx.card.map(|card| json!({"p": props(card)}));
                let path = path.to_owned();
                let key_path = path.clone();
                let rows = rows.clone();
                return stack(crate::view::virtual_column()).key(key).virtual_rows(
                    rows.len(),
                    46.0,
                    move |_: &State, i| format!("widget-slot-{key_path}.{i}").into(),
                    move |s: &State, i| {
                        let cx = Cx {
                            in_row: false,
                            s,
                            k: &kit,
                            id: &id,
                            reply: None,
                            pane: false,
                            handle: None,
                            card: card.as_ref(),
                            room,
                        };
                        let row = &rows[i];
                        col()
                            .w_full()
                            .children(
                                (lined && i > 0).then(|| {
                                    el().w_full().px(8.0).child(crate::theme::hairline(&kit))
                                }),
                            )
                            .child(part(&cx, row, &child_path(&path, i, row)))
                    },
                );
            }
            let build = || {
                let mut list = stack(col());
                for (i, row) in children(cx, node, path).into_iter().enumerate() {
                    if lined && i > 0 {
                        // The rule is as wide as the rows it parts.
                        let side = if cx.reply.is_some() { 0.0 } else { 8.0 };
                        list = list.child(el().w_full().px(side).child(crate::theme::hairline(k)));
                    }
                    list = list.child(row);
                }
                list
            };
            if cx.reply.is_none()
                && let Some(card) = cx.card
            {
                crate::view::connector_widget::project_rows(cx.s, k, cx.id, card, &key, build)
            } else {
                build()
            }
        }
        "row" => list_row(cx, node, path),
        "pairs" => pairs(cx, node),
        "steps" => steps(cx, node),
        "badge" => row().shrink().child(status(cx, node, "value")),
        "icon" => row().child(icon(k, node)),
        "stat" => stat(cx, node),
        "stack" => col().w_full().gap(GAP).children(children(cx, node, path)),
        "columns" | "spread"
            if node["c"].as_array().is_some_and(|items| {
                items.len() > 1 && items.iter().all(|cell| cell["t"] == "badge")
            }) =>
        {
            status_group(cx, node, path)
        }
        _ if cx.reply.is_some() && reply_actions(node) => row()
            .flex_wrap()
            .w_full()
            .gap(GAP)
            .center_y()
            .children(children(cx, node, path)),
        "columns"
            if cx.reply.is_some()
                && !icon_caption(node)
                && each_of(cx, node.list("c").len()) < reply_cell(cx, node, 128.) =>
        {
            col().w_full().gap(GAP).children(children(cx, node, path))
        }
        "columns" | "spread" if actions(node) => action_group(cx, node, path, None),
        // A button or an icon keeps its own width; the other parts share what is left. A drawing or a
        // picture sits in a column of its own, so it keeps its shape beside a taller part.
        kind if kind == "columns"
            || (kind == "spread" && cx.reply.is_some() && icon_caption(node)) =>
        {
            row().w_full().gap(GAP).children(
                node.list("c")
                    .iter()
                    .filter(|part| placed(cx, part))
                    .zip(children(
                        &Cx {
                            room: each_of(cx, node["c"].as_array().map_or(1, Vec::len)),
                            ..*cx
                        },
                        node,
                        path,
                    ))
                    .map(|(child, e)| match child["t"].as_str() {
                        Some("button") if cx.reply.is_some() => e.self_end(),
                        Some("button" | "icon") => e.self_center(),
                        // A picture of a set width keeps it, the words beside it take the rest.
                        Some("image")
                            if child["p"]["size"].as_str().is_some_and(|s| s != "full") =>
                        {
                            e
                        }
                        Some("draw" | "image") => col().grow(1.0).min_w(0.0).w(0.0).child(e),
                        _ => e.grow(1.0).min_w(0.0).w(0.0),
                    }),
            )
        }
        // Parts that do not fit wrap onto the next line, never past the card's edge.
        "spread" => row()
            .w_full()
            .gap(GAP)
            .flex_wrap()
            .center_y()
            .justify_between()
            .children(children(cx, node, path).into_iter().map(|e| {
                if cx.reply.is_some() {
                    e.max_w(cx.room).shrink()
                } else {
                    e
                }
            })),
        "grid" => {
            let min = props(node)["min"].as_f64().unwrap_or(120.0).max(40.0) as f32;
            let min = if cx.reply.is_some() {
                reply_cell(cx, node, min)
            } else {
                min
            };
            let cells = node["c"].as_array().map_or(1, Vec::len).max(1);
            // As many equal columns as fit in the room this grid has, and no more than there
            // are cells: a short last row keeps the width of the rows above it.
            let columns = (((cx.room + GAP) / (min + GAP)) as usize).clamp(1, cells);
            let inside = Cx {
                room: each_of(cx, columns),
                ..*cx
            };
            el().w_full().gap(GAP).equal_columns(columns).children(
                children(&inside, node, path)
                    .into_iter()
                    .map(|c| c.min_w(0.0)),
            )
        }
        "spacer" => el().grow(1.0),
        // The key goes on the button itself; the row only keeps it from stretching.
        "button" if cx.reply.is_some() => button(cx, node).self_start(),
        "button" => return row().child(button(cx, node).key(key)),
        "input" => input(cx, node, &key),
        "select" => select(cx, node, &key),
        "toggle" => {
            let switch = keeps_typing(cx, toggle(cx, node).build(k)).w_full();
            if cx.reply.is_some() {
                switch.min_h(32.0)
            } else {
                switch
            }
        }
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
            let url = str_of(node, "url").unwrap_or_default().to_owned();
            let id = cx.id.to_owned();
            let link = text(str_of(node, "label").unwrap_or(&url).to_owned());
            keeps_typing(cx, link)
                .role("link")
                .focusable(true)
                .focus_ring(1.5, 1.0, k.c.border_focus)
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_accent)
                .cursor(rune::Cursor::Pointer)
                .on_press(move |s: &mut State| super::open_url(s, &id, url.clone()))
        }
        "empty" if cx.reply.is_some() => text(str_of(node, "value").unwrap_or_default().to_owned())
            .font(font(k, 13., 400.))
            .color(k.c.text_muted)
            .wrap_anywhere(),
        "empty" => col().w_full().min_w(0.0).px(8.0).py(20.0).center().child(
            text(str_of(node, "value").unwrap_or_default().to_owned())
                .w_full()
                .min_w(0.0)
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_muted)
                .align(rune::Align::Center)
                .wrap_anywhere(),
        ),
        _ => el(),
    };
    e.key(key)
}

// Multiple states form a legend. Only the dot carries the tone so a row of
// statuses stays distinct from controls and still reads without color.
fn status_group(cx: &Cx, node: &Value, path: &str) -> El {
    let k = cx.k;
    let face = font(k, 12.0, 500.0);
    let items = node["c"].as_array().unwrap();
    let label = |item| str_of(item, "value").unwrap_or_default();
    let width = items
        .iter()
        .map(|item| rune::text::measure(label(item), &[], face, None).0 + 13.0)
        .fold(64.0, f32::max);
    // A reply may be narrower than its host. Keep compact legends in pairs
    // and wrap the words within their cell, including on the first frame.
    let fit = ((cx.room + GAP) / (width + GAP)) as usize;
    let columns = if fit >= items.len()
        && (items.len() < 4 || !cx.id.is_empty() && !super::super::island_dock::narrow(cx.s))
    {
        items.len()
    } else {
        fit.clamp(1, 2)
    };
    el().w_full()
        .gaps(3.0, GAP)
        .equal_columns(columns)
        .children(items.iter().enumerate().map(|(i, item)| {
            status_line(k, label(item), str_of(item, "tone"))
                .key(format!("widget-badge-{}", child_path(path, i, item)))
        }))
}

fn status(cx: &Cx, node: &Value, field: &str) -> El {
    let label = str_of(node, field).unwrap_or_default();
    let color = str_of(node, "tone");
    // A row's tag shares its space with an icon and possibly a trailing amount.
    let limit = if field == "tag" {
        (cx.room - 24.).min(104.)
    } else {
        cx.room
    };
    if cx.reply.is_some()
        && rune::text::measure(label, &[], font(cx.k, 12., 600.), None).0 + 16. > limit
    {
        status_line(cx.k, label, color)
    } else {
        badge(label, tone(color), cx.k)
    }
}

fn status_line(k: &Kit, label: &str, color: Option<&str>) -> El {
    row()
        .shrink()
        .min_h(20.)
        .gap(6.)
        .center_y()
        .role("status")
        .label(label.to_owned())
        .child(
            el().size(6., 6.)
                .radius(crate::theme::radius::PILL)
                .fill(ink(k, color).unwrap_or(k.c.text_muted))
                .a11y_hidden(),
        )
        .child(
            text(label.to_owned())
                .shrink()
                .font(font(k, 12., 500.))
                .color(k.c.text_muted)
                .wrap_anywhere()
                .a11y_hidden(),
        )
}

// A reply uses a wrapping button row. A spacer is a layout hint, never an
// empty line between buttons when the card becomes narrow.
fn reply_actions(node: &Value) -> bool {
    let cells = node.list("c");
    matches!(node["t"].as_str(), Some("columns" | "spread" | "grid"))
        && cells.iter().any(|v| v["t"] == "button")
        && cells
            .iter()
            .all(|v| matches!(v["t"].as_str(), Some("button" | "spacer")))
}

// Preserve mixed layouts and explicit gaps between actions.
fn actions(node: &Value) -> bool {
    matches!(node["t"].as_str(), Some("columns" | "spread"))
        && node["c"].as_array().is_some_and(|items| {
            let cells = match items.last() {
                Some(last) if last["t"] == "spacer" => &items[..items.len() - 1],
                _ => items,
            };
            cells.len() > 1
                && cells
                    .iter()
                    .all(|item| matches!(item["t"].as_str(), Some("button" | "link")))
        })
}

fn action_group(cx: &Cx, node: &Value, path: &str, tail: Option<(String, &Value)>) -> El {
    let k = cx.k;
    let face = font(k, 12.0, 550.0);
    let label = |item| {
        str_of(item, "label")
            .or_else(|| str_of(item, "url"))
            .unwrap_or_default()
    };
    let actions = node["c"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, item)| item["t"] != "spacer")
        .map(|(i, item)| (child_path(path, i, item), item))
        .chain(tail)
        .map(|(key, item)| {
            let icon = if str_of(item, "icon").is_some() {
                19.0
            } else {
                0.0
            };
            let width = rune::text::measure(label(item), &[], face, None).0 + 12.0 + icon;
            (key, item, width.clamp(48.0, 160.0).min(cx.room.max(0.0)))
        })
        .collect::<Vec<_>>();
    let mut group = row()
        .w_full()
        .flex_wrap()
        .center_y()
        .fill(crate::theme::tint(k))
        .radius(crate::theme::radius::MD);
    let one_line = actions.iter().map(|(_, _, width)| width).sum::<f32>() <= cx.room;
    for (index, (key, item, width)) in actions.into_iter().enumerate() {
        let link = item["t"] == "link";
        let kind = if link { "link" } else { "button" };
        let words = label(item).to_owned();
        let color = if props(item)["tone"] == "danger" {
            crate::theme::danger(k)
        } else if link || props(item)["variant"] == "primary" {
            k.c.text_accent
        } else {
            k.c.text_base
        };
        let cell = row()
            .key(format!("widget-{kind}-{key}"))
            .role(kind)
            .label(words.clone())
            // Share space evenly until a longer label needs part of a shorter cell.
            .w(0.0)
            .min_w(width)
            .grow(1.0)
            .min_h(32.0)
            .px(6.0)
            .gap(5.0)
            .center()
            .radius(crate::theme::radius::MD)
            .children((one_line && index > 0).then(|| {
                el().absolute(0.0, 9.0)
                    .size(1.0, 14.0)
                    .fill(crate::theme::separator(k))
                    .a11y_hidden()
            }))
            .children(
                str_of(item, "icon")
                    .and_then(glyph)
                    .map(|g| rune::icon(g, 14.0).color(color)),
            )
            .children((!words.is_empty()).then(|| {
                text(words)
                    .font(face)
                    .color(color)
                    .min_w(0.0)
                    .wrap_anywhere()
            }));
        let active = |cell: El| {
            super::super::list_row::states(k, keeps_typing(cx, cell).focusable(true), false)
        };
        group = group.child(if link {
            let url = str_of(item, "url").unwrap_or_default().to_owned();
            let id = cx.id.to_owned();
            active(cell).on_press(move |s: &mut State| super::open_url(s, &id, url.clone()))
        } else if let Some(h) = handler(item, "press")
            && props(item)["disabled"] != true
        {
            active(cell).on_press(fire_on(cx, h, Value::Null))
        } else {
            cell.disabled(true).opacity(0.45)
        });
    }
    group
}

fn tone(name: Option<&str>) -> Tone {
    match name {
        Some("success") => Tone::Success,
        Some("warning") => Tone::Warning,
        Some("danger") => Tone::Danger,
        Some("iris") => Tone::Iris,
        _ => Tone::Plain,
    }
}

fn card(cx: &Cx, node: &Value, path: &str, title: Option<&str>) -> El {
    let k = cx.k;
    let mut body = if cx.reply.is_some() {
        col()
    } else {
        crate::theme::raise_on(k, col(), crate::theme::face_fill(k))
            .padding(12.0)
            .radius(crate::theme::radius::MD)
    }
    .w_full()
    .gap(if cx.reply.is_some() { GAP * 1.5 } else { GAP });
    // A cover reaches the card's top and side edges, cut to one shape so cards line up.
    if let Some(cover) = str_of(node, "cover") {
        let top = crate::theme::radius::MD;
        body = body.child(shown(
            el().self_stretch()
                .mx(-12.0)
                .mt(-12.0)
                .aspect_ratio(16.0 / 9.0)
                .clip_corners([top, top, 0.0, 0.0])
                .fill(mat(k, false)),
            fetched(cx, cover),
            SurfaceFit::Fill,
            None,
        ));
    }
    // Keep short figures on the source line when there is room for both. A reply reads
    // top down like the sentence above it: what this is, the figure, then where it is from.
    let mut hero = str_of(node, "hero");
    if cx.reply.is_none()
        && ["source", "logo", "icon"]
            .iter()
            .any(|key| str_of(node, key).is_some())
    {
        let mut source = row().gap(6.0).center_y();
        if let Some(logo) = str_of(node, "logo") {
            source = source.child(self::logo(cx, logo, false, None));
        }
        if let Some(glyph) = str_of(node, "icon").and_then(glyph) {
            source = source.child(rune::icon(glyph, 14.0).color(k.c.icon_base));
        }
        if let Some(words) = str_of(node, "source") {
            source = source.child(
                text(words.to_owned())
                    .min_w(0.0)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_muted)
                    .max_lines(1),
            );
        }
        let value_face = crate::theme::tnum(font(k, 20.0, 600.0));
        if let Some(value) = hero
            && str_of(node, "title").is_some()
            && rune::text::measure(value, &[], value_face, None).0
                + rune::text::measure(
                    str_of(node, "source").unwrap_or_default(),
                    &[],
                    font(k, 12.0, 500.0),
                    None,
                )
                .0
                + 80.0
                <= cx.room
        {
            source = source.w_full().child(el().grow(1.0)).child(
                text(value.to_owned())
                    .font(value_face)
                    .color(k.c.text_base)
                    .max_lines(1),
            );
            hero = None;
        }
        body = body.child(source);
    }
    // A card that folds (`fold` or boolean `folded`) opens and shuts by its title.
    let mut shut = false;
    if let Some(title) = title {
        let words = text(title.to_owned())
            .font(font(k, 14.0, 600.0))
            .color(k.c.text_base)
            .wrap_anywhere();
        let fold_key = str_of(node, "fold").or_else(|| {
            (props(node)["fold"] == true
                || (props(node)["fold"] != false && props(node)["folded"].is_boolean()))
            .then_some(path)
        });
        let initial_folded = props(node)["folded"] == true;
        let title_row = match fold_key {
            None if cx.reply.is_some() => {
                let reset = title_reset(cx, node);
                let reset = reset.then(|| answers::reset_icon(cx.s, k, cx.id));
                match cx.handle {
                    // The title is the key that keeps the card.
                    Some(handle) => row()
                        .w_full()
                        .gap(GAP)
                        .center_y()
                        .justify_between()
                        .child(handle.clone())
                        .children(reset),
                    None => panels::heading_text(k, title.to_owned(), reset),
                }
            }
            None => words,
            Some(fold) => {
                let (toggled, flip) = crate::view::connector_widget::folding(cx.s, cx.id, fold);
                let folded = initial_folded ^ toggled;
                shut = folded;
                let reset = title_reset(cx, node).then(|| answers::reset_icon(cx.s, k, cx.id));
                let button = keeps_typing(cx, row())
                    .key(format!("widget-fold-{path}"))
                    .role("button")
                    .label(title.to_owned())
                    .expanded(!folded)
                    .focusable(true)
                    .px(6.0)
                    .gap(8.0)
                    .center_y()
                    .radius(crate::theme::radius::MD)
                    .hover(crate::theme::hover_fill(k))
                    .focus_halo(k, crate::theme::radius::MD)
                    .child(words.grow(1.0).min_w(0.0))
                    .child(crate::view::disclosure_chevron(k, !folded))
                    .on_press(flip);
                if reset.is_some() || cx.handle.is_some() {
                    row()
                        .w_full()
                        .gap(GAP)
                        .center_y()
                        .child(button.ml(-6.0).grow(1.0).min_w(0.0))
                        .children(reset)
                        .children(cx.handle.cloned())
                } else {
                    button.mx(-6.0).self_stretch()
                }
            }
        };
        let pin = str_of(node, "repository").filter(|repo| {
            crate::view::island_dock::island(cx.s, cx.id)
                .and_then(crate::view::connector_widget::kind)
                .is_some_and(|kind| crate::view::connector_widget::has_project(cx.s, kind, repo))
        });
        body = body.child(if let Some(repo) = pin {
            row()
                .center_y()
                .gap(8.0)
                .child(title_row.grow(1.0).min_w(0.0))
                .child(crate::view::island_dock::glance::pin_button(
                    cx.s,
                    k,
                    &format!("widget-project-bookmark-{path}"),
                    crate::view::island_dock::glance::Destination::Repository {
                        pane: cx.id.into(),
                        repo: repo.into(),
                    },
                ))
        } else {
            title_row
        });
    }
    if let Some(hero) = hero {
        body = body.child(
            text(hero.to_owned())
                .font(crate::theme::tnum(font(
                    k,
                    if cx.reply.is_some() { 20. } else { 32. },
                    600.0,
                )))
                .color(k.c.text_base)
                .wrap_anywhere(),
        );
    }
    let inside = Cx {
        card: Some(node),
        handle: None,
        // Less the card's own padding on both sides.
        room: if cx.reply.is_some() {
            cx.room
        } else {
            cx.room - 24.0
        },
        ..*cx
    };
    if !shut {
        body = body.children(children(&inside, node, path));
    }
    let mark = str_of(node, "icon").and_then(glyph);
    if cx.reply.is_some() && (mark.is_some() || str_of(node, "source").is_some()) {
        let source = str_of(node, "source").unwrap_or_default();
        body = body.child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .children(mark.map(|glyph| rune::icon(glyph, 14.0).color(k.c.icon_base)))
                .child(
                    text(source.to_owned())
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    let press = handler(node, "press");
    if press.is_some() {
        body = keeps_typing(cx, body)
            .role("button")
            .focusable(true)
            .focus_halo(k, crate::theme::radius::MD)
            .hover(crate::theme::hover_fill(k));
    }
    carry(cx, body, node, press)
}

fn card_title(card: &Value) -> Option<&str> {
    str_of(card, "title").or_else(|| str_of(card, "source"))
}

/// A row or a pressable stat in a card is carried into the chat on its own, under its card's
/// title: one PR, one page, one event, not the whole card. Its own press still fires on a click;
/// a part with none (`inert`) passes the click on to the card's press, as before it took the
/// pointer.
fn carry_card(cx: &Cx, e: El, node: &Value, inert: bool) -> El {
    if cx.reply.is_some() {
        return e;
    }
    match cx.card {
        Some(card) => {
            let source = card_title(card);
            let one = json!({"t": "card", "p": {"source": source}, "c": [node]});
            let press = handler(card, "press").filter(|_| inert);
            carry(cx, e, &one, press)
        }
        None => e,
    }
}

/// The part carries `card` into the chat; a press without moving is `press`.
fn carry(cx: &Cx, body: El, card: &Value, press: Option<u64>) -> El {
    let s = cx.s;
    if cx.reply.is_some()
        || cx.id.is_empty()
        || island(s, cx.id).is_some_and(crate::view::connector_widget::read_only)
    {
        return body;
    }
    let id = cx.id.to_owned();
    let run = run_scope(cx.s, cx.id);
    let quote = markdown(card);
    let name = island(s, &id)
        .and_then(|item| item["name"].as_str())
        .unwrap_or("")
        .to_owned();
    let mut face =
        ["source", "title", "hero"].map(|key| str_of(card, key).unwrap_or("").to_owned());
    // One row carried on its own shows its own title.
    if let Some(title) = card["c"][0]["p"]["title"]
        .as_str()
        .filter(|_| face[1].is_empty())
    {
        face[1] = title.to_owned();
    }
    if face.iter().all(String::is_empty) {
        // A card that names nothing of its own rides under its widget's name.
        face[1] = name.clone();
    }
    let kind = island(s, &id)
        .and_then(crate::view::connector_widget::kind)
        .unwrap_or("widget");
    let source = crate::view::source_card::describe(kind, card, &name);
    let repo = matches!(kind, "github" | "team-github")
        .then(|| str_of(card, "repository").map(str::to_owned))
        .flatten();
    let session = s.backend_session;
    body.touch_drag_axis(true)
        .on_drag(move |s: &mut State, d, tx| {
            let loc = chat_drop::locate(s, d, tx);
            match d.phase {
                Phase::Down => {}
                Phase::Move => {
                    if d.dx.hypot(d.dy) >= 6.0 || s.card_carried.is_some() {
                        chat_drop::track_cross(s, loc.workbench, d, |_| {
                            Some(chat_drop::Item::Card {
                                island: id.clone(),
                                name: name.clone(),
                                quote: quote.clone(),
                                card: source.clone(),
                            })
                        });
                        s.carry_window = Some(loc.owner);
                        s.card_carried = Some((loc.chip, face.clone()));
                        tx.instant();
                    }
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
                    if !cancelled && let (Some(repo), Some(at)) = (&repo, loc.workbench) {
                        cancelled = island_dock::glance::drop_repository(s, &id, repo, at);
                    }
                    let target = (!cancelled).then_some(loc.workbench).flatten();
                    chat_drop::finish(s, target, tx);
                }
            }
        })
}

/// A small copy of the carried card under the pointer, so it is plain what is being dragged.
pub(in crate::view) fn carried(s: &State, k: &Kit, width: f32) -> Option<[El; 2]> {
    let (point, [source, title, hero]) = s.card_carried.as_ref()?;
    let padding = 12.0;
    let line_width = (width - 2.0 * padding).max(0.0);
    let line = |words: &String, style, color, lines| {
        (!words.is_empty()).then(|| {
            text(words.clone())
                .font(style)
                .color(color)
                .wrap_anywhere()
                .max_lines(lines)
                .max_w(line_width)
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
            .px(padding)
            .py(10.0)
            .radius(crate::theme::radius::MD)
            // Solid: what it passes over must not show through its words.
            .fill(crate::theme::raised_fill(k))
            .children(line(source, font(k, 12.0, 500.0), k.c.text_muted, 1))
            .children(line(title, font(k, 13.0, 600.0), k.c.text_base, 2))
            .children(line(
                hero,
                crate::theme::tnum(font(k, 20.0, 600.0)),
                k.c.text_base,
                1,
            )),
    ))
}

fn words(cx: &Cx, node: &Value) -> El {
    let k = cx.k;
    let p = props(node);
    let (size, weight, figures) = match p["size"].as_str() {
        Some("small") => (12.0, 400.0, false),
        Some("stat") if cx.reply.is_some() => (15.0, 600.0, true),
        Some("hero") if cx.reply.is_some() => (20.0, 600.0, true),
        Some("stat") => (20.0, 600.0, true),
        Some("hero") => (32.0, 600.0, true),
        _ => (13.0, 400.0, false),
    };
    let weight = if p["tone"] == "strong" { 600.0 } else { weight };
    let face = font(k, size, weight);
    let mut e = text(p["value"].as_str().unwrap_or_default().to_owned())
        .font(if figures {
            crate::theme::tnum(face)
        } else {
            face
        })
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

/// The names `icon` takes; widget/prelude.js lists the same ones.
fn glyph(name: &str) -> Option<&'static rune::Icon> {
    use super::super::{icons as i, panels::icons as p};
    Some(match name {
        "search" => &i::SEARCH,
        "plus" => &i::PLUS,
        "check" => &i::CHECK,
        "x" => &i::X,
        "sparkles" => &i::SPARKLES,
        "star" => &i::STAR,
        "smile" => &i::SMILE,
        "thumbs-up" => &i::THUMBS_UP,
        "thumbs-down" => &i::THUMBS_DOWN,
        "gift" => &i::GIFT,
        "trophy" => &i::TROPHY,
        "zap" => &i::ZAP,
        "snowflake" => &i::SNOWFLAKE,
        "paw" => &i::PAW,
        "user" => &i::USER,
        "bot" => &p::BOT,
        "calendar" => &i::CALENDAR_DAYS,
        "calendar-clock" => &p::CALENDAR_CLOCK,
        "chart" => &i::CHART_COLUMN,
        "trending-up" => &i::TRENDING_UP,
        "dashboard" => &i::LAYOUT_DASHBOARD,
        "grid" => &i::GRID2_X2,
        "list-checks" => &i::LIST_CHECKS,
        "sliders" => &i::SLIDERS_HORIZONTAL,
        "mail" => &p::MAIL,
        "inbox" => &i::INBOX,
        "send" => &i::SEND,
        "reply" => &i::REPLY,
        "archive" => &i::ARCHIVE,
        "trash" => &i::TRASH_2,
        "file" => &i::FILE,
        "file-text" => &p::FILE_TEXT,
        "folder" => &p::FOLDER,
        "paperclip" => &i::PAPERCLIP,
        "copy" => &i::COPY,
        "pencil" => &p::PENCIL,
        "newspaper" => &i::NEWSPAPER,
        "download" => &i::DOWNLOAD,
        "upload" => &i::UPLOAD,
        "refresh" => &i::REFRESH,
        "repeat" => &i::REPEAT,
        "store" => &i::STORE,
        "credit-card" => &i::CARD,
        "boxes" => &p::BOXES,
        "palette" => &p::PALETTE,
        "shield-check" => &p::SHIELD_CHECK,
        "globe" => &i::GLOBE,
        "terminal" => &i::TERMINAL,
        "alert" => &i::TRIANGLE_ALERT,
        "alert-circle" => &i::CIRCLE_ALERT,
        "arrow-left" => &i::ARROW_LEFT,
        "arrow-up" => &i::ARROW_UP,
        "chevron-left" => &p::CHEVRON_LEFT,
        "chevron-right" => &i::CHEVRON_RIGHT,
        "chevron-down" => &i::CHEVRON_DOWN,
        "clock" => &i::CLOCK,
        "play" => &i::PLAY,
        "pause" => &i::PAUSE,
        "bell" => &i::BELL,
        "flame" => &i::FLAME,
        "heart" => &i::HEART,
        "sun" => &i::SUN,
        "moon" => &i::MOON,
        "bookmark" => &i::BOOKMARK,
        "filter" => &i::FILTER,
        "link" => &i::HYPERLINK,
        "volume" => &i::VOLUME,
        _ => return None,
    })
}

fn icon(k: &Kit, node: &Value) -> El {
    let p = props(node);
    let Some(glyph) = str_of(node, "name").and_then(glyph) else {
        return el();
    };
    let ink = match p["tone"].as_str() {
        None => k.c.text_base,
        tone => ink(k, tone).unwrap_or(k.c.text_base),
    };
    match p["size"].as_str() {
        Some("small") => rune::icon(glyph, 14.0),
        Some("large") => rune::icon(glyph, 24.0),
        _ => rune::icon(glyph, 16.0),
    }
    .color(ink)
}

fn toggle(cx: &Cx, node: &Value) -> crate::theme::Toggle {
    let on = props(node)["value"] == true;
    let toggle = crate::theme::Toggle::new(on).label(str_of(node, "label").unwrap_or_default());
    match field_event(cx, node, "change") {
        Some(f) => toggle.on_toggle(move |s: &mut State| f(s, Value::Bool(!on))),
        None => toggle,
    }
}

/// A check: the tick box and its words as one plain row; a ticked one reads as done. At a
/// row's end it is the tick box alone.
fn check(cx: &Cx, node: &Value, worded: bool) -> El {
    let k = cx.k;
    let on = props(node)["value"] == true;
    let label = str_of(node, "label").unwrap_or_default();
    // A ticked item of a list is done and struck out. A tick that shows another part is
    // an option that is on: struck out, it would read as taken away.
    let done = on && !(cx.reply.is_some() && node["p"]["option"] == true);
    let mut e = row()
        .role("checkbox")
        .label(label.to_owned())
        .checked(on)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(super::super::checkbox::mark(k, on));
    if worded {
        let mut words = text(label.to_owned())
            .font(font(k, 13.0, 400.0))
            .color(if done { k.c.text_muted } else { k.c.text_base })
            .wrap_anywhere()
            .grow(1.0)
            .min_w(0.0)
            .a11y_hidden();
        if done {
            words = words.strike(0, label.len(), None);
        }
        // The tint runs past the words to the card's padding, as a row's does.
        let height = if cx.reply.is_some() { 32.0 } else { 28.0 };
        e = e
            .self_stretch()
            .min_h(height)
            .px(8.0)
            .mx(-8.0)
            .child(words.shrink());
    } else if cx.reply.is_some() {
        e = e.size(32., 32.).center();
    }
    match field_event(cx, node, "change") {
        Some(f) => super::super::list_row::states(k, keeps_typing(cx, e).focusable(true), false)
            .on_press(move |s: &mut State| f(s, Value::Bool(!on))),
        None => e,
    }
}

fn list_row(cx: &Cx, node: &Value, path: &str) -> El {
    let k = cx.k;
    let press = handler(node, "press");
    let open = str_of(node, "open").map(str::to_owned);
    let inert = press.is_none() && open.is_none();
    let ends = node
        .list("c")
        .iter()
        .enumerate()
        .filter(|(_, part)| placed(cx, part));
    let mut e = if !inert {
        super::super::list_row::pressable(k, false)
    } else {
        // In a reply nothing is pressed, so no tint needs room: the row starts at the edge.
        let side = if cx.reply.is_some() { 0.0 } else { 8.0 };
        row().w_full().px(side).gap(8.0).center_y()
    }
    .min_h(if cx.reply.is_none() {
        36.
    } else if ends.clone().next().is_some() {
        40.
    } else {
        32.
    })
    .py(4.0);
    // A thumbnail: a cover, a product, a still; round for a face.
    if let Some(image) = str_of(node, "image") {
        let corner = if props(node)["round"] == true {
            crate::theme::radius::PILL
        } else {
            crate::theme::radius::SM
        };
        e = e.child(shown(
            el().size(40.0, 40.0)
                .radius(corner)
                .clip_rounded(corner)
                .fill(mat(k, false)),
            fetched(cx, image),
            SurfaceFit::Fill,
            None,
        ));
    }
    if let Some(logo) = str_of(node, "logo") {
        e = e.child(self::logo(cx, logo, false, None));
    }
    if let Some(glyph) = str_of(node, "icon").and_then(glyph) {
        e = e.child(if inert {
            rune::icon(glyph, 16.0).color(k.c.icon_base)
        } else {
            super::super::icons::hover_glyph(
                glyph,
                16.0,
                1.8,
                [k.c.icon_base, k.c.text_accent],
                false,
            )
        });
    }
    // A title and what tells it apart stand on one line: the title and its tag from the left,
    // then the notes, the meta and the figure against the right edge.
    let reply = cx.reply.is_some();
    let wide = |words: &str, face| rune::text::measure(words, &[], face, None).0.ceil();
    let has_tag = str_of(node, "tag").is_some();
    let tag = has_tag.then(|| status(cx, node, "tag"));
    let words = str_of(node, "title").unwrap_or_default();
    let title_face = font(k, 13., 500.);
    let small = font(k, 12., 400.);
    let mut asides = Vec::new();
    for note in props(node).list("notes") {
        if let Some(words) = note[0].as_str().filter(|words| !words.is_empty()) {
            let ink = ink(k, note[1].as_str()).unwrap_or(k.c.text_muted);
            asides.push((words, small, ink));
        }
    }
    if let Some(meta) = str_of(node, "meta") {
        asides.push((meta, small, k.c.text_muted));
    }
    let mut end = None;
    if let Some(value) = str_of(node, "value") {
        let own = ink(k, props(node)["tone"].as_str()).filter(|_| !has_tag);
        let ink = own.unwrap_or(k.c.text_base);
        let face = crate::theme::tnum(font(k, 13., 500.));
        if reply && wide(value, face) + 128. > cx.room {
            asides.push((value, face, ink));
        } else {
            end = Some((value, face, ink));
        }
    }
    let taken = [("icon", 24.), ("logo", 40.), ("image", 48.)]
        .iter()
        .filter(|(part, _)| str_of(node, part).is_some())
        .map(|(_, width)| width)
        .sum::<f32>()
        + end.map_or(0., |(value, face, _)| wide(value, face) + 8.)
        + str_of(node, "tag").map_or(0., |tag| wide(tag, small) + 24.)
        + 48. * ends.clone().count() as f32;
    let left = cx.room - taken - wide(words, title_face) - 8.;
    // On a phone a long title and all it carries do not share a line: the rest goes under it
    // before the title turns into a column of single characters.
    let apart = asides
        .iter()
        .map(|(words, face, _)| wide(words, *face) + 8.);
    let apart = apart.sum::<f32>().min(cx.room * 0.38);
    let under = reply && left < apart && cx.room - taken - apart < 120.;
    let title = text(words.to_owned())
        .font(title_face)
        .color(k.c.text_base)
        .shrink();
    let title = if reply {
        title.wrap_anywhere()
    } else {
        title.max_lines(if asides.is_empty() { 2 } else { 1 })
    };
    let line = if under {
        col().gap(2.)
    } else {
        row().gap(8.).center_y()
    };
    let mut line = line.grow(1.).shrink().min_w(0.).child(title);
    let tag = if under {
        let said = asides.drain(..).map(|(words, face, ink)| {
            let said = text(words.to_owned()).font(face).color(ink);
            said.shrink().min_w(0.).wrap_anywhere()
        });
        let rest = row().w_full().gaps(2., 8.).flex_wrap().center_y();
        line = line.child(rest.children(tag).children(said));
        None
    } else {
        tag
    };
    let line = line.children(tag);
    // Beside a long title the rest keeps to a column of its own and turns there.
    let aside = (!asides.is_empty()).then(|| {
        let said = asides.into_iter().map(|(words, face, ink)| {
            let said = text(words.to_owned())
                .font(face)
                .color(ink)
                .align(rune::Align::End)
                .shrink()
                .min_w(0.);
            if reply {
                said.wrap_anywhere()
            } else {
                said.max_lines(1)
            }
        });
        let said = row().gaps(0., 8.).justify_end().children(said);
        let said = if reply { said.flex_wrap() } else { said };
        said.max_w(left.max(cx.room * 0.38)).shrink()
    });
    e = e.child(line).children(aside).children(
        end.map(|(value, face, ink)| text(value.to_owned()).font(face).color(ink).max_lines(1)),
    );
    // What the row ends in: a switch and a tick lose their words, the row's title names them.
    let separate = cx.reply.is_some()
        && (ends.clone().count() > 1
            || ends
                .clone()
                .any(|(_, part)| part["t"] == "button" && cx.room < 320.));
    let (mut line, above) = if separate {
        let tools = if ends.clone().all(|(_, child)| child["t"] == "button") {
            row().gap(GAP).flex_wrap().center_y().justify_end()
        } else {
            col()
        };
        (tools.w_full(), Some(e))
    } else {
        (e, None)
    };
    for (i, child) in ends {
        let at = child_path(path, i, child);
        line = line.child(match child["t"].as_str() {
            Some("toggle") if !separate => {
                let switch = toggle(cx, child).hide_label().build(k);
                let switch = keeps_typing(cx, switch).key(format!("widget-toggle-{at}"));
                if cx.reply.is_some() {
                    switch.min_h(32.)
                } else {
                    switch
                }
            }
            Some("check") if !separate => check(cx, child, false).key(format!("widget-check-{at}")),
            _ => part(
                &Cx {
                    in_row: !inert,
                    ..*cx
                },
                child,
                &at,
            ),
        });
    }
    let e = match above {
        Some(title) => col().w_full().child(title).child(line).pb(4.),
        None => line,
    };
    // Also a row that is only carried into the chat.
    let e = e.preserve_focus_on_press(typing(cx));
    let e = match (press, open) {
        (Some(h), _) => e.on_press(fire_on(cx, h, Value::Null)),
        (None, Some(url)) => {
            let id = cx.id.to_owned();
            let row = props(node).clone();
            e.on_press(move |s: &mut State| {
                if !crate::view::connector_widget::open(s, &id, &row) {
                    super::open_url(s, &id, url.clone())
                }
            })
        }
        _ => e,
    };
    carry_card(cx, e, node, inert)
}

/// A list's pairs, all of them on one line each or all with the figure under its name.
fn pair_lines(cx: &Cx, items: &[Value]) -> Vec<El> {
    let over = items.iter().any(|pair| {
        let dot = color(cx.k, pair[2].as_str()).map_or(0., |_| 8. + GAP);
        let [label, value] = [0, 1].map(|i| pair[i].as_str().unwrap_or_default());
        crowded(cx.k, label, &figure_note(value).0, 0., cx.room - dot)
    });
    items
        .iter()
        .map(|pair| pair_readout_in(cx, pair, over))
        .collect()
}

fn pair_readout(cx: &Cx, pair: &Value) -> El {
    pair_readout_in(cx, pair, false)
}

fn pair_readout_in(cx: &Cx, pair: &Value, over: bool) -> El {
    let label = pair[0].as_str().unwrap_or_default();
    let value = pair[1].as_str().unwrap_or_default().to_owned();
    if let Some(ink) = color(cx.k, pair[2].as_str()) {
        let inner = Cx {
            room: cx.room - 8. - GAP,
            ..*cx
        };
        return row()
            .w_full()
            .gap(GAP)
            .center_y()
            .child(tone_dot(ink))
            .child(
                readout_in(&inner, label, value, 0., over)
                    .grow(1.)
                    .min_w(0.)
                    .w(0.),
            );
    }
    readout_in(cx, label, value, 0., over)
}

fn pairs(cx: &Cx, node: &Value) -> El {
    if cx.reply.is_some() {
        let mut rows = Vec::new();
        if let Some((name, items)) = named_pairs(node) {
            rows.extend(name.map(|name| group_name(cx.k, name).role("heading")));
            rows.extend(
                pair_lines(cx, items)
                    .into_iter()
                    .map(|line| line.min_h(32.)),
            );
        }
        return panels::list_rows(cx.k, col().w_full(), rows);
    }
    let k = cx.k;
    let caption = font(k, 13., 400.);
    let digits = crate::theme::tnum(font(k, 13., 500.));
    let mut list = col().w_full().gap(4.);
    for pair in props(node).list("items") {
        let name = pair[0].as_str().unwrap_or_default();
        let value = pair[1].as_str().unwrap_or_default();
        let mark = color(k, pair[2].as_str());
        let label = text(name.to_owned())
            .font(caption)
            .color(k.c.text_muted)
            .wrap_anywhere()
            .shrink();
        let label = match mark {
            Some(ink) => row()
                .gap(GAP)
                .center_y()
                .shrink()
                .child(tone_dot(ink))
                .child(label),
            None => label,
        };
        let figure = text(value.to_owned())
            .font(digits)
            .color(k.c.text_base)
            .wrap_anywhere();
        list = list.child(
            row()
                .w_full()
                .gaps(0., GAP)
                .flex_wrap()
                .center_y()
                .child(label.grow(1.))
                .child(figure.shrink().grow(1.).align(rune::Align::End)),
        );
    }
    list
}

/// Keep short steps on one rail. Switch to a list before the captions turn into fragments.
fn steps(cx: &Cx, node: &Value) -> El {
    let k = cx.k;
    let p = props(node);
    let current = p["current"].as_f64().unwrap_or(0.0) as usize;
    let items = p.list("items");
    let last = items.len().saturating_sub(1);
    let cell = cx.room / items.len().max(1) as f32;
    let face = font(k, 12., 600.);
    let vertical = cx.reply.is_some()
        && (cell < 40.
            || items.iter().any(|item| {
                rune::text::measure(item.as_str().unwrap_or_default(), &[], face, None).0
                    > (cell - GAP) * 2.
            }));
    let rail = |on: bool, shown: bool| {
        el().grow(1.0)
            .h(2.0)
            .fill(if !shown {
                Color::TRANSPARENT
            } else if on {
                crate::theme::accent_line(k, k.c.bg_accent)
            } else {
                k.c.text_muted.alpha(0.22)
            })
            .a11y_hidden()
    };
    let diameter = if cx.reply.is_some() && items.len() >= 10 {
        (rune::text::measure(
            &items.len().to_string(),
            &[],
            crate::theme::tnum(face),
            None,
        )
        .0
        .ceil()
            + 6.)
            .max(18.)
    } else {
        18.
    };
    let mut list = if vertical { col() } else { row().items_start() }.w_full();
    for (i, name) in items.iter().enumerate() {
        let reached = i <= current;
        let mut dot = row()
            .size(diameter, diameter)
            .radius(crate::theme::radius::PILL)
            .center()
            .fill(if reached {
                k.c.bg_accent
            } else {
                crate::theme::tint(k)
            });
        dot = if i < current {
            dot.child(rune::icon(k.glyph.check, 13.0).color(k.c.knob_on))
        } else {
            dot.child(
                text((i + 1).to_string())
                    .font(crate::theme::tnum(font(k, 12.0, 600.0)))
                    .color(if reached { k.c.knob_on } else { k.c.text_muted }),
            )
        };
        let label = text(name.as_str().unwrap_or_default().to_owned())
            .font(font(k, 12.0, if i == current { 600.0 } else { 400.0 }))
            .color(if i == current {
                k.c.text_base
            } else {
                k.c.text_muted
            })
            .wrap_anywhere();
        list = list.child(if vertical {
            row()
                .w_full()
                .min_h(32.)
                .center_y()
                .gap(GAP)
                .child(dot)
                .child(label.shrink())
        } else {
            let label = if cx.reply.is_some() {
                label
            } else {
                label.max_lines(2)
            };
            col()
                .grow(1.0)
                .w(0.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .gap(4.0)
                        .center_y()
                        .child(rail(reached, i > 0))
                        .child(dot)
                        .child(rail(i < current, i < last)),
                )
                .child(label.w_full().align(rune::Align::Center))
        });
    }
    list.role("list")
}

fn icon_caption(node: &Value) -> bool {
    let [a, b] = node.list("c") else {
        return false;
    };
    matches!(
        (a["t"].as_str(), b["t"].as_str()),
        (Some("icon"), Some("text")) | (Some("text"), Some("icon"))
    )
}

// A grid can request tiny cells for icons. Editors need space to type, and a total
// reads best with its currency on the same line. Use the same font as the final figure.
fn reply_cell(cx: &Cx, node: &Value, min: f32) -> f32 {
    let cells = node.list("c");
    cells
        .iter()
        .fold(min, |width, cell| match cell["t"].as_str() {
            Some("stat") => {
                let face = crate::theme::tnum(font(cx.k, 13., 400.));
                width.max(128.).max(
                    rune::text::measure(&stat_amount(cell, true), &[], face, None)
                        .0
                        .ceil(),
                )
            }
            Some("input") => {
                // Measure the fixed caption, never the draft: typing must not move a field.
                let label = str_of(cell, "label").unwrap_or_default();
                let caption = panels::general::label_font(cx.k);
                width.max(128.).max(
                    rune::text::measure(label, &[], caption, None)
                        .0
                        .ceil()
                        .min(240.),
                )
            }
            Some("slider" | "filter" | "toggle" | "check" | "details" | "ring" | "progress") => {
                width.max(128.)
            }
            Some("line" | "bars") => width.max(160.),
            _ => width,
        })
}

fn stat_amount(node: &Value, reply: bool) -> String {
    let value = str_of(node, "value").unwrap_or_default();
    // Match the slider's grouping for currency amounts. Keep version strings, percentages,
    // IDs and authored formatting verbatim.
    if reply
        && let Some((number, unit)) = value.split_once(' ')
        && unit.len() == 3
        && unit.bytes().all(|b| b.is_ascii_uppercase())
        && let digits = number.strip_prefix('-').unwrap_or(number)
        && digits.split('.').next().is_some_and(|n| n.len() > 3)
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && digits.parse::<f64>().is_ok()
    {
        let sign = if number.starts_with('-') { "-" } else { "" };
        format!("{sign}{} {unit}", super::super::money::grouped(digits))
    } else {
        value.to_owned()
    }
}

/// A reply shows a readout in the settings list. Standalone widgets keep their tile.
fn stat(cx: &Cx, node: &Value) -> El {
    let k = cx.k;
    let amount = stat_amount(node, cx.reply.is_some());
    let label = str_of(node, "label").unwrap_or_default();
    if cx.reply.is_some() {
        let mut line = readout(cx, label, amount, 0.);
        if props(node)["selected"] == true {
            line = crate::theme::chosen(k, line);
        }
        return line;
    }
    let label = text(label.to_owned());
    let selected = props(node)["selected"] == true;
    let fill = if selected {
        crate::theme::accent_wash(k, crate::theme::face_fill(k))
    } else {
        crate::theme::face_fill(k)
    };
    let mut e = crate::theme::raise_on(k, col(), fill)
        .px(10.0)
        .py(8.0)
        .radius(crate::theme::radius::MD)
        .min_w(72.0)
        .shrink()
        .gap(2.0)
        .child(
            label
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .max_lines(1),
        )
        .child(
            text(amount)
                .font(crate::theme::tnum(font(k, 20.0, 600.0)))
                .color(k.c.text_base)
                .wrap_anywhere(),
        );
    if selected {
        e = e.border(1.0, k.c.border_focus);
    }
    match handler(node, "press") {
        // list_row::states lifts a selected row onto another face; the accent already marks it.
        Some(h) => carry_card(
            cx,
            super::super::list_row::states(
                k,
                keeps_typing(cx, e).role("button").focusable(true),
                false,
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
        let button = answers::button(cx.s, cx.k, (cx.id, cx.pane), root, owner, p);
        return keeps_typing(cx, button);
    }
    let variant = if p["tone"] == "danger" {
        V::Danger
    } else if p["variant"] == "primary" {
        V::Submit
    } else {
        V::Neutral
    };
    let label = str_of(node, "label").unwrap_or_default().to_owned();
    let leading = str_of(node, "icon").and_then(glyph);
    let mut b = crate::theme::Button::new(label.clone())
        .variant(variant)
        .control_size(rune_kit::ControlSize::Small);
    if let Some(glyph) = leading {
        b = b.label_with(move |style, color| {
            let mut content = row()
                .gap(5.0)
                .center_y()
                .child(rune::icon(glyph, 14.0).color(color));
            if !label.is_empty() {
                content = content.child(text(label).font(style).color(color).max_lines(1));
            }
            content
        });
    }
    let disabled = p["disabled"] == true;
    match handler(node, "press") {
        Some(h) if !disabled => b = b.on_press(fire_on(cx, h, Value::Null)),
        // Switched off, it leaves the press to the row around it.
        _ if cx.in_row => return b.disabled(true).build(cx.k),
        _ => b = b.disabled(true),
    }
    keeps_typing(cx, b.build(cx.k))
}

fn edit_key(cx: &Cx, key: &str) -> String {
    format!("{}\n{key}", cx.id)
}

/// A field's text in the state: one the owner is not typing in follows the widget's value.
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

// Match the provider editor's label column. Long captions move above the
// control when keeping the two side by side would squeeze either of them.
// Keep adjacent inputs aligned, but let longer labels use spare room before stacking.
fn caption_width(k: &Kit, label: &str) -> f32 {
    rune::text::measure(label, &[], panels::general::label_font(k), None)
        .0
        .ceil()
        .max(88.)
}
/// The captions of a card's sliders and fields share one width, so their controls start in one
/// line; a caption without room for that keeps its own.
fn caption_column(cx: &Cx, label: &str, minimum: f32) -> f32 {
    fn widest(k: &Kit, node: &Value) -> f32 {
        let own = match node["t"].as_str() {
            Some("slider" | "input") => str_of(node, "label").map_or(0., |l| caption_width(k, l)),
            _ => 0.,
        };
        node.list("c")
            .iter()
            .map(|c| widest(k, c))
            .fold(own, f32::max)
    }
    let shared = cx.reply.map_or(0., |(root, _)| widest(cx.k, root));
    if shared + GAP + minimum <= cx.room && shared <= cx.room * 0.4 {
        shared
    } else {
        caption_width(cx.k, label)
    }
}
fn captioned(cx: &Cx, title: Option<&str>, field: El, minimum: f32) -> El {
    let Some(label) = title.filter(|label| !label.trim().is_empty()) else {
        return field;
    };
    let face = panels::general::label_font(cx.k);
    let words = text(label.to_owned())
        .font(face)
        .color(cx.k.c.text_base)
        .wrap_anywhere()
        .a11y_hidden();
    let caption = caption_column(cx, label, minimum);
    if cx.room >= caption + GAP + minimum {
        // Beside a box of several lines the name stands with its first.
        let line = |e: El| e.min_h(32.).center_y();
        return row()
            .w_full()
            .gap(GAP)
            .items_start()
            .child(line(row().w(caption)).child(words.min_w(0.)))
            .child(line(row().grow(1.).min_w(0.)).justify_end().child(field));
    }
    col().w_full().gap(4.).child(words).child(field)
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
            .filter(|edit| edit.focused)
            .cloned()
            .unwrap_or_else(|| TextEdit::new(&value));
    // Local formulas parse the text themselves. Keep the exact draft across focus and
    // restarts, including a trailing decimal point or a partially typed number.
    let number = cx.reply.is_none() && p["kind"] == "number";
    let typed = move |s: &State, store: &str| {
        let text = s
            .edits
            .get(store)
            .map(|e| e.text.clone())
            .unwrap_or_default();
        match text.trim().parse::<f64>() {
            Ok(n) if number => json!(n),
            _ => Value::String(text),
        }
    };
    let (edit_store, change_store, submit_store) = (store.clone(), store.clone(), store);
    let hint = str_of(node, "placeholder")
        .or_else(|| str_of(node, "label"))
        .unwrap_or_default()
        .to_owned();
    // A reply's persistent label doubles as the field's name for a screen reader.
    let (hint, inside) = if cx.reply.is_some() {
        (
            str_of(node, "label").map_or(hint, str::to_owned),
            str_of(node, "placeholder").unwrap_or_default().to_owned(),
        )
    } else {
        (hint.clone(), hint)
    };
    let editing = follows(edit_store, value);
    let local = cx.reply.is_some();
    // Keep a permanent label even when the initial value fills the field.
    let finish = |field: El| {
        if local {
            let mut well = crate::theme::well(cx.k, field.w_full(), edit.focused);
            if p["kind"] == "multiline" {
                well = well.px(10.0);
            }
            captioned(cx, str_of(node, "label"), well, 128.)
        } else {
            field.w_full()
        }
    };
    let fire_with = |event: &str, store: String| {
        field_event(cx, node, event).map(move |f| {
            move |s: &mut State, _: &mut rune::Tx| {
                let value = typed(s, &store);
                if local
                    && let Some(text) = value.as_str()
                    && (text.len() > reply::INPUT_BYTES
                        || crate::composition::protected_chat_text(text))
                {
                    s.edits.remove(&store);
                    s.error = Some(if text.len() > reply::INPUT_BYTES {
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
    // Several lines: three to begin with, growing to eight. Rune's own Return submits a
    // paragraph; here it is a new line, and Cmd/Ctrl+Return is left to submit.
    if p["kind"] == "multiline" {
        let changed = fire_with("change", change_store);
        let (line, typing) = (editing.clone(), changed.clone());
        let mut area = rune_kit::TextArea::new(&edit)
            .label(hint.clone())
            .placeholder(inside)
            .width(None)
            .auto_grow(3, 8)
            .on_edit(editing)
            .on_key(move |s: &mut State, event, tx| {
                if event.key != rune::Key::Enter || event.mods.cmd || event.mods.ctrl {
                    return false;
                }
                line(s).insert("\n");
                if let Some(typing) = &typing {
                    typing(s, tx);
                }
                true
            });
        if let Some(changed) = changed {
            area = area.on_change(changed);
        }
        if let Some(f) = fire_with("submit", submit_store) {
            area = area.on_submit(f);
        }
        if local {
            area = area.wrap_anywhere().plain();
        }
        return finish(area.build(cx.k));
    }
    let mut field = TextInput::new(&edit)
        .label(hint)
        .placeholder(inside)
        .width(None)
        .on_edit(editing);
    if p["kind"] == "password" {
        field = field.secure();
    }
    if let Some(f) = fire_with("change", change_store) {
        field = field.on_change(f);
    }
    if let Some(f) = fire_with("submit", submit_store) {
        field = field.on_submit(f);
    }
    if local {
        field = field.height(32.0).plain();
    }
    finish(field.build(cx.k))
}

fn options(node: &Value) -> Vec<(String, String)> {
    props(node)
        .list("options")
        .iter()
        .map(|o| {
            (
                o["value"].as_str().unwrap_or_default().to_owned(),
                o["label"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

fn select(cx: &Cx, node: &Value, key: &str) -> El {
    let choices = options(node);
    let current = props(node)["value"].as_str().unwrap_or_default();
    let shown = choices
        .iter()
        .find(|(value, _)| value == current)
        .or(choices.first())
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    let mine = format!("{SELECT_PREFIX}{}\n{key}", cx.id);
    let open = super::super::select_open(cx.s, &mine);
    let field = super::super::select_field(
        cx.k,
        &format!("{mine}-trigger"),
        &shown,
        &shown,
        open,
        handler(node, "change").is_none(),
        move |s: &mut State| super::super::toggle_select(s, &mine),
    );
    row().w_full().child(keeps_typing(cx, field))
}

/// The open widget select's list, mounted over the window as the app's other selects are.
pub(in crate::view) fn overlays(s: &State, k: &Kit) -> Vec<El> {
    overlays_for(s, k, None)
}

pub(in crate::view) fn overlays_for(s: &State, k: &Kit, owner: Option<&str>) -> Vec<El> {
    let Some(open) = s.edits.get(super::super::SELECT_OPEN) else {
        return Vec::new();
    };
    let Some((id, key)) = open
        .text
        .strip_prefix(SELECT_PREFIX)
        .and_then(|rest| rest.split_once('\n'))
    else {
        return Vec::new();
    };
    if !super::super::island_dock::is_shown(s, id)
        || owner != super::super::island_dock::detached(s, id).then_some(id)
    {
        return Vec::new();
    }
    let Some(live) = s.widgets.live.get(id) else {
        return Vec::new();
    };
    let Some(node) = find(&live.tree, key) else {
        return Vec::new();
    };
    let Some(h) = handler(node, "change") else {
        return Vec::new();
    };
    let choices = options(node);
    let labels: Vec<String> = choices.iter().map(|(_, label)| label.clone()).collect();
    let current = props(node)["value"].as_str().unwrap_or_default();
    let current_index = choices.iter().position(|(value, _)| value == current);
    let shown = current_index
        .and_then(|i| labels.get(i))
        .or(labels.first())
        .map(String::as_str)
        .unwrap_or_default();
    let run = run_scope(s, id);
    let id = id.to_owned();
    let min_width = (live.width - 24.0).clamp(120.0, 280.0);
    super::super::select_menu(
        s,
        k,
        &open.text,
        shown,
        &labels,
        current_index,
        min_width,
        move |s, index, _| {
            if let Some((value, _)) = choices.get(index) {
                super::fire(s, run.as_ref(), &id, h, Value::String(value.clone()));
            }
        },
    )
    .into_iter()
    .collect()
}

/// The node a part key (`widget-{t}-r.0.2` or `widget-{t}-r:k:item.0`) names in the current tree.
fn find<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    let (_, target) = key.strip_prefix("widget-")?.split_once('-')?;
    fn walk<'a>(node: &'a Value, path: &str, target: &str) -> Option<&'a Value> {
        if path == target {
            return Some(node);
        }
        let rest = target.strip_prefix(path)?;
        if !rest.starts_with('.') && !rest.starts_with(":k:") {
            return None;
        }
        for (i, child) in node["c"].as_array()?.iter().enumerate() {
            let next = child_path(path, i, child);
            if let Some(found) = walk(child, &next, target) {
                return Some(found);
            }
        }
        None
    }
    let root = root_path("r", tree);
    walk(tree, &root, target)
}

fn format_slider_value(value: f32, step: f32) -> String {
    let val = if !value.is_finite() || value.abs() < 1e-6 {
        0.0
    } else {
        value
    };
    if step >= 1.0 && (val - val.round()).abs() < 1e-4 {
        let rounded = val.round() as i64;
        if rounded < 0 {
            format!("-{}", super::super::money::count(rounded.unsigned_abs()))
        } else {
            super::super::money::count(rounded as u64)
        }
    } else {
        let sign = if val < 0.0 { "-" } else { "" };
        // A step under a hundredth is read to the digit it moves.
        let formatted = if step < 0.01 {
            format!("{:.4}", val.abs())
        } else {
            format!("{:.2}", val.abs())
        };
        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "0" || trimmed.is_empty() {
            "0".into()
        } else {
            format!("{sign}{}", super::super::money::grouped(trimmed))
        }
    }
}

fn slider(cx: &Cx, node: &Value, key: &str) -> El {
    let k = cx.k;
    let p = props(node);
    let min = p["min"].as_f64().unwrap_or(0.0) as f32;
    let max = p["max"].as_f64().unwrap_or(100.0) as f32;
    let step = p["step"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0) as f32;
    let value = p["value"].as_f64().unwrap_or(min as f64) as f32;
    let value_text = format_slider_value(value, step);
    let label = str_of(node, "label").filter(|label| !label.trim().is_empty());
    // Reserve the same space while dragging through different digit counts.
    let digits = crate::theme::tnum(font(k, 13., 500.));
    let inline = cx.reply.is_some() && label.is_some();
    let figures = if inline {
        [min, max]
            .into_iter()
            .map(|n| {
                rune::text::measure(&format_slider_value(n, step), &[], digits, None)
                    .0
                    .ceil()
            })
            .fold(48., f32::max)
    } else {
        0.
    };
    let caption = if inline {
        caption_column(cx, label.unwrap_or_default(), 120. + GAP + figures)
    } else {
        0.
    };
    let available = cx.room - caption - 2. * GAP - figures;
    let inline = inline && available >= 120.;
    let width = if inline {
        available
    } else if cx.reply.is_some() {
        cx.room
    } else {
        cx.room.clamp(80.0, 480.0)
    };
    let change = field_event(cx, node, "change");
    let disabled = change.is_none();
    let send = move |s: &mut State, v: f32| {
        if let Some(f) = &change {
            f(s, json!(v));
        }
    };
    let control = super::super::parts::Slider {
        key: format!("{key}-control"),
        // An optional visible caption must not leave a focusable control unnamed.
        label: label
            .or_else(|| cx.card.and_then(card_title))
            .or_else(|| island(cx.s, cx.id)?["name"].as_str())
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| tr("挂件")),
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
        return row()
            .w_full()
            .center_y()
            .gap(GAP)
            .child(
                text(label.unwrap_or_default().to_owned())
                    .font(panels::general::label_font(k))
                    .color(k.c.text_base)
                    .w(caption),
            )
            .child(control)
            .child(
                text(value_text)
                    .w(figures)
                    .align(rune::Align::End)
                    .font(digits)
                    .color(k.c.text_base),
            );
    }
    // On a narrow screen keep the full track and put the readout above it.
    let label = label.or_else(|| cx.reply.map(|_| ""));
    match label {
        // Only a reply's card has a width of its own to hold the readout to.
        Some(lbl) => if cx.reply.is_some() {
            col().w(width).max_w(width).py(4.)
        } else {
            col().w_full()
        }
        .gap(4.0)
        .child(readout(cx, lbl, value_text, figures))
        .child(control),
        None => control,
    }
}

/// Tabs: the app's own tab strip; choosing one sends its value.
fn tabs(cx: &Cx, node: &Value, key: &str) -> El {
    let current = props(node)["value"].as_str().unwrap_or_default();
    let change = field_event(cx, node, "change");
    let strip_id = format!("{key}-strip");
    let title = str_of(node, "label").unwrap_or_default();
    let name = if title.is_empty() {
        tr("筛选")
    } else {
        title.to_owned()
    };
    let choices = if node["t"] == "filter" {
        props(node)
            .list("items")
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| (s.to_owned(), s.to_owned()))
            .collect()
    } else {
        options(node)
    };
    // One row of short choices, or the same wrapping list used by questions. A
    // second line on a capsule track makes it hard to tell which options go together.
    let choose = |value: String| {
        let change = change.clone();
        move |s: &mut State| {
            if let Some(f) = &change {
                f(s, Value::String(value.clone()));
            }
        }
    };
    let disabled = change.is_none();
    let need = super::super::tabs::text_width(cx.k, choices.iter().map(|(_, s)| s.as_str()));
    let field = if cx.reply.is_some() && need > cx.room {
        use super::super::choice_group::{Choice, ChoiceGroup};
        let mut group = ChoiceGroup::new(&strip_id, name)
            .keeps_focus(typing(cx))
            .disabled(disabled);
        for (i, (value, label)) in choices.into_iter().enumerate() {
            group = group.choice(Choice::new(
                format!("{key}-{i}"),
                label,
                value == current,
                choose(value),
            ));
        }
        group.build(cx.k)
    } else {
        let mut strip = super::super::tabs::choices(cx.k, &strip_id, &name);
        for (i, (value, label)) in choices.into_iter().enumerate() {
            let tab = super::super::tabs::choice_on(
                cx.k,
                &strip_id,
                &format!("{key}-{i}"),
                &label,
                value == current,
                disabled,
                choose(value),
            );
            strip = strip.child(keeps_typing(cx, tab));
        }
        if cx.reply.is_none() {
            return row().w_full().child(strip.shrink().min_w(0.0).scroll_x());
        }
        strip.self_start()
    };
    captioned(cx, Some(title), field, need)
}

const MAX_BARS: usize = 64;
const MAX_LINE_POINTS: usize = 512;

fn numbers(node: &Value) -> Vec<f32> {
    props(node)
        .list("values")
        .iter()
        .filter_map(|v| v.as_f64().map(|v| v as f32).filter(|v| v.is_finite()))
        .take(MAX_BARS)
        .collect()
}

/// A chart's labels under it: spread end to end, or one under each bar when there is one each.
// Thin only the tick labels, never the values or hover targets. Anchor each tick
// under its own point, including both ends even when the last interval is shorter.
fn labels(cx: &Cx, node: &Value, bars: Option<usize>) -> Option<El> {
    let k = cx.k;
    let labels = props(node)["labels"].as_array().filter(|l| !l.is_empty())?;
    let limit = if bars.is_some() {
        MAX_BARS
    } else {
        MAX_LINE_POINTS
    };
    let shown = &labels[..labels.len().min(limit)];
    let each = bars == Some(shown.len());
    let face = font(k, 12., 400.);
    let label = |v: &Value| {
        text(v.as_str().unwrap_or_default().to_owned())
            .font(face)
            .color(k.c.text_muted)
    };
    if cx.reply.is_none() {
        let line = row().w_full().gap(BAR_GAP);
        return Some(if each {
            line.children(shown.iter().map(|v| {
                label(v)
                    .max_lines(1)
                    .grow(1.)
                    .w(0.)
                    .min_w(0.)
                    .align(rune::Align::Center)
            }))
        } else {
            line.justify_between()
                .children(shown.iter().map(|v| label(v).max_lines(1)))
        });
    }
    let last = shown.len() - 1;
    let pitch = if each {
        (cx.room + bar_gap(cx, shown.len())) / shown.len() as f32
    } else {
        cx.room / last.max(1) as f32
    };
    let widest = shown
        .iter()
        .map(|v| {
            rune::text::measure(v.as_str().unwrap_or_default(), &[], face, None)
                .0
                .ceil()
        })
        .fold(1., f32::max);
    if last != 0 && cx.room <= BAR_GAP {
        return None;
    }
    let width = widest.min(if last == 0 {
        cx.room
    } else {
        (cx.room - BAR_GAP) / 2.
    });
    let x_at = |i: usize| {
        let middle = if each {
            pitch * (i as f32 + 0.5) - bar_gap(cx, shown.len()) / 2.
        } else {
            pitch * i as f32
        };
        (middle - width / 2.).clamp(0., cx.room - width)
    };
    // Endpoint labels sit inside the plot, so they need up to half a label
    // more space than interior ticks. Distribute the gaps before rounding.
    let stride = ((width + BAR_GAP) / pitch).ceil().max(1.) as usize;
    let mut gaps = (last / stride).max(1);
    while gaps > 1 && x_at(last / gaps) < x_at(0) + width + BAR_GAP {
        gaps -= 1;
    }
    let mut line = row().w_full().items_start();
    let mut edge = 0.;
    for slot in 0..=gaps.min(last) {
        let i = (slot * last + gaps / 2) / gaps;
        let name = &shown[i];
        let x = x_at(i);
        line = line.child(
            label(name)
                .w(width)
                .ml(x - edge)
                .align(rune::Align::Center)
                .wrap_anywhere(),
        );
        edge = x + width;
    }
    Some(line)
}

fn bar_gap(cx: &Cx, count: usize) -> f32 {
    if cx.reply.is_some() {
        BAR_GAP.min(cx.room / count.max(1) as f32 / 3.)
    } else {
        BAR_GAP
    }
}

const CHART: f32 = 64.0;
const BAR_GAP: f32 = 4.0;

fn chart_height(node: &Value) -> f32 {
    props(node)["height"]
        .as_f64()
        .filter(|h| h.is_finite())
        .map_or(CHART, |h| (h as f32).clamp(48.0, 220.0))
}

fn format_chart_value(value: f32) -> String {
    if value == 0. {
        return "0".into();
    }
    let sign = if value < 0. { "-" } else { "" };
    format!(
        "{sign}{}",
        super::super::money::grouped(&value.abs().to_string())
    )
}

fn chart_readout(cx: &Cx, node: &Value, key: &str, value: String, i: usize, count: usize) -> El {
    let k = cx.k;
    let face = crate::theme::tnum(font(k, 12.0, 500.0));
    let labels = props(node).list("labels");
    let words = match labels.get(i).and_then(Value::as_nonempty_str) {
        Some(name) if labels.len() == count => {
            // Keep the number in sight even if the axis label takes several lines.
            if cx.reply.is_some() && rune::text::measure(name, &[], face, None).0 > cx.room * 0.5 {
                format!("{value}\u{2003}{name}")
            } else {
                format!("{name}: {value}")
            }
        }
        _ => value,
    };
    let pill = crate::theme::raise_on(k, row(), crate::theme::raised_fill(k))
        .key(format!("{key}-readout"))
        .shrink()
        .px(6.0)
        .py(2.0)
        .radius(crate::theme::radius::SM)
        .child(
            text(words)
                .font(face)
                .color(k.c.text_base)
                .shrink()
                .wrap_anywhere()
                .max_lines(2),
        );
    let mut bar = row().w_full().pin(Some(4.0), Some(4.0), Some(4.0), None);
    if i * 2 < count {
        bar = bar.justify_end();
    }
    bar.child(pill)
}

fn chart_label(cx: &Cx, node: &Value, values: &[f32], count: usize) -> String {
    // A sampled axis still describes every point to a screen reader.
    let labels = props(node).list("labels");
    let labels = if cx.reply.is_some() && labels.len() == count {
        labels
    } else {
        &[]
    };
    values
        .iter()
        .enumerate()
        .map(|(i, v)| match labels.get(i).and_then(Value::as_str) {
            Some(name) if !name.is_empty() => format!("{name}: {v}"),
            _ => v.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A single observation has a value but no trend. Retain its accessible name
/// and key, without a blank plot or a full-width bar.
fn sample(cx: &Cx, node: &Value, key: &str, values: &[f32]) -> El {
    let Some(first) = values.first() else {
        return text(tr("暂无记录"))
            .font(font(cx.k, 13., 400.))
            .color(cx.k.c.text_muted)
            .wrap_anywhere();
    };
    let name = props(node)
        .list("labels")
        .first()
        .and_then(Value::as_str)
        .unwrap_or_default();
    let figure = if values.len() == 1 {
        format_chart_value(*first)
    } else {
        values
            .iter()
            .map(|v| format_chart_value(*v))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let description = if name.is_empty() {
        figure.clone()
    } else {
        format!("{name}: {figure}")
    };
    let mut item = readout(cx, name, figure, 0.);
    if node["t"] == "bars" {
        item = item.key(format!("{key}-bar-0"));
    }
    let item = col().w_full().role("img").label(description).child(item);
    named_chart(cx, node, item)
}

/// A chart under its name, when the Bot gave it one.
fn named_chart(cx: &Cx, node: &Value, chart: El) -> El {
    match str_of(node, "label").or_else(|| str_of(node, "title")) {
        Some(name) => col()
            .w_full()
            .gap(GAP)
            .child(group_name(cx.k, name))
            .child(chart),
        None => chart,
    }
}

/// Bars in a band (default 64pt, or `p.height` clamped 48..=220), round-cornered, standing on zero
/// (a negative one hangs under it); the last is the accent and the rest a tint of it.
fn bars(cx: &Cx, node: &Value, key: &str) -> El {
    let k = cx.k;
    let values = numbers(node);
    if cx.reply.is_some() && values.len() <= 1 {
        return sample(cx, node, key, &values);
    }
    let top = values.iter().copied().fold(0.0_f32, f32::max);
    let low = values.iter().copied().fold(0.0_f32, f32::min);
    let flat = cx.reply.is_some() && top == low;
    // All zeros are observations. Keep the axis, but collapse the unused range.
    let band_height = if flat { 40. } else { chart_height(node) };
    let show_zeros = flat && cx.room >= 16. * values.len() as f32;
    let (scale, top_s, span) = if (top - low).is_finite() {
        (1.0_f32, top, (top - low).max(f32::EPSILON))
    } else {
        let half_top = top * 0.5;
        let half_low = low * 0.5;
        (0.5_f32, half_top, (half_top - half_low).max(f32::EPSILON))
    };
    let accent = k.c.bg_accent;
    let hover_key = edit_key(cx, key);
    let hovered =
        cx.s.widgets
            .chart_hover
            .get(&hover_key)
            .copied()
            .filter(|i| *i < values.len());
    let band = row()
        .w_full()
        .h(band_height)
        .gap(bar_gap(cx, values.len()))
        .role("img")
        .label(chart_label(cx, node, &values, values.len()))
        .children(values.iter().enumerate().map(|(i, v)| {
            let height = ((v.abs() * scale) / span * band_height).clamp(2.0, band_height);
            let from = if flat {
                band_height
            } else {
                ((top_s - v.max(0.0) * scale) / span * band_height).clamp(0.0, band_height)
            };
            let active = match hovered {
                Some(h) => h == i,
                None => i + 1 == values.len(),
            };
            let hk = hover_key.clone();
            el().key(format!("{key}-bar-{i}"))
                .center_y()
                .grow(1.0)
                .w(0.0)
                .min_w(0.0)
                .h(band_height)
                .on_hover_change(move |s: &mut State, inside, _| {
                    if inside {
                        s.widgets.chart_hover.insert(hk.clone(), i);
                    } else if s.widgets.chart_hover.get(&hk) == Some(&i) {
                        s.widgets.chart_hover.remove(&hk);
                    }
                })
                .children(show_zeros.then(|| {
                    text("0")
                        .font(crate::theme::tnum(font(k, 12., 400.)))
                        .color(k.c.text_muted)
                        .w_full()
                        .align(rune::Align::Center)
                        .self_center()
                        .a11y_hidden()
                }))
                .child(
                    el().absolute(0.0, from.min(band_height - height))
                        .w_full()
                        .h(height)
                        .radius(crate::theme::radius::XS)
                        .fill(if active { accent } else { accent.alpha(0.38) }),
                )
        }));
    let mut wrap = el().w_full().h(band_height).child(band);
    if let Some(i) = hovered {
        let val = format_chart_value(values[i]);
        wrap = wrap.child(chart_readout(cx, node, key, val, i, values.len()));
    }
    let chart = col()
        .w_full()
        .gap(4.0)
        .child(wrap)
        .children(labels(cx, node, Some(values.len())));
    named_chart(cx, node, chart)
}

/// The colours several lines take, in order; prelude.js's LEGEND names the same ones.
const LEGEND: [&str; 4] = ["accent", "success", "warning", "danger"];

/// A line in a band (default 64pt, or `p.height` clamped 48..=220), from the lowest value to the
/// highest; one alone stands over a wash of the accent. Several share the band and its scale.
fn line(cx: &Cx, node: &Value, key: &str) -> El {
    let k = cx.k;
    let band_height = chart_height(node);
    let given = &props(node)["values"];
    let list = |v: &Value| -> Vec<f32> {
        let numbers = v.as_list().iter();
        numbers
            .filter_map(|n| n.as_f64().map(|n| n as f32).filter(|n| n.is_finite()))
            .take(MAX_LINE_POINTS)
            .collect()
    };
    let series: Vec<Vec<f32>> = match given.as_array() {
        Some(lists) if lists.first().is_some_and(Value::is_array) => {
            lists.iter().take(LEGEND.len()).map(list).collect()
        }
        _ => vec![list(given)],
    };
    let max_len = series.iter().map(Vec::len).max().unwrap_or(0);
    if cx.reply.is_some() && max_len <= 1 {
        return sample(
            cx,
            node,
            key,
            &series.into_iter().flatten().collect::<Vec<_>>(),
        );
    }
    let hover_key = edit_key(cx, key);
    let hovered =
        cx.s.widgets
            .chart_hover
            .get(&hover_key)
            .copied()
            .filter(|i| *i < max_len);
    let all = || series.iter().flatten().copied();
    let top = all().fold(f32::MIN, f32::max);
    let low = all().fold(f32::MAX, f32::min);
    let (scale, low_s, span) = if (top - low).is_finite() {
        (1.0_f32, low, (top - low).max(f32::EPSILON))
    } else {
        let half_top = top * 0.5;
        let half_low = low * 0.5;
        (0.5_f32, half_low, (half_top - half_low).max(f32::EPSILON))
    };
    let end = max_len.max(2) as f32 - 1.0;
    let mut shape = Shape::new().view_box(end, 1.0);
    let mut dots = Vec::new();
    let ordinate = |v: f32| {
        if top == low && cx.reply.is_some() {
            0.5
        } else {
            let norm = ((v * scale - low_s) / span).clamp(0., 1.);
            (1. - norm) * 0.88 + 0.06
        }
    };
    for (i, values) in series.iter().enumerate().rev() {
        let ink = color(k, Some(LEGEND[i])).unwrap_or(k.c.bg_accent);
        if values.len() < 2 {
            if cx.reply.is_some()
                && let Some(&v) = values.first()
            {
                // Match the 2pt stroke with a visible isolated point at tick zero.
                const DOT: f32 = 6.;
                let y = (ordinate(v) * band_height - DOT / 2.).clamp(0., band_height - DOT);
                dots.push(
                    el().key(format!("{key}-sample-{i}"))
                        .absolute(0., y)
                        .size(DOT, DOT)
                        .radius(crate::theme::radius::PILL)
                        .fill(ink)
                        .a11y_hidden(),
                );
            }
            continue;
        }
        // Replies share the index used by hover and the text alternative.
        let step = if cx.reply.is_some() {
            1.
        } else {
            end / (values.len() - 1) as f32
        };
        let points: Vec<[f32; 2]> = values
            .iter()
            .enumerate()
            .map(|(i, v)| [i as f32 * step, ordinate(*v)])
            .collect();
        if series.len() == 1 {
            let mut wash = points.clone();
            wash.extend([[end, 1.0], [0.0, 1.0]]);
            shape = shape.fill(wash, ink.alpha(0.12));
        }
        shape = shape.stroke_with(points, false, 2.0, rune::LineCap::Round, ink);
    }
    let said = series
        .iter()
        .map(|values| chart_label(cx, node, values, max_len))
        .collect::<Vec<_>>()
        .join("; ");
    let mut wrap = el()
        .w_full()
        .h(band_height)
        .child(
            canvas(shape)
                .w_full()
                .h(band_height)
                .role("img")
                .label(said),
        )
        .children(dots);
    if max_len > 0 {
        let slots = max_len.min(64);
        let strips = row()
            .absolute(0.0, 0.0)
            .w_full()
            .h(band_height)
            .children((0..slots).map(|slot| {
                let idx = if slots == max_len || slots <= 1 {
                    slot
                } else {
                    (slot * (max_len - 1) + (slots - 1) / 2) / (slots - 1)
                };
                let hk = hover_key.clone();
                // The endpoint ticks are on the edges, with half a hit area.
                let edge = cx.reply.is_some() && (slot == 0 || slot + 1 == slots);
                el().key(format!("{key}-pt-{slot}"))
                    .grow(if edge { 0.5 } else { 1. })
                    .w(0.0)
                    .min_w(0.0)
                    .h(band_height)
                    .on_hover_change(move |s: &mut State, inside, _| {
                        if inside {
                            s.widgets.chart_hover.insert(hk.clone(), idx);
                        } else if s.widgets.chart_hover.get(&hk) == Some(&idx) {
                            s.widgets.chart_hover.remove(&hk);
                        }
                    })
            }));
        wrap = wrap.child(strips);
    }
    if let Some(i) = hovered {
        let vals: Vec<String> = series
            .iter()
            .filter_map(|s| s.get(i).copied().map(format_chart_value))
            .collect();
        if !vals.is_empty() {
            wrap = wrap.child(chart_readout(cx, node, key, vals.join(", "), i, max_len));
        }
    }
    let chart = col()
        .w_full()
        .gap(4.0)
        .child(wrap)
        .children(labels(cx, node, None));
    named_chart(cx, node, chart)
}

fn arc(cx: f32, cy: f32, r: f32, from: f32, to: f32) -> Vec<[f32; 2]> {
    let steps = (((to - from).abs() / std::f32::consts::TAU) * 64.0)
        .ceil()
        .max(2.0) as usize;
    (0..=steps)
        .map(|i| {
            let a = from + (to - from) * i as f32 / steps as f32;
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect()
}

fn share(p: &Value) -> f32 {
    let value = p["value"].as_f64().unwrap_or(0.0) as f32;
    let max = p["max"].as_f64().filter(|m| *m > 0.0).unwrap_or(100.0) as f32;
    (value / max).clamp(0.0, 1.0)
}

/// A ring (default 56pt, or `p.size` clamped 44..=128): the track in a tint, the share from twelve
/// o'clock in the accent or its tone, and `p.center` (or `{pct}%`) in the middle.
fn ring(cx: &Cx, node: &Value) -> El {
    let k = cx.k;
    let p = props(node);
    let share = share(p);
    let size = p["size"]
        .as_f64()
        .filter(|s| s.is_finite())
        .map_or(56.0, |s| (s as f32).clamp(44.0, 128.0));
    let size = if cx.reply.is_some() {
        size.clamp(52., 56.).min(cx.room.max(16.))
    } else {
        size
    };
    let stroke = (size * 6.0 / 56.0).clamp(4.5, 10.0);
    let half = size / 2.0;
    let radius = half - stroke / 2.0 - 1.0;
    let start = -std::f32::consts::FRAC_PI_2;
    let ink = color(k, p["tone"].as_str()).unwrap_or(k.c.bg_accent);
    // The track is a border, not a stroke: a see-through stroke shows every joint of its curve.
    let track = el()
        .absolute(1.0, 1.0)
        .size(size - 2.0, size - 2.0)
        .radius(crate::theme::radius::PILL)
        .border(stroke, k.c.text_muted.alpha(0.18));
    let mut shape = Shape::new().view_box(size, size);
    if share > 0.0 {
        shape = shape.stroke_with(
            arc(
                half,
                half,
                radius,
                start,
                start + share * std::f32::consts::TAU,
            ),
            false,
            stroke,
            rune::LineCap::Round,
            ink,
        );
    }
    let pct = format!("{}%", (share * 100.0).round());
    let center = str_of(node, "center").unwrap_or(&pct).to_owned();
    let face = crate::theme::tnum(font(k, if size >= 84.0 { 15.0 } else { 12.0 }, 600.0));
    let outside = cx.reply.is_some()
        && rune::text::measure(&center, &[], face, None).0 > size - 2.0 * stroke - 4.0;
    let value = text(center.clone()).font(face).color(k.c.text_base);
    let circle = row()
        .size(size, size)
        .center()
        .child(track)
        .child(canvas(shape).absolute(0.0, 0.0).size(size, size))
        .children((!outside).then(|| value.clone().max_lines(1)));
    let caption = str_of(node, "label");
    let mut e = row().gap(GAP).center_y();
    if cx.reply.is_some() {
        let title = caption.map(|label| {
            text(label.to_owned())
                .font(panels::general::label_font(k))
                .color(k.c.text_base)
                .wrap_anywhere()
        });
        let description =
            caption.map_or_else(|| center.clone(), |title| format!("{title}: {center}"));
        let words = col()
            .gap(2.)
            .children(title)
            .children(outside.then(|| value.wrap_anywhere()));
        e = if cx.room < size + 72. && (outside || caption.is_some()) {
            col().w_full().gap(4.).child(words).child(circle.self_end())
        } else {
            e.w_full().child(words.grow(1.).min_w(0.)).child(circle)
        };
        return e.role("progressbar").label(description);
    }
    e = e.child(circle);
    if let Some(label) = caption {
        e = e.child(
            text(label.to_owned())
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere()
                .grow(1.)
                .shrink(),
        );
    }
    e.role("progressbar").label(center)
}

// Sliders and progress use the same baseline. In replies the label may be a full
// question, so let it take a second line and keep the current value legible.
fn readout(cx: &Cx, label: &str, value: String, reserve: f32) -> El {
    readout_in(cx, label, value, reserve, false)
}

/// Whether a name and its figure are too wide to share a line.
fn crowded(k: &Kit, label: &str, value: &str, reserve: f32, room: f32) -> bool {
    let name = rune::text::measure(label, &[], font(k, 13., 400.), None);
    amount_width(k, value, 13.).max(reserve) + name.0.ceil() + GAP > room
}

/// `over` puts the figure under its name even with room beside it.
fn readout_in(cx: &Cx, label: &str, value: String, reserve: f32, over: bool) -> El {
    let k = cx.k;
    if cx.reply.is_none() {
        return row()
            .w_full()
            .gap(GAP)
            .center_y()
            .child(
                text(label.to_owned())
                    .font(font(k, 12., 400.))
                    .color(k.c.text_muted)
                    .max_lines(1)
                    .grow(1.)
                    .shrink(),
            )
            .child(
                text(value)
                    .font(crate::theme::tnum(font(k, 12., 500.)))
                    .color(k.c.text_base)
                    .min_w(reserve)
                    .align(rune::Align::End),
            );
    }
    let (value, notes) = figure_note(&value);
    let wide = |words: &str, face| rune::text::measure(words, &[], face, None).0.ceil();
    let name = wide(label, font(k, 13., 400.));
    let own = amount_width(k, &value, 13.).max(reserve);
    if over || crowded(k, label, &value, reserve, cx.room) {
        // Words that need the whole line read on from their name, not from the far edge.
        return col()
            .w_full()
            .gap(2.)
            .children((!label.is_empty()).then(|| figure_name(k, label)))
            .child(figure(k, value, note_words(k, &[&notes], cx.room).concat(), true).w_full());
    }
    // The note may take what the name leaves, then wraps under its figure.
    let left = cx.room - name - GAP;
    let note = note_words(k, &[&notes], left).concat();
    let noted = note
        .lines()
        .map(|line| wide(line, note_face(k)))
        .fold(own, f32::max);
    row()
        .w_full()
        .gap(GAP)
        .center_y()
        .child(figure_name(k, label).grow(1.).shrink())
        .child(figure(k, value, note, false).w(noted.min(left)))
}

/// Progress: the label and the share over a 6pt track filled in the accent or its tone.
fn progress(cx: &Cx, node: &Value) -> El {
    let k = cx.k;
    let p = props(node);
    let share = share(p);
    let figure = format!("{}%", (share * 100.0).round());
    let mut e = col().w_full().gap(6.0);
    if let Some(label) = str_of(node, "label").or(cx.reply.map(|_| "")) {
        e = e.child(readout(cx, label, figure.clone(), 0.));
    }
    e.child(
        crate::theme::groove(k, row())
            .w_full()
            .h(6.0)
            .radius(crate::theme::radius::PILL)
            .clip_rounded(crate::theme::radius::PILL)
            .child(
                crate::theme::groove_fill(
                    el(),
                    color(k, p["tone"].as_str()).unwrap_or(k.c.bg_accent),
                )
                .w_frac(share)
                .h(6.0)
                .radius(crate::theme::radius::PILL),
            ),
    )
    .role("progressbar")
    .label(
        if cx.reply.is_some()
            && let Some(label) = str_of(node, "label")
        {
            format!("{label}: {figure}")
        } else {
            figure
        },
    )
}

/// `color` for words and glyphs: the accent itself is a fill, pale on light paper, so its ink
/// stands in for it.
fn ink(k: &Kit, name: Option<&str>) -> Option<Color> {
    match name {
        Some("accent") => Some(k.c.text_accent),
        name => color(k, name),
    }
}

fn color(k: &Kit, name: Option<&str>) -> Option<Color> {
    match name? {
        "text" => Some(k.c.text_base),
        "muted" => Some(k.c.text_muted),
        "accent" => Some(k.c.bg_accent),
        "surface" => Some(crate::theme::face_fill(k)),
        "success" => Some(k.c.success.fg),
        "warning" => Some(k.c.warning.fg),
        "danger" => Some(crate::theme::danger(k)),
        "iris" => Some(k.c.text_accent),
        hex => {
            let base = crate::theme::parse(hex.get(..7)?)?;
            match hex.get(7..9) {
                Some(alpha) => Some(base.alpha(u8::from_str_radix(alpha, 16).ok()? as f32 / 255.0)),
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
    use std::f32::consts::{FRAC_PI_2, PI};
    let mut points = arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    points.extend(arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2));
    points.extend(arc(x + r, y + h - r, r, FRAC_PI_2, PI));
    points.extend(arc(x + r, y + r, r, PI, PI + FRAC_PI_2));
    points
}

fn point(v: &Value) -> Option<[f32; 2]> {
    Some([v[0].as_f64()? as f32, v[1].as_f64()? as f32])
}

/// `draw`: the widget's own coordinates stretched over the pane's width at its aspect; labels
/// sit centred on their points at the scale the canvas was last laid out at.
fn draw(cx: &Cx, node: &Value, key: &str) -> El {
    let k = cx.k;
    let p = props(node);
    let width = p["width"].as_f64().unwrap_or(100.0).max(1.0) as f32;
    let height = p["height"].as_f64().unwrap_or(100.0).max(1.0) as f32;
    let laid =
        cx.s.widgets
            .cards
            .get(&format!("{}\n{key}", cx.id))
            .copied();
    let zoom = crate::theme::zoom(cx.s);
    let scale = laid.map_or(
        // Before the first layout: the pane's width less a card's padding.
        cx.s.widgets
            .live
            .get(cx.id)
            .map_or(if cx.reply.is_some() { cx.room } else { width }, |l| {
                (l.width - 24.0).max(40.0)
            })
            / width,
        |r| r[2] / zoom / width,
    );
    let mut shape = Shape::new();
    let mut labels = Vec::new();
    for item in p.list("shapes") {
        // `opacity` fades a theme colour too, so a tint follows light and dark.
        let opacity = item["opacity"]
            .as_f64()
            .map_or(1.0, |o| o.clamp(0.0, 1.0) as f32);
        let fade = |c: Option<Color>| c.map(|c| c.alpha(c.a * opacity));
        let fill = fade(color(k, item["fill"].as_str()));
        let stroke = fade(color(k, item["stroke"].as_str()));
        let line = item["width"].as_f64().unwrap_or(1.0) as f32;
        let outline = |shape: Shape, points: Vec<[f32; 2]>, closed: bool| match stroke {
            Some(c) => shape.stroke_with(points, closed, line, rune::LineCap::Round, c),
            None => shape,
        };
        if let Some(r) = item["rect"].as_array() {
            let v: Vec<f32> = r
                .iter()
                .filter_map(|v| v.as_f64().map(|v| v as f32))
                .collect();
            if let [x, y, w, h] = v[..] {
                let radius = item["radius"].as_f64().unwrap_or(0.0) as f32;
                if fill.is_some() || stroke.is_none() {
                    let ink = fill.unwrap_or(k.c.text_base);
                    shape = if radius <= 0. {
                        shape.rect([x, y, w, h], ink)
                    } else {
                        shape.fill(rounded(x, y, w, h, radius), ink)
                    };
                }
                if stroke.is_some() {
                    shape = outline(shape, rounded(x, y, w, h, radius), true);
                }
            }
        } else if let Some(c) = item["circle"].as_array() {
            let v: Vec<f32> = c
                .iter()
                .filter_map(|v| v.as_f64().map(|v| v as f32))
                .collect();
            if let [x, y, r] = v[..] {
                if fill.is_some() || stroke.is_none() {
                    shape = shape.rounded_rect(
                        [x - r, y - r, 2. * r, 2. * r],
                        crate::theme::radius::PILL,
                        fill.unwrap_or(k.c.text_base),
                    );
                }
                if let Some(ink) = stroke {
                    let half = line / (2. * scale);
                    // Rune expands translucent polylines into a mesh on every paint.
                    // A radial edge inside a disk draws the ring in one pass. The
                    // view box scales coordinates but line widths stay in points.
                    let aa = 0.5 / scale;
                    if ink.a < 1. && line >= 1. && half > 0. && r > half + aa {
                        let outer = r + half;
                        let inner = r - half;
                        shape = shape.rounded_rect_gradient(
                            [x - outer, y - outer, 2. * outer, 2. * outer],
                            crate::theme::radius::PILL,
                            rune::ShapeGradient::radial(
                                [x, y],
                                outer,
                                [
                                    ((inner - aa) / outer, ink.alpha(0.)),
                                    ((inner + aa) / outer, ink),
                                ],
                            ),
                        );
                    } else {
                        let mut points = arc(x, y, r, 0.0, std::f32::consts::TAU);
                        points.pop();
                        shape = outline(shape, points, true);
                    }
                }
            }
        } else if let Some(a) = item["arc"].as_array() {
            let v: Vec<f32> = a
                .iter()
                .filter_map(|v| v.as_f64().map(|v| v as f32))
                .collect();
            if let [x, y, r, from, to] = v[..] {
                // Degrees clockwise from twelve o'clock, as a ring fills. One turn at most: the
                // points drawn grow with the sweep.
                let to = from + (to - from).clamp(-360.0, 360.0);
                let turn = |deg: f32| (deg - 90.0).to_radians();
                let points = arc(x, y, r, turn(from), turn(to));
                if let Some(fill) = fill {
                    let mut slice = points.clone();
                    slice.push([x, y]);
                    shape = shape.fill(slice, fill);
                }
                if stroke.is_some() || fill.is_none() {
                    shape = shape.stroke_with(
                        points,
                        false,
                        line,
                        rune::LineCap::Round,
                        stroke.unwrap_or(k.c.text_base),
                    );
                }
            }
        } else if let Some(points) = item["line"].as_array() {
            let points: Vec<_> = points.iter().filter_map(point).collect();
            shape = shape.stroke(points, line, stroke.or(fill).unwrap_or(k.c.text_base));
        } else if let Some(points) = item["polygon"].as_array() {
            let points: Vec<_> = points.iter().filter_map(point).collect();
            if fill.is_some() || stroke.is_none() {
                shape = shape.fill(points.clone(), fill.unwrap_or(k.c.text_base));
            }
            shape = outline(shape, points, true);
        } else if let Some(label) = item["label"].as_array() {
            labels.push((
                point(&item["label"]).unwrap_or_default(),
                label[2].as_str().unwrap_or_default().to_owned(),
                fill.or(stroke).unwrap_or(k.c.text_base),
                item["size"].as_f64().unwrap_or(12.0) as f32,
            ));
        }
    }
    let mut e = canvas(shape.view_box(width, height))
        .w_full()
        .aspect_ratio(width / height)
        .clip_rounded(crate::theme::radius::MD);
    // A label is centred on its point (middle anchor, central baseline).
    let span = width * scale;
    for ([x, y], words, ink, size) in labels {
        let size = (size * scale).clamp(6.0, 96.0);
        e = e.child(
            row()
                .absolute(x * scale - span, y * scale - size)
                .w(span * 2.0)
                .h(size * 2.0)
                .center()
                .child(
                    text(words)
                        .font(font(k, size, 500.0))
                        .color(ink)
                        .max_lines(1),
                ),
        );
    }
    if cx.reply.is_some() {
        return e.label(str_of(node, "label").unwrap_or_default().to_owned());
    }
    let measured = format!("{}\n{key}", cx.id);
    e = e.on_drawn_layout_tx(move |s: &mut State, rect, tx| {
        // Labels scale with the drawn width, so a new width redraws them once.
        if s.widgets
            .cards
            .insert(measured.clone(), rect)
            .is_some_and(|old| old[2] == rect[2])
        {
            tx.live_only();
        }
    });
    let (press, drag) = (handler(node, "press"), handler(node, "move"));
    if press.is_some() || drag.is_some() {
        let id = cx.id.to_owned();
        let run = run_scope(cx.s, cx.id);
        e = e
            .cursor(rune::Cursor::Pointer)
            .on_drag(move |s: &mut State, d, _| {
                if d.cancelled() || d.w <= 0.0 || d.h <= 0.0 {
                    return;
                }
                let x = (d.x / d.w * width).clamp(0.0, width);
                let y = (d.y / d.h * height).clamp(0.0, height);
                // The prelude lets a draw have one of the two.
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
        let id = cx.id.to_owned();
        let run = run_scope(cx.s, cx.id);
        e = crate::theme::focus_ring(k, e.focusable(true), crate::theme::radius::MD).on_key(
            move |s: &mut State, event: &rune::KeyEvent, _| {
                use rune::Key;
                if event.mods != rune::Mods::default() {
                    return false;
                }
                let name = match &event.key {
                    Key::Left => "left".to_owned(),
                    Key::Right => "right".to_owned(),
                    Key::Up => "up".to_owned(),
                    Key::Down => "down".to_owned(),
                    Key::Enter => "enter".to_owned(),
                    Key::Text(t) if t == " " => "space".to_owned(),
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

/// Where a picture goes before it has arrived, and behind one with clear parts.
fn mat(k: &Kit, dark: bool) -> Color {
    if dark {
        crate::theme::parse("#1c1c1f").unwrap()
    } else {
        crate::theme::tint(k)
    }
}

fn image(cx: &Cx, node: &Value) -> El {
    let (k, p) = (cx.k, props(node));
    let src = p["src"].as_str().unwrap_or_default();
    let (alt, dark) = (p["alt"].as_str(), p["dark"] == true);
    if p["size"] == "logo" {
        return logo(cx, src, dark, alt);
    }
    let found = fetched(cx, src);
    let round = p["round"] == true;
    let width = match p["size"].as_str() {
        Some("small") => Some(48.0),
        Some("medium") => Some(96.0),
        _ => None,
    };
    // A circle and a picture of a set width are square unless told otherwise; one that fills
    // the row keeps its own shape.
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
        crate::theme::radius::PILL
    } else if width == Some(48.0) {
        crate::theme::radius::SM
    } else {
        crate::theme::radius::MD
    };
    let frame = match width {
        Some(width) => el().size(width, width / ratio),
        None => el().w_full().aspect_ratio(ratio),
    }
    .radius(corner)
    .clip_rounded(corner)
    .fill(mat(k, dark));
    let picture = shown(frame, found, SurfaceFit::Fill, alt);
    let Some(caption) = str_of(node, "caption") else {
        return picture;
    };
    let under = text(caption.to_owned())
        .font(font(k, 12.0, 400.0))
        .color(k.c.text_muted)
        .max_lines(2)
        .wrap_anywhere();
    match width {
        Some(width) => col().w(width),
        None => col().w_full(),
    }
    .gap(4.0)
    .child(picture)
    .child(under)
}

/// The small mark beside a source or a row's title: all of it, on white.
fn logo(cx: &Cx, src: &str, dark: bool, alt: Option<&str>) -> El {
    let frame = el()
        .size(20.0, 20.0)
        .radius(crate::theme::radius::XS)
        .clip_rounded(crate::theme::radius::XS)
        .fill(if dark { mat(cx.k, true) } else { Color::WHITE });
    shown(frame, fetched(cx, src), SurfaceFit::Fit, alt)
}

/// A picture in its frame; the frame stays empty until the picture has arrived.
fn shown(frame: El, found: Option<rune::Image>, fit: SurfaceFit, alt: Option<&str>) -> El {
    match found {
        Some(image) => frame.pixels_fit(image.pixels(), fit),
        None => frame,
    }
    .role("img")
    .label(alt.unwrap_or_default().to_owned())
}

/// An image the widget named: a data: address decodes here, an https one is fetched once.
fn fetched(cx: &Cx, src: &str) -> Option<rune::Image> {
    let s = cx.s;
    let live = s.widgets.live.get(cx.id)?;
    let key = image_key(&live.run, src);
    let mut art = s.artwork.borrow_mut();
    if !art.contains_key(&key)
        && let Some(encoded) = src
            .strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
            .map(|(_, data)| data)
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
        assert_eq!(lines.len(), 2);
        let [_, input_y, _, _] = rt.presented("widget-input-r.3.0").unwrap().0;
        let [_, button_y, _, _] = rt.presented("widget-button-r.3.1").unwrap().0;
        assert!(lines[1].rect[1] > next && lines[1].rect[1] < input_y.min(button_y));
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
        // Unbounded, this is 178 billion points and never returns.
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
        for (second, over) in [("Rate", false), (long, true)] {
            let items = json!([
                ["Spend", "$1 (about 2)"],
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
                assert_eq!(
                    figure[1] >= name[1] + name[3],
                    over,
                    "{second}: {name:?} {figure:?}"
                );
            }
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
        // The rules between the columns are one line from the names to the last figure.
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
        // However the Bot names a column, its name stands over that column's figures.
        for named in [
            json!([{"t":"pairs","p":{"title":"Android","items":android}},{"t":"pairs","p":{"label":"iPhone","items":iphone}}]),
            json!([{"t":"card","p":{"title":"Android"},"c":[{"t":"pairs","p":{"items":android}}]},
                {"t":"stack","p":{},"c":[{"t":"text","p":{"value":"iPhone"}},{"t":"pairs","p":{"items":iphone}}]}]),
        ] {
            let table = shown(named.clone(), 520.);
            for (name, figure, note) in [
                ("Android", "$105.21", "about 16,991"),
                ("iPhone", "1", "live / late"),
            ] {
                let (name, figure, note) = (at(&table, name), at(&table, figure), at(&table, note));
                assert!((ends(name) - ends(figure)).abs() < 1., "{table:?}");
                assert!((ends(name) - ends(note)).abs() < 1.);
                assert!(name[1] < figure[1] && figure[1] < note[1]);
            }
            assert_eq!(at(&table, "$105.21")[1], at(&table, "$51.48")[1]);
            joined(&table);
            // A measure only one of them has keeps its line, with a dash for the other.
            assert_eq!(count(&table, "–"), 2);
            // Without room beside the figures, a measure stands over them, still said once.
            let over = shown(named.clone(), 200.);
            joined(&over);
            let (spend, figure) = (at(&over, "Spend"), at(&over, "$105.21"));
            assert!(spend[1] < figure[1]);
            assert_eq!(figure[1], at(&over, "$51.48")[1]);
            assert_eq!(at(&over, "iPhone")[0], at(&over, "$51.48")[0]);
            assert!(over.iter().all(|e| ends(e.1) <= 200.5), "{over:?}");
            // Too narrow for two columns: a list for each, under its name, nothing cut.
            let narrow = shown(named, 160.);
            assert_eq!(count(&narrow, "Spend"), 2);
            assert!(at(&narrow, "Android")[1] < at(&narrow, "$105.21")[1]);
            assert!(at(&narrow, "$2.02")[1] < at(&narrow, "iPhone")[1]);
            assert!(narrow.iter().all(|e| ends(e.1) <= 160.5), "{narrow:?}");
        }
        // A few figures alone stand large, side by side; with a time or words they are a list.
        let pairs = |items: Value| json!([{"t":"pairs","p":{"title":"Today","items":items}}]);
        let glance = shown(
            pairs(json!([
                ["Spend", "$156.69 (about 25,305)"],
                ["Used", "34.8%"],
                ["Installs", "53 次"]
            ])),
            520.,
        );
        assert_eq!(at(&glance, "$156.69")[1], at(&glance, "53 次")[1]);
        assert!(at(&glance, "Spend")[1] < at(&glance, "$156.69")[1]);
        assert!(at(&glance, "$156.69")[1] < at(&glance, "about 25,305")[1]);
        let timed = shown(pairs(json!([["Starts", "15:00"], ["Seats", "12"]])), 520.);
        assert!(at(&timed, "15:00")[1] < at(&timed, "12")[1]);
        let tight = json!([["Spend", "$156.69"], ["Used", "34.8%"], ["Installs", "53"]]);
        let tight = shown(pairs(tight), 200.);
        assert!(at(&tight, "$156.69")[1] < at(&tight, "34.8%")[1]);
        // Different measures are not a table.
        let apart = shown(
            json!([{"t":"pairs","p":{"title":"Disk","items":[["Free","12"]]}},{"t":"pairs","p":{"title":"Mail","items":[["Unread","3"]]}}]),
            520.,
        );
        assert_eq!(count(&apart, "–"), 0);
        assert!(at(&apart, "12")[1] < at(&apart, "Mail")[1]);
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
        // Both widgets have the same select at the same path in their trees.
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
            // Pick the second value even though both options share the same label.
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
        let cx = Cx {
            in_row: false,
            s: &s,
            k: &crate::theme::kit(false),
            id: "w",
            reply: None,
            pane: false,
            handle: None,
            card: None,
            room: 270.0,
        };
        let key_before = format!("widget-input-{}", child_path("r", 0, &before["c"][0]));
        let edit_store = edit_key(&cx, &key_before);
        let mut focused = TextEdit::new("typing");
        focused.focused = true;
        s.edits.insert(edit_store.clone(), focused);

        // Insert another item before "note-a" (now at index 1 instead of 0).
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
        // Card with folded: true starts shut and expands when clicked.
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

        // Button with icon and disabled: true does not fire.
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

        // Ring with custom size (clamped 44..=128) and custom center text.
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

        // Bars & line honor custom height (clamped 48..=220) and show hover readout.
        assert_eq!(chart_height(&json!({"p": {}})), 64.0);
        assert_eq!(chart_height(&json!({"p": {"height": 20}})), 48.0);
        assert_eq!(chart_height(&json!({"p": {"height": 140}})), 140.0);
        assert_eq!(chart_height(&json!({"p": {"height": 500}})), 220.0);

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
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.contains(&"Tue: 25".to_owned()), "{texts:?}");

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
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.contains(&"B: 4.25".to_owned()), "{texts:?}");
    }

    #[test]
    fn card_boolean_fold_true_and_fold_false_override_folded() {
        // End-to-end through Widget::load (prelude.js enforces boolean `fold`).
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

        // fold: false must override folded: true and prevent folding.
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

        // The key stands beside one line and over several.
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
        let middle = |r: [f32; 4]| r[1] + r[3] / 2.;
        let long = "waiting for the lawyer to send back the marked copy with all of the changes";
        let rows = json!([{"t":"rows","p":{},"c":[
            {"t":"row","p":{"title":"Quote","meta":"today, before 18:00"}},
            {"t":"row","p":{"title":"Contract","tag":"Open","meta":long,"value":"$5"}},
        ]}]);
        for room in [300., 560.] {
            let all = shown(rows.clone(), room);
            for (title, meta) in [("Quote", "today, before 18:00"), ("Contract", long)] {
                let (title, meta) = (at(&all, title), at(&all, meta));
                assert!((middle(title) - middle(meta)).abs() < 1., "{room}: {all:?}");
                assert!(meta[0] >= title[0] + title[2], "{room}: {all:?}");
                assert!(meta[0] + meta[2] <= room, "{room}: {all:?}");
            }
        }
        // Plain figures side by side are read at a glance, however the Bot grouped them.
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
    fn list_row_preserves_tag_with_notes_and_handles_chart_overflow_and_cap() {
        // Row with both tag and notes keeps both visible, and row with tone + value renders cleanly.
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

        // Bars and line filter out f64 values that overflow f32, guard infinite span, and cap bar count.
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
}
