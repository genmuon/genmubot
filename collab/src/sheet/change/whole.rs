//! Cells typed over and later put back as they were. What a cell says when edited is not always
//! all it holds: rich text, an error, a time its format hides, a formula's stored result.
use super::*;

/// Such cells by sheet, row and column. Shared strings stay numbers, so these fit only a file no
/// other program rewrote.
pub type Whole = BTreeMap<(String, u32, u32), Held>;

#[derive(Clone, Debug)]
pub struct Held {
    /// What editing it starts from ([`Cell::input`]).
    pub says: String,
    /// Its attributes besides place and style, and what is inside, as the file writes them.
    attributes: String,
    inside: String,
}

/// The cells `edits` change that writing back what they say would not give back.
pub fn whole(name: &str, bytes: &[u8], edits: &[Change]) -> Whole {
    if !matches!(crate::sheet::kind_of(name), Some(crate::sheet::Kind::Excel)) {
        return Whole::new();
    }
    held(bytes, edits).unwrap_or_default()
}

fn held(bytes: &[u8], edits: &[Change]) -> Result<Whole, String> {
    let mut wanted: BTreeMap<&str, BTreeSet<(u32, u32)>> = BTreeMap::new();
    for change in edits {
        if let Change::Cell(e) = change {
            wanted.entry(&e.sheet).or_default().insert((e.row, e.col));
        }
    }
    let zip = open(bytes)?;
    let looks = styles(&zip, &[]);
    let shift = if date1904(&zip) {
        format::DAYS_1904
    } else {
        0.0
    };
    // Read only when one of the cells points there.
    let mut table: Option<Vec<(String, bool)>> = None;
    let mut all = Whole::new();
    for (sheet, part, _) in sheet_parts(&zip, false)? {
        let Some(wanted) = wanted.get(sheet.as_str()) else {
            continue;
        };
        let text = part_text(&zip, &part)?;
        let doc = xml(&text)?;
        let data = kid(doc.root_element(), "sheetData").ok_or(NOT_HERE)?;
        for (row, r) in placed_rows(data) {
            for (cell, c) in placed_cells(row) {
                if !wanted.contains(&(r, c)) {
                    continue;
                }
                let (Some(first), Some(last)) = (cell.first_child(), cell.last_child()) else {
                    continue;
                };
                let format = looks
                    .get(style_of(cell))
                    .map_or("General", |s| s.format.as_str());
                let date = format::is_date(format);
                // Not rich, and not words a date cell would read as a date once typed.
                let words = |(text, plain): (String, bool)| {
                    plain && !(date && format::typed(&text).is_some())
                };
                let value = kid(cell, "v").and_then(|v| v.text()).unwrap_or_default();
                let says_all = if let Some(f) = kid(cell, "f") {
                    // One shared by several cells is written out in each once one is typed over.
                    f.attributes().next().is_some()
                } else {
                    match attr(cell, "t") {
                        Some("s") => {
                            let table = table.get_or_insert_with(|| {
                                strings(&zip.text("xl/sharedStrings.xml").unwrap_or_default())
                            });
                            let at = value.parse::<usize>().ok();
                            at.and_then(|i| table.get(i).cloned()).is_some_and(words)
                        }
                        Some("inlineStr") => kid(cell, "is").map(said).is_some_and(words),
                        Some("str") => words((value.to_owned(), true)),
                        Some("b") => format != "@",
                        None | Some("n") => value.parse::<f64>().is_ok_and(|n| {
                            let back = if date {
                                format::typed(&format::editable(n + shift, format))
                                    .map(|serial| serial - shift)
                            } else {
                                crate::sheet::number_of(value)
                            };
                            format != "@" && back == Some(n)
                        }),
                        _ => false,
                    }
                } && cell
                    .attributes()
                    .all(|a| matches!(a.name(), "r" | "s" | "t"));
                if says_all {
                    continue;
                }
                let attributes = cell
                    .attributes()
                    .filter(|a| !matches!(a.name(), "r" | "s"))
                    .map(|a| format!(" {}", &text[a.range()]))
                    .collect();
                let inside = text[first.range().start..last.range().end].to_owned();
                let held = Held {
                    says: String::new(),
                    attributes,
                    inside,
                };
                all.insert((sheet.clone(), r, c), held);
            }
        }
    }
    if !all.is_empty() {
        let book = crate::sheet::excel(bytes)?;
        for ((name, r, c), held) in &mut all {
            let sheet = book.sheets.iter().find(|sheet| sheet.name == *name);
            if let Some(cell) = sheet.and_then(|sheet| sheet.cells.get(&(*r, *c))) {
                held.says.clone_from(&cell.input);
            }
        }
    }
    Ok(all)
}

/// A string's words, and whether they are all there is to it.
fn said(node: roxmltree::Node) -> (String, bool) {
    let plain = node
        .children()
        .filter(|n| n.is_element())
        .all(|n| n.tag_name().name() == "t");
    (crate::sheet::plain(node), plain)
}

fn strings(text: &str) -> Vec<(String, bool)> {
    xml(text).map_or_else(
        |_| Vec::new(),
        |doc| kids(doc.root_element(), "si").map(said).collect(),
    )
}

