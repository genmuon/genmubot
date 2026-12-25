//! An Excel or CSV file opened as the spreadsheet it is (docs/space.md): its sheets,
//! widths, merges, frozen panes and colours as the file draws them. In Space a cell typed into
//! is saved into the file itself, the rest of the file as it was; a chat attachment is only read.
// Known limit: builds every column of each row in sight and looks merges up one by one; a column
// window and a merge map if sheets thousands of columns wide or with thousands of merges lag.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use genmubot_client_core::collab::sheet::{self, Align, Book, Change, Edit, Sheet, VAlign};
use rune::{Color, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::Value;

use super::super::{badge, notice};
use super::{Op, Reply, SpaceState};
use crate::model::State;
use crate::theme::{font, tr};

mod tools;
use tools::{Open, Step, To, Whole};

const KEY: &str = "space-sheet";
/// The row numbers on the left and the column letters on top.
const LEAD: f32 = 48.0;
const HEAD: f32 = 22.0;
/// Room past the last row and column that hold anything, to type into.
const MORE_ROWS: u32 = 50;
const MORE_COLS: u32 = 5;
/// The most cells one save carries (server `space::sheet::EDIT_LIMIT`).
const EDIT_LIMIT: usize = 20_000;
/// The most bytes one save's edits take as JSON, under the server's 4 MiB body with room for
/// the rest of the request (server `space::sheet::BODY_LIMIT`).
const BODY_LIMIT: usize = 4 * 1024 * 1024 - 64 * 1024;
/// The chat attachment shown in the file viewer ("content").
pub(crate) const PREVIEW: &str = "content";
const LOCKED: &str = "这一格属于数组公式，在 Excel 里改";

#[derive(Default)]
pub(crate) struct Doc {
    /// Where it was read from.
    url: String,
    book: Option<Result<Rc<Book>, String>>,
    /// Whether an `Op::Sheet` read for `url` is currently in flight.
    reading: bool,
    /// The sheet shown.
    at: usize,
    /// The chosen cell, and the other corner of what is selected with it.
    cursor: (u32, u32),
    anchor: (u32, u32),
    typing: Option<TextEdit>,
    /// Typed and not sent yet, by sheet name, row and column; drawn over the file.
    waiting: BTreeMap<(String, u32, u32), String>,
    /// On their way to the server: one save at a time, so they land in order.
    sending: Vec<Edit>,
    /// Saved while the file was being read again, for the copy that read brings.
    landed: Vec<Edit>,
    /// Changes of shape and look, each sent alone after what was typed before it, and the one
    /// on its way.
    asks: VecDeque<(Step, To)>,
    asking: Option<tools::Asking>,
    /// The file changed under the copy on screen, which stays until it is read again.
    stale: bool,
    /// The state of the file (`Reply::Sheet`) the copy on screen is.
    seen: Option<String>,
    /// The state what is typed and what can be undone was made on. The server refuses it once
    /// someone moved rows or columns since. Differs from `seen` only when others changed the file
    /// after the last save here. `None` for a server that does not say.
    base: Option<String>,
    /// What is typed was refused for that. It waits for a look at where it stands now, and Retry.
    held: bool,
    /// Cells typed over that held more than their words, each with the state the save that did
    /// it left, and those of them being given back.
    kept: BTreeMap<(String, u32, u32), String>,
    back: BTreeMap<(String, u32, u32), String>,
    /// Rows or columns are moving: nothing is typed until they have.
    moving: bool,
    undo: Vec<Step>,
    redo: Vec<Step>,
    menu: Option<(Open, String)>,
    find: Option<TextEdit>,
    /// A column being dragged to a width.
    sizing: Option<(u32, f32)>,
    error: Option<String>,
}

impl Doc {
    pub(super) fn has_active_preedit(&self) -> bool {
        [&self.typing, &self.find]
            .into_iter()
            .flatten()
            .any(|edit| edit.preedit().is_some())
    }

    /// The connection went: the file is read again, and a save that may not have landed is
    /// waiting again under anything typed since.
    pub(super) fn reconnected(&mut self) {
        let sent = std::mem::take(&mut self.sending);
        unsent(self, sent);
        // The read that starts now leaves after every save already answered.
        self.landed.clear();
        // A change that may or may not have landed shows in what is read.
        self.asks.clear();
        self.forget();
        (self.asking, self.stale, self.moving) = (None, false, false);
        (self.reading, self.seen) = (false, None);
        self.book = None;
        if !self.held {
            self.error = None;
        }
    }

    /// Nothing done so far can be undone any more: its cells may be elsewhere now.
    fn forget(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.kept.clear();
    }

    /// A save landed, and `item` says what it left.
    fn answered(&mut self, item: &Value) {
        self.base = item["version"].as_str().map(str::to_owned);
        if item["behind"] == true {
            // Others changed other cells before it: not on screen yet.
            self.stale = true;
        } else {
            self.seen.clone_from(&self.base);
        }
    }
}

pub(crate) fn is_sheet(item: &Value) -> bool {
    matches!(item["kind"].as_str(), Some("file" | "sheet"))
        && sheet::kind_of(item["name"].as_str().unwrap_or_default()).is_some()
}

/// A chat attachment this opens instead of the web view: where it is read, and its name.
pub(crate) fn attachment(request: &crate::desktop::content::Request) -> Option<(String, String)> {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        use crate::desktop::content::Request;
        let (url, name) = match request {
            Request::File { bot, id, name } => {
                (crate::desktop::content::file_path(bot, id).ok()?, name)
            }
            Request::WorkspaceFile { bot, path, name } => (
                crate::desktop::downloads::workspace_route(bot, path).ok()?,
                name,
            ),
            _ => return None,
        };
        sheet::kind_of(name)?;
        Some((url, name.clone()))
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = request;
        None
    }
}

/// Every frame: reads the sheets on screen, and lets go of the rest once their edits are saved.
pub(crate) fn keep(s: &mut State) {
    let mut wanted = Vec::new();
    if s.panel.as_deref() == Some(super::CARD)
        && let Some(item) = s.space.shown.as_ref().filter(|item| is_sheet(item))
        && let (Some(path), Some(name)) = (item["path"].as_str(), item["name"].as_str())
    {
        wanted.push((path.to_owned(), super::file_route(path), name.to_owned()));
    }
    if s.panel.as_deref() == Some(PREVIEW)
        && let Some((url, name)) = s.content.as_ref().and_then(attachment)
    {
        wanted.push((PREVIEW.to_owned(), url, name));
    }
    // One closed with changes still to send is read until they are.
    for (key, doc) in &s.space.sheets {
        if !doc.asks.is_empty() && !wanted.iter().any(|(k, ..)| k == key) {
            wanted.push((
                key.clone(),
                doc.url.clone(),
                key.rsplit('/').next().unwrap_or(key).to_owned(),
            ));
        }
    }
    // A cell still being typed into when its sheet goes is kept, as Enter would.
    let left: Vec<String> = s
        .space
        .sheets
        .iter()
        .filter(|(key, doc)| doc.typing.is_some() && !wanted.iter().any(|(k, ..)| k == *key))
        .map(|(key, _)| key.clone())
        .collect();
    for key in left {
        commit(s, &key);
    }
    s.space.sheets.retain(|key, doc| {
        wanted.iter().any(|(k, url, _)| k == key && *url == doc.url)
            || !doc.waiting.is_empty()
            || !doc.sending.is_empty()
            || doc.asking.is_some()
            || doc.reading
            || !doc.landed.is_empty()
    });
    for (key, url, name) in wanted {
        match s.space.sheets.get(&key) {
            Some(doc) if doc.url == url && doc.book.is_some() && !doc.stale => continue,
            // Read again after the connection came back, keeping what was typed.
            Some(doc) if doc.url == url => {}
            _ => {
                s.space.sheets.insert(
                    key.clone(),
                    Doc {
                        url: url.clone(),
                        ..Doc::default()
                    },
                );
            }
        }
        if let Some(action) = s.space.queue(Op::Sheet {
            key: key.clone(),
            url,
            name,
        }) {
            if let Some(doc) = s.space.sheets.get_mut(&key) {
                doc.landed.clear();
                (doc.reading, doc.stale) = (true, false);
            }
            s.dispatch(action);
        }
    }
    // Edits left waiting by a dropped connection go once it is back; a failed save waits for
    // Retry instead.
    if s.space.session.is_some() {
        let owed: Vec<String> = s
            .space
            .sheets
            .iter()
            .filter(|(_, doc)| owes(doc))
            .map(|(key, _)| key.clone())
            .collect();
        for key in owed {
            tools::settle(s, &key);
        }
    }
}

