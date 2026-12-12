//! A data table file: fields and rows in JSON. In the shared document both are kept by id with an
//! order number, so two people's changes to different cells, rows or fields all stay, and two
//! rows added at once both land at the end.
use serde::{Deserialize, Serialize};
use serde_json::{Map as Object, Value};
use std::collections::HashSet;
use std::sync::Arc;
use yrs::any::Number;
use yrs::{Any, Doc, Map, MapPrelim, MapRef, Out, ReadTxn, Transact, TransactionMut};

pub const EXTENSION: &str = ".table";
pub const TYPES: [&str; 9] = [
    "text", "number", "select", "multi", "date", "check", "person", "file", "link",
];
pub const FIELD_LIMIT: usize = 100;
pub const ROW_LIMIT: usize = 10_000;
/// Where a field or row sits; never a field id (those start with `f`).
const ORDER: &str = "_o";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Table {
    #[serde(default)]
    pub fields: Vec<Field>,
    #[serde(default)]
    pub rows: Vec<Row>,
    /// How everyone sees it: the same for all, so it lives in the file.
    #[serde(default, skip_serializing_if = "View::is_empty")]
    pub view: View,
}

/// Sort, filters, grouping and the board, by field id. What names a field that is gone is
/// dropped when the table is read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct View {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<Sort>,
    /// A row shows when it matches every one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<Filter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Cards in columns, one for each choice of `group`, which is then a `select` field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub board: bool,
}

impl View {
    pub fn is_empty(&self) -> bool {
        *self == View::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sort {
    pub field: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub desc: bool,
}

/// A `check` field matches `"true"` or `"false"`; `select` its choice; `multi`, `person`,
/// `file` and `link` one of their words; the rest any cell holding `value`, case aside.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    pub field: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default = "plain")]
    pub kind: String,
    /// The choices of a `select` or `multi` field; for `link`, the one table it links to, by
    /// its file name in the same folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

fn plain() -> String {
    "text".into()
}

/// A row's cells by field id. An empty cell is left out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub id: String,
    #[serde(flatten)]
    pub cells: Object<String, Value>,
}

/// A new field or row id, unique enough for one table.
pub fn new_id(prefix: char) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    format!("{prefix}{:010x}", hasher.finish() & 0xff_ffff_ffff)
}

/// A table file. An empty one is an empty table; anything else must be the JSON below, and is
/// cleaned up: unknown types read as text, cells of unknown fields and empty cells go away.
pub fn parse(text: &str) -> Result<Table, String> {
    if text.trim().is_empty() {
        return Ok(Table::default());
    }
    let mut table: Table =
        serde_json::from_str(text).map_err(|e| format!("Not a table file: {e}"))?;
    normalize(&mut table);
    Ok(table)
}

pub fn to_text(table: &Table) -> String {
    let mut clean = table.clone();
    normalize(&mut clean);
    serde_json::to_string_pretty(&clean).expect("A table serializes") + "\n"
}

pub fn normalize(table: &mut Table) {
    let mut seen = HashSet::new();
    table
        .fields
        .retain(|f| !f.id.is_empty() && f.id != ORDER && f.id != "id" && seen.insert(f.id.clone()));
    table.fields.truncate(FIELD_LIMIT);
    for field in &mut table.fields {
        if !TYPES.contains(&field.kind.as_str()) {
            field.kind = plain();
        }
        field.name = field.name.trim().to_owned();
        let mut options = HashSet::new();
        field
            .options
            .retain(|o| !o.trim().is_empty() && options.insert(o.clone()));
        match field.kind.as_str() {
            "select" | "multi" => {}
            "link" => {
                field
                    .options
                    .retain(|o| o.ends_with(EXTENSION) && !o.contains(['/', '\\']));
                field.options.truncate(1);
            }
            _ => field.options.clear(),
        }
    }
    let (fields, view) = (&table.fields, &mut table.view);
    let kind = |id: &str| fields.iter().find(|f| f.id == id).map(|f| f.kind.as_str());
    view.sort = view.sort.take().filter(|s| kind(&s.field).is_some());
    view.filters
        .retain(|f| kind(&f.field).is_some() && !f.value.trim().is_empty());
    view.filters.truncate(FIELD_LIMIT);
    view.group = view.group.take().filter(|g| kind(g).is_some());
    view.board = view.board && view.group.as_deref().and_then(kind) == Some("select");
    let mut seen = HashSet::new();
    table
        .rows
        .retain(|r| !r.id.is_empty() && seen.insert(r.id.clone()));
    table.rows.truncate(ROW_LIMIT);
    for row in &mut table.rows {
        let cells = std::mem::take(&mut row.cells);
        row.cells = table
            .fields
            .iter()
            .filter_map(|f| Some((f.id.clone(), cell(f, cells.get(&f.id)?.clone())?)))
            .collect();
    }
}

