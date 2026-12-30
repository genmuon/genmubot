//! A data table of the space being edited, with where everyone else is (docs/space.md). Cells
//! are read from the shared document every frame; every change goes through `Replica::edit` and
//! `Link::changed`, with this device's chosen cell as its caret.
// Known limit: reads the whole table every frame and on every edit; keep a copy by revision if
// tables near ROW_LIMIT feel slow.
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use genmubot_client_core::collab::live::Replica;
use genmubot_client_core::collab::table::{self, Edit, FIELD_LIMIT, Field, ROW_LIMIT, Table};
use genmubot_client_core::collab::yrs::{self, ReadTxn, Transact};
use rune::{
    Align, Color, El, Icon, Key, KeyEvent, ScrollSpec, Side, TextEdit, Tx, col, el, row, text,
};
use rune_kit::{Kit, TextInput};
use serde_json::{Value, json};

use super::super::choice_group::{Choice, ChoiceGroup};
use super::super::{badge, checkbox, icon_button, icon_button_off, icons, menu::Menu, notice};
use crate::composition::whole;
use crate::model::State;
use crate::theme::{FocusHalo, font, tr};

const COL: f32 = 160.0;
/// The row numbers on the left.
const LEAD: f32 = 44.0;
const LINE: f32 = 32.0;
const KEY: &str = "space-grid";

/// The field types, as the file names them and as the menu says them.
const KINDS: [(&str, &str); 9] = [
    ("text", "文本"),
    ("number", "数字"),
    ("select", "单项选择"),
    ("multi", "多项选择"),
    ("date", "日期"),
    ("check", "勾选"),
    ("person", "人员"),
    ("file", "附件"),
    ("link", "关联"),
];

/// Soft enough for a border around someone else's cell, dark ink still reads on each.
const PEERS: [&str; 8] = [
    "#e9a3a3", "#9fc3ea", "#a9d69a", "#f1c082", "#c5aef0", "#f0aecd", "#93d3cd", "#e0cf8f",
];

#[derive(Default)]
pub(crate) struct Grid {
    /// The chosen cell: row id, field id.
    pub(crate) at: Option<(String, String)>,
    /// Typing into the chosen cell.
    typing: Option<TextEdit>,
    pub(crate) menu: Option<Open>,
    /// A name typed in the open menu: a field's, or a new choice's.
    name: TextEdit,
    /// The type a new field gets.
    kind: &'static str,
    sure: bool,
    /// The `space-table` scene shows this table alone in the window.
    #[cfg(any(test, feature = "fixtures"))]
    pub(crate) alone: Option<String>,
    /// The tables the shown one links to, kept open with the server beside it.
    pub(super) linked: Vec<String>,
    /// Files uploaded for an attachment cell of a table not open: the cell, the file name and
    /// since when.
    waiting: Vec<((String, String, String), String, std::time::Instant)>,
    target: Option<String>,
}

