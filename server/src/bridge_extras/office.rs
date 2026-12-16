//! Office document (DOCX, XLSX, PPTX) text extraction and unified Office/PDF dispatch.
use super::pdf::extract_pdf_text;
use super::utf8_prefix;
use super::web::{decode_entities, extract_html_attr, extract_xml_prefixed_attr};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

/// Maximum raw file size (16 MiB) allowed when reading `.docx`/`.xlsx`/`.pptx`/`.pdf` files.
pub const MAX_OFFICE_READ_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_ZIP_ENTRIES: usize = 4096;
pub(super) const MAX_ZIP_ENTRY_UNCOMPRESSED: usize = 8 * 1024 * 1024;
pub(super) const MAX_ZIP_TOTAL_UNCOMPRESSED: usize = 16 * 1024 * 1024;
pub(super) const EXTRACTION_HEADROOM_BYTES: usize = 4096;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractedDocument {
    pub text: String,
    pub truncated: bool,
}

pub(super) struct BoundedOutput {
    pub(super) buf: String,
    limit: usize,
    pub(super) truncated: bool,
}

impl BoundedOutput {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            buf: String::with_capacity(limit.min(64 * 1024)),
            limit,
            truncated: false,
        }
    }

    pub(super) fn remaining(&self) -> usize {
        self.limit.saturating_sub(self.buf.len())
    }

    pub(super) fn is_full(&self) -> bool {
        self.truncated
    }

    pub(super) fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub(super) fn ends_with_char(&self, ch: char) -> bool {
        self.buf.ends_with(ch)
    }

    pub(super) fn ends_with_any(&self, chars: &[char]) -> bool {
        self.buf.ends_with(chars)
    }

    pub(super) fn push_str(&mut self, s: &str) {
        let take = utf8_prefix(s, self.remaining());
        self.buf.push_str(take);
        self.truncated |= take.len() < s.len();
    }

    pub(super) fn push(&mut self, ch: char) {
        let mut tmp = [0u8; 4];
        self.push_str(ch.encode_utf8(&mut tmp));
    }
}

pub(super) fn cap_document(
    mut text: String,
    parser_truncated: bool,
    max_bytes: usize,
) -> ExtractedDocument {
    let truncated = parser_truncated || text.len() > max_bytes;
    text.truncate(text.floor_char_boundary(max_bytes));
    ExtractedDocument { text, truncated }
}

pub(super) fn finalize_extracted(
    raw: String,
    parser_truncated: bool,
    max_bytes: usize,
) -> ExtractedDocument {
    cap_document(normalize_office_lines(&raw), parser_truncated, max_bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OfficeDocKind {
    Docx,
    Xlsx,
    Pptx,
    Pdf,
}

fn classify_office_or_pdf(path: &Path) -> Option<OfficeDocKind> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("docx") {
        Some(OfficeDocKind::Docx)
    } else if ext.eq_ignore_ascii_case("xlsx") {
        Some(OfficeDocKind::Xlsx)
    } else if ext.eq_ignore_ascii_case("pptx") {
        Some(OfficeDocKind::Pptx)
    } else if ext.eq_ignore_ascii_case("pdf") {
        Some(OfficeDocKind::Pdf)
    } else {
        None
    }
}

/// Returns true if `path` has a `.docx`, `.xlsx`, `.pptx`, or `.pdf` extension.
pub fn is_office_or_pdf_path(path: &Path) -> bool {
    classify_office_or_pdf(path).is_some()
}

fn office_zip_limits() -> genmubot_collab::zip::ZipLimits {
    genmubot_collab::zip::ZipLimits {
        max_entries: MAX_ZIP_ENTRIES,
        max_entry_bytes: MAX_ZIP_ENTRY_UNCOMPRESSED,
        max_total_bytes: MAX_ZIP_TOTAL_UNCOMPRESSED,
        truncate_entries: false,
    }
}

fn open_office_zip(data: &[u8]) -> Result<genmubot_collab::zip::Zip<'_>, String> {
    genmubot_collab::zip::Zip::open_with_limits(data, office_zip_limits())
        .map_err(|e| e.to_string())
}

