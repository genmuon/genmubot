//! Pure-Rust PDF text extraction (content streams, CMaps, font contexts, ObjStms, and filters).
use super::office::{
    finalize_extracted, BoundedOutput, ExtractedDocument, EXTRACTION_HEADROOM_BYTES,
};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
};

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) const MAX_PDF_STREAMS: usize = 2048;
const MAX_PDF_STREAM_UNCOMPRESSED: usize = 4 * 1024 * 1024;
const MAX_PDF_TOTAL_UNCOMPRESSED: usize = 16 * 1024 * 1024;
const MAX_PDF_CMAPS: usize = 64;
const MAX_PDF_CMAP_BYTES: usize = 512 * 1024;
const MAX_PDF_CMAP_CHARS: usize = 16_384;
const MAX_PDF_CMAP_RANGES: usize = 2048;
const MAX_PDF_CMAP_DST_BYTES: usize = 32;
pub(super) const MAX_PDF_INDIRECT_FONT_DICTS: usize = 64;
pub(super) const MAX_PDF_FONT_SCANS: usize = 2048;
const MAX_PDF_OBJSTMS: usize = 64;
const MAX_PDF_OBJSTM_TOTAL_BYTES: usize = 2 * 1024 * 1024;

fn decode_winansi_byte(b: u8) -> Option<char> {
    match b {
        0x09 | 0x0A | 0x0D | 0x20..=0x7E => Some(b as char),
        0x80 => Some('\u{20AC}'), // Euro sign
        0x82 => Some('\u{201A}'), // single low-9 quotation mark
        0x83 => Some('\u{0192}'), // latin small letter f with hook
        0x84 => Some('\u{201E}'), // double low-9 quotation mark
        0x85 => Some('\u{2026}'), // horizontal ellipsis
        0x86 => Some('\u{2020}'), // dagger
        0x87 => Some('\u{2021}'), // double dagger
        0x88 => Some('\u{02C6}'), // modifier letter circumflex accent
        0x89 => Some('\u{2030}'), // per mille sign
        0x8A => Some('\u{0160}'), // S caron
        0x8B => Some('\u{2039}'), // single left-pointing angle quotation mark
        0x8C => Some('\u{0152}'), // OE ligature
        0x8E => Some('\u{017D}'), // Z caron
        0x91 => Some('\u{2018}'), // left single quotation mark
        0x92 => Some('\u{2019}'), // right single quotation mark
        0x93 => Some('\u{201C}'), // left double quotation mark
        0x94 => Some('\u{201D}'), // right double quotation mark
        0x95 => Some('\u{2022}'), // bullet
        0x96 => Some('\u{2013}'), // en dash
        0x97 => Some('\u{2014}'), // em dash
        0x98 => Some('\u{02DC}'), // small tilde
        0x99 => Some('\u{2122}'), // trade mark sign
        0x9A => Some('\u{0161}'), // s caron
        0x9B => Some('\u{203A}'), // single right-pointing angle quotation mark
        0x9C => Some('\u{0153}'), // oe ligature
        0x9E => Some('\u{017E}'), // z caron
        0x9F => Some('\u{0178}'), // Y diaeresis
        0xA0..=0xFF => Some(char::from(b)),
        _ => None,
    }
}

fn decode_utf16be_bytes(raw: &[u8]) -> String {
    let units = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_be_bytes(pair));
    char::decode_utf16(units)
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .filter(|&c| c != '\0')
        .collect()
}

fn decode_pdf_string_bytes(raw: &[u8], max_bytes: usize) -> String {
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        let mut out = String::with_capacity(raw.len().min(max_bytes));
        let units = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_be_bytes(pair));
        for ch in char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .filter(|&c| c != '\0')
        {
            if out.len() >= max_bytes {
                break;
            }
            out.push(ch);
        }
        return out;
    }
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let mut out = String::with_capacity(raw.len().min(max_bytes));
        let units = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair));
        for ch in char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .filter(|&c| c != '\0')
        {
            if out.len() >= max_bytes {
                break;
            }
            out.push(ch);
        }
        return out;
    }
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for &b in raw {
        if out.len() >= max_bytes {
            break;
        }
        if let Some(ch) = decode_winansi_byte(b) {
            out.push(ch);
        }
    }
    out
}

