//! Excel and CSV files as they look and as they are edited (docs/space.md): read into
//! sheets of cells with their widths, merges and styles, and written back by changing only the
//! cells that changed, so everything else in the file (charts, formulas, formats, other sheets)
//! stays as it was.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod format;

use crate::zip::{Zip, ZipLimits};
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    /// A formula other cells share; changing it here would change theirs.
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
    /// Cell ranges claimed by shared, array, or data-table formulas (`<f ref="...">`).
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
    /// Whether this cell belongs to a shared, array, or data-table formula that should be
    /// edited in Excel.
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
        let date = format::is_date(format);
        match number_of(value).or_else(|| date.then(|| format::typed(value)).flatten()) {
            Some(n) => (format::show(n, format), true),
            None => (value.to_owned(), false),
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
    match kind_of(name) {
        Some(Kind::Excel) => write_excel(bytes, edits),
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
            for edit in edits {
                if edit.row >= MAX_ROW || edit.col >= MAX_COL {
                    return Err("超出了表格的范围".into());
                }
                set_plain(sheet, edit.row, edit.col, &edit.value);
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
    roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 8_000_000,
            ..Default::default()
        },
    )
    .map_err(|_| "表格文件坏了".to_string())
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
/// An attribute by its local name, whatever its namespace (`r:id`).
fn attr<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == name)
        .map(|a| a.value())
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