impl Grid {
    pub(crate) fn has_active_preedit(&self) -> bool {
        self.name.preedit().is_some()
            || self
                .typing
                .as_ref()
                .is_some_and(|edit| edit.preedit().is_some())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Open {
    Field(String),
    Row(String),
    /// The choices of a select or multi cell.
    Pick {
        row: String,
        field: String,
    },
    NewField,
    Sort,
    Filter,
    /// What a new filter on this field matches.
    FilterValue(String),
    Group,
    Fill(String),
}

static TEXT: Icon = Icon {
    name: "grid-Text",
    view: 24.0,
    body: r#"<path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" d="M5 7V5H19V7M12 5V19M9 19H15"/>"#,
};
static HASH: Icon = Icon {
    name: "grid-Hash",
    view: 24.0,
    body: r#"<path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" d="M4 9H20M4 15H20M10 3L8 21M16 3L14 21"/>"#,
};
static CHOICE: Icon = Icon {
    name: "grid-Choice",
    view: 24.0,
    body: r#"<circle stroke-width="1.8" fill="none" stroke="currentColor" cx="12" cy="12" r="9.5"/><path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" d="M8 10.5L12 14.5L16 10.5"/>"#,
};
static TICKED: Icon = Icon {
    name: "grid-Ticked",
    view: 24.0,
    body: r#"<rect stroke-width="1.8" fill="none" stroke="currentColor" x="3" y="3" width="18" height="18" rx="4"/><path stroke-width="1.8" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" d="M8 12.5L11 15.5L16 9"/>"#,
};

fn glyph(kind: &str) -> &'static Icon {
    match kind {
        "number" => &HASH,
        "select" => &CHOICE,
        "multi" => &icons::LIST_CHECKS,
        "date" => &icons::CALENDAR_DAYS,
        "check" => &TICKED,
        "person" => &icons::USER,
        "file" => &icons::PAPERCLIP,
        "link" => &icons::HYPERLINK,
        _ => &TEXT,
    }
}

fn kind_name(kind: &str) -> String {
    tr(KINDS
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or("文本", |(_, n)| n))
}

/// Typed straight into the cell; the others are picked or ticked.
fn typed_kind(kind: &str) -> bool {
    matches!(kind, "text" | "number" | "date")
}

/// What a cell says, and what typing into it starts from.
fn shown(value: Option<&Value>) -> String {
    table::words(value)
}

/// The words of a list cell, one by one.
fn items(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// Picked from a menu rather than typed.
fn picked_kind(kind: &str) -> bool {
    kind == "select" || table::listed(kind)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `name` in the folder `path` is in: attachments and linked tables sit beside the table.
fn beside_path(path: &str, name: &str) -> String {
    match super::parent(path) {
        "" => name.to_owned(),
        folder => format!("{folder}/{name}"),
    }
}

/// What the pane last listed in the table's folder, the table itself left out.
fn beside(s: &State, path: &str) -> Vec<Value> {
    match s.space.listings.get(super::parent(path)) {
        Some(Ok((items, _))) => items
            .iter()
            .filter(|item| item["path"] != path && item["kind"] != "folder")
            .cloned()
            .collect(),
        _ => Vec::new(),
    }
}

fn target(path: &str, field: &Field) -> Option<String> {
    (field.kind == "link")
        .then(|| field.options.first())
        .flatten()
        .map(|name| beside_path(path, name))
}

/// A linked row by its first field.
fn title(linked: &Table, id: &str) -> Option<String> {
    let row = linked.rows.iter().find(|r| r.id == id)?;
    let said = linked
        .fields
        .first()
        .map(|f| shown(row.cells.get(&f.id)))
        .unwrap_or_default();
    Some(if said.is_empty() {
        tr("未命名")
    } else {
        said
    })
}

/// What a list cell shows, one chip each: linked rows by their titles, files by their names.
fn chips(data: &Rows, field: &Field, value: Option<&Value>) -> Vec<String> {
    let words = items(value);
    match field.kind.as_str() {
        "link" => match data.linked.get(&field.id) {
            Some(linked) => words.iter().filter_map(|id| title(linked, id)).collect(),
            None if words.is_empty() => Vec::new(),
            None => vec!["…".into()],
        },
        "file" => words.iter().map(|w| file_name(w).to_owned()).collect(),
        _ => words,
    }
}

/// A cell as the CSV file says it.
fn said(data: &Rows, field: &Field, value: Option<&Value>) -> String {
    if table::listed(&field.kind) {
        chips(data, field, value).join(", ")
    } else {
        shown(value)
    }
}

/// What typing `words` into a cell of `field` keeps: `Ok(None)` empties it, `Err` is refused
/// (not a number, not a date).
fn typed(field: &Field, words: &str) -> Result<Option<Value>, ()> {
    let words = words.trim();
    if words.is_empty() {
        return Ok(None);
    }
    match field.kind.as_str() {
        "number" => table::cell(field, Value::from(words)).map(Some).ok_or(()),
        "date" => ["%Y-%m-%d", "%Y/%m/%d", "%Y.%m.%d"]
            .iter()
            .find_map(|f| chrono::NaiveDate::parse_from_str(words, f).ok())
            .map(|d| Some(Value::from(d.format("%Y-%m-%d").to_string())))
            .ok_or(()),
        _ => Ok(table::cell(field, Value::from(words))),
    }
}

/// A select cell after `option` was picked (picked again, it empties), or a multi cell with
/// `option` added or taken out.
fn toggled(field: &Field, current: Option<&Value>, option: &str) -> Option<Value> {
    if !table::listed(&field.kind) {
        return (current.and_then(Value::as_str) != Some(option)).then(|| Value::from(option));
    }
    let mut picked: Vec<String> = current
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    match picked.iter().position(|p| p == option) {
        Some(at) => {
            picked.remove(at);
        }
        None => picked.push(option.to_owned()),
    }
    (!picked.is_empty()).then(|| Value::from(picked))
}

/// `field` with one more choice, or `None` when it has that one already.
fn with_option(field: &Field, option: &str) -> Option<Field> {
    let option = option.trim();
    if option.is_empty() || field.options.iter().any(|o| o == option) {
        return None;
    }
    let mut field = field.clone();
    field.options.push(option.to_owned());
    Some(field)
}

/// `field` as `kind`. A field turning into a choice keeps what its cells already say as its
/// choices, so nothing has to be typed again.
fn retyped(field: &Field, kind: &str, table: &Table) -> Field {
    let mut field = field.clone();
    if field.kind != kind && (kind == "link" || field.kind == "link") {
        field.options.clear();
    }
    field.kind = kind.to_owned();
    if matches!(kind, "select" | "multi") && field.options.is_empty() {
        for row in &table.rows {
            let value = row.cells.get(&field.id);
            let words: Vec<String> = match value {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
                other => Some(shown(other))
                    .filter(|s| !s.is_empty())
                    .into_iter()
                    .collect(),
            };
            for word in words {
                if field.options.len() < 50 && !field.options.contains(&word) {
                    field.options.push(word);
                }
            }
        }
    }
    field
}

/// Where a key takes the chosen cell in `rows` × `cols`; `None` for a key that does not move it.
fn moved(
    at: Option<(usize, usize)>,
    key: &Key,
    back: bool,
    rows: usize,
    cols: usize,
) -> Option<(usize, usize)> {
    if !matches!(key, Key::Up | Key::Down | Key::Left | Key::Right | Key::Tab)
        || rows == 0
        || cols == 0
    {
        return None;
    }
    let Some((r, c)) = at else {
        return Some((0, 0));
    };
    Some(match key {
        Key::Up => (r.saturating_sub(1), c),
        Key::Down => ((r + 1).min(rows - 1), c),
        Key::Left => (r, c.saturating_sub(1)),
        Key::Right => (r, (c + 1).min(cols - 1)),
        _ if back && c > 0 => (r, c - 1),
        _ if back && r > 0 => (r - 1, cols - 1),
        _ if back => (r, c),
        _ if c + 1 < cols => (r, c + 1),
        _ if r + 1 < rows => (r + 1, 0),
        _ => (r, c),
    })
}

/// Someone else's colour, the same on every device.
fn peer_color(client: &str) -> Color {
    // FNV-1a: stable across runs, unlike the std hasher.
    let hash = crate::fnv1a_64(client.as_bytes());
    crate::theme::parse(PEERS[(hash % PEERS.len() as u64) as usize]).unwrap_or(Color::BLACK)
}

const GRID_CACHE_CAP: usize = 32;

struct CachedGrid {
    guid: std::sync::Arc<str>,
    snapshot: yrs::Snapshot,
    table: Rc<Table>,
    lines: Rc<Vec<Line>>,
}

thread_local! {
    static GRID_CACHE: RefCell<Vec<CachedGrid>> = const { RefCell::new(Vec::new()) };
}

pub(in crate::view) fn clear_cache() {
    GRID_CACHE.with(|cache| cache.borrow_mut().clear());
}

fn read_replica(replica: &Replica) -> (Rc<Table>, Rc<Vec<Line>>) {
    let guid = replica.doc.guid();
    let snapshot = replica.doc.transact().snapshot();
    GRID_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        let previous = entries.iter_mut().find(|entry| entry.guid == guid);
        if let Some(entry) = &previous
            && entry.snapshot == snapshot
        {
            return (Rc::clone(&entry.table), Rc::clone(&entry.lines));
        }
        let table = Rc::new(table::read(&replica.doc));
        let built = Rc::new(lines(&table));
        let updated = CachedGrid {
            guid,
            snapshot,
            table: Rc::clone(&table),
            lines: Rc::clone(&built),
        };
        if let Some(entry) = previous {
            *entry = updated;
        } else {
            if entries.len() >= GRID_CACHE_CAP {
                entries.remove(0);
            }
            entries.push(updated);
        }
        (table, built)
    })
}

/// The table as it is here, and whether this device may change it.
fn read(s: &State, path: &str) -> Option<(Rc<Table>, bool)> {
    let link = super::document(s, path)?;
    let shared = link.shared.lock().unwrap();
    let replica = shared.replica.as_ref()?;
    Some((read_replica(replica).0, replica.writable && !shared.gone))
}

fn caret(g: &Grid) -> Value {
    g.at.as_ref().map_or(
        Value::Null,
        |(row, field)| json!({"row": row, "field": field}),
    )
}

/// Makes `edits` here, sends them, and this caret with them.
fn change(s: &State, path: &str, edits: &[Edit]) {
    if read(s, path).is_some_and(|(_, writable)| writable) {
        write(s, path, edits);
    }
}

/// [`change`] with what was typed while the table still took it: kept, sent or not.
fn write(s: &State, path: &str, edits: &[Edit]) {
    let Some(link) = super::document(s, path) else {
        return;
    };
    match link.shared.lock().unwrap().replica.as_mut() {
        Some(replica) => replica.edit(edits),
        None => return,
    }
    link.changed(Some(caret(&s.grid)));
}

/// Chooses a cell (or none), keeping what was typed into the last one.
fn choose(s: &mut State, path: &str, at: Option<(String, String)>) -> bool {
    if s.grid.at == at {
        return true;
    }
    if !commit(s, path) {
        return false;
    }
    s.grid.at = at;
    if let Some(link) = super::document(s, path) {
        link.changed(Some(caret(&s.grid)));
    }
    true
}

/// Keeps what was typed into the chosen cell. `false` when the cell refuses it.
fn commit(s: &mut State, path: &str) -> bool {
    let kept = keep(s, path);
    // While the table is being opened again, it waits for it.
    if kept && read(s, path).is_some() {
        s.grid.typing = None;
    } else if let Some(edit) = &mut s.grid.typing {
        edit.focused = true;
        return false;
    }
    kept
}

/// Writes what is typed into the chosen cell and into an open field menu, a word still being
/// composed as it stands, leaving both as they are. `false` when the cell refuses it.
pub(super) fn keep(s: &State, path: &str) -> bool {
    if let Some(Open::Field(id)) = &s.grid.menu {
        rename(s, path, id);
    }
    let (Some(edit), Some((row, field))) = (&s.grid.typing, s.grid.at.clone()) else {
        return true;
    };
    let Some((table, spec)) = field_of(s, path, &field) else {
        return true;
    };
    let Ok(value) = typed(&spec, &whole(edit)) else {
        return false;
    };
    let old = table
        .rows
        .iter()
        .find(|r| r.id == row)
        .and_then(|r| r.cells.get(&field));
    if old != value.as_ref() {
        write(s, path, &[Edit::Cell { row, field, value }]);
    }
    true
}

/// Another table opens, or the card closes: what is typed here is kept here. The next table may
/// name its rows and fields alike.
// Known limit: words the cell refuses go.
pub(super) fn leave(s: &mut State, path: &str) {
    keep(s, path);
    close(s);
    (s.grid.typing, s.grid.at) = (None, None);
}

/// Return on the chosen cell: type into it, open its choices, or tick it. `seed` is a first
/// key typed over what the cell said.
fn start(s: &mut State, path: &str, seed: Option<&str>) {
    let (Some((row, field)), Some((table, true))) = (s.grid.at.clone(), read(s, path)) else {
        return;
    };
    let Some(spec) = table.fields.iter().find(|f| f.id == field) else {
        return;
    };
    let value = table
        .rows
        .iter()
        .find(|r| r.id == row)
        .and_then(|r| r.cells.get(&field));
    match spec.kind.as_str() {
        "check" if seed.is_none() => {
            let value = (value != Some(&Value::Bool(true))).then_some(Value::Bool(true));
            change(s, path, &[Edit::Cell { row, field, value }]);
        }
        kind if picked_kind(kind) && seed.is_none() => {
            s.grid.name = TextEdit::new("");
            s.grid.menu = Some(Open::Pick { row, field });
        }
        kind if typed_kind(kind) => {
            let mut edit = TextEdit::new(seed.map_or_else(|| shown(value), str::to_owned));
            let end = edit.text.len();
            if seed.is_some() {
                edit.set_caret(end);
            } else {
                edit.set_selection(0, end);
            }
            edit.focused = true;
            s.grid.typing = Some(edit);
        }
        _ => {}
    }
}

fn row_key(row: &str) -> String {
    format!("grid-row-{row}")
}

fn cell_key(row: &str, field: &str) -> String {
    format!("grid-cell-{row}-{field}")
}

fn keys(s: &mut State, path: &str, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.grid.typing.as_ref().is_some_and(|e| e.focused) || s.grid.menu.is_some() {
        return false;
    }
    let Some((table, writable)) = read(s, path) else {
        return false;
    };
    if table.view.board {
        return false;
    }
    let order = order(&table);
    let at = s.grid.at.as_ref().and_then(|(row, field)| {
        Some((
            order.iter().position(|&i| table.rows[i].id == *row)?,
            table.fields.iter().position(|f| f.id == *field)?,
        ))
    });
    let back = event.mods.shift;
    if let Some((r, c)) = moved(at, &event.key, back, order.len(), table.fields.len()) {
        let (row, field) = (table.rows[order[r]].id.clone(), table.fields[c].id.clone());
        let key = format!("{}/{}", row_key(&row), cell_key(&row, &field));
        if choose(s, path, Some((row, field))) {
            tx.scroll_into_view(key);
        }
        return true;
    }
    let Some((r, c)) = at else {
        return false;
    };
    let (row, field) = (table.rows[order[r]].id.clone(), &table.fields[c]);
    match &event.key {
        Key::Enter if writable => start(s, path, None),
        Key::Escape => {
            choose(s, path, None);
        }
        Key::Backspace | Key::Delete if writable => {
            let field = field.id.clone();
            change(
                s,
                path,
                &[Edit::Cell {
                    row,
                    field,
                    value: None,
                }],
            );
        }
        Key::Text(words)
            if writable
                && typed_kind(&field.kind)
                && !event.mods.cmd
                && !event.mods.ctrl
                && !words.trim().is_empty() =>
        {
            start(s, path, Some(words))
        }
        _ => return false,
    }
    true
}

/// The rows as the view lays them out: a heading for each group, then its rows (an index into
/// `table.rows` and the number it shows).
#[derive(Clone, Debug, PartialEq)]
enum Line {
    Group(String, usize),
    Row(usize, usize),
}

fn lines(table: &Table) -> Vec<Line> {
    let shown = table::shown(table);
    let groups = if table.view.group.is_some() {
        table::groups(table, &shown)
    } else {
        vec![(String::new(), shown)]
    };
    let grouped = table.view.group.is_some();
    let mut lines = Vec::new();
    let mut n = 0;
    for (name, rows) in groups.into_iter().filter(|(_, rows)| !rows.is_empty()) {
        if grouped {
            lines.push(Line::Group(name, rows.len()));
        }
        for i in rows {
            n += 1;
            lines.push(Line::Row(i, n));
        }
    }
    lines
}

/// The rows in the order they show.
fn order(table: &Table) -> Vec<usize> {
    lines(table)
        .into_iter()
        .filter_map(|line| match line {
            Line::Row(i, _) => Some(i),
            Line::Group(..) => None,
        })
        .collect()
}

/// What a new row starts with so it stays in sight: what the filters ask for, and the board
/// column it was added in.
fn fresh(table: &Table, also: Option<(&str, &str)>) -> serde_json::Map<String, Value> {
    let wanted = table
        .view
        .filters
        .iter()
        .map(|f| (f.field.as_str(), f.value.as_str()))
        .chain(also);
    let mut cells = serde_json::Map::new();
    for (id, value) in wanted {
        let Some(field) = table.fields.iter().find(|f| f.id == id) else {
            continue;
        };
        let value = match field.kind.as_str() {
            "check" => Value::Bool(value == "true"),
            // Two filters on one list field each ask for theirs: the row has both.
            kind if table::listed(kind) => {
                let mut all = cells
                    .get(id)
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !all.iter().any(|v| v == value) {
                    all.push(value.into());
                }
                Value::Array(all)
            }
            _ => Value::from(value),
        };
        if let Some(value) = table::cell(field, value) {
            cells.insert(id.to_owned(), value);
        }
    }
    cells
}

/// What the rows need while they are built, apart from the window's state.
struct Rows {
    path: String,
    table: Rc<Table>,
    writable: bool,
    /// Everyone else on a cell: (row, field) → (name, colour).
    peers: HashMap<(String, String), Vec<(String, Color)>>,
    linked: HashMap<String, Rc<Table>>,
    /// Everyone else here, by name.
    people: Vec<String>,
    lines: Rc<Vec<Line>>,
    kit: Kit,
}

/// Keeps the tables the shown one links to open with the server while it is shown, so their
/// rows read by name. Runs every frame from `space::poll`.
pub(crate) fn keep_links(s: &mut State) {
    if s.fixture || !s.ready || s.backend_session.is_none() {
        return;
    }
    let shown = s.space.live.clone();
    let mut wanted: Vec<String> = shown
        .as_deref()
        .and_then(|path| {
            let (table, _) = read(s, path)?;
            Some(
                table
                    .fields
                    .iter()
                    .filter_map(|f| target(path, f))
                    .filter(|t| *t != path)
                    .collect(),
            )
        })
        .unwrap_or_default();
    // A table an attachment is going up for stays open, left or not, until the file is in.
    let going = s
        .space
        .pending
        .iter()
        .filter_map(|request| match &request.op {
            super::Op::Upload {
                cell: Some((path, ..)),
                ..
            } => Some(path.clone()),
            _ => None,
        });
    // Known limit: a table gone meanwhile is let go of after a minute, not told apart.
    s.grid
        .waiting
        .retain(|(.., since)| since.elapsed() < std::time::Duration::from_secs(60));
    let waiting = s.grid.waiting.iter().map(|((path, ..), ..)| path.clone());
    for path in going.chain(waiting).collect::<Vec<_>>() {
        if !wanted.contains(&path) && shown.as_ref() != Some(&path) {
            wanted.push(path);
        }
    }
    for old in std::mem::take(&mut s.grid.linked) {
        if !wanted.contains(&old) && shown.as_ref() != Some(&old) {
            super::close(s, &old);
        }
    }
    for path in &wanted {
        super::open(s, path);
    }
    s.grid.linked = wanted;
    attach_waiting(s);
}

/// The files waiting for a table go in once it is open.
fn attach_waiting(s: &mut State) {
    for (cell, name, since) in std::mem::take(&mut s.grid.waiting) {
        if !attach(s, cell.clone(), &name) {
            s.grid.waiting.push((cell, name, since));
        }
    }
}

/// After an upload the attachment cell it was for takes the file.
pub(crate) fn uploaded(s: &mut State, cell: (String, String, String), item: &Value) {
    if let Some(name) = item["name"].as_str()
        && !attach(s, cell.clone(), name)
    {
        let since = std::time::Instant::now();
        s.grid.waiting.push((cell, name.to_owned(), since));
    }
}

/// The cell takes the file `name`; false while its table is not open yet. A field turned into
/// another kind meanwhile takes nothing.
fn attach(s: &mut State, (path, row, field): (String, String, String), name: &str) -> bool {
    let Some((table, spec)) = field_of(s, &path, &field) else {
        return false;
    };
    if spec.kind != "file" {
        return true;
    }
    let current = table
        .rows
        .iter()
        .find(|r| r.id == row)
        .and_then(|r| r.cells.get(&field));
    if !items(current).iter().any(|w| w == name) {
        let value = toggled(&spec, current, name);
        change(s, &path, &[Edit::Cell { row, field, value }]);
    }
    true
}

/// Opens an attachment as the pane opens that file.
fn open_file(s: &mut State, path: &str, name: &str) {
    let at = beside_path(path, name);
    let item = beside(s, path)
        .into_iter()
        .find(|item| item["path"] == at)
        .unwrap_or_else(|| json!({"path": at, "name": file_name(name), "kind": "file"}));
    if commit(s, path) {
        super::press(s, &item);
    }
}

/// Changes the view everyone sees.
fn set_view(s: &mut State, path: &str, f: impl FnOnce(&mut table::View, &Table)) {
    let Some((table, true)) = read(s, path) else {
        return;
    };
    let mut view = table.view.clone();
    f(&mut view, &table);
    if view != table.view {
        change(s, path, &[Edit::View(view)]);
    }
}

/// The export key uses the same snapshot and linked rows as the visible grid.
pub(crate) fn view(s: &State, k: &Kit, path: &str, size: f32) -> (El, Option<El>) {
    let Some(link) = super::document(s, path) else {
        return (crate::view::loading(k), None);
    };
    let (table, built_lines, writable, peers, people, error) = {
        let shared = link.shared.lock().unwrap();
        let error = match shared.gone {
            true => Some(tr("这份资料已被删除")),
            false => shared.error.clone(),
        };
        let Some(replica) = shared.replica.as_ref() else {
            return (
                match error {
                    Some(error) => col().w_full().child(notice::danger(k, error)),
                    None => crate::view::loading(k),
                },
                None,
            );
        };
        let mut peers: HashMap<(String, String), Vec<(String, Color)>> = HashMap::new();
        for (client, peer) in &replica.peers {
            if let (Some(row), Some(field)) =
                (peer.cursor["row"].as_str(), peer.cursor["field"].as_str())
            {
                peers
                    .entry((row.to_owned(), field.to_owned()))
                    .or_default()
                    .push((peer.name.clone(), peer_color(client)));
            }
        }
        let people = replica.peers.values().map(|p| p.name.clone()).collect();
        let (table, built_lines) = read_replica(replica);
        (
            table,
            built_lines,
            replica.writable && !shared.gone,
            peers,
            people,
            error,
        )
    };
    let width = LEAD + (COL + 1.0) * table.fields.len() as f32 + if writable { 40.0 } else { 0.0 };
    let linked = table
        .fields
        .iter()
        .filter_map(|f| {
            let at = target(path, f)?;
            let linked = if at == path {
                Rc::clone(&table)
            } else {
                read(s, &at)?.0
            };
            Some((f.id.clone(), linked))
        })
        .collect();
    let data = Rc::new(Rows {
        path: path.to_owned(),
        lines: built_lines,
        table,
        writable,
        peers,
        people,
        linked,
        kit: k.clone(),
    });
    let mut header = row()
        .key("grid-head")
        .w(width)
        .h(LINE)
        .fill(crate::theme::cover_fill(s, k))
        .child(el().w(LEAD).h_full())
        .sticky_top(0.0);
    for field in &data.table.fields {
        header = header.child(head(s, k, &data, field));
    }
    if writable {
        let full = data.table.fields.len() >= FIELD_LIMIT;
        header = header.child(row().w(40.0).h_full().center().child(icon_button_off(
            "grid-add-field",
            tr("添加字段"),
            &icons::PLUS,
            28.0,
            k,
            full,
            |s: &mut State| {
                s.grid.name = TextEdit::new("");
                s.grid.kind = "text";
                s.grid.target = None;
                s.grid.menu = Some(Open::NewField);
            },
        )));
    }
    let (count, keyed, built) = (data.lines.len(), data.clone(), data.clone());
    let body = col()
        .key("grid-scroll")
        .w_full()
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_xy()
        .scroll_margin(LINE + 4.0)
        .child(header)
        .child(crate::theme::hairline(k).w(width))
        .child(
            crate::view::virtual_column()
                .key("grid-rows")
                .w(width)
                .virtual_rows(
                    count,
                    LINE + 1.0,
                    move |_: &State, i| {
                        Cow::Owned(match &keyed.lines[i] {
                            Line::Row(r, _) => row_key(&keyed.table.rows[*r].id),
                            Line::Group(name, _) => format!("grid-group-{name}"),
                        })
                    },
                    move |s: &State, i| match &built.lines[i] {
                        Line::Row(r, n) => line(s, &built, *r, *n),
                        Line::Group(name, count) => heading(&built, name, *count),
                    },
                ),
        );
    let body = crate::view::parts::bare_scrollbars_xy(k, body);
    let mut add_row = None;
    if writable && !data.table.view.board {
        let path = path.to_owned();
        let first = data.table.fields.first().map(|f| f.id.clone());
        let cells = fresh(&data.table, None);
        add_row = Some(add_line(
            k,
            "grid-add-row".into(),
            data.table.rows.len() >= ROW_LIMIT,
            move |s: &mut State| {
                let id = table::new_id('r');
                let edit = Edit::AddRow {
                    id: id.clone(),
                    cells: cells.clone(),
                };
                if !commit(s, &path) {
                    return;
                }
                s.grid.at = first.clone().map(|f| (id, f));
                change(s, &path, &[edit]);
            },
        ));
    }
    let mut grid = col()
        .key(KEY)
        .role("grid")
        .label(tr("表格"))
        .focusable(true)
        .no_focus_ring()
        .w_full()
        .h_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(4.0);
    let keyed = path.to_owned();
    grid =
        grid.on_key(move |s: &mut State, event: &KeyEvent, tx: &mut Tx| keys(s, &keyed, event, tx));
    if let Some(error) = error {
        grid = grid.child(notice::danger(k, error));
    }
    if !writable {
        grid = grid.child(row().child(badge::badge(tr("只读"), badge::Tone::Plain, k)));
    }
    grid = grid.child(toolbar(s, k, &data));
    grid = if data.table.view.board {
        grid.child(board(k, &data))
    } else {
        grid.child(body).children(add_row)
    };
    if let Some(menu) = overlay(s, k, &data) {
        grid = grid.child(menu);
    }
    let download = icon_button(
        "grid-csv",
        tr("下载为 CSV"),
        &icons::DOWNLOAD,
        size,
        k,
        |_| {},
    )
    .on_press(save_csv(data))
    .help(tr("下载为 CSV"));
    (grid, Some(download))
}

fn divider(k: &Kit) -> El {
    el().w(1.0).h_full().fill(crate::theme::separator(k))
}

fn head(s: &State, k: &Kit, data: &Rows, field: &Field) -> El {
    let key = format!("grid-field-{}", field.id);
    let open = s.grid.menu == Some(Open::Field(field.id.clone()));
    let mut cell = row()
        .key(key)
        .role("columnheader")
        .label(field.name.clone())
        .w(COL)
        .h_full()
        .gap(6.0)
        .px(10.0)
        .center_y()
        .child(
            rune::icon(glyph(&field.kind), 14.0)
                .color(k.c.icon_base)
                .a11y_hidden(),
        )
        .child(
            text(field.name.clone())
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                .grow(1.0)
                .min_w(0.0),
        );
    if data.writable {
        let (id, name) = (field.id.clone(), field.name.clone());
        cell = crate::view::list_row::boxed(k, cell.focusable(true).expanded(open)).on_press(
            move |s: &mut State| {
                s.grid.name = TextEdit::new(&name);
                s.grid.sure = false;
                s.grid.menu = Some(Open::Field(id.clone()));
            },
        );
    }
    row().h_full().child(divider(k)).child(cell)
}

/// A group's heading in the grid: what its rows say, and how many there are.
fn heading(data: &Rows, name: &str, count: usize) -> El {
    let k = &data.kit;
    col()
        .w_full()
        .child(
            row()
                .w_full()
                .h(LINE)
                .gap(8.0)
                .px(12.0)
                .center_y()
                .fill(crate::theme::tint(k))
                .child(group_title(data, name))
                .child(
                    text(count.to_string())
                        .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                        .color(k.c.text_weak),
                ),
        )
        .child(crate::theme::hairline(k))
}

fn line(s: &State, data: &Rows, i: usize, n: usize) -> El {
    let k = &data.kit;
    let r = &data.table.rows[i];
    let mut lead = row()
        .key(format!("grid-lead-{}", r.id))
        .w(LEAD)
        .h_full()
        .center()
        .child(
            text(n.to_string())
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_weak),
        );
    if data.writable {
        let id = r.id.clone();
        lead = crate::view::list_row::boxed(
            k,
            lead.role("button").label(tr("行菜单")).focusable(true),
        )
        .on_press(move |s: &mut State| s.grid.menu = Some(Open::Row(id.clone())));
    }
    let mut cells = row().w_full().h(LINE).child(lead);
    for field in &data.table.fields {
        cells = cells.child(divider(k)).child(cell(s, data, &r.id, field));
    }
    col().w_full().child(cells).child(crate::theme::hairline(k))
}

