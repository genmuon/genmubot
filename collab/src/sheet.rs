//! Excel and CSV files as they look and as they are edited (docs/space.md): read into
//! sheets of cells with their widths, merges and styles, and written back by changing only the
//! cells that changed, so everything else in the file (charts, formulas, formats, other sheets)
//! stays as it was.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod change;
mod format;
mod formula;

use crate::ooxml::{attr, parse_xml, rel_id, resolve_target};
use crate::zip::{Zip, ZipLimits};
pub use change::whole::{put_back, whole, Held, Whole};
pub use change::{Change, Look, Op, CHANGE_LIMIT, NO_COLOR};
pub use format::{general, show};

/// Cells past this many in a workbook are not read; the sheet says it was cut.
pub const CELL_LIMIT: usize = 1_000_000;
/// The most text a workbook's cells hold between them once read; the rest reads as cut. Twice
/// what the file may unpack to (a cell holds what it shows and what it edits as), so only text
/// repeated through shared strings gets here.
#[cfg(not(test))]
const TEXT_LIMIT: usize = 256 << 20;
#[cfg(test)]
const TEXT_LIMIT: usize = 1 << 20;
/// Excel's own last row and column.
pub const MAX_ROW: u32 = 1_048_576;
pub const MAX_COL: u32 = 16_384;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    #[default]
    General,
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VAlign {
    Top,
    Middle,
    #[default]
    Bottom,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Points; `None` is the workbook's normal size.
    pub size: Option<f32>,
    /// 0xRRGGBB.
    pub color: Option<u32>,
    pub fill: Option<u32>,
    pub align: Align,
    pub valign: VAlign,
    pub wrap: bool,
    /// Left, right, top, bottom: the line's colour when there is one.
    pub borders: [Option<u32>; 4],
    /// The number format code.
    pub format: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    /// What the cell shows.
    pub text: String,
    /// What editing it starts from: the formula with its `=`, or the value.
    pub input: String,
    pub style: usize,
    /// A number (or date), which sits right unless the style says otherwise.
    pub number: bool,
    /// The number itself, as the file stores it.
    pub raw: Option<f64>,
    /// `input` is a formula, not words that start with `=`.
    pub formula: bool,
    /// Part of an array formula or a data table; changing it here would change the others.
    pub locked: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sheet {
    pub name: String,
    /// By (row, column), both from 0.
    pub cells: BTreeMap<(u32, u32), Cell>,
    /// How many rows and columns hold anything.
    pub rows: u32,
    pub cols: u32,
    /// Pixels, where they differ from the defaults.
    pub widths: BTreeMap<u32, f32>,
    pub heights: BTreeMap<u32, f32>,
    pub width: f32,
    pub height: f32,
    pub hidden_rows: BTreeSet<u32>,
    pub hidden_cols: BTreeSet<u32>,
    /// (first row, first col, last row, last col), inclusive.
    pub merges: Vec<(u32, u32, u32, u32)>,
    /// Rows and columns that stay put while the rest scrolls.
    pub frozen: (u32, u32),
    /// Some cells were past [`CELL_LIMIT`].
    pub cut: bool,
    /// Where it is in the zip (Excel only).
    part: String,
    /// How many fields each line of a CSV has, so a line's empty last fields stay.
    fields: Vec<u32>,
    /// Cell ranges claimed by array or data-table formulas (`<f ref="...">`).
    locked_ranges: Vec<(u32, u32, u32, u32)>,
}

impl Sheet {
    pub fn width_of(&self, col: u32) -> f32 {
        if self.hidden_cols.contains(&col) {
            0.0
        } else {
            self.widths.get(&col).copied().unwrap_or(self.width)
        }
    }
    pub fn height_of(&self, row: u32) -> f32 {
        if self.hidden_rows.contains(&row) {
            0.0
        } else {
            self.heights.get(&row).copied().unwrap_or(self.height)
        }
    }
    /// The merge whose top-left is this cell, or that covers it.
    pub fn merge_at(&self, row: u32, col: u32) -> Option<(u32, u32, u32, u32)> {
        self.merges
            .iter()
            .copied()
            .find(|&(r0, c0, r1, c1)| (r0..=r1).contains(&row) && (c0..=c1).contains(&col))
    }
    /// Whether this cell belongs to an array or data-table formula that should be edited in
    /// Excel.
    pub fn is_locked(&self, row: u32, col: u32) -> bool {
        self.cells.get(&(row, col)).is_some_and(|c| c.locked)
            || in_ranges(&self.locked_ranges, row, col)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Excel,
    /// The separator.
    Delimited(char),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Book {
    pub kind: Kind,
    pub sheets: Vec<Sheet>,
    pub styles: Vec<Style>,
    /// Its dates count from 1904 (`workbookPr date1904`), as some Mac workbooks' do.
    pub date1904: bool,
}

impl Book {
    /// What a value typed into a cell of `style` shows once saved, and whether it is a number:
    /// a number in the style's format, a date typed into a date cell as a date.
    pub fn display(&self, value: &str, style: usize) -> (String, bool) {
        let format = self
            .styles
            .get(style)
            .map_or("General", |s| s.format.as_str());
        if format == "@" {
            return (value.to_owned(), false);
        }
        if let Some(words) = value
            .strip_prefix('\'')
            .filter(|_| self.kind == Kind::Excel)
        {
            return (words.to_owned(), false);
        }
        let date = format::is_date(format);
        match number_of(value).or_else(|| date.then(|| format::typed(value)).flatten()) {
            Some(n) => (format::show(n, format), true),
            None => (value.to_owned(), false),
        }
    }

    /// A number the file stores, as a cell of `style` shows it.
    fn shown(&self, raw: f64, style: usize) -> String {
        let format = self
            .styles
            .get(style)
            .map_or("General", |s| s.format.as_str());
        let shift = if self.date1904 && format::is_date(format) {
            format::DAYS_1904
        } else {
            0.0
        };
        format::show(raw + shift, format)
    }

    /// What a block holds when two numbers or more are in it: how many, their sum and their
    /// average. Dates are not summed.
    pub fn summary(
        &self,
        sheet: usize,
        (r0, c0, r1, c1): (u32, u32, u32, u32),
    ) -> Option<[String; 3]> {
        let (mut count, mut sum) = (0u32, 0.0);
        let cells = &self.sheets.get(sheet)?.cells;
        for (_, cell) in cells
            .range((r0, c0)..=(r1, c1))
            .filter(|((_, c), _)| (c0..=c1).contains(c))
        {
            let date = || {
                self.styles
                    .get(cell.style)
                    .is_some_and(|s| format::is_date(&s.format))
            };
            // A CSV's numbers are words the file does not tell apart.
            let raw = cell.raw.or_else(|| number_of(&cell.text));
            if let Some(n) = raw.filter(|_| cell.number && !date()) {
                count += 1;
                sum += n;
            }
        }
        (count > 1).then(|| {
            [
                count.to_string(),
                format::general(sum),
                format::general(sum / f64::from(count)),
            ]
        })
    }

    /// These cells as they are once saved, with every formula they feed worked out again.
    pub fn apply(&mut self, edits: &[Edit]) {
        let mut touched = BTreeSet::new();
        for edit in edits {
            let Some(i) = self.sheets.iter().position(|s| s.name == edit.sheet) else {
                continue;
            };
            let at = (edit.row, edit.col);
            let style = self.sheets[i].cells.get(&at).map_or(0, |cell| cell.style);
            let format = self
                .styles
                .get(style)
                .map_or("General", |s| s.format.as_str());
            let formula = self.kind == Kind::Excel
                && format != "@"
                && edit.value.len() > 1
                && edit.value.starts_with('=');
            let (text, number) = self.display(&edit.value, style);
            let raw = number
                .then(|| {
                    number_of(&edit.value).or_else(|| {
                        let shift = if self.date1904 {
                            format::DAYS_1904
                        } else {
                            0.0
                        };
                        format::typed(&edit.value).map(|n| n - shift)
                    })
                })
                .flatten();
            let sheet = &mut self.sheets[i];
            let cell = sheet.cells.entry(at).or_default();
            cell.input = edit.value.clone();
            (cell.number, cell.raw, cell.formula) = (number, raw, formula);
            // Empty until it is worked out; one that cannot be shows as it was written.
            cell.text = if formula { String::new() } else { text };
            sheet.rows = sheet.rows.max(edit.row + 1);
            sheet.cols = sheet.cols.max(edit.col + 1);
            touched.insert((i, edit.row, edit.col));
        }
        formula::work_out(self, &formula::Stale::After(&touched));
        for (i, row, col) in touched {
            if let Some(cell) = self.sheets[i].cells.get_mut(&(row, col)) {
                if cell.formula && cell.text.is_empty() && cell.raw.is_none() {
                    cell.text = cell.input.clone();
                }
            }
        }
    }
}

/// One cell set to what someone typed. An empty value clears it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Edit {
    pub sheet: String,
    pub row: u32,
    pub col: u32,
    pub value: String,
}

/// Whether a file name is a sheet this module reads and writes.
pub fn kind_of(name: &str) -> Option<Kind> {
    let lower = name.to_lowercase();
    if lower.ends_with(".xlsx") || lower.ends_with(".xlsm") {
        Some(Kind::Excel)
    } else if lower.ends_with(".csv") {
        Some(Kind::Delimited(','))
    } else if lower.ends_with(".tsv") {
        Some(Kind::Delimited('\t'))
    } else {
        None
    }
}

/// `A1`'s letters for a column from 0.
pub fn column_name(mut col: u32) -> String {
    let mut name = Vec::new();
    loop {
        name.push(b'A' + (col % 26) as u8);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    name.reverse();
    String::from_utf8(name).unwrap_or_default()
}

/// `B3` as (row 2, col 1).
pub fn cell_ref(text: &str) -> Option<(u32, u32)> {
    let text = text.trim_start_matches('$');
    let letters = text.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    if letters == 0 || letters > 3 {
        return None;
    }
    let col = text[..letters].bytes().fold(0u32, |sum, b| {
        sum * 26 + u32::from(b.to_ascii_uppercase() - b'A' + 1)
    }) - 1;
    let row: u32 = text[letters..].trim_start_matches('$').parse().ok()?;
    ((1..=MAX_ROW).contains(&row) && col < MAX_COL).then(|| (row - 1, col))
}

pub fn read(name: &str, bytes: &[u8]) -> Result<Book, String> {
    match kind_of(name) {
        Some(Kind::Excel) => excel(bytes),
        Some(Kind::Delimited(comma)) => Ok(delimited(&decode(bytes).0, comma)),
        None => Err("不是表格文件".into()),
    }
}

/// Reads an `.xlsx` workbook with caller-supplied ZIP and extracted-text limits, falling back
/// to numbered `xl/worksheets/sheetN.xml` entries when relationships or `workbook.xml` are absent.
pub fn read_excel_bounded(
    bytes: &[u8],
    zip_limits: ZipLimits,
    text_limit: usize,
) -> Result<Book, String> {
    excel_with_options(bytes, Some(zip_limits), text_limit, true)
}

/// The same file with these cells changed.
pub fn write(name: &str, bytes: &[u8], edits: &[Edit]) -> Result<Vec<u8>, String> {
    let changes: Vec<Change> = edits.iter().cloned().map(Change::Cell).collect();
    change(name, bytes, &changes)
}

/// The same file with these changes made to it, one after another.
pub fn change(name: &str, bytes: &[u8], changes: &[Change]) -> Result<Vec<u8>, String> {
    match kind_of(name) {
        Some(Kind::Excel) => change::excel(bytes, changes),
        Some(Kind::Delimited(comma)) => {
            let (text, encoding, had_errors) = decode(bytes);
            if had_errors {
                return Err("这份文件不能在这里编辑".into());
            }
            let mut book = delimited(&text, comma);
            let sheet = &mut book.sheets[0];
            // Written back from what was read: a file cut short would lose the rest.
            if sheet.cut {
                return Err("表格太大，不能在这里改".into());
            }
            for change in changes {
                match change {
                    Change::Cell(edit) => {
                        if edit.row >= MAX_ROW || edit.col >= MAX_COL {
                            return Err("超出了表格的范围".into());
                        }
                        set_plain(sheet, edit.row, edit.col, &edit.value);
                    }
                    Change::Op(op) => change::plain(sheet, op)?,
                }
            }
            let text = to_delimited(sheet, comma, text.contains("\r\n")).ok_or("文件最大 25 MB")?;
            Ok(encode(&text, encoding))
        }
        None => Err("不是表格文件".into()),
    }
}

fn set_plain(sheet: &mut Sheet, row: u32, col: u32, value: &str) {
    if value.is_empty() {
        sheet.cells.remove(&(row, col));
    } else {
        sheet.cells.insert(
            (row, col),
            Cell {
                text: value.into(),
                input: value.into(),
                number: value.trim().parse::<f64>().is_ok(),
                ..Cell::default()
            },
        );
    }
}

// ---- CSV ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Utf8 { bom: bool },
    Utf16Le,
    Utf16Be,
    Legacy(&'static encoding_rs::Encoding),
}

/// Excel saves CSV in the system's encoding: GBK in China, Shift_JIS in Japan, Big5 in Taiwan.
/// Also returns whether any bytes had to be replaced with U+FFFD.
fn decode(bytes: &[u8]) -> (String, Encoding, bool) {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (text, had_errors) = encoding_rs::UTF_16LE.decode_without_bom_handling(rest);
        return (text.into_owned(), Encoding::Utf16Le, had_errors);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (text, had_errors) = encoding_rs::UTF_16BE.decode_without_bom_handling(rest);
        return (text.into_owned(), Encoding::Utf16Be, had_errors);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return match std::str::from_utf8(rest) {
            Ok(text) => (text.to_owned(), Encoding::Utf8 { bom: true }, false),
            Err(_) => (
                String::from_utf8_lossy(rest).into_owned(),
                Encoding::Utf8 { bom: true },
                true,
            ),
        };
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return (text.to_owned(), Encoding::Utf8 { bom: false }, false);
    }
    let strict = |encoding: &'static encoding_rs::Encoding| {
        encoding
            .decode_without_bom_handling_and_without_replacement(bytes)
            .map(|text| text.into_owned())
    };
    // Japanese has kana; Chinese read as Shift_JIS is half-width katakana instead. Kana whose
    // bytes are a common traditional character in GBK tell nothing.
    if let Some(text) = strict(encoding_rs::SHIFT_JIS) {
        let kana = text
            .chars()
            .filter(|&c| {
                ('\u{3040}'..='\u{30ff}').contains(&c)
                    && !"゜ぇっづなにのばまゃゅゆょわアォカゲゴジテトネビベホポマミムユラリロヴ"
                        .contains(c)
            })
            .count();
        let half = text
            .chars()
            .filter(|c| ('\u{ff61}'..='\u{ff9f}').contains(c))
            .count();
        if kana > half {
            return (text, Encoding::Legacy(encoding_rs::SHIFT_JIS), false);
        }
    }
    // Traditional Chinese read as GB18030 lands in its private-use rows.
    if let Some(text) = strict(encoding_rs::GB18030) {
        if !text.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c)) {
            return (text, Encoding::Legacy(encoding_rs::GB18030), false);
        }
    }
    if let Some(text) = strict(encoding_rs::BIG5) {
        return (text, Encoding::Legacy(encoding_rs::BIG5), false);
    }
    let (text, had_errors) = encoding_rs::GB18030.decode_without_bom_handling(bytes);
    (
        text.into_owned(),
        Encoding::Legacy(encoding_rs::GB18030),
        had_errors,
    )
}

