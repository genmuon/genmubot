//! Changes written into a spreadsheet file: cells, their look, rows and columns put in or taken
//! out, column widths. Only the parts of the file a change reaches are rewritten.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::formula::{self, Move, Stale};
use super::{
    cell_ref, column_name, date1904, escape, flag, format, formula_ranges, in_ranges, kid, kids,
    parsed, prefix_of, sheet_parts, spread, start_tag, styles, xml, Align, Book, Cell, Edit, Put,
    Sheet, Style, Writing, MAX_COL, MAX_ROW, TEXT_LIMIT,
};
use crate::ooxml::{attr, parse_rels};
use crate::zip::Zip;

pub(super) mod whole;

/// The most cells one change of look covers.
pub const CHANGE_LIMIT: usize = 20_000;
/// A [`Look`]'s fill or ink that takes the colour away.
pub const NO_COLOR: u32 = u32::MAX;

const NOT_HERE: &str = "这个工作表不能改";
const ELSEWHERE: &str = "这个工作表有批注、透视表或筛选区域，在 Excel 里增删行列";

/// What is different about how cells look; `None` leaves that part as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// 0xRRGGBB, or [`NO_COLOR`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    /// A number format code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

impl Look {
    fn on(&self, style: &Style) -> Style {
        let mut style = style.clone();
        let color = |c: u32| (c != NO_COLOR).then_some(c);
        style.bold = self.bold.unwrap_or(style.bold);
        style.italic = self.italic.unwrap_or(style.italic);
        style.wrap = self.wrap.unwrap_or(style.wrap);
        style.align = self.align.unwrap_or(style.align);
        style.fill = self.fill.map_or(style.fill, color);
        style.color = self.color.map_or(style.color, color);
        if let Some(code) = &self.format {
            style.format.clone_from(code);
        }
        style
    }
}

/// A change to the sheet itself. Rows and columns count from 0.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Op {
    /// First row, first column, last row, last column.
    Look {
        sheet: String,
        block: (u32, u32, u32, u32),
        look: Look,
    },
    /// Cells given a style the workbook already has: a change of look taken back.
    Styles {
        sheet: String,
        cells: Vec<(u32, u32, usize)>,
    },
    /// Empty rows (or columns) before `at`.
    Insert {
        sheet: String,
        rows: bool,
        at: u32,
        count: u32,
    },
    Remove {
        sheet: String,
        rows: bool,
        at: u32,
        count: u32,
    },
    /// Columns `from` to `to` this many pixels wide.
    Width {
        sheet: String,
        from: u32,
        to: u32,
        width: f32,
    },
    /// The file as an earlier version had it: a removal taken back. The server's, not this
    /// module's.
    Back { version: String },
}

/// One change a save carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Change {
    Cell(Edit),
    Op(Op),
}

/// Replacements in a text, each a place and what goes there.
#[derive(Default)]
struct Splices(Vec<(usize, usize, String)>);

impl Splices {
    fn put(&mut self, range: std::ops::Range<usize>, with: impl Into<String>) {
        self.0.push((range.start, range.end, with.into()));
    }

    /// What is inside a longer replacement goes with it.
    fn apply(mut self, text: &str) -> String {
        self.0.sort_by_key(|(start, end, _)| (*start, *end));
        let mut out = String::with_capacity(text.len() + 1024);
        let mut at = 0;
        for (start, end, with) in self.0 {
            if start < at {
                continue;
            }
            out.push_str(&text[at..start]);
            out.push_str(&with);
            at = end;
        }
        out.push_str(&text[at..]);
        out
    }

    /// An attribute's value, put in after the element's name when it has none.
    fn attribute(&mut self, text: &str, node: roxmltree::Node, name: &str, value: &str) {
        match node.attributes().find(|a| a.name() == name) {
            Some(a) => self.put(a.range_value(), value),
            None => {
                let at = name_end(text, node);
                self.put(at..at, format!(" {name}=\"{value}\""));
            }
        }
    }

    /// `items` after an element's last child, its `count` kept right.
    fn append(&mut self, text: &str, node: roxmltree::Node, items: &[String]) {
        if items.is_empty() {
            return;
        }
        let (open, empty) = start_tag(text, node);
        let count = node.children().filter(|n| n.is_element()).count() + items.len();
        if empty {
            let p = prefix_of(text, node);
            let name = node.tag_name().name();
            self.put(
                node.range(),
                format!("{open}{}</{p}{name}>", items.concat()),
            );
            return;
        }
        if node.attribute("count").is_some() {
            self.attribute(text, node, "count", &count.to_string());
        }
        let range = node.range();
        let end = range.start + text[range.clone()].rfind("</").unwrap_or(range.len());
        self.put(end..end, items.concat());
    }
}

/// Where an element's name ends in its start tag.
fn name_end(text: &str, node: roxmltree::Node) -> usize {
    let start = node.range().start;
    text[start..]
        .find(|c: char| c.is_whitespace() || matches!(c, '>' | '/'))
        .map_or(text.len(), |at| start + at)
}

/// Swapped parts of the zip; `None` drops one.
type Parts = Vec<(String, Option<Vec<u8>>)>;

pub(super) fn excel(bytes: &[u8], changes: &[Change]) -> Result<Vec<u8>, String> {
    let mut bytes = Cow::Borrowed(bytes);
    let mut at = 0;
    while at < changes.len() {
        let next = match &changes[at] {
            Change::Cell(_) => {
                let edits: Vec<&Edit> = changes[at..]
                    .iter()
                    .map_while(|change| match change {
                        Change::Cell(edit) => Some(edit),
                        Change::Op(_) => None,
                    })
                    .collect();
                at += edits.len();
                let cells = edits
                    .iter()
                    .map(|e| (e.sheet.as_str(), (e.row, e.col), Put::Value(&e.value)));
                let zip = open(&bytes)?;
                let parts = put(&zip, cells)?;
                finish(&zip, parts)?
            }
            Change::Op(op) => {
                at += 1;
                one(&bytes, op)?
            }
        };
        bytes = Cow::Owned(next);
    }
    let moved = |remove: bool| {
        changes.iter().any(|change| match change {
            Change::Op(Op::Remove { .. }) => true,
            Change::Op(Op::Insert { .. }) => !remove,
            _ => false,
        })
    };
    let cells: Vec<&Edit> = changes
        .iter()
        .filter_map(|change| match change {
            Change::Cell(edit) => Some(edit),
            Change::Op(_) => None,
        })
        .collect();
    if moved(true) || (moved(false) && !cells.is_empty()) {
        refreshed(bytes, None)
    } else if !cells.is_empty() {
        refreshed(bytes, Some(&cells))
    } else {
        Ok(bytes.into_owned())
    }
}

