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
    assert!(sheet.cells[&cell_ref("B3").unwrap()].locked);
    assert!(
        sheet.cells[&cell_ref("B4").unwrap()].locked,
        "a cell following a shared formula is part of it"
    );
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
    // A formula other cells share is not changed here.
    let shared = [Edit {
        sheet: "答疑".into(),
        row: 2,
        col: 1,
        value: "1".into(),
    }];
    assert!(write("x.xlsx", &workbook(), &shared)
        .unwrap_err()
        .contains("B3"));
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
    let off = workbook_with("<calcPr calcId=\"191029\" fullCalcOnLoad=\"0\"/>");
    let edits = [Edit {
        sheet: "答疑".into(),
        row: 1,
        col: 3,
        value: "99".into(),
    }];
    let saved = write("x.xlsx", &off, &edits).unwrap();
    let book = Zip::open(&saved).unwrap().text("xl/workbook.xml").unwrap();
    assert!(
        book.contains("<calcPr calcId=\"191029\" fullCalcOnLoad=\"1\"/>"),
        "{book}"
    );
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
fn a_cell_following_a_shared_formula_is_not_written_over() {
    let error = write("x.xlsx", &workbook(), &[edit("B4", "5")]).unwrap_err();
    assert!(error.contains("B4"), "{error}");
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