/// The file with `edits` written into it. A cell set to what one in `whole` says becomes that one
/// again, in the look it has now.
pub fn put_back(
    name: &str,
    bytes: &[u8],
    edits: &[Edit],
    whole: &Whole,
) -> Result<Vec<u8>, String> {
    if whole.is_empty() {
        return crate::sheet::write(name, bytes, edits);
    }
    let zip = open(bytes)?;
    let cells = edits
        .iter()
        .map(|e| (e.sheet.as_str(), (e.row, e.col), Put::Value(&e.value)));
    let mut parts = put(&zip, cells)?;
    let asked: BTreeMap<(&str, u32, u32), &str> = edits
        .iter()
        .map(|e| ((e.sheet.as_str(), e.row, e.col), e.value.as_str()))
        .collect();
    for (sheet, part, _) in sheet_parts(&zip, false)? {
        let Some(new) = parts
            .iter_mut()
            .find(|(name, _)| *name == part)
            .and_then(|(_, new)| new.as_mut())
        else {
            continue;
        };
        let text = String::from_utf8(std::mem::take(new)).map_err(|_| NOT_HERE)?;
        let doc = xml(&text)?;
        let data = kid(doc.root_element(), "sheetData").ok_or(NOT_HERE)?;
        let mut splices = Splices::default();
        for (row, r) in placed_rows(data) {
            for (cell, c) in placed_cells(row) {
                let Some(value) = asked.get(&(sheet.as_str(), r, c)) else {
                    continue;
                };
                let held = whole.get(&(sheet.clone(), r, c));
                let Some(held) = held.filter(|held| held.says == *value) else {
                    continue;
                };
                let p = prefix_of(&text, cell);
                let at = block_name((r, c, r, c));
                let style = attr(cell, "s").map_or_else(String::new, |s| format!(" s=\"{s}\""));
                splices.put(
                    cell.range(),
                    format!(
                        "<{p}c r=\"{at}\"{style}{}>{}</{p}c>",
                        held.attributes, held.inside
                    ),
                );
            }
        }
        let out = splices.apply(&text);
        xml(&out).map_err(|_| NOT_HERE)?;
        *new = out.into_bytes();
    }
    let bytes = finish(&zip, parts)?;
    refreshed(Cow::Owned(bytes), Some(&edits.iter().collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIBREOFFICE: &[u8] =
        include_bytes!("../../../../client-rune/tests/office/libreoffice.xlsx");
    const NS: &str = "xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"";

    #[test]
    fn a_cell_that_says_less_than_it_holds_comes_back_whole() {
        // A time finer than words say, rich text, an error, a number, a word and a formula.
        let cells = [
            "<c r=\"A1\" s=\"1\"><v>45000.123456789</v></c>",
            "<c r=\"B1\" t=\"s\"><v>0</v></c>",
            "<c r=\"C1\" t=\"e\"><v>#N/A</v></c>",
            "<c r=\"D1\"><v>7</v></c>",
            "<c r=\"E1\" t=\"s\"><v>1</v></c>",
            "<c r=\"F1\"><f>A1*2</f><v>90000.246913578</v></c>",
        ];
        let sheet = format!(
            "<worksheet {NS}><sheetData><row r=\"1\">{}</row></sheetData></worksheet>",
            cells.concat()
        );
        let strings = format!(
            "<sst {NS}><si><r><t>a</t></r><r><rPr><b/></rPr><t>b</t></r></si><si><t>c</t></si></sst>"
        );
        let styles = format!("<styleSheet {NS}><fonts><font/></fonts><fills><fill/></fills><cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/></cellXfs></styleSheet>");
        let part = |name: &str, text: String| (name.to_owned(), Some(text.into_bytes()));
        let original = open(LIBREOFFICE).unwrap().rewrite(&[
            part("xl/worksheets/sheet1.xml", sheet),
            part("xl/sharedStrings.xml", strings),
            part("xl/styles.xml", styles),
        ]);
        let book = crate::sheet::read("x.xlsx", &original).unwrap();
        let name = book.sheets[0].name.clone();
        let edits = |value: &dyn Fn(u32) -> String| -> Vec<Edit> {
            (0..6)
                .map(|col| Edit {
                    sheet: name.clone(),
                    row: 0,
                    col,
                    value: value(col),
                })
                .collect()
        };
        let typed: Vec<Change> = edits(&|_| "x".into())
            .into_iter()
            .map(Change::Cell)
            .collect();
        let held = whole("x.xlsx", &original, &typed);
        let columns: Vec<u32> = held.keys().map(|(_, _, col)| *col).collect();
        assert_eq!(columns, [0, 1, 2, 5]);
        let over = crate::sheet::change("x.xlsx", &original, &typed).unwrap();
        let undo = edits(&|col| book.sheets[0].cells[&(0, col)].input.clone());
        let back = put_back("x.xlsx", &over, &undo, &held).unwrap();
        let text = open(&back)
            .unwrap()
            .text("xl/worksheets/sheet1.xml")
            .unwrap();
        for i in [0, 1, 2, 3, 5] {
            assert!(text.contains(cells[i]), "{} in {text}", cells[i]);
        }
        assert_eq!(
            crate::sheet::read("x.xlsx", &back).unwrap().sheets[0].cells,
            book.sheets[0].cells
        );
        // Written back as words, they would not have come back.
        let plain = crate::sheet::write("x.xlsx", &over, &undo).unwrap();
        let text = open(&plain).unwrap().text("xl/worksheets/sheet1.xml");
        assert!(!text.unwrap().contains(cells[1]));
    }
}