fn open(bytes: &[u8]) -> Result<Zip<'_>, String> {
    Zip::open(bytes).ok_or_else(|| "不是 Excel 表格，或者文件坏了".into())
}

fn part_text(zip: &Zip, part: &str) -> Result<String, String> {
    zip.text(part).ok_or_else(|| {
        if zip.limit_exceeded() {
            "表格文件坏了".into()
        } else {
            NOT_HERE.into()
        }
    })
}

fn part_of(zip: &Zip, sheet: &str) -> Result<String, String> {
    sheet_parts(zip, false)?
        .into_iter()
        .find(|(name, ..)| name == sheet)
        .map(|(_, part, _)| part)
        .ok_or_else(|| "找不到这个工作表".into())
}

fn one(bytes: &[u8], op: &Op) -> Result<Vec<u8>, String> {
    let zip = open(bytes)?;
    match op {
        Op::Look { sheet, block, look } => {
            let &(r0, c0, r1, c1) = block;
            if r1 < r0 || c1 < c0 || r1 >= MAX_ROW || c1 >= MAX_COL {
                return Err("超出了表格的范围".into());
            }
            if u64::from(r1 - r0 + 1) * u64::from(c1 - c0 + 1) > CHANGE_LIMIT as u64 {
                return Err("一次最多改两万格".into());
            }
            let part = part_of(&zip, sheet)?;
            let text = part_text(&zip, &part)?;
            let doc = xml(&text)?;
            let data = kid(doc.root_element(), "sheetData").ok_or(NOT_HERE)?;
            let mut now: HashMap<(u32, u32), usize> = HashMap::new();
            for (row, r) in placed_rows(data) {
                if !(r0..=r1).contains(&r) {
                    continue;
                }
                let own = if flag(row, "customFormat") {
                    style_of(row)
                } else {
                    0
                };
                for c in c0..=c1 {
                    now.insert((r, c), own);
                }
                for (cell, c) in placed_cells(row) {
                    if (c0..=c1).contains(&c) {
                        now.insert((r, c), style_of(cell));
                    }
                }
            }
            let used: BTreeSet<usize> = now.values().copied().chain([0]).collect();
            let styles = part_text(&zip, "xl/styles.xml")?;
            let (styles, new) = derived(&styles, look, &used)?;
            let cells = (r0..=r1).flat_map(|r| (c0..=c1).map(move |c| (r, c)));
            let cells = cells.map(|at| {
                let style = new[&now.get(&at).copied().unwrap_or(0)];
                (sheet.as_str(), at, Put::Style(style))
            });
            let mut parts = put(&zip, cells)?;
            parts.push(("xl/styles.xml".into(), Some(styles.into_bytes())));
            finish(&zip, parts)
        }
        Op::Styles { sheet, cells } => {
            if cells.len() > CHANGE_LIMIT {
                return Err("一次最多改两万格".into());
            }
            let most = styles(&zip, &[]).len();
            if cells.iter().any(|(.., style)| *style >= most) {
                return Err(NOT_HERE.into());
            }
            let cells = cells
                .iter()
                .map(|&(r, c, style)| (sheet.as_str(), (r, c), Put::Style(style)));
            let parts = put(&zip, cells)?;
            finish(&zip, parts)
        }
        Op::Insert {
            sheet,
            rows,
            at,
            count,
        }
        | Op::Remove {
            sheet,
            rows,
            at,
            count,
        } => {
            let to = Move {
                rows: *rows,
                at: *at,
                count: *count,
                insert: matches!(op, Op::Insert { .. }),
            };
            let end = if to.rows { MAX_ROW } else { MAX_COL };
            if to.count == 0 || to.count > 10_000 || to.at.saturating_add(to.count) > end {
                return Err("超出了表格的范围".into());
            }
            let parts = moved(&zip, sheet, &to)?;
            finish(&zip, parts)
        }
        Op::Width {
            sheet,
            from,
            to,
            width,
        } => {
            if from > to || *to >= MAX_COL || !width.is_finite() {
                return Err("超出了表格的范围".into());
            }
            let part = part_of(&zip, sheet)?;
            let text = part_text(&zip, &part)?;
            let doc = xml(&text)?;
            let mut runs = Vec::new();
            for run in column_runs(doc.root_element()) {
                // What is left of it on either side of the columns changed.
                if run.from < *from {
                    runs.push(Run {
                        to: run.to.min(from - 1),
                        ..run.clone()
                    });
                }
                if run.to > *to {
                    runs.push(Run {
                        from: run.from.max(to + 1),
                        ..run
                    });
                }
            }
            let chars = (width.clamp(12.0, 1800.0) - 5.0) / 7.0;
            runs.push(Run {
                from: *from,
                to: *to,
                rest: vec![
                    ("width".into(), format!("{chars:.2}")),
                    ("customWidth".into(), "1".into()),
                ],
            });
            let mut splices = Splices::default();
            write_runs(&text, doc.root_element(), runs, &mut splices)?;
            let out = splices.apply(&text);
            xml(&out).map_err(|_| NOT_HERE)?;
            Ok(zip.rewrite(&[(part, Some(out.into_bytes()))]))
        }
        Op::Back { .. } => Err(NOT_HERE.into()),
    }
}

/// The rows of `sheetData` and where each is, written down or by its place.
fn placed_rows<'a, 'i>(
    data: roxmltree::Node<'a, 'i>,
) -> impl Iterator<Item = (roxmltree::Node<'a, 'i>, u32)> {
    let mut next = 0u32;
    kids(data, "row").map(move |row| {
        let at = attr(row, "r")
            .and_then(|v| v.parse::<u32>().ok())
            .map_or(next, |r| r.saturating_sub(1));
        next = at.saturating_add(1);
        (row, at)
    })
}