/// Back in the encoding the file came in. What that encoding cannot spell makes it UTF-8 with
/// a byte-order mark, which every Excel opens.
fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    let utf8 = |bom: bool| {
        let mut out = if bom { vec![0xEF, 0xBB, 0xBF] } else { vec![] };
        out.extend_from_slice(text.as_bytes());
        out
    };
    match encoding {
        Encoding::Utf8 { bom } => utf8(bom),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let mut out = if encoding == Encoding::Utf16Le {
                vec![0xFF, 0xFE]
            } else {
                vec![0xFE, 0xFF]
            };
            for unit in text.encode_utf16() {
                out.extend_from_slice(&if encoding == Encoding::Utf16Le {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
            out
        }
        Encoding::Legacy(encoding) => {
            let (bytes, _, lossy) = encoding.encode(text);
            if lossy {
                utf8(true)
            } else {
                bytes.into_owned()
            }
        }
    }
}

fn delimited(text: &str, comma: char) -> Book {
    let mut sheet = Sheet {
        width: 100.0,
        height: 24.0,
        ..Sheet::default()
    };
    let (mut row, mut col) = (0u32, 0u32);
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let put = |sheet: &mut Sheet, row: u32, col: u32, cell: &mut String| {
        let value = std::mem::take(cell);
        if !value.is_empty() && sheet.cells.len() < CELL_LIMIT {
            set_plain(sheet, row, col, &value);
        } else if !value.is_empty() {
            sheet.cut = true;
        }
    };
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        if quoted {
            if c != '"' {
                cell.push(c);
            } else if chars.peek() == Some(&'"') {
                cell.push('"');
                chars.next();
            } else {
                quoted = false;
            }
        } else if c == '"' && cell.is_empty() {
            quoted = true;
        } else if c == comma {
            put(&mut sheet, row, col, &mut cell);
            col = col.saturating_add(1);
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            put(&mut sheet, row, col, &mut cell);
            sheet.cols = sheet.cols.max(col.saturating_add(1));
            sheet.fields.push(col.saturating_add(1));
            row = row.saturating_add(1);
            col = 0;
            any = false;
        } else {
            cell.push(c);
        }
    }
    if any {
        put(&mut sheet, row, col, &mut cell);
        sheet.cols = sheet.cols.max(col.saturating_add(1));
        sheet.fields.push(col.saturating_add(1));
        row = row.saturating_add(1);
    }
    sheet.rows = row;
    Book {
        kind: Kind::Delimited(comma),
        sheets: vec![sheet],
        styles: vec![Style::default()],
        date1904: false,
    }
}

