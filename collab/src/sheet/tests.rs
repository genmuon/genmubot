use super::*;

const LIBREOFFICE: &[u8] = include_bytes!("../../../client-rune/tests/office/libreoffice.xlsx");

/// A stored zip of these parts, as a test builds a workbook.
fn stored(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, text) in parts {
        let offset = out.len() as u32;
        let crc = crc32fast::hash(text.as_bytes());
        let size = text.len() as u32;
        let head = |central: bool| {
            let mut h = Vec::new();
            h.extend_from_slice(
                &(if central { 0x0201_4b50u32 } else { 0x0403_4b50 }).to_le_bytes(),
            );
            if central {
                h.extend_from_slice(&20u16.to_le_bytes());
            }
            h.extend_from_slice(&20u16.to_le_bytes());
            h.extend_from_slice(&0x0808u16.to_le_bytes());
            h.extend_from_slice(&[0; 6]);
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&size.to_le_bytes());
            h.extend_from_slice(&size.to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&[0; 2]);
            if central {
                h.extend_from_slice(&[0; 10]);
                h.extend_from_slice(&offset.to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend(head(false));
        out.extend_from_slice(text.as_bytes());
        central.extend(head(true));
    }
    let start = out.len() as u32;
    let count = parts.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&[0; 2]);
    out
}

const NS: &str = "xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";

/// A workbook as Excel writes one: two sheets (the second hidden), shared strings, styles with a
/// date, a fill, bold and wrapping, widths, a merge, frozen header and a shared formula.
fn workbook() -> Vec<u8> {
    workbook_with("<calcPr calcId=\"191029\"/>")
}

fn workbook_with(calc: &str) -> Vec<u8> {
    workbook_as(calc, str::to_owned)
}

/// The workbook with its workbook and first sheet's XML changed by `change`.
fn workbook_as(calc: &str, change: fn(&str) -> String) -> Vec<u8> {
    let book = format!("<workbook {NS}><sheets><sheet name=\"答疑\" sheetId=\"1\" r:id=\"rId1\"/><sheet name=\"隐藏\" sheetId=\"2\" state=\"hidden\" r:id=\"rId2\"/></sheets>{calc}</workbook>");
    let rels = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/><Relationship Id=\"rId2\" Type=\"x\" Target=\"/xl/worksheets/sheet2.xml\"/><Relationship Id=\"rId9\" Type=\"x\" Target=\"calcChain.xml\"/></Relationships>";
    let strings = format!("<sst {NS}><si><t>需确认问题</t></si><si><r><t>研发</t></r><r><rPr><b/></rPr><t>回答</t></r><rPh><t>けんきゅう</t></rPh></si><si><t>可以</t></si></sst>");
    let styles = format!("<styleSheet {NS}><numFmts count=\"1\"><numFmt numFmtId=\"164\" formatCode=\"yyyy&quot;年&quot;m&quot;月&quot;d&quot;日&quot;\"/></numFmts><fonts><font><sz val=\"11\"/></font><font><b/><sz val=\"14\"/><color rgb=\"FFFF0000\"/></font></fonts><fills><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill><fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFFFFF00\"/></patternFill></fill></fills><borders><border/><border><left style=\"thin\"><color indexed=\"8\"/></left><bottom style=\"thin\"/></border></borders><cellXfs><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/><xf numFmtId=\"0\" fontId=\"1\" fillId=\"2\" borderId=\"1\"><alignment horizontal=\"center\" vertical=\"center\" wrapText=\"1\"/></xf><xf numFmtId=\"164\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/><xf numFmtId=\"4\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellXfs></styleSheet>");
    let sheet = format!("<worksheet {NS}><dimension ref=\"A1:D4\"/><sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews><sheetFormatPr defaultRowHeight=\"15\"/><cols><col min=\"1\" max=\"1\" width=\"60\" customWidth=\"1\"/><col min=\"3\" max=\"3\" width=\"10\" hidden=\"1\"/></cols><sheetData><row r=\"1\" ht=\"30\" customHeight=\"1\"><c r=\"A1\" s=\"1\" t=\"s\"><v>0</v></c><c r=\"B1\" s=\"1\" t=\"s\"><v>1</v></c></row><row r=\"2\"><c r=\"A2\" t=\"s\"><v>2</v></c><c r=\"B2\" s=\"2\"><v>45000</v></c><c r=\"D2\" s=\"3\"><v>1234.5</v></c></row><row r=\"3\"><c r=\"B3\"><f t=\"shared\" ref=\"B3:B4\" si=\"0\">D2*2</f><v>2469</v></c><c r=\"D3\"><f>SUM(D2:D2)</f><v>1234.5</v></c></row><row r=\"4\"><c r=\"B4\"><f t=\"shared\" si=\"0\"/><v>0</v></c></row></sheetData><mergeCells count=\"1\"><mergeCell ref=\"A3:A4\"/></mergeCells></worksheet>");
    let hidden = format!("<worksheet {NS}><sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData></worksheet>");
    let types = "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/xl/workbook.xml\" ContentType=\"a\"/><Override PartName=\"/xl/calcChain.xml\" ContentType=\"b\"/></Types>";
    stored(&[
        ("[Content_Types].xml", types),
        ("xl/workbook.xml", &change(&book)),
        ("xl/_rels/workbook.xml.rels", rels),
        ("xl/sharedStrings.xml", &strings),
        ("xl/styles.xml", &styles),
        ("xl/worksheets/sheet1.xml", &change(&sheet)),
        ("xl/worksheets/sheet2.xml", &hidden),
        ("xl/calcChain.xml", "<calcChain/>"),
        ("xl/media/image1.png", "\u{89}PNG pretend picture"),
    ])
}

fn text(sheet: &Sheet, at: &str) -> String {
    sheet
        .cells
        .get(&cell_ref(at).unwrap())
        .map(|c| c.text.clone())
        .unwrap_or_default()
}

#[test]
fn a_workbook_reads_as_excel_shows_it() {
    let book = read("答疑表.xlsx", &workbook()).unwrap();
    assert_eq!(book.sheets.len(), 1, "the hidden sheet stays hidden");
    let sheet = &book.sheets[0];
    assert_eq!(sheet.name, "答疑");
    assert_eq!(text(sheet, "A1"), "需确认问题");
    // Rich text joined, the phonetic guide left out.
    assert_eq!(text(sheet, "B1"), "研发回答");
    assert_eq!(text(sheet, "B2"), "2023年3月15日");
    assert_eq!(sheet.cells[&cell_ref("B2").unwrap()].input, "2023/3/15");
    assert_eq!(text(sheet, "D2"), "1,234.50");
    assert_eq!(sheet.cells[&cell_ref("D2").unwrap()].input, "1234.5");
    assert_eq!(sheet.cells[&cell_ref("D3").unwrap()].input, "=SUM(D2:D2)");
    assert_eq!(sheet.cells[&cell_ref("B3").unwrap()].input, "=D2*2");
    let follows = &sheet.cells[&cell_ref("B4").unwrap()];
    assert_eq!(
        follows.input, "=D3*2",
        "a shared formula reads as this cell's"
    );
    assert!(!follows.locked);
    assert_eq!(sheet.width_of(0), 425.0);
    assert_eq!(sheet.width_of(1), 64.0);
    assert_eq!(sheet.width_of(2), 0.0, "hidden");
    assert_eq!(sheet.height_of(0), 40.0);
    assert_eq!(sheet.height_of(1), 20.0);
    assert_eq!(sheet.frozen, (1, 0));
    assert_eq!(sheet.merges, vec![(2, 0, 3, 0)]);
    assert_eq!((sheet.rows, sheet.cols), (4, 4));
    let style = &book.styles[sheet.cells[&(0, 0)].style];
    assert!(style.bold && style.wrap);
    assert_eq!(style.size, Some(14.0));
    assert_eq!(style.color, Some(0xFF0000));
    assert_eq!(style.fill, Some(0xFFFF00));
    assert_eq!(style.align, Align::Center);
    assert_eq!(style.valign, VAlign::Middle);
    assert_eq!(style.borders, [Some(0), None, None, Some(0)]);
}

#[test]
fn an_edit_changes_those_cells_and_nothing_else() {
    let original = workbook();
    let edits = [
        Edit {
            sheet: "答疑".into(),
            row: 1,
            col: 0,
            value: "暂不修改 & <再议>".into(),
        },
        Edit {
            sheet: "答疑".into(),
            row: 1,
            col: 3,
            value: "99".into(),
        },
        Edit {
            sheet: "答疑".into(),
            row: 1,
            col: 1,
            value: "2026/11/24".into(),
        },
        // A new cell in a row that has others, a new row in the middle and one past the end.
        Edit {
            sheet: "答疑".into(),
            row: 1,
            col: 2,
            value: "新".into(),
        },
        Edit {
            sheet: "答疑".into(),
            row: 5,
            col: 0,
            value: "最后".into(),
        },
        Edit {
            sheet: "答疑".into(),
            row: 0,
            col: 1,
            value: String::new(),
        },
    ];
    let saved = write("答疑表.xlsx", &original, &edits).unwrap();
    let book = read("答疑表.xlsx", &saved).unwrap();
    let sheet = &book.sheets[0];
    assert_eq!(text(sheet, "A2"), "暂不修改 & <再议>");
    assert_eq!(text(sheet, "D2"), "99.00", "the number keeps its format");
    assert_eq!(
        text(sheet, "B2"),
        "2026年11月24日",
        "a date typed into a date cell stays a date"
    );
    assert_eq!(text(sheet, "C2"), "新");
    assert_eq!(text(sheet, "A6"), "最后");
    assert_eq!(text(sheet, "B1"), "");
    assert!(
        sheet.cells.contains_key(&(0, 1)),
        "a cleared cell keeps its style"
    );
    assert_eq!(text(sheet, "A1"), "需确认问题");
    assert_eq!(sheet.cells[&cell_ref("D3").unwrap()].input, "=SUM(D2:D2)");
    // Everything else is the same bytes.
    let before = Zip::open(&original).unwrap();
    let after = Zip::open(&saved).unwrap();
    for part in [
        "xl/styles.xml",
        "xl/sharedStrings.xml",
        "xl/worksheets/sheet2.xml",
        "xl/media/image1.png",
    ] {
        assert_eq!(before.read(part), after.read(part), "{part}");
    }
    // D2 changed, so D3's SUM is worked out again when Excel opens it.
    assert!(after
        .text("xl/workbook.xml")
        .unwrap()
        .contains("fullCalcOnLoad=\"1\""));
    assert!(!after.has("xl/calcChain.xml"));
    let sheet_xml = after.text("xl/worksheets/sheet1.xml").unwrap();
    assert!(
        sheet_xml.contains("<dimension ref=\"A1:D6\"/>"),
        "{sheet_xml}"
    );
    assert!(sheet_xml.find("r=\"5\"").is_none());
    assert!(sheet_xml.find("<row r=\"6\">").unwrap() > sheet_xml.find("<row r=\"4\">").unwrap());
}

#[test]
fn a_formula_makes_excel_work_them_out_again() {
    let edits = [Edit {
        sheet: "答疑".into(),
        row: 2,
        col: 3,
        value: "=D2*3".into(),
    }];
    let saved = write("x.xlsx", &workbook(), &edits).unwrap();
    let zip = Zip::open(&saved).unwrap();
    assert!(!zip.has("xl/calcChain.xml"));
    assert!(!zip
        .text("xl/_rels/workbook.xml.rels")
        .unwrap()
        .contains("calcChain"));
    assert!(!zip
        .text("[Content_Types].xml")
        .unwrap()
        .contains("calcChain"));
    assert!(zip
        .text("xl/workbook.xml")
        .unwrap()
        .contains("<calcPr fullCalcOnLoad=\"1\" calcId=\"191029\"/>"));
    let book = read("x.xlsx", &saved).unwrap();
    assert_eq!(
        book.sheets[0].cells[&cell_ref("D3").unwrap()].input,
        "=D2*3"
    );
}

