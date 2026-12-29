//! A Space page or table that several people edit at once: the shared document the server and
//! every client keep while the file is open (docs/space.md). The file stays the truth: a
//! document is made from it and written back to it.
pub use roxmltree;
pub use similar;
pub use yrs;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Assoc, Doc, GetString, IndexedSequence, OffsetKind, Options, ReadTxn, StateVector, StickyIndex,
    Text, TextRef, Transact, TransactionMut, Update,
};

pub mod live;
pub mod ooxml;
pub mod sheet;
pub mod table;
pub mod zip;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Page,
    Table,
}

impl Kind {
    /// What a file holds, by its name.
    pub fn of(name: &str) -> Option<Kind> {
        let lower = name.to_lowercase();
        if [".md", ".markdown", ".txt"]
            .iter()
            .any(|end| lower.ends_with(end))
        {
            Some(Kind::Page)
        } else if lower.ends_with(table::EXTENSION) {
            Some(Kind::Table)
        } else {
            None
        }
    }

    /// What a file someone may type into is edited as: a page, a table, or for [`plain`] text a
    /// page whose words are kept as they are.
    pub fn editable(name: &str) -> Option<Kind> {
        Kind::of(name).or_else(|| plain(name).then_some(Kind::Page))
    }
}

/// The largest [`plain`] file that is typed into; a longer one is only read.
pub const PLAIN_LIMIT: usize = 1024 * 1024;

/// Whether a file is code, settings or data in plain text: typed into as written, with nothing
/// read as Markdown.
pub fn plain(name: &str) -> bool {
    let extension = name.rsplit_once('.').map(|(_, end)| end.to_lowercase());
    extension.is_some_and(|end| {
        [
            "json",
            "jsonl",
            "yaml",
            "yml",
            "toml",
            "ini",
            "conf",
            "cfg",
            "properties",
            "xml",
            "html",
            "htm",
            "css",
            "scss",
            "less",
            "js",
            "mjs",
            "cjs",
            "jsx",
            "ts",
            "tsx",
            "vue",
            "svelte",
            "py",
            "rs",
            "go",
            "java",
            "kt",
            "swift",
            "c",
            "h",
            "cc",
            "cpp",
            "hpp",
            "cs",
            "php",
            "rb",
            "lua",
            "r",
            "dart",
            "scala",
            "sh",
            "bash",
            "zsh",
            "bat",
            "ps1",
            "sql",
            "graphql",
            "log",
            "srt",
            "vtt",
            "tex",
            "rst",
            "diff",
            "patch",
        ]
        .contains(&end.as_str())
    })
}

/// Byte offsets, as Rust strings index.
pub fn doc() -> Doc {
    Doc::with_options(Options {
        offset_kind: OffsetKind::Bytes,
        ..Options::default()
    })
}

fn page(doc: &Doc) -> TextRef {
    doc.get_or_insert_text("text")
}

/// A document holding `text`: a page's Markdown or a table's JSON.
pub fn load(kind: Kind, text: &str) -> Result<Doc, String> {
    let doc = doc();
    set(&doc, kind, text)?;
    Ok(doc)
}

/// What the document says, as its file holds it.
pub fn text(doc: &Doc, kind: Kind) -> String {
    match kind {
        Kind::Page => {
            let page = page(doc);
            let txn = doc.transact();
            page.get_string(&txn)
        }
        Kind::Table => table::to_text(&table::read(doc)),
    }
}

/// Makes the document say `new`: one replace for a page, the changed cells for a table. Returns
/// the update that carries the change to everyone else.
pub fn set(doc: &Doc, kind: Kind, new: &str) -> Result<Vec<u8>, String> {
    match kind {
        Kind::Page => {
            let page = page(doc);
            let mut txn = doc.transact_mut();
            let old = page.get_string(&txn);
            replace(&mut txn, &page, &old, new);
            Ok(txn.encode_update_v1())
        }
        Kind::Table => Ok(table::write(doc, &table::parse(new)?)),
    }
}

/// Turns `old`, what `text` says now, into `new`, changing only the lines that differ, so
/// whatever someone types elsewhere at the same moment stays where they typed it.
fn replace(txn: &mut TransactionMut, text: &TextRef, old: &str, new: &str) {
    if old == new {
        return;
    }
    // Known limit: a slow diff gives up after 200 ms and changes a larger stretch instead.
    let diff = similar::TextDiff::configure()
        .timeout(std::time::Duration::from_millis(200))
        .diff_lines(old, new);
    let starts = |lines: &[&str]| -> Vec<usize> {
        let mut at = 0;
        let mut starts = vec![0];
        for line in lines {
            at += line.len();
            starts.push(at);
        }
        starts
    };
    let (from, to) = (starts(diff.old_slices()), starts(diff.new_slices()));
    // From the end, so the offsets of what comes before stay right.
    for op in diff.ops().iter().rev() {
        let (tag, a, b) = op.as_tag_tuple();
        if tag == similar::DiffTag::Equal {
            continue;
        }
        let (a, b) = (from[a.start]..from[a.end], to[b.start]..to[b.end]);
        splice(txn, text, a.start, &old[a], &new[b]);
    }
}