/// Whether edits left waiting go now, shown or not.
fn owes(doc: &Doc) -> bool {
    doc.sending.is_empty()
        && doc.asking.is_none()
        && (!doc.waiting.is_empty() && doc.error.is_none() || !doc.asks.is_empty())
}

pub(super) fn loaded(space: &mut SpaceState, key: &str, url: &str, reply: Result<Reply, String>) {
    let Some(doc) = space.sheets.get_mut(key).filter(|doc| doc.url == url) else {
        return;
    };
    doc.reading = false;
    // A save answered while this read was out may be missing from it: the read can have left
    // before the save landed.
    let landed = std::mem::take(&mut doc.landed);
    if let Ok(Reply::Sheet(_, state)) = &reply {
        let other = doc.seen.as_ref().is_some_and(|seen| seen != state);
        if other && !landed.is_empty() {
            // Which of the two it is, the next read tells.
            doc.stale = true;
        } else {
            doc.seen = Some(state.clone());
            if doc.held {
                doc.forget();
            }
            let clean = doc.waiting.is_empty() && doc.sending.is_empty() && doc.typing.is_none();
            if doc.held || doc.base.is_none() || clean && doc.undo.is_empty() && doc.redo.is_empty()
            {
                doc.base = Some(state.clone());
            }
            // Asked for with the other file on screen.
            if other && doc.asks.iter().any(|(step, _)| step.moves()) {
                doc.asks.clear();
                doc.error = Some(tools::CHANGED.into());
            }
        }
    }
    doc.moving = !doc.asks.is_empty() && doc.moving;
    doc.book = Some(match reply {
        Ok(Reply::Sheet(mut book, _)) => {
            book.apply(&landed);
            Ok(Rc::new(*book))
        }
        Ok(_) => Err(tr("打不开")),
        Err(error) => Err(error),
    });
}

/// A save answered: what it carried is the file now, or the error says why not.
pub(super) fn saved(s: &mut State, path: &str, reply: Result<Reply, String>) {
    if s.space
        .sheets
        .get(path)
        .is_some_and(|doc| doc.asking.is_some())
    {
        tools::landed(s, path, reply);
        return;
    }
    if let Some(doc) = s.space.sheets.get_mut(path) {
        let sent = std::mem::take(&mut doc.sending);
        match reply {
            Ok(Reply::Changed(said)) => {
                unsent(doc, sent);
                doc.forget();
                doc.asks.clear();
                (doc.held, doc.stale, doc.moving) = (true, true, false);
                doc.error = Some(said);
                return;
            }
            Ok(reply) => {
                let item = match reply {
                    Reply::Json(item) => item,
                    _ => Value::Null,
                };
                doc.answered(&item);
                for edit in &sent {
                    let cell = (edit.sheet.clone(), edit.row, edit.col);
                    // What was given back holds more than the words put on screen here.
                    doc.stale |= doc.back.contains_key(&cell);
                    let left = item["version"].as_str().filter(|_| item["kept"] == true);
                    if let Some(left) = left {
                        doc.kept.insert(cell.clone(), left.to_owned());
                    }
                    // Undone already, while it was on its way: given back with the next save.
                    match left.filter(|_| doc.waiting.contains_key(&cell)) {
                        Some(left) => doc.back.insert(cell, left.to_owned()),
                        None if !doc.waiting.contains_key(&cell) => doc.back.remove(&cell),
                        None => None,
                    };
                }
                if let Some(Ok(book)) = &mut doc.book {
                    Rc::make_mut(book).apply(&sent);
                }
                // Being read again: kept for the copy that read brings.
                if doc.reading {
                    doc.landed.extend(sent);
                }
            }
            Err(error) => {
                // Kept on screen to send again, under anything typed since; the next edit or
                // Retry sends them, Discard drops them.
                unsent(doc, sent);
                doc.error = Some(error);
                doc.asks.clear();
                doc.moving = false;
                return;
            }
        }
    }
    tools::settle(s, path);
}

fn unsent(doc: &mut Doc, sent: Vec<Edit>) {
    for edit in sent {
        doc.waiting
            .entry((edit.sheet, edit.row, edit.col))
            .or_insert(edit.value);
    }
}

/// What a cell says now: typed and not saved yet, or as the file has it.
fn input_of<'a>(doc: &'a Doc, sheet: &'a Sheet, at: (u32, u32)) -> Cow<'a, str> {
    typed_at(doc, &sheet.name, at).map_or_else(
        || Cow::Borrowed(sheet.cells.get(&at).map_or("", |cell| cell.input.as_str())),
        Cow::Borrowed,
    )
}

fn typed_at<'a>(doc: &'a Doc, sheet: &str, (row, col): (u32, u32)) -> Option<&'a str> {
    if let Some(value) = doc.waiting.get(&(sheet.to_owned(), row, col)) {
        return Some(value);
    }
    doc.sending
        .iter()
        .rev()
        .find(|e| e.sheet == sheet && e.row == row && e.col == col)
        .map(|e| e.value.as_str())
}

fn book_of(s: &State, key: &str) -> Option<Rc<Book>> {
    match &s.space.sheets.get(key)?.book {
        Some(Ok(book)) => Some(book.clone()),
        _ => None,
    }
}

/// These cells set to what was typed, then on their way to the file.
fn set(s: &mut State, key: &str, cells: Vec<((u32, u32), String)>) {
    if set_as(s, key, cells, To::Undo)
        && let Some(doc) = s.space.sheets.get_mut(key)
    {
        doc.redo.clear();
    }
}

/// [`set`], with what the cells said before kept in `to`. Whether anything changed.
fn set_as(s: &mut State, key: &str, cells: Vec<((u32, u32), String)>, to: To) -> bool {
    let Some(book) = book_of(s, key) else {
        return false;
    };
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return false;
    };
    let Some(sheet) = book.sheets.get(doc.at) else {
        return false;
    };
    if doc.moving {
        return false;
    }
    if doc.waiting.is_empty() {
        doc.error = None;
    }
    if cells.len() > EDIT_LIMIT {
        doc.error = Some(tr("一次最多改两万格"));
        return false;
    }
    let mut before = Vec::new();
    for (at, value) in cells {
        if sheet.is_locked(at.0, at.1) {
            doc.error = Some(tr(LOCKED));
            continue;
        }
        let was = input_of(doc, sheet, at);
        if was != value {
            before.push((at, was.into_owned()));
            let cell = (sheet.name.clone(), at.0, at.1);
            match doc.kept.get(&cell).filter(|_| to == To::Redo) {
                Some(left) => doc.back.insert(cell.clone(), left.clone()),
                None => doc.back.remove(&cell),
            };
            doc.waiting.insert(cell, value);
        }
    }
    let changed = !before.is_empty();
    if changed {
        tools::keep_step(doc, to, Step::Cells(sheet.name.clone(), before));
    }
    flush(s, key);
    changed
}

/// Moves as much of what is waiting as one save takes into `sending`; the rest goes when it
/// is back. Returns the save whose cells these give back.
fn next_batch(doc: &mut Doc) -> Option<String> {
    let mut bytes = 0;
    let mut back = None;
    while doc.sending.len() < EDIT_LIMIT
        && let Some(entry) = doc.waiting.first_entry()
    {
        let from = doc.back.get(entry.key()).cloned();
        if from != back && !doc.sending.is_empty() {
            break;
        }
        back = from;
        let (sheet, row, col) = entry.key().clone();
        let edit = Edit {
            sheet,
            row,
            col,
            value: entry.get().clone(),
        };
        bytes += serde_json::to_string(&edit).map_or(0, |json| json.len() + 1);
        if bytes > BODY_LIMIT && !doc.sending.is_empty() {
            break;
        }
        entry.remove();
        doc.sending.push(edit);
    }
    back
}

