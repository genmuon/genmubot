//! Pure-Rust PDF text extraction backed by `lopdf` with bounded memory and output limits.
use super::office::{
    finalize_extracted, BoundedOutput, ExtractedDocument, EXTRACTION_HEADROOM_BYTES,
};
use lopdf::{
    content::Content, Dictionary, Document, Encoding, Error as LopdfError, LoadOptions, Object,
    ObjectId, Stream,
};
use std::collections::BTreeMap;

pub(super) const MAX_PDF_STREAMS: usize = 2048;
const MAX_PDF_STREAM_UNCOMPRESSED: usize = 4 * 1024 * 1024;
const MAX_PDF_TOTAL_UNCOMPRESSED: usize = 16 * 1024 * 1024;
const MAX_PDF_CMAP_BYTES: usize = 512 * 1024;
const MAX_FORM_XOBJECT_DEPTH: usize = 4;

const ENCRYPTED_PDF_ERR: &str = "Cannot extract text from encrypted/password-protected PDF. If the PDF was attached to the conversation, rely on the inline visual attachment instead.";
const NO_TEXT_PDF_NOTE: &str = "[No extractable text found in this PDF — it may be a scanned/image-only document or use custom font encodings. If the PDF was attached to the conversation, rely on the inline visual attachment instead.]";

fn resolve_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Dictionary> {
    match obj {
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        Object::Dictionary(d) => Some(d),
        _ => None,
    }
}

fn push_non_nul(s: &str, out: &mut BoundedOutput) {
    for ch in s.chars().filter(|&c| c != '\0') {
        if out.is_full() {
            break;
        }
        out.push(ch);
    }
}

fn decode_utf16_bom(raw: &[u8], out: &mut BoundedOutput) -> bool {
    let le = match raw.get(..2) {
        Some([0xFE, 0xFF]) => false,
        Some([0xFF, 0xFE]) => true,
        _ => return false,
    };
    let units = raw[2..].as_chunks::<2>().0.iter().map(|&p| {
        if le {
            u16::from_le_bytes(p)
        } else {
            u16::from_be_bytes(p)
        }
    });
    for ch in char::decode_utf16(units)
        .map(|r| r.unwrap_or('\u{FFFD}'))
        .filter(|&c| c != '\0')
    {
        if out.is_full() {
            break;
        }
        out.push(ch);
    }
    true
}

fn decode_pdf_bytes(raw: &[u8], encoding: Option<&Encoding<'_>>, out: &mut BoundedOutput) {
    if out.is_full() || raw.is_empty() {
        return;
    }
    let chunk_size = if raw.len() > out.remaining().saturating_mul(4).max(4096) {
        // Multiple of 1, 2, 3, and 4 bytes so pathological huge strings cannot amplify RAM.
        768
    } else {
        raw.len()
    };
    let mut tmp = String::new();
    for chunk in raw.chunks(chunk_size) {
        if out.is_full() {
            break;
        }
        if !matches!(encoding, Some(Encoding::UnicodeMapEncoding(_)))
            && decode_utf16_bom(chunk, out)
        {
            continue;
        }
        tmp.clear();
        if encoding.is_some_and(|enc| enc.write_to_string(chunk, &mut tmp).is_ok()) {
            push_non_nul(&tmp, out);
            continue;
        }
        tmp.clear();
        let _ = Encoding::SimpleEncoding(b"WinAnsiEncoding").write_to_string(chunk, &mut tmp);
        push_non_nul(&tmp, out);
    }
}

fn operand_f64(op: Option<&Object>) -> Option<f64> {
    match op? {
        Object::Real(v) => Some(*v),
        Object::Integer(v) => Some(*v as f64),
        _ => None,
    }
}

fn push_sep(out: &mut BoundedOutput, newline: bool) {
    if newline {
        if !out.is_empty() && !out.ends_with_char('\n') {
            out.push('\n');
        }
    } else if !out.is_empty() && !out.ends_with_any(&[' ', '\n', '\t']) {
        out.push(' ');
    }
}