/// Turns `old`, which starts at byte `at`, into `new` with one replace at character boundaries.
fn splice(txn: &mut TransactionMut, text: &TextRef, at: usize, old: &str, new: &str) {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let removed = old.len() - prefix - suffix;
    if removed > 0 {
        text.remove_range(txn, (at + prefix) as u32, removed as u32);
    }
    let inserted = &new[prefix..new.len() - suffix];
    if !inserted.is_empty() {
        text.insert(txn, (at + prefix) as u32, inserted);
    }
}

/// Everything in the document, for someone who has nothing yet.
pub fn state(doc: &Doc) -> Vec<u8> {
    doc.transact()
        .encode_state_as_update_v1(&StateVector::default())
}

/// Takes in someone else's change. The same change twice, or out of order, ends the same.
pub fn apply(doc: &Doc, update: &[u8]) -> Result<(), String> {
    let update = Update::decode_v1(update).map_err(|_| "Not a document update".to_owned())?;
    doc.transact_mut()
        .apply_update(update)
        .map_err(|_| "Not a document update".to_owned())
}

/// The change that turns the document as it was last saved (`saved`, its state) into one saying
/// `new`, what someone wrote straight into the file, and the state of that file's document.
/// Applied to the open document the change merges with whatever was typed since, instead of
/// replacing it.
pub fn replay(saved: &[u8], kind: Kind, new: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let base = doc();
    apply(&base, saved)?;
    let before = base.transact().state_vector();
    set(&base, kind, new)?;
    let delta = base.transact().encode_state_as_update_v1(&before);
    Ok((delta, state(&base)))
}

/// What was typed here since `base` (`mine` now says it), put on top of `theirs`, a document
/// that moved on from `base` in other hands and shares no history with this one (the server
/// opened the file again). Both sets of changes stay. Returns the update to send.
pub fn rebase(kind: Kind, base: &str, mine: &str, theirs: &Doc) -> Result<Vec<u8>, String> {
    let merged = {
        let start = load(kind, base)?;
        let saved = state(&start);
        apply(&start, &replay(&saved, kind, mine)?.0)?;
        apply(&start, &replay(&saved, kind, &text(theirs, kind))?.0)?;
        text(&start, kind)
    };
    set(theirs, kind, &merged)
}

/// A caret at byte `index` of a page, as a position that keeps its place as text around it
/// changes. Sent to the others, who turn it back with [`offset`].
pub fn anchor(doc: &Doc, index: usize) -> Option<Vec<u8>> {
    let page = page(doc);
    let txn = doc.transact();
    let index = index.min(page.len(&txn) as usize) as u32;
    page.sticky_index(&txn, index, Assoc::After)
        .map(|sticky| sticky.encode_v1())
}

/// Where an [`anchor`] is now, in bytes.
pub fn offset(doc: &Doc, anchor: &[u8]) -> Option<usize> {
    let sticky = StickyIndex::decode_v1(anchor).ok()?;
    let txn = doc.transact();
    sticky.get_offset(&txn).map(|at| at.index as usize)
}

/// Where bytes `from..to` of a page as it was at `saved` (its [`state`]) are in `doc` now, which
/// moved on from it. Text others put in or next to the stretch stays out of it; a stretch with
/// nothing in it (`from == to`) stays empty.
pub fn moved(saved: &[u8], from: usize, to: usize, doc: &Doc) -> Option<(usize, usize)> {
    let then = self::doc();
    apply(&then, saved).ok()?;
    let (start, end) = {
        let page = page(&then);
        let txn = then.transact();
        let len = page.len(&txn) as usize;
        let (from, to) = (from.min(len), to.min(len));
        let start = page.sticky_index(&txn, from as u32, Assoc::After)?;
        let end = if to > from {
            page.sticky_index(&txn, to as u32, Assoc::Before)?
        } else {
            start.clone()
        };
        (start, end)
    };
    let txn = doc.transact();
    let at = |sticky: &StickyIndex| sticky.get_offset(&txn).map(|at| at.index as usize);
    let (start, end) = (at(&start)?, at(&end)?);
    Some((start, end.max(start)))
}

/// The origin of what this client typed into a page, so [`Undo`] takes back only that.
pub const TYPED: &str = "typed";

/// Replaces bytes `from..to` of a page with `insert`, as typed here.
pub fn type_into(doc: &Doc, from: usize, to: usize, insert: &str) {
    let page = page(doc);
    let mut txn = doc.transact_mut_with(TYPED);
    if to > from {
        page.remove_range(&mut txn, from as u32, (to - from) as u32);
    }
    if !insert.is_empty() {
        page.insert(&mut txn, from as u32, insert);
    }
}

/// Undo and redo of what was typed here into a page ([`type_into`]), leaving everyone else's
/// words where they are.
pub struct Undo {
    manager: yrs::UndoManager,
    doc: std::sync::Arc<str>,
}

impl Undo {
    pub fn new(doc: &Doc) -> Undo {
        let mut manager = yrs::UndoManager::new();
        manager.expand_scope(doc, &page(doc));
        manager.include_origin(TYPED);
        Undo {
            manager,
            doc: doc.guid(),
        }
    }

    /// Whether this is the one for `doc` (a rejoin makes a new document).
    pub fn of(&self, doc: &Doc) -> bool {
        self.doc == doc.guid()
    }

    /// Whether anything changed.
    pub fn undo(&mut self) -> bool {
        self.manager.undo_blocking()
    }

    pub fn redo(&mut self) -> bool {
        self.manager.redo_blocking()
    }
}

#[cfg(test)]
mod tests;