/// Sends what is waiting, unless a save is still on its way.
fn flush(s: &mut State, key: &str) {
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    if key == PREVIEW
        || !doc.sending.is_empty()
        || doc.asking.is_some()
        || doc.waiting.is_empty()
        || doc.held
    {
        return;
    }
    let undo = next_batch(doc);
    let (edits, base) = (doc.sending.clone(), doc.base.clone());
    match s.space.queue(Op::SheetSave {
        path: key.to_owned(),
        edits: edits.into_iter().map(Change::Cell).collect(),
        base,
        undo,
    }) {
        Some(action) => s.dispatch(action),
        None => {
            if let Some(doc) = s.space.sheets.get_mut(key) {
                let sent = std::mem::take(&mut doc.sending);
                unsent(doc, sent);
                doc.error = Some(tr("没能保存"));
            }
        }
    }
}

/// Keeps what was typed into the chosen cell.
pub(crate) fn commit(s: &mut State, key: &str) {
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    let Some(edit) = doc.typing.take() else {
        return;
    };
    let at = doc.cursor;
    set(s, key, vec![(at, edit.text.clone())]);
}

/// Typing into the chosen cell, from what it says or from a first key typed over it.
fn start(s: &mut State, key: &str, seed: Option<&str>) {
    let Some(book) = book_of(s, key) else {
        return;
    };
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    let Some(sheet) = book.sheets.get(doc.at) else {
        return;
    };
    if doc.moving {
        return;
    }
    if doc.waiting.is_empty() {
        doc.error = None;
    }
    if sheet.is_locked(doc.cursor.0, doc.cursor.1) {
        doc.error = Some(tr(LOCKED));
        return;
    }
    let mut edit = TextEdit::new(seed.map_or_else(
        || input_of(doc, sheet, doc.cursor).into_owned(),
        str::to_owned,
    ));
    edit.set_caret(edit.text.len());
    edit.focused = true;
    doc.typing = Some(edit);
}

/// The rows and columns drawn: what the file holds, room to type past it, less what it hides.
fn extent(sheet: &Sheet, writable: bool) -> (Vec<u32>, Vec<u32>) {
    let (more_rows, more_cols) = if writable {
        (MORE_ROWS, MORE_COLS)
    } else {
        (0, 0)
    };
    let rows = sheet
        .rows
        .saturating_add(more_rows)
        .clamp(1, sheet::MAX_ROW);
    let cols = sheet
        .cols
        .saturating_add(more_cols)
        .clamp(1, sheet::MAX_COL);
    (
        (0..rows)
            .filter(|r| !sheet.hidden_rows.contains(r))
            .collect(),
        (0..cols)
            .filter(|c| !sheet.hidden_cols.contains(c))
            .collect(),
    )
}

fn before(list: &[u32], x: u32) -> Option<u32> {
    let i = list.partition_point(|&v| v < x);
    i.checked_sub(1).map(|i| list[i])
}

fn after(list: &[u32], x: u32) -> Option<u32> {
    list.get(list.partition_point(|&v| v <= x)).copied()
}

/// Where a key takes the chosen cell: past a merged block as a whole, onto a block's first cell.
fn moved(
    sheet: &Sheet,
    (rows, cols): (&[u32], &[u32]),
    (r, c): (u32, u32),
    key: &Key,
    back: bool,
) -> Option<(u32, u32)> {
    let (r0, c0, r1, c1) = sheet.merge_at(r, c).unwrap_or((r, c, r, c));
    let to = match key {
        Key::Up => (before(rows, r0)?, c),
        Key::Down | Key::Enter => (after(rows, r1)?, c),
        Key::Left => (r, before(cols, c0)?),
        Key::Tab if back => (r, before(cols, c0)?),
        Key::Right | Key::Tab => (r, after(cols, c1)?),
        _ => return None,
    };
    Some(sheet.merge_at(to.0, to.1).map_or(to, |(r, c, ..)| (r, c)))
}

fn go(s: &mut State, key: &str, to: (u32, u32), keep_anchor: bool, tx: &mut Tx) {
    commit(s, key);
    if let Some(doc) = s.space.sheets.get_mut(key) {
        doc.cursor = to;
        if !keep_anchor {
            doc.anchor = to;
        }
    }
    tx.scroll_into_view(format!("{}/{}", row_key(to.0), cell_key(to)));
}

fn range(doc: &Doc) -> (u32, u32, u32, u32) {
    let ((r, c), (ar, ac)) = (doc.cursor, doc.anchor);
    (r.min(ar), c.min(ac), r.max(ar), c.max(ac))
}