fn cell(s: &State, data: &Rows, entryid: &str, field: &Field) -> El {
    let k = &data.kit;
    let value = data
        .table
        .rows
        .iter()
        .find(|r| r.id == entryid)
        .and_then(|r| r.cells.get(&field.id));
    let here = s
        .grid
        .at
        .as_ref()
        .is_some_and(|(r, f)| r == entryid && *f == field.id);
    let key = cell_key(entryid, &field.id);
    let others = data.peers.get(&(entryid.to_owned(), field.id.clone()));
    let (path, entryid, field_id) = (data.path.clone(), entryid.to_owned(), field.id.clone());
    if let Some(edit) = s.grid.typing.as_ref().filter(|_| here) {
        let invalid = typed(field, &edit.text).is_err();
        let ink = if invalid {
            crate::theme::danger(k)
        } else {
            crate::theme::accent_line(k, k.c.bg_accent)
        };
        let (keep, tab) = (path.clone(), path.clone());
        let input = TextInput::new(edit)
            .label(field.name.clone())
            .width(None)
            .height(LINE)
            .invalid(invalid)
            .plain()
            .on_edit(|s: &mut State| s.grid.typing.get_or_insert_with(|| TextEdit::new("")))
            .on_key(
                move |s: &mut State, event: &KeyEvent, tx: &mut Tx| match event.key {
                    Key::Enter => {
                        commit(s, &keep);
                        true
                    }
                    Key::Escape => {
                        s.grid.typing = None;
                        true
                    }
                    Key::Tab => {
                        if commit(s, &tab) {
                            keys(s, &tab, event, tx);
                        }
                        true
                    }
                    _ => false,
                },
            )
            .build(k);
        return row()
            .key(key)
            .w(COL)
            .h_full()
            .px(4.0)
            .center_y()
            .fill(crate::theme::face_fill(k))
            .outline(1.5, -1.5, ink)
            // Its own key: back to a plain cell, this path is gone and focus returns to the grid.
            .child(
                input
                    .key("grid-typing")
                    .grow(1.0)
                    .min_w(0.0)
                    .focus_return(KEY),
            );
    }
    let face = font(k, 13.0, 400.0);
    let content = match field.kind.as_str() {
        "check" => {
            let on = value == Some(&Value::Bool(true));
            let mark = row().child(checkbox::mark(k, on));
            if data.writable {
                let (path, row, f) = (path.clone(), entryid.clone(), field_id.clone());
                mark.role("checkbox")
                    .checked(on)
                    .label(field.name.clone())
                    .on_press(move |s: &mut State| {
                        if !choose(s, &path, Some((row.clone(), f.clone()))) {
                            return;
                        }
                        let value = (!on).then_some(Value::Bool(true));
                        let (row, field) = (row.clone(), f.clone());
                        change(s, &path, &[Edit::Cell { row, field, value }]);
                    })
            } else {
                mark.role("checkbox").checked(on).label(field.name.clone())
            }
        }
        kind if picked_kind(kind) => {
            let mut tags = row()
                .gap(4.0)
                .min_w(0.0)
                .clip_rounded(crate::theme::radius::XS);
            let names = if kind == "select" {
                items(value)
            } else {
                chips(data, field, value)
            };
            for (word, at) in names.into_iter().zip(items(value)) {
                let tag = if matches!(kind, "select" | "multi") {
                    option_tag(k, field, &word)
                } else if kind == "file" {
                    let path = path.clone();
                    badge::badge(word.clone(), badge::Tone::Plain, k)
                        .role("link")
                        .label(word)
                        .on_press(move |s: &mut State| open_file(s, &path, &at))
                } else {
                    text(word)
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .max_lines(1)
                };
                tags = tags.child(tag);
            }
            tags
        }
        "number" => text(shown(value))
            .font(crate::theme::tnum(face))
            .color(k.c.text_base)
            .max_lines(1),
        _ => text(shown(value))
            .font(face)
            .color(k.c.text_base)
            .max_lines(1),
    };
    let (pick, open) = (
        path.clone(),
        (path.clone(), entryid.clone(), field_id.clone()),
    );
    let content = if others.is_some() {
        content.min_w(0.0).shrink()
    } else {
        content.grow(1.0).min_w(0.0)
    };
    let mut cell = row()
        .key(key)
        .role("gridcell")
        .label(said(data, field, value))
        .w(COL)
        .h_full()
        .px(10.0)
        .gap(6.0)
        .center_y()
        .child(content)
        .on_press(move |s: &mut State| {
            choose(s, &pick, Some((entryid.clone(), field_id.clone())));
        })
        .on_double_press(move |s: &mut State| {
            let (path, row, field) = &open;
            if choose(s, path, Some((row.clone(), field.clone()))) {
                start(s, path, None);
            }
        });
    if let Some(others) = others {
        let mut tags = row().gap(2.0).center_y();
        for (name, color) in others {
            cell = cell.outline(1.5, -1.5, *color);
            tags = tags.child(
                text(name.clone())
                    .font(font(k, 12.0, 500.0))
                    .color(
                        crate::theme::parse(crate::theme::palette::GRAPHITE_900)
                            .unwrap_or(Color::BLACK),
                    )
                    .max_lines(1)
                    .px(4.0)
                    .radius(crate::theme::radius::XS)
                    .fill(*color),
            );
        }
        cell = cell.child(tags.a11y_hidden());
    }
    if here {
        cell = cell.outline(1.5, -1.5, crate::theme::accent_line(k, k.c.bg_accent));
    }
    cell
}

fn close(s: &mut State) {
    s.grid.menu = None;
    s.grid.sure = false;
}

fn field_of(s: &State, path: &str, id: &str) -> Option<(Rc<Table>, Field)> {
    let (table, _) = read(s, path)?;
    let field = table.fields.iter().find(|f| f.id == id)?.clone();
    Some((table, field))
}

/// The field menu's name, kept when the menu closes.
fn rename(s: &State, path: &str, id: &str) {
    let name = whole(&s.grid.name).trim().to_owned();
    if let Some((_, mut field)) = field_of(s, path, id)
        && !name.is_empty()
        && name != field.name
    {
        field.name = name;
        write(s, path, &[Edit::PutField(field)]);
    }
}

fn dismiss(s: &mut State, path: &str) {
    if let Some(Open::Field(id)) = s.grid.menu.clone() {
        rename(s, path, &id);
    }
    close(s);
}

/// A name field in a menu, 2pt in from the menu's padding so its focus ring shows.
fn name_input(
    s: &State,
    k: &Kit,
    key: &str,
    label: String,
    submit: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    row().w_full().px(2.0).child(
        crate::theme::well_state(
            k,
            TextInput::new(&s.grid.name)
                .label(label.clone())
                .placeholder(label)
                .width(None)
                .height(28.0)
                .on_edit(|s: &mut State| &mut s.grid.name)
                .on_submit(submit)
                .plain()
                .build(k),
            crate::theme::Field::new(s.grid.name.focused),
        )
        .key(key)
        .grow(1.0)
        .w(0.0)
        .min_w(0.0),
    )
}

fn field_menu(s: &State, k: &Kit, path: &str, field: &Field) -> Menu {
    let id = field.id.clone();
    let (done, path) = ((path.to_owned(), id.clone()), path.to_owned());
    let mut menu = Menu::new(220.0).raw(
        name_input(s, k, "grid-field-name", tr("列名称"), move |s, _| {
            rename(s, &done.0, &done.1);
            close(s);
        }),
        200.0,
        28.0,
    );
    menu = menu.sep();
    for (kind, label) in KINDS {
        let (path, id) = (path.clone(), id.clone());
        menu = menu
            .item(format!("grid-kind-{kind}"), tr(label), move |s| {
                if let Some((table, field)) = field_of(s, &path, &id) {
                    let mut field = retyped(&field, kind, &table);
                    let name = s.grid.name.text.trim();
                    if !name.is_empty() {
                        field.name = name.to_owned();
                    }
                    change(s, &path, &[Edit::PutField(field)]);
                }
                if kind != "link" {
                    close(s);
                }
            })
            .icon(glyph(kind))
            .checked(field.kind == kind);
    }
    if field.kind == "link" {
        menu = targets(s, menu.sep(), &path, &id);
    }
    menu = menu.sep();
    if path.starts_with("mine/") && !matches!(field.kind.as_str(), "file" | "link") {
        let (path, id) = (path.clone(), id.clone());
        menu = menu
            .item("grid-field-fill", tr("让 Bot 填这一列"), move |s| {
                rename(s, &path, &id);
                s.grid.name = TextEdit::new("");
                s.grid.menu = Some(Open::Fill(id.clone()));
            })
            .icon(&super::super::panels::icons::BOT);
    }
    (if s.grid.sure {
        menu.item("grid-field-sure", tr("确认删除"), move |s| {
            if s.grid.at.as_ref().is_some_and(|(_, f)| *f == id) {
                s.grid.at = None;
                s.grid.typing = None;
            }
            change(s, &path, &[Edit::DeleteField(id.clone())]);
            close(s);
        })
    } else {
        menu.item("grid-field-delete", tr("删除这一列"), |s| {
            s.grid.sure = true
        })
    })
    .icon(&icons::TRASH_2)
    .danger()
}