/// The sheet as CSV text; `None` past what a space file may hold (edits far out to the right or
/// bottom would otherwise make an enormous file).
fn to_delimited(sheet: &Sheet, comma: char, crlf: bool) -> Option<String> {
    let rows = sheet
        .cells
        .keys()
        .map(|&(r, _)| r + 1)
        .max()
        .unwrap_or(0)
        .max(sheet.rows);
    let mut out = String::new();
    let mut cells = sheet.cells.iter().peekable();
    for row in 0..rows {
        let mut col = 0;
        while let Some(((_, c), cell)) = cells.next_if(|((r, _), _)| *r == row) {
            while col < *c {
                out.push(comma);
                col += 1;
            }
            let value = &cell.input;
            if value.contains([comma, '"', '\n', '\r']) {
                out.push('"');
                out.push_str(&value.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(value);
            }
        }
        while col + 1 < sheet.fields.get(row as usize).copied().unwrap_or(0) {
            out.push(comma);
            col += 1;
        }
        out.push_str(if crlf { "\r\n" } else { "\n" });
        if out.len() > 25 * 1024 * 1024 {
            return None;
        }
    }
    Some(out)
}

// ---- Excel ----

fn xml(text: &str) -> Result<roxmltree::Document<'_>, String> {
    parse_xml(text).map_err(|_| "表格文件坏了".to_string())
}