/// A value as `field` keeps it, or `None` for an empty cell.
pub fn cell(field: &Field, value: Value) -> Option<Value> {
    let text = |value: Value| match value {
        Value::String(s) => Some(s),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    };
    match field.kind.as_str() {
        "number" => {
            let n = match value {
                Value::Number(n) => n.as_f64()?,
                Value::String(s) => s.trim().replace([',', '，'], "").parse().ok()?,
                _ => return None,
            };
            number(n)
        }
        "check" => matches!(value, Value::Bool(true)).then_some(Value::Bool(true)),
        kind if listed(kind) => {
            let mut picked: Vec<String> = match value {
                Value::Array(items) => items.into_iter().filter_map(text).collect(),
                other => text(other).into_iter().collect(),
            };
            picked.retain(|s| !s.trim().is_empty());
            let mut seen = HashSet::new();
            picked.retain(|s| seen.insert(s.clone()));
            (!picked.is_empty()).then(|| Value::from(picked))
        }
        _ => text(value).filter(|s| !s.is_empty()).map(Value::String),
    }
}

/// Kinds whose cell is a list of words: choices, names, file paths, linked row ids.
pub fn listed(kind: &str) -> bool {
    matches!(kind, "multi" | "person" | "file" | "link")
}

/// What a cell says as words, for sorting, grouping, filtering and CSV. A list is joined with
/// `, `; a ticked `check` is `✓`.
pub fn words(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(true)) => "✓".into(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

fn matches(field: &Field, value: Option<&Value>, wanted: &str) -> bool {
    let wanted = wanted.trim();
    match field.kind.as_str() {
        "check" => (value == Some(&Value::Bool(true))) == (wanted == "true"),
        "select" => words(value) == wanted,
        kind if listed(kind) => value
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|i| i.as_str() == Some(wanted))),
        _ => words(value).to_lowercase().contains(&wanted.to_lowercase()),
    }
}