fn placed_cells<'a, 'i>(
    row: roxmltree::Node<'a, 'i>,
) -> impl Iterator<Item = (roxmltree::Node<'a, 'i>, u32)> {
    let mut next = 0u32;
    kids(row, "c").map(move |c| {
        let at = attr(c, "r").and_then(cell_ref).map_or(next, |(_, col)| col);
        next = at.saturating_add(1);
        (c, at)
    })
}

fn style_of(node: roxmltree::Node) -> usize {
    attr(node, "s").and_then(|s| s.parse().ok()).unwrap_or(0)
}

// ---- Looks ----

/// The order a font's parts are written in.
const FONT: [&str; 15] = [
    "b",
    "i",
    "strike",
    "condense",
    "extend",
    "outline",
    "shadow",
    "u",
    "vertAlign",
    "sz",
    "color",
    "name",
    "family",
    "charset",
    "scheme",
];

/// The workbook's styles with `look` laid over each of `used`, and the number each became.
fn derived(
    text: &str,
    look: &Look,
    used: &BTreeSet<usize>,
) -> Result<(String, HashMap<usize, usize>), String> {
    let doc = xml(text)?;
    let root = doc.root_element();
    let p = prefix_of(text, root);
    let list = |name: &'static str| kid(root, name).ok_or(NOT_HERE);
    let raw = |node: roxmltree::Node| text[node.range()].to_owned();
    let (fonts, fills, xfs) = (list("fonts")?, list("fills")?, list("cellXfs")?);
    // What each list holds and what is added to it: the same font twice is one font.
    let known = |node: roxmltree::Node| -> Vec<String> {
        node.children()
            .filter(|n| n.is_element())
            .map(raw)
            .collect()
    };
    let (mut all_fonts, mut all_fills, mut all_xfs) = (known(fonts), known(fills), known(xfs));
    let had = (all_fonts.len(), all_fills.len(), all_xfs.len());
    let add = |all: &mut Vec<String>, one: String| {
        all.iter().position(|x| *x == one).unwrap_or_else(|| {
            all.push(one);
            all.len() - 1
        })
    };
    let mut formats = Vec::new();
    let format_id = match &look.format {
        None => None,
        Some(code) if code.len() > 255 => return Err(NOT_HERE.into()),
        Some(code) => Some(
            match (0..50).find(|id| format::builtin(*id) == Some(code)) {
                Some(id) => id,
                None => {
                    let own: Vec<(u32, &str)> = kid(root, "numFmts")
                        .into_iter()
                        .flat_map(|n| kids(n, "numFmt"))
                        .filter_map(|n| {
                            Some((attr(n, "numFmtId")?.parse().ok()?, attr(n, "formatCode")?))
                        })
                        .collect();
                    match own.iter().find(|(_, own)| own == code) {
                        Some((id, _)) => *id,
                        None => {
                            let id = own.iter().map(|(id, _)| *id).max().unwrap_or(0).max(163) + 1;
                            formats.push(format!(
                                "<{p}numFmt numFmtId=\"{id}\" formatCode=\"{}\"/>",
                                escape(code)
                            ));
                            id
                        }
                    }
                }
            },
        ),
    };
    let font_nodes: Vec<roxmltree::Node> = kids(fonts, "font").collect();
    let xf_nodes: Vec<roxmltree::Node> = kids(xfs, "xf").collect();
    let mut new = HashMap::new();
    for &base in used {
        let xf = *xf_nodes.get(base).ok_or(NOT_HERE)?;
        let mut attributes: BTreeMap<&str, String> = xf
            .attributes()
            .map(|a| (a.name(), a.value().to_owned()))
            .collect();
        let mut set = |name: &'static str, id: usize, applies: &'static str| {
            attributes.insert(name, id.to_string());
            attributes.insert(applies, "1".into());
        };
        if look.bold.is_some() || look.italic.is_some() || look.color.is_some() {
            let id = attr(xf, "fontId")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let mut parts: BTreeMap<usize, String> = font_nodes
                .get(id)
                .into_iter()
                .flat_map(|font| font.children().filter(|n| n.is_element()))
                .filter_map(|n| {
                    let place = FONT.iter().position(|name| *name == n.tag_name().name())?;
                    Some((place, raw(n)))
                })
                .collect();
            for (place, on) in [(0, look.bold), (1, look.italic)] {
                match on {
                    Some(true) => {
                        parts.insert(place, format!("<{p}{}/>", FONT[place]));
                    }
                    Some(false) => {
                        parts.remove(&place);
                    }
                    None => {}
                }
            }
            match look.color {
                Some(NO_COLOR) => {
                    parts.remove(&10);
                }
                Some(rgb) => {
                    parts.insert(10, format!("<{p}color rgb=\"FF{:06X}\"/>", rgb & 0xFF_FFFF));
                }
                None => {}
            }
            let font = format!(
                "<{p}font>{}</{p}font>",
                parts.into_values().collect::<String>()
            );
            set("fontId", add(&mut all_fonts, font), "applyFont");
        }
        if let Some(fill) = look.fill {
            let id = if fill == NO_COLOR {
                0
            } else {
                add(&mut all_fills, format!(
                    "<{p}fill><{p}patternFill patternType=\"solid\"><{p}fgColor rgb=\"FF{:06X}\"/><{p}bgColor indexed=\"64\"/></{p}patternFill></{p}fill>",
                    fill & 0xFF_FFFF
                ))
            };
            set("fillId", id, "applyFill");
        }
        if let Some(id) = format_id {
            set("numFmtId", id as usize, "applyNumberFormat");
        }
        let mut inside = String::new();
        let alignment = kid(xf, "alignment");
        if look.align.is_some() || look.wrap.is_some() {
            let mut own: BTreeMap<&str, String> = alignment
                .into_iter()
                .flat_map(|n| n.attributes())
                .map(|a| (a.name(), a.value().to_owned()))
                .collect();
            match look.align {
                Some(Align::General) => {
                    own.remove("horizontal");
                }
                Some(align) => {
                    let word = match align {
                        Align::Left => "left",
                        Align::Center => "center",
                        _ => "right",
                    };
                    own.insert("horizontal", word.into());
                }
                None => {}
            }
            match look.wrap {
                Some(true) => {
                    own.insert("wrapText", "1".into());
                }
                Some(false) => {
                    own.remove("wrapText");
                }
                None => {}
            }
            if !own.is_empty() {
                inside = format!("<{p}alignment{}/>", written(&own));
            }
            attributes.insert("applyAlignment", "1".into());
        } else if let Some(alignment) = alignment {
            inside = raw(alignment);
        }
        for other in xf
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() != "alignment")
        {
            inside += &raw(other);
        }
        let attributes = written(&attributes);
        let xf = if inside.is_empty() {
            format!("<{p}xf{attributes}/>")
        } else {
            format!("<{p}xf{attributes}>{inside}</{p}xf>")
        };
        new.insert(base, add(&mut all_xfs, xf));
    }
    // Excel holds 64,000 looks at most.
    if all_xfs.len() > 64_000 {
        return Err(NOT_HERE.into());
    }
    let mut splices = Splices::default();
    splices.append(text, fonts, &all_fonts[had.0..]);
    splices.append(text, fills, &all_fills[had.1..]);
    splices.append(text, xfs, &all_xfs[had.2..]);
    match kid(root, "numFmts") {
        Some(node) => splices.append(text, node, &formats),
        None if !formats.is_empty() => {
            // First of all in a style sheet.
            let at = root.range().start + start_tag(text, root).0.len();
            splices.put(
                at..at,
                format!("<{p}numFmts count=\"1\">{}</{p}numFmts>", formats.concat()),
            );
        }
        None => {}
    }
    let out = splices.apply(text);
    xml(&out).map_err(|_| NOT_HERE)?;
    Ok((out, new))
}