fn kids<'a, 'i>(
    node: roxmltree::Node<'a, 'i>,
    name: &'static str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> {
    node.children().filter(move |n| n.tag_name().name() == name)
}
fn kid<'a, 'i>(
    node: roxmltree::Node<'a, 'i>,
    name: &'static str,
) -> Option<roxmltree::Node<'a, 'i>> {
    kids(node, name).next()
}
fn flag(node: roxmltree::Node, name: &str) -> bool {
    matches!(attr(node, name), Some("1" | "true"))
}
/// The text of an `<si>` or `<is>`, leaving out phonetic guides (`<rPh>`).
fn plain(node: roxmltree::Node) -> String {
    node.descendants()
        .filter(|n| {
            n.tag_name().name() == "t" && !n.ancestors().any(|a| a.tag_name().name() == "rPh")
        })
        .filter_map(|n| n.text())
        .collect()
}

/// The workbook's sheets in tab order: name, part, hidden.
fn sheet_parts(zip: &Zip, lenient: bool) -> Result<Vec<(String, String, bool)>, String> {
    let book_text = if lenient {
        zip.read_string_lossy("xl/workbook.xml", true)
            .map_err(|e| e.to_string())?
    } else {
        zip.text("xl/workbook.xml")
    };
    let mut parts = if let Some(book_text) = book_text {
        let book = xml(&book_text)?;
        let rels_text = if lenient {
            zip.read_string_lossy("xl/_rels/workbook.xml.rels", true)
                .map_err(|e| e.to_string())?
                .unwrap_or_default()
        } else {
            let t = zip.text("xl/_rels/workbook.xml.rels").unwrap_or_default();
            if zip.limit_exceeded() {
                return Err("表格文件坏了".into());
            }
            t
        };
        let rels = xml(if rels_text.is_empty() {
            "<r/>"
        } else {
            &rels_text
        })?;
        let targets: HashMap<&str, String> = rels
            .descendants()
            .filter(|n| n.tag_name().name() == "Relationship")
            .filter_map(|n| Some((attr(n, "Id")?, resolve_target("xl", attr(n, "Target")?))))
            .collect();
        let mut idx = 0usize;
        book.descendants()
            .filter(|n| n.tag_name().name() == "sheet")
            .filter_map(|n| {
                idx += 1;
                let target = rel_id(n)
                    .or_else(|| attr(n, "id"))
                    .and_then(|id| targets.get(id).cloned());
                let target = match target {
                    Some(t) => t,
                    None if lenient => format!("xl/worksheets/sheet{idx}.xml"),
                    None => return None,
                };
                let name = match attr(n, "name").filter(|s| !s.is_empty()) {
                    Some(name) => name.to_owned(),
                    None if lenient => format!("Sheet{idx}"),
                    None => return None,
                };
                Some((
                    name,
                    target,
                    matches!(attr(n, "state"), Some("hidden" | "veryHidden")),
                ))
            })
            .collect()
    } else if lenient {
        Vec::new()
    } else {
        return Err(if zip.limit_exceeded() {
            "表格文件坏了"
        } else {
            "不是 Excel 表格"
        }
        .into());
    };
    if lenient && parts.is_empty() {
        let mut discovered: Vec<(usize, String)> = zip
            .entry_names_normalized()
            .into_iter()
            .filter_map(|name| {
                let lower = name.to_ascii_lowercase();
                let num_str = lower
                    .strip_prefix("xl/worksheets/sheet")?
                    .strip_suffix(".xml")?;
                let num = num_str.parse::<usize>().ok()?;
                Some((num, name))
            })
            .collect();
        discovered.sort_by_key(|(n, _)| *n);
        for (n, path) in discovered {
            parts.push((format!("Sheet{n}"), path, false));
        }
    }
    Ok(parts)
}