#[test]
fn a_libreoffice_workbook_round_trips() {
    let book = read("x.xlsx", LIBREOFFICE).unwrap();
    let sheet = &book.sheets[0];
    assert_eq!(text(sheet, "A1"), "名前");
    assert_eq!(text(sheet, "B3"), "5");
    let saved = write(
        "x.xlsx",
        LIBREOFFICE,
        &[Edit {
            sheet: sheet.name.clone(),
            row: 2,
            col: 1,
            value: "7".into(),
        }],
    )
    .unwrap();
    let again = read("x.xlsx", &saved).unwrap();
    assert_eq!(text(&again.sheets[0], "B3"), "7");
    assert_eq!(text(&again.sheets[0], "A3"), "みかん");
}

#[test]
fn csv_keeps_its_encoding_and_line_ends() {
    let sjis =
        b"\x82\xb2\x90\xbf\x8b\x81\x8f\x91,\x8b\xe0\x8a\x7a\r\n\x83\x65\x83\x58\x83\x67,100\r\n";
    let book = read("请求.csv", sjis).unwrap();
    assert_eq!(text(&book.sheets[0], "A1"), "ご請求書");
    assert_eq!(text(&book.sheets[0], "B2"), "100");
    let saved = write(
        "请求.csv",
        sjis,
        &[Edit {
            sheet: String::new(),
            row: 1,
            col: 1,
            value: "200".into(),
        }],
    )
    .unwrap();
    assert_eq!(
        saved,
        b"\x82\xb2\x90\xbf\x8b\x81\x8f\x91,\x8b\xe0\x8a\x7a\r\n\x83\x65\x83\x58\x83\x67,200\r\n"
    );
    // What Shift_JIS cannot spell turns the file into UTF-8 with a mark Excel reads.
    let saved = write(
        "请求.csv",
        sjis,
        &[Edit {
            sheet: String::new(),
            row: 2,
            col: 0,
            value: "发票😀".into(),
        }],
    )
    .unwrap();
    assert!(saved.starts_with(&[0xEF, 0xBB, 0xBF]));
    assert_eq!(
        text(&read("请求.csv", &saved).unwrap().sheets[0], "A3"),
        "发票😀"
    );
}

#[test]
fn csv_quotes_what_needs_quoting() {
    let book = read(
        "t.csv",
        "名称,值\n\"多行\n内容\",\"a,\"\"b\"\"\"\n".as_bytes(),
    )
    .unwrap();
    let sheet = &book.sheets[0];
    assert_eq!(text(sheet, "A2"), "多行\n内容");
    assert_eq!(text(sheet, "B2"), "a,\"b\"");
    assert_eq!((sheet.rows, sheet.cols), (2, 2));
    let saved = write(
        "t.csv",
        "名称,值\n\"多行\n内容\",\"a,\"\"b\"\"\"\n".as_bytes(),
        &[Edit {
            sheet: String::new(),
            row: 0,
            col: 3,
            value: "备注".into(),
        }],
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(saved).unwrap(),
        "名称,值,,备注\n\"多行\n内容\",\"a,\"\"b\"\"\"\n"
    );
    let tabs = read("t.tsv", b"a\tb\n1\t2").unwrap();
    assert_eq!(text(&tabs.sheets[0], "B2"), "2");
}

#[test]
fn a_csv_edit_keeps_empty_last_fields_and_refuses_what_it_cannot_write_whole() {
    let at = |row, col, value: &str| Edit {
        sheet: String::new(),
        row,
        col,
        value: value.into(),
    };
    let saved = write("t.csv", b"a,b,c\n1,2,\n,,\n", &[at(0, 0, "x")]).unwrap();
    assert_eq!(String::from_utf8(saved).unwrap(), "x,b,c\n1,2,\n,,\n");
    assert!(write("t.csv", b"a", &[at(MAX_ROW, 0, "x")]).is_err());
    // Far out to the bottom right on many lines, the file would be far past what a space holds.
    let far: Vec<Edit> = (0..2000)
        .map(|row| at(row * 500, MAX_COL - 1, "x"))
        .collect();
    assert!(write("t.csv", b"a", &far).is_err());
}

#[test]
fn references_and_column_names() {
    assert_eq!(column_name(0), "A");
    assert_eq!(column_name(25), "Z");
    assert_eq!(column_name(26), "AA");
    assert_eq!(column_name(16383), "XFD");
    assert_eq!(cell_ref("XFD1048576"), Some((1048575, 16383)));
    assert_eq!(cell_ref("$B$3"), Some((2, 1)));
    assert_eq!(cell_ref("A0"), None);
    assert!(read("x.xlsx", b"not a zip").is_err());
}

/// With `SHEET_FIXTURES` set, writes the edited workbook there for an office suite to open.
#[test]
fn emit_edited_workbook_when_requested() {
    let Some(directory) = std::env::var_os("SHEET_FIXTURES") else {
        return;
    };
    let edits = [
        Edit {
            sheet: "答疑".into(),
            row: 1,
            col: 0,
            value: "暂不修改 & <再议>".into(),
        },
        Edit {
            sheet: "答疑".into(),
            row: 2,
            col: 3,
            value: "=D2*3".into(),
        },
        Edit {
            sheet: "答疑".into(),
            row: 5,
            col: 0,
            value: "最后".into(),
        },
    ];
    let directory = std::path::PathBuf::from(directory);
    std::fs::write(directory.join("before.xlsx"), workbook()).unwrap();
    std::fs::write(
        directory.join("after.xlsx"),
        write("x.xlsx", &workbook(), &edits).unwrap(),
    )
    .unwrap();
    let lo = [Edit {
        sheet: read("x.xlsx", LIBREOFFICE).unwrap().sheets[0].name.clone(),
        row: 3,
        col: 0,
        value: "ぶどう".into(),
    }];
    std::fs::write(
        directory.join("lo.xlsx"),
        write("x.xlsx", LIBREOFFICE, &lo).unwrap(),
    )
    .unwrap();
}

#[test]
fn a_workbook_set_not_to_work_formulas_out_on_opening_is_set_to() {
    let edits = [Edit {
        sheet: "答疑".into(),
        row: 1,
        col: 3,
        value: "99".into(),
    }];
    for (off, on) in [
        ("fullCalcOnLoad=\"0\"", "fullCalcOnLoad=\"1\""),
        ("fullCalcOnLoad = '0'", "fullCalcOnLoad = '1'"),
    ] {
        let off = workbook_with(&format!("<calcPr calcId=\"191029\" {off}/>"));
        let saved = write("x.xlsx", &off, &edits).unwrap();
        let book = Zip::open(&saved).unwrap().text("xl/workbook.xml").unwrap();
        assert!(
            book.contains(&format!("<calcPr calcId=\"191029\" {on}/>")),
            "{book}"
        );
    }
}

fn edit(at: &str, value: &str) -> Edit {
    let (row, col) = cell_ref(at).unwrap();
    Edit {
        sheet: "答疑".into(),
        row,
        col,
        value: value.into(),
    }
}

#[test]
fn a_date_cell_edits_as_a_date_and_saves_as_one() {
    let book = read("x.xlsx", &workbook()).unwrap();
    let input = book.sheets[0].cells[&cell_ref("B2").unwrap()].input.clone();
    assert_eq!(book.display(&input, 2), ("2023年3月15日".into(), true));
    let saved = write("x.xlsx", &workbook(), &[edit("B2", "2023/3/16")]).unwrap();
    let sheet = Zip::open(&saved)
        .unwrap()
        .text("xl/worksheets/sheet1.xml")
        .unwrap();
    assert!(
        sheet.contains("<c r=\"B2\" s=\"2\"><v>45001</v></c>"),
        "{sheet}"
    );
}

#[test]
fn a_1904_workbook_shows_and_saves_its_dates_in_its_own_count() {
    let original = workbook_as("", |xml| {
        xml.replace("<sheets>", "<workbookPr date1904=\"1\"/><sheets>")
    });
    let book = read("x.xlsx", &original).unwrap();
    assert!(book.date1904);
    let cell = &book.sheets[0].cells[&cell_ref("B2").unwrap()];
    assert_eq!(
        (cell.text.as_str(), cell.input.as_str()),
        ("2027年3月16日", "2027/3/16")
    );
    let saved = write("x.xlsx", &original, &[edit("B2", "2027/3/17")]).unwrap();
    let sheet = Zip::open(&saved)
        .unwrap()
        .text("xl/worksheets/sheet1.xml")
        .unwrap();
    assert!(sheet.contains("<v>45001</v>"), "{sheet}");
    assert_eq!(
        text(&read("x.xlsx", &saved).unwrap().sheets[0], "B2"),
        "2027年3月17日"
    );
}

#[test]
fn a_workbook_that_names_its_namespace_keeps_the_prefix_in_what_is_written() {
    let prefixed = |xml: &str| {
        xml.replace("</", "\u{0}")
            .replace('<', "<x:")
            .replace('\u{0}', "</x:")
            .replace("xmlns=", "xmlns:x=")
    };
    let original = workbook_as("", prefixed);
    let edits = [
        edit("D2", "99"),
        edit("C2", "新"),
        edit("A6", "最后"),
        edit("B2", "2026/11/24"),
    ];
    let saved = write("x.xlsx", &original, &edits).unwrap();
    let zip = Zip::open(&saved).unwrap();
    let sheet = zip.text("xl/worksheets/sheet1.xml").unwrap();
    xml(&sheet).unwrap();
    assert!(
        !sheet.contains("<c ") && !sheet.contains("<row ") && !sheet.contains("<v>"),
        "{sheet}"
    );
    assert!(sheet.contains("<x:dimension ref=\"A1:D6\"/>"), "{sheet}");
    let book_xml = zip.text("xl/workbook.xml").unwrap();
    assert!(
        book_xml.contains("<x:calcPr fullCalcOnLoad=\"1\"/>"),
        "{book_xml}"
    );
    let back = read("x.xlsx", &saved).unwrap();
    let sheet = &back.sheets[0];
    assert_eq!(text(sheet, "D2"), "99.00");
    assert_eq!(text(sheet, "C2"), "新");
    assert_eq!(text(sheet, "A6"), "最后");
    assert_eq!(text(sheet, "B2"), "2026年11月24日");
}

#[test]
fn one_cell_of_a_shared_formula_changes_and_the_others_keep_theirs() {
    for (changed, kept, formula) in [("B4", "B3", "=D2*2"), ("B3", "B4", "=D3*2")] {
        let saved = write("x.xlsx", &workbook(), &[edit(changed, "5")]).unwrap();
        let book = read("x.xlsx", &saved).unwrap();
        let input = |at: &str| book.sheets[0].cells[&cell_ref(at).unwrap()].input.clone();
        assert_eq!(input(changed), "5");
        assert_eq!(input(kept), formula);
    }
}

#[test]
fn words_that_look_like_a_number_stay_words() {
    let edits = [edit("A2", "'12"), edit("C2", "TRUE"), edit("B2", "'=A1")];
    let saved = write("x.xlsx", &workbook(), &edits).unwrap();
    let sheet = &read("x.xlsx", &saved).unwrap().sheets[0];
    for (at, shown, typed) in [
        ("A2", "12", "'12"),
        ("C2", "TRUE", "TRUE"),
        ("B2", "=A1", "'=A1"),
    ] {
        let cell = &sheet.cells[&cell_ref(at).unwrap()];
        assert_eq!(
            (cell.text.as_str(), cell.input.as_str(), cell.number),
            (shown, typed, false)
        );
    }
}

fn op(op: Op) -> [Change; 1] {
    [Change::Op(op)]
}

fn shift(rows: bool, at: u32, count: u32, insert: bool) -> [Change; 1] {
    let sheet = "答疑".to_owned();
    op(if insert {
        Op::Insert {
            sheet,
            rows,
            at,
            count,
        }
    } else {
        Op::Remove {
            sheet,
            rows,
            at,
            count,
        }
    })
}