fn written(attributes: &BTreeMap<&str, String>) -> String {
    attributes
        .iter()
        .map(|(name, value)| format!(" {name}=\"{}\"", escape(value)))
        .collect()
}

impl Book {
    /// `look` laid over a block of a sheet, as it will be once saved. Returns each cell's style
    /// before, to take it back with ([`Op::Styles`]).
    pub fn restyle(
        &mut self,
        sheet: usize,
        (r0, c0, r1, c1): (u32, u32, u32, u32),
        look: &Look,
    ) -> Vec<(u32, u32, usize)> {
        let mut before = Vec::new();
        let mut new: HashMap<usize, usize> = HashMap::new();
        for r in r0..=r1 {
            for c in c0..=c1 {
                let Some(style) = self
                    .sheets
                    .get(sheet)
                    .map(|s| s.cells.get(&(r, c)).map_or(0, |cell| cell.style))
                else {
                    return before;
                };
                before.push((r, c, style));
                let to = *new.entry(style).or_insert_with(|| {
                    let look = look.on(&self.styles.get(style).cloned().unwrap_or_default());
                    self.styles
                        .iter()
                        .position(|s| *s == look)
                        .unwrap_or_else(|| {
                            self.styles.push(look);
                            self.styles.len() - 1
                        })
                });
                self.style_cell(sheet, (r, c), to);
            }
        }
        before
    }

    /// Cells given styles the workbook has.
    pub fn set_styles(&mut self, sheet: usize, cells: &[(u32, u32, usize)]) {
        for &(r, c, style) in cells {
            if sheet < self.sheets.len() && style < self.styles.len() {
                self.style_cell(sheet, (r, c), style);
            }
        }
    }

    fn style_cell(&mut self, sheet: usize, at: (u32, u32), style: usize) {
        let raw = self.sheets[sheet].cells.get(&at).and_then(|cell| cell.raw);
        let shown = raw.map(|raw| self.shown(raw, style));
        let sheet = &mut self.sheets[sheet];
        let cell = sheet.cells.entry(at).or_default();
        cell.style = style;
        if let Some(text) = shown {
            cell.text = text;
        }
        sheet.rows = sheet.rows.max(at.0 + 1);
        sheet.cols = sheet.cols.max(at.1 + 1);
    }
}

// ---- Cells ----

/// Shared formulas written out in each cell, so one can change without the others.
fn unshared(text: &str) -> Result<Option<String>, String> {
    let doc = xml(text)?;
    let Some(data) = kid(doc.root_element(), "sheetData") else {
        return Ok(None);
    };
    let mut from: HashMap<&str, (u32, u32, &str)> = HashMap::new();
    let mut splices = Splices::default();
    for (row, r) in placed_rows(data) {
        for (cell, c) in placed_cells(row) {
            let Some(f) = kid(cell, "f").filter(|f| attr(*f, "t") == Some("shared")) else {
                continue;
            };
            let si = attr(f, "si").unwrap_or_default();
            let own = f.text().filter(|text| !text.is_empty());
            if let Some(own) = own {
                from.insert(si, (r, c, own));
            }
            let &(r0, c0, first) = from.get(si).ok_or_else(|| {
                format!(
                    "{}{} 的公式和别的格子共用，在 Excel 里改",
                    column_name(c),
                    r + 1
                )
            })?;
            let words = formula::filled(
                own.unwrap_or(first),
                if own.is_some() {
                    0
                } else {
                    i64::from(r) - i64::from(r0)
                },
                if own.is_some() {
                    0
                } else {
                    i64::from(c) - i64::from(c0)
                },
            );
            let p = prefix_of(text, f);
            splices.put(f.range(), format!("<{p}f>{}</{p}f>", escape(&words)));
        }
    }
    Ok((!splices.0.is_empty()).then(|| splices.apply(text)))
}