fn theme(zip: &Zip) -> Vec<u32> {
    let Some(text) = zip.text("xl/theme/theme1.xml") else {
        return vec![];
    };
    let Ok(doc) = xml(&text) else { return vec![] };
    let Some(scheme) = doc
        .descendants()
        .find(|n| n.tag_name().name() == "clrScheme")
    else {
        return vec![];
    };
    scheme
        .children()
        .filter(|n| n.is_element())
        .map(|slot| {
            slot.descendants()
                .find_map(|n| match n.tag_name().name() {
                    "srgbClr" => attr(n, "val").and_then(|v| u32::from_str_radix(v, 16).ok()),
                    "sysClr" => attr(n, "lastClr").and_then(|v| u32::from_str_radix(v, 16).ok()),
                    _ => None,
                })
                .unwrap_or(0)
        })
        .collect()
}

fn styles(zip: &Zip, theme: &[u32]) -> Vec<Style> {
    let Some(text) = zip.text("xl/styles.xml") else {
        return vec![Style {
            format: "General".into(),
            ..Style::default()
        }];
    };
    let Ok(doc) = xml(&text) else {
        return vec![Style {
            format: "General".into(),
            ..Style::default()
        }];
    };
    let root = doc.root_element();
    let custom: HashMap<u32, String> = kid(root, "numFmts")
        .map(|n| {
            kids(n, "numFmt")
                .filter_map(|f| {
                    Some((
                        attr(f, "numFmtId")?.parse().ok()?,
                        attr(f, "formatCode")?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let fonts: Vec<roxmltree::Node> = kid(root, "fonts")
        .map(|n| kids(n, "font").collect())
        .unwrap_or_default();
    let fills: Vec<roxmltree::Node> = kid(root, "fills")
        .map(|n| kids(n, "fill").collect())
        .unwrap_or_default();
    let borders: Vec<roxmltree::Node> = kid(root, "borders")
        .map(|n| kids(n, "border").collect())
        .unwrap_or_default();
    let normal = fonts
        .first()
        .and_then(|f| kid(*f, "sz"))
        .and_then(|s| attr(s, "val")?.parse::<f32>().ok());
    let Some(xfs) = kid(root, "cellXfs") else {
        return vec![Style {
            format: "General".into(),
            ..Style::default()
        }];
    };
    kids(xfs, "xf")
        .map(|xf| {
            let id = |name| {
                attr(xf, name)
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(0)
            };
            let mut style = Style::default();
            let format_id = id("numFmtId") as u32;
            style.format = custom
                .get(&format_id)
                .cloned()
                .or_else(|| format::builtin(format_id).map(str::to_owned))
                .unwrap_or_else(|| "General".into());
            if let Some(font) = fonts.get(id("fontId")) {
                let on = |name| {
                    kid(*font, name)
                        .is_some_and(|n| !matches!(attr(n, "val"), Some("0" | "false" | "none")))
                };
                style.bold = on("b");
                style.italic = on("i");
                style.underline = on("u");
                style.strike = on("strike");
                style.size = kid(*font, "sz")
                    .and_then(|s| attr(s, "val")?.parse().ok())
                    .filter(|&size| Some(size) != normal);
                style.color = kid(*font, "color").and_then(|c| format::color(c, theme));
            }
            if let Some(pattern) = fills.get(id("fillId")).and_then(|f| kid(*f, "patternFill")) {
                if attr(pattern, "patternType").is_some_and(|t| t != "none") {
                    style.fill = kid(pattern, "fgColor").and_then(|c| format::color(c, theme));
                }
            }
            if let Some(border) = borders.get(id("borderId")) {
                for (slot, side) in ["left", "right", "top", "bottom"].iter().enumerate() {
                    if let Some(line) = kid(*border, side)
                        .filter(|n| attr(*n, "style").is_some_and(|s| s != "none"))
                    {
                        style.borders[slot] = Some(
                            kid(line, "color")
                                .and_then(|c| format::color(c, theme))
                                .unwrap_or(0),
                        );
                    }
                }
            }
            if let Some(alignment) = kid(xf, "alignment") {
                style.align = match attr(alignment, "horizontal") {
                    Some("left") => Align::Left,
                    Some("center" | "centerContinuous" | "distributed") => Align::Center,
                    Some("right") => Align::Right,
                    _ => Align::General,
                };
                style.valign = match attr(alignment, "vertical") {
                    Some("top") => VAlign::Top,
                    Some("center" | "distributed" | "justify") => VAlign::Middle,
                    _ => VAlign::Bottom,
                };
                style.wrap = flag(alignment, "wrapText");
            }
            style
        })
        .collect()
}

/// Excel's column width (characters of the normal font) in pixels.
fn width_px(chars: f32) -> f32 {
    (chars * 7.0 + 5.0).round().max(0.0)
}

/// Whether a cell's `<f>` fills other cells too: an array formula or a data table. Those are
/// edited in Excel. A shared formula is only a shorter way to write one in each cell.
fn spread(f: roxmltree::Node) -> bool {
    matches!(attr(f, "t"), Some("array" | "dataTable"))
}

/// Cell ranges claimed by array and data-table formulas in `sheetData`.
fn formula_ranges(data: roxmltree::Node) -> Vec<(u32, u32, u32, u32)> {
    let mut ranges = Vec::new();
    for row in kids(data, "row") {
        for c in kids(row, "c") {
            let Some(reference) = kid(c, "f")
                .filter(|f| spread(*f))
                .and_then(|f| attr(f, "ref"))
            else {
                continue;
            };
            let (from, to) = reference.split_once(':').unwrap_or((reference, reference));
            if let (Some((r0, c0)), Some((r1, c1))) = (cell_ref(from), cell_ref(to)) {
                ranges.push((r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)));
            }
        }
    }
    ranges
}

fn in_ranges(ranges: &[(u32, u32, u32, u32)], row: u32, col: u32) -> bool {
    ranges
        .iter()
        .any(|&(r0, c0, r1, c1)| (r0..=r1).contains(&row) && (c0..=c1).contains(&col))
}

/// Whether the workbook counts its dates from 1904.
fn date1904(zip: &Zip) -> bool {
    zip.text("xl/workbook.xml").is_some_and(|text| {
        xml(&text).is_ok_and(|doc| {
            doc.descendants()
                .find(|n| n.tag_name().name() == "workbookPr")
                .is_some_and(|pr| flag(pr, "date1904"))
        })
    })
}

fn excel(bytes: &[u8]) -> Result<Book, String> {
    excel_with_options(bytes, None, TEXT_LIMIT, false)
}

fn excel_with_options(
    bytes: &[u8],
    zip_limits: Option<ZipLimits>,
    text_limit: usize,
    lenient: bool,
) -> Result<Book, String> {
    let mut book = parsed(bytes, zip_limits, text_limit, lenient)?;
    // Files a program wrote often leave their formulas for Excel to work out.
    formula::work_out(&mut book, &formula::Stale::Unsaid);
    Ok(book)
}

/// The workbook as the file has it, a formula with no stored result still without one.
fn parsed(
    bytes: &[u8],
    zip_limits: Option<ZipLimits>,
    text_limit: usize,
    lenient: bool,
) -> Result<Book, String> {
    let zip = match zip_limits {
        Some(limits) => Zip::open_with_limits(bytes, limits).map_err(|e| e.to_string())?,
        None => Zip::open(bytes).ok_or("不是 Excel 表格，或者文件坏了")?,
    };
    let date1904 = date1904(&zip);
    // What a stored date adds up to in the 1900 days the formats count in.
    let shift = if date1904 { format::DAYS_1904 } else { 0.0 };
    let theme = theme(&zip);
    let styles = styles(&zip, &theme);
    let strings_xml = if lenient {
        zip.read_string_lossy("xl/sharedStrings.xml", true)
            .map_err(|e| e.to_string())?
    } else {
        zip.text("xl/sharedStrings.xml")
    };
    let strings: Vec<String> = match strings_xml {
        Some(text) => {
            let doc = xml(&text)?;
            kids(doc.root_element(), "si").map(plain).collect()
        }
        None => vec![],
    };
    if !lenient && zip.limit_exceeded() {
        return Err("表格文件坏了".into());
    }
    let mut total = 0usize;
    let mut letters = 0usize;
    let mut sheets = Vec::new();
    for (name, part, hidden) in sheet_parts(&zip, lenient)? {
        if hidden {
            continue;
        }
        // A chart sheet or a missing part reads as an empty sheet, so the tabs stay the workbook's.
        let text = if lenient {
            zip.read_string_lossy(&part, true)
                .map_err(|e| e.to_string())?
                .unwrap_or_default()
        } else {
            let t = zip.text(&part).unwrap_or_default();
            if zip.limit_exceeded() {
                return Err("表格文件坏了".into());
            }
            t
        };
        let mut sheet = Sheet {
            name,
            part,
            width: width_px(8.43),
            height: 20.0,
            ..Sheet::default()
        };
        if text.is_empty() {
            sheets.push(sheet);
            continue;
        }
        let doc = xml(&text)?;
        let root = doc.root_element();
        if let Some(format) = kid(root, "sheetFormatPr") {
            if let Some(width) = attr(format, "defaultColWidth").and_then(|w| w.parse().ok()) {
                sheet.width = width_px(width);
            } else if let Some(base) =
                attr(format, "baseColWidth").and_then(|w| w.parse::<f32>().ok())
            {
                sheet.width = width_px(base + 0.71);
            }
            if let Some(height) =
                attr(format, "defaultRowHeight").and_then(|h| h.parse::<f32>().ok())
            {
                sheet.height = (height * 4.0 / 3.0).round();
            }
        }
        if let Some(cols) = kid(root, "cols") {
            for col in kids(cols, "col") {
                let (Some(min), Some(max)) = (
                    attr(col, "min").and_then(|v| v.parse::<u32>().ok()),
                    attr(col, "max").and_then(|v| v.parse::<u32>().ok()),
                ) else {
                    continue;
                };
                let width = attr(col, "width").and_then(|w| w.parse::<f32>().ok());
                // A run over every column says how wide they all are; one starting later, or
                // hiding them, is gone through like any other.
                if max >= MAX_COL && min <= 1 && !flag(col, "hidden") {
                    if let Some(width) = width {
                        sheet.width = width_px(width);
                    }
                    continue;
                }
                for index in min.saturating_sub(1)..max.min(MAX_COL) {
                    if flag(col, "hidden") {
                        sheet.hidden_cols.insert(index);
                    } else if let Some(width) = width {
                        sheet.widths.insert(index, width_px(width));
                    }
                }
            }
        }
        if let Some(pane) = doc.descendants().find(|n| {
            n.tag_name().name() == "pane"
                && matches!(attr(*n, "state"), Some("frozen" | "frozenSplit"))
        }) {
            let split = |name| {
                attr(pane, name)
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(0.0) as u32
            };
            sheet.frozen = (split("ySplit"), split("xSplit"));
        }
        if let Some(data) = kid(root, "sheetData") {
            let locked_ranges = formula_ranges(data);
            // A shared formula is written once, where it starts; the rest say which one.
            let mut shared: HashMap<&str, (u32, u32, &str)> = HashMap::new();
            let mut next_row = 0u32;
            'rows: for row in kids(data, "row") {
                if sheet.cut {
                    break;
                }
                let r = attr(row, "r")
                    .and_then(|v| v.parse::<u32>().ok())
                    .map_or(next_row, |r| r.saturating_sub(1));
                next_row = r.saturating_add(1);
                if r >= MAX_ROW {
                    continue;
                }
                if flag(row, "hidden") {
                    sheet.hidden_rows.insert(r);
                }
                if let Some(height) = attr(row, "ht").and_then(|h| h.parse::<f32>().ok()) {
                    if flag(row, "customHeight") || (height * 4.0 / 3.0).round() != sheet.height {
                        sheet.heights.insert(r, (height * 4.0 / 3.0).round());
                    }
                }
                let mut next_col = 0u32;
                for c in kids(row, "c") {
                    if sheet.cut || total >= CELL_LIMIT {
                        sheet.cut = true;
                        break 'rows;
                    }
                    let (row_at, col) = attr(c, "r").and_then(cell_ref).unwrap_or((r, next_col));
                    next_col = col.saturating_add(1);
                    if row_at >= MAX_ROW || col >= MAX_COL {
                        continue;
                    }
                    let style = attr(c, "s")
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(0);
                    let value = kid(c, "v").and_then(|v| v.text()).unwrap_or_default();
                    let formula = kid(c, "f");
                    let formula_text: Option<Cow<'_, str>> = formula.and_then(|f| {
                        let own = f.text().filter(|text| !text.is_empty());
                        let si = attr(f, "si").filter(|_| attr(f, "t") == Some("shared"));
                        match (own, si) {
                            (Some(own), Some(si)) => {
                                shared.insert(si, (row_at, col, own));
                                Some(Cow::Borrowed(own))
                            }
                            (None, Some(si)) => shared.get(si).map(|&(r0, c0, own)| {
                                Cow::Owned(formula::filled(
                                    own,
                                    i64::from(row_at) - i64::from(r0),
                                    i64::from(col) - i64::from(c0),
                                ))
                            }),
                            (own, None) => own.map(Cow::Borrowed),
                        }
                    });
                    // One that follows a shared formula the file does not have says nothing.
                    let locked = formula.is_some_and(|f| {
                        spread(f) || (formula_text.is_none() && attr(f, "t") == Some("shared"))
                    }) || in_ranges(&locked_ranges, row_at, col);
                    let format = styles.get(style).map_or("General", |s| s.format.as_str());
                    let date = format::is_date(format);
                    let (text, number): (Cow<'_, str>, bool) = match attr(c, "t") {
                        Some("s") => (
                            Cow::Borrowed(
                                value
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|i| strings.get(i))
                                    .map(String::as_str)
                                    .unwrap_or_default(),
                            ),
                            false,
                        ),
                        Some("inlineStr") => (
                            Cow::Owned(kid(c, "is").map(plain).unwrap_or_default()),
                            false,
                        ),
                        Some("b") => (
                            Cow::Borrowed(if value == "1" { "TRUE" } else { "FALSE" }),
                            false,
                        ),
                        Some("str" | "e") => (Cow::Borrowed(value), false),
                        _ => match value.parse::<f64>() {
                            Ok(number) if date => {
                                (Cow::Owned(format::show(number + shift, format)), true)
                            }
                            Ok(number) => (Cow::Owned(format::show(number, format)), true),
                            Err(_) => (Cow::Borrowed(value), false),
                        },
                    };
                    let editable_date = if formula_text.is_none() && number && date {
                        value
                            .parse::<f64>()
                            .ok()
                            .map(|n| format::editable(n + shift, format))
                    } else {
                        None
                    };
                    let raw = match attr(c, "t") {
                        None | Some("n") => value.parse::<f64>().ok(),
                        _ => None,
                    };
                    let input_len = match &formula_text {
                        Some(f) => f.len().saturating_add(1),
                        None if number && date => {
                            editable_date.as_ref().map_or(text.len(), String::len)
                        }
                        None if number => value.len(),
                        None => text.len(),
                    };
                    if text.is_empty() && input_len == 0 && style == 0 && !locked {
                        continue;
                    }
                    // One shared string can stand in a great many cells, so the text is counted
                    // as the cells hold it, not as the file does.
                    let next_letters = letters.saturating_add(text.len()).saturating_add(input_len);
                    let mut text = text;
                    if total >= CELL_LIMIT || next_letters > text_limit {
                        if lenient && letters == 0 && text_limit > 0 && !text.is_empty() {
                            let end = text.floor_char_boundary(text_limit);
                            text = Cow::Owned(text[..end].to_owned());
                            sheet.cut = true;
                        } else {
                            sheet.cut = true;
                            break 'rows;
                        }
                    }
                    letters = next_letters;
                    let text = text.into_owned();
                    let formula = formula_text.is_some();
                    let input = match formula_text {
                        Some(f) => format!("={f}"),
                        // A date edits as one a save reads back, whatever the format shows.
                        None if number && date => editable_date.unwrap_or_else(|| text.clone()),
                        None if number => value.to_owned(),
                        // Words that would read as something else say they are words.
                        None if format != "@" && !matches!(attr(c, "t"), Some("b" | "e")) => {
                            worded(&text).into_owned()
                        }
                        None => text.clone(),
                    };
                    total += 1;
                    sheet.rows = sheet.rows.max(row_at.saturating_add(1));
                    sheet.cols = sheet.cols.max(col.saturating_add(1));
                    sheet.cells.insert(
                        (row_at, col),
                        Cell {
                            text,
                            input,
                            style,
                            number,
                            raw,
                            formula,
                            locked,
                        },
                    );
                }
            }
            for &(r0, c0, r1, c1) in &locked_ranges {
                let area = u64::from(r1 - r0 + 1) * u64::from(c1 - c0 + 1);
                if area <= 10_000 {
                    for r in r0..=r1 {
                        for c in c0..=c1 {
                            if let std::collections::btree_map::Entry::Vacant(e) =
                                sheet.cells.entry((r, c))
                            {
                                if total >= CELL_LIMIT {
                                    sheet.cut = true;
                                    break;
                                }
                                total += 1;
                                sheet.rows = sheet.rows.max(r.saturating_add(1));
                                sheet.cols = sheet.cols.max(c.saturating_add(1));
                                e.insert(Cell {
                                    locked: true,
                                    ..Cell::default()
                                });
                            }
                        }
                        if total >= CELL_LIMIT {
                            break;
                        }
                    }
                }
            }
            sheet.locked_ranges = locked_ranges;
        }
        if let Some(merges) = kid(root, "mergeCells") {
            for merge in kids(merges, "mergeCell") {
                let Some((from, to)) = attr(merge, "ref").and_then(|r| r.split_once(':')) else {
                    continue;
                };
                if let (Some((r0, c0)), Some((r1, c1))) = (cell_ref(from), cell_ref(to)) {
                    sheet
                        .merges
                        .push((r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)));
                    sheet.rows = sheet.rows.max(r0.max(r1) + 1);
                    sheet.cols = sheet.cols.max(c0.max(c1) + 1);
                }
            }
        }
        sheets.push(sheet);
    }
    if sheets.is_empty() {
        return Err("表格里没有工作表".into());
    }
    Ok(Book {
        kind: Kind::Excel,
        sheets,
        styles,
        date1904,
    })
}