fn fill_menu(s: &State, k: &Kit, path: &str, field: &Field) -> Menu {
    let mut menu = Menu::new(240.0).raw(
        name_input(
            s,
            k,
            "grid-fill-how",
            tr("怎么填，比如：一句话总结这一行"),
            |_, _| {},
        ),
        220.0,
        28.0,
    );
    menu = menu.sep();
    let bots = own_bots(s);
    if bots.is_empty() {
        return menu
            .item("grid-fill-none", tr("还没有 Bot"), |_| {})
            .disabled(true);
    }
    for (bot, name) in bots {
        let (path, column) = (path.to_owned(), field.name.clone());
        menu = menu
            .item(format!("grid-fill-{bot}"), genmubot_client_core::i18n::t("交给 {0}", &[&name]), move |s| {
                let how = s.grid.name.text.trim().to_owned();
                let how = if how.is_empty() { tr("按这一列的名字填") } else { how };
                let named = path.strip_prefix("mine/").unwrap_or(&path);
                let prompt = genmubot_client_core::i18n::t(
                    "表格「{0}」的「{1}」这一列由你来填：{2}\n只填这一列里还空着的格子，用 table_edit 写回，别的列不要动。没有空格子就什么也不做。",
                    &[named, &column, &how],
                );
                let title: String = genmubot_client_core::i18n::t("填「{0}」", &[&column]).chars().take(30).collect();
                let body = serde_json::json!({
                    "name": title, "watch": path, "prompt": prompt, "quiet": true, "now": true,
                });
                let op = super::Op::Watch { bot: bot.clone(), body };
                if let Some(action) = s.space.queue_with_handoff(op, Some(name.clone())) {
                    s.dispatch(action);
                    close(s);
                }
            })
            .disabled(s.space.session.is_none())
            .icon(&super::super::panels::icons::BOT);
    }
    menu
}

fn entrymenu(path: &str, id: &str) -> Menu {
    let (path, id) = (path.to_owned(), id.to_owned());
    Menu::new(200.0)
        .item("grid-row-delete", tr("删除"), move |s| {
            if s.grid.at.as_ref().is_some_and(|(r, _)| *r == id) {
                s.grid.at = None;
                s.grid.typing = None;
            }
            change(s, &path, &[Edit::DeleteRow(id.clone())]);
            close(s);
        })
        .icon(&icons::TRASH_2)
        .danger()
}

fn targets(s: &State, mut menu: Menu, path: &str, id: &str) -> Menu {
    let chosen = read(s, path)
        .and_then(|(t, _)| t.fields.iter().find(|f| f.id == id).cloned())
        .and_then(|f| f.options.first().cloned());
    let tables: Vec<String> = beside(s, path)
        .iter()
        .filter(|item| item["kind"] == "table")
        .filter_map(|item| item["name"].as_str().map(str::to_owned))
        .collect();
    if tables.is_empty() {
        return menu
            .item("grid-target-none", tr("这个文件夹里没有别的表格"), |_| {})
            .disabled(true);
    }
    for (i, name) in tables.into_iter().enumerate() {
        let (path, id, on) = (
            path.to_owned(),
            id.to_owned(),
            chosen.as_ref() == Some(&name),
        );
        menu = menu
            .item(format!("grid-target-{i}"), name.clone(), move |s| {
                if let Some((table, mut field)) = field_of(s, &path, &id)
                    && field.options != [name.clone()]
                {
                    field.options = vec![name.clone()];
                    // Row ids are the old table's: they mean nothing in the new one.
                    let mut edits = vec![Edit::PutField(field)];
                    edits.extend(table.rows.iter().filter(|r| r.cells.contains_key(&id)).map(
                        |r| Edit::Cell {
                            row: r.id.clone(),
                            field: id.clone(),
                            value: None,
                        },
                    ));
                    change(s, &path, &edits);
                }
                close(s);
            })
            .icon(&icons::GRID2_X2)
            .checked(on);
    }
    menu
}

/// Your own Bots, as (id, name).
fn own_bots(s: &State) -> Vec<(String, String)> {
    s.bots
        .iter()
        .filter(|b| super::page::is_personal_reader(b))
        .filter_map(|b| Some((b["id"].as_str()?.to_owned(), b["name"].as_str()?.to_owned())))
        .collect()
}

/// How much of each cell a handed-over row shows.
const PREVIEW: usize = 500;

fn hand_over(s: &mut State, path: &str, row: &str, before: &[String], after: Option<&Value>) {
    let Some((table, _)) = read(s, path) else {
        return;
    };
    let Some(entry) = table.rows.iter().find(|r| r.id == row) else {
        return;
    };
    let (company, named) = match path.strip_prefix("company/") {
        Some(rest) => (true, rest),
        None => (false, path.strip_prefix("mine/").unwrap_or(path)),
    };
    // A name is a Bot's only when it is no one else's: not two Bots', not someone's here.
    let people: Vec<String> = super::document(s, path)
        .and_then(|link| {
            let shared = link.shared.lock().unwrap();
            Some(
                shared
                    .replica
                    .as_ref()?
                    .peers
                    .values()
                    .map(|p| p.name.clone())
                    .collect(),
            )
        })
        .filter(|_| !path.starts_with("mine/"))
        .unwrap_or_default();
    let bots = own_bots(s);
    for (bot, name) in bots.clone() {
        if before.contains(&name)
            || !items(after).contains(&name)
            || bots.iter().filter(|(_, other)| *other == name).count() > 1
            || people.contains(&name)
        {
            continue;
        }
        let mut text = if company {
            genmubot_client_core::i18n::t(
                "公司空间里的表格「{0}」有一行交给了你（用 space_read、table_edit 时带 scope: \"company\"）：",
                &[named],
            )
        } else {
            genmubot_client_core::i18n::t("资料空间里的表格「{0}」有一行交给了你：", &[named])
        };
        // Rows may read alike: the id is what table_edit writes back to.
        text.push_str(&format!(
            "\n- {}",
            genmubot_client_core::i18n::t("这一行的 id：{0}", &[row])
        ));
        // A preview: a message takes 32 KB at most, a row may hold far more.
        let (start, mut cut) = (text.len(), false);
        for field in &table.fields {
            if text.len() - start > 8 * PREVIEW {
                cut = true;
                break;
            }
            if let Some(value) = entry.cells.get(&field.id) {
                let whole = shown(Some(value));
                let value: String = whole.chars().take(PREVIEW).collect();
                cut |= value.len() < whole.len();
                text.push_str(&format!("\n- {}：{value}", field.name));
            }
        }
        if cut {
            text.push_str("\n- ");
            text.push_str(&tr("（没写全，用 space_read 读这一行）"));
        }
        text.push_str("\n\n");
        text.push_str(&tr(
            "做完把结果写回这一行（用 table_edit），比如改状态、填结果。人员里的其他人仍然负责这一行，有不清楚的先问他们。",
        ));
        let op = super::Op::Tell { bot, text };
        if let Some(action) = s.space.queue_with_handoff(op, Some(name)) {
            s.dispatch(action);
        }
    }
}

/// What a picked cell may hold, as (value, label): a choice field's choices; the Bots (in
/// My files) or the people here (in Company space) and every name the column has; the files beside
/// the table; the linked table's rows. What the cell holds already stays, to be taken out.
fn choices(s: &State, data: &Rows, field: &Field, picked: &[String]) -> Vec<(String, String)> {
    let path = data.path.as_str();
    let mut found: Vec<(String, String)> = match field.kind.as_str() {
        "person" => {
            // One of your own Bots put here takes the row on (`hand_over`).
            let mut names: Vec<String> = own_bots(s).into_iter().map(|(_, name)| name).collect();
            if !path.starts_with("mine/") {
                names.extend(data.people.iter().cloned());
            }
            names.extend(
                data.table
                    .rows
                    .iter()
                    .flat_map(|r| items(r.cells.get(&field.id))),
            );
            names.into_iter().map(|n| (n.clone(), n)).collect()
        }
        "file" => {
            let names = beside(s, path);
            let words = match names.len() > 200 {
                true => s.grid.name.text.trim().to_lowercase(),
                false => String::new(),
            };
            picked
                .iter()
                .map(|p| (p.clone(), file_name(p).to_owned()))
                .chain(
                    names
                        .iter()
                        .filter_map(|item| item["name"].as_str())
                        .filter(|n| n.to_lowercase().contains(&words))
                        .map(|n| (n.to_owned(), n.to_owned())),
                )
                .collect()
        }
        "link" => data
            .linked
            .get(&field.id)
            .map(|t| {
                let words = s.grid.name.text.trim().to_lowercase();
                let mut rows: Vec<(String, String)> = t
                    .rows
                    .iter()
                    .filter_map(|r| Some((r.id.clone(), title(t, &r.id)?)))
                    .filter(|(id, label)| {
                        picked.contains(id) || label.to_lowercase().contains(&words)
                    })
                    .collect();
                rows.sort_by_key(|(id, _)| !picked.contains(id));
                rows
            })
            .unwrap_or_default(),
        _ => field
            .options
            .iter()
            .map(|o| (o.clone(), o.clone()))
            .collect(),
    };
    if field.kind != "link" && field.kind != "file" {
        for p in picked {
            found.push((p.clone(), file_name(p).to_owned()));
        }
    }
    let mut seen = std::collections::HashSet::new();
    found.retain(|(value, _)| !value.is_empty() && seen.insert(value.clone()));
    // Known limit: a long name list shows its first 200; Link and Attachment have Search for the rest.
    found.truncate(200);
    found
}

fn pick_menu(
    s: &State,
    k: &Kit,
    data: &Rows,
    field: &Field,
    row: &str,
    value: Option<&Value>,
) -> Menu {
    let path = data.path.as_str();
    let mut menu = Menu::new(240.0);
    if field.kind == "link" && field.options.is_empty() {
        return targets(s, menu, path, &field.id);
    }
    let picked = items(value);
    let found = choices(s, data, field, &picked);
    // More rows than the menu shows: what is typed here narrows them.
    let long = match field.kind.as_str() {
        "link" => data
            .linked
            .get(&field.id)
            .is_some_and(|t| t.rows.len() > 200),
        "file" => beside(s, path).len() > 200,
        _ => false,
    };
    if long {
        let find = name_input(s, k, "grid-link-find", tr("搜索"), |_, _| {});
        menu = menu.raw(find, 200.0, 28.0).sep();
    }
    for (i, (option, label)) in found.iter().enumerate() {
        let (path, row, f, option) = (
            path.to_owned(),
            row.to_owned(),
            field.id.clone(),
            option.clone(),
        );
        let on = picked.contains(&option);
        menu = menu
            .item(format!("grid-option-{i}"), label.clone(), move |s| {
                let Some((table, field)) = field_of(s, &path, &f) else {
                    return close(s);
                };
                let current = table
                    .rows
                    .iter()
                    .find(|r| r.id == row)
                    .and_then(|r| r.cells.get(&f));
                let value = toggled(&field, current, &option);
                let before = items(current);
                let (row, field_id) = (row.clone(), f.clone());
                change(
                    s,
                    &path,
                    &[Edit::Cell {
                        row: row.clone(),
                        field: field_id,
                        value: value.clone(),
                    }],
                );
                if field.kind == "person" {
                    hand_over(s, &path, &row, &before, value.as_ref());
                }
                if !table::listed(&field.kind) {
                    close(s);
                }
            })
            .checked(on);
    }
    match field.kind.as_str() {
        "link" => return menu,
        "file" => {
            if !found.is_empty() {
                menu = menu.sep();
            }
            let (path, row, f) = (path.to_owned(), row.to_owned(), field.id.clone());
            return menu
                .item_tx("grid-upload", tr("上传"), move |s, tx| {
                    commit(s, &path);
                    close(s);
                    let cell = (path.clone(), row.clone(), f.clone());
                    super::pick(s, tx, super::parent(&path).to_owned(), false, Some(cell));
                })
                .icon(&icons::UPLOAD);
        }
        _ => {}
    }
    if !found.is_empty() {
        menu = menu.sep();
    }
    let person = field.kind == "person";
    let (path, row, f) = (path.to_owned(), row.to_owned(), field.id.clone());
    let (key, label) = if person {
        ("grid-person-name", tr("添加人员"))
    } else {
        ("grid-option-name", tr("新选项"))
    };
    menu.raw(
        name_input(s, k, key, label, move |s, _| {
            let Some((table, field)) = field_of(s, &path, &f) else {
                return;
            };
            let option = s.grid.name.text.trim().to_owned();
            let current = table
                .rows
                .iter()
                .find(|r| r.id == row)
                .and_then(|r| r.cells.get(&f));
            let before = items(current);
            let mut edits = Vec::new();
            if !person && let Some(more) = with_option(&field, &option) {
                edits.push(Edit::PutField(more));
            }
            if !option.is_empty()
                && (person || field.options.contains(&option) || !edits.is_empty())
            {
                // A new choice is picked at once; an old one typed again is picked too.
                let value = if table::listed(&field.kind) {
                    if items(current).contains(&option) {
                        current.cloned()
                    } else {
                        toggled(&field, current, &option)
                    }
                } else {
                    Some(Value::from(option.clone()))
                };
                edits.push(Edit::Cell {
                    row: row.clone(),
                    field: f.clone(),
                    value,
                });
            }
            s.grid.name = TextEdit::new("");
            let after = edits.iter().find_map(|e| match e {
                Edit::Cell { value, .. } => Some(value.clone()),
                _ => None,
            });
            change(s, &path, &edits);
            if person && let Some(after) = after {
                hand_over(s, &path, &row, &before, after.as_ref());
            }
            if !table::listed(&field.kind) {
                close(s);
            }
        }),
        200.0,
        28.0,
    )
}