fn read_office_zip_string(
    zip: &genmubot_collab::zip::Zip<'_>,
    target: &str,
) -> Result<Option<String>, String> {
    zip.read_string_lossy(target, true)
        .map_err(|e| e.to_string())
}

pub(super) fn decode_xml_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let rest = entity.strip_prefix('#')?;
            let code = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X'))
            {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                rest.parse::<u32>().ok()?
            };
            char::from_u32(code).filter(|&c| c != '\0')
        }
    }
}

pub(super) fn xml_local_name(tag: &str) -> &str {
    tag.rsplit_once(':').map_or(tag, |(_, local)| local)
}

enum XmlToken<'a> {
    OpenTag(&'a str, &'a str),
    SelfClosingTag(&'a str, &'a str),
    CloseTag(&'a str),
    Text(&'a str),
    CData(&'a str),
}

fn find_xml_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn next_xml_token<'a>(xml: &'a str, pos: &mut usize) -> Option<XmlToken<'a>> {
    let bytes = xml.as_bytes();
    while *pos < bytes.len() {
        if bytes[*pos] == b'<' {
            let start = *pos;
            if bytes[start..].starts_with(b"<!--") {
                if let Some(rel) = bytes[start + 4..].windows(3).position(|w| w == b"-->") {
                    *pos = start + 4 + rel + 3;
                } else {
                    *pos = bytes.len();
                }
                continue;
            }
            if bytes[start..].starts_with(b"<![CDATA[") {
                let inner_start = start + 9;
                if let Some(rel) = bytes[inner_start..].windows(3).position(|w| w == b"]]>") {
                    let inner = &xml[inner_start..inner_start + rel];
                    *pos = inner_start + rel + 3;
                    return Some(XmlToken::CData(inner));
                }
                let inner = &xml[inner_start..];
                *pos = bytes.len();
                return Some(XmlToken::CData(inner));
            }
            if bytes[start..].starts_with(b"<?") {
                if let Some(rel) = bytes[start + 2..].windows(2).position(|w| w == b"?>") {
                    *pos = start + 2 + rel + 2;
                } else {
                    *pos = bytes.len();
                }
                continue;
            }
            if bytes[start..].starts_with(b"<!") {
                if let Some(gt) = find_xml_tag_end(bytes, start + 2) {
                    *pos = gt + 1;
                } else {
                    *pos = bytes.len();
                }
                continue;
            }
            let Some(gt) = find_xml_tag_end(bytes, start + 1) else {
                *pos = bytes.len();
                return None;
            };
            let inside = xml[start + 1..gt].trim();
            *pos = gt + 1;
            if inside.is_empty() {
                continue;
            }
            if let Some(rest) = inside.strip_prefix('/') {
                let name = rest
                    .split(|c: char| c.is_ascii_whitespace())
                    .next()
                    .unwrap_or("");
                return Some(XmlToken::CloseTag(name));
            }
            let (body, self_closing) = match inside.strip_suffix('/') {
                Some(stripped) => (stripped.trim_end(), true),
                None => (inside, false),
            };
            let name_end = body
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(body.len());
            let name = &body[..name_end];
            let attrs = body[name_end..].trim();
            if self_closing {
                return Some(XmlToken::SelfClosingTag(name, attrs));
            }
            return Some(XmlToken::OpenTag(name, attrs));
        } else {
            let start = *pos;
            let next = bytes[start..]
                .iter()
                .position(|&b| b == b'<')
                .map(|rel| start + rel)
                .unwrap_or(bytes.len());
            *pos = next;
            return Some(XmlToken::Text(&xml[start..next]));
        }
    }
    None
}