/// What an edit puts in a cell of the file.
enum Put<'a> {
    Value(&'a str),
    /// The number of its style in the workbook.
    Style(usize),
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Control characters and non-characters XML 1.0 cannot carry.
            c if ((c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r'))
                || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
        }
    }
    out
}

/// A number as typed, not a code or a phone number: `+1` and `007` stay text.
fn number_of(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    trimmed.parse::<f64>().ok().filter(|n| {
        n.is_finite()
            && !trimmed.starts_with('+')
            && !(trimmed.len() > 1 && trimmed.starts_with('0') && !trimmed.starts_with("0."))
    })
}

/// Words as Excel types them where they would read as a number, a formula or TRUE: `'12`.
fn worded(text: &str) -> Cow<'_, str> {
    let reads = text.starts_with('\'')
        || (text.len() > 1 && text.starts_with('='))
        || truth(text).is_some()
        || number_of(text).is_some();
    if reads {
        Cow::Owned(format!("'{text}"))
    } else {
        Cow::Borrowed(text)
    }
}

fn truth(text: &str) -> Option<bool> {
    match text {
        "TRUE" => Some(true),
        "FALSE" => Some(false),
        _ => None,
    }
}

/// How a sheet's XML is written: its elements' prefix (`x:` when the file names the
/// spreadsheet namespace so) and the workbook's date system.
struct Writing {
    prefix: String,
    shift: f64,
}