fn sort_menu(path: &str, table: &Table) -> Menu {
    let mut menu = Menu::new(220.0);
    let current = table.view.sort.clone();
    for f in table
        .fields
        .iter()
        .filter(|f| !matches!(f.kind.as_str(), "file" | "link"))
    {
        let (path, id) = (path.to_owned(), f.id.clone());
        menu = menu
            .item(format!("grid-sort-{}", f.id), f.name.clone(), move |s| {
                set_view(s, &path, |v, _| {
                    let desc = v.sort.as_ref().is_some_and(|x| x.desc);
                    v.sort = Some(table::Sort {
                        field: id.clone(),
                        desc,
                    });
                })
            })
            .icon(glyph(&f.kind))
            .checked(current.as_ref().is_some_and(|c| c.field == f.id));
    }
    menu = menu.sep();
    for (desc, key, label) in [(false, "asc", "升序"), (true, "desc", "降序")] {
        let path = path.to_owned();
        menu = menu
            .item(format!("grid-sort-{key}"), tr(label), move |s| {
                set_view(s, &path, |v, _| {
                    if let Some(sort) = &mut v.sort {
                        sort.desc = desc;
                    }
                })
            })
            .checked(current.as_ref().is_some_and(|c| c.desc == desc))
            .disabled(current.is_none());
    }
    let path = path.to_owned();
    menu.sep()
        .item("grid-sort-none", tr("不排序"), move |s| {
            set_view(s, &path, |v, _| v.sort = None);
            close(s);
        })
        .disabled(current.is_none())
}

/// What a filter on `field` reads as.
fn filter_label(field: &Field, value: &str) -> String {
    let said = match (field.kind.as_str(), value) {
        ("check", "true") => tr("已勾选"),
        ("check", _) => tr("未勾选"),
        _ => value.to_owned(),
    };
    format!("{}：{said}", field.name)
}

fn filter_menu(path: &str, table: &Table) -> Menu {
    let mut menu = Menu::new(240.0);
    for (i, filter) in table.view.filters.iter().enumerate() {
        let Some(field) = table.fields.iter().find(|f| f.id == filter.field) else {
            continue;
        };
        let path = path.to_owned();
        menu = menu
            .item(
                format!("grid-filter-on-{i}"),
                filter_label(field, &filter.value),
                move |s| {
                    set_view(s, &path, |v, _| {
                        if i < v.filters.len() {
                            v.filters.remove(i);
                        }
                    })
                },
            )
            .checked(true);
    }
    if !table.view.filters.is_empty() {
        menu = menu.sep();
    }
    for f in table
        .fields
        .iter()
        .filter(|f| !matches!(f.kind.as_str(), "file" | "link"))
    {
        let id = f.id.clone();
        menu = menu
            .item(format!("grid-filter-{}", f.id), f.name.clone(), move |s| {
                s.grid.name = TextEdit::new("");
                s.grid.menu = Some(Open::FilterValue(id.clone()));
            })
            .icon(glyph(&f.kind))
            .trailing(&icons::CHEVRON_RIGHT);
    }
    menu
}

/// What a new filter on `field` matches: one of its choices, or typed words.
fn filter_value_menu(s: &State, k: &Kit, path: &str, table: &Table, field: &Field) -> Menu {
    let found: Vec<(String, String)> = match field.kind.as_str() {
        "check" => vec![
            ("true".into(), tr("已勾选")),
            ("false".into(), tr("未勾选")),
        ],
        "select" | "multi" => field
            .options
            .iter()
            .map(|o| (o.clone(), o.clone()))
            .collect(),
        "person" => {
            let mut seen = std::collections::HashSet::new();
            table
                .rows
                .iter()
                .flat_map(|r| items(r.cells.get(&field.id)))
                .filter(|n| seen.insert(n.clone()))
                .map(|n| (n.clone(), n))
                .collect()
        }
        _ => Vec::new(),
    };
    let add = |value: String| {
        let (path, id) = (path.to_owned(), field.id.clone());
        move |s: &mut State| {
            let value = value.clone();
            set_view(s, &path, |v, _| {
                v.filters.push(table::Filter {
                    field: id.clone(),
                    value,
                })
            });
            close(s);
        }
    };
    let mut menu = Menu::new(240.0);
    for (i, (value, label)) in found.iter().enumerate() {
        menu = menu.item(
            format!("grid-filter-value-{i}"),
            label.clone(),
            add(value.clone()),
        );
    }
    if matches!(field.kind.as_str(), "check" | "select" | "multi") {
        return menu;
    }
    if !found.is_empty() {
        menu = menu.sep();
    }
    let (path, id) = (path.to_owned(), field.id.clone());
    menu.raw(
        name_input(s, k, "grid-filter-words", tr("包含"), move |s, _| {
            let value = s.grid.name.text.trim().to_owned();
            if value.is_empty() {
                return;
            }
            set_view(s, &path, |v, _| {
                v.filters.push(table::Filter {
                    field: id.clone(),
                    value,
                })
            });
            s.grid.name = TextEdit::new("");
            close(s);
        }),
        200.0,
        28.0,
    )
}

fn group_menu(path: &str, table: &Table) -> Menu {
    let board = table.view.board;
    let mut menu = Menu::new(220.0);
    let fields = table.fields.iter().filter(|f| {
        if board {
            f.kind == "select"
        } else {
            !matches!(f.kind.as_str(), "file" | "link")
        }
    });
    for f in fields {
        let (path, id) = (path.to_owned(), f.id.clone());
        menu = menu
            .item(format!("grid-group-{}", f.id), f.name.clone(), move |s| {
                set_view(s, &path, |v, _| v.group = Some(id.clone()));
                close(s);
            })
            .icon(glyph(&f.kind))
            .checked(table.view.group.as_deref() == Some(f.id.as_str()));
    }
    if board {
        return menu;
    }
    let path = path.to_owned();
    menu.sep()
        .item("grid-group-none", tr("不分组"), move |s| {
            set_view(s, &path, |v, _| v.group = None);
            close(s);
        })
        .disabled(table.view.group.is_none())
}

/// The rows the view shows as a CSV file, in its order: links by their titles, files by name.
fn export(data: &Rows) -> String {
    let fields = &data.table.fields;
    let mut rows = vec![fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>()];
    for i in order(&data.table) {
        let row = &data.table.rows[i];
        rows.push(
            fields
                .iter()
                .map(|f| said(data, f, row.cells.get(&f.id)))
                .collect(),
        );
    }
    table::csv(&rows)
}

fn save_csv(data: Rc<Rows>) -> impl Fn(&mut State, &mut Tx) + 'static {
    move |s, tx| {
        let name = file_name(&data.path);
        let name = format!(
            "{}.csv",
            name.strip_suffix(table::EXTENSION).unwrap_or(name)
        );
        let csv = export(&data);
        let notice = genmubot_client_core::i18n::t("已导出 {0}", &[&name]);
        let bytes = csv.clone().into_bytes();
        let said = |s: &mut State, words| s.notice = Some(words);
        if !crate::desktop::downloads::save_bytes(s, &name, bytes, (notice, said), tx) {
            // The byte order mark is for a file.
            tx.copy(csv.trim_start_matches('\u{feff}'));
            s.notice = Some(tr("已复制 CSV 到剪贴板"));
        }
    }
}

fn toolbar(_s: &State, k: &Kit, data: &Rc<Rows>) -> El {
    let table = &data.table;
    let view = &table.view;
    let off = !data.writable;
    let name = |id: &str| {
        table
            .fields
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.name.clone())
            .unwrap_or_default()
    };
    let no_choice = !table.fields.iter().any(|f| f.kind == "select");
    let (grid_path, board_path) = (data.path.clone(), data.path.clone());
    let mode = ChoiceGroup::new("grid-mode", tr("视图"))
        .columns()
        .disabled(off)
        .choice(Choice::new(
            "grid-mode-grid",
            tr("表格"),
            !view.board,
            move |s| set_view(s, &grid_path, |v, _| v.board = false),
        ))
        .choice(
            Choice::new("grid-mode-board", tr("看板"), view.board, move |s| {
                set_view(s, &board_path, |v, t| {
                    let select =
                        |id: &String| t.fields.iter().any(|f| f.id == *id && f.kind == "select");
                    if !v.group.as_ref().is_some_and(select) {
                        v.group = t
                            .fields
                            .iter()
                            .find(|f| f.kind == "select")
                            .map(|f| f.id.clone());
                    }
                    v.board = v.group.is_some();
                })
            })
            .disabled(no_choice),
        )
        .build(k)
        .w(160.0);
    let sort = match &view.sort {
        Some(sort) => format!("{}{}{}", tr("排序"), tr("："), name(&sort.field)),
        None => tr("排序"),
    };
    let filter = match view.filters.len() {
        0 => tr("筛选"),
        n => format!("{} {n}", tr("筛选")),
    };
    let group = match &view.group {
        Some(group) => format!("{}{}{}", tr("分组"), tr("："), name(group)),
        None => tr("分组"),
    };
    // The tools stay together: without room beside the views they take the next line whole.
    let room: f32 = [&sort, &filter, &group]
        .map(|label| rune::text::measure(label, &[], font(k, 13.0, 500.0), None).0 + 28.0)
        .iter()
        .sum();
    let tools = row()
        .grow(1.0)
        .flex_basis(room + 44.0)
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .flex_wrap()
        .child(tool(
            k,
            "grid-sort",
            sort,
            view.sort.as_ref().map(|sort| sort.desc),
            view.sort.is_some(),
            off,
            Open::Sort,
        ))
        .child(tool(
            k,
            "grid-filter",
            filter,
            None,
            !view.filters.is_empty(),
            off,
            Open::Filter,
        ))
        .child(tool(
            k,
            "grid-group",
            group,
            None,
            view.group.is_some(),
            off,
            Open::Group,
        ));
    row()
        .key("grid-tools")
        .w_full()
        .gap(4.0)
        .center_y()
        .flex_wrap()
        .child(mode)
        .child(tools)
}

/// A pill of the table's tools. `desc` is a sort's direction: an arrow after the label, and
/// the direction's word in what a screen reader hears.
fn tool(
    k: &Kit,
    key: &str,
    label: String,
    desc: Option<bool>,
    on: bool,
    off: bool,
    open: Open,
) -> El {
    let heard = match desc {
        Some(desc) => format!(
            "{label}{}{}",
            tr("，"),
            tr(if desc { "降序" } else { "升序" })
        ),
        None => label.clone(),
    };
    let mut button = crate::theme::Button::new(heard);
    if let Some(desc) = desc {
        button = button.label_with(move |style, color| {
            row()
                .gap(4.0)
                .center_y()
                .child(text(label).font(style).color(color).max_lines(1))
                .child(
                    rune::icon(&icons::ARROW_UP, 14.0)
                        .color(color)
                        .rotate(if desc { std::f32::consts::PI } else { 0.0 })
                        .a11y_hidden(),
                )
        });
    }
    button
        .variant(if on {
            rune_kit::ButtonVariant::Neutral
        } else {
            rune_kit::ButtonVariant::Ghost
        })
        .control_size(rune_kit::ControlSize::Small)
        .disabled(off)
        .on_press(move |s: &mut State| {
            s.grid.name = TextEdit::new("");
            s.grid.sure = false;
            s.grid.menu = Some(open.clone());
        })
        .build(k)
        .key(key)
}

/// The board: a column for each choice of the grouping field, its rows as cards.
/// What a group with nothing in its field is called: "No <field>", as Notion says "No Status".
fn none(group: &Field) -> String {
    genmubot_client_core::i18n::t("无{0}", &[&group.name])
}

fn group_title(data: &Rows, name: &str) -> El {
    let k = &data.kit;
    let group = data
        .table
        .view
        .group
        .as_ref()
        .and_then(|g| data.table.fields.iter().find(|f| f.id == *g));
    match group {
        Some(field) if !name.is_empty() && matches!(field.kind.as_str(), "select" | "multi") => {
            option_tag(k, field, name)
        }
        _ => text(match group {
            Some(field) if name.is_empty() => none(field),
            _ => name.to_owned(),
        })
        .font(font(k, 13.0, 500.0))
        .color(if name.is_empty() {
            k.c.text_weak
        } else {
            k.c.text_base
        })
        .max_lines(1)
        .min_w(0.0),
    }
}

/// A choice as Notion shows it: a soft tag in the colour of its place among the field's
/// choices; one no longer among them is grey.
fn option_tag(k: &Kit, field: &Field, word: &str) -> El {
    // Light fill, light ink, dark fill, dark ink.
    const TONES: [[&str; 4]; 8] = [
        ["#d3e5ef", "#183347", "#28456c", "#e1eaf3"],
        ["#dbeddb", "#1c3829", "#2b593f", "#ddede2"],
        ["#fdecc8", "#402c1b", "#89632a", "#f7e9ce"],
        ["#fadec9", "#49290e", "#854c1d", "#f8e3d2"],
        ["#e8deee", "#412454", "#492f64", "#ede2f5"],
        ["#f5e0e9", "#4c2337", "#69314c", "#f5dfea"],
        ["#ffe2dd", "#5d1715", "#6e3630", "#f9dfdb"],
        ["#e3e2e0", "#32302c", "#5a5a5a", "#ebebeb"],
    ];
    let at = field
        .options
        .iter()
        .position(|o| o == word)
        .map_or(TONES.len() - 1, |i| i % TONES.len());
    let [fill, ink] = if k.dark {
        [TONES[at][2], TONES[at][3]]
    } else {
        [TONES[at][0], TONES[at][1]]
    };
    let color = |hex| crate::theme::parse(hex).expect("a fixed colour");
    row()
        .role("status")
        .label(word.to_owned())
        .h(20.0)
        .min_w(0.0)
        .px(6.0)
        .center()
        .radius(crate::theme::radius::XS)
        .fill(color(fill))
        .child(
            text(word.to_owned())
                .font(font(k, 12.0, 400.0))
                .color(color(ink))
                .max_lines(1)
                .a11y_hidden(),
        )
}