/// The sheets these cells are on, with them changed.
fn put<'a>(
    zip: &Zip,
    cells: impl Iterator<Item = (&'a str, (u32, u32), Put<'a>)>,
) -> Result<Parts, String> {
    let parts = sheet_parts(zip, false)?;
    let styles = styles(zip, &[]);
    let shift = if date1904(zip) {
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
    let mut by_part: BTreeMap<String, BTreeMap<(u32, u32), Put>> = BTreeMap::new();
    for (sheet, at, put) in cells {
        if at.0 >= MAX_ROW || at.1 >= MAX_COL {
            return Err("超出了表格的范围".into());
        }
        let (_, part, _) = parts
            .iter()
            .find(|(name, _, _)| name == sheet)
            .ok_or("找不到这个工作表")?;
        by_part.entry(part.clone()).or_default().insert(at, put);
    }
    let mut replaced = Parts::new();
    for (part, changes) in &by_part {
        let mut text = part_text(zip, part)?;
        let typed_over = |f: roxmltree::Node, r: u32, c: u32| {
            attr(f, "t") == Some("shared") && matches!(changes.get(&(r, c)), Some(Put::Value(_)))
        };
        let shared = kid(xml(&text)?.root_element(), "sheetData").is_some_and(|data| {
            placed_rows(data).any(|(row, r)| {
                placed_cells(row)
                    .any(|(cell, c)| kid(cell, "f").is_some_and(|f| typed_over(f, r, c)))
            })
        });
        if shared {
            text = unshared(&text)?.unwrap_or(text);
        }
        let doc = xml(&text)?;
        let root = doc.root_element();
        let data = kid(root, "sheetData").ok_or("这个工作表不能改")?;
        let locked_ranges = formula_ranges(data);
        for (&(row, col), put) in changes {
            if matches!(put, Put::Value(_)) && in_ranges(&locked_ranges, row, col) {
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
        let mut splices = Splices::default();
        let mut pending: BTreeMap<u32, BTreeMap<u32, &Put>> = BTreeMap::new();
        for (&(row, col), put) in changes {
            pending.entry(row).or_default().insert(col, put);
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
                    Some(Put::Value(value)) => {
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
                    other => {
                        let raw = &text[c.range()];
                        let start = c.range().start;
                        let mut own = Splices::default();
                        // A cell placed by its position says where it is from here on: a cell
                        // before it may be the one taken out.
                        if attr(c, "r").is_none() {
                            let at = format!("{}{}", column_name(col), r + 1);
                            own.attribute(&text, c, "r", &at);
                        }
                        if let Some(Put::Style(style)) = other {
                            own.attribute(&text, c, "s", &style.to_string());
                        }
                        for (from, to, _) in &mut own.0 {
                            *from -= start;
                            *to -= start;
                        }
                        cells.insert(col, own.apply(raw));
                    }
                }
            }
            // Cells the row did not have; the row's own style carries over as Excel does.
            let row_style = flag(row, "customFormat").then(|| attr(row, "s")).flatten();
            let row_format = format_of(row_style);
            for (&col, put) in &cols {
                if let std::collections::btree_map::Entry::Vacant(e) = cells.entry(col) {
                    if let Some(xml) = writing.added(r, col, row_style, put, row_format) {
                        e.insert(xml);
                    }
                }
            }
            let range = row.range();
            splices.put(
                range,
                format!(
                    "{open}{}</{}row>",
                    cells.into_values().collect::<String>(),
                    prefix_of(&text, row)
                ),
            );
        }
        let default_format = format_of(None);
        for (row, cols) in pending {
            let cells: String = cols
                .iter()
                .filter_map(|(&col, put)| writing.added(row, col, None, put, default_format))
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
                splices.put(range, format!("{data_open}{rows}</{p}sheetData>"));
            } else {
                let range = data.range();
                let end_of_rows =
                    range.start + text[range.clone()].rfind("</").unwrap_or(range.len());
                for (row, xml) in new_rows {
                    let at = rows_seen
                        .iter()
                        .find(|(r, _)| *r > row)
                        .map_or(end_of_rows, |(_, range)| range.start);
                    splices.put(at..at, xml);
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
            splices.put(
                range,
                format!(
                    "<{}dimension ref=\"{}{}:{}{}\"/>",
                    prefix_of(&text, dimension),
                    column_name(c0),
                    r0 + 1,
                    column_name(c1),
                    r1 + 1
                ),
            );
        }
        let out = splices.apply(&text);
        xml(&out).map_err(|_| "这个工作表不能改")?;
        replaced.push((part.clone(), Some(out.into_bytes())));
    }
    Ok(replaced)
}

/// The zip with `parts` in it, told to work every formula out again when Excel opens it: a
/// changed number feeds the formulas that read it, here or on another sheet.
fn finish(zip: &Zip, mut parts: Parts) -> Result<Vec<u8>, String> {
    // The names in it may have moved.
    let workbook = match parts.iter().position(|(name, _)| name == "xl/workbook.xml") {
        Some(i) => parts
            .remove(i)
            .1
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|text| (text, true)),
        None => zip.text("xl/workbook.xml").map(|text| (text, false)),
    };
    if let Some((book, changed)) = workbook {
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
        if let Some(updated) = updated.or_else(|| changed.then(|| book.clone())) {
            xml(&updated)?;
            parts.push(("xl/workbook.xml".into(), Some(updated.into_bytes())));
        }
    }
    if zip.limit_exceeded() {
        return Err("表格文件坏了".into());
    }
    if zip.has("xl/calcChain.xml") {
        parts.push(("xl/calcChain.xml".into(), None));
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
                    parts.push((part.into(), Some(updated.into_bytes())));
                }
            }
        }
        if zip.limit_exceeded() {
            return Err("表格文件坏了".into());
        }
    }
    Ok(zip.rewrite(&parts))
}

// ---- Rows and columns ----

/// A run of columns the file gives a width: from and to, counted from 0, and its attributes.
#[derive(Clone)]
struct Run {
    from: u32,
    to: u32,
    rest: Vec<(String, String)>,
}

fn column_runs(root: roxmltree::Node) -> Vec<Run> {
    kid(root, "cols")
        .into_iter()
        .flat_map(|cols| kids(cols, "col"))
        .filter_map(|col| {
            let at = |name| attr(col, name)?.parse::<u32>().ok()?.checked_sub(1);
            Some(Run {
                from: at("min")?,
                to: at("max")?.min(MAX_COL - 1),
                rest: col
                    .attributes()
                    .filter(|a| !matches!(a.name(), "min" | "max"))
                    .map(|a| (a.name().to_owned(), a.value().to_owned()))
                    .collect(),
            })
        })
        .filter(|run| run.from <= run.to)
        .collect()
}

fn write_runs(
    text: &str,
    root: roxmltree::Node,
    mut runs: Vec<Run>,
    splices: &mut Splices,
) -> Result<(), String> {
    let data = kid(root, "sheetData").ok_or(NOT_HERE)?;
    let p = prefix_of(text, data);
    runs.sort_by_key(|run| run.from);
    let cols: String = runs
        .iter()
        .map(|run| {
            let rest: String = run
                .rest
                .iter()
                .map(|(name, value)| format!(" {name}=\"{}\"", escape(value)))
                .collect();
            format!(
                "<{p}col min=\"{}\" max=\"{}\"{rest}/>",
                run.from + 1,
                run.to + 1
            )
        })
        .collect();
    let cols = if cols.is_empty() {
        cols
    } else {
        format!("<{p}cols>{cols}</{p}cols>")
    };
    match kid(root, "cols") {
        Some(node) => splices.put(node.range(), cols),
        None => {
            let at = data.range().start;
            splices.put(at..at, cols);
        }
    }
    Ok(())
}