/// A path a relationship points at, from the part that points.
fn beside(from: &str, target: &str) -> String {
    let target = target.trim().replace('\\', "/");
    if let Some(absolute) = target.strip_prefix('/') {
        let mut parts: Vec<&str> = Vec::new();
        for piece in absolute.split('/') {
            match piece {
                ".." => {
                    parts.pop();
                }
                "." | "" => {}
                piece => parts.push(piece),
            }
        }
        return parts.join("/");
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for piece in target.split('/') {
        match piece {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            piece => parts.push(piece),
        }
    }
    parts.join("/")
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
        let targets: HashMap<&str, &str> = rels
            .descendants()
            .filter(|n| n.tag_name().name() == "Relationship")
            .filter_map(|n| Some((attr(n, "Id")?, attr(n, "Target")?)))
            .collect();
        let mut idx = 0usize;
        book.descendants()
            .filter(|n| n.tag_name().name() == "sheet")
            .filter_map(|n| {
                idx += 1;
                let target = attr(n, "id")
                    .and_then(|id| targets.get(id).copied())
                    .map(|t| beside("xl/workbook.xml", t));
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

/// Whether a cell's `<f>` reaches past it: a shared formula (where it starts, with `ref`, and
/// the cells that follow it, without), an array formula, or a data table. Those are edited in Excel.
fn spread(f: roxmltree::Node) -> bool {
    attr(f, "ref").is_some() || matches!(attr(f, "t"), Some("shared" | "array" | "dataTable"))
}

/// Cell ranges claimed by `<f ref="A1:B5">` formulas in `sheetData`.
fn formula_ranges(data: roxmltree::Node) -> Vec<(u32, u32, u32, u32)> {
    let mut ranges = Vec::new();
    for row in kids(data, "row") {
        for c in kids(row, "c") {
            let Some(reference) = kid(c, "f").and_then(|f| attr(f, "ref")) else {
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
                    let formula_text = formula.and_then(|f| f.text()).filter(|f| !f.is_empty());
                    let locked =
                        formula.is_some_and(spread) || in_ranges(&locked_ranges, row_at, col);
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
                    let input_len = match formula_text {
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
                    let input = match formula_text {
                        Some(f) => format!("={f}"),
                        // A date edits as one a save reads back, whatever the format shows.
                        None if number && date => editable_date.unwrap_or_else(|| text.clone()),
                        None if number => value.to_owned(),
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
        }
        let number = (!text_only)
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
                escape(value)
            ),
        })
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

fn write_excel(bytes: &[u8], edits: &[Edit]) -> Result<Vec<u8>, String> {
    let zip = Zip::open(bytes).ok_or("不是 Excel 表格，或者文件坏了")?;
    let parts = sheet_parts(&zip, false)?;
    let styles = styles(&zip, &[]);
    let shift = if date1904(&zip) {
        format::DAYS_1904
    } else {
        0.0
    };
    if zip.limit_exceeded() {
        return Err("表格文件坏了".into());
    }
    let format_of = |style: Option<&str>| {
        let index = style.and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
        styles.get(index).map_or("General", |s| s.format.as_str())
    };
    let mut by_part: BTreeMap<String, BTreeMap<(u32, u32), &str>> = BTreeMap::new();
    for edit in edits {
        if edit.row >= MAX_ROW || edit.col >= MAX_COL {
            return Err("超出了表格的范围".into());
        }
        let (_, part, _) = parts
            .iter()
            .find(|(name, _, _)| *name == edit.sheet)
            .ok_or("找不到这个工作表")?;
        by_part
            .entry(part.clone())
            .or_default()
            .insert((edit.row, edit.col), &edit.value);
    }
    let mut replaced: Vec<(String, Option<Vec<u8>>)> = Vec::new();
    for (part, changes) in &by_part {
        let text = zip.text(part).ok_or_else(|| {
            if zip.limit_exceeded() {
                "表格文件坏了"
            } else {
                "这个工作表不能改"
            }
        })?;
        let doc = xml(&text)?;
        let root = doc.root_element();
        let data = kid(root, "sheetData").ok_or("这个工作表不能改")?;
        let locked_ranges = formula_ranges(data);
        for &(row, col) in changes.keys() {
            if in_ranges(&locked_ranges, row, col) {
                return Err(format!(
                    "{}{} 的公式和别的格子共用，在 Excel 里改",
                    column_name(col),
                    row + 1
                ));
            }
        }
        let writing = Writing {
            prefix: prefix_of(&text, data),
            shift,
        };
        let p = &writing.prefix;
        // Splices into the text, as (start, end, replacement), applied from the back.
        let mut splices: Vec<(usize, usize, String)> = Vec::new();
        let mut pending: BTreeMap<u32, BTreeMap<u32, &str>> = BTreeMap::new();
        for (&(row, col), value) in changes {
            pending.entry(row).or_default().insert(col, value);
        }
        let mut new_rows: Vec<(u32, String)> = Vec::new();
        let mut rows_seen = Vec::new();
        let mut next_row = 0u32;
        for row in kids(data, "row") {
            let r = attr(row, "r")
                .and_then(|v| v.parse::<u32>().ok())
                .map_or(next_row, |r| r.saturating_sub(1));
            next_row = r.saturating_add(1);
            if r >= MAX_ROW {
                continue;
            }
            rows_seen.push((r, row.range()));
            let Some(cols) = pending.remove(&r) else {
                continue;
            };
            let (open, _) = start_tag(&text, row);
            let mut cells: BTreeMap<u32, String> = BTreeMap::new();
            let mut next_col = 0u32;
            for c in kids(row, "c") {
                let col = attr(c, "r")
                    .and_then(cell_ref)
                    .map_or(next_col, |(_, col)| col);
                next_col = col.saturating_add(1);
                if col >= MAX_COL {
                    continue;
                }
                match cols.get(&col) {
                    Some(value) => {
                        if let Some(f) = kid(c, "f") {
                            if spread(f) {
                                return Err(format!(
                                    "{}{} 的公式和别的格子共用，在 Excel 里改",
                                    column_name(col),
                                    r + 1
                                ));
                            }
                        }
                        let style = attr(c, "s");
                        if let Some(xml) = writing.cell(r, col, style, value, format_of(style)) {
                            cells.insert(col, xml);
                        }
                    }
                    None => {
                        let raw = &text[c.range()];
                        // A cell placed by its position says where it is from here on: a cell
                        // before it may be the one taken out.
                        let xml = if attr(c, "r").is_some() {
                            raw.to_owned()
                        } else {
                            let name = raw
                                .find(|ch: char| ch.is_whitespace() || matches!(ch, '>' | '/'))
                                .unwrap_or(raw.len());
                            format!(
                                "{} r=\"{}{}\"{}",
                                &raw[..name],
                                column_name(col),
                                r + 1,
                                &raw[name..]
                            )
                        };
                        cells.insert(col, xml);
                    }
                }
            }
            // Cells the row did not have; the row's own style carries over as Excel does.
            let row_style = flag(row, "customFormat").then(|| attr(row, "s")).flatten();
            let row_format = format_of(row_style);
            for (&col, value) in &cols {
                if let std::collections::btree_map::Entry::Vacant(e) = cells.entry(col) {
                    if let Some(xml) = writing.cell(r, col, row_style, value, row_format) {
                        e.insert(xml);
                    }
                }
            }
            let range = row.range();
            splices.push((
                range.start,
                range.end,
                format!(
                    "{open}{}</{}row>",
                    cells.into_values().collect::<String>(),
                    prefix_of(&text, row)
                ),
            ));
        }
        let default_format = format_of(None);
        for (row, cols) in pending {
            let cells: String = cols
                .iter()
                .filter_map(|(&col, value)| writing.cell(row, col, None, value, default_format))
                .collect();
            if !cells.is_empty() {
                new_rows.push((row, format!("<{p}row r=\"{}\">{cells}</{p}row>", row + 1)));
            }
        }
        if !new_rows.is_empty() {
            let (data_open, empty) = start_tag(&text, data);
            if empty {
                let rows: String = new_rows.into_iter().map(|(_, xml)| xml).collect();
                let range = data.range();
                splices.push((
                    range.start,
                    range.end,
                    format!("{data_open}{rows}</{p}sheetData>"),
                ));
            } else {
                let range = data.range();
                let end_of_rows =
                    range.start + text[range.clone()].rfind("</").unwrap_or(range.len());
                for (row, xml) in new_rows {
                    let at = rows_seen
                        .iter()
                        .find(|(r, _)| *r > row)
                        .map_or(end_of_rows, |(_, range)| range.start);
                    splices.push((at, at, xml));
                }
            }
        }
        // The used range grows to take in new cells.
        if let Some(dimension) = kid(root, "dimension") {
            let (mut r1, mut c1) = changes
                .keys()
                .fold((0, 0), |(r, c), &(row, col)| (r.max(row), c.max(col)));
            let (mut r0, mut c0) = (0, 0);
            if let Some((from, to)) =
                attr(dimension, "ref").and_then(|r| r.split_once(':').or(Some((r, r))))
            {
                if let (Some(a), Some(b)) = (cell_ref(from), cell_ref(to)) {
                    (r0, c0) = (
                        a.0.min(changes.keys().map(|k| k.0).min().unwrap_or(a.0)),
                        a.1.min(changes.keys().map(|k| k.1).min().unwrap_or(a.1)),
                    );
                    r1 = r1.max(b.0);
                    c1 = c1.max(b.1);
                }
            }
            let range = dimension.range();
            splices.push((
                range.start,
                range.end,
                format!(
                    "<{}dimension ref=\"{}{}:{}{}\"/>",
                    prefix_of(&text, dimension),
                    column_name(c0),
                    r0 + 1,
                    column_name(c1),
                    r1 + 1
                ),
            ));
        }
        splices.sort_by_key(|(start, end, _)| (*start, *end));
        let mut out = String::with_capacity(text.len() + 1024);
        let mut at = 0;
        for (start, end, replacement) in splices {
            out.push_str(&text[at..start]);
            out.push_str(&replacement);
            at = end;
        }
        out.push_str(&text[at..]);
        xml(&out).map_err(|_| "这个工作表不能改")?;
        replaced.push((part.clone(), Some(out.into_bytes())));
    }
    // Excel works every formula out again on opening, since a changed number feeds the formulas
    // that read it (here or on another sheet), and forgets its old order of working.
    if let Some(book) = zip.text("xl/workbook.xml") {
        let doc = xml(&book)?;
        let updated = match doc.descendants().find(|n| n.tag_name().name() == "calcPr") {
            Some(calc) if matches!(attr(calc, "fullCalcOnLoad"), Some("1" | "true")) => None,
            Some(calc) if attr(calc, "fullCalcOnLoad").is_some() => {
                // Set to 0: the value between its quotes becomes 1.
                let range = calc.range();
                let name = "fullCalcOnLoad=";
                book[range.clone()].find(name).and_then(|at| {
                    let value = range.start + at + name.len() + 1;
                    let end = value + book[value..].find(['"', '\''])?;
                    Some(format!("{}1{}", &book[..value], &book[end..]))
                })
            }
            Some(calc) => {
                let start = calc.range().start;
                let name_end = book[start + 1..]
                    .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
                    .map_or(start + 1, |at| start + 1 + at);
                Some(format!(
                    "{} fullCalcOnLoad=\"1\"{}",
                    &book[..name_end],
                    &book[name_end..]
                ))
            }
            // In the place the schema gives it: after the defined names, or what comes before them.
            None => [
                "definedNames",
                "externalReferences",
                "functionGroups",
                "sheets",
            ]
            .iter()
            .find_map(|name| {
                doc.root_element()
                    .children()
                    .find(|n| n.tag_name().name() == *name)
            })
            .map(|before| {
                let end = before.range().end;
                format!(
                    "{}<{}calcPr fullCalcOnLoad=\"1\"/>{}",
                    &book[..end],
                    prefix_of(&book, before),
                    &book[end..]
                )
            }),
        };
        if let Some(updated) = updated {
            xml(&updated)?;
            replaced.push(("xl/workbook.xml".into(), Some(updated.into_bytes())));
        }
    }
    if zip.limit_exceeded() {
        return Err("表格文件坏了".into());
    }
    if zip.has("xl/calcChain.xml") {
        replaced.push(("xl/calcChain.xml".into(), None));
        for (part, needle) in [
            ("xl/_rels/workbook.xml.rels", "calcChain.xml"),
            ("[Content_Types].xml", "calcChain.xml"),
        ] {
            if let Some(text) = zip.text(part) {
                let doc = xml(&text)?;
                if let Some(node) = doc
                    .descendants()
                    .find(|n| n.is_element() && n.attributes().any(|a| a.value().ends_with(needle)))
                {
                    let range = node.range();
                    let updated = format!("{}{}", &text[..range.start], &text[range.end..]);
                    replaced.push((part.into(), Some(updated.into_bytes())));
                }
            }
        }
        if zip.limit_exceeded() {
            return Err("表格文件坏了".into());
        }
    }
    Ok(zip.rewrite(&replaced))
}

#[cfg(test)]
mod tests;