fn add_line(k: &Kit, key: String, off: bool, action: impl Fn(&mut State) + 'static) -> El {
    let ink = k.c.text_weak;
    let line = row()
        .key(key)
        .role("button")
        .label(tr("添加一行"))
        .focusable(!off)
        .disabled(off)
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(rune::icon(&icons::PLUS, 14.0).color(ink).a11y_hidden())
        .child(
            text(tr("新建"))
                .font(font(k, 13.0, 400.0))
                .color(ink)
                .a11y_hidden(),
        );
    if off {
        return line.opacity(0.45);
    }
    line.focus_halo(k, crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .on_press(action)
}

fn board(k: &Kit, data: &Rows) -> El {
    let table = &data.table;
    let Some(group) = table
        .view
        .group
        .as_ref()
        .and_then(|g| table.fields.iter().find(|f| f.id == *g))
    else {
        return el();
    };
    let shown = table::shown(table);
    let groups = table::groups(table, &shown);
    // Columns share the room, as Notion's do, between 220 and 300 each; past that it scrolls.
    let n = groups.len().max(1) as f32;
    let room = rune::memo::layout_size("grid-scroll").map_or(0.0, |size| size[0]);
    let width = ((room - 12.0 * (n - 1.0)) / n).clamp(220.0, 300.0);
    let mut lanes = row().key("grid-lanes").gap(12.0).pb(8.0);
    for (i, (name, rows)) in groups.into_iter().enumerate() {
        lanes = lanes.child(lane(k, data, group, i, &name, &rows, width));
    }
    crate::view::parts::bare_scrollbars_xy(
        k,
        col()
            .key("grid-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_xy()
            .child(lanes),
    )
}

fn lane(
    k: &Kit,
    data: &Rows,
    group: &Field,
    i: usize,
    name: &str,
    rows: &[usize],
    width: f32,
) -> El {
    let title = if name.is_empty() {
        none(group)
    } else {
        name.to_owned()
    };
    let mut lane = col()
        .key(format!("grid-lane-{i}"))
        .role("list")
        .label(title.clone())
        .w(width)
        .self_start()
        .gap(6.0)
        .padding(8.0)
        .radius(crate::theme::radius::XL)
        .fill(crate::theme::tint(k))
        .child(
            row()
                .w_full()
                .h(24.0)
                .gap(8.0)
                .px(4.0)
                .center_y()
                .child(group_title(data, name))
                .child(
                    text(rows.len().to_string())
                        .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                        .color(k.c.text_weak),
                ),
        );
    for &r in rows {
        lane = lane.child(card(k, data, group, r));
    }
    if data.writable {
        let (path, cells) = (
            data.path.clone(),
            fresh(&data.table, Some((group.id.as_str(), name))),
        );
        lane = lane.child(add_line(
            k,
            format!("grid-lane-add-{i}"),
            data.table.rows.len() >= ROW_LIMIT,
            move |s: &mut State| {
                let edit = Edit::AddRow {
                    id: table::new_id('r'),
                    cells: cells.clone(),
                };
                change(s, &path, &[edit]);
            },
        ));
    }
    lane
}

/// A row on the board: its first field as the title, a few more under it. Pressed, it moves to
/// another column.
fn card(k: &Kit, data: &Rows, group: &Field, r: usize) -> El {
    let table = &data.table;
    let entry = &table.rows[r];
    let heading = table
        .fields
        .first()
        .map(|f| said(data, f, entry.cells.get(&f.id)))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tr("未命名"));
    let mut card = crate::theme::card(k)
        .key(cell_key(&entry.id, &group.id))
        .padding(10.0)
        .gap(4.0)
        .child(
            text(heading.clone())
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .max_lines(2),
        );
    let shown = table
        .fields
        .iter()
        .skip(1)
        .filter(|f| f.id != group.id)
        .filter(|f| !said(data, f, entry.cells.get(&f.id)).is_empty())
        .take(4);
    for f in shown {
        let value = entry.cells.get(&f.id);
        card = card.child(match f.kind.as_str() {
            "select" | "multi" => {
                let mut tags = row().gap(4.0).flex_wrap();
                for word in items(value) {
                    tags = tags.child(option_tag(k, f, &word));
                }
                tags
            }
            // A tick says nothing alone: the field's name beside it.
            "check" => row()
                .gap(6.0)
                .center_y()
                .child(checkbox::mark(k, true))
                .child(
                    text(f.name.clone())
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_weak)
                        .max_lines(1),
                ),
            _ => text(said(data, f, value))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_weak)
                .max_lines(1),
        });
    }
    if data.writable {
        let (row, field) = (entry.id.clone(), group.id.clone());
        card = card
            .role("button")
            .label(heading)
            .focusable(true)
            .focus_halo(k, crate::theme::radius::MD)
            .hover(crate::theme::key_hover(k))
            .on_press(move |s: &mut State| {
                s.grid.name = TextEdit::new("");
                s.grid.menu = Some(Open::Pick {
                    row: row.clone(),
                    field: field.clone(),
                });
            });
    }
    card
}

fn new_field_menu(s: &State, k: &Kit, path: &str) -> Menu {
    let add = {
        let path = path.to_owned();
        move |s: &mut State| {
            let kind = if s.grid.kind.is_empty() {
                "text"
            } else {
                s.grid.kind
            };
            let name = s.grid.name.text.trim();
            let field = Field {
                id: table::new_id('f'),
                name: if name.is_empty() {
                    kind_name(kind)
                } else {
                    name.to_owned()
                },
                kind: kind.to_owned(),
                options: s
                    .grid
                    .target
                    .clone()
                    .filter(|_| kind == "link")
                    .into_iter()
                    .collect(),
            };
            change(s, &path, &[Edit::PutField(field)]);
            close(s);
        }
    };
    let submit = add.clone();
    let mut menu = Menu::new(220.0).raw(
        name_input(s, k, "grid-new-name", tr("列名称"), move |s, _| {
            submit(s)
        }),
        200.0,
        28.0,
    );
    menu = menu.sep();
    let chosen = if s.grid.kind.is_empty() {
        "text"
    } else {
        s.grid.kind
    };
    for (kind, label) in KINDS {
        menu = menu
            .item(format!("grid-new-{kind}"), tr(label), move |s| {
                s.grid.kind = kind
            })
            .icon(glyph(kind))
            .checked(chosen == kind);
    }
    if chosen == "link" {
        menu = menu.sep();
        let tables: Vec<String> = beside(s, path)
            .iter()
            .filter(|item| item["kind"] == "table")
            .filter_map(|item| item["name"].as_str().map(str::to_owned))
            .collect();
        for (i, name) in tables.into_iter().enumerate() {
            let on = s.grid.target.as_ref() == Some(&name);
            menu = menu
                .item(format!("grid-new-target-{i}"), name.clone(), move |s| {
                    s.grid.target = Some(name.clone())
                })
                .icon(&icons::GRID2_X2)
                .checked(on);
        }
    }
    menu.sep().raw(
        row().w_full().px(2.0).center_y().child(
            crate::theme::Button::new(tr("添加"))
                .variant(rune_kit::ButtonVariant::Submit)
                .control_size(rune_kit::ControlSize::Small)
                .on_press(add)
                .build(k)
                .key("grid-new-add")
                .grow(1.0),
        ),
        200.0,
        36.0,
    )
}