fn block_of(reference: &str) -> Option<(u32, u32, u32, u32)> {
    let (from, to) = reference.split_once(':').unwrap_or((reference, reference));
    let ((r0, c0), (r1, c1)) = (cell_ref(from)?, cell_ref(to)?);
    Some((r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)))
}

fn block_name((r0, c0, r1, c1): (u32, u32, u32, u32)) -> String {
    let from = format!("{}{}", column_name(c0), r0 + 1);
    if (r0, c0) == (r1, c1) {
        from
    } else {
        format!("{from}:{}{}", column_name(c1), r1 + 1)
    }
}

/// A list of blocks (`A1:B2 D4`) after rows or columns moved; `None` when nothing is left. One
/// written another way (`A:A`) stays as it is.
fn moved_list(list: &str, to: &Move) -> Option<String> {
    let left: Vec<String> = list
        .split_whitespace()
        .filter_map(|one| match block_of(one) {
            Some(block) => to.block(block).map(block_name),
            None => Some(one.to_owned()),
        })
        .collect();
    (!left.is_empty()).then(|| left.join(" "))
}

/// Every part a move of `sheet`'s rows or columns reaches: the sheet, the formulas, names and
/// charts that point at it, and what is anchored on it.
fn moved(zip: &Zip, sheet: &str, to: &Move) -> Result<Parts, String> {
    let mut parts = Parts::new();
    let own = part_of(zip, sheet)?;
    for (name, part, _) in sheet_parts(zip, false)? {
        let Some(mut text) = zip.text(&part) else {
            continue;
        };
        let here = part == own;
        let doc = xml(&text)?;
        let reached = |words: &str| to.formula(words, &name, sheet) != words;
        let shared = doc
            .descendants()
            .filter(|n| n.tag_name().name() == "f" && attr(*n, "t") == Some("shared"))
            .any(|f| here || f.text().is_some_and(reached));
        if shared {
            text = unshared(&text)?.unwrap_or(text);
        }
        let doc = xml(&text)?;
        let mut splices = Splices::default();
        moved_formulas(&text, &doc, &name, sheet, to, &mut splices);
        if here {
            moved_sheet(&text, doc.root_element(), to, &mut splices)?;
        }
        if shared || !splices.0.is_empty() {
            let out = splices.apply(&text);
            xml(&out).map_err(|_| NOT_HERE)?;
            parts.push((part, Some(out.into_bytes())));
        }
    }
    // What hangs off the sheet.
    let (folder, file) = own.rsplit_once('/').unwrap_or(("", &own));
    if let Some(rels) = zip.text(&format!("{folder}/_rels/{file}.rels")) {
        let mut targets: Vec<String> = parse_rels(&rels, folder).into_values().collect();
        targets.sort();
        for target in targets {
            let low = target.to_lowercase();
            if low.contains("comment") || low.contains("pivot") || low.contains("/slicers/") {
                return Err(ELSEWHERE.into());
            }
            let table = low.contains("/tables/");
            if !table && !(low.contains("/drawings/") && low.ends_with(".xml")) {
                continue;
            }
            let text = part_text(zip, &target)?;
            let doc = xml(&text)?;
            let mut splices = Splices::default();
            if table {
                moved_table(&text, &doc, sheet, to, &mut splices)?;
            } else {
                moved_drawing(&doc, to, &mut splices);
            }
            if !splices.0.is_empty() {
                parts.push((target, Some(splices.apply(&text).into_bytes())));
            }
        }
    }
    let others = zip
        .entry_names_normalized()
        .into_iter()
        .filter(|name| name.starts_with("xl/charts/") && name.ends_with(".xml"))
        .chain(["xl/workbook.xml".to_owned()]);
    for part in others {
        let Some(text) = zip.text(&part) else {
            continue;
        };
        let doc = xml(&text)?;
        let mut splices = Splices::default();
        moved_formulas(&text, &doc, "", sheet, to, &mut splices);
        if !splices.0.is_empty() {
            parts.push((part, Some(splices.apply(&text).into_bytes())));
        }
    }
    Ok(parts)
}

/// Every formula in a part, whatever holds it.
fn moved_formulas(
    text: &str,
    doc: &roxmltree::Document,
    home: &str,
    sheet: &str,
    to: &Move,
    splices: &mut Splices,
) {
    for node in doc.descendants() {
        if !matches!(
            node.tag_name().name(),
            "f" | "formula" | "formula1" | "formula2" | "definedName" | "calculatedColumnFormula"
        ) {
            continue;
        }
        let Some(words) = node.text() else { continue };
        let new = to.formula(words, home, sheet);
        if new != words {
            let (open, _) = start_tag(text, node);
            let from = node.range().start + open.len();
            let end = node.range().start + text[node.range()].rfind("</").unwrap_or(open.len());
            splices.put(from..end, escape(&new));
        }
    }
}