fn inputs(bytes: &[u8]) -> BTreeMap<String, String> {
    let book = read("x.xlsx", bytes).unwrap();
    let cells = book.sheets[0].cells.iter();
    cells
        .filter(|(_, cell)| !cell.input.is_empty())
        .map(|((r, c), cell)| (format!("{}{}", column_name(*c), r + 1), cell.input.clone()))
        .collect()
}

#[test]
fn a_changed_number_shows_in_the_formulas_it_feeds_and_is_saved_there() {
    let mut book = read("x.xlsx", &workbook()).unwrap();
    book.apply(&[edit("D2", "100")]);
    let sheet = &book.sheets[0];
    assert_eq!(text(sheet, "D2"), "100.00");
    assert_eq!(
        (text(sheet, "B3"), text(sheet, "D3"), text(sheet, "B4")),
        ("200".into(), "100".into(), "200".into())
    );
    // Any reader without a calculator of its own finds them in the file.
    let saved = write("x.xlsx", &workbook(), &[edit("D2", "100")]).unwrap();
    let xml = Zip::open(&saved)
        .unwrap()
        .text("xl/worksheets/sheet1.xml")
        .unwrap();
    assert!(xml.contains("<f>SUM(D2:D2)</f><v>100</v>"), "{xml}");
    // Emptied, it counts as nothing.
    let saved = write("x.xlsx", &workbook(), &[edit("D2", "")]).unwrap();
    assert_eq!(text(&read("x.xlsx", &saved).unwrap().sheets[0], "D3"), "0");
}

#[test]
fn rows_and_columns_go_in_and_out_with_everything_that_points_at_them() {
    let original = workbook();
    let before = inputs(&original);
    let added = change("x.xlsx", &original, &shift(true, 1, 2, true)).unwrap();
    let now = inputs(&added);
    assert_eq!(now["A4"], before["A2"]);
    assert_eq!(
        (now["B5"].as_str(), now["B6"].as_str(), now["D5"].as_str()),
        ("=D4*2", "=D5*2", "=SUM(D4:D4)")
    );
    let sheet = &read("x.xlsx", &added).unwrap().sheets[0];
    assert_eq!(sheet.merges, vec![(4, 0, 5, 0)]);
    assert_eq!(
        sheet.cells[&(1, 0)].style,
        1,
        "a new row looks like the one above"
    );
    // Taken out again, it is the file it was.
    let back = change("x.xlsx", &added, &shift(true, 1, 2, false)).unwrap();
    assert_eq!(inputs(&back), before);
    // Without the row they read, the formulas say so, and a merge cut to one cell is gone.
    let cut = change("x.xlsx", &original, &shift(true, 1, 1, false)).unwrap();
    assert_eq!(inputs(&cut)["B2"], "=#REF!*2");
    assert_eq!(
        text(&read("x.xlsx", &cut).unwrap().sheets[0], "B2"),
        "#REF!"
    );
    let cut = change("x.xlsx", &original, &shift(true, 2, 1, false)).unwrap();
    assert!(read("x.xlsx", &cut).unwrap().sheets[0].merges.is_empty());
    let wide = change("x.xlsx", &original, &shift(false, 1, 1, true)).unwrap();
    assert_eq!(inputs(&wide)["C3"], "=E2*2");
    let sheet = &read("x.xlsx", &wide).unwrap().sheets[0];
    assert_eq!(
        (sheet.width_of(1), sheet.width_of(3)),
        (425.0, 0.0),
        "widths move along"
    );
    let back = change("x.xlsx", &wide, &shift(false, 1, 1, false)).unwrap();
    assert_eq!(inputs(&back), before);
}

#[test]
fn a_look_is_added_to_what_the_cell_has_and_comes_off_again() {
    let mut book = read("x.xlsx", &workbook()).unwrap();
    let look = Look {
        bold: Some(true),
        fill: Some(0x00FF00),
        format: Some("0.0%".into()),
        ..Look::default()
    };
    let block = (1, 3, 5, 4);
    let before = book.restyle(0, block, &look);
    let saved = change(
        "x.xlsx",
        &workbook(),
        &op(Op::Look {
            sheet: "答疑".into(),
            block,
            look: look.clone(),
        }),
    )
    .unwrap();
    let after = read("x.xlsx", &saved).unwrap();
    for at in [(1, 3), (2, 3), (5, 4)] {
        let style = |book: &Book| book.styles[book.sheets[0].cells[&at].style].clone();
        assert_eq!(style(&after), style(&book), "{at:?}");
        assert!(style(&after).bold);
    }
    assert_eq!(text(&after.sheets[0], "D2"), "123450.0%");
    assert_eq!(text(&book.sheets[0], "D2"), "123450.0%");
    let back = change(
        "x.xlsx",
        &saved,
        &op(Op::Styles {
            sheet: "答疑".into(),
            cells: before,
        }),
    )
    .unwrap();
    let back = read("x.xlsx", &back).unwrap();
    assert_eq!(text(&back.sheets[0], "D2"), "1,234.50");
    // The same look twice adds nothing to the workbook.
    let again = change(
        "x.xlsx",
        &saved,
        &op(Op::Look {
            sheet: "答疑".into(),
            block,
            look,
        }),
    )
    .unwrap();
    assert_eq!(
        read("x.xlsx", &again).unwrap().styles.len(),
        after.styles.len()
    );
}

#[test]
fn a_column_takes_a_width_out_of_the_run_it_was_in() {
    let wide = |from, to| {
        op(Op::Width {
            sheet: "答疑".into(),
            from,
            to,
            width: 120.0,
        })
    };
    let one = change("x.xlsx", &workbook(), &wide(1, 3)).unwrap();
    let two = change(
        "x.xlsx",
        &one,
        &op(Op::Width {
            sheet: "答疑".into(),
            from: 2,
            to: 2,
            width: 40.0,
        }),
    )
    .unwrap();
    let sheet = &read("x.xlsx", &two).unwrap().sheets[0];
    let widths: Vec<f32> = (0..5).map(|c| sheet.width_of(c)).collect();
    assert_eq!(widths, [425.0, 120.0, 40.0, 120.0, 64.0]);
}

#[test]
fn rows_and_columns_go_in_and_out_of_a_csv() {
    let csv = |rows, at, count, insert| {
        let out = change("a.csv", b"a,b\nc,d\n", &shift(rows, at, count, insert)).unwrap();
        String::from_utf8(out).unwrap()
    };
    assert_eq!(csv(true, 1, 1, true), "a,b\n,\nc,d\n");
    assert_eq!(csv(true, 0, 1, false), "c,d\n");
    assert_eq!(csv(false, 1, 1, true), "a,,b\nc,,d\n");
    assert_eq!(csv(false, 0, 1, false), "b\nd\n");
}

#[test]
fn formulas_come_to_what_excel_says() {
    let mut book = read("x.xlsx", &workbook()).unwrap();
    let words = ["苹果", "香蕉", "苹果", "桃"];
    let mut edits = vec![];
    for (i, word) in words.iter().enumerate() {
        edits.push(edit(&format!("F{}", i + 1), word));
        edits.push(edit(&format!("G{}", i + 1), &format!("{}", (i + 1) * 10)));
    }
    let cases = [
        ("=SUM(G1:G4)/2^2", "25"),
        ("=-2^2", "4"),
        ("=1+2*3-4/2", "5"),
        ("=0.1+0.2", "0.3"),
        ("=AVERAGE(G:G)", "25"),
        ("=COUNTA(F1:G9)", "8"),
        ("=COUNTIF(F1:F4,\"苹*\")", "2"),
        ("=SUMIF(F1:F4,\"苹果\",G1:G4)", "40"),
        ("=SUMIFS(G1:G4,F1:F4,\"苹果\",G1:G4,\">10\")", "30"),
        ("=VLOOKUP(\"香蕉\",F1:G4,2,FALSE)", "20"),
        ("=INDEX(G1:G4,MATCH(\"桃\",F1:F4,0))", "40"),
        ("=XLOOKUP(\"没有\",F1:F4,G1:G4,\"无\")", "无"),
        ("=IF(G1>=10,\"够\",\"不够\")&LEN(F1)", "够2"),
        ("=IFERROR(G1/0,\"-\")", "-"),
        ("=G1/0", "#DIV/0!"),
        ("=ROUND(2.345,2)", "2.35"),
        ("=ROUND(-2.5,0)", "-3"),
        ("=ROUNDUP(1.01,1)", "1.1"),
        ("=MAX(G1:G4)-MIN(G1:G4)", "30"),
        ("=TEXT(1234.5,\"#,##0.00\")", "1,234.50"),
        ("=YEAR(DATE(2026,14,1))", "2027"),
        ("=MOD(-3,5)", "2"),
        ("=10%*G2", "2"),
        ("=SUM(G1,G2,\"3\")", "33"),
        ("=LEFT(\"苹果汁\",2)", "苹果"),
        ("=G1=10", "TRUE"),
        ("=SUMPRODUCT(G1:G2,G3:G4)", "1100"),
        // Not worked out here: shown as it was written.
        ("=OFFSET(G1,1,0)", "=OFFSET(G1,1,0)"),
        ("=SUM(G1:G4", "=SUM(G1:G4"),
    ];
    for (i, (formula, _)) in cases.iter().enumerate() {
        edits.push(edit(&format!("H{}", i + 1), formula));
    }
    book.apply(&edits);
    for (i, (formula, wanted)) in cases.iter().enumerate() {
        assert_eq!(
            text(&book.sheets[0], &format!("H{}", i + 1)),
            *wanted,
            "{formula}"
        );
    }
    // A circle keeps what it had, and a long chain does not run out of stack.
    let mut chain: Vec<Edit> = (2..=20_000)
        .map(|r| edit(&format!("J{r}"), &format!("=J{}+1", r - 1)))
        .collect();
    chain.push(edit("J1", "1"));
    chain.extend([edit("K1", "=K2"), edit("K2", "=K1")]);
    book.apply(&chain);
    assert_eq!(text(&book.sheets[0], "J20000"), "20000");
}

#[test]
fn references_follow_what_moves() {
    use super::formula::{filled, Move};
    let go = |formula: &str, rows, at, count, insert| {
        Move {
            rows,
            at,
            count,
            insert,
        }
        .formula(formula, "甲", "甲")
    };
    let cases = [
        ("A1+$B$5&\"A5\"", true, 2, 1, true, "A1+$B$6&\"A5\""),
        ("SUM(A1:A9)", true, 3, 2, false, "SUM(A1:A7)"),
        ("SUM(A3:A4)", true, 2, 2, false, "SUM(#REF!)"),
        (
            "乙!A5+甲!A5+'甲'!A5",
            true,
            0,
            1,
            true,
            "乙!A5+甲!A6+'甲'!A6",
        ),
        ("SUM(A:C)+SUM(2:4)", true, 1, 1, true, "SUM(A:C)+SUM(3:5)"),
        ("SUM(B:C)", false, 0, 1, true, "SUM(C:D)"),
        (
            "[1]甲!A5+Table1[A5]+LOG10(A5)+A5B",
            true,
            0,
            1,
            true,
            "[1]甲!A5+Table1[A5]+LOG10(A6)+A5B",
        ),
    ];
    for (formula, rows, at, count, insert, wanted) in cases {
        assert_eq!(go(formula, rows, at, count, insert), wanted, "{formula}");
    }
    assert_eq!(filled("A1+$A1+A$1+B2:C3", 1, 1), "B2+$A2+B$1+C3:D4");
    assert_eq!(filled("A1", -1, 0), "#REF!");
}

#[test]
fn columns_hidden_through_the_last_one_stay_hidden() {
    let original = workbook_as("", |xml| {
        xml.replace(
            "</cols>",
            "<col min=\"4\" max=\"16384\" hidden=\"1\" width=\"10\"/></cols>",
        )
    });
    let book = read("x.xlsx", &original).unwrap();
    let sheet = &book.sheets[0];
    assert!(sheet.hidden_cols.contains(&3) && sheet.hidden_cols.contains(&16_383));
    assert_eq!(
        sheet.width_of(1),
        64.0,
        "columns before the run keep the default"
    );
    assert_eq!(sheet.width_of(3), 0.0);
}