impl Writing {
    /// The `<c>` a cell becomes: a number, a formula or text, keeping its style.
    fn cell(
        &self,
        row: u32,
        col: u32,
        style: Option<&str>,
        value: &str,
        format: &str,
    ) -> Option<String> {
        let p = &self.prefix;
        let r = format!("{}{}", column_name(col), row + 1);
        let s = style.map(|s| format!(" s=\"{s}\"")).unwrap_or_default();
        if value.is_empty() {
            return style.map(|_| format!("<{p}c r=\"{r}\"{s}/>"));
        }
        let text_only = format == "@";
        if !text_only {
            if let Some(formula) = value.strip_prefix('=').filter(|f| !f.is_empty()) {
                return Some(format!(
                    "<{p}c r=\"{r}\"{s}><{p}f>{}</{p}f></{p}c>",
                    escape(formula)
                ));
            }
            if let Some(on) = truth(value) {
                let on = u8::from(on);
                return Some(format!(
                    "<{p}c r=\"{r}\"{s} t=\"b\"><{p}v>{on}</{p}v></{p}c>"
                ));
            }
        }
        let words = value.strip_prefix('\'').filter(|_| !text_only);
        let number = (!text_only && words.is_none())
            .then(|| {
                number_of(value).or_else(|| {
                    format::is_date(format)
                        .then(|| format::typed(value).map(|serial| serial - self.shift))
                        .flatten()
                })
            })
            .flatten();
        Some(match number {
            Some(number) => format!("<{p}c r=\"{r}\"{s}><{p}v>{number}</{p}v></{p}c>"),
            None => format!(
                "<{p}c r=\"{r}\"{s} t=\"inlineStr\"><{p}is><{p}t xml:space=\"preserve\">{}</{p}t></{p}is></{p}c>",
                escape(words.unwrap_or(value))
            ),
        })
    }
}