/// The selected cells as Excel copies them: what they show, tab between, a line each row.
/// None past [`sheet::CELL_LIMIT`] cells, which a sparse sheet's select-all can span.
fn copied(doc: &Doc, sheet: &Sheet) -> Option<String> {
    let (r0, c0, r1, c1) = range(doc);
    if (r1 - r0 + 1) as usize * (c1 - c0 + 1) as usize > sheet::CELL_LIMIT {
        return None;
    }
    let quoted = |cell: Cow<str>| -> String {
        if cell.contains(['\t', '\n', '"']) {
            format!("\"{}\"", cell.replace('"', "\"\""))
        } else {
            cell.into_owned()
        }
    };
    (r0..=r1)
        .filter(|r| !sheet.hidden_rows.contains(r))
        .map(|r| {
            (c0..=c1)
                .filter(|c| !sheet.hidden_cols.contains(c))
                .map(|c| {
                    quoted(typed_at(doc, &sheet.name, (r, c)).map_or_else(
                        || Cow::Borrowed(sheet.cells.get(&(r, c)).map_or("", |x| x.text.as_str())),
                        Cow::Borrowed,
                    ))
                })
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
        .into()
}

/// Pasted cells (tab between, a line each row) from the chosen cell on, and selected.
fn paste(s: &mut State, key: &str, words: &str) {
    let Ok(clip) = sheet::read("clip.tsv", words.trim_end_matches(['\r', '\n']).as_bytes()) else {
        return;
    };
    let Some(grid) = clip.sheets.first() else {
        return;
    };
    let Some(doc) = s.space.sheets.get_mut(key) else {
        return;
    };
    let (r, c) = doc.cursor;
    let last = (
        (r + grid.rows.max(1) - 1).min(sheet::MAX_ROW - 1),
        (c + grid.cols.max(1) - 1).min(sheet::MAX_COL - 1),
    );
    // Counted before the cells are made: a few KB of tabs and lines can span millions.
    if (last.0 - r + 1) as usize * (last.1 - c + 1) as usize > EDIT_LIMIT {
        doc.error = Some(tr("一次最多改两万格"));
        return;
    }
    doc.anchor = last;
    let cells = (r..=last.0)
        .flat_map(|row| (c..=last.1).map(move |col| (row, col)))
        .map(|at| {
            let value = grid
                .cells
                .get(&(at.0 - r, at.1 - c))
                .map_or_else(String::new, |cell| cell.input.clone());
            (at, value)
        })
        .collect();
    set(s, key, cells);
}

/// The selection to the clipboard.
fn copy(s: &mut State, key: &str, tx: &mut Tx) {
    let (Some(book), Some(doc)) = (book_of(s, key), s.space.sheets.get_mut(key)) else {
        return;
    };
    match book.sheets.get(doc.at).and_then(|sheet| copied(doc, sheet)) {
        Some(text) => tx.copy(text),
        None => doc.error = Some(tr("一次最多复制一百万格")),
    }
}

fn paste_from(key: &str, tx: &mut Tx) {
    let key = key.to_owned();
    tx.read_clipboard(move |s: &mut State, content, _| paste(s, &key, content.text()));
}

fn clear(s: &mut State, key: &str) {
    let (Some(book), Some(doc)) = (book_of(s, key), s.space.sheets.get(key)) else {
        return;
    };
    if let Some(sheet) = book.sheets.get(doc.at) {
        let cells = cleared(doc, sheet);
        set(s, key, cells);
    }
}

fn keys(s: &mut State, key: &str, writable: bool, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(book) = book_of(s, key) else {
        return false;
    };
    let Some(doc) = s.space.sheets.get(key) else {
        return false;
    };
    if [&doc.typing, &doc.find]
        .into_iter()
        .flatten()
        .any(|edit| edit.focused)
    {
        return false;
    }
    let Some(sheet) = book.sheets.get(doc.at) else {
        return false;
    };
    let (rows, cols) = extent(sheet, writable);
    let (cmd, shift) = (event.mods.cmd || event.mods.ctrl, event.mods.shift);
    if event.is_command('c') {
        copy(s, key, tx);
        return true;
    }
    if event.is_command('a') {
        let last = (
            rows.last().copied().unwrap_or(0),
            cols.last().copied().unwrap_or(0),
        );
        let doc = s.space.sheets.get_mut(key).unwrap();
        (doc.anchor, doc.cursor) = ((0, 0), last);
        return true;
    }
    if event.is_command('v') && writable {
        paste_from(key, tx);
        return true;
    }
    if event.is_command('f') {
        tools::seek(s, key);
        return true;
    }
    if event.is_command('x') && writable {
        copy(s, key, tx);
        clear(s, key);
        return true;
    }
    if event.is_command('z') && writable {
        tools::undo(s, key, shift);
        return true;
    }
    if (event.is_command('b') || event.is_command('i')) && writable {
        tools::toggle(s, key, event.is_command('i'));
        return true;
    }
    match &event.key {
        Key::Up | Key::Down | Key::Left | Key::Right | Key::Tab => {
            let from = doc.cursor;
            if let Some(to) = moved(sheet, (&rows, &cols), from, &event.key, shift) {
                go(s, key, to, shift && event.key != Key::Tab, tx);
            }
        }
        Key::Enter if writable => start(s, key, None),
        Key::Escape => {
            let doc = s.space.sheets.get_mut(key).unwrap();
            doc.anchor = doc.cursor;
        }
        Key::Backspace | Key::Delete if writable => clear(s, key),
        Key::Text(words) if writable && !cmd && !words.trim().is_empty() => {
            start(s, key, Some(words))
        }
        _ => return false,
    }
    true
}

/// The selected cells Delete empties: only ones that hold something, in the file or typed,
/// so a selection spanning a sparse sheet doesn't walk every empty cell between. One past the
/// save limit at most, for `set` to refuse.
fn cleared(doc: &Doc, sheet: &Sheet) -> Vec<((u32, u32), String)> {
    let (r0, c0, r1, c1) = range(doc);
    let inside = |&(r, c): &(u32, u32)| (r0..=r1).contains(&r) && (c0..=c1).contains(&c);
    // Typed and waiting, or on their way in a save and not in the sheet yet.
    let typed = doc
        .waiting
        .keys()
        .filter(|(name, ..)| *name == sheet.name)
        .map(|&(_, r, c)| (r, c))
        .chain(
            doc.sending
                .iter()
                .filter(|e| e.sheet == sheet.name)
                .map(|e| (e.row, e.col)),
        );
    sheet
        .cells
        .keys()
        .copied()
        .chain(typed)
        .filter(inside)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|at| !input_of(doc, sheet, *at).is_empty())
        .take(EDIT_LIMIT + 1)
        .map(|at| (at, String::new()))
        .collect()
}

fn row_key(row: u32) -> String {
    format!("sheet-row-{row}")
}

fn cell_key((r, c): (u32, u32)) -> String {
    format!("sheet-cell-{r}-{c}")
}

/// What one frame draws from.
struct Data {
    key: String,
    book: Rc<Book>,
    at: usize,
    /// The visible columns, the frozen ones first.
    cols: Vec<u32>,
    frozen_cols: usize,
    last_row: u32,
    width: f32,
    cursor: (u32, u32),
    range: (u32, u32, u32, u32),
    /// Typed and not saved yet, on this sheet.
    typed: BTreeMap<(u32, u32), String>,
    typing: Option<String>,
    writable: bool,
    sizing: Option<(u32, f32)>,
    kit: Kit,
    paper: Color,
    edge: Color,
}

impl Data {
    fn sheet(&self) -> &Sheet {
        &self.book.sheets[self.at]
    }
    fn width_of(&self, col: u32) -> f32 {
        match self.sizing {
            Some((sized, width)) if sized == col => width,
            _ => self.sheet().width_of(col),
        }
    }
}

/// The sheet in `key`, typed into when `writable`.
pub(crate) fn view(s: &State, k: &Kit, key: &str, writable: bool) -> El {
    let loading = || super::super::loading(k);
    let Some(doc) = s.space.sheets.get(key) else {
        return loading();
    };
    let book = match &doc.book {
        None => return loading(),
        Some(Err(error)) => {
            return notice::danger(k, genmubot_client_core::i18n::t_server(error));
        }
        Some(Ok(book)) => Rc::clone(book),
    };
    let Some(sheet) = book.sheets.get(doc.at) else {
        return notice::danger(k, tr("表格里没有工作表"));
    };
    // A CSV read only in part is written back from what was read, so it is not changed here.
    let writable = writable && !(sheet.cut && book.kind != sheet::Kind::Excel);
    let (rows, cols) = extent(sheet, writable);
    let frozen_cols = cols.iter().take_while(|&&c| c < sheet.frozen.1).count();
    let split = rows.partition_point(|&r| r < sheet.frozen.0);
    let row_height = sheet.height + 1.0;
    let mut typed: BTreeMap<(u32, u32), String> = BTreeMap::new();
    for edit in doc.sending.iter().filter(|e| e.sheet == sheet.name) {
        typed.insert((edit.row, edit.col), edit.value.clone());
    }
    for ((name, r, c), value) in &doc.waiting {
        if *name == sheet.name {
            typed.insert((*r, *c), value.clone());
        }
    }
    let paper = if k.dark { k.c.page } else { Color::WHITE };
    let mut data = Data {
        key: key.to_owned(),
        book: Rc::clone(&book),
        at: doc.at,
        cols,
        frozen_cols,
        last_row: rows.last().copied().unwrap_or(0),
        width: LEAD,
        cursor: doc.cursor,
        range: range(doc),
        typed,
        typing: doc.typing.as_ref().map(|edit| edit.text.clone()),
        writable,
        sizing: doc.sizing,
        kit: k.clone(),
        paper,
        edge: crate::theme::separator(k),
    };
    data.width += data.cols.iter().map(|&c| data.width_of(c)).sum::<f32>();
    let width = data.width;
    let data = Rc::new(data);
    let mut top = col()
        .w(width)
        .fill(paper)
        .sticky_top(0.0)
        .child(strip(&data, None));
    for &r in &rows[..split] {
        top = top.child(strip(&data, Some(r)));
    }
    let body_rows: Rc<[u32]> = rows[split..].into();
    let (count, keyed, built, data2) =
        (body_rows.len(), body_rows.clone(), body_rows, data.clone());
    let grid = col()
        .key("sheet-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(paper)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_xy()
        .scroll_margin(HEAD + 4.0)
        .child(top)
        .child(
            crate::view::virtual_column()
                .key("sheet-rows")
                .w(width)
                .virtual_rows(
                    count,
                    row_height,
                    move |_: &State, i| Cow::Owned(row_key(keyed[i])),
                    move |_: &State, i| strip(&data2, Some(built[i])),
                ),
        );
    let (keyed, edited) = (key.to_owned(), key.to_owned());
    let mut view = col()
        .key(KEY)
        .role("grid")
        .label(tr("表格"))
        .focusable(true)
        .no_focus_ring()
        .w_full()
        .h_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(6.0)
        .on_key(move |s: &mut State, event: &KeyEvent, tx: &mut Tx| {
            keys(s, &keyed, writable, event, tx)
        });
    if let Some(error) = &doc.error {
        let words = genmubot_client_core::i18n::t_server(error);
        view = view.child(notice::danger(k, words));
        if !doc.waiting.is_empty() && doc.sending.is_empty() && key != PREVIEW {
            let button = |name: &str, label: &str, discard: bool| {
                let key = key.to_owned();
                crate::theme::Button::new(tr(label))
                    .variant(rune_kit::ButtonVariant::Ghost)
                    .control_size(rune_kit::ControlSize::Mini)
                    .on_press(move |s: &mut State| {
                        if let Some(doc) = s.space.sheets.get_mut(&key) {
                            (doc.error, doc.held) = (None, false);
                            if discard {
                                doc.waiting.clear();
                                doc.back.clear();
                            }
                        }
                        flush(s, &key);
                    })
                    .build(k)
                    .key(name)
            };
            // On a row of their own: beside the reason they leave it a few letters a line.
            view = view.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .justify_end()
                    .child(button("sheet-retry", "重试", false))
                    .child(button("sheet-discard", "放弃", true)),
            );
        }
    }
    if !writable || sheet.cut {
        view = view.child(
            row()
                .gap(6.0)
                .children((!writable).then(|| badge::badge(tr("只读"), badge::Tone::Plain, k)))
                .children(sheet.cut.then(|| {
                    text(tr("只显示了一部分"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                })),
        );
    }
    view = view.child(bar(&data, doc, &edited)).child(
        el().w_full()
            .grow(1.0)
            .min_h(0.0)
            .radius(crate::theme::radius::MD)
            .clip_rounded(crate::theme::radius::MD)
            .border(1.0, data.edge)
            .child(grid),
    );
    view.child(tools::foot(&data, doc))
        .children(tools::overlay(s, &data, doc))
}

/// The chosen cell's name and what it holds, typed into here.
fn bar(d: &Data, doc: &Doc, key: &str) -> El {
    let k = &d.kit;
    let name = format!("{}{}", sheet::column_name(d.cursor.1), d.cursor.0 + 1);
    let lead = text(name)
        .font(crate::theme::tnum(font(k, 12.0, 500.0)))
        .color(k.c.text_weak)
        .max_lines(1)
        .w(64.0)
        .px(10.0);
    let here = match &doc.typing {
        Some(edit) => {
            let (keep, enter, escape) = (key.to_owned(), key.to_owned(), key.to_owned());
            TextInput::new(edit)
                .label(tr("单元格内容"))
                .width(None)
                .height(30.0)
                .plain()
                .on_edit(move |s: &mut State| {
                    s.space
                        .sheets
                        .entry(keep.clone())
                        .or_default()
                        .typing
                        .get_or_insert_with(TextEdit::default)
                })
                .on_key(
                    move |s: &mut State, event: &KeyEvent, tx: &mut Tx| match event.key {
                        // Kept, and on to the cell below or beside, as Excel does.
                        Key::Enter | Key::Tab => {
                            let to = book_of(s, &enter).and_then(|book| {
                                let doc = s.space.sheets.get(&enter)?;
                                let sheet = book.sheets.get(doc.at)?;
                                let (rows, cols) = extent(sheet, true);
                                let back = event.mods.shift;
                                moved(sheet, (&rows, &cols), doc.cursor, &event.key, back)
                            });
                            commit(s, &enter);
                            if let Some(to) = to {
                                go(s, &enter, to, false, tx);
                            }
                            true
                        }
                        Key::Escape => {
                            if let Some(doc) = s.space.sheets.get_mut(&escape) {
                                doc.typing = None;
                            }
                            true
                        }
                        _ => false,
                    },
                )
                .build(k)
                .key("sheet-typing")
                .grow(1.0)
                .min_w(0.0)
                .focus_return(KEY)
        }
        None => {
            let words = input_of(doc, d.sheet(), d.cursor).into_owned();
            let mut said = row()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .px(8.0)
                .center_y()
                .child(
                    text(words)
                        .font(font(k, 13.0, 400.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .min_w(0.0),
                );
            if d.writable {
                let key = key.to_owned();
                said = said.on_press(move |s: &mut State| start(s, &key, None));
            }
            said
        }
    };
    row()
        .key("sheet-bar")
        .w_full()
        .h(32.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .border(1.0, d.edge)
        .child(lead)
        .child(el().w(1.0).h_full().fill(d.edge))
        .child(here)
}

/// One row: its number and its cells, the frozen ones held at the left. `None` is the letters.
fn strip(d: &Data, r: Option<u32>) -> El {
    let k = &d.kit;
    let sheet = d.sheet();
    let h = r.map_or(HEAD, |r| sheet.height_of(r)).max(1.0);
    let lead_text = r.map_or_else(String::new, |r| (r + 1).to_string());
    let on = r.is_some_and(|r| (d.range.0..=d.range.2).contains(&r));
    let lead = row()
        .w(LEAD)
        .h_full()
        .center()
        .fill(header_fill(d, on))
        .child(
            text(lead_text)
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_weak)
                .max_lines(1),
        );
    let lead = match r {
        Some(r) => pressed(d, lead.key(format!("sheet-lead-{r}")), (r, 0), Whole::Row),
        None => lead,
    };
    let mut left = row()
        .h(h)
        .fill(d.paper)
        .sticky_left(0.0)
        .child(lines(lead, d, None, true));
    let mut rest = Vec::new();
    for (i, &c) in d.cols.iter().enumerate() {
        let one = match r {
            None => Some(letter(d, c)),
            Some(r) => cell(d, r, c),
        };
        match one {
            Some(one) if i < d.frozen_cols => left = left.child(one),
            Some(one) => rest.push(one),
            None => {}
        }
    }
    row()
        .key(r.map_or_else(|| "sheet-letters".to_owned(), row_key))
        .w(d.width)
        .h(h)
        .child(left)
        .children(rest)
}

fn header_fill(d: &Data, on: bool) -> Color {
    let k = &d.kit;
    if on {
        k.c.bg_accent.alpha(0.16)
    } else {
        crate::theme::mix_srgb(d.paper, k.c.text_base, 0.05)
    }
}

/// Chosen by a press, from there on by dragging or with Shift, and with its menu on the right
/// button: a cell, or a whole row or column from its first.
fn pressed(d: &Data, one: El, from: (u32, u32), whole: Whole) -> El {
    let end = |list: &mut dyn Iterator<Item = u32>| list.last().unwrap_or(0);
    let last = match whole {
        Whole::Cell => from,
        Whole::Row => (from.0, end(&mut d.cols.iter().copied())),
        Whole::Col => (d.last_row, from.1),
    };
    let pick = move |s: &mut State, key: &str, more: bool| {
        commit(s, key);
        if let Some(doc) = s.space.sheets.get_mut(key) {
            if doc.waiting.is_empty() {
                doc.error = None;
            }
            if !more {
                doc.cursor = from;
            }
            doc.anchor = last;
        }
    };
    let (one, writable) = (
        one.on_press({
            let key = d.key.clone();
            move |s: &mut State| pick(s, &key, false)
        })
        .on_press_with(rune::Mods::SHIFT, {
            let key = d.key.clone();
            move |s: &mut State| pick(s, &key, true)
        }),
        d.writable,
    );
    let anchor = match whole {
        Whole::Cell => cell_key(from),
        Whole::Row => format!("sheet-lead-{}", from.0),
        Whole::Col => format!("sheet-letter-{}", from.1),
    };
    let key = d.key.clone();
    let one = one.on_secondary_press(move |s: &mut State, _, _| {
        let inside = s.space.sheets.get(&key).is_some_and(|doc| {
            let (r0, c0, r1, c1) = range(doc);
            (r0..=r1).contains(&from.0)
                && (c0..=c1).contains(&from.1)
                && r1 >= last.0
                && c1 >= last.1
        });
        if !inside {
            pick(s, &key, false);
        }
        let what = match whole {
            Whole::Cell => Open::Cell,
            Whole::Row => Open::Row,
            Whole::Col => Open::Col,
        };
        tools::open(s, &key, what, anchor.clone());
    });
    // A finger dragged scrolls the sheet.
    if cfg!(any(target_os = "ios", target_os = "android")) {
        return one;
    }
    let key = d.key.clone();
    one.on_drag(move |s: &mut State, drag, tx| {
        tools::drag_select(s, &key, writable, from, whole, drag, tx)
    })
}

/// The column's right edge, dragged to a width.
fn grip(d: &Data, c: u32) -> El {
    let (key, writable, was) = (d.key.clone(), d.writable, d.sheet().width_of(c));
    el().key(format!("sheet-grip-{c}"))
        .a11y_hidden()
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .w(7.0)
        .cursor(rune::Cursor::ResizeColumn)
        .on_drag(move |s: &mut State, drag, _| {
            let to = (was + drag.dx).clamp(24.0, 1000.0);
            let Some(doc) = s.space.sheets.get_mut(&key) else {
                return;
            };
            doc.sizing = (drag.phase != rune::Phase::Up).then_some((c, to));
            if drag.phase == rune::Phase::Up && !drag.cancelled() && drag.dx.abs() >= 1.0 {
                tools::widen(s, &key, writable, c, to);
            }
        })
}

fn letter(d: &Data, c: u32) -> El {
    let k = &d.kit;
    let on = (d.range.1..=d.range.3).contains(&c);
    let heading = row()
        .key(format!("sheet-letter-{c}"))
        .w(d.width_of(c))
        .h_full()
        .center()
        .fill(header_fill(d, on))
        .child(
            text(sheet::column_name(c))
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_weak)
                .max_lines(1),
        );
    let heading = pressed(d, heading, (0, c), Whole::Col);
    lines(heading, d, None, true).child(grip(d, c))
}

/// A cell's right and bottom lines, its own borders where the file draws them.
fn lines(mut cell: El, d: &Data, borders: Option<[Option<u32>; 4]>, bottom: bool) -> El {
    let ink = |i: usize| {
        borders
            .and_then(|b| b[i])
            .and_then(|rgb| crate::theme::parse(&format!("#{rgb:06x}")))
    };
    let edge = || el().a11y_hidden();
    cell = cell.child(
        edge()
            .pin(None, Some(0.0), Some(0.0), Some(0.0))
            .w(1.0)
            .fill(ink(1).unwrap_or(d.edge)),
    );
    if bottom {
        cell = cell.child(
            edge()
                .pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0)
                .fill(ink(3).unwrap_or(d.edge)),
        );
    }
    if let Some(left) = ink(0) {
        cell = cell.child(
            edge()
                .pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(1.0)
                .fill(left),
        );
    }
    if let Some(top) = ink(2) {
        cell = cell.child(
            edge()
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(1.0)
                .fill(top),
        );
    }
    cell
}

/// One cell, or for a merged block the block's part of this row; `None` for a column a block
/// to its left already covers.
fn cell(d: &Data, r: u32, c: u32) -> Option<El> {
    let k = &d.kit;
    let sheet = d.sheet();
    let (r0, c0, r1, c1) = sheet.merge_at(r, c).unwrap_or((r, c, r, c));
    if c != c0 {
        return None;
    }
    let w: f32 = (c0..=c1).map(|c| d.width_of(c)).sum();
    let origin = (r0, c0);
    let first = r == r0;
    let found = sheet.cells.get(&origin);
    let style = found.and_then(|cell| d.book.styles.get(cell.style));
    let here = d.cursor == origin;
    let typed = d
        .typing
        .as_ref()
        .filter(|_| here)
        .or_else(|| d.typed.get(&origin));
    let words = if first {
        typed
            .or_else(|| found.map(|cell| &cell.text))
            .map_or("", String::as_str)
    } else {
        ""
    };
    let fill = style
        .and_then(|style| style.fill)
        .and_then(|rgb| crate::theme::parse(&format!("#{rgb:06x}")));
    let mut cell = row()
        .key(cell_key((r, c)))
        .role("gridcell")
        .label(words)
        .w(w)
        .h_full()
        .px(4.0)
        .clip_rounded(0.0);
    if !words.is_empty() {
        let ink = style
            .and_then(|style| style.color)
            .and_then(|rgb| crate::theme::parse(&format!("#{rgb:06x}")));
        // A dark sheet keeps the file's fills; ink written for white paper reads as the theme's.
        let ink = match (ink, fill) {
            (Some(ink), None) if k.dark && ink.luminance() < 0.05 => k.c.text_base,
            (Some(ink), _) => ink,
            (None, Some(_)) => crate::theme::parse("#1d1d1f").unwrap_or(Color::BLACK),
            (None, None) => k.c.text_base,
        };
        let mut face = font(
            k,
            style.and_then(|s| s.size).unwrap_or(11.0).clamp(6.0, 36.0) * 4.0 / 3.0 * 0.9,
            if style.is_some_and(|s| s.bold) {
                600.0
            } else {
                400.0
            },
        );
        face.italic = style.is_some_and(|s| s.italic);
        let number = typed.is_none() && found.is_some_and(|cell| cell.number);
        let align = style.map_or(Align::General, |s| s.align);
        let mut words_el = text(words)
            .font(if number {
                crate::theme::tnum(face)
            } else {
                face
            })
            .color(ink)
            .min_w(0.0);
        if style.is_some_and(|s| s.strike) {
            words_el = words_el.strike(0, words.len(), None);
        }
        words_el = if style.is_some_and(|s| s.wrap) {
            // Held to the cell's width, or the line runs on under the next cell.
            words_el.wrap_anywhere().grow(1.0)
        } else {
            words_el.max_lines(1)
        };
        cell = cell.child(words_el);
        cell = match align {
            Align::Center => cell.justify_center(),
            Align::Right => cell.justify_end(),
            Align::General if number => cell.justify_end(),
            _ => cell,
        };
        cell = match style.map_or(VAlign::Bottom, |s| s.valign) {
            VAlign::Top => cell.items_start(),
            VAlign::Middle => cell.center_y(),
            VAlign::Bottom => cell.items_end().pb(2.0),
        };
    }
    if let Some(fill) = fill {
        cell = cell.fill(fill);
    }
    let inside = (d.range.0..=d.range.2).contains(&r) && (d.range.1..=d.range.3).contains(&c);
    let many = d.range.0 != d.range.2 || d.range.1 != d.range.3;
    if inside && many {
        cell = cell.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .fill(k.c.bg_accent.alpha(0.12))
                .a11y_hidden(),
        );
    }
    cell = lines(cell, d, style.map(|s| s.borders), r == r1);
    if here {
        cell = cell.outline(
            if d.typing.is_some() { 2.0 } else { 1.5 },
            -1.5,
            crate::theme::accent_line(k, k.c.bg_accent),
        );
    }
    let (pick, open) = (d.key.clone(), d.writable);
    cell = pressed(d, cell, origin, Whole::Cell).on_double_press(move |s: &mut State| {
        if let Some(doc) = s.space.sheets.get_mut(&pick) {
            (doc.cursor, doc.anchor) = (origin, origin);
        }
        if open {
            start(s, &pick, None);
        }
    });
    Some(cell)
}

/// `space-card-sheet`: a workbook like one from Excel, open in the card and the B3 cell chosen.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn scene(s: &mut State) {
    crate::fixtures::chat(s);
    let file_name = crate::fixtures::loc(
        s,
        "本地化答疑表.xlsx",
        "localization-qa.xlsx",
        "ローカライズ質問表.xlsx",
    );
    let path = format!("mine/{file_name}");
    super::scenes::fixture_card(
        s,
        serde_json::json!({"path": path, "name": file_name, "kind": "file"}),
    );
    let words = crate::fixtures::loc(
        s,
        "答疑表（第 3 批）,,,,\n编号,原文,译文,状态,字数\n\
        1,准尉，请到第八小队报到。,准尉、第八小隊に着任してください。,已确认,12\n\
        2,团结城的补给线已经中断，我们需要尽快突围。,団結城の補給線が断たれました。急いで突破する必要があります。,待确认,21\n\
        3,同志，你的勋章。,同志、あなたの勲章です。,已确认,8\n\
        4,拾荒者在废墟里找到了遗产。,スカベンジャーが廃墟で遺産を見つけました。,修改中,13\n",
        "Localization Q&A (Batch 3),,,,\nID,Source,Translation,Status,Words\n\
        1,Ensign please report to Squad Eight.,En Avant pour l'escouade huit.,Confirmed,6\n\
        2,The supply line to Union City is cut; we must break out soon.,La ligne de ravitaillement est coupee; il faut percer vite.,Pending,12\n\
        3,Comrade here is your medal.,Camarade voici votre medaille.,Confirmed,5\n\
        4,The scavengers found a relic in the ruins.,Les pilleurs ont trouve une relique dans les ruines.,Revising,8\n",
        "質問表（第 3 バッチ）,,,,\n番号,原文,訳文,状態,文字数\n\
        1,Ensign report to Squad Eight.,准尉、第八小隊に着任してください。,確認済み,16\n\
        2,Supply lines to Union City are cut.,団結城の補給線が断たれました。急いで突破する必要があります。,要確認,29\n\
        3,Comrade your medal.,同志、あなたの勲章です。,確認済み,12\n\
        4,Scavengers found a relic in the ruins.,スカベンジャーが廃墟で遺産を見つけました。,修正中,21\n",
    );
    let pending_label = crate::fixtures::loc(s, "待确认", "Pending", "要確認");
    let sheet_qa = crate::fixtures::loc(s, "答疑", "Q&A", "質問");
    let sheet_glossary = crate::fixtures::loc(s, "术语", "Glossary", "用語");
    let Ok(mut book) = sheet::read("a.csv", words.as_bytes()) else {
        return;
    };
    let bold = |fill: Option<u32>| sheet::Style {
        bold: true,
        fill,
        align: Align::Center,
        valign: VAlign::Middle,
        ..sheet::Style::default()
    };
    book.styles = vec![
        sheet::Style::default(),
        bold(None),
        bold(Some(0xdde8f5)),
        sheet::Style {
            wrap: true,
            valign: VAlign::Top,
            ..sheet::Style::default()
        },
        sheet::Style {
            color: Some(0xc0392b),
            ..sheet::Style::default()
        },
    ];
    book.kind = sheet::Kind::Excel;
    let page = &mut book.sheets[0];
    page.name = sheet_qa.into();
    page.merges = vec![(0, 0, 0, 4)];
    page.frozen = (2, 1);
    page.heights.insert(0, 30.0);
    for (col, width) in [(0, 48.0), (1, 220.0), (2, 260.0), (3, 72.0), (4, 56.0)] {
        page.widths.insert(col, width);
    }
    for ((row, col), cell) in page.cells.iter_mut() {
        cell.style = match (row, col) {
            (0, _) => 1,
            (1, _) => 2,
            (_, 1 | 2) => 3,
            (_, 3) if cell.text == pending_label => 4,
            _ => 0,
        };
    }
    for row in 2..6 {
        page.heights.insert(row, 40.0);
    }
    let mut more = page.clone();
    more.name = sheet_glossary.into();
    book.sheets.push(more);
    s.space.sheets.insert(
        path.clone(),
        Doc {
            url: super::file_route(&path),
            book: Some(Ok(Rc::new(book))),
            cursor: (2, 1),
            anchor: (3, 2),
            ..Doc::default()
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet_of(rows: u32, cols: u32) -> Sheet {
        let mut sheet = Sheet::default();
        (sheet.rows, sheet.cols, sheet.width, sheet.height) = (rows, cols, 64.0, 20.0);
        sheet.merges = vec![(1, 1, 2, 2)];
        sheet
    }

    #[test]
    fn moving_the_cursor_mounts_the_target_sheet_row_in_both_directions() {
        let mut s = State::default();
        scene(&mut s);
        let (path, doc) = s.space.sheets.iter_mut().next().unwrap();
        let path = path.clone();
        Rc::make_mut(doc.book.as_mut().unwrap().as_mut().unwrap()).sheets[0].rows = 200;
        let mut rt = rune::Runtime::new(
            s,
            crate::fixtures::window,
            (1180., 800.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        for to in [(195, 0), (3, 2)] {
            assert!(rt.find(&cell_key(to)).is_none());
            rt.update(|s, tx| go(s, &path, to, false, tx));
            rt.frame(0.);
            rt.settle_all();
            rt.frame(0.);
            assert!(rt.find(&cell_key(to)).is_some());
        }
    }

    #[test]
    fn a_failed_save_puts_its_keys_under_the_reason() {
        let mut s = State::default();
        scene(&mut s);
        let doc = s.space.sheets.values_mut().next().unwrap();
        doc.error = Some("the save was refused".into());
        doc.waiting.insert(("S".into(), 0, 0), "typed".into());
        let mut rt = rune::Runtime::new(
            s,
            crate::fixtures::window,
            (1180., 800.),
            rune::Env::new(false, 1.),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let elements = rt.elements();
        let said = elements
            .iter()
            .find(|e| e.text.as_deref() == Some("the save was refused"))
            .unwrap();
        for key in ["sheet-retry", "sheet-discard"] {
            let key = elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap();
            assert!(key.rect[1] >= said.rect[1] + said.rect[3], "{:?}", key.rect);
        }
    }

    #[test]
    fn keys_walk_past_a_merged_block_and_land_on_its_first_cell() {
        let sheet = sheet_of(5, 5);
        let (rows, cols) = extent(&sheet, false);
        let walk = |at, key| moved(&sheet, (&rows, &cols), at, &key, false);
        assert_eq!(walk((0, 1), Key::Down), Some((1, 1)));
        assert_eq!(walk((1, 1), Key::Down), Some((3, 1)));
        assert_eq!(walk((1, 1), Key::Right), Some((1, 3)));
        assert_eq!(walk((2, 3), Key::Left), Some((1, 1)));
        assert_eq!(walk((0, 0), Key::Up), None);
        assert_eq!(
            moved(&sheet, (&rows, &cols), (0, 1), &Key::Tab, true),
            Some((0, 0))
        );
    }

    #[test]
    fn hidden_rows_and_columns_are_skipped_and_writable_sheets_get_room() {
        let mut sheet = sheet_of(3, 3);
        sheet.hidden_rows.insert(1);
        sheet.hidden_cols.insert(2);
        let (rows, cols) = extent(&sheet, false);
        assert_eq!((rows, cols), (vec![0, 2], vec![0, 1]));
        let (rows, cols) = extent(&sheet, true);
        assert_eq!(
            (rows.len(), cols.len()),
            (3 + MORE_ROWS as usize - 1, 3 + MORE_COLS as usize - 1)
        );
    }

    #[test]
    fn a_selection_copies_as_excel_does_and_a_save_shows_in_place() {
        let mut book = sheet::read("a.csv", b"a,b\n\"x\ty\",2\n").unwrap();
        let mut doc = Doc {
            cursor: (1, 1),
            anchor: (1, 1),
            ..Doc::default()
        };
        let name = book.sheets[0].name.clone();
        assert_eq!(copied(&doc, &book.sheets[0]).unwrap(), "2");
        doc.anchor = (0, 0);
        assert_eq!(copied(&doc, &book.sheets[0]).unwrap(), "a\tb\n\"x\ty\"\t2");
        doc.waiting.insert((name.clone(), 0, 1), "B".into());
        assert_eq!(copied(&doc, &book.sheets[0]).unwrap(), "a\tB\n\"x\ty\"\t2");
        book.apply(&[Edit {
            sheet: name,
            row: 3,
            col: 0,
            value: "7".into(),
        }]);
        let sheet = &book.sheets[0];
        assert_eq!((sheet.rows, sheet.cells[&(3, 0)].text.as_str()), (4, "7"));
        assert!(sheet.cells[&(3, 0)].number);
    }

    #[test]
    fn a_failed_save_keeps_what_it_carried_under_anything_typed_since() {
        let edit = |col: u32, value: &str| Edit {
            sheet: "S".into(),
            row: 0,
            col,
            value: value.into(),
        };
        let mut doc = Doc::default();
        doc.waiting.insert(("S".into(), 0, 1), "newer".into());
        unsent(&mut doc, vec![edit(0, "a"), edit(1, "older")]);
        assert_eq!(doc.waiting[&("S".into(), 0, 0)], "a");
        assert_eq!(doc.waiting[&("S".into(), 0, 1)], "newer");
    }

    #[test]
    fn what_piles_up_goes_out_in_saves_the_server_takes() {
        let mut doc = Doc::default();
        for col in 0..=EDIT_LIMIT as u32 {
            doc.waiting.insert(("S".into(), 0, col), "1".into());
        }
        next_batch(&mut doc);
        assert_eq!((doc.sending.len(), doc.waiting.len()), (EDIT_LIMIT, 1));
        // Long cells fill a save's body before its count.
        let mut doc = Doc::default();
        for col in 0..200 {
            doc.waiting
                .insert(("S".into(), 0, col), "字".repeat(10_000));
        }
        next_batch(&mut doc);
        let bytes: usize = doc.sending.iter().map(|e| e.value.len()).sum();
        assert!(bytes <= BODY_LIMIT && !doc.waiting.is_empty(), "{bytes}");
    }

    #[test]
    fn delete_empties_only_the_cells_that_hold_something() {
        let mut sheet = Sheet::default();
        sheet.name = "S".into();
        for at in [(0, 0), (99_999, 999)] {
            sheet.cells.entry(at).or_default().input = "x".into();
        }
        sheet.cells.entry((5, 5)).or_default();
        let mut doc = Doc {
            cursor: (0, 0),
            anchor: (sheet::MAX_ROW - 1, sheet::MAX_COL - 1),
            ..Doc::default()
        };
        doc.waiting.insert(("S".into(), 7, 7), "typed".into());
        doc.waiting
            .insert(("other".into(), 1, 1), "elsewhere".into());
        // A new cell whose save is still on its way.
        doc.sending.push(Edit {
            sheet: "S".into(),
            row: 8,
            col: 0,
            value: "sent".into(),
        });
        let cells: Vec<_> = cleared(&doc, &sheet)
            .into_iter()
            .map(|(at, _)| at)
            .collect();
        assert_eq!(cells, vec![(0, 0), (7, 7), (8, 0), (99_999, 999)]);
        assert!(copied(&doc, &sheet).is_none(), "too wide to copy");
    }

    #[test]
    fn what_was_typed_outlives_a_dropped_connection_to_the_same_backend() {
        let mut space = super::super::SpaceState::default();
        space.begin(Some(1));
        let mut doc = Doc {
            url: "u".into(),
            book: Some(Err("x".into())),
            reading: true,
            error: Some("没能保存".into()),
            ..Doc::default()
        };
        doc.waiting.insert(("S".into(), 0, 0), "typed".into());
        doc.sending.push(Edit {
            sheet: "S".into(),
            row: 1,
            col: 0,
            value: "on its way".into(),
        });
        doc.landed = doc.sending.clone();
        space.sheets.insert("a.csv".into(), doc);
        space.begin(None);
        space.begin(Some(1));
        let doc = &space.sheets["a.csv"];
        assert!(
            doc.book.is_none() && !doc.reading && doc.error.is_none() && doc.sending.is_empty()
        );
        assert!(
            doc.landed.is_empty(),
            "the new read already has what was saved"
        );
        assert_eq!(doc.waiting.len(), 2, "the unconfirmed save waits again");
        assert!(owes(doc), "sent again whether or not the file is on screen");
        // Another backend's file of the same name is not this one.
        space.begin(None);
        space.begin(Some(2));
        assert!(space.sheets.is_empty());
    }

    #[test]
    fn a_save_answered_before_the_file_is_read_again_shows_in_what_is_read() {
        let mut s = State::default();
        // The read left before the save landed, so it brings the file as it was.
        let old = sheet::read("a.csv", b"old\n").unwrap();
        let mut doc = Doc {
            url: "u".into(),
            reading: true,
            ..Doc::default()
        };
        doc.sending.push(Edit {
            sheet: old.sheets[0].name.clone(),
            row: 0,
            col: 0,
            value: "new".into(),
        });
        s.space.sheets.insert("a.csv".into(), doc);
        saved(&mut s, "a.csv", Ok(Reply::Json(Value::Null)));
        loaded(
            &mut s.space,
            "a.csv",
            "u",
            Ok(Reply::Sheet(Box::new(old), "read".into())),
        );
        let doc = &s.space.sheets["a.csv"];
        let Some(Ok(book)) = &doc.book else {
            panic!("not read")
        };
        assert_eq!(book.sheets[0].cells[&(0, 0)].text, "new");
        assert!(!doc.reading && doc.landed.is_empty() && doc.sending.is_empty());
    }

    #[test]
    fn closed_sheet_save_without_reload_does_not_overwrite_reopened_sheet() {
        let mut s = State::default();
        s.space.begin(Some(1));
        let path = "mine/a.csv";
        let url = super::super::file_route(path);
        let fresh = sheet::read("a.csv", b"fresh\n").unwrap();
        let sheet_name = fresh.sheets[0].name.clone();
        let mut doc = Doc {
            url: url.clone(),
            ..Doc::default()
        };
        doc.waiting.insert((sheet_name, 0, 0), "stale".into());
        s.space.sheets.insert(path.into(), doc);

        // Sheet is closed: keep() flushes the save without queuing an Op::Sheet read.
        keep(&mut s);
        let doc = &s.space.sheets[path];
        assert!(!doc.reading && doc.sending.len() == 1);

        // Save completes while no reload is in flight: landed must stay empty.
        saved(&mut s, path, Ok(Reply::Json(Value::Null)));
        let doc = &s.space.sheets[path];
        assert!(!doc.reading && doc.landed.is_empty() && doc.sending.is_empty());

        // Reopen the sheet later: fresh server content must not be overwritten by the old save.
        s.panel = Some(super::super::CARD.into());
        s.space.shown = Some(serde_json::json!({
            "path": path,
            "name": "a.csv",
            "kind": "file",
        }));
        keep(&mut s);
        assert!(s.space.sheets[path].reading && s.space.sheets[path].landed.is_empty());

        loaded(
            &mut s.space,
            path,
            &url,
            Ok(Reply::Sheet(Box::new(fresh), "read".into())),
        );
        let doc = &s.space.sheets[path];
        let Some(Ok(book)) = &doc.book else {
            panic!("not read")
        };
        assert_eq!(book.sheets[0].cells[&(0, 0)].text, "fresh");
        assert!(!doc.reading && doc.landed.is_empty());
    }

    #[test]
    fn navigating_away_and_back_during_in_flight_reload_preserves_landed() {
        let mut s = State::default();
        s.space.begin(Some(1));
        let path = "mine/a.csv";
        let url = super::super::file_route(path);
        let old = sheet::read("a.csv", b"old\n").unwrap();
        let sheet_name = old.sheets[0].name.clone();
        let item = serde_json::json!({
            "path": path,
            "name": "a.csv",
            "kind": "file",
        });
        let mut doc = Doc {
            url: url.clone(),
            ..Doc::default()
        };
        doc.waiting.insert((sheet_name, 0, 0), "new".into());
        s.space.sheets.insert(path.into(), doc);

        // Sheet is open: keep() queues both Op::Sheet (setting reading=true) and Op::SheetSave.
        s.panel = Some(super::super::CARD.into());
        s.space.shown = Some(item.clone());
        keep(&mut s);
        assert!(s.space.sheets[path].reading && s.space.sheets[path].sending.len() == 1);

        // Save finishes while reload is still in flight -> recorded in landed.
        saved(&mut s, path, Ok(Reply::Json(Value::Null)));
        assert!(s.space.sheets[path].reading && s.space.sheets[path].landed.len() == 1);

        // Navigate away while reload is still in flight -> doc and landed are retained.
        s.panel = None;
        s.space.shown = None;
        keep(&mut s);
        let doc = s
            .space
            .sheets
            .get(path)
            .expect("doc retained while reload is in flight");
        assert!(doc.reading && doc.landed.len() == 1);

        // Navigate back before reload returns -> in-flight Op::Sheet is deduplicated, landed kept.
        s.panel = Some(super::super::CARD.into());
        s.space.shown = Some(item);
        keep(&mut s);
        let doc = &s.space.sheets[path];
        assert!(doc.reading && doc.landed.len() == 1);

        // Reload finally arrives with pre-save server content -> landed edit is applied on top.
        loaded(
            &mut s.space,
            path,
            &url,
            Ok(Reply::Sheet(Box::new(old), "read".into())),
        );
        let doc = &s.space.sheets[path];
        let Some(Ok(book)) = &doc.book else {
            panic!("not read")
        };
        assert_eq!(book.sheets[0].cells[&(0, 0)].text, "new");
        assert!(!doc.reading && doc.landed.is_empty());
    }

    #[test]
    fn a_paste_too_big_to_save_is_refused_before_its_cells_are_made() {
        let mut s = State::default();
        s.space.sheets.insert("a.csv".into(), Doc::default());
        let clip = format!("{}\n{}x", "\t".repeat(9_999), "\n".repeat(9_999));
        paste(&mut s, "a.csv", &clip);
        let doc = &s.space.sheets["a.csv"];
        assert!(doc.error.is_some() && doc.waiting.is_empty());
        assert_eq!(doc.anchor, (0, 0));
    }
}