#[test]
fn an_array_formula_covers_every_cell_it_fills() {
    let original = workbook_as("", |xml| {
        xml.replace(
            "<c r=\"D3\"><f>SUM(D2:D2)</f><v>1234.5</v></c>",
            "<c r=\"D3\"><f t=\"array\" ref=\"D3:D4\">D2:D3*2</f><v>2469</v></c>",
        )
        .replace(
            "<c r=\"B4\"><f t=\"shared\" si=\"0\"/><v>0</v></c>",
            "<c r=\"B4\"><f t=\"shared\" si=\"0\"/><v>0</v></c><c r=\"D4\"><v>4938</v></c>",
        )
    });
    let book = read("x.xlsx", &original).unwrap();
    assert!(book.sheets[0].cells[&cell_ref("D4").unwrap()].locked);
    let error = write("x.xlsx", &original, &[edit("D4", "1")]).unwrap_err();
    assert!(error.contains("D4"), "{error}");
}

#[test]
fn a_cell_placed_by_position_stays_put_when_the_one_before_it_goes() {
    let original = workbook_as("", |xml| {
        xml.replace(
            "<c r=\"A2\" t=\"s\"><v>2</v></c><c r=\"B2\" s=\"2\"><v>45000</v></c>",
            "<c t=\"s\"><v>2</v></c><c s=\"2\"><v>45000</v></c>",
        )
    });
    let before = read("x.xlsx", &original).unwrap();
    let b2 = cell_ref("B2").unwrap();
    let saved = write("x.xlsx", &original, &[edit("A2", "")]).unwrap();
    let after = read("x.xlsx", &saved).unwrap();
    assert!(!after.sheets[0].cells.contains_key(&cell_ref("A2").unwrap()));
    assert_eq!(after.sheets[0].cells[&b2], before.sheets[0].cells[&b2]);
}

#[test]
fn text_one_shared_string_repeats_is_counted_cell_by_cell() {
    let long = "字".repeat(TEXT_LIMIT / 3 / 32);
    let cells: String = (1..=40)
        .map(|row| format!("<row r=\"{row}\"><c r=\"A{row}\" t=\"s\"><v>0</v></c></row>"))
        .collect();
    let original = stored(&[
        ("xl/workbook.xml", &format!("<workbook {NS}><sheets><sheet name=\"一\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>")),
        ("xl/_rels/workbook.xml.rels", "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/></Relationships>"),
        ("xl/sharedStrings.xml", &format!("<sst {NS}><si><t>{long}</t></si></sst>")),
        ("xl/worksheets/sheet1.xml", &format!("<worksheet {NS}><sheetData>{cells}</sheetData></worksheet>")),
    ]);
    let sheet = &read("x.xlsx", &original).unwrap().sheets[0];
    // Each cell holds the string twice, a sixteenth of the limit a time.
    assert!(sheet.cut);
    assert_eq!(sheet.cells.len(), 16);
}

#[test]
fn huge_shared_string_referenced_many_times_stops_at_text_limit_without_cloning() {
    // 10,000 cells all referencing a 256 KiB shared string: cloning every cell would copy
    // ~5 GiB, whereas checking the borrowed length and breaking stops after 2 cells.
    let huge = "a".repeat(TEXT_LIMIT / 4);
    let cells: String = (1..=10_000)
        .map(|row| format!("<row r=\"{row}\"><c r=\"A{row}\" t=\"s\"><v>0</v></c></row>"))
        .collect();
    let original = stored(&[
        ("xl/workbook.xml", &format!("<workbook {NS}><sheets><sheet name=\"一\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>")),
        ("xl/_rels/workbook.xml.rels", "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/></Relationships>"),
        ("xl/sharedStrings.xml", &format!("<sst {NS}><si><t>{huge}</t></si></sst>")),
        ("xl/worksheets/sheet1.xml", &format!("<worksheet {NS}><sheetData>{cells}</sheetData></worksheet>")),
    ]);
    let sheet = &read("x.xlsx", &original).unwrap().sheets[0];
    assert!(sheet.cut);
    assert_eq!(sheet.cells.len(), 2);

    // Even a single cell whose shared string exceeds TEXT_LIMIT cuts immediately without cloning.
    let over = "a".repeat(TEXT_LIMIT / 2 + 1);
    let over_book = stored(&[
        ("xl/workbook.xml", &format!("<workbook {NS}><sheets><sheet name=\"一\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>")),
        ("xl/_rels/workbook.xml.rels", "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/></Relationships>"),
        ("xl/sharedStrings.xml", &format!("<sst {NS}><si><t>{over}</t></si></sst>")),
        ("xl/worksheets/sheet1.xml", &format!("<worksheet {NS}><sheetData>{cells}</sheetData></worksheet>")),
    ]);
    let over_sheet = &read("x.xlsx", &over_book).unwrap().sheets[0];
    assert!(over_sheet.cut);
    assert!(over_sheet.cells.is_empty());
}

/// A deflated zip of `(name, raw bytes)` parts for bomb / budget tests.
fn deflated(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    use std::io::Write;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, raw) in parts {
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(raw).unwrap();
        let packed = enc.finish().unwrap();
        let offset = out.len() as u32;
        let crc = crc32fast::hash(raw);
        let head = |central: bool| {
            let mut h = Vec::new();
            h.extend_from_slice(
                &(if central { 0x0201_4b50u32 } else { 0x0403_4b50 }).to_le_bytes(),
            );
            if central {
                h.extend_from_slice(&20u16.to_le_bytes());
            }
            h.extend_from_slice(&20u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&8u16.to_le_bytes());
            h.extend_from_slice(&[0; 4]);
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            h.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&[0; 2]);
            if central {
                h.extend_from_slice(&[0; 10]);
                h.extend_from_slice(&offset.to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend(head(false));
        out.extend_from_slice(&packed);
        central.extend(head(true));
    }
    let start = out.len() as u32;
    let count = parts.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&[0; 2]);
    out
}

#[test]
fn zip_bombs_and_entry_floods_are_rejected_cleanly() {
    // 1. Entry count past ENTRY_LIMIT (4096) is rejected in Zip::open.
    let names: Vec<String> = (0..4097).map(|i| format!("p/{i}")).collect();
    let entries: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    let too_many = stored(&entries);
    assert!(Zip::open(&too_many).is_none());
    assert!(read("flood.xlsx", &too_many).is_err());

    // 2. Single part inflating past PART_LIMIT (64 MiB) is rejected.
    let book = format!("<workbook {NS}><sheets><sheet name=\"S1\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>");
    let rels = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/></Relationships>";
    let mut big_part = b"<worksheet><sheetData>".to_vec();
    big_part.resize(65 * 1024 * 1024, b' ');
    big_part.extend_from_slice(b"</sheetData></worksheet>");
    let single_bomb = deflated(&[
        ("xl/workbook.xml", book.as_bytes().to_vec()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes().to_vec()),
        ("xl/worksheets/sheet1.xml", big_part),
    ]);
    assert!(read("bomb.xlsx", &single_bomb).is_err());

    // 3. Multiple parts each under PART_LIMIT whose sum exceeds TOTAL_LIMIT (128 MiB) are rejected.
    let book3 = format!(
        "<workbook {NS}><sheets><sheet name=\"S1\" sheetId=\"1\" r:id=\"rId1\"/><sheet name=\"S2\" sheetId=\"2\" r:id=\"rId2\"/><sheet name=\"S3\" sheetId=\"3\" r:id=\"rId3\"/></sheets></workbook>"
    );
    let rels3 = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/><Relationship Id=\"rId2\" Type=\"x\" Target=\"worksheets/sheet2.xml\"/><Relationship Id=\"rId3\" Type=\"x\" Target=\"worksheets/sheet3.xml\"/></Relationships>";
    let mut fifty = b"<worksheet><sheetData>".to_vec();
    fifty.resize(50 * 1024 * 1024, b' ');
    fifty.extend_from_slice(b"</sheetData></worksheet>");
    let cumulative_bomb = deflated(&[
        ("xl/workbook.xml", book3.as_bytes().to_vec()),
        ("xl/_rels/workbook.xml.rels", rels3.as_bytes().to_vec()),
        ("xl/worksheets/sheet1.xml", fifty.clone()),
        ("xl/worksheets/sheet2.xml", fifty.clone()),
        ("xl/worksheets/sheet3.xml", fifty),
    ]);
    assert!(read("cumulative.xlsx", &cumulative_bomb).is_err());
}

#[test]
fn malformed_extreme_row_numbers_do_not_overflow_or_panic() {
    let malformed = workbook_as("", |xml| {
        xml.replace(
            "</sheetData>",
            "<row r=\"4294967295\"><c r=\"A1\"><v>99</v></c></row><row><c><v>100</v></c></row></sheetData>",
        )
    });
    let book = read("extreme.xlsx", &malformed).unwrap();
    let sheet = &book.sheets[0];
    assert!(sheet.rows <= MAX_ROW);
    assert_eq!(text(sheet, "A1"), "需确认问题");

    let saved = write("extreme.xlsx", &malformed, &[edit("A2", "安全")]).unwrap();
    let again = read("extreme.xlsx", &saved).unwrap();
    assert_eq!(text(&again.sheets[0], "A2"), "安全");
}

#[test]
fn text_formatted_cells_keep_long_digit_ids_without_precision_loss() {
    let book_xml = format!(
        "<workbook {NS}><sheets><sheet name=\"答疑\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"
    );
    let rels = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/></Relationships>";
    let styles = format!(
        "<styleSheet {NS}><fonts><font><sz val=\"11\"/></font></fonts><fills><fill><patternFill patternType=\"none\"/></fill></fills><borders><border/></borders><cellXfs><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/><xf numFmtId=\"49\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellXfs></styleSheet>"
    );
    let sheet = format!(
        "<worksheet {NS}><sheetData><row r=\"1\"><c r=\"A1\" s=\"1\" t=\"inlineStr\"><is><t>0</t></is></c></row><row r=\"2\" s=\"1\" customFormat=\"1\"/></sheetData></worksheet>"
    );
    let original = stored(&[
        ("xl/workbook.xml", &book_xml),
        ("xl/_rels/workbook.xml.rels", rels),
        ("xl/styles.xml", &styles),
        ("xl/worksheets/sheet1.xml", &sheet),
    ]);
    let id = "110101199001011234";
    let loaded = read("ids.xlsx", &original).unwrap();
    assert_eq!(loaded.display(id, 1), (id.to_owned(), false));

    let saved = write("ids.xlsx", &original, &[edit("A1", id), edit("B2", id)]).unwrap();
    let sheet_xml = Zip::open(&saved)
        .unwrap()
        .text("xl/worksheets/sheet1.xml")
        .unwrap();
    assert!(
        sheet_xml.contains(&format!(
            "<c r=\"A1\" s=\"1\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{id}</t></is></c>"
        )),
        "{sheet_xml}"
    );
    assert!(
        sheet_xml.contains(&format!(
            "<c r=\"B2\" s=\"1\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{id}</t></is></c>"
        )),
        "{sheet_xml}"
    );
    let back = read("ids.xlsx", &saved).unwrap();
    for at in ["A1", "B2"] {
        let cell = &back.sheets[0].cells[&cell_ref(at).unwrap()];
        assert_eq!(cell.text, id);
        assert_eq!(cell.input, id);
        assert!(!cell.number);
    }
}