impl Writing {
    /// A cell the file did not have.
    fn added(
        &self,
        row: u32,
        col: u32,
        style: Option<&str>,
        put: &Put,
        format: &str,
    ) -> Option<String> {
        match put {
            Put::Value(value) => self.cell(row, col, style, value, format),
            Put::Style(style) => {
                let p = &self.prefix;
                let r = format!("{}{}", column_name(col), row + 1);
                Some(format!("<{p}c r=\"{r}\" s=\"{style}\"/>"))
            }
        }
    }
}

/// The prefix of an element's name as the file writes it: `x:` for `<x:sheetData>`.
fn prefix_of(text: &str, node: roxmltree::Node) -> String {
    let name: String = text[node.range().start + 1..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '>' | '/'))
        .collect();
    name.rsplit_once(':')
        .map(|(prefix, _)| format!("{prefix}:"))
        .unwrap_or_default()
}

/// The text of an element's start tag, opened (`<row r="2"/>` gives `<row r="2">`).
fn start_tag<'a>(text: &'a str, node: roxmltree::Node) -> (std::borrow::Cow<'a, str>, bool) {
    let range = node.range();
    let end = text[range.start..]
        .find('>')
        .map_or(range.end, |at| range.start + at + 1);
    let tag = &text[range.start..end];
    match tag.strip_suffix("/>") {
        Some(open) => (format!("{}>", open.trim_end()).into(), true),
        None => (tag.into(), false),
    }
}

#[cfg(test)]
mod tests;