fn parse_pdf_literal_string(bytes: &[u8], i: &mut usize) -> Vec<u8> {
    let mut out = Vec::new();
    if *i >= bytes.len() || bytes[*i] != b'(' {
        return out;
    }
    *i += 1;
    let mut depth = 1usize;
    while *i < bytes.len() && depth > 0 {
        let b = bytes[*i];
        *i += 1;
        match b {
            b'\\' => {
                if *i >= bytes.len() {
                    break;
                }
                let esc = bytes[*i];
                *i += 1;
                match esc {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'(' | b')' | b'\\' => out.push(esc),
                    b'\r' => {
                        if *i < bytes.len() && bytes[*i] == b'\n' {
                            *i += 1;
                        }
                    }
                    b'\n' => {}
                    b'0'..=b'7' => {
                        let mut val = (esc - b'0') as u32;
                        for _ in 0..2 {
                            if *i < bytes.len() && (b'0'..=b'7').contains(&bytes[*i]) {
                                val = (val << 3) | (bytes[*i] - b'0') as u32;
                                *i += 1;
                            } else {
                                break;
                            }
                        }
                        out.push((val & 0xFF) as u8);
                    }
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b'(');
            }
            b')' => {
                depth -= 1;
                if depth > 0 {
                    out.push(b')');
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn parse_pdf_hex_string(bytes: &[u8], i: &mut usize) -> Vec<u8> {
    let mut out = Vec::new();
    if *i >= bytes.len() || bytes[*i] != b'<' {
        return out;
    }
    *i += 1;
    let mut hi: Option<u8> = None;
    while *i < bytes.len() {
        let b = bytes[*i];
        *i += 1;
        if b == b'>' {
            break;
        }
        if let Some(nib) = hex_val(b) {
            if let Some(h) = hi.take() {
                out.push((h << 4) | nib);
            } else {
                hi = Some(nib);
            }
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    out
}

fn is_pdf_delim(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

fn bytes_to_be_u32(bytes: &[u8]) -> u32 {
    let mut val = 0u32;
    for &b in bytes.iter().take(4) {
        val = (val << 8) | u32::from(b);
    }
    val
}

fn decode_cmap_dst(dst: &[u8]) -> String {
    if dst.len() == 1 {
        return decode_winansi_byte(dst[0])
            .map(|c| c.to_string())
            .unwrap_or_default();
    }
    decode_utf16be_bytes(dst)
}

struct CMapRange {
    code_len: u8,
    start: u32,
    end: u32,
    dst_prefix: Vec<u16>,
    dst_base: u16,
}

pub(super) struct PdfCMap {
    codespaces: Vec<(u8, u32, u32)>,
    char_map: HashMap<(u8, u32), String>,
    ranges: Vec<CMapRange>,
    code_lengths: [bool; 5],
}

impl PdfCMap {
    pub(super) fn lookup(&self, code_len: u8, code: u32) -> Option<String> {
        if let Some(s) = self.char_map.get(&(code_len, code)) {
            return Some(s.clone());
        }
        let idx = self
            .ranges
            .partition_point(|r| (r.code_len, r.start) <= (code_len, code));
        let mut back = idx;
        let min_back = idx.saturating_sub(8);
        while back > min_back {
            back -= 1;
            let r = &self.ranges[back];
            if r.code_len != code_len {
                break;
            }
            if code >= r.start && code <= r.end {
                let offset = code - r.start;
                let last_unit = u16::try_from(u32::from(r.dst_base).saturating_add(offset)).ok()?;
                let mut units = Vec::with_capacity(r.dst_prefix.len() + 1);
                units.extend_from_slice(&r.dst_prefix);
                units.push(last_unit);
                let s: String = char::decode_utf16(units)
                    .map(|res| res.unwrap_or('\u{FFFD}'))
                    .filter(|&c| c != '\0')
                    .collect();
                return (!s.is_empty()).then_some(s);
            }
        }
        None
    }

    pub(super) fn decode(&self, raw: &[u8], max_bytes: usize) -> (String, usize, usize) {
        let mut out = String::with_capacity(raw.len().min(max_bytes));
        let mut pos = 0usize;
        let mut hits = 0usize;
        let mut total = 0usize;
        while pos < raw.len() && out.len() < max_bytes {
            let mut matched_len: Option<(u8, u32)> = None;
            if !self.codespaces.is_empty() {
                for &(len, lo, hi) in &self.codespaces {
                    let l = len as usize;
                    if pos + l <= raw.len() {
                        let code = bytes_to_be_u32(&raw[pos..pos + l]);
                        if code >= lo && code <= hi {
                            matched_len = Some((len, code));
                            break;
                        }
                    }
                }
            }
            if let Some((len, code)) = matched_len {
                total += 1;
                if let Some(s) = self.lookup(len, code) {
                    out.push_str(&s);
                    hits += 1;
                } else if len == 1 {
                    if let Some(ch) = decode_winansi_byte(raw[pos]) {
                        out.push(ch);
                    }
                }
                pos += len as usize;
                continue;
            }
            let mut found = false;
            for len in [2usize, 1, 4, 3] {
                if self.code_lengths[len] && pos + len <= raw.len() {
                    let code = bytes_to_be_u32(&raw[pos..pos + len]);
                    if let Some(s) = self.lookup(len as u8, code) {
                        out.push_str(&s);
                        pos += len;
                        hits += 1;
                        total += 1;
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                total += 1;
                if let Some(ch) = decode_winansi_byte(raw[pos]) {
                    out.push(ch);
                }
                pos += 1;
            }
        }
        (out, hits, total)
    }
}

enum CMapTok<'a> {
    Hex(Vec<u8>),
    ArrayStart,
    ArrayEnd,
    Word(&'a [u8]),
}

fn next_cmap_token<'a>(data: &'a [u8], i: &mut usize) -> Option<CMapTok<'a>> {
    while *i < data.len() {
        let b = data[*i];
        if b.is_ascii_whitespace() {
            *i += 1;
            continue;
        }
        if b == b'%' {
            while *i < data.len() && data[*i] != b'\n' && data[*i] != b'\r' {
                *i += 1;
            }
            continue;
        }
        if b == b'<' {
            if data.get(*i + 1) == Some(&b'<') {
                *i += 2;
                continue;
            }
            return Some(CMapTok::Hex(parse_pdf_hex_string(data, i)));
        }
        if b == b'>' {
            *i += 1;
            continue;
        }
        if b == b'(' {
            let _ = parse_pdf_literal_string(data, i);
            continue;
        }
        if b == b'[' {
            *i += 1;
            return Some(CMapTok::ArrayStart);
        }
        if b == b']' {
            *i += 1;
            return Some(CMapTok::ArrayEnd);
        }
        if b == b'/' {
            *i += 1;
            while *i < data.len() && !is_pdf_delim(data[*i]) {
                *i += 1;
            }
            continue;
        }
        let start = *i;
        while *i < data.len() && !is_pdf_delim(data[*i]) {
            *i += 1;
        }
        if *i == start {
            *i += 1;
            continue;
        }
        return Some(CMapTok::Word(&data[start..*i]));
    }
    None
}

pub(super) fn parse_pdf_cmap(data: &[u8]) -> Option<PdfCMap> {
    let slice = &data[..data.len().min(MAX_PDF_CMAP_BYTES)];
    let mut i = 0usize;
    let mut codespaces: Vec<(u8, u32, u32)> = Vec::new();
    let mut char_map: HashMap<(u8, u32), String> = HashMap::new();
    let mut ranges: Vec<CMapRange> = Vec::new();
    let mut code_lengths = [false; 5];

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        CodeSpace,
        BfChar,
        BfRange,
    }
    let mut section = Section::None;

    while let Some(tok) = next_cmap_token(slice, &mut i) {
        match section {
            Section::None => {
                if let CMapTok::Word(w) = tok {
                    match w {
                        b"begincodespacerange" => section = Section::CodeSpace,
                        b"beginbfchar" => section = Section::BfChar,
                        b"beginbfrange" => section = Section::BfRange,
                        _ => {}
                    }
                }
            }
            Section::CodeSpace => match tok {
                CMapTok::Word(b"endcodespacerange") => section = Section::None,
                CMapTok::Hex(lo) => match next_cmap_token(slice, &mut i) {
                    Some(CMapTok::Hex(hi)) => {
                        if lo.len() == hi.len()
                            && (1..=4).contains(&lo.len())
                            && codespaces.len() < 64
                        {
                            let lo_v = bytes_to_be_u32(&lo);
                            let hi_v = bytes_to_be_u32(&hi);
                            if lo_v <= hi_v {
                                code_lengths[lo.len()] = true;
                                codespaces.push((lo.len() as u8, lo_v, hi_v));
                            }
                        }
                    }
                    Some(CMapTok::Word(b"endcodespacerange")) => section = Section::None,
                    _ => {}
                },
                _ => {}
            },
            Section::BfChar => match tok {
                CMapTok::Word(b"endbfchar") => section = Section::None,
                CMapTok::Hex(src) => match next_cmap_token(slice, &mut i) {
                    Some(CMapTok::Hex(dst)) => {
                        if (1..=4).contains(&src.len())
                            && dst.len() <= MAX_PDF_CMAP_DST_BYTES
                            && char_map.len() < MAX_PDF_CMAP_CHARS
                        {
                            let s = decode_cmap_dst(&dst);
                            if !s.is_empty() {
                                code_lengths[src.len()] = true;
                                char_map.insert((src.len() as u8, bytes_to_be_u32(&src)), s);
                            }
                        }
                    }
                    Some(CMapTok::Word(b"endbfchar")) => section = Section::None,
                    _ => {}
                },
                _ => {}
            },
            Section::BfRange => match tok {
                CMapTok::Word(b"endbfrange") => section = Section::None,
                CMapTok::Hex(start_b) => {
                    let end_b = match next_cmap_token(slice, &mut i) {
                        Some(CMapTok::Hex(b)) => b,
                        Some(CMapTok::Word(b"endbfrange")) => {
                            section = Section::None;
                            continue;
                        }
                        _ => continue,
                    };
                    let valid_len =
                        start_b.len() == end_b.len() && (1..=4).contains(&start_b.len());
                    let start_u = bytes_to_be_u32(&start_b);
                    let end_u = bytes_to_be_u32(&end_b);
                    match next_cmap_token(slice, &mut i) {
                        Some(CMapTok::Hex(dst_start)) => {
                            if valid_len
                                && start_u <= end_u
                                && !dst_start.is_empty()
                                && dst_start.len() <= MAX_PDF_CMAP_DST_BYTES
                                && ranges.len() < MAX_PDF_CMAP_RANGES
                            {
                                let (dst_prefix, dst_base) = if dst_start.len() == 1 {
                                    (Vec::new(), u16::from(dst_start[0]))
                                } else {
                                    let units: Vec<u16> = dst_start
                                        .as_chunks::<2>()
                                        .0
                                        .iter()
                                        .map(|&p| u16::from_be_bytes(p))
                                        .collect();
                                    if let Some((&last, prefix)) = units.split_last() {
                                        (prefix.to_vec(), last)
                                    } else {
                                        continue;
                                    }
                                };
                                code_lengths[start_b.len()] = true;
                                ranges.push(CMapRange {
                                    code_len: start_b.len() as u8,
                                    start: start_u,
                                    end: end_u,
                                    dst_prefix,
                                    dst_base,
                                });
                            }
                        }
                        Some(CMapTok::ArrayStart) => {
                            let mut offset = 0u32;
                            while let Some(item) = next_cmap_token(slice, &mut i) {
                                match item {
                                    CMapTok::ArrayEnd => break,
                                    CMapTok::Hex(dst) => {
                                        if valid_len
                                            && dst.len() <= MAX_PDF_CMAP_DST_BYTES
                                            && char_map.len() < MAX_PDF_CMAP_CHARS
                                            && start_u
                                                .checked_add(offset)
                                                .is_some_and(|c| c <= end_u)
                                        {
                                            let s = decode_cmap_dst(&dst);
                                            if !s.is_empty() {
                                                code_lengths[start_b.len()] = true;
                                                char_map.insert(
                                                    (start_b.len() as u8, start_u + offset),
                                                    s,
                                                );
                                            }
                                        }
                                        offset = offset.saturating_add(1);
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Some(CMapTok::Word(b"endbfrange")) => section = Section::None,
                        _ => {}
                    }
                }
                _ => {}
            },
        }
    }

    if char_map.is_empty() && ranges.is_empty() {
        return None;
    }
    ranges.sort_by_key(|r| (r.code_len, r.start));
    Some(PdfCMap {
        codespaces,
        char_map,
        ranges,
        code_lengths,
    })
}

struct PdfFontContext {
    cmaps: Vec<PdfCMap>,
    font_cmaps: HashMap<String, Vec<usize>>,
    fallback_cmaps: Vec<usize>,
}

impl PdfFontContext {
    fn decode_string(
        &self,
        raw: &[u8],
        is_hex: bool,
        current_font: Option<&str>,
        max_bytes: usize,
    ) -> String {
        if raw.len() >= 2
            && ((raw[0] == 0xFE && raw[1] == 0xFF) || (raw[0] == 0xFF && raw[1] == 0xFE))
        {
            return decode_pdf_string_bytes(raw, max_bytes);
        }
        if let Some(font_name) = current_font {
            if let Some(indices) = self.font_cmaps.get(font_name) {
                if indices.is_empty() {
                    return decode_pdf_string_bytes(raw, max_bytes);
                }
                if indices.len() == 1 {
                    return self.cmaps[indices[0]].decode(raw, max_bytes).0;
                }
                let mut best: Option<(String, usize)> = None;
                for &idx in indices.iter().take(4) {
                    let (decoded, hits, _) = self.cmaps[idx].decode(raw, max_bytes);
                    if best.as_ref().is_none_or(|(_, b)| hits > *b) {
                        best = Some((decoded, hits));
                    }
                }
                if let Some((decoded, _)) = best {
                    return decoded;
                }
            }
        }
        if !self.fallback_cmaps.is_empty() && (is_hex || raw.contains(&0)) {
            let mut best: Option<(String, usize, usize)> = None;
            for &idx in self.fallback_cmaps.iter().take(4) {
                let (decoded, hits, total) = self.cmaps[idx].decode(raw, max_bytes);
                if hits > 0
                    && hits.saturating_mul(2) >= total
                    && best.as_ref().is_none_or(|(_, b, _)| hits > *b)
                {
                    best = Some((decoded, hits, total));
                }
            }
            if let Some((decoded, _, _)) = best {
                return decoded;
            }
        }
        decode_pdf_string_bytes(raw, max_bytes)
    }
}

#[derive(Clone)]
enum PdfArg {
    Str(Vec<u8>, bool),
    Name(String),
    Num(f64),
    Array(Vec<PdfArg>),
}

fn extract_pdf_text_from_content_stream(
    stream: &[u8],
    fonts: &PdfFontContext,
    out: &mut BoundedOutput,
) {
    const MAX_ARRAY_ITEMS: usize = 65_536;
    let mut i = 0;
    let mut in_text = false;
    let mut args: Vec<PdfArg> = Vec::new();
    let mut in_array = false;
    let mut array_items: Vec<PdfArg> = Vec::new();
    let mut current_font: Option<String> = None;
    let mut last_tm_x: Option<f64> = None;
    let mut last_tm_y: Option<f64> = None;
    let mut has_emitted_in_bt = false;

    while i < stream.len() {
        if out.is_full() {
            break;
        }
        if args.len() > 128 {
            args.clear();
        }
        let b = stream[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < stream.len() && stream[i] != b'\n' && stream[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            let s = parse_pdf_literal_string(stream, &mut i);
            if in_text {
                if in_array {
                    if array_items.len() < MAX_ARRAY_ITEMS {
                        array_items.push(PdfArg::Str(s, false));
                    }
                } else {
                    args.push(PdfArg::Str(s, false));
                }
            }
            continue;
        }
        if b == b'<' {
            if stream.get(i + 1) == Some(&b'<') {
                i += 2;
                continue;
            }
            let s = parse_pdf_hex_string(stream, &mut i);
            if in_text {
                if in_array {
                    if array_items.len() < MAX_ARRAY_ITEMS {
                        array_items.push(PdfArg::Str(s, true));
                    }
                } else {
                    args.push(PdfArg::Str(s, true));
                }
            }
            continue;
        }
        if b == b'>' {
            i += 1;
            continue;
        }
        if b == b'[' {
            i += 1;
            if in_text {
                in_array = true;
                array_items.clear();
            }
            continue;
        }
        if b == b']' {
            i += 1;
            if in_text && in_array {
                in_array = false;
                args.push(PdfArg::Array(std::mem::take(&mut array_items)));
            }
            continue;
        }
        if b == b'/' {
            i += 1;
            let name_start = i;
            while i < stream.len() && !is_pdf_delim(stream[i]) {
                i += 1;
            }
            if !in_array {
                if let Ok(name) = std::str::from_utf8(&stream[name_start..i]) {
                    if !name.is_empty() {
                        args.push(PdfArg::Name(name.to_owned()));
                    }
                }
            }
            continue;
        }
        if matches!(b, b'\'' | b'"') {
            i += 1;
            if in_text {
                if !out.is_empty() && !out.ends_with_char('\n') {
                    out.push('\n');
                }
                if let Some(PdfArg::Str(raw, is_hex)) =
                    args.iter().rev().find(|a| matches!(a, PdfArg::Str(_, _)))
                {
                    let max_decode = out.remaining().saturating_add(64);
                    let decoded =
                        fonts.decode_string(raw, *is_hex, current_font.as_deref(), max_decode);
                    if !decoded.is_empty() {
                        out.push_str(&decoded);
                        has_emitted_in_bt = true;
                    }
                }
                args.clear();
            }
            continue;
        }
        let start = i;
        while i < stream.len() && !is_pdf_delim(stream[i]) {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let tok = &stream[start..i];
        if let Ok(text) = std::str::from_utf8(tok) {
            if let Ok(num) = text.parse::<f64>() {
                if in_text {
                    if in_array {
                        if array_items.len() < MAX_ARRAY_ITEMS {
                            array_items.push(PdfArg::Num(num));
                        }
                    } else {
                        args.push(PdfArg::Num(num));
                    }
                } else {
                    args.push(PdfArg::Num(num));
                }
                continue;
            }
            match text {
                "BT" => {
                    in_text = true;
                    in_array = false;
                    args.clear();
                    array_items.clear();
                    last_tm_x = None;
                    last_tm_y = None;
                    has_emitted_in_bt = false;
                }
                "ET" => {
                    if in_text && !out.is_empty() && !out.ends_with_char('\n') {
                        out.push('\n');
                    }
                    in_text = false;
                    in_array = false;
                    args.clear();
                    array_items.clear();
                    last_tm_x = None;
                    last_tm_y = None;
                    has_emitted_in_bt = false;
                }
                "Tf" => {
                    if let Some(PdfArg::Name(name)) =
                        args.iter().rev().find(|a| matches!(a, PdfArg::Name(_)))
                    {
                        current_font = Some(name.clone());
                    }
                    args.clear();
                }
                "Tj" if in_text => {
                    if let Some(PdfArg::Str(raw, is_hex)) = args.pop() {
                        let max_decode = out.remaining().saturating_add(64);
                        let decoded =
                            fonts.decode_string(&raw, is_hex, current_font.as_deref(), max_decode);
                        if !decoded.is_empty() {
                            out.push_str(&decoded);
                            has_emitted_in_bt = true;
                        }
                    }
                    args.clear();
                }
                "TJ" if in_text => {
                    if let Some(PdfArg::Array(items)) = args.pop() {
                        for item in items {
                            if out.is_full() {
                                break;
                            }
                            match item {
                                PdfArg::Str(raw, is_hex) => {
                                    let max_decode = out.remaining().saturating_add(64);
                                    let decoded = fonts.decode_string(
                                        &raw,
                                        is_hex,
                                        current_font.as_deref(),
                                        max_decode,
                                    );
                                    if !decoded.is_empty() {
                                        out.push_str(&decoded);
                                        has_emitted_in_bt = true;
                                    }
                                }
                                PdfArg::Num(kern)
                                    if kern < -120.0
                                        && !out.is_empty()
                                        && !out.ends_with_any(&[' ', '\n', '\t']) =>
                                {
                                    out.push(' ');
                                }
                                _ => {}
                            }
                        }
                    }
                    args.clear();
                }
                "T*" if in_text => {
                    if !out.is_empty() && !out.ends_with_char('\n') {
                        out.push('\n');
                    }
                    args.clear();
                }
                "Td" | "TD" if in_text => {
                    let nums: Vec<f64> = args
                        .iter()
                        .filter_map(|a| match a {
                            PdfArg::Num(v) => Some(*v),
                            _ => None,
                        })
                        .collect();
                    let (tx, ty) = if nums.len() >= 2 {
                        (nums[nums.len() - 2], nums[nums.len() - 1])
                    } else if let Some(&v) = nums.last() {
                        (0.0, v)
                    } else {
                        (0.0, 0.0)
                    };
                    if ty.abs() > 0.5 {
                        if !out.is_empty() && !out.ends_with_char('\n') {
                            out.push('\n');
                        }
                        if let Some(y) = last_tm_y.as_mut() {
                            *y += ty;
                        }
                    } else if tx > 0.5
                        && has_emitted_in_bt
                        && !out.is_empty()
                        && !out.ends_with_any(&[' ', '\n', '\t'])
                    {
                        out.push(' ');
                    }
                    if let Some(x) = last_tm_x.as_mut() {
                        *x += tx;
                    }
                    args.clear();
                }
                "Tm" if in_text => {
                    let nums: Vec<f64> = args
                        .iter()
                        .filter_map(|a| match a {
                            PdfArg::Num(v) => Some(*v),
                            _ => None,
                        })
                        .collect();
                    if nums.len() >= 6 {
                        let e = nums[nums.len() - 2];
                        let f = nums[nums.len() - 1];
                        if let Some(prev_y) = last_tm_y {
                            if (f - prev_y).abs() > 0.5 {
                                if !out.is_empty() && !out.ends_with_char('\n') {
                                    out.push('\n');
                                }
                            } else if has_emitted_in_bt
                                && last_tm_x.is_some_and(|prev_x| e - prev_x > 0.5)
                                && !out.is_empty()
                                && !out.ends_with_any(&[' ', '\n', '\t'])
                            {
                                out.push(' ');
                            }
                        }
                        last_tm_x = Some(e);
                        last_tm_y = Some(f);
                    } else if !out.is_empty() && !out.ends_with_char('\n') {
                        out.push('\n');
                    }
                    args.clear();
                }
                _ => {
                    args.clear();
                }
            }
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let len = needle.len();
    if len == 0 || from >= haystack.len() || haystack.len() - from < len {
        return None;
    }
    let first = needle[0];
    let last_start = haystack.len() - len;
    let mut i = from;
    while i <= last_start {
        if haystack[i] == first && &haystack[i..i + len] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let len = needle.len();
    if len == 0 || len > haystack.len() {
        return None;
    }
    let first = needle[0];
    let mut i = haystack.len() - len;
    loop {
        if haystack[i] == first && &haystack[i..i + len] == needle {
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

fn find_pdf_name(haystack: &[u8], name: &[u8], from: usize) -> Option<usize> {
    let mut search = from;
    while let Some(pos) = find_bytes(haystack, name, search) {
        let end = pos + name.len();
        if end == haystack.len() || is_pdf_delim(haystack[end]) {
            return Some(pos);
        }
        search = pos + 1;
    }
    None
}

fn pdf_dict_has_name_kv(dict: &[u8], key: &[u8], val: &[u8]) -> bool {
    let mut search = 0;
    while let Some(pos) = find_pdf_name(dict, key, search) {
        let mut i = pos + key.len();
        while i < dict.len() && dict[i].is_ascii_whitespace() {
            i += 1;
        }
        if dict[i..].starts_with(val) {
            let end = i + val.len();
            if end == dict.len() || is_pdf_delim(dict[end]) {
                return true;
            }
        }
        search = pos + 1;
    }
    false
}

fn parse_pdf_indirect_ref(bytes: &[u8], from: usize) -> Option<(u32, usize)> {
    let mut i = from;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let obj_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == obj_start {
        return None;
    }
    let obj_num = std::str::from_utf8(&bytes[obj_start..i])
        .ok()?
        .parse::<u32>()
        .ok()?;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let gen_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == gen_start {
        return None;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) == Some(&b'R') && bytes.get(i + 1).is_none_or(|&b| is_pdf_delim(b)) {
        Some((obj_num, i + 1))
    } else {
        None
    }
}

fn is_pdf_encrypted(bytes: &[u8]) -> bool {
    let mut search = 0usize;
    while let Some(pos) = find_pdf_name(bytes, b"/Encrypt", search) {
        let mut i = pos + 8;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len()
            && (bytes[i..].starts_with(b"<<") || parse_pdf_indirect_ref(bytes, i).is_some())
        {
            return true;
        }
        search = pos + 8;
    }
    false
}

fn extract_preceding_pdf_dict(bytes: &[u8], stream_kw: usize) -> &[u8] {
    let window_start = stream_kw.saturating_sub(8192);
    let window = &bytes[window_start..stream_kw];
    let mut obj_start = 0usize;
    if let Some(p) = rfind_bytes(window, b"endobj") {
        obj_start = obj_start.max(p + 6);
    }
    if let Some(p) = rfind_bytes(window, b"endstream") {
        obj_start = obj_start.max(p + 9);
    }
    let scoped = &window[obj_start..];
    let Some(close_rel) = rfind_bytes(scoped, b">>") else {
        return &[];
    };
    let dict_end = close_rel + 2;
    let mut depth = 1usize;
    let mut i = close_rel;
    while i >= 2 {
        if &scoped[i - 2..i] == b">>" {
            depth += 1;
            i -= 2;
        } else if &scoped[i - 2..i] == b"<<" {
            depth -= 1;
            i -= 2;
            if depth == 0 {
                return &scoped[i..dict_end];
            }
        } else {
            i -= 1;
        }
    }
    &scoped[..dict_end]
}

fn parse_preceding_obj_num(bytes: &[u8], pos_limit: usize) -> Option<u32> {
    let window_start = pos_limit.saturating_sub(8192);
    let window = &bytes[window_start..pos_limit];
    let mut obj_start = 0usize;
    if let Some(p) = rfind_bytes(window, b"endobj") {
        obj_start = obj_start.max(p + 6);
    }
    if let Some(p) = rfind_bytes(window, b"endstream") {
        obj_start = obj_start.max(p + 9);
    }
    let scoped = &window[obj_start..];
    let mut search = 0usize;
    while let Some(pos) = find_bytes(scoped, b"obj", search) {
        let before_ok = pos > 0 && scoped[pos - 1].is_ascii_whitespace();
        let after_ok = pos + 3 == scoped.len()
            || scoped[pos + 3].is_ascii_whitespace()
            || scoped[pos + 3] == b'<';
        if before_ok && after_ok {
            let mut i = pos;
            while i > 0 && scoped[i - 1].is_ascii_whitespace() {
                i -= 1;
            }
            let gen_end = i;
            while i > 0 && scoped[i - 1].is_ascii_digit() {
                i -= 1;
            }
            if i == gen_end {
                search = pos + 3;
                continue;
            }
            while i > 0 && scoped[i - 1].is_ascii_whitespace() {
                i -= 1;
            }
            let num_end = i;
            while i > 0 && scoped[i - 1].is_ascii_digit() {
                i -= 1;
            }
            if i < num_end {
                if let Ok(s) = std::str::from_utf8(&scoped[i..num_end]) {
                    if let Ok(num) = s.parse::<u32>() {
                        return Some(num);
                    }
                }
            }
        }
        search = pos + 3;
    }
    None
}

fn parse_pdf_dict_uint(dict: &[u8], key: &[u8]) -> Option<usize> {
    let pos = find_pdf_name(dict, key, 0)?;
    let mut i = pos + key.len();
    while i < dict.len() && dict[i].is_ascii_whitespace() {
        i += 1;
    }
    if parse_pdf_indirect_ref(dict, i).is_some() {
        return None;
    }
    let start = i;
    while i < dict.len() && dict[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    if i < dict.len() && !is_pdf_delim(dict[i]) {
        return None;
    }
    std::str::from_utf8(&dict[start..i]).ok()?.parse().ok()
}

fn parse_pdf_dict_length(dict: &[u8]) -> Option<usize> {
    parse_pdf_dict_uint(dict, b"/Length")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PdfFilter {
    Flate,
    Ascii85,
    AsciiHex,
}

fn map_pdf_filter_name(name: &[u8]) -> Option<PdfFilter> {
    match name {
        b"FlateDecode" | b"Fl" => Some(PdfFilter::Flate),
        b"ASCII85Decode" | b"A85" => Some(PdfFilter::Ascii85),
        b"ASCIIHexDecode" | b"AHx" => Some(PdfFilter::AsciiHex),
        _ => None,
    }
}

fn parse_pdf_filters(dict: &[u8]) -> Option<Vec<PdfFilter>> {
    let Some(pos) = find_pdf_name(dict, b"/Filter", 0) else {
        return Some(Vec::new());
    };
    let mut i = pos + 7;
    while i < dict.len() && dict[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= dict.len() {
        return None;
    }
    if dict[i] == b'/' {
        i += 1;
        let start = i;
        while i < dict.len() && !is_pdf_delim(dict[i]) {
            i += 1;
        }
        return Some(vec![map_pdf_filter_name(&dict[start..i])?]);
    }
    if dict[i] == b'[' {
        i += 1;
        let mut filters = Vec::new();
        while i < dict.len() {
            while i < dict.len() && dict[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= dict.len() || dict[i] == b']' {
                break;
            }
            if dict[i] != b'/' || filters.len() >= 8 {
                return None;
            }
            i += 1;
            let start = i;
            while i < dict.len() && !is_pdf_delim(dict[i]) {
                i += 1;
            }
            filters.push(map_pdf_filter_name(&dict[start..i])?);
        }
        return Some(filters);
    }
    None
}

fn decode_ascii_hex(input: &[u8], cap: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut hi: Option<u8> = None;
    for &b in input {
        if b == b'>' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let nib = hex_val(b)?;
        if let Some(h) = hi.take() {
            if out.len() >= cap {
                break;
            }
            out.push((h << 4) | nib);
        } else {
            hi = Some(nib);
        }
    }
    if let Some(h) = hi {
        if out.len() < cap {
            out.push(h << 4);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn decode_ascii85(input: &[u8], cap: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut group = [0u64; 5];
    let mut count = 0usize;
    let mut i = 0usize;

    while i < input.len() {
        let b = input[i];
        i += 1;
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'~' {
            break;
        }
        if b == b'z' {
            if count != 0 {
                return None;
            }
            for _ in 0..4 {
                if out.len() >= cap {
                    return Some(out);
                }
                out.push(0);
            }
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return None;
        }
        group[count] = u64::from(b - b'!');
        count += 1;
        if count == 5 {
            let val = group[0] * 52_200_625
                + group[1] * 614_125
                + group[2] * 7_225
                + group[3] * 85
                + group[4];
            if val > u64::from(u32::MAX) {
                return None;
            }
            for byte in (val as u32).to_be_bytes() {
                if out.len() >= cap {
                    return Some(out);
                }
                out.push(byte);
            }
            count = 0;
        }
    }
    if count == 1 {
        return None;
    }
    if count >= 2 {
        for slot in group.iter_mut().skip(count) {
            *slot = 84;
        }
        let val = group[0] * 52_200_625
            + group[1] * 614_125
            + group[2] * 7_225
            + group[3] * 85
            + group[4];
        if val > u64::from(u32::MAX) {
            return None;
        }
        for &byte in &(val as u32).to_be_bytes()[..count - 1] {
            if out.len() >= cap {
                break;
            }
            out.push(byte);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn decode_pdf_stream(raw: &[u8], filters: &[PdfFilter], cap: usize) -> Option<Vec<u8>> {
    if raw.is_empty() || cap == 0 {
        return None;
    }
    if filters.is_empty() {
        return (raw.len() <= cap).then(|| raw.to_vec());
    }
    let mut current: Option<Vec<u8>> = None;
    for &filter in filters {
        let input: &[u8] = current.as_deref().unwrap_or(raw);
        let next = match filter {
            PdfFilter::Flate => {
                let mut decoder = flate2::read::ZlibDecoder::new(input);
                let mut decoded = Vec::new();
                decoder
                    .by_ref()
                    .take((cap as u64).saturating_add(1))
                    .read_to_end(&mut decoded)
                    .ok()?;
                if decoded.is_empty() {
                    return None;
                }
                if decoded.len() > cap {
                    decoded.truncate(cap);
                }
                decoded
            }
            PdfFilter::AsciiHex => decode_ascii_hex(input, cap)?,
            PdfFilter::Ascii85 => decode_ascii85(input, cap)?,
        };
        current = Some(next);
    }
    current.filter(|v| !v.is_empty())
}

struct PdfStreamSpan {
    obj_num: Option<u32>,
    data_start: usize,
    data_end: usize,
    is_objstm: bool,
    filters: Option<Vec<PdfFilter>>,
    objstm_first: Option<usize>,
    objstm_count: Option<usize>,
}

fn scan_pdf_streams(bytes: &[u8]) -> Vec<PdfStreamSpan> {
    let mut spans = Vec::new();
    let mut pos = 0usize;
    let mut seen_streams = 0usize;

    while let Some(kw) = find_bytes(bytes, b"stream", pos) {
        pos = kw + 6;
        if seen_streams >= MAX_PDF_STREAMS {
            break;
        }
        // Ensure `stream` is not part of `endstream` or another identifier.
        if kw > 0 && !bytes[kw - 1].is_ascii_whitespace() && bytes[kw - 1] != b'>' {
            continue;
        }
        let data_start = match (bytes.get(pos), bytes.get(pos + 1)) {
            (Some(b'\r'), Some(b'\n')) => pos + 2,
            (Some(b'\n' | b'\r'), _) => pos + 1,
            _ => continue,
        };
        // Count every stream candidate BEFORE any continue/skip so floods of empty or image
        // streams cannot bypass `MAX_PDF_STREAMS`.
        seen_streams += 1;

        let dict_slice = extract_preceding_pdf_dict(bytes, kw);
        let is_image = pdf_dict_has_name_kv(dict_slice, b"/Subtype", b"/Image");

        let (mut end, exact_length) = if let Some(exact_end) = parse_pdf_dict_length(dict_slice)
            .and_then(|len| data_start.checked_add(len))
            .filter(|&end| {
                end <= bytes.len()
                    && bytes[end..bytes.len().min(end + 16)]
                        .windows(9)
                        .any(|w| w == b"endstream")
            }) {
            (exact_end, true)
        } else if let Some(scanned_end) = find_bytes(bytes, b"endstream", data_start) {
            (scanned_end, false)
        } else {
            break;
        };

        if let Some(after_endstream) = find_bytes(bytes, b"endstream", end) {
            pos = after_endstream + 9;
        } else {
            pos = end;
        }
        // Only strip trailing EOL bytes when `end` came from scanning for `endstream`;
        // an exact `/Length` payload may validly end in 0x0A or 0x0D (e.g. Adler-32 trailer).
        if !exact_length {
            if end > data_start && bytes[end - 1] == b'\n' {
                end -= 1;
            }
            if end > data_start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
        }
        if is_image || end <= data_start {
            continue;
        }

        let is_objstm = pdf_dict_has_name_kv(dict_slice, b"/Type", b"/ObjStm");
        let filters = parse_pdf_filters(dict_slice);
        let obj_num = parse_preceding_obj_num(bytes, kw);
        let (objstm_first, objstm_count) = if is_objstm {
            (
                parse_pdf_dict_uint(dict_slice, b"/First"),
                parse_pdf_dict_uint(dict_slice, b"/N"),
            )
        } else {
            (None, None)
        };
        spans.push(PdfStreamSpan {
            obj_num,
            data_start,
            data_end: end,
            is_objstm,
            filters,
            objstm_first,
            objstm_count,
        });
    }
    spans
}

fn parse_font_mapping_dict(dict: &[u8], font_name_to_objs: &mut HashMap<String, Vec<u32>>) {
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < dict.len() {
        if dict[i..].starts_with(b"<<") {
            depth += 1;
            i += 2;
            continue;
        }
        if dict[i..].starts_with(b">>") {
            depth = depth.saturating_sub(1);
            i += 2;
            if depth == 0 {
                break;
            }
            continue;
        }
        if depth == 1 && dict[i] == b'/' {
            i += 1;
            let name_start = i;
            while i < dict.len() && !is_pdf_delim(dict[i]) {
                i += 1;
            }
            if let Ok(font_name) = std::str::from_utf8(&dict[name_start..i]) {
                if !font_name.is_empty() {
                    if let Some((obj_num, next_i)) = parse_pdf_indirect_ref(dict, i) {
                        let list = font_name_to_objs.entry(font_name.to_owned()).or_default();
                        if !list.contains(&obj_num) && list.len() < 8 {
                            list.push(obj_num);
                        }
                        i = next_i;
                        continue;
                    }
                }
            }
            continue;
        }
        i += 1;
    }
}

pub(super) fn scan_pdf_font_metadata_slice(
    buf: &[u8],
    enclosing_obj: Option<u32>,
    font_to_tounicode: &mut HashMap<u32, u32>,
    tounicode_objs: &mut HashSet<u32>,
    font_name_to_objs: &mut HashMap<String, Vec<u32>>,
    indirect_font_dicts: &mut HashSet<u32>,
    scans_remaining: &mut usize,
) {
    // 1. `/ToUnicode <obj> <gen> R`
    let mut search = 0usize;
    while *scans_remaining > 0 {
        let Some(pos) = find_pdf_name(buf, b"/ToUnicode", search) else {
            break;
        };
        *scans_remaining -= 1;
        if let Some((tu_obj, next_i)) = parse_pdf_indirect_ref(buf, pos + 10) {
            tounicode_objs.insert(tu_obj);
            if let Some(font_obj) = enclosing_obj.or_else(|| parse_preceding_obj_num(buf, pos)) {
                font_to_tounicode.insert(font_obj, tu_obj);
            }
            search = next_i;
        } else {
            search = pos + 10;
        }
    }
    // 2. `/Font << /F1 8 0 R ... >>` or `/Font 15 0 R`
    let mut search = 0usize;
    while *scans_remaining > 0 {
        let Some(pos) = find_pdf_name(buf, b"/Font", search) else {
            break;
        };
        *scans_remaining -= 1;
        let mut i = pos + 5;
        while i < buf.len() && buf[i].is_ascii_whitespace() {
            i += 1;
        }
        if buf[i..].starts_with(b"<<") {
            let end_bound = (i + 4096).min(buf.len());
            parse_font_mapping_dict(&buf[i..end_bound], font_name_to_objs);
        } else if let Some((ref_obj, _)) = parse_pdf_indirect_ref(buf, i) {
            if indirect_font_dicts.len() < MAX_PDF_INDIRECT_FONT_DICTS {
                indirect_font_dicts.insert(ref_obj);
            }
        }
        search = pos + 5;
    }
}

fn parse_objstm_entries(data: &[u8], first: usize, count: usize) -> Vec<(u32, &[u8])> {
    if first > data.len() || count == 0 {
        return Vec::new();
    }
    let header = &data[..first];
    let body = &data[first..];
    let mut header_nums = Vec::new();
    let mut i = 0usize;
    let max_pairs = count.min(4096);
    while i < header.len() && header_nums.len() < max_pairs * 2 {
        while i < header.len() && header[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < header.len() && header[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            break;
        }
        if let Some(val) = std::str::from_utf8(&header[start..i])
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
        {
            header_nums.push(val);
        } else {
            break;
        }
    }
    let pair_count = header_nums.len() / 2;
    let mut out = Vec::with_capacity(pair_count);
    for idx in 0..pair_count {
        let obj_num = header_nums[idx * 2] as u32;
        let offset = header_nums[idx * 2 + 1];
        let next_offset = if idx + 1 < pair_count {
            header_nums[(idx + 1) * 2 + 1]
        } else {
            body.len()
        };
        if offset <= next_offset && next_offset <= body.len() {
            out.push((obj_num, &body[offset..next_offset]));
        }
    }
    out
}

fn collect_pdf_font_context(
    bytes: &[u8],
    spans: &[PdfStreamSpan],
) -> (PdfFontContext, HashSet<u32>) {
    let mut font_to_tounicode: HashMap<u32, u32> = HashMap::new();
    let mut tounicode_objs: HashSet<u32> = HashSet::new();
    let mut font_name_to_objs: HashMap<String, Vec<u32>> = HashMap::new();
    let mut indirect_font_dicts: HashSet<u32> = HashSet::new();
    let mut scans_remaining = MAX_PDF_FONT_SCANS;

    // Scan raw PDF bytes for `/ToUnicode` and `/Font` entries.
    scan_pdf_font_metadata_slice(
        bytes,
        None,
        &mut font_to_tounicode,
        &mut tounicode_objs,
        &mut font_name_to_objs,
        &mut indirect_font_dicts,
        &mut scans_remaining,
    );

    // Also inspect compressed `/Type /ObjStm` streams (PDF 1.5+) under strict bounds.
    let mut objstm_count = 0usize;
    let mut objstm_bytes = 0usize;
    let mut objstm_decoded: Vec<(Vec<u8>, usize, usize)> = Vec::new();
    for span in spans {
        if !span.is_objstm
            || objstm_count >= MAX_PDF_OBJSTMS
            || objstm_bytes >= MAX_PDF_OBJSTM_TOTAL_BYTES
        {
            continue;
        }
        let (Some(first), Some(count), Some(filters)) = (
            span.objstm_first,
            span.objstm_count,
            span.filters.as_deref(),
        ) else {
            continue;
        };
        let cap = MAX_PDF_OBJSTM_TOTAL_BYTES
            .saturating_sub(objstm_bytes)
            .min(MAX_PDF_CMAP_BYTES);
        if let Some(decoded) =
            decode_pdf_stream(&bytes[span.data_start..span.data_end], filters, cap)
        {
            objstm_count += 1;
            objstm_bytes = objstm_bytes.saturating_add(decoded.len());
            for (obj_num, body) in parse_objstm_entries(&decoded, first, count) {
                if scans_remaining == 0 {
                    break;
                }
                scan_pdf_font_metadata_slice(
                    body,
                    Some(obj_num),
                    &mut font_to_tounicode,
                    &mut tounicode_objs,
                    &mut font_name_to_objs,
                    &mut indirect_font_dicts,
                    &mut scans_remaining,
                );
            }
            objstm_decoded.push((decoded, first, count));
        }
    }

    // Resolve indirect `/Font <ref> 0 R` resource dictionaries in ObjStms and raw bytes.
    if !indirect_font_dicts.is_empty() {
        let mut resolved_indirect: HashSet<u32> = HashSet::new();
        for (decoded, first, count) in &objstm_decoded {
            for (obj_num, body) in parse_objstm_entries(decoded, *first, *count) {
                if indirect_font_dicts.contains(&obj_num) {
                    if let Some(start) = find_bytes(body, b"<<", 0) {
                        let end_bound = (start + 4096).min(body.len());
                        parse_font_mapping_dict(&body[start..end_bound], &mut font_name_to_objs);
                        resolved_indirect.insert(obj_num);
                    }
                }
            }
        }
        for &target_obj in &indirect_font_dicts {
            if resolved_indirect.contains(&target_obj) {
                continue;
            }
            let marker = format!("{target_obj} 0 obj");
            if let Some(pos) = find_bytes(bytes, marker.as_bytes(), 0) {
                let after = pos + marker.len();
                let end = find_bytes(bytes, b"endobj", after)
                    .unwrap_or_else(|| (after + 4096).min(bytes.len()));
                let slice = &bytes[after..end.min(after + 4096)];
                if let Some(start) = find_bytes(slice, b"<<", 0) {
                    parse_font_mapping_dict(&slice[start..], &mut font_name_to_objs);
                }
            }
        }
    }

    // Decode and parse referenced `/ToUnicode` CMap streams (plus any raw uncompressed CMaps).
    let mut cmaps: Vec<PdfCMap> = Vec::new();
    let mut obj_to_cmap_idx: HashMap<u32, usize> = HashMap::new();
    let mut decoded_cmap_objs: HashSet<u32> = HashSet::new();
    for span in spans {
        if cmaps.len() >= MAX_PDF_CMAPS || span.is_objstm {
            continue;
        }
        let is_ref_tounicode = span
            .obj_num
            .is_some_and(|obj| tounicode_objs.contains(&obj));
        let raw_slice = &bytes[span.data_start..span.data_end];
        let is_raw_cmap = !is_ref_tounicode
            && span.filters.as_deref().is_some_and(|f| f.is_empty())
            && (find_bytes(raw_slice, b"beginbfchar", 0).is_some()
                || find_bytes(raw_slice, b"beginbfrange", 0).is_some());
        if !is_ref_tounicode && !is_raw_cmap {
            continue;
        }
        let Some(filters) = span.filters.as_deref() else {
            continue;
        };
        let Some(decoded) = decode_pdf_stream(raw_slice, filters, MAX_PDF_CMAP_BYTES) else {
            continue;
        };
        if let Some(cmap) = parse_pdf_cmap(&decoded) {
            let idx = cmaps.len();
            cmaps.push(cmap);
            if let Some(obj) = span.obj_num {
                obj_to_cmap_idx.insert(obj, idx);
                decoded_cmap_objs.insert(obj);
            }
        }
    }

    // Wire `/FontName -> [cmap_idx]` while explicitly marking known non-CMap fonts as empty.
    let mut font_cmaps: HashMap<String, Vec<usize>> = HashMap::new();
    let mut assigned_cmaps: HashSet<usize> = HashSet::new();
    for (font_name, font_objs) in font_name_to_objs {
        let mut indices = Vec::new();
        for font_obj in font_objs {
            if let Some(tu_obj) = font_to_tounicode.get(&font_obj) {
                if let Some(&cmap_idx) = obj_to_cmap_idx.get(tu_obj) {
                    if !indices.contains(&cmap_idx) {
                        indices.push(cmap_idx);
                        assigned_cmaps.insert(cmap_idx);
                    }
                }
            }
        }
        font_cmaps.insert(font_name, indices);
    }

    let fallback_cmaps: Vec<usize> = (0..cmaps.len())
        .filter(|idx| !assigned_cmaps.contains(idx))
        .collect();

    (
        PdfFontContext {
            cmaps,
            font_cmaps,
            fallback_cmaps,
        },
        decoded_cmap_objs,
    )
}

pub(super) fn extract_pdf_text(
    bytes: &[u8],
    max_bytes: usize,
) -> Result<ExtractedDocument, String> {
    let header_window = &bytes[..bytes.len().min(1024)];
    if find_bytes(header_window, b"%PDF-", 0).is_none() {
        return Err("Not a valid PDF file".into());
    }
    if is_pdf_encrypted(bytes) {
        return Err(
            "Cannot extract text from encrypted/password-protected PDF. If the PDF was attached to the conversation, rely on the inline visual attachment instead."
                .into(),
        );
    }

    let spans = scan_pdf_streams(bytes);
    let (fonts, cmap_objs) = collect_pdf_font_context(bytes, &spans);

    let mut out = BoundedOutput::new(max_bytes.saturating_add(EXTRACTION_HEADROOM_BYTES));
    let mut total_uncompressed = 0usize;

    for span in &spans {
        if total_uncompressed >= MAX_PDF_TOTAL_UNCOMPRESSED || out.is_full() {
            break;
        }
        if span.is_objstm || span.obj_num.is_some_and(|n| cmap_objs.contains(&n)) {
            continue;
        }
        let Some(filters) = span.filters.as_deref() else {
            continue;
        };
        let remaining = MAX_PDF_TOTAL_UNCOMPRESSED.saturating_sub(total_uncompressed);
        let cap = MAX_PDF_STREAM_UNCOMPRESSED.min(remaining);
        if cap == 0 {
            break;
        }
        let raw_stream = &bytes[span.data_start..span.data_end];
        let Some(decoded) = decode_pdf_stream(raw_stream, filters, cap) else {
            continue;
        };
        total_uncompressed = total_uncompressed.saturating_add(decoded.len());
        if find_bytes(&decoded, b"BT", 0).is_some() {
            extract_pdf_text_from_content_stream(&decoded, &fonts, &mut out);
        }
    }

    let doc = finalize_extracted(out.buf, out.truncated, max_bytes);
    if doc.text.is_empty() {
        return Ok(ExtractedDocument {
            text: "[No extractable text found in this PDF — it may be a scanned/image-only document or use custom font encodings. If the PDF was attached to the conversation, rely on the inline visual attachment instead.]"
                .into(),
            truncated: false,
        });
    }
    Ok(doc)
}