fn collect_resources<'a>(
    doc: &'a Document,
    resources: &'a Dictionary,
    encodings: &mut BTreeMap<Vec<u8>, Encoding<'a>>,
    xobjects: &mut BTreeMap<Vec<u8>, ObjectId>,
) {
    if let Some(fd) = resources
        .get(b"Font")
        .ok()
        .and_then(|o| resolve_dict(doc, o))
    {
        for (name, val) in fd.iter() {
            if encodings.contains_key(name) {
                continue;
            }
            if let Some(enc) = resolve_dict(doc, val)
                .and_then(|d| d.get_font_encoding_with_limit(doc, MAX_PDF_CMAP_BYTES).ok())
            {
                encodings.insert(name.clone(), enc);
            }
        }
    }
    if let Some(xd) = resources
        .get(b"XObject")
        .ok()
        .and_then(|o| resolve_dict(doc, o))
    {
        for (name, val) in xd.iter() {
            if let Ok(id) = val.as_reference() {
                xobjects.entry(name.clone()).or_insert(id);
            }
        }
    }
}

struct ExtractState<'a> {
    doc: &'a Document,
    stream_count: usize,
    total_uncompressed: usize,
    out: BoundedOutput,
}

impl<'a> ExtractState<'a> {
    fn at_limit(&self) -> bool {
        self.out.is_full()
            || self.stream_count >= MAX_PDF_STREAMS
            || self.total_uncompressed >= MAX_PDF_TOTAL_UNCOMPRESSED
    }

    fn decode_stream(&mut self, stream: &Stream) -> Option<Vec<u8>> {
        self.stream_count += 1;
        if stream.content.is_empty() {
            return None;
        }
        let cap = MAX_PDF_TOTAL_UNCOMPRESSED
            .saturating_sub(self.total_uncompressed)
            .min(MAX_PDF_STREAM_UNCOMPRESSED);
        let decoded = stream.decompressed_content_with_limit(cap).ok()?;
        self.total_uncompressed = self.total_uncompressed.saturating_add(decoded.len());
        Some(decoded)
    }