#[test]
fn shared_slaves_and_array_formula_ranges_are_locked_on_read_and_write() {
    let book_xml = format!(
        "<workbook {NS}><sheets><sheet name=\"答疑\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"
    );
    let rels = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"worksheets/sheet1.xml\"/></Relationships>";
    let sheet = format!(
        "<worksheet {NS}><sheetData>\
         <row r=\"1\"><c r=\"A1\"><v>1</v></c><c r=\"B1\"><f t=\"array\" ref=\"B1:B5\">A1:A5*2</f><v>2</v></c></row>\
         <row r=\"2\"><c r=\"B2\"><v>4</v></c></row>\
         <row r=\"3\"><c r=\"C3\"><f t=\"shared\" si=\"0\"/><v>30</v></c></row>\
         <row r=\"4\"><c r=\"D4\"><f t=\"dataTable\"/><v>42</v></c></row>\
         </sheetData></worksheet>"
    );
    let original = stored(&[
        ("xl/workbook.xml", &book_xml),
        ("xl/_rels/workbook.xml.rels", rels),
        ("xl/worksheets/sheet1.xml", &sheet),
    ]);
    let book = read("formulas.xlsx", &original).unwrap();
    let s = &book.sheets[0];
    for at in ["B1", "B2", "B3", "B5", "C3", "D4"] {
        let (r, c) = cell_ref(at).unwrap();
        assert!(s.cells[&(r, c)].locked, "{at} should be locked");
        assert!(s.is_locked(r, c), "{at} is_locked should be true");
        let err = write("formulas.xlsx", &original, &[edit(at, "999")]).unwrap_err();
        assert!(err.contains(at), "{at}: {err}");
    }
    assert!(!s.cells[&cell_ref("A1").unwrap()].locked);
    assert!(write("formulas.xlsx", &original, &[edit("A1", "9")]).is_ok());
}

#[test]
fn csv_handles_mid_field_quotes_and_refuses_lossy_overwrite() {
    let book = read("q.csv", b"5\" screen,10\n").unwrap();
    assert_eq!(text(&book.sheets[0], "A1"), "5\" screen");
    assert_eq!(text(&book.sheets[0], "B1"), "10");

    // UTF-8 BOM followed by invalid UTF-8 byte decodes with replacement errors: readable, not writable.
    let broken = b"\xEF\xBB\xBFa,\xFF\n";
    assert!(read("broken.csv", broken).is_ok());
    assert!(write(
        "broken.csv",
        broken,
        &[Edit {
            sheet: String::new(),
            row: 0,
            col: 0,
            value: "b".into(),
        }]
    )
    .is_err());

    assert_eq!(escape("a\u{FFFE}b\u{FFFF}c"), "abc");
}

/// A workbook of these sheets, each its name (`Hidden` is one) and what its XML holds, with more
/// after the workbook's list of sheets and more parts.
fn sheets(all: &[(&str, &str)], rest: &str, more: &[(&str, &str)]) -> Vec<u8> {
    let (mut list, mut rels) = (String::new(), String::new());
    let mut parts = Vec::new();
    for (i, (name, inside)) in all.iter().enumerate() {
        let n = i + 1;
        let state = if *name == "Hidden" {
            " state=\"hidden\""
        } else {
            ""
        };
        list += &format!("<sheet name=\"{name}\" sheetId=\"{n}\"{state} r:id=\"rId{n}\"/>");
        rels +=
            &format!("<Relationship Id=\"rId{n}\" Type=\"x\" Target=\"worksheets/sheet{n}.xml\"/>");
        parts.push((
            format!("xl/worksheets/sheet{n}.xml"),
            format!("<worksheet {NS}>{inside}</worksheet>"),
        ));
    }
    let xf = |id: u32| format!("<xf numFmtId=\"{id}\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/>");
    parts.extend([
        (
            "xl/workbook.xml".into(),
            format!("<workbook {NS}><sheets>{list}</sheets>{rest}</workbook>"),
        ),
        (
            "xl/_rels/workbook.xml.rels".into(),
            format!("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{rels}</Relationships>"),
        ),
        // Style 1 is Text, 2 a date.
        (
            "xl/styles.xml".into(),
            format!("<styleSheet {NS}><fonts><font/></fonts><fills><fill/></fills><cellXfs>{}{}{}</cellXfs></styleSheet>", xf(0), xf(49), xf(14)),
        ),
    ]);
    parts.extend(more.iter().map(|(a, b)| (a.to_string(), b.to_string())));
    let parts: Vec<(&str, &str)> = parts.iter().map(|(a, b)| (&a[..], &b[..])).collect();
    stored(&parts)
}

/// Rows of cells given as `A1 t="str"` and what is inside.
fn data(cells: &[(&str, &str)]) -> String {
    let mut rows: BTreeMap<u32, String> = BTreeMap::new();
    for (head, inside) in cells {
        let (at, rest) = head.split_once(' ').unwrap_or((head, ""));
        let row = cell_ref(at).unwrap().0;
        *rows.entry(row).or_default() += &format!("<c r=\"{at}\" {rest}>{inside}</c>");
    }
    let rows: String = rows
        .iter()
        .map(|(r, cells)| format!("<row r=\"{}\">{cells}</row>", r + 1))
        .collect();
    format!("<sheetData>{rows}</sheetData>")
}

fn part(bytes: &[u8], name: &str) -> String {
    Zip::open(bytes).unwrap().text(name).unwrap()
}

/// What sheet `n` of the file has for a cell: its `t` and its value, `None` without one.
fn kept(bytes: &[u8], n: usize, at: &str) -> Option<(String, String)> {
    let text = part(bytes, &format!("xl/worksheets/sheet{n}.xml"));
    let doc = xml(&text).unwrap();
    let cell = doc
        .descendants()
        .find(|c| c.tag_name().name() == "c" && attr(*c, "r") == Some(at))?;
    let value = kid(cell, "v")?.text().unwrap_or_default().to_owned();
    Some((attr(cell, "t").unwrap_or("n").to_owned(), value))
}

fn typed(sheet: &str, at: &str, value: &str) -> Change {
    let mut edit = edit(at, value);
    edit.sheet = sheet.into();
    Change::Cell(edit)
}

fn moving(sheet: &str, rows: bool, at: u32, count: u32, insert: bool) -> [Change; 1] {
    let sheet = sheet.to_owned();
    op(if insert {
        Op::Insert {
            sheet,
            rows,
            at,
            count,
        }
    } else {
        Op::Remove {
            sheet,
            rows,
            at,
            count,
        }
    })
}

#[test]
fn a_formula_nested_deep_or_long_does_not_run_out_of_stack() {
    let run = || {
        let deep =
            |open: &str, close: &str, n: usize| format!("={}1{}", open.repeat(n), close.repeat(n));
        let long = [
            deep("+", "", 8_000),
            deep("-", "", 8_000),
            deep("", "+1", 4_000),
            deep("", "%", 8_000),
            deep("(", ")", 4_000),
            deep("ABS(", ")", 1_600),
            deep("1^-", "", 2_000),
            // As deep as is still worked out, with a long run at the bottom.
            format!(
                "={}1{}{}",
                "ABS(".repeat(60),
                "+1".repeat(150),
                ")".repeat(60)
            ),
        ];
        let mut book = read("x.xlsx", &sheets(&[("S", "<sheetData/>")], "", &[])).unwrap();
        let edits = long.iter().enumerate().map(|(i, formula)| {
            let mut edit = edit(&format!("A{}", i + 1), formula);
            edit.sheet = "S".into();
            edit
        });
        book.apply(&edits.collect::<Vec<_>>());
        for (i, formula) in long.iter().enumerate() {
            let wanted = if i == 7 { "151" } else { formula };
            let shown = text(&book.sheets[0], &format!("A{}", i + 1));
            assert!(shown == wanted, "{i}: {}", &shown[..shown.len().min(40)]);
        }
    };
    let thread = std::thread::Builder::new().stack_size(2 << 20);
    thread.spawn(run).unwrap().join().unwrap();
}

#[test]
fn a_result_is_excels_or_there_is_none() {
    let given = [
        ("A1", "<v>123456789012</v>"),
        ("A2 s=\"2\"", "<v>45292</v>"),
        ("A3 s=\"2\"", "<v>45323</v>"),
        ("A4 s=\"1\"", ""),
        ("A5 t=\"str\"", "<v>x</v>"),
        ("A6 t=\"b\"", "<v>1</v>"),
        ("A7", "<v>6</v>"),
        ("A8 t=\"str\"", "<v>TBD</v>"),
        ("B4", "<v>1</v>"),
        ("B5", "<v>2</v>"),
        ("B6 t=\"str\"", "<v>1月</v>"),
        ("B7 t=\"str\"", "<v>2月</v>"),
        ("B8 t=\"str\"", "<v>13/1</v>"),
        ("B9 t=\"str\"", "<v>$1.10</v>"),
        ("B10 t=\"str\"", "<v>0:00 AM</v>"),
    ];
    // `None`: this module cannot be sure, so the file says nothing.
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("A1&amp;\"\"", Some(("str", "123456789012"))),
        ("LEFT(A1,8)", Some(("str", "12345678"))),
        ("LEN(A1)", Some(("n", "12"))),
        ("ROUND(20241231235959,0)", Some(("n", "20241231235959"))),
        ("ROUND(1234567890123.45,2)", Some(("n", "1234567890123.45"))),
        ("ROUND(1.005,2)", Some(("n", "1.01"))),
        ("INT(1/3*3)", Some(("n", "1"))),
        ("1/3*3=1", Some(("b", "1"))),
        ("COUNTIF(A2:A3,\"&gt;=2024-01-01\")", None),
        // Whether or not Excel takes them for dates.
        ("COUNTIF(B6:B7,\"1月\")", Some(("n", "1"))),
        ("COUNTIF(B5:B6,\"1月\")", None),
        ("COUNTIF(B7:B8,\"1/13\")", None),
        ("COUNTIF(B9,\"$1.1\")", None),
        ("COUNTIF(B10,\"12:00 AM\")", None),
        ("\"2024-01-15\"+1", None),
        ("\"$5\"+1", None),
        ("\"abc\"+1", Some(("e", "#VALUE!"))),
        ("MONTH(D9)", Some(("n", "1"))),
        ("YEAR(D9)", Some(("n", "1900"))),
        ("DAY(D9)", Some(("n", "0"))),
        ("DAY(59)", Some(("n", "28"))),
        ("MONTH(60)", Some(("n", "2"))),
        ("DAY(61)", Some(("n", "1"))),
        ("DATE(1900,1,100)", Some(("n", "100"))),
        ("DATE(1900,1,1)", Some(("n", "1"))),
        ("DATE(1900,2,30)", Some(("n", "61"))),
        ("DATE(1900,0,1)", Some(("e", "#NUM!"))),
        ("TEXT(A8,\"yyyy-mm-dd\")", Some(("str", "TBD"))),
        ("TEXT(A2,\"yyyy-mm-dd\")", Some(("str", "2024-01-01"))),
        ("TEXT(59,\"yyyy-mm-dd\")", Some(("str", "1900-02-28"))),
        ("TEXT(0.75,\"d h:mm\")", Some(("str", "0 18:00"))),
        ("AND(A5:A6)", Some(("b", "1"))),
        ("OR(A5:A6)", Some(("b", "1"))),
        ("VLOOKUP(D9,A4:B5,2,FALSE)", Some(("e", "#N/A"))),
        ("\"#\"&amp;A7", Some(("str", "#6"))),
        ("\"TR\"&amp;\"UE\"", Some(("str", "TRUE"))),
        ("A7=6", Some(("b", "1"))),
        ("REPT(\"a\",3)", None),
        ("SUM(REPT(\"a\",3),1)", None),
        ("1234567890123456789", None),
        ("A10", Some(("n", "0"))),
    ];
    let mut cells = given.to_vec();
    let formulas: Vec<(String, String)> = cases
        .iter()
        .enumerate()
        .map(|(i, (formula, _))| (format!("F{}", i + 1), format!("<f>{formula}</f><v>7</v>")))
        .collect();
    cells.extend(formulas.iter().map(|(at, f)| (&at[..], &f[..])));
    // Each reads every cell typed over, so that all are worked out again.
    let book = sheets(&[("S", &data(&cells))], "", &[]);
    for (i, (formula, wanted)) in cases.iter().enumerate() {
        let at = format!("F{}", i + 1);
        let formula = formula.replace("&amp;", "&").replace("&gt;", ">");
        let saved = change("x.xlsx", &book, &[typed("S", &at, &format!("={formula}"))]).unwrap();
        let wanted = wanted.map(|(kind, value)| (kind.to_owned(), value.to_owned()));
        assert_eq!(kept(&saved, 1, &at), wanted, "{formula}");
        // The rest reads nothing of it, and keeps what Excel said.
        let other = format!("F{}", (i + 1) % cases.len() + 1);
        assert_eq!(kept(&saved, 1, &other), Some(("n".into(), "7".into())));
    }
    // A Mac workbook counts its dates another way.
    let old = Zip::open(&book).unwrap().rewrite(&[(
        "xl/workbook.xml".into(),
        Some(
            part(&book, "xl/workbook.xml")
                .replace("<sheets>", "<workbookPr date1904=\"1\"/><sheets>")
                .into_bytes(),
        ),
    )]);
    let saved = typed("S", "F1", "=TEXT(A2,\"yyyy\")");
    let saved = change("x.xlsx", &old, &[saved]).unwrap();
    assert_eq!(kept(&saved, 1, "F1"), None);
}