/// The sheet's own rows, cells, widths and the blocks its other parts name.
fn moved_sheet(
    text: &str,
    root: roxmltree::Node,
    to: &Move,
    splices: &mut Splices,
) -> Result<(), String> {
    let data = kid(root, "sheetData").ok_or(NOT_HERE)?;
    let p = prefix_of(text, data);
    // An array formula fills its block as one: nothing goes into the middle of it or leaves it.
    for block in formula_ranges(data) {
        let size = |(r0, c0, r1, c1): (u32, u32, u32, u32)| (r1 - r0, c1 - c0);
        if to.block(block).is_some_and(|new| size(new) != size(block)) {
            return Err("这里有数组公式，在 Excel 里增删行列".into());
        }
    }
    let mut last = 0;
    for (row, r) in placed_rows(data) {
        if attr(row, "r").is_none() || kids(row, "c").any(|c| attr(c, "r").is_none()) {
            return Err(NOT_HERE.into());
        }
        last = last.max(if to.rows {
            r
        } else {
            placed_cells(row).map(|(_, c)| c).max().unwrap_or(0)
        });
        let new_row = if to.rows { to.place(r) } else { Some(r) };
        let Some(new_row) = new_row else {
            splices.put(row.range(), "");
            continue;
        };
        if new_row != r {
            splices.attribute(text, row, "r", &(new_row + 1).to_string());
        }
        if !to.rows {
            if let Some(spans) = row.attributes().find(|a| a.name() == "spans") {
                splices.put(spans.range(), "");
            }
        }
        let mut styled = String::new();
        for (cell, c) in placed_cells(row) {
            let new_col = if to.rows { Some(c) } else { to.place(c) };
            let Some(new_col) = new_col else {
                splices.put(cell.range(), "");
                continue;
            };
            if (new_row, new_col) != (r, c) {
                splices.attribute(
                    text,
                    cell,
                    "r",
                    &block_name((new_row, new_col, new_row, new_col)),
                );
            }
            let Some(style) = attr(cell, "s").filter(|_| to.insert) else {
                continue;
            };
            // New cells look like the ones before them, as Excel's do.
            if to.rows {
                styled += &format!("{} {style};", column_name(c));
            } else if c + 1 == to.at {
                let end = cell.range().end;
                let new: String = (0..to.count)
                    .map(|i| {
                        format!(
                            "<{p}c r=\"{}{}\" s=\"{style}\"/>",
                            column_name(to.at + i),
                            r + 1
                        )
                    })
                    .collect();
                splices.put(end..end, new);
            }
        }
        if to.rows && to.insert && r + 1 == to.at {
            let own = if flag(row, "customFormat") {
                format!(" s=\"{}\" customFormat=\"1\"", style_of(row))
            } else {
                String::new()
            };
            if !styled.is_empty() || !own.is_empty() {
                let end = row.range().end;
                let new: String = (0..to.count)
                    .map(|i| {
                        let r = to.at + i + 1;
                        let cells: String = styled
                            .split_terminator(';')
                            .filter_map(|one| one.split_once(' '))
                            .map(|(col, style)| format!("<{p}c r=\"{col}{r}\" s=\"{style}\"/>"))
                            .collect();
                        format!("<{p}row r=\"{r}\"{own}>{cells}</{p}row>")
                    })
                    .collect();
                splices.put(end..end, new);
            }
        }
    }
    let end = if to.rows { MAX_ROW } else { MAX_COL };
    if to.insert && last >= to.at && last.saturating_add(to.count) >= end {
        return Err("超出了表格的范围".into());
    }
    if !to.rows && kid(root, "cols").is_some() {
        let runs = column_runs(root)
            .into_iter()
            .filter_map(|mut run| {
                if to.insert && run.to + 1 == to.at {
                    run.to = (run.to + to.count).min(MAX_COL - 1);
                    return Some(run);
                }
                (run.from, run.to) = to.span(run.from, run.to)?;
                Some(run)
            })
            .collect();
        write_runs(text, root, runs, splices)?;
    }
    for node in root.descendants().filter(|n| n.is_element()) {
        let name = node.tag_name().name();
        // Where the cursor last was means nothing to anyone; a wrong one does no harm.
        if matches!(name, "selection" | "pane" | "row" | "c") {
            continue;
        }
        if name == "filterColumn" && !to.rows {
            return Err(ELSEWHERE.into());
        }
        // Newer rules keep their blocks as text.
        if name == "sqref" {
            if let Some(list) = node.text() {
                let new = moved_list(list, to).ok_or(ELSEWHERE)?;
                if new != list {
                    let (open, _) = start_tag(text, node);
                    let from = node.range().start + open.len();
                    let end =
                        node.range().start + text[node.range()].rfind("</").unwrap_or(open.len());
                    splices.put(from..end, new);
                }
            }
            continue;
        }
        let Some(place) = node
            .attributes()
            .find(|a| matches!(a.name(), "ref" | "sqref") && !a.value().is_empty())
        else {
            continue;
        };
        let new = moved_list(place.value(), to)
            // A merge down to one cell is no merge.
            .filter(|new| name != "mergeCell" || new.contains(':'));
        match new {
            Some(new) if new != place.value() => splices.put(place.range_value(), new),
            Some(_) => {}
            None if name == "dimension" => splices.put(place.range_value(), "A1"),
            None => splices.put(node.range(), ""),
        }
    }
    // A list with nothing left in it goes too.
    for list in root.children().filter(|n| {
        matches!(
            n.tag_name().name(),
            "mergeCells" | "hyperlinks" | "dataValidations" | "ignoredErrors" | "protectedRanges"
        )
    }) {
        let all = list.children().filter(|n| n.is_element()).count();
        let gone = splices
            .0
            .iter()
            .filter(|(from, to, with)| {
                with.is_empty()
                    && list
                        .children()
                        .any(|n| n.is_element() && n.range() == (*from..*to))
            })
            .count();
        if gone > 0 && gone == all {
            splices.put(list.range(), "");
        } else if gone > 0 && list.attribute("count").is_some() {
            splices.attribute(text, list, "count", &(all - gone).to_string());
        }
    }
    Ok(())
}

/// A table made with Excel's Format as Table grows and shrinks by whole rows of its body.
fn moved_table(
    text: &str,
    doc: &roxmltree::Document,
    sheet: &str,
    to: &Move,
    splices: &mut Splices,
) -> Result<(), String> {
    let root = doc.root_element();
    let count = |name, other: u32| {
        attr(root, name)
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(other)
    };
    let block = attr(root, "ref").and_then(block_of).ok_or(NOT_HERE)?;
    let new = to.block(block).ok_or(ELSEWHERE)?;
    let width = |b: (u32, u32, u32, u32)| b.3 - b.1;
    let (heads, totals) = (count("headerRowCount", 1), count("totalsRowCount", 0));
    let keeps = |r: u32| to.place(r).is_some();
    let whole = (block.0..block.0 + heads).all(|r| !to.rows || keeps(r))
        && (0..totals).all(|i| !to.rows || keeps(block.2 - i));
    if !whole || width(new) != width(block) || new.2 - new.0 < heads + totals {
        return Err(ELSEWHERE.into());
    }
    moved_formulas(text, doc, sheet, sheet, to, splices);
    for node in doc.descendants().filter(|n| n.is_element()) {
        if let Some(place) = node.attributes().find(|a| a.name() == "ref") {
            let new = moved_list(place.value(), to).ok_or(ELSEWHERE)?;
            if new != place.value() {
                splices.put(place.range_value(), new);
            }
        }
    }
    Ok(())
}