pub(super) fn normalize_office_lines(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut prev_blank = true;
    for line in raw.split('\n') {
        let trimmed_end = line.trim_end_matches([' ', '\r']);
        if trimmed_end.trim().is_empty() {
            if !prev_blank {
                lines.push(String::new());
                prev_blank = true;
            }
        } else {
            lines.push(trimmed_end.to_owned());
            prev_blank = false;
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn extract_word_or_slide_xml(xml: &str, handle_cr: bool, out: &mut BoundedOutput) {
    let mut pos = 0;
    let mut in_t = false;
    let mut mc_fallback_depth: usize = 0;
    let mut row_has_cell_stack: Vec<bool> = Vec::new();
    let mut cell_has_text_stack: Vec<bool> = Vec::new();

    while let Some(tok) = next_xml_token(xml, &mut pos) {
        if out.is_full() {
            break;
        }
        match tok {
            XmlToken::OpenTag(tag, _) if xml_local_name(tag) == "Fallback" => {
                mc_fallback_depth += 1;
                continue;
            }
            XmlToken::CloseTag(tag) if xml_local_name(tag) == "Fallback" => {
                mc_fallback_depth = mc_fallback_depth.saturating_sub(1);
                continue;
            }
            _ if mc_fallback_depth > 0 => continue,
            XmlToken::OpenTag(tag, _) => match xml_local_name(tag) {
                "t" => in_t = true,
                "p" if cell_has_text_stack.last().copied().unwrap_or(false) => out.push(' '),
                "tr" => {
                    if cell_has_text_stack.last().copied().unwrap_or(false) {
                        out.push(' ');
                    }
                    row_has_cell_stack.push(false);
                }
                "tc" => {
                    if row_has_cell_stack.last().copied().unwrap_or(false) {
                        out.push_str(" | ");
                    }
                    cell_has_text_stack.push(false);
                }
                "tab" => out.push('\t'),
                "br" => out.push('\n'),
                "cr" if handle_cr => out.push('\n'),
                _ => {}
            },
            XmlToken::SelfClosingTag(tag, _) => match xml_local_name(tag) {
                "tab" => out.push('\t'),
                "br" => out.push('\n'),
                "cr" if handle_cr => out.push('\n'),
                "tc" => {
                    if row_has_cell_stack.last().copied().unwrap_or(false) {
                        out.push_str(" | ");
                    }
                    if let Some(last) = row_has_cell_stack.last_mut() {
                        *last = true;
                    }
                }
                _ => {}
            },
            XmlToken::CloseTag(tag) => match xml_local_name(tag) {
                "t" => in_t = false,
                "tc" => {
                    cell_has_text_stack.pop();
                    if let Some(last) = row_has_cell_stack.last_mut() {
                        *last = true;
                    }
                }
                "tr" => {
                    row_has_cell_stack.pop();
                    if cell_has_text_stack.is_empty() {
                        out.push('\n');
                    }
                }
                "p" if cell_has_text_stack.is_empty() => out.push('\n'),
                _ => {}
            },
            XmlToken::Text(raw) if in_t => {
                let decoded = decode_entities(raw, decode_xml_entity);
                if !decoded.is_empty() {
                    out.push_str(&decoded);
                    if let Some(last) = cell_has_text_stack.last_mut() {
                        *last = true;
                    }
                }
            }
            XmlToken::CData(raw) if in_t && !raw.is_empty() => {
                out.push_str(raw);
                if let Some(last) = cell_has_text_stack.last_mut() {
                    *last = true;
                }
            }
            _ => {}
        }
    }
}

fn collect_numbered_docx_parts(names: &[String], prefix: &str) -> Vec<String> {
    let mut items: Vec<(usize, String)> = names
        .iter()
        .filter_map(|name| {
            let lower = name.to_ascii_lowercase();
            let num_str = lower.strip_prefix(prefix)?.strip_suffix(".xml")?;
            let num = if num_str.is_empty() {
                0
            } else {
                num_str.parse::<usize>().ok()?
            };
            Some((num, name.clone()))
        })
        .collect();
    items.sort_by_key(|(n, _)| *n);
    items.into_iter().map(|(_, path)| path).collect()
}

fn extract_docx_text(bytes: &[u8], max_bytes: usize) -> Result<ExtractedDocument, String> {
    let zip = open_office_zip(bytes)?;
    let xml = read_office_zip_string(&zip, "word/document.xml")?
        .ok_or_else(|| "DOCX archive is missing word/document.xml".to_owned())?;

    let mut out = BoundedOutput::new(max_bytes.saturating_add(EXTRACTION_HEADROOM_BYTES));
    extract_word_or_slide_xml(&xml, true, &mut out);

    if !out.is_full() {
        let names = zip.entry_names_normalized();
        let mut aux_parts = collect_numbered_docx_parts(&names, "word/header");
        aux_parts.extend(collect_numbered_docx_parts(&names, "word/footer"));
        for fixed in ["word/footnotes.xml", "word/endnotes.xml"] {
            if names.iter().any(|n| n.eq_ignore_ascii_case(fixed)) {
                aux_parts.push(fixed.to_owned());
            }
        }
        for aux_path in aux_parts {
            if out.is_full() {
                break;
            }
            let Some(aux_xml) = read_office_zip_string(&zip, &aux_path)? else {
                continue;
            };
            let mut aux_out = BoundedOutput::new(out.remaining().saturating_add(1));
            extract_word_or_slide_xml(&aux_xml, true, &mut aux_out);
            let aux_clean = normalize_office_lines(&aux_out.buf);
            if !aux_clean.is_empty() {
                if !out.is_empty() && !out.ends_with_char('\n') {
                    out.push('\n');
                }
                out.push('\n');
                out.push_str(&aux_clean);
            }
            if aux_out.truncated {
                out.truncated = true;
                break;
            }
        }
    }

    Ok(finalize_extracted(out.buf, out.truncated, max_bytes))
}

pub(super) fn normalize_ooxml_target(base_dir: &str, target: &str) -> String {
    let normalized = target.trim().replace('\\', "/");
    if let Some(abs) = normalized.strip_prefix('/') {
        let mut parts: Vec<&str> = Vec::new();
        for seg in abs.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        return parts.join("/");
    }
    let mut trimmed = normalized.as_str();
    while let Some(rest) = trimmed.strip_prefix("./") {
        trimmed = rest;
    }
    let base_prefix = format!("{base_dir}/");
    if trimmed.starts_with(&base_prefix) {
        let mut parts: Vec<&str> = Vec::new();
        for seg in trimmed.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        return parts.join("/");
    }
    let mut parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn parse_ooxml_rels(xml: &str, base_dir: &str) -> HashMap<String, String> {
    let mut rels = HashMap::new();
    let mut pos = 0;
    while let Some(tok) = next_xml_token(xml, &mut pos) {
        let (tag, attrs) = match tok {
            XmlToken::OpenTag(t, a) | XmlToken::SelfClosingTag(t, a) => (t, a),
            _ => continue,
        };
        if xml_local_name(tag) == "Relationship" {
            if let (Some(id), Some(target)) = (
                extract_html_attr(attrs, "Id"),
                extract_html_attr(attrs, "Target"),
            ) {
                rels.insert(id, normalize_ooxml_target(base_dir, &target));
            }
        }
    }
    rels
}

fn push_sanitized_xlsx_cell(dst: &mut String, val: &str, max_bytes: usize) -> bool {
    let trimmed = val.trim();
    let mut truncated = false;
    for ch in trimmed.chars() {
        let mapped = match ch {
            '\t' | '\n' | '\r' => ' ',
            _ => ch,
        };
        let mut tmp = [0u8; 4];
        let s = mapped.encode_utf8(&mut tmp);
        if dst.len() + s.len() > max_bytes {
            truncated = true;
            break;
        }
        dst.push_str(s);
    }
    truncated
}

fn flush_xlsx_row(row_cells: &mut Vec<String>, out: &mut BoundedOutput) {
    while row_cells.last().is_some_and(|c| c.is_empty()) {
        row_cells.pop();
    }
    if !row_cells.is_empty() {
        out.push('\n');
        for (idx, cell) in row_cells.iter().enumerate() {
            if idx > 0 {
                out.push('\t');
            }
            out.push_str(cell);
            if out.is_full() {
                break;
            }
        }
    }
    row_cells.clear();
}

fn extract_xlsx_text(bytes: &[u8], max_bytes: usize) -> Result<ExtractedDocument, String> {
    let text_limit = max_bytes
        .saturating_add(EXTRACTION_HEADROOM_BYTES)
        .saturating_mul(4)
        .max(64 * 1024);
    let book = genmubot_collab::sheet::read_excel_bounded(bytes, office_zip_limits(), text_limit)?;
    if book.sheets.is_empty() {
        return Err("XLSX archive contains no readable worksheets".into());
    }
    let mut out = BoundedOutput::new(max_bytes.saturating_add(EXTRACTION_HEADROOM_BYTES));
    for (sheet_idx, sheet) in book.sheets.iter().enumerate() {
        if out.is_full() {
            out.truncated = true;
            break;
        }
        if sheet_idx > 0 {
            out.push_str("\n\n");
        }
        out.push_str(&format!("## {}", sheet.name));
        let mut cells = sheet.cells.iter().peekable();
        while let Some((&(row, _), _)) = cells.peek() {
            if out.is_full() {
                out.truncated = true;
                break;
            }
            let mut row_cells: Vec<String> = Vec::new();
            while let Some((&(_, col), cell)) = cells.next_if(|((r, _), _)| *r == row) {
                let mut clean = String::new();
                let trunc = push_sanitized_xlsx_cell(&mut clean, &cell.text, out.remaining());
                if (col as usize) < 256 {
                    let c = col as usize;
                    if c >= row_cells.len() {
                        row_cells.resize(c + 1, String::new());
                    }
                    row_cells[c] = clean;
                } else {
                    row_cells.push(clean);
                }
                if trunc {
                    out.truncated = true;
                    break;
                }
            }
            flush_xlsx_row(&mut row_cells, &mut out);
        }
        if sheet.cut {
            out.truncated = true;
        }
    }
    Ok(cap_document(out.buf, out.truncated, max_bytes))
}

fn parse_pptx_slides_from_presentation(
    xml: &str,
    rels: &HashMap<String, String>,
    entry_names: &[String],
) -> Vec<(usize, String)> {
    let mut slides = Vec::new();
    let mut seen = HashSet::new();
    let mut pos = 0;
    while let Some(tok) = next_xml_token(xml, &mut pos) {
        let (tag, attrs) = match tok {
            XmlToken::OpenTag(t, a) | XmlToken::SelfClosingTag(t, a) => (t, a),
            _ => continue,
        };
        if xml_local_name(tag) == "sldId" {
            if let Some(rid) = extract_xml_prefixed_attr(attrs, "id") {
                if let Some(target) = rels.get(&rid) {
                    if let Some(actual) =
                        entry_names.iter().find(|n| n.eq_ignore_ascii_case(target))
                    {
                        let key = actual.to_ascii_lowercase();
                        if seen.insert(key) {
                            slides.push((slides.len() + 1, actual.clone()));
                        }
                    }
                }
            }
        }
    }
    slides
}

fn extract_pptx_slide_notes(
    zip: &genmubot_collab::zip::Zip<'_>,
    slide_path: &str,
    budget: usize,
) -> Result<(String, bool), String> {
    let Some((dir, file)) = slide_path.rsplit_once('/') else {
        return Ok((String::new(), false));
    };
    let rels_path = format!("{dir}/_rels/{file}.rels");
    let Some(rels_xml) = read_office_zip_string(zip, &rels_path)? else {
        return Ok((String::new(), false));
    };
    let rels = parse_ooxml_rels(&rels_xml, dir);
    let Some(notes_path) = rels
        .values()
        .find(|target| target.to_ascii_lowercase().contains("notesslide"))
        .cloned()
    else {
        return Ok((String::new(), false));
    };
    let Some(notes_xml) = read_office_zip_string(zip, &notes_path)? else {
        return Ok((String::new(), false));
    };
    let mut notes_out = BoundedOutput::new(budget);
    extract_word_or_slide_xml(&notes_xml, false, &mut notes_out);
    Ok((normalize_office_lines(&notes_out.buf), notes_out.truncated))
}

fn extract_pptx_text(bytes: &[u8], max_bytes: usize) -> Result<ExtractedDocument, String> {
    let zip = open_office_zip(bytes)?;
    let entry_names = zip.entry_names_normalized();
    let pres_rels = match read_office_zip_string(&zip, "ppt/_rels/presentation.xml.rels")? {
        Some(xml) => parse_ooxml_rels(&xml, "ppt"),
        None => HashMap::new(),
    };
    let mut slides = match read_office_zip_string(&zip, "ppt/presentation.xml")? {
        Some(xml) if !pres_rels.is_empty() => {
            parse_pptx_slides_from_presentation(&xml, &pres_rels, &entry_names)
        }
        _ => Vec::new(),
    };
    if slides.is_empty() {
        slides = entry_names
            .into_iter()
            .filter_map(|name| {
                let lower = name.to_ascii_lowercase();
                let num_str = lower
                    .strip_prefix("ppt/slides/slide")?
                    .strip_suffix(".xml")?;
                if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let num = num_str.parse::<usize>().ok()?;
                Some((num, name))
            })
            .collect();
        slides.sort_by_key(|(n, _)| *n);
    }
    if slides.is_empty() {
        return Err("PPTX archive contains no readable slides".into());
    }

    let mut out = BoundedOutput::new(max_bytes.saturating_add(EXTRACTION_HEADROOM_BYTES));
    let mut wrote_slide = false;
    for (num, path) in slides {
        if out.is_full() {
            break;
        }
        let Some(xml) = read_office_zip_string(&zip, &path)? else {
            continue;
        };
        let mut slide_out = BoundedOutput::new(out.remaining().saturating_add(1));
        extract_word_or_slide_xml(&xml, false, &mut slide_out);
        let text = normalize_office_lines(&slide_out.buf);
        if wrote_slide {
            out.push_str("\n\n");
        }
        wrote_slide = true;
        out.push_str(&format!("## Slide {num}"));
        if !text.is_empty() {
            out.push('\n');
            out.push_str(&text);
        }
        if slide_out.truncated {
            out.truncated = true;
            break;
        }
        if !out.is_full() {
            let (notes, notes_trunc) =
                extract_pptx_slide_notes(&zip, &path, out.remaining().saturating_add(1))?;
            if !notes.is_empty() {
                out.push_str("\n[Notes]\n");
                out.push_str(&notes);
            }
            if notes_trunc {
                out.truncated = true;
                break;
            }
        }
    }
    Ok(cap_document(out.buf, out.truncated, max_bytes))
}

/// Extracts readable UTF-8 text from `.docx`, `.xlsx`, `.pptx`, and `.pdf` files in pure Rust.
/// Returns `None` for all other file extensions so normal UTF-8 `read_file` stays untouched.
pub fn extract_office_or_pdf_text(
    path: &Path,
    bytes: &[u8],
    max_bytes: usize,
) -> Option<Result<ExtractedDocument, String>> {
    let kind = classify_office_or_pdf(path)?;
    let result = match kind {
        OfficeDocKind::Docx => extract_docx_text(bytes, max_bytes),
        OfficeDocKind::Xlsx => extract_xlsx_text(bytes, max_bytes),
        OfficeDocKind::Pptx => extract_pptx_text(bytes, max_bytes),
        OfficeDocKind::Pdf => extract_pdf_text(bytes, max_bytes),
    };
    Some(result)
}