#[test]
fn only_what_a_change_reaches_is_worked_out_again() {
    let first = data(&[
        ("A1", "<v>45000</v>"),
        ("B1", "<f>EOMONTH(A1,0)</f><v>45016</v>"),
        ("C1", "<f>B1-A1</f><v>16</v>"),
        ("D1", "<f>Hidden!A1+A1</f><v>135000</v>"),
        ("E1", "<f>Total*2</f><v>90000</v>"),
        ("F1", "<f>TODAY()-A9</f><v>5</v>"),
        ("G1", "<f>F1+A1</f><v>45005</v>"),
        ("H1", "<f>INDIRECT(\"A1\")</f><v>45000</v>"),
        ("I1 t=\"str\"", "<f>A9&amp;\"!\"</f><v>Excel's</v>"),
        ("J1", "<f>SUM(Sales[Sum])</f><v>45000</v>"),
        ("K1", "<f>EOMONTH(A9,0)</f><v>31</v>"),
        ("L1", "<f>K1+1</f><v>32</v>"),
        ("M1", "<f>SUM(C1:D1)</f><v>135016</v>"),
        ("N1", "<f t=\"array\" ref=\"N1:N2\">A1:A2*2</f><v>90000</v>"),
        ("N2", "<v>0</v>"),
        ("O1", "<f>N2+1</f><v>1</v>"),
    ]);
    let hidden = data(&[("A1", "<f>S!A1*2</f><v>90000</v>")]);
    let table = format!("<table {NS} id=\"1\" name=\"Sales\" displayName=\"Sales\" ref=\"A1:A2\" headerRowCount=\"0\"/>");
    let book = sheets(
        &[("S", &first), ("Hidden", &hidden)],
        "<definedNames><definedName name=\"Total\">S!$A$1</definedName></definedNames>",
        &[
            ("xl/tables/table1.xml", &table),
            ("xl/worksheets/_rels/sheet1.xml.rels", "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target=\"../tables/table1.xml\"/></Relationships>"),
        ],
    );
    let number = |bytes: &[u8], n, at: &str| kept(bytes, n, at).map(|(_, value)| value);
    let mut saved = change("x.xlsx", &book, &[typed("S", "A1", "45001")]).unwrap();
    for again in [false, true] {
        assert_eq!(number(&saved, 2, "A1").as_deref(), Some("90002"));
        assert_eq!(number(&saved, 1, "D1").as_deref(), Some("135003"));
        // What this module does not work out has no result now, nor has anything it feeds.
        for at in ["B1", "C1", "E1", "G1", "H1", "J1", "M1", "N1", "N2", "O1"] {
            assert_eq!(number(&saved, 1, at), None, "{at}");
        }
        for (at, value) in [("F1", "5"), ("I1", "Excel's"), ("K1", "31"), ("L1", "32")] {
            assert_eq!(number(&saved, 1, at).as_deref(), Some(value), "{at}");
        }
        assert_eq!(number(&saved, 1, "A1").as_deref(), Some("45001"));
        if !again {
            // The next save still knows.
            saved = change("x.xlsx", &saved, &[typed("S", "P1", "=C1")]).unwrap();
        }
    }
    assert_eq!(number(&saved, 1, "P1"), None);
    assert_eq!(
        text(&read("x.xlsx", &saved).unwrap().sheets[0], "C1"),
        "=B1-A1"
    );
    let saved = change("x.xlsx", &saved, &[typed("S", "B1", "45016")]).unwrap();
    assert_eq!(number(&saved, 1, "C1").as_deref(), Some("15"));

    // Of a workbook read in part nothing is worked out, and what a change reaches says nothing.
    let cells = data(&[
        ("A1", "<v>1</v>"),
        ("B1", "<f>A1+1</f><v>2</v>"),
        ("C1", "<f>A9+1</f><v>1</v>"),
    ]);
    let lost = sheets(&[("S", &cells), ("Hidden", "")], "", &[]);
    let lost = Zip::open(&lost)
        .unwrap()
        .rewrite(&[("xl/worksheets/sheet2.xml".into(), None)]);
    let saved = change("x.xlsx", &lost, &[typed("S", "A1", "5")]).unwrap();
    assert_eq!(number(&saved, 1, "B1"), None);
    assert_eq!(number(&saved, 1, "C1").as_deref(), Some("1"));
    let two = [
        ("A1 t=\"str\"", "<f>\"a\"&amp;1</f>"),
        ("A2 t=\"inlineStr\"", "<is><t>a long text</t></is>"),
    ];
    let two = sheets(&[("S", &data(&two))], "", &[]);
    let shown = |limit| {
        let book = excel_with_options(&two, None, limit, true).unwrap();
        text(&book.sheets[0], "A1")
    };
    assert_eq!((shown(1_000), shown(12)), ("a1".into(), "=\"a\"&1".into()));
}

#[test]
fn a_file_too_large_to_work_out_keeps_no_total_that_may_be_old() {
    let totals = |n: u32| {
        let rows: String = (1..=n)
            .map(|r| {
                format!("<row r=\"{r}\"><c r=\"A{r}\"><v>1</v></c><c r=\"B{r}\"><f>SUM(A$1:A{r})</f><v>{r}</v></c></row>")
            })
            .collect();
        let book = sheets(&[("S", &format!("<sheetData>{rows}</sheetData>"))], "", &[]);
        let saved = change("x.xlsx", &book, &[typed("S", "A1", "2")]).unwrap();
        let text = part(&saved, "xl/worksheets/sheet1.xml");
        let doc = xml(&text).unwrap();
        let values: Vec<Option<String>> = doc
            .descendants()
            .filter(|c| kid(*c, "f").is_some())
            .map(|c| Some(kid(c, "v")?.text()?.to_owned()))
            .collect();
        values
    };
    let new = |n: u32| -> Vec<_> { (1..=n).map(|n| Some((n + 1).to_string())).collect() };
    assert_eq!(totals(5_000), new(5_000));
    // Too many to work out: those come to by then are new, and no old one is left.
    let (some, all) = (totals(25_000), new(25_000));
    let kept = some.iter().flatten().count();
    assert!((5_000..25_000).contains(&kept), "{kept}");
    for (one, new) in some.iter().zip(&all) {
        assert!(one.is_none() || one == new, "{one:?} for {new:?}");
    }
}

#[test]
fn a_small_file_does_not_take_much_memory() {
    // A name for many cells, used many times: noted once each, not once for each pair.
    let name = vec!["S!$A$1"; 1_000].join(",");
    let names =
        format!("<definedNames><definedName name=\"X\">{name}</definedName></definedNames>");
    let formula = format!("<f>{}</f><v>1</v>", vec!["X"; 4_000].join("+"));
    let cells = [("A1", "<v>1</v>"), ("B1", &formula[..])];
    let book = sheets(&[("S", &data(&cells))], &names, &[]);
    assert_eq!(formula::notes(&read("x.xlsx", &book).unwrap()), Some(5_000));
    let saved = change("x.xlsx", &book, &[typed("S", "A1", "2")]).unwrap();
    assert_eq!(kept(&saved, 1, "B1"), None);

    // Tall arrays side by side: what is passed over between their cells counts as well.
    let rows: String = (1..=1_400)
        .map(|r| {
            let cells: String = (0..8)
                .map(|c| {
                    let c = column_name(c);
                    format!(
                        "<c r=\"{c}{r}\"><f t=\"array\" ref=\"{c}{r}:{c}1400\">1</f><v>1</v></c>"
                    )
                })
                .collect();
            format!("<row r=\"{r}\">{cells}</row>")
        })
        .collect();
    let arrays = sheets(&[("S", &format!("<sheetData>{rows}</sheetData>"))], "", &[]);
    assert_eq!(formula::notes(&read("x.xlsx", &arrays).unwrap()), None);

    // One long text copied by many formulas is held to what a book may hold.
    let long = format!("<v>{}</v>", "汉".repeat(10_000));
    let copies: Vec<String> = (1..=100).map(|r| format!("B{r}")).collect();
    let mut cells = vec![("A1 t=\"str\"", &long[..])];
    cells.extend(copies.iter().map(|at| (&at[..], "<f>A$1</f>")));
    let book = sheets(&[("S", &data(&cells))], "", &[]);
    let held = |book: &Book| -> usize { book.sheets[0].cells.values().map(|c| c.text.len()).sum() };
    let seen = read("x.xlsx", &book).unwrap();
    assert!((TEXT_LIMIT / 2..=TEXT_LIMIT).contains(&held(&seen)));
    let typed = typed("S", "A1", &"字".repeat(10_000));
    let saved = change("x.xlsx", &book, &[typed]).unwrap();
    let text = part(&saved, "xl/worksheets/sheet1.xml");
    assert!(
        (20 * 30_000..=TEXT_LIMIT).contains(&text.len()),
        "{}",
        text.len()
    );
}

#[test]
fn ordinary_reports_keep_their_totals() {
    let words = |at: String, text: &str| (format!("{at} t=\"str\""), format!("<v>{text}</v>"));
    let number = |at: String, n: u32| (at, format!("<v>{n}</v>"));
    let sum = |at: String, formula: String| (at, format!("<f>{formula}</f><v>0</v>"));
    let write = |cells: &[(String, String)]| {
        let cells: Vec<(&str, &str)> = cells.iter().map(|(a, b)| (&a[..], &b[..])).collect();
        data(&cells)
    };
    let month = |c: u32| format!("{}月", c + 1);
    let mut rows = Vec::new();
    for r in 1..=6_000 {
        rows.push(words(format!("A{r}"), &format!("P{}", r % 10)));
        rows.push(words(format!("B{r}"), &month(r / 10 % 12)));
        rows.push(number(format!("C{r}"), 2));
        rows.push(sum(format!("D{r}"), format!("COUNTIF(A:A,A{r})")));
        let twice = format!("<f>C{r}*2</f><v>4</v>");
        rows.push((format!("E{r}"), twice));
        let running = format!("<f>SUM(E$1:E{r})</f><v>{}</v>", 4 * r);
        rows.push((format!("F{r}"), running));
        rows.push(sum(
            format!("G{r}"),
            format!("VLOOKUP(A{r},R!A:N,14,FALSE)"),
        ));
    }
    let mut report = Vec::new();
    for c in 0..12 {
        report.push(words(format!("{}1", column_name(c + 1)), &month(c)));
    }
    for r in 2..=11 {
        report.push(words(format!("A{r}"), &format!("P{}", r - 2)));
        for c in 0..12 {
            let at = column_name(c + 1);
            let formula = format!("SUMIFS(D!C:C,D!A:A,$A{r},D!B:B,{at}$1)");
            report.push(sum(format!("{at}{r}"), formula));
        }
        report.push(sum(format!("N{r}"), format!("SUM(B{r}:M{r})/O1")));
    }
    // Reads what the formula reading it reads as well.
    report.push(sum("O1".into(), "SUM(B2:B11)-SUM(B2:B11)+1".into()));
    let book = sheets(&[("D", &write(&rows)), ("R", &write(&report))], "", &[]);
    let saved = change(
        "x.xlsx",
        &book,
        &[typed("D", "A10", "P0"), typed("D", "C10", "7")],
    )
    .unwrap();
    let is = |n, at: &str, value: &str| {
        assert_eq!(
            kept(&saved, n, at),
            Some(("n".into(), value.into())),
            "{at}"
        );
    };
    // Row 10 is the first of `P0`, in the second month.
    is(2, "C2", "105");
    is(2, "M11", "100");
    is(2, "N2", "1205");
    is(1, "E10", "14");
    is(1, "F6000", "24010");
    is(1, "G10", "1205");
    for n in [1, 2] {
        let text = part(&saved, &format!("xl/worksheets/sheet{n}.xml"));
        for bad in ["</f></c>", "<v>0</v>"] {
            let at = text.find(bad);
            assert_eq!(at.map(|at| &text[at.saturating_sub(90)..at]), None);
        }
    }
}