/// Pictures and charts follow the cells they stand on.
fn moved_drawing(doc: &roxmltree::Document, to: &Move, splices: &mut Splices) {
    let part = if to.rows { "row" } else { "col" };
    for corner in doc
        .descendants()
        .filter(|n| matches!(n.tag_name().name(), "from" | "to"))
    {
        let Some(node) = kid(corner, part).and_then(|n| n.first_child()) else {
            continue;
        };
        let Some(at) = node.text().and_then(|t| t.trim().parse::<u32>().ok()) else {
            continue;
        };
        let new = to.place(at).unwrap_or(to.at);
        if new != at {
            splices.put(node.range(), new.to_string());
        }
    }
}

/// The file with the results of the formulas `cells` feed (or of all of them) worked out, so
/// what reads the file without Excel, a Bot included, reads them right.
fn refreshed(bytes: Cow<[u8]>, cells: Option<&[&Edit]>) -> Result<Vec<u8>, String> {
    let zip = open(&bytes)?;
    let holds = |text: &str| {
        ["<f>", "<f ", ":f>", ":f "]
            .iter()
            .any(|mark| text.contains(mark))
    };
    let any = sheet_parts(&zip, false)?
        .iter()
        .any(|(_, part, _)| zip.text(part).is_some_and(|text| holds(&text)));
    if !any {
        return Ok(bytes.into_owned());
    }
    let mut book = parsed(&bytes, None, TEXT_LIMIT, false)?;
    let touched: BTreeSet<(usize, u32, u32)> = cells
        .unwrap_or_default()
        .iter()
        .filter_map(|e| {
            let i = book.sheets.iter().position(|s| s.name == e.sheet)?;
            Some((i, e.row, e.col))
        })
        .collect();
    let stale = if cells.is_some() {
        Stale::After(&touched)
    } else {
        Stale::All
    };
    let mut by_sheet: BTreeMap<usize, BTreeSet<(u32, u32)>> = BTreeMap::new();
    for (sheet, r, c) in formula::work_out(&mut book, &stale) {
        by_sheet.entry(sheet).or_default().insert((r, c));
    }
    let mut parts = Parts::new();
    for (i, changed) in by_sheet {
        let sheet = &book.sheets[i];
        let text = part_text(&zip, &sheet.part)?;
        let doc = xml(&text)?;
        let data = kid(doc.root_element(), "sheetData").ok_or(NOT_HERE)?;
        let mut splices = Splices::default();
        for (row, r) in placed_rows(data) {
            for (node, c) in placed_cells(row) {
                let (true, Some(cell), Some(f)) = (
                    changed.contains(&(r, c)),
                    sheet.cells.get(&(r, c)),
                    kid(node, "f"),
                ) else {
                    continue;
                };
                let (kind, value) = result(cell);
                match (node.attributes().find(|a| a.name() == "t"), kind) {
                    (Some(a), Some(kind)) => splices.put(a.range_value(), kind),
                    (Some(a), None) => splices.put(a.range(), ""),
                    (None, Some(kind)) => splices.attribute(&text, node, "t", kind),
                    (None, None) => {}
                }
                let p = prefix_of(&text, node);
                let value = format!("<{p}v>{}</{p}v>", escape(&value));
                match kid(node, "v") {
                    Some(v) => splices.put(v.range(), value),
                    None => splices.put(f.range().end..f.range().end, value),
                }
            }
        }
        let out = splices.apply(&text);
        xml(&out).map_err(|_| NOT_HERE)?;
        parts.push((sheet.part.clone(), Some(out.into_bytes())));
    }
    if parts.is_empty() {
        return Ok(bytes.into_owned());
    }
    Ok(zip.rewrite(&parts))
}

/// A formula's result as the file writes it: its `t` and its `<v>`.
fn result(cell: &Cell) -> (Option<&'static str>, String) {
    match cell.raw {
        Some(n) => (None, n.to_string()),
        None if matches!(cell.text.as_str(), "TRUE" | "FALSE") => {
            (Some("b"), u8::from(cell.text == "TRUE").to_string())
        }
        None if cell.text.starts_with('#') => (Some("e"), cell.text.clone()),
        None => (Some("str"), cell.text.clone()),
    }
}

/// A change to a CSV, which has rows and columns and no looks.
pub(super) fn plain(sheet: &mut Sheet, op: &Op) -> Result<(), String> {
    let (Op::Insert {
        rows, at, count, ..
    }
    | Op::Remove {
        rows, at, count, ..
    }) = op
    else {
        return Err("CSV 不能存格式".into());
    };
    let to = Move {
        rows: *rows,
        at: *at,
        count: *count,
        insert: matches!(op, Op::Insert { .. }),
    };
    let (end, used) = if to.rows {
        (MAX_ROW, sheet.rows)
    } else {
        (MAX_COL, sheet.cols)
    };
    if to.count == 0
        || to.count > 10_000
        || to.at.saturating_add(to.count) > end
        || used.saturating_add(to.count) > end
    {
        return Err("超出了表格的范围".into());
    }
    let cells = std::mem::take(&mut sheet.cells);
    sheet.cells = cells
        .into_iter()
        .filter_map(|((r, c), cell)| {
            let (r, c, ..) = to.block((r, c, r, c))?;
            Some(((r, c), cell))
        })
        .collect();
    let len = |n: u32| match to.insert {
        true if to.at < n => n + to.count,
        true => n,
        false => n - n.saturating_sub(to.at).min(to.count),
    };
    if to.rows {
        let at = to.at as usize;
        if at < sheet.fields.len() {
            if to.insert {
                // As wide as the rows around it, or a program reading the file trips over it.
                let wide = sheet.fields[at.saturating_sub(1)];
                sheet.fields.splice(at..at, vec![wide; to.count as usize]);
            } else {
                let end = (at + to.count as usize).min(sheet.fields.len());
                sheet.fields.drain(at..end);
            }
        }
        sheet.rows = len(sheet.rows);
    } else {
        for wide in &mut sheet.fields {
            *wide = len(*wide);
        }
        sheet.cols = len(sheet.cols);
    }
    Ok(())
}