/// Empty cells go last whichever way it is sorted.
fn compare(field: &Field, a: Option<&Value>, b: Option<&Value>) -> std::cmp::Ordering {
    let key = |v: Option<&Value>| -> Option<(f64, String)> {
        let v = v?;
        Some(match field.kind.as_str() {
            "number" => (v.as_f64()?, String::new()),
            "check" => (0.0, String::new()),
            "select" => {
                let at = field.options.iter().position(|o| v.as_str() == Some(o));
                (at.map_or(f64::MAX, |i| i as f64), words(Some(v)))
            }
            _ => (0.0, words(Some(v)).to_lowercase()),
        })
    };
    match (key(a), key(b)) {
        (Some(a), Some(b)) => a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// The rows the view shows, in its order, as indexes into `table.rows`.
pub fn shown(table: &Table) -> Vec<usize> {
    let field = |id: &str| table.fields.iter().find(|f| f.id == id);
    let mut shown: Vec<usize> = (0..table.rows.len())
        .filter(|&i| {
            table.view.filters.iter().all(|f| {
                field(&f.field)
                    .is_none_or(|spec| matches(spec, table.rows[i].cells.get(&f.field), &f.value))
            })
        })
        .collect();
    if let Some((sort, spec)) = table
        .view
        .sort
        .as_ref()
        .and_then(|sort| Some((sort, field(&sort.field)?)))
    {
        shown.sort_by(|&a, &b| {
            let (a, b) = (
                table.rows[a].cells.get(&spec.id),
                table.rows[b].cells.get(&spec.id),
            );
            let empty = (a.is_none(), b.is_none());
            let order = compare(spec, a, b);
            if sort.desc && empty == (false, false) {
                order.reverse()
            } else {
                order
            }
        });
    }
    shown
}

/// `rows` (from [`shown`]) by what the grouping field says, in order: a `select` field's
/// choices, every one even when empty, then the empty cells; any other field the words in the
/// order they first appear. Without grouping, one group named `""`.
pub fn groups(table: &Table, rows: &[usize]) -> Vec<(String, Vec<usize>)> {
    let Some(spec) = table
        .view
        .group
        .as_ref()
        .and_then(|id| table.fields.iter().find(|f| f.id == *id))
    else {
        return vec![(String::new(), rows.to_vec())];
    };
    let mut groups: Vec<(String, Vec<usize>)> = match spec.kind.as_str() {
        "select" => spec
            .options
            .iter()
            .map(|o| (o.clone(), Vec::new()))
            .collect(),
        _ => Vec::new(),
    };
    let mut empty = Vec::new();
    for &i in rows {
        let said = words(table.rows[i].cells.get(&spec.id));
        if said.is_empty() {
            empty.push(i);
            continue;
        }
        match groups.iter_mut().find(|(name, _)| *name == said) {
            Some((_, list)) => list.push(i),
            None => groups.push((said, vec![i])),
        }
    }
    if !empty.is_empty() {
        groups.push((String::new(), empty));
    }
    groups
}

/// Whole numbers stay whole in the file.
fn number(n: f64) -> Option<Value> {
    if !n.is_finite() {
        return None;
    }
    Some(if n.fract() == 0.0 && n.abs() < 9e15 {
        Value::from(n as i64)
    } else {
        Value::from(n)
    })
}

fn any(value: &Value) -> Any {
    match value {
        Value::Bool(b) => Any::Bool(*b),
        Value::Number(n) => Any::Number(match n.as_i64() {
            Some(i) => Number::Int(i),
            None => Number::Float(n.as_f64().unwrap_or_default()),
        }),
        Value::String(s) => Any::String(Arc::from(s.as_str())),
        Value::Array(items) => Any::Array(items.iter().map(any).collect()),
        Value::Object(map) => Any::Map(Arc::new(
            map.iter().map(|(k, v)| (k.clone(), any(v))).collect(),
        )),
        Value::Null => Any::Null,
    }
}

fn json(value: &Any) -> Value {
    match value {
        Any::Bool(b) => Value::Bool(*b),
        Any::Number(Number::Int(n)) => Value::from(*n),
        Any::Number(Number::Float(n)) => number(*n).unwrap_or(Value::Null),
        Any::String(s) => Value::String(s.to_string()),
        Any::Array(items) => Value::Array(items.iter().map(json).collect()),
        Any::Map(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), json(v))).collect()),
        Any::Null | Any::Undefined | Any::Buffer(_) => Value::Null,
    }
}

fn roots(doc: &Doc) -> (MapRef, MapRef) {
    (
        doc.get_or_insert_map("fields"),
        doc.get_or_insert_map("rows"),
    )
}

/// The view's parts by key, so two people changing the sort and a filter both keep theirs.
fn view_root(doc: &Doc) -> MapRef {
    doc.get_or_insert_map("view")
}

fn view_of<T: ReadTxn>(txn: &T, map: &MapRef) -> View {
    serde_json::from_value(Value::Object(values(txn, map))).unwrap_or_default()
}