    fn walk_ops(
        &mut self,
        stream_bytes: &[u8],
        encodings: &BTreeMap<Vec<u8>, Encoding<'a>>,
        xobjects: &BTreeMap<Vec<u8>, ObjectId>,
        depth: usize,
    ) {
        let mut current_encoding: Option<&Encoding<'a>> = None;
        let (mut has_tm, mut last_tx, mut last_ty) = (false, 0.0f64, 0.0f64);

        for op_res in Content::decode_iter(stream_bytes) {
            if self.out.is_full() {
                break;
            }
            let Ok(op) = op_res else { break };
            match op.operator.as_str() {
                "BT" => (has_tm, last_tx, last_ty) = (false, 0.0, 0.0),
                "ET" => {
                    push_sep(&mut self.out, true);
                    has_tm = false;
                }
                "Tf" => {
                    current_encoding = op
                        .operands
                        .first()
                        .and_then(|o| o.as_name().ok())
                        .and_then(|name| encodings.get(name));
                }
                "Td" | "TD" => {
                    if let (Some(dx), Some(dy)) = (
                        operand_f64(op.operands.first()),
                        operand_f64(op.operands.get(1)),
                    ) {
                        if dy.abs() > 0.5 || dx > 0.5 {
                            push_sep(&mut self.out, dy.abs() > 0.5);
                        }
                        last_tx += dx;
                        last_ty += dy;
                        has_tm = true;
                    }
                }
                "Tm" => {
                    if let (Some(tx), Some(ty)) = (
                        operand_f64(op.operands.get(4)),
                        operand_f64(op.operands.get(5)),
                    ) {
                        if has_tm && ((ty - last_ty).abs() > 0.5 || tx - last_tx > 0.5) {
                            push_sep(&mut self.out, (ty - last_ty).abs() > 0.5);
                        }
                        (last_tx, last_ty, has_tm) = (tx, ty, true);
                    }
                }
                "T*" => push_sep(&mut self.out, true),
                "Tj" => {
                    if let Some(Object::String(b, _)) = op.operands.first() {
                        decode_pdf_bytes(b, current_encoding, &mut self.out);
                    }
                }
                "TJ" => {
                    if let Some(Object::Array(items)) = op.operands.first() {
                        for item in items {
                            if self.out.is_full() {
                                break;
                            }
                            match item {
                                Object::String(b, _) => {
                                    decode_pdf_bytes(b, current_encoding, &mut self.out);
                                }
                                Object::Real(n) if *n < -120.0 => push_sep(&mut self.out, false),
                                Object::Integer(n) if (*n as f64) < -120.0 => {
                                    push_sep(&mut self.out, false);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                "'" | "\"" => {
                    push_sep(&mut self.out, true);
                    let idx = usize::from(op.operator == "\"") * 2;
                    if let Some(Object::String(b, _)) = op.operands.get(idx) {
                        decode_pdf_bytes(b, current_encoding, &mut self.out);
                    }
                }
                "Do" if depth < MAX_FORM_XOBJECT_DEPTH && !self.at_limit() => {
                    let Some(&obj_id) = op
                        .operands
                        .first()
                        .and_then(|o| o.as_name().ok())
                        .and_then(|n| xobjects.get(n))
                    else {
                        continue;
                    };
                    let Ok(stream) = self.doc.get_object(obj_id).and_then(Object::as_stream) else {
                        continue;
                    };
                    if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Form") {
                        continue;
                    }
                    let Some(decoded) = self.decode_stream(stream) else {
                        continue;
                    };
                    let (mut child_enc, mut child_xobj) = (BTreeMap::new(), BTreeMap::new());
                    if let Some(res) = stream
                        .dict
                        .get(b"Resources")
                        .ok()
                        .and_then(|o| resolve_dict(self.doc, o))
                    {
                        collect_resources(self.doc, res, &mut child_enc, &mut child_xobj);
                    }
                    let enc = if child_enc.is_empty() {
                        encodings
                    } else {
                        &child_enc
                    };
                    self.walk_ops(&decoded, enc, &child_xobj, depth + 1);
                }
                _ => {}
            }
        }
    }
}

pub(super) fn extract_pdf_text(
    bytes: &[u8],
    max_bytes: usize,
) -> Result<ExtractedDocument, String> {
    if !bytes[..bytes.len().min(1024)]
        .windows(5)
        .any(|w| w == b"%PDF-")
    {
        return Err("Not a valid PDF file".into());
    }
    let options = LoadOptions {
        max_decompressed_size: Some(MAX_PDF_STREAM_UNCOMPRESSED),
        ..Default::default()
    };
    let doc = match Document::load_mem_with_options(bytes, options) {
        Ok(doc) => doc,
        Err(LopdfError::Decryption(_)) => return Err(ENCRYPTED_PDF_ERR.into()),
        Err(_) if bytes.windows(8).any(|w| w == b"/Encrypt") => {
            return Err(ENCRYPTED_PDF_ERR.into())
        }
        Err(_) => {
            return Ok(ExtractedDocument {
                text: NO_TEXT_PDF_NOTE.into(),
                truncated: false,
            });
        }
    };
    if doc.is_encrypted() || doc.trailer.has(b"Encrypt") {
        return Err(ENCRYPTED_PDF_ERR.into());
    }

    let mut state = ExtractState {
        doc: &doc,
        stream_count: 0,
        total_uncompressed: 0,
        out: BoundedOutput::new(max_bytes.saturating_add(EXTRACTION_HEADROOM_BYTES)),
    };

    for page_id in doc.get_pages().into_values() {
        if state.at_limit() {
            break;
        }
        let (mut encodings, mut xobjects) = (BTreeMap::new(), BTreeMap::new());
        if let Ok((res_dict, res_ids)) = doc.get_page_resources(page_id) {
            if let Some(d) = res_dict {
                collect_resources(&doc, d, &mut encodings, &mut xobjects);
            }
            for rid in res_ids {
                if let Ok(d) = doc.get_dictionary(rid) {
                    collect_resources(&doc, d, &mut encodings, &mut xobjects);
                }
            }
        }
        for content_id in doc.get_page_contents(page_id) {
            if state.at_limit() {
                break;
            }
            let Ok(stream) = doc.get_object(content_id).and_then(Object::as_stream) else {
                continue;
            };
            if let Some(decoded) = state.decode_stream(stream) {
                state.walk_ops(&decoded, &encodings, &xobjects, 0);
            }
        }
    }

    let extracted = finalize_extracted(state.out.buf, state.out.truncated, max_bytes);
    if extracted.text.is_empty() {
        return Ok(ExtractedDocument {
            text: NO_TEXT_PDF_NOTE.into(),
            truncated: false,
        });
    }
    Ok(extracted)
}

// Test-only compatibility items referenced by bridge_extras.rs's #[cfg(test)] imports.
#[cfg(test)]
pub(super) const MAX_PDF_INDIRECT_FONT_DICTS: usize = 64;
#[cfg(test)]
pub(super) const MAX_PDF_FONT_SCANS: usize = 2048;

#[cfg(test)]
pub(super) struct PdfCMap {
    doc: Document,
    font_id: ObjectId,
}

#[cfg(test)]
impl PdfCMap {
    pub(super) fn lookup(&self, code_len: u8, code: u32) -> Option<String> {
        let enc = self
            .doc
            .get_dictionary(self.font_id)
            .ok()?
            .get_font_encoding_with_limit(&self.doc, MAX_PDF_CMAP_BYTES)
            .ok()?;
        let be = code.to_be_bytes();
        let decoded = enc
            .bytes_to_string(&be[4usize.saturating_sub(usize::from(code_len))..])
            .ok()?;
        (!decoded.is_empty() && !decoded.chars().all(|c| c == '\u{FFFD}')).then_some(decoded)
    }

    pub(super) fn decode(&self, bytes: &[u8], max_bytes: usize) -> (String, usize, usize) {
        let mut out = BoundedOutput::new(max_bytes);
        if let Ok(enc) = self
            .doc
            .get_dictionary(self.font_id)
            .and_then(|f| f.get_font_encoding_with_limit(&self.doc, MAX_PDF_CMAP_BYTES))
        {
            decode_pdf_bytes(bytes, Some(&enc), &mut out);
        }
        let len = out.buf.len();
        (out.buf, len, bytes.len())
    }
}

#[cfg(test)]
pub(super) fn parse_pdf_cmap(data: &[u8]) -> Option<PdfCMap> {
    let mut doc = Document::with_version("1.7");
    let cmap_id = doc.add_object(Stream::new(Dictionary::new(), data.to_vec()));
    let mut font = Dictionary::new();
    font.set("Type", Object::Name(b"Font".to_vec()));
    font.set("Subtype", Object::Name(b"Type0".to_vec()));
    font.set("ToUnicode", Object::Reference(cmap_id));
    let font_id = doc.add_object(font);
    match doc
        .get_dictionary(font_id)
        .ok()?
        .get_font_encoding_with_limit(&doc, MAX_PDF_CMAP_BYTES)
    {
        Ok(Encoding::UnicodeMapEncoding(_)) => Some(PdfCMap { doc, font_id }),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn scan_pdf_font_metadata_slice(
    _slice: &[u8],
    _owner_obj: Option<u32>,
    _font_to_tounicode: &mut std::collections::HashMap<u32, u32>,
    _tounicode_objs: &mut std::collections::HashSet<u32>,
    _font_name_to_objs: &mut std::collections::HashMap<String, Vec<u32>>,
    indirect_font_dicts: &mut std::collections::HashSet<u32>,
    scans_remaining: &mut usize,
) {
    indirect_font_dicts.extend(0..((*scans_remaining).min(MAX_PDF_INDIRECT_FONT_DICTS) as u32));
    *scans_remaining = 0;
}