/// The open menu, hung from what opened it.
fn overlay(s: &State, k: &Kit, data: &Rows) -> Option<El> {
    let open = s.grid.menu.clone()?;
    if !data.writable {
        return None;
    }
    let (path, table) = (data.path.as_str(), &data.table);
    let find = |id: &str| table.fields.iter().find(|f| f.id == id);
    let (anchor, list, label) = match &open {
        Open::Field(id) => (
            format!("grid-field-{id}"),
            field_menu(s, k, path, find(id)?),
            "字段",
        ),
        Open::Row(id) => (format!("grid-lead-{id}"), entrymenu(path, id), "行菜单"),
        Open::Pick { row, field } => {
            let spec = find(field)?;
            let value = table.rows.iter().find(|r| r.id == *row)?.cells.get(field);
            (
                cell_key(row, field),
                pick_menu(s, k, data, spec, row, value),
                "选项",
            )
        }
        Open::Sort => ("grid-sort".into(), sort_menu(path, table), "排序"),
        Open::Filter => ("grid-filter".into(), filter_menu(path, table), "筛选"),
        Open::FilterValue(id) => (
            "grid-filter".into(),
            filter_value_menu(s, k, path, table, find(id)?),
            "筛选",
        ),
        Open::Group => ("grid-group".into(), group_menu(path, table), "分组"),
        Open::Fill(id) => (
            format!("grid-field-{id}"),
            fill_menu(s, k, path, find(id)?),
            "让 Bot 填这一列",
        ),
        Open::NewField => (
            "grid-add-field".into(),
            new_field_menu(s, k, path),
            "添加字段",
        ),
    };
    let size = list.size(k);
    // The card clips what passes its edge: a menu that would run past the table's right side
    // opens leftward from its anchor's right edge instead.
    let align = match (rune::memo::layout(&anchor), rune::memo::layout(KEY)) {
        (Some(at), Some(grid)) if at[0] + size[0] > grid[0] + grid[2] => Align::End,
        _ => Align::Start,
    };
    let scrolled = crate::view::parts::bare_dialog_scroll(
        k,
        col()
            .w_full()
            .h_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list.rows(k)),
    );
    let path = path.to_owned();
    Some(
        crate::theme::surface(
            super::super::clip_inside(scrolled, [crate::theme::corner(s, 17); 4]),
            s,
            k,
            17,
        )
        .key("grid-menu")
        .role("menu")
        .focus_group()
        .label(tr(label))
        .w(size[0])
        .h(size[1])
        .anchored_fit(anchor, Side::Bottom, align, 6.0)
        .focus_return(KEY)
        .modal(true, move |s: &mut State| dismiss(s, &path)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::space::Link;
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    use genmubot_client_core::collab::{self, Kind, live::Replica};
    use std::sync::Arc;

    fn field(kind: &str, options: &[&str]) -> Field {
        Field {
            id: "f1".into(),
            name: "名称".into(),
            kind: kind.into(),
            options: options.iter().map(|o| o.to_string()).collect(),
        }
    }

    #[test]
    fn typing_keeps_what_each_type_takes() {
        assert_eq!(
            typed(&field("number", &[]), " 1,234 "),
            Ok(Some(json!(1234)))
        );
        assert_eq!(typed(&field("number", &[]), "2.5"), Ok(Some(json!(2.5))));
        assert_eq!(typed(&field("number", &[]), "三个"), Err(()));
        assert_eq!(typed(&field("number", &[]), "  "), Ok(None));
        assert_eq!(
            typed(&field("date", &[]), "2026/11/1"),
            Ok(Some(json!("2026-11-01")))
        );
        assert_eq!(typed(&field("date", &[]), "明天"), Err(()));
        assert_eq!(
            typed(&field("text", &[]), " 苹果 "),
            Ok(Some(json!("苹果")))
        );
        assert_eq!(shown(Some(&json!(["a", "b"]))), "a, b");
        assert_eq!(shown(Some(&json!(3))), "3");
        assert_eq!(shown(None), "");
    }

    #[test]
    fn picking_a_choice_sets_or_toggles_it() {
        let one = field("select", &["待办", "完成"]);
        assert_eq!(toggled(&one, None, "待办"), Some(json!("待办")));
        assert_eq!(toggled(&one, Some(&json!("待办")), "待办"), None);
        assert_eq!(
            toggled(&one, Some(&json!("待办")), "完成"),
            Some(json!("完成"))
        );
        let many = field("multi", &["红", "绿"]);
        assert_eq!(
            toggled(&many, Some(&json!(["红"])), "绿"),
            Some(json!(["红", "绿"]))
        );
        assert_eq!(toggled(&many, Some(&json!(["红"])), "红"), None);
        assert_eq!(
            with_option(&one, " 搁置 ").unwrap().options,
            ["待办", "完成", "搁置"]
        );
        assert_eq!(with_option(&one, "完成"), None);
        assert_eq!(with_option(&one, " "), None);
    }

    #[test]
    fn a_field_turning_into_a_choice_keeps_its_words_as_choices() {
        let table = table::parse(
            r#"{"fields":[{"id":"f1","name":"颜色","type":"text"}],
                "rows":[{"id":"r1","f1":"红"},{"id":"r2","f1":"绿"},{"id":"r3","f1":"红"},{"id":"r4"}]}"#,
        )
        .unwrap();
        let field = retyped(&table.fields[0], "multi", &table);
        assert_eq!(field.kind, "multi");
        assert_eq!(field.options, ["红", "绿"]);
        assert!(
            retyped(&table.fields[0], "number", &table)
                .options
                .is_empty()
        );
    }

    #[test]
    fn keys_move_the_chosen_cell_and_tab_wraps() {
        assert_eq!(moved(None, &Key::Down, false, 3, 2), Some((0, 0)));
        assert_eq!(moved(Some((0, 0)), &Key::Up, false, 3, 2), Some((0, 0)));
        assert_eq!(moved(Some((2, 1)), &Key::Down, false, 3, 2), Some((2, 1)));
        assert_eq!(moved(Some((0, 1)), &Key::Tab, false, 3, 2), Some((1, 0)));
        assert_eq!(moved(Some((1, 0)), &Key::Tab, true, 3, 2), Some((0, 1)));
        assert_eq!(moved(Some((2, 1)), &Key::Tab, false, 3, 2), Some((2, 1)));
        assert_eq!(moved(Some((0, 0)), &Key::Enter, false, 3, 2), None);
        assert_eq!(moved(None, &Key::Down, false, 0, 2), None);
    }

    #[test]
    fn everyone_keeps_one_colour() {
        assert_eq!(peer_color("a-1"), peer_color("a-1"));
        let all: std::collections::HashSet<String> = (0..40)
            .map(|i| format!("{:?}", peer_color(&format!("client-{i}"))))
            .collect();
        assert!(all.len() > 4);
    }

    fn linked(path: &str, text: &str) -> Arc<Link> {
        let doc = collab::load(Kind::Table, text).unwrap();
        let reply = json!({"generation": "g", "kind": "table", "writable": true, "peers": [],
            "state": B64.encode(collab::state(&doc)), "seq": 0});
        Arc::new(Link::detached(path, Replica::join(&reply).unwrap()))
    }

    fn opened(text: &str) -> (State, Arc<Link>) {
        let link = linked("mine/t.table", text);
        let mut s = State::default();
        s.documents.insert("mine/t.table".into(), link.clone());
        (s, link)
    }

    fn now(link: &Link) -> Table {
        table::read(&link.shared.lock().unwrap().replica.as_ref().unwrap().doc)
    }

    #[test]
    fn a_cell_typed_in_a_table_deleted_or_locked_meanwhile_stays_in_it() {
        let text = r#"{"fields":[{"id":"f1","name":"Name"}],"rows":[{"id":"r1","f1":"old"}]}"#;
        for deleted in [true, false] {
            let (mut s, link) = opened(text);
            s.grid.at = Some(("r1".into(), "f1".into()));
            start(&mut s, "mine/t.table", Some("new"));
            {
                let mut shared = link.shared.lock().unwrap();
                shared.gone = deleted;
                shared.replica.as_mut().unwrap().writable = deleted;
            }
            let path = "mine/t.table";
            assert!(!read(&s, path).unwrap().1);
            leave(&mut s, path);
            crate::view::space::close(&mut s, path);
            assert_eq!(now(&link).rows[0].cells["f1"], "new");
            assert!(link.stuck());
            assert!(s.documents.contains_key(path));
            // Nothing new goes in, and it is drawn all the same.
            change(&s, path, &[Edit::DeleteRow("r1".into())]);
            let k = crate::theme::kit(false);
            assert!(
                view(&s, &k, path, 28.0).1.is_some(),
                "its rows can be exported"
            );
        }
    }

    #[test]
    fn what_is_typed_stays_in_its_table_when_another_opens() {
        let (a, b) = ("mine/a.table", "mine/b.table");
        // Every imported table names its fields and rows alike.
        let text = r#"{"fields":[{"id":"f1","name":"Amount","type":"number"}],
            "rows":[{"id":"r1","f1":1},{"id":"r2","f1":2}]}"#;
        let show = |s: &mut State, path: Option<&str>| {
            s.space.shown = path.map(|path| json!({"path": path, "kind": "table"}));
            super::super::keep_live(s);
        };
        let said = |link: &Link| {
            let table = now(link);
            let cells = table.rows.iter().map(|row| row.cells["f1"].clone());
            (table.fields[0].name.clone(), cells.collect::<Vec<_>>())
        };
        // With the server there and with the connection to it down.
        for ready in [true, false] {
            for then in [Some(b), None] {
                let (from, to) = (linked(a, text), linked(b, text));
                let mut s = State {
                    ready,
                    backend_session: Some(1),
                    panel: Some(super::super::CARD.into()),
                    ..State::default()
                };
                s.documents.insert(a.into(), from.clone());
                s.documents.insert(b.into(), to.clone());
                show(&mut s, Some(a));
                choose(&mut s, a, Some(("r1".into(), "f1".into())));
                s.grid.typing = Some(TextEdit::new("500"));
                s.grid.name = TextEdit::new("Total");
                s.grid.menu = Some(Open::Field("f1".into()));
                show(&mut s, then);
                assert_eq!(
                    said(&from),
                    ("Total".into(), vec![json!(500), json!(2)]),
                    "ready: {ready}, then: {then:?}"
                );
                choose(&mut s, b, Some(("r2".into(), "f1".into())));
                dismiss(&mut s, b);
                assert_eq!(said(&to), ("Amount".into(), vec![json!(1), json!(2)]));
            }
        }
    }

    #[test]
    fn quitting_keeps_the_cell_still_being_typed_into() {
        let (mut s, link) = opened(
            r#"{"fields":[{"id":"f1","name":"Amount","type":"number"}],"rows":[{"id":"r1","f1":1}]}"#,
        );
        s.space.live = Some("mine/t.table".into());
        s.grid.at = Some(("r1".into(), "f1".into()));
        s.grid.typing = Some(TextEdit::new("500"));
        crate::controller::flush_preferences(&s);
        assert_eq!(now(&link).rows[0].cells["f1"], json!(500));
        // A phone only went to the background: the cell is typed into as before.
        assert!(s.grid.typing.is_some());
    }

    #[test]
    fn quitting_keeps_a_word_still_being_composed_in_a_cell() {
        let path = "mine/t.table";
        let (mut s, link) =
            opened(r#"{"fields":[{"id":"f1","name":"Name"}],"rows":[{"id":"r1","f1":"old"}]}"#);
        s.space.live = Some(path.into());
        s.grid.at = Some(("r1".into(), "f1".into()));
        let mut edit = TextEdit::new("");
        edit.ime(&rune::Ime::Preedit("ni".into(), Some((0, 2)), Vec::new()));
        s.grid.typing = Some(edit);
        crate::controller::flush_preferences(&s);
        assert_eq!(now(&link).rows[0].cells["f1"], json!("ni"));
        assert!(s.grid.typing.as_ref().unwrap().preedit().is_some());
        // Not sent yet, it is on this device until it is.
        let kept = super::super::unsent(&s).unwrap();
        let again = Link::restored(path, &kept["live"][path]).unwrap();
        assert_eq!(now(&again).rows[0].cells["f1"], json!("ni"));
    }

    #[test]
    fn a_bot_put_in_a_row_is_sent_the_row_once() {
        let long = "长".repeat(PREVIEW + 1);
        let (mut s, _link) = opened(&format!(
            r#"{{"fields":[{{"id":"f1","name":"事项","type":"text"}},{{"id":"f2","name":"负责人","type":"person"}},{{"id":"f3","name":"备注","type":"text"}}],
                "rows":[{{"id":"r1","f1":"写周报","f2":["小明"],"f3":"{long}"}}]}}"#
        ));
        s.bots = vec![
            json!({"id": "b1", "name": "助手"}),
            json!({"id": "g", "name": "群", "members": []}),
            json!({"id": "s", "name": "专属", "special": "cat"}),
            json!({"id": "t", "name": "团队助手", "team": {"role": "member"}}),
            json!({"id": "d1", "name": "同名"}),
            json!({"id": "d2", "name": "同名"}),
        ];
        s.space.begin(Some(1));
        let told = |s: &State| -> Vec<(String, String)> {
            s.space
                .pending
                .iter()
                .filter_map(|r| match &r.op {
                    super::super::Op::Tell { bot, text } => Some((bot.clone(), text.clone())),
                    _ => None,
                })
                .collect()
        };
        let after = json!(["小明", "助手", "群", "专属", "团队助手", "同名"]);
        hand_over(&mut s, "mine/t.table", "r1", &["小明".into()], Some(&after));
        let sent = told(&s);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "b1");
        assert!(sent[0].1.contains("「t.table」"), "{}", sent[0].1);
        assert!(sent[0].1.contains("- 事项：写周报"), "{}", sent[0].1);
        assert!(sent[0].1.contains("- 这一行的 id：r1"), "{}", sent[0].1);
        // Only so much of a long cell, and the Bot is told to read the rest.
        assert!(!sent[0].1.contains(&long));
        assert!(sent[0].1.contains("space_read"), "{}", sent[0].1);
        assert!(s.space.handed.is_none());
        let request = s.space.pending[0].clone();
        let reply = json!({"message":{"bot_id":"b1","task_id":"task-1"}});
        assert!(super::super::receive(
            &mut s,
            request,
            Ok(super::super::Reply::Json(reply)),
        ));
        assert_eq!(s.space.handed.as_deref(), Some("助手"));
        // Already there: nobody is sent it again.
        hand_over(
            &mut s,
            "mine/t.table",
            "r1",
            &["小明".into(), "助手".into()],
            Some(&after),
        );
        assert!(told(&s).is_empty());
    }

    #[test]
    fn row_handoff_needs_a_receipt() {
        use crate::view::space::{Reply, receive};
        let (mut s, _) =
            opened(r#"{"fields":[{"id":"f1","name":"Name"}],"rows":[{"id":"r1","f1":"a"}]}"#);
        s.bots = vec![json!({"id":"b1","name":"Helper"})];
        let send = |s: &mut State| {
            hand_over(s, "mine/t.table", "r1", &[], Some(&json!(["Helper"])));
        };
        send(&mut s);
        assert!(s.space.pending.is_empty());
        assert!(s.space.handed.is_none());
        s.space.begin(Some(1));
        for reply in [
            Err("refused".into()),
            Ok(Reply::Json(json!({}))),
            Ok(Reply::Json(
                json!({"message":{"bot_id":"b2","task_id":"t"}}),
            )),
        ] {
            send(&mut s);
            send(&mut s);
            assert_eq!(s.space.pending.len(), 1);
            assert!(s.space.handed.is_none());
            let request = s.space.pending[0].clone();
            assert!(receive(&mut s, request, reply));
            assert!(s.space.handed.is_none());
            assert!(s.space.error.is_some());
        }
    }

    #[test]
    fn fill_waits_for_receipt() {
        use crate::view::space::{Reply, receive};
        let mut s = State::default();
        crate::fixtures::space_table(&mut s);
        s.bots = vec![json!({"id":"b1","name":"Helper"})];
        s.space.begin(Some(1));
        let mut rt = rune::Runtime::new(
            s,
            crate::fixtures::window,
            (1180.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        for reply in [
            Err("refused".into()),
            Ok(Reply::Json(json!({"id":"routine"}))),
        ] {
            rt.update(|s, _| s.grid.menu = Some(Open::Fill("f1".into())));
            crate::view::market::tests::tap(&mut rt, "grid-fill-b1");
            assert!(rt.state.space.handed.is_none());
            let request = rt.state.space.pending[0].clone();
            let accepted = reply.is_ok();
            assert!(receive(&mut rt.state, request, reply));
            assert_eq!(
                rt.state.space.handed.as_deref(),
                accepted.then_some("Helper")
            );
            assert_eq!(rt.state.space.error.is_some(), !accepted);
        }
    }

    #[test]
    fn handing_over_a_company_table_row_strips_prefix_and_names_company_scope() {
        let path = "company/销售/客户.table";
        let doc = collab::load(
            Kind::Table,
            r#"{"fields":[{"id":"f1","name":"客户","type":"text"},{"id":"f2","name":"负责人","type":"person"}],
                "rows":[{"id":"r9","f1":"星海科技","f2":["小林"]}]}"#,
        )
        .unwrap();
        let reply = json!({
            "generation": "g",
            "kind": "table",
            "writable": true,
            "peers": [{"client": "c1", "name": "同名同事", "cursor": null}],
            "state": B64.encode(collab::state(&doc)),
            "seq": 0
        });
        let link = Arc::new(Link::detached(path, Replica::join(&reply).unwrap()));
        let mut s = State::default();
        s.documents.insert(path.into(), link);
        s.bots = vec![
            json!({"id": "b1", "name": "销售助手"}),
            json!({"id": "b2", "name": "同名同事"}),
        ];
        s.space.begin(Some(1));
        let after = json!(["小林", "销售助手", "同名同事"]);
        hand_over(&mut s, path, "r9", &["小林".into()], Some(&after));
        let sent: Vec<(String, String)> = s
            .space
            .pending
            .iter()
            .filter_map(|r| match &r.op {
                super::super::Op::Tell { bot, text } => Some((bot.clone(), text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "b1");
        assert!(sent[0].1.contains("公司空间"), "{}", sent[0].1);
        assert!(sent[0].1.contains("「销售/客户.table」"), "{}", sent[0].1);
        assert!(
            !sent[0].1.contains("company/销售/客户.table"),
            "{}",
            sent[0].1
        );
        assert!(sent[0].1.contains(r#"scope: "company""#), "{}", sent[0].1);
        assert!(sent[0].1.contains("- 这一行的 id：r9"), "{}", sent[0].1);
    }

    #[test]
    fn edits_from_the_grid_land_in_the_shared_table() {
        let (mut s, link) = opened(
            r#"{"fields":[{"id":"f1","name":"名称","type":"text"},{"id":"f2","name":"数量","type":"number"},
                {"id":"f3","name":"好了","type":"check"}],"rows":[{"id":"r1","f1":"苹果"}]}"#,
        );
        let p = "mine/t.table";
        // Typed into a number cell: refused while it is not a number, kept once it is.
        choose(&mut s, p, Some(("r1".into(), "f2".into())));
        start(&mut s, p, Some("x"));
        assert!(!commit(&mut s, p));
        s.grid.typing.as_mut().unwrap().focused = false;
        choose(&mut s, p, Some(("r1".into(), "f1".into())));
        assert_eq!(s.grid.at, Some(("r1".into(), "f2".into())));
        let edit = s.grid.typing.as_mut().unwrap();
        assert_eq!(edit.text, "x");
        assert!(edit.focused);
        edit.replace_text("12");
        choose(&mut s, p, Some(("r1".into(), "f1".into())));
        assert_eq!(s.grid.at, Some(("r1".into(), "f1".into())));
        assert!(s.grid.typing.is_none());
        assert_eq!(now(&link).rows[0].cells["f2"], json!(12));
        // Return on a check cell ticks it, again unticks it.
        choose(&mut s, p, Some(("r1".into(), "f3".into())));
        start(&mut s, p, None);
        assert_eq!(now(&link).rows[0].cells["f3"], json!(true));
        start(&mut s, p, None);
        assert!(!now(&link).rows[0].cells.contains_key("f3"));
        // A field turned into a choice, then removed.
        s.grid.name = TextEdit::new("名字");
        s.grid.menu = Some(Open::Field("f1".into()));
        dismiss(&mut s, p);
        assert_eq!(now(&link).fields[0].name, "名字");
        change(&s, p, &[Edit::DeleteField("f2".into())]);
        assert_eq!(now(&link).fields.len(), 2);
        // What moved this caret goes out with the change.
        let body = link
            .shared
            .lock()
            .unwrap()
            .replica
            .as_mut()
            .unwrap()
            .outgoing(Some(caret(&s.grid)))
            .unwrap();
        assert_eq!(body["cursor"], json!({"row": "r1", "field": "f3"}));
        assert!(body["update"].is_string());
    }

    #[test]
    fn a_read_only_table_takes_no_edits() {
        let (mut s, link) =
            opened(r#"{"fields":[{"id":"f1","name":"名称","type":"text"}],"rows":[{"id":"r1"}]}"#);
        link.shared
            .lock()
            .unwrap()
            .replica
            .as_mut()
            .unwrap()
            .writable = false;
        choose(&mut s, "mine/t.table", Some(("r1".into(), "f1".into())));
        start(&mut s, "mine/t.table", None);
        assert!(s.grid.typing.is_none());
        change(&s, "mine/t.table", &[Edit::DeleteRow("r1".into())]);
        assert_eq!(now(&link).rows.len(), 1);
    }

    #[test]
    fn the_view_orders_rows_new_rows_stay_in_sight_and_files_come_in() {
        let (mut s, link) = opened(
            r#"{"fields":[{"id":"f1","name":"名称","type":"text"},{"id":"f2","name":"状态","type":"select","options":["待办","完成"]},
                {"id":"f3","name":"附件","type":"file"},{"id":"f4","name":"负责人","type":"person"}],
                "rows":[{"id":"r1","f1":"甲","f2":"完成"},{"id":"r2","f1":"乙","f2":"待办"},{"id":"r3","f1":"丙"}]}"#,
        );
        let p = "mine/t.table";
        set_view(&mut s, p, |v, _| {
            v.group = Some("f2".into());
            v.filters = vec![table::Filter {
                field: "f1".into(),
                value: "乙".into(),
            }];
        });
        let t = now(&link);
        assert_eq!(lines(&t), [Line::Group("待办".into(), 1), Line::Row(1, 1)]);
        s.grid.at = Some(("r2".into(), "f1".into()));
        assert_eq!(order(&t), [1]);
        // A new row takes what the filter and the board column ask for.
        assert_eq!(
            fresh(&t, Some(("f2", "完成"))),
            json!({"f1": "乙", "f2": "完成"})
                .as_object()
                .unwrap()
                .clone()
        );
        // Two filters on one list field: the new row has both.
        let mut two = t.clone();
        two.view.filters = ["甲", "乙"]
            .map(|value| table::Filter {
                field: "f4".into(),
                value: value.into(),
            })
            .to_vec();
        assert_eq!(fresh(&two, None)["f4"], json!(["甲", "乙"]));
        // Each file chosen for an attachment cell lands in it.
        let cell = || (p.to_owned(), "r1".to_owned(), "f3".to_owned());
        uploaded(&mut s, cell(), &json!({"name": "合同.pdf"}));
        uploaded(&mut s, cell(), &json!({"name": "报价.pdf"}));
        assert_eq!(
            now(&link).rows[0].cells["f3"],
            json!(["合同.pdf", "报价.pdf"])
        );
        // What the view shows goes out as CSV, files by name.
        let data = Rows {
            path: p.into(),
            lines: Rc::new(Vec::new()),
            table: Rc::new(now(&link)),
            writable: true,
            peers: HashMap::new(),
            people: Vec::new(),
            linked: HashMap::new(),
            kit: crate::theme::kit(false),
        };
        set_view(&mut s, p, |v, _| v.filters.clear());
        let file = export(&Rows {
            table: Rc::new(now(&link)),
            ..data
        });
        assert_eq!(
            table::read_csv(&file)[..3],
            [
                vec!["名称", "状态", "附件", "负责人"],
                vec!["乙", "待办", "", ""],
                vec!["甲", "完成", "合同.pdf, 报价.pdf", ""],
            ]
        );
    }

    fn key(rt: &mut rune::Runtime<State>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn cell_of(rt: &rune::Runtime<State>, row: usize, field: &str) -> Option<Value> {
        let link = rt.state.documents["mine/进货.table"].clone();
        now(&link).rows[row].cells.get(field).cloned()
    }

    #[test]
    fn arrow_keys_reveal_a_grid_cell_after_its_row_was_unmounted() {
        let rows: Vec<_> = (1..=200).map(|i| json!({"id": format!("r{i}")})).collect();
        let (mut s, _link) = opened(
            &json!({
                "fields": [{"id": "f1", "name": "Name", "type": "text"}],
                "rows": rows
            })
            .to_string(),
        );
        let path = "mine/t.table";
        s.grid.alone = Some(path.into());
        s.grid.at = Some(("r1".into(), "f1".into()));
        let mut rt = rune::Runtime::new(
            s,
            |s, _| view(s, &crate::theme::kit(false), "mine/t.table", 28.0).0,
            (720., 480.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.update(|_, tx| tx.scroll_to_bottom_instant("grid-scroll"));
        rt.frame(0.);
        rt.settle_all();
        assert!(rt.find("grid-cell-r2-f1").is_none());
        rt.update(|s, tx| {
            assert!(keys(
                s,
                path,
                &KeyEvent {
                    key: Key::Down,
                    mods: rune::Mods::default()
                },
                tx
            ));
        });
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("grid-cell-r2-f1").is_some());
    }

    #[test]
    fn a_file_uploaded_after_its_table_was_left_goes_in_when_it_is_open() {
        let (mut s, link) =
            opened(r#"{"fields":[{"id":"f3","name":"附件","type":"file"}],"rows":[{"id":"r1"}]}"#);
        let p = "mine/t.table";
        let open = s.documents.remove(p).unwrap();
        let cell = (p.to_owned(), "r1".to_owned(), "f3".to_owned());
        uploaded(&mut s, cell.clone(), &json!({"name": "合同.pdf"}));
        assert_eq!(s.grid.waiting.len(), 1);
        s.documents.insert(p.into(), open);
        attach_waiting(&mut s);
        assert!(s.grid.waiting.is_empty());
        assert_eq!(now(&link).rows[0].cells["f3"], json!(["合同.pdf"]));
        // A field no longer for files takes nothing.
        let empty = Edit::Cell {
            row: "r1".into(),
            field: "f3".into(),
            value: None,
        };
        change(&s, p, &[empty]);
        let mut text = field_of(&s, p, "f3").unwrap().1;
        text.kind = "text".into();
        change(&s, p, &[Edit::PutField(text)]);
        uploaded(&mut s, cell, &json!({"name": "报价.pdf"}));
        assert!(s.grid.waiting.is_empty());
        assert_eq!(now(&link).rows[0].cells.get("f3"), None);
    }

    #[test]
    fn a_long_linked_table_keeps_what_is_linked_first_and_finds_the_rest() {
        let rows: Vec<String> = (0..205)
            .map(|i| format!(r#"{{"id":"r{i}","f1":"第{i}"}}"#))
            .collect();
        let (_, other) = opened(&format!(
            r#"{{"fields":[{{"id":"f1","name":"名称","type":"text"}}],"rows":[{}]}}"#,
            rows.join(",")
        ));
        let (mut s, link) = opened(
            r#"{"fields":[{"id":"l","name":"关联","type":"link","options":["o.table"]}],"rows":[{"id":"a"}]}"#,
        );
        let field = now(&link).fields[0].clone();
        let data = Rows {
            path: "mine/t.table".into(),
            lines: Rc::new(Vec::new()),
            table: Rc::new(now(&link)),
            writable: true,
            peers: HashMap::new(),
            people: Vec::new(),
            linked: HashMap::from([("l".to_owned(), Rc::new(now(&other)))]),
            kit: crate::theme::kit(false),
        };
        let picked = ["r204".to_owned()];
        let found = choices(&s, &data, &field, &picked);
        assert_eq!((found.len(), found[0].0.as_str()), (200, "r204"));
        s.grid.name = TextEdit::new("第203");
        let ids: Vec<String> = choices(&s, &data, &field, &picked)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, ["r204", "r203"]);

        // So does a folder of more than 200 files for an attachment field.
        let files: Vec<Value> = (0..205)
            .map(|i| json!({"name": format!("第{i}.pdf"), "kind": "file"}))
            .collect();
        s.space.listings.insert("mine".into(), Ok((files, false)));
        let mut field = field;
        field.kind = "file".into();
        s.grid.name = TextEdit::default();
        let picked = ["第204.pdf".to_owned()];
        let found = choices(&s, &data, &field, &picked);
        assert_eq!((found.len(), found[0].0.as_str()), (200, "第204.pdf"));
        s.grid.name = TextEdit::new("第203");
        let names: Vec<String> = choices(&s, &data, &field, &picked)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["第204.pdf", "第203.pdf"]);
    }

    #[test]
    fn the_table_and_the_board_scroll_sideways_with_bars() {
        for set in [
            crate::fixtures::space_table,
            crate::fixtures::space_table_board,
        ] {
            let mut s = State::default();
            set(&mut s);
            let mut rt = rune::Runtime::new(
                s,
                crate::fixtures::window,
                (720.0, 800.0),
                rune::Env::new(false, 1.0),
            );
            for _ in 0..4 {
                rt.frame(0.0);
            }
            assert!(rt.presented("grid-scroll").is_some());
            assert!(rt.presented("grid-scroll-scroll-area").is_some());
            assert!(rt.find("grid-scroll-scroll-area/scroll-bar-x").is_some());
        }
    }

    #[test]
    fn the_sort_pill_says_which_way_it_sorts() {
        let mut s = State::default();
        crate::fixtures::space_table_view(&mut s);
        let mut rt = rune::Runtime::new(
            s,
            crate::fixtures::window,
            (1180.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        fn heard(node: &rune::rune_json::Value) -> Option<String> {
            if node["key"] == "grid-sort" {
                return node["name"].as_str().map(str::to_owned);
            }
            node["children"].as_array()?.iter().find_map(heard)
        }
        assert_eq!(
            heard(&rt.accessibility_json()).as_deref(),
            Some("排序：数量，降序")
        );
        rt.update(|s, _| {
            set_view(s, "mine/进货.table", |v, _| {
                if let Some(sort) = &mut v.sort {
                    sort.desc = false;
                }
            })
        });
        rt.frame(0.0);
        assert_eq!(
            heard(&rt.accessibility_json()).as_deref(),
            Some("排序：数量，升序")
        );
    }

    #[test]
    fn the_card_says_how_saving_its_rows_went() {
        let mut s = State::default();
        crate::fixtures::space_table(&mut s);
        let path = s.grid.alone.take().unwrap();
        s.space.shown = Some(json!({"path": path, "name": "采购.table", "kind": "table"}));
        s.panel = Some(super::super::CARD.into());
        let mut rt = rune::Runtime::new(
            s,
            crate::view::view,
            (1180.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        for _ in 0..4 {
            rt.frame(0.0);
        }
        // No file is saved in a test, so the rows are copied.
        crate::view::market::tests::tap(&mut rt, "grid-csv");
        let copied = clipboard.text().unwrap();
        assert!(copied.starts_with("名称,") && copied.contains("苹果"));
        rt.update(|s, _| s.error = Some("保存文件没有完成，请重试。".into()));
        rt.frame(0.0);
        for (key, words) in [
            ("grid-csv-notice", tr("已复制 CSV 到剪贴板")),
            ("grid-csv-error", tr("保存文件没有完成，请重试。")),
        ] {
            let on_card = rt.elements().iter().any(|e| {
                e.path.contains(super::super::CARD)
                    && e.path.contains(key)
                    && e.text.as_deref() == Some(words.as_str())
            });
            assert!(on_card, "missing {key}");
        }
    }

    #[test]
    fn the_grid_is_typed_into_and_walked_with_keys() {
        let mut s = State::default();
        crate::fixtures::space_table(&mut s);
        s.grid.at = None;
        let mut rt = rune::Runtime::new(
            s,
            crate::fixtures::window,
            (1180.0, 800.0),
            rune::Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("grid-cell-r1-f1").expect("the first cell");
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        }
        rt.frame(0.0);
        assert_eq!(
            rt.state.grid.typing.as_ref().map(|e| e.text.as_str()),
            Some("苹果")
        );
        rt.ime(rune::Ime::Commit("青苹果".into()));
        rt.frame(0.0);
        key(&mut rt, Key::Enter);
        assert!(rt.state.grid.typing.is_none());
        assert_eq!(cell_of(&rt, 0, "f1"), Some(json!("青苹果")));
        key(&mut rt, Key::Right);
        assert_eq!(rt.state.grid.at, Some(("r1".into(), "f2".into())));
        key(&mut rt, Key::Enter);
        rt.ime(rune::Ime::Commit("99".into()));
        rt.frame(0.0);
        key(&mut rt, Key::Escape);
        assert_eq!(cell_of(&rt, 0, "f2"), Some(json!(12)));
        for _ in 0..4 {
            key(&mut rt, Key::Right);
        }
        key(&mut rt, Key::Down);
        assert_eq!(rt.state.grid.at, Some(("r2".into(), "f6".into())));
        key(&mut rt, Key::Enter);
        assert_eq!(cell_of(&rt, 1, "f6"), Some(json!(true)));
        for _ in 0..3 {
            key(&mut rt, Key::Left);
        }
        key(&mut rt, Key::Enter);
        assert!(matches!(rt.state.grid.menu, Some(Open::Pick { .. })));
        let (x, y) = rt.find("grid-option-2").expect("完成");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(cell_of(&rt, 1, "f3"), Some(json!("完成")));
        assert!(rt.state.grid.menu.is_none());
    }
}