#[test]
fn rows_taken_out_elsewhere_leave_what_excel_worked_out() {
    let cells = data(&[
        ("A1", "<v>1</v>"),
        ("A2", "<v>2</v>"),
        ("A3", "<v>3</v>"),
        ("B1", "<f>SUM(A1:A3)</f><v>6</v>"),
        ("C1", "<f>EOMONTH(A1,0)</f><v>31</v>"),
        ("D1", "<f>STDEV(A1:A3)</f><v>1</v>"),
        ("E1", "<f>MAX(All)</f><v>3</v>"),
        ("F1", "<f>B1+D1</f><v>7</v>"),
        ("A9", "<v>9</v>"),
    ]);
    // The first of these does not move with the rows below it, the ones sharing its formula do.
    let other = data(&[
        (
            "A1",
            "<f t=\"shared\" ref=\"A1:A3\" si=\"0\">S!A1*2</f><v>2</v>",
        ),
        ("A2", "<f t=\"shared\" si=\"0\"/><v>4</v>"),
        ("A3", "<f t=\"shared\" si=\"0\"/><v>6</v>"),
    ]);
    let names = "<definedNames><definedName name=\"All\">S!$A$1:$A$3</definedName></definedNames>";
    let book = sheets(&[("S", &cells), ("T", &other)], names, &[]);
    let values = |bytes: &[u8]| {
        ["B1", "C1", "D1", "E1", "F1"].map(|at| kept(bytes, 1, at).map(|(_, value)| value))
    };
    let far = change("x.xlsx", &book, &moving("S", true, 8, 1, false)).unwrap();
    assert_eq!(values(&far), values(&book));
    // Through the block they read, one is worked out and what cannot be says nothing.
    let near = change("x.xlsx", &book, &moving("S", true, 1, 1, false)).unwrap();
    let some = |value: &str| Some(value.to_owned());
    assert_eq!(values(&near), [some("4"), some("31"), None, None, None]);
    let more = change("x.xlsx", &book, &moving("S", true, 1, 2, true)).unwrap();
    let doc = read("x.xlsx", &more).unwrap();
    let follows: Vec<_> = (0..3).map(|r| &doc.sheets[1].cells[&(r, 0)]).collect();
    assert_eq!(
        follows.iter().map(|c| &c.input[..]).collect::<Vec<_>>(),
        ["=S!A1*2", "=S!A4*2", "=S!A5*2"]
    );
    assert_eq!(kept(&more, 2, "A3"), Some(("n".into(), "6".into())));
}

#[test]
fn rules_and_page_breaks_follow_the_rows_and_what_cannot_is_refused() {
    let rules = "<conditionalFormatting sqref=\"A2:C10\"><cfRule type=\"expression\" priority=\"1\"><formula>A2&gt;$B2+$D$2</formula></cfRule></conditionalFormatting><conditionalFormatting sqref=\"E2:E10 F5:F9\"><cfRule type=\"expression\" priority=\"2\"><formula>$B$20&gt;5</formula></cfRule></conditionalFormatting><dataValidations count=\"1\"><dataValidation type=\"custom\" sqref=\"C2:C10\"><formula1>$B2&gt;0</formula1></dataValidation></dataValidations><rowBreaks count=\"3\" manualBreakCount=\"2\"><brk id=\"1\" max=\"16383\" man=\"1\"/><brk id=\"5\" max=\"16383\" man=\"1\"/><brk id=\"7\" max=\"16383\"/></rowBreaks><colBreaks count=\"1\" manualBreakCount=\"1\"><brk id=\"4\" man=\"1\"/></colBreaks>";
    let sheet = |rules: &str| format!("{}{rules}", data(&[("A1", "<v>1</v>"), ("A9", "<v>1</v>")]));
    let book = sheets(&[("S", &sheet(rules))], "", &[]);
    let after = |rows, at, insert| {
        let saved = change("x.xlsx", &book, &moving("S", rows, at, 1, insert)).unwrap();
        part(&saved, "xl/worksheets/sheet1.xml")
    };
    let has = |text: &str, all: &[&str]| {
        for one in all {
            assert!(text.contains(one), "{one} in {text}");
        }
    };
    has(
        &after(true, 1, false),
        &[
            "sqref=\"A2:C9\"",
            // `$D$2` itself is gone; what is relative to the block's corner is not.
            "<formula>A2&gt;$B2+#REF!</formula>",
            "<formula>$B$19&gt;5</formula>",
            "<formula1>$B2&gt;0</formula1>",
            "<rowBreaks count=\"2\" manualBreakCount=\"1\"><brk id=\"4\" max=\"16383\" man=\"1\"/><brk id=\"6\"",
        ],
    );
    has(
        &after(false, 0, false),
        &[
            "<formula>A2&gt;$A2+$C$2</formula>",
            "<brk id=\"3\" man=\"1\"/>",
        ],
    );
    has(
        &after(true, 5, true),
        &[
            "<brk id=\"1\"",
            "<brk id=\"6\"",
            "<brk id=\"8\"",
            "sqref=\"A2:C11\"",
        ],
    );

    let refused = |book: &[u8], op: &[Change]| {
        let why = change("x.xlsx", book, op).unwrap_err();
        assert!(why.starts_with("批注、透视表、表单控件"), "{why}");
    };
    // Which corner a formula is written for matters here, and is not sure.
    let two = "<conditionalFormatting sqref=\"C2 A5:A9\"><cfRule type=\"expression\" priority=\"1\"><formula>B2&gt;5</formula></cfRule></conditionalFormatting>";
    let two = sheets(&[("S", &sheet(two))], "", &[]);
    refused(&two, &moving("S", true, 1, 1, false));
    // The corner alone loses the row above it, or the one it looks ahead to; the rest have theirs.
    for rule in [
        "<conditionalFormatting sqref=\"A2:A10\"><cfRule type=\"expression\" priority=\"1\"><formula>A1&lt;&gt;A2</formula></cfRule></conditionalFormatting>",
        "<dataValidations count=\"1\"><dataValidation type=\"custom\" sqref=\"A2:A10\"><formula1>A2&gt;A1</formula1></dataValidation></dataValidations>",
    ] {
        let above = sheets(&[("S", &sheet(rule))], "", &[]);
        refused(&above, &moving("S", true, 1, 1, false));
        let saved = change("x.xlsx", &above, &moving("S", true, 4, 1, false)).unwrap();
        let text = part(&saved, "xl/worksheets/sheet1.xml");
        has(&text, &["sqref=\"A2:A9\"", "A1"]);
        assert!(!text.contains("#REF!"), "{text}");
    }
    let ahead = "<conditionalFormatting sqref=\"A2:A10\"><cfRule type=\"expression\" priority=\"1\"><formula>A2&gt;A5</formula></cfRule></conditionalFormatting>";
    let ahead = sheets(&[("S", &sheet(ahead))], "", &[]);
    refused(&ahead, &moving("S", true, 4, 1, false));
    // A rule whose cells all go loses nothing.
    let gone = "<conditionalFormatting sqref=\"A5:B5\"><cfRule type=\"expression\" priority=\"1\"><formula>A5&gt;A4</formula></cfRule></conditionalFormatting>";
    let gone = sheets(&[("S", &sheet(gone))], "", &[]);
    let saved = change("x.xlsx", &gone, &moving("S", true, 4, 1, false)).unwrap();
    assert!(!part(&saved, "xl/worksheets/sheet1.xml").contains("conditionalFormatting"));
    // A pivot table and a check box on other sheets read this one.
    let source = format!("<pivotCacheDefinition {NS}><cacheSource type=\"worksheet\"><worksheetSource ref=\"A1:B8\" sheet=\"S\"/></cacheSource></pivotCacheDefinition>");
    let control = format!("<formControlPr {NS} objectType=\"CheckBox\" fmlaLink=\"S!$B$8\"/>");
    for (name, text) in [
        ("xl/pivotCache/pivotCacheDefinition1.xml", &source),
        ("xl/ctrlProps/ctrlProp1.xml", &control),
    ] {
        let more = [(name, &text[..])];
        let book = sheets(&[("S", &sheet("")), ("T", &sheet(""))], "", &more);
        refused(&book, &moving("S", true, 1, 1, true));
        change("x.xlsx", &book, &moving("S", true, 8, 1, true)).unwrap();
        change("x.xlsx", &book, &moving("T", true, 1, 1, true)).unwrap();
    }
}

#[test]
fn a_link_to_a_web_page_about_comments_is_no_comment() {
    let cells = data(&[("A2", "<v>1</v>")]);
    let sheet = format!("{cells}<hyperlinks><hyperlink ref=\"A2\" r:id=\"rId1\"/></hyperlinks>");
    let book = |target: &str| {
        let rels = format!("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"x\" Target={target}/></Relationships>");
        let more = [("xl/worksheets/_rels/sheet1.xml.rels", &rels[..])];
        sheets(&[("S", &sheet)], "", &more)
    };
    let row = moving("S", true, 0, 1, true);
    let web = book("\"https://example.com/r/excel/comments/1\" TargetMode=\"External\"");
    let saved = change("x.xlsx", &web, &row).unwrap();
    let text = part(&saved, "xl/worksheets/sheet1.xml");
    assert!(text.contains("<hyperlink ref=\"A3\""), "{text}");
    let own = book("\"../comments1.xml\"");
    assert!(change("x.xlsx", &own, &row).is_err());
}

#[test]
fn a_column_keeps_its_style_through_a_width_and_gives_it_to_new_cells() {
    let cells = format!(
        "<cols><col min=\"1\" max=\"3\" width=\"9\" style=\"1\" outlineLevel=\"1\"/></cols>{}",
        data(&[("A1 s=\"1\"", "<v>1</v>")])
    );
    let book = sheets(&[("S", &cells)], "", &[]);
    let wide = Op::Width {
        sheet: "S".into(),
        from: 1,
        to: 4,
        width: 120.0,
    };
    let saved = change("x.xlsx", &book, &op(wide)).unwrap();
    let text = part(&saved, "xl/worksheets/sheet1.xml");
    assert!(
        text.contains("<col min=\"1\" max=\"1\" width=\"9\" style=\"1\" outlineLevel=\"1\"/><col min=\"2\" max=\"3\" style=\"1\" outlineLevel=\"1\" width=\"16.43\" customWidth=\"1\"/><col min=\"4\" max=\"5\" width=\"16.43\" customWidth=\"1\"/>"),
        "{text}"
    );

    let bold = Op::Look {
        sheet: "S".into(),
        block: (4, 1, 4, 1),
        look: Look {
            bold: Some(true),
            ..Look::default()
        },
    };
    let id = "110101199003071234";
    let changes = [
        Change::Op(bold.clone()),
        typed("S", "B5", id),
        typed("S", "C7", id),
    ];
    let saved = change("x.xlsx", &book, &changes).unwrap();
    let mut here = read("x.xlsx", &book).unwrap();
    here.restyle(
        0,
        (4, 1, 4, 1),
        &Look {
            bold: Some(true),
            ..Look::default()
        },
    );
    here.apply(
        &[typed("S", "B5", id), typed("S", "C7", id)].map(|change| match change {
            Change::Cell(edit) => edit,
            Change::Op(_) => unreachable!(),
        }),
    );
    let saved = read("x.xlsx", &saved).unwrap();
    for book in [&saved, &here] {
        for at in [(4, 1), (6, 2)] {
            let cell = &book.sheets[0].cells[&at];
            assert_eq!(cell.text, id);
            assert_eq!(book.styles[cell.style].format, "@");
            assert_eq!(book.styles[cell.style].bold, at == (4, 1));
        }
    }
}