fn view_values(view: &View) -> Vec<(String, Value)> {
    match serde_json::to_value(view) {
        Ok(Value::Object(map)) => map.into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The entries of `fields` or `rows`, in their order.
fn entries<T: ReadTxn>(txn: &T, map: &MapRef) -> Vec<(String, MapRef)> {
    let mut found: Vec<(f64, String, MapRef)> = map
        .iter(txn)
        .filter_map(|(id, value)| match value {
            Out::YMap(entry) => {
                let order = match entry.get(txn, ORDER) {
                    Some(Out::Any(Any::Number(n))) => float(n),
                    _ => f64::MAX,
                };
                Some((order, id.to_owned(), entry))
            }
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    found
        .into_iter()
        .map(|(_, id, entry)| (id, entry))
        .collect()
}

fn values<T: ReadTxn>(txn: &T, entry: &MapRef) -> Object<String, Value> {
    entry
        .iter(txn)
        .filter(|(key, _)| *key != ORDER)
        .filter_map(|(key, value)| match value {
            Out::Any(value) => Some((key.to_owned(), json(&value))),
            _ => None,
        })
        .collect()
}

/// The table the document holds, cleaned up as [`parse`] does.
pub fn read(doc: &Doc) -> Table {
    let (fields, rows) = roots(doc);
    let view = view_root(doc);
    let txn = doc.transact();
    let mut table = Table {
        view: view_of(&txn, &view),
        fields: entries(&txn, &fields)
            .into_iter()
            .map(|(id, entry)| field_of(&txn, &id, &entry))
            .collect(),
        rows: entries(&txn, &rows)
            .into_iter()
            .map(|(id, entry)| Row {
                id,
                cells: values(&txn, &entry),
            })
            .collect(),
    };
    normalize(&mut table);
    table
}

fn field_values(field: &Field) -> Vec<(String, Value)> {
    let mut v = vec![
        ("name".to_owned(), Value::from(field.name.clone())),
        ("type".to_owned(), Value::from(field.kind.clone())),
    ];
    if !field.options.is_empty() {
        v.push(("options".to_owned(), Value::from(field.options.clone())));
    }
    v
}

/// Makes `entry` hold exactly `wanted` and sit at `order`.
fn put(txn: &mut TransactionMut, entry: &MapRef, mut wanted: Vec<(String, Value)>, order: f64) {
    wanted.push((ORDER.to_owned(), Value::from(order)));
    exact(txn, entry, wanted);
}

/// Makes `entry` hold exactly `wanted`, touching only what differs.
fn exact(txn: &mut TransactionMut, entry: &MapRef, wanted: Vec<(String, Value)>) {
    let keys: Vec<String> = entry.keys(txn).map(str::to_owned).collect();
    for key in keys {
        if !wanted.iter().any(|(k, _)| *k == key) {
            entry.remove(txn, &key);
        }
    }
    for (key, value) in wanted {
        let value = any(&value);
        if entry.get(txn, &key) != Some(Out::Any(value.clone())) {
            entry.insert(txn, key, value);
        }
    }
}

/// Makes `map` hold `wanted`, in that order, touching only what differs.
fn sync(txn: &mut TransactionMut, map: &MapRef, wanted: Vec<(String, Vec<(String, Value)>)>) {
    let keep: HashSet<_> = wanted.iter().map(|(id, _)| id.as_str()).collect();
    let removed: Vec<_> = map
        .keys(txn)
        .filter(|id| !keep.contains(id))
        .map(str::to_owned)
        .collect();
    for id in removed {
        map.remove(txn, &id);
    }
    for (index, (id, values)) in wanted.into_iter().enumerate() {
        let entry = match map.get(txn, &id) {
            Some(Out::YMap(entry)) => entry,
            _ => map.insert(txn, id, MapPrelim::default()),
        };
        put(txn, &entry, values, index as f64);
    }
}

/// Makes the document hold `target`, and returns the update.
pub fn write(doc: &Doc, target: &Table) -> Vec<u8> {
    let mut target = target.clone();
    normalize(&mut target);
    let (fields, rows) = roots(doc);
    let view = view_root(doc);
    let mut txn = doc.transact_mut();
    sync(
        &mut txn,
        &fields,
        target
            .fields
            .iter()
            .map(|f| (f.id.clone(), field_values(f)))
            .collect(),
    );
    sync(
        &mut txn,
        &rows,
        target
            .rows
            .into_iter()
            .map(|r| (r.id, r.cells.into_iter().collect()))
            .collect(),
    );
    exact(&mut txn, &view, view_values(&target.view));
    txn.encode_update_v1()
}

/// One person's edit, as the grid or a Bot makes it.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// A cell, emptied with `None`. Values are cleaned up for the field's type.
    Cell {
        row: String,
        field: String,
        value: Option<Value>,
    },
    /// A new row after `after`, or at the end.
    AddRow {
        id: String,
        after: Option<String>,
        cells: Object<String, Value>,
    },
    DeleteRow(String),
    /// A new field at the end, or new name, type or options for one.
    PutField(Field),
    DeleteField(String),
    /// The whole view; parts naming fields that are gone are dropped.
    View(View),
}

fn float(n: Number) -> f64 {
    match n {
        Number::Int(n) => n as f64,
        Number::Float(n) => n,
    }
}

fn order<T: ReadTxn>(txn: &T, entry: &MapRef) -> f64 {
    match entry.get(txn, ORDER) {
        Some(Out::Any(Any::Number(n))) => float(n),
        _ => 0.0,
    }
}

/// Applies `edits` in one change and returns its update; edits naming what is gone are skipped.
pub fn edit(doc: &Doc, edits: &[Edit]) -> Vec<u8> {
    let (fields, rows) = roots(doc);
    let view = view_root(doc);
    let mut txn = doc.transact_mut();
    // Consecutive appends share a transaction, so only the first needs to find the tail.
    let mut next_append = None;
    let mut specs = None;
    for edit in edits {
        if !matches!(edit, Edit::AddRow { after: None, .. }) {
            next_append = None;
            specs = None;
        }
        match edit {
            Edit::Cell { row, field, value } => {
                let Some(Out::YMap(entry)) = rows.get(&txn, row) else {
                    continue;
                };
                let Some(Out::YMap(spec)) = fields.get(&txn, field) else {
                    continue;
                };
                let spec = field_of(&txn, field, &spec);
                match value.clone().and_then(|v| cell(&spec, v)) {
                    Some(value) => {
                        entry.insert(&mut txn, field.clone(), any(&value));
                    }
                    None => {
                        entry.remove(&mut txn, field);
                    }
                }
            }
            Edit::AddRow { id, after, cells } => {
                if rows.len(&txn) as usize >= ROW_LIMIT || rows.get(&txn, id).is_some() {
                    continue;
                }
                let place = if let Some(place) = next_append {
                    next_append = Some(place + 1.0);
                    place
                } else {
                    let all = entries(&txn, &rows);
                    let at = after
                        .as_ref()
                        .and_then(|after| all.iter().position(|(id, _)| id == after));
                    if let Some(i) = at {
                        let here = order(&txn, &all[i].1);
                        all.get(i + 1)
                            .map_or(here + 1.0, |(_, next)| (here + order(&txn, next)) / 2.0)
                    } else {
                        let place = all.last().map_or(0.0, |(_, last)| order(&txn, last) + 1.0);
                        // A malformed row lacking an order sorts last, even after an append.
                        if all.last().is_none_or(|(_, last)| {
                            matches!(last.get(&txn, ORDER), Some(Out::Any(Any::Number(_))))
                        }) {
                            next_append = Some(place + 1.0);
                        }
                        place
                    }
                };
                let fields = specs.get_or_insert_with(|| {
                    entries(&txn, &fields)
                        .into_iter()
                        .map(|(id, spec)| field_of(&txn, &id, &spec))
                        .collect::<Vec<_>>()
                });
                let entry = rows.insert(&mut txn, id.clone(), MapPrelim::default());
                entry.insert(&mut txn, ORDER, Any::Number(Number::Float(place)));
                for spec in fields {
                    if let Some(value) = cells.get(&spec.id).cloned().and_then(|v| cell(spec, v)) {
                        entry.insert(&mut txn, spec.id.clone(), any(&value));
                    }
                }
            }
            Edit::DeleteRow(id) => {
                rows.remove(&mut txn, id);
            }
            Edit::PutField(field) => {
                let mut one = Table {
                    fields: vec![field.clone()],
                    ..Table::default()
                };
                normalize(&mut one);
                let Some(field) = one.fields.pop() else {
                    continue;
                };
                let entry = match fields.get(&txn, &field.id) {
                    Some(Out::YMap(entry)) => entry,
                    _ if fields.len(&txn) as usize >= FIELD_LIMIT => continue,
                    _ => {
                        let last = entries(&txn, &fields)
                            .last()
                            .map_or(-1.0, |(_, last)| order(&txn, last));
                        let entry = fields.insert(&mut txn, field.id.clone(), MapPrelim::default());
                        entry.insert(&mut txn, ORDER, Any::Number(Number::Float(last + 1.0)));
                        entry
                    }
                };
                let at = order(&txn, &entry);
                put(&mut txn, &entry, field_values(&field), at);
            }
            Edit::DeleteField(id) => {
                fields.remove(&mut txn, id);
            }
            Edit::View(wanted) => {
                let mut one = Table {
                    fields: entries(&txn, &fields)
                        .into_iter()
                        .map(|(id, spec)| field_of(&txn, &id, &spec))
                        .collect(),
                    view: wanted.clone(),
                    ..Table::default()
                };
                normalize(&mut one);
                exact(&mut txn, &view, view_values(&one.view));
            }
        }
    }
    txn.encode_update_v1()
}

fn field_of<T: ReadTxn>(txn: &T, id: &str, spec: &MapRef) -> Field {
    let v = values(txn, spec);
    let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let mut field = Field {
        id: id.to_owned(),
        name: text("name"),
        kind: text("type"),
        options: v
            .get("options")
            .and_then(Value::as_array)
            .map(|o| {
                o.iter()
                    .filter_map(|o| o.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
    };
    if !TYPES.contains(&field.kind.as_str()) {
        field.kind = plain();
    }
    field
}

/// Marks spreadsheet formula prefixes in free text. Numeric cells are handled by the caller.
pub fn safe_csv_text(raw: &str) -> String {
    let trimmed = raw
        .trim_start_matches(|ch: char| ch.is_whitespace() || ch.is_control() || ch == '\u{feff}');
    if raw[..raw.len() - trimmed.len()]
        .chars()
        .any(char::is_control)
        || trimmed.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
    {
        format!("'{raw}")
    } else {
        raw.to_owned()
    }
}

/// `rows` as a CSV file, with a byte order mark so Excel reads it as UTF-8.
pub fn csv(rows: &[Vec<String>]) -> String {
    let mut out = String::from("\u{feff}");
    for row in rows {
        let cells: Vec<String> = row
            .iter()
            .map(|cell| {
                // A record of one empty cell is quoted, or it reads back as a blank line.
                if cell.contains([',', '"', '\n', '\r']) || (row.len() == 1 && cell.is_empty()) {
                    format!("\"{}\"", cell.replace('"', "\"\""))
                } else {
                    cell.clone()
                }
            })
            .collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

/// The records of a CSV file: quoted cells may hold commas, quotes (`""`) and line breaks. Only
/// a line with nothing on it but spaces is skipped: `,` or `""` is a record of empty cells.
pub fn read_csv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut said, mut chars) = (false, false, text.chars().peekable());
    let end = |rows: &mut Vec<Vec<String>>, row: &mut Vec<String>, cell: &mut String, said| {
        if said || !row.is_empty() || !cell.trim().is_empty() {
            row.push(std::mem::take(cell));
            rows.push(std::mem::take(row));
        }
        cell.clear();
    };
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            (true, '"') => quoted = false,
            (true, c) => cell.push(c),
            (false, '"') if cell.is_empty() => (quoted, said) = (true, true),
            (false, ',') => row.push(std::mem::take(&mut cell)),
            (false, '\r') if chars.peek() == Some(&'\n') => {}
            (false, '\n' | '\r') => {
                end(&mut rows, &mut row, &mut cell, said);
                said = false;
            }
            (false, c) => cell.push(c),
        }
    }
    end(&mut rows, &mut row, &mut cell, said);
    rows
}

/// A table from a CSV file whose first line names the fields. A column of numbers only is a
/// `number` field, of `2026-11-21` dates a `date`, of `✓` a `check`; the rest are text.
pub fn from_csv(text: &str) -> Result<Table, String> {
    let mut records = read_csv(text).into_iter();
    let Some(head) = records.next() else {
        return Err("CSV 文件是空的".into());
    };
    let body: Vec<Vec<String>> = records.collect();
    let width = body
        .iter()
        .map(Vec::len)
        .chain([head.len()])
        .max()
        .unwrap_or(0);
    if width > FIELD_LIMIT {
        return Err(format!("表格最多 {FIELD_LIMIT} 列"));
    }
    if body.len() > ROW_LIMIT {
        return Err(format!("表格最多 {ROW_LIMIT} 行"));
    }
    let at = |row: &Vec<String>, c: usize| row.get(c).map_or("", |s| s.trim()).to_owned();
    let date = |s: &str| {
        s.len() == 10
            && s.char_indices().all(|(i, c)| {
                if i == 4 || i == 7 {
                    c == '-'
                } else {
                    c.is_ascii_digit()
                }
            })
    };
    let fields: Vec<Field> = (0..width)
        .map(|c| {
            let said: Vec<String> = body
                .iter()
                .map(|r| at(r, c))
                .filter(|s| !s.is_empty())
                .collect();
            let all =
                |test: &dyn Fn(&str) -> bool| !said.is_empty() && said.iter().all(|s| test(s));
            let probe = Field {
                id: String::new(),
                name: String::new(),
                kind: "number".into(),
                options: Vec::new(),
            };
            let kind = if all(&|s| cell(&probe, Value::from(s)).is_some()) {
                "number"
            } else if all(&date) {
                "date"
            } else if all(&|s| s == "✓") {
                "check"
            } else {
                "text"
            };
            let name = at(&head, c);
            Field {
                id: format!("f{}", c + 1),
                name: if name.is_empty() {
                    (c + 1).to_string()
                } else {
                    name
                },
                kind: kind.into(),
                options: Vec::new(),
            }
        })
        .collect();
    let rows = body
        .iter()
        .enumerate()
        .map(|(i, record)| Row {
            id: format!("r{}", i + 1),
            cells: fields
                .iter()
                .enumerate()
                .filter_map(|(c, f)| {
                    let said = at(record, c);
                    let value = if f.kind == "check" {
                        Value::Bool(said == "✓")
                    } else {
                        Value::from(said)
                    };
                    Some((f.id.clone(), cell(f, value)?))
                })
                .collect(),
        })
        .collect();
    let mut table = Table {
        fields,
        rows,
        ..Table::default()
    };
    normalize(&mut table);
    Ok(table)
}

#[test]
fn batched_appends_keep_the_same_order_as_single_edits() {
    let add = |id: &str, after: Option<&str>| Edit::AddRow {
        id: id.into(),
        after: after.map(str::to_owned),
        cells: Object::new(),
    };
    let edits = [
        add("a", None),
        add("b", None),
        add("b", None),
        add("c", Some("a")),
        add("d", None),
        Edit::DeleteRow("d".into()),
        add("e", None),
        add("f", Some("missing")),
        add("g", None),
    ];
    let batch = Doc::new();
    let single = Doc::new();
    edit(&batch, &edits);
    for change in &edits {
        edit(&single, std::slice::from_ref(change));
    }
    let positions = |doc: &Doc| {
        let (_, rows) = roots(doc);
        let txn = doc.transact();
        entries(&txn, &rows)
            .into_iter()
            .map(|(id, entry)| (id, order(&txn, &entry)))
            .collect::<Vec<_>>()
    };
    assert_eq!(positions(&batch), positions(&single));
}