#[test]
fn a_small_file_does_not_take_long() {
    let start = std::time::Instant::now();
    let mut cells = vec![
        ("A1".to_owned(), "<v>1</v>".to_owned()),
        ("A1048576 s=\"1\"".to_owned(), String::new()),
        ("C1".to_owned(), "<v>12345678</v>".to_owned()),
        (
            "D1 t=\"str\"".to_owned(),
            format!("<v>{}</v>", "a".repeat(2_000)),
        ),
    ];
    for i in 1..=1_000 {
        cells.push((
            format!("B{i}"),
            "<f>SUMIF(A:A,\"&gt;0\",A:A)</f><v>1</v>".to_owned(),
        ));
    }
    for i in 2..=16 {
        cells.push((format!("C{i}"), format!("<f>C{0}&amp;C{0}</f>", i - 1)));
    }
    // A long criterion is made ready once.
    for i in 1..=1_000 {
        cells.push((format!("F{i} t=\"str\""), "<v>字</v>".to_owned()));
        let long = "汉".repeat(255);
        cells.push((
            format!("G{i}"),
            format!("<f>COUNTIF(E1:F1000,\"{long}\")+A1*0+1</f><v>7</v>"),
        ));
    }
    let stars = format!("MATCH(\"{}b\",D1:D1,0)", "*a".repeat(8));
    cells.push(("E1".into(), format!("<f>{stars}+A1*0</f><v>1</v>")));
    let cells: Vec<(&str, &str)> = cells.iter().map(|(a, b)| (&a[..], &b[..])).collect();
    let book = sheets(&[("S", &data(&cells))], "", &[]);
    let saved = change("x.xlsx", &book, &[typed("S", "A1", "5")]).unwrap();
    assert_eq!(kept(&saved, 1, "B1000"), Some(("n".into(), "5".into())));
    assert_eq!(kept(&saved, 1, "G1000"), Some(("n".into(), "1".into())));
    assert_eq!(kept(&saved, 1, "E1"), Some(("e".into(), "#N/A".into())));
    // The most a cell holds is 32,767 characters.
    assert_eq!(kept(&saved, 1, "C12").map(|v| v.1.len()), Some(16_384));
    assert_eq!(kept(&saved, 1, "C13"), None);
    let took = start.elapsed();
    assert!(took.as_secs() < 20, "{took:?}");

    let look = Op::Look {
        sheet: "S".into(),
        block: (0, 0, 0, 0),
        look: Look::default(),
    };
    let many = vec![Change::Op(look); 51];
    let why = change("x.xlsx", &book, &many).unwrap_err();
    assert_eq!(why, "一次最多批量操作 50 项");
    // A row of styles many times over is more than a sheet holds.
    let row: String = (0..200)
        .map(|c| format!("<c r=\"{}1\" s=\"1\"/>", column_name(c)))
        .collect();
    let wide = format!("<sheetData><row r=\"1\">{row}</row></sheetData>");
    let wide = sheets(&[("S", &wide)], "", &[]);
    assert!(change("x.xlsx", &wide, &moving("S", true, 1, 10_000, true)).is_err());
}

#[test]
fn a_csv_edit_changes_that_field_and_no_other_byte() {
    let edited = |text: &str, changes: &[Change]| {
        String::from_utf8(change("a.csv", text.as_bytes(), changes).unwrap()).unwrap()
    };
    let one = |text: &str, at: &str, value: &str| edited(text, &[typed("", at, value)]);
    // Quotes it needs and quotes it does not, a line for another separator, line ends of every
    // kind, and none at the end.
    let messy = "\"Smith, John\",42\r\n\"Smith; John\";42\n\"a\", b \n\"x \"\"y\"\"\",\rlast,\"1\"";
    assert_eq!(one(messy, "B1", "43"), messy.replace("\",42", "\",43"));
    assert_eq!(one(messy, "B3", "c,d"), messy.replace(" b ", "\"c,d\""));
    assert_eq!(one(messy, "C5", "z"), format!("{messy},z"));
    assert_eq!(one(messy, "A7", "z"), format!("{messy}\r\n\r\nz"));
    assert_eq!(one(messy, "Z99", ""), messy);
    assert_eq!(one("a\rb\r", "B3", "c"), "a\rb\r,c\r");
    assert_eq!(one("", "A1", "c"), "c\n");
    assert_eq!(one("a,\"b", "C1", "c"), "a,\"b\",c");
    let cut = moving("", true, 2, 1, false);
    assert_eq!(edited(messy, &cut), messy.replace("\"a\", b \n", ""));
    let wider = moving("", false, 1, 1, true);
    let wide =
        "\"Smith, John\",,42\r\n\"Smith; John\";42\n\"a\",, b \n\"x \"\"y\"\"\",,\rlast,,\"1\"";
    assert_eq!(edited(messy, &wider), wide);
}

#[test]
fn typing_back_what_a_cell_said_gives_it_back() {
    let cells = data(&[
        ("A1 s=\"2\"", "<v>45000.75</v>"),
        ("A2 t=\"e\"", "<v>#N/A</v>"),
        ("A3 t=\"str\"", "<v>#N/A</v>"),
        ("A4 t=\"b\"", "<v>1</v>"),
        ("A5 t=\"str\"", "<v>TRUE</v>"),
    ]);
    let book = sheets(&[("S", &cells)], "", &[]);
    let sheet = &read("x.xlsx", &book).unwrap().sheets[0];
    let back: Vec<Change> = (1..=5)
        .map(|r| typed("S", &format!("A{r}"), &sheet.cells[&(r - 1, 0)].input))
        .collect();
    let saved = change("x.xlsx", &book, &back).unwrap();
    for at in ["A1", "A2", "A4"] {
        assert_eq!(kept(&saved, 1, at), kept(&book, 1, at), "{at}");
    }
    let again = &read("x.xlsx", &saved).unwrap().sheets[0];
    for at in ["A3", "A5"] {
        assert_eq!(kept(&saved, 1, at), None, "a text is kept as one");
        assert_eq!(text(again, at), text(sheet, at));
    }
}

#[test]
fn newer_functions_are_stored_as_excel_stores_them_and_read_as_typed() {
    let cells = data(&[
        ("A1", "<v>2</v>"),
        // As Genmubot stored it once, as Excel does, and one that needs more than the prefix.
        ("B1", "<f>IFNA(A1,0)</f><v>2</v>"),
        ("B2", "<f>_xlfn.IFNA(A1,0)</f><v>2</v>"),
        (
            "B3",
            "<f>_xlfn.LET(_xlpm.x,_xlfn.IFNA(A1,0),_xlpm.x)</f><v>2</v>",
        ),
    ]);
    let book = sheets(&[("S", &cells)], "", &[]);
    let says = inputs(&book);
    assert_eq!(says["B1"], "=IFNA(A1,0)");
    assert_eq!(says["B2"], "=IFNA(A1,0)");
    assert_eq!(says["B3"], "=_xlfn.LET(_xlpm.x,IFNA(A1,0),_xlpm.x)");
    let back: Vec<Change> = ["B1", "B2", "B3"]
        .map(|at| typed("S", at, &says[at]))
        .into();
    let mut edits = back.clone();
    edits.extend([
        typed("S", "C1", "=xlookup(A1,A:A,A:A)&\"IFS(\"&SUM(IFNA(A1,0),1)"),
        typed("S", "C2", "=SUM(_XLFN.IFS(TRUE,A1))+SUMIFS(A:A,A:A,2)"),
        // Letters that only read as a function's name in upper case.
        typed("S", "C3", "=ıfs(TRUE,A1)"),
    ]);
    let saved = change("x.xlsx", &book, &edits).unwrap();
    let sheet = part(&saved, "xl/worksheets/sheet1.xml");
    for formula in [
        "<f>_xlfn.xlookup(A1,A:A,A:A)&amp;&quot;IFS(&quot;&amp;SUM(_xlfn.IFNA(A1,0),1)</f>",
        "<f>SUM(_xlfn.IFS(TRUE,A1))+SUMIFS(A:A,A:A,2)</f>",
        "<f>_xlfn.LET(_xlpm.x,_xlfn.IFNA(A1,0),_xlpm.x)</f>",
        "<f>ıfs(TRUE,A1)</f>",
    ] {
        assert!(sheet.contains(formula), "{formula} in {sheet}");
    }
    assert_eq!(sheet.matches("<f>_xlfn.IFNA(A1,0)</f>").count(), 2);
    assert_eq!(kept(&saved, 1, "C1").unwrap().1, "2IFS(3");
    let again = inputs(&saved);
    for at in ["B1", "B2", "B3"] {
        assert_eq!(again[at], says[at]);
    }
    assert_eq!(again["C2"], "=SUM(IFS(TRUE,A1))+SUMIFS(A:A,A:A,2)");
}

#[test]
fn a_percentage_typed_into_a_percent_cell_is_its_number() {
    let cells = data(&[
        ("A1 s=\"2\"", "<v>0.2</v>"),
        ("A2 s=\"2\" t=\"str\"", "<v>25%</v>"),
        ("A3", "<v>1</v>"),
        ("A4 s=\"1\"", "<v>1</v>"),
        ("B1", "<f>SUM(A1:A2)</f><v>0.2</v>"),
    ]);
    // Style 2 is 0% here.
    let book = sheets(&[("S", &cells)], "", &[]);
    let styles = part(&book, "xl/styles.xml").replace("numFmtId=\"14\"", "numFmtId=\"9\"");
    let book = Zip::open(&book)
        .unwrap()
        .rewrite(&[("xl/styles.xml".into(), Some(styles.into_bytes()))]);
    let mut shown = read("x.xlsx", &book).unwrap();
    // One already kept as words says so, and typing that back keeps it one.
    let old = shown.sheets[0].cells[&(1, 0)].input.clone();
    assert_eq!(old, "'25%");
    let edits: Vec<Edit> = [("A1", "25%"), ("A2", &old), ("A3", "25%"), ("A4", "25%")]
        .map(|(at, value)| Edit {
            sheet: "S".into(),
            ..edit(at, value)
        })
        .into();
    let saved = write("x.xlsx", &book, &edits).unwrap();
    assert_eq!(kept(&saved, 1, "A1"), Some(("n".into(), "0.25".into())));
    assert_eq!(kept(&saved, 1, "B1"), Some(("n".into(), "0.25".into())));
    let read = read("x.xlsx", &saved).unwrap();
    shown.apply(&edits);
    for book in [&read, &shown] {
        let sheet = &book.sheets[0];
        let numbers = ["A1", "A2", "A3", "A4"].map(|at| sheet.cells[&cell_ref(at).unwrap()].raw);
        assert_eq!(numbers, [Some(0.25), None, None, None]);
        assert_eq!(
            ["A1", "A2", "A3", "A4", "B1"].map(|at| text(sheet, at)),
            ["25%", "25%", "25%", "25%", "0.25"]
        );
    }
    let back = typed("S", "A1", &read.sheets[0].cells[&(0, 0)].input);
    let back = change("x.xlsx", &saved, &[back]).unwrap();
    assert_eq!(kept(&back, 1, "A1"), kept(&saved, 1, "A1"));
}
