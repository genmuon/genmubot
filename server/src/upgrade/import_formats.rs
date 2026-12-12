//! Parsers for migrating context, rules, and chat exports from other AI tools:
//! - ChatGPT official `.zip` archive / `conversations.json` / numbered `conversations-000.json` shards
//! - Claude.ai official `.zip` archive / `conversations.json` / `memories.json`
//! - Open community migration JSON (`{ version, source, memory, instructions, conversations }`)
//! - Plain Markdown / agent rules (`CLAUDE.md`, `AGENTS.md`, `.cursorrules`, `.windsurfrules`, `*.md`, `*.txt`, `*.mdc`)
use super::{Source, EXPORT_MESSAGES};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashSet, io::Read};

/// Max JSON request size for `/api/local-chats/upgrade` and `/preview` (fits base64-encoded 20 MiB ZIP).
pub const REQUEST_LIMIT: usize = 32 * 1024 * 1024;
pub const FILE_LIMIT: usize = 20;
pub const MAX_RAW_FILE_BYTES: usize = 20 * 1024 * 1024;
/// Cumulative decompressed + plain-file byte budget across all uploaded files and ZIP entries.
pub(super) const MAX_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
const MAX_TEXT_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Matches `MEMORY_LIMIT` (1 MiB) so pasted/imported inline memory never balloons workspace disk or queue.
pub const MAX_PASTED_BYTES: usize = 1024 * 1024;
pub(super) const MAX_MEMORY_BYTES: usize = 1024 * 1024;
pub(super) const MAX_MEMORY_ITEMS: usize = 64;
const MAX_ZIP_ENTRIES: usize = 4096;
const MAX_ZIP_MATCHED_ENTRIES: usize = 64;
const TEXT_CLIP_BYTES: usize = 32 * 1024;
/// 9999-12-31 23:59:59 UTC — upper bound for sane civil-date formatting.
const MAX_SANE_UNIX_SECS: f64 = 253_402_300_799.0;

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ImportedFile {
    pub name: String,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct SkippedItem {
    pub source: String,
    pub reason: String,
    pub count: usize,
}

pub(super) struct TimestampedSource {
    pub sort_ts: i64,
    pub source: Source,
}

#[derive(Default)]
pub(super) struct ParsedFiles {
    pub sources: Vec<TimestampedSource>,
    pub memory: Vec<(String, String)>,
    pub skipped: Vec<SkippedItem>,
    pub accepted_files: usize,
    pub skipped_files: usize,
    memory_bytes: usize,
}

impl ParsedFiles {
    fn push_memory(&mut self, label: String, text: String) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.memory.len() >= MAX_MEMORY_ITEMS {
            self.skipped.push(SkippedItem {
                source: label,
                reason: "记忆资料条数超过上限".into(),
                count: 1,
            });
            return false;
        }
        if self.memory_bytes >= MAX_MEMORY_BYTES {
            self.skipped.push(SkippedItem {
                source: label,
                reason: "记忆资料总大小超过 1 MB 上限".into(),
                count: 1,
            });
            return false;
        }
        let room = MAX_MEMORY_BYTES - self.memory_bytes;
        let stored = if trimmed.len() <= room {
            trimmed.to_owned()
        } else {
            let cut = trimmed.floor_char_boundary(room);
            self.skipped.push(SkippedItem {
                source: label.clone(),
                reason: "记忆资料总大小超过 1 MB 上限，部分内容已截断".into(),
                count: 1,
            });
            if cut == 0 {
                return false;
            }
            trimmed[..cut].to_owned()
        };
        self.memory_bytes += stored.len();
        self.memory.push((label, stored));
        true
    }
}

pub(super) fn safe_label(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("import.txt");
    let cleaned: String = base
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    *c,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '`'
                )
        })
        .take(80)
        .collect();
    let trimmed = cleaned.trim_end_matches([' ', '.']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "import.txt".into()
    } else {
        trimmed.to_owned()
    }
}

fn clip_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= TEXT_CLIP_BYTES {
        return trimmed.to_owned();
    }
    format!(
        "{}…",
        &trimmed[..trimmed.floor_char_boundary(TEXT_CLIP_BYTES)]
    )
}

fn clamp_unix_secs(ts: f64) -> Option<i64> {
    if !ts.is_finite() || ts <= 0.0 || ts > MAX_SANE_UNIX_SECS {
        return None;
    }
    Some(ts as i64)
}

fn unix_to_utc(ts: f64) -> String {
    let Some(secs) = clamp_unix_secs(ts) else {
        return String::new();
    };
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    // Civil date from Unix epoch days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Parses an ISO-8601 / RFC-3339 timestamp prefix (`YYYY-MM-DD[T ]HH:MM[:SS]`) into Unix seconds.
pub(super) fn iso_to_unix(stamp: &str) -> i64 {
    let bytes = stamp.as_bytes();
    if bytes.len() < 16 {
        return 0;
    }
    let parse_u =
        |range: std::ops::Range<usize>| -> Option<i64> { stamp.get(range)?.parse::<i64>().ok() };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute)) = (
        parse_u(0..4),
        parse_u(5..7),
        parse_u(8..10),
        parse_u(11..13),
        parse_u(14..16),
    ) else {
        return 0;
    };
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
    {
        return 0;
    }
    let second = if bytes.get(16) == Some(&b':') {
        parse_u(17..19)
            .filter(|s| (0..=60).contains(s))
            .unwrap_or(0)
    } else {
        0
    };
    // Civil date to Unix epoch days (Howard Hinnant's algorithm).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    let mut secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    // Apply trailing timezone offset (`+HH:MM` / `-HH:MM`) if present.
    if let Some(tail) = stamp.get(16..) {
        if let Some(sign_pos) = tail.rfind(['+', '-']) {
            if let Some(tz) = tail.get(sign_pos..) {
                if tz.as_bytes().get(3) == Some(&b':') {
                    if let (Some(oh), Some(om)) = (
                        tz.get(1..3).and_then(|s| s.parse::<i64>().ok()),
                        tz.get(4..6).and_then(|s| s.parse::<i64>().ok()),
                    ) {
                        if (0..=23).contains(&oh) && (0..=59).contains(&om) {
                            let offset = oh * 3_600 + om * 60;
                            if tz.starts_with('+') {
                                secs -= offset;
                            } else {
                                secs += offset;
                            }
                        }
                    }
                }
            }
        }
    }
    secs.max(0)
}

fn iso_to_utc(stamp: &str) -> String {
    stamp.get(..16).unwrap_or("").replace('T', " ")
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(120)
        .collect()
}

fn looks_like_zip(name: &str, bytes: &[u8]) -> bool {
    name.to_ascii_lowercase().ends_with(".zip") || bytes.starts_with(b"PK\x03\x04")
}

fn is_conversations_json_name(base_lower: &str) -> bool {
    if base_lower == "conversations.json" {
        return true;
    }
    base_lower
        .strip_prefix("conversations-")
        .and_then(|s| s.strip_suffix(".json"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn is_text_rules_name(name: &str) -> bool {
    let lower = safe_label(name).to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "claude.md"
            | "agents.md"
            | ".cursorrules"
            | "cursorrules"
            | ".windsurfrules"
            | "windsurfrules"
            | "copilot-instructions.md"
    ) || lower.ends_with(".md")
        || lower.ends_with(".txt")
        || lower.ends_with(".mdc")
}

fn looks_like_json(name: &str, bytes: &[u8]) -> bool {
    if name.to_ascii_lowercase().ends_with(".json") {
        return true;
    }
    if is_text_rules_name(name) {
        return false;
    }
    let trimmed = bytes.iter().copied().find(|b| !b.is_ascii_whitespace());
    matches!(trimmed, Some(b'{' | b'['))
}

pub(super) fn parse_files(files: &[ImportedFile]) -> Result<ParsedFiles, String> {
    if files.len() > FILE_LIMIT {
        return Err("一次最多导入 20 个文件".into());
    }
    let mut out = ParsedFiles::default();
    let mut remaining_budget = MAX_DECOMPRESSED_BYTES;
    for file in files {
        let label = safe_label(&file.name);
        let bytes = decode_file_bytes(file)?;
        if bytes.is_empty() {
            out.skipped.push(SkippedItem {
                source: label,
                reason: "文件内容为空".into(),
                count: 1,
            });
            out.skipped_files += 1;
            continue;
        }
        if looks_like_zip(&label, &bytes) {
            parse_zip(&label, &bytes, &mut remaining_budget, &mut out)?;
        } else {
            if bytes.len() > remaining_budget {
                return Err("导入的文件过大".into());
            }
            remaining_budget = remaining_budget.saturating_sub(bytes.len());
            if looks_like_json(&label, &bytes) {
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    out.skipped.push(SkippedItem {
                        source: label,
                        reason: "文件内容不是有效 UTF-8".into(),
                        count: 1,
                    });
                    out.skipped_files += 1;
                    continue;
                };
                match parse_json_document(&label, text, &mut out) {
                    Ok(()) => out.accepted_files += 1,
                    Err(reason) => {
                        out.skipped.push(SkippedItem {
                            source: label,
                            reason,
                            count: 1,
                        });
                        out.skipped_files += 1;
                    }
                }
            } else {
                if bytes.len() > MAX_TEXT_FILE_BYTES {
                    return Err("导入的文件过大".into());
                }
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    out.skipped.push(SkippedItem {
                        source: label,
                        reason: "文件内容不是有效 UTF-8".into(),
                        count: 1,
                    });
                    out.skipped_files += 1;
                    continue;
                };
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    out.skipped.push(SkippedItem {
                        source: label,
                        reason: "文件内容为空".into(),
                        count: 1,
                    });
                    out.skipped_files += 1;
                } else if out.push_memory(label, trimmed.to_owned()) {
                    out.accepted_files += 1;
                } else {
                    out.skipped_files += 1;
                }
            }
        }
    }
    // Sort all parsed conversations across all uploaded files and ZIP shards by timestamp descending
    // before the caller applies CHAT_LIMIT, so newer chats in later shards are never dropped.
    out.sources.sort_by_key(|a| std::cmp::Reverse(a.sort_ts));
    Ok(out)
}

fn decode_file_bytes(file: &ImportedFile) -> Result<Vec<u8>, String> {
    match (&file.content, &file.content_base64) {
        (Some(text), None) => {
            if text.len() > MAX_RAW_FILE_BYTES {
                return Err("导入的文件过大".into());
            }
            Ok(text.as_bytes().to_vec())
        }
        (None, Some(b64)) => {
            // Base64 expands by ~4/3. Reject oversized encoded payloads before decoding.
            if b64.len() > MAX_RAW_FILE_BYTES.saturating_mul(4) / 3 + 16 {
                return Err("导入的文件过大".into());
            }
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|_| "导入的文件内容无效".to_owned())?;
            if decoded.len() > MAX_RAW_FILE_BYTES {
                return Err("导入的文件过大".into());
            }
            Ok(decoded)
        }
        _ => Err("导入的文件内容无效".into()),
    }
}

/// Bounded Central-Directory ZIP reader built directly on `flate2` (zero extra dependencies).
fn parse_zip(
    zip_label: &str,
    zip: &[u8],
    remaining_budget: &mut usize,
    out: &mut ParsedFiles,
) -> Result<(), String> {
    let le = |at: usize, bytes: usize| -> Option<usize> {
        let field = zip.get(at..at.checked_add(bytes)?)?;
        Some(field.iter().rev().fold(0usize, |n, b| n << 8 | *b as usize))
    };
    let last = zip
        .len()
        .checked_sub(22)
        .ok_or_else(|| "导入的文件内容无效".to_owned())?;
    let end = (last.saturating_sub(65_535)..=last)
        .rev()
        .find(|&at| {
            zip.get(at..at + 4) == Some(b"PK\x05\x06")
                && le(at + 20, 2).is_some_and(|comment_len| {
                    at.checked_add(22).and_then(|n| n.checked_add(comment_len)) == Some(zip.len())
                })
        })
        .ok_or_else(|| "导入的文件内容无效".to_owned())?;
    let raw_total_entries = le(end + 10, 2).ok_or_else(|| "导入的文件内容无效".to_owned())?;
    let cd_size = le(end + 12, 4).ok_or_else(|| "导入的文件内容无效".to_owned())?;
    let cd_offset = le(end + 16, 4).ok_or_else(|| "导入的文件内容无效".to_owned())?;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&e| e <= end)
        .ok_or_else(|| "导入的文件内容无效".to_owned())?;
    if raw_total_entries > MAX_ZIP_ENTRIES {
        let overflow = raw_total_entries - MAX_ZIP_ENTRIES;
        out.skipped.push(SkippedItem {
            source: zip_label.to_owned(),
            reason: format!("压缩包条目超过 {MAX_ZIP_ENTRIES} 个上限，已忽略其余条目"),
            count: overflow,
        });
        out.skipped_files += overflow;
    }
    let total_entries = raw_total_entries.min(MAX_ZIP_ENTRIES);
    let mut at = cd_offset;
    let before_sources = out.sources.len();
    let before_memory = out.memory.len();
    let before_skipped = out.skipped.len();
    let mut matched_entries = 0usize;
    let mut text_docs_added = 0usize;
    let mut seen_ranges: Vec<(usize, usize)> = Vec::new();

    for _ in 0..total_entries {
        if at.checked_add(4).and_then(|e| zip.get(at..e)) != Some(b"PK\x01\x02") {
            return Err("导入的文件内容无效".into());
        }
        let (Some(method), Some(crc)) = (
            at.checked_add(10).and_then(|i| le(i, 2)),
            at.checked_add(16).and_then(|i| le(i, 4)),
        ) else {
            return Err("导入的文件内容无效".into());
        };
        let (Some(packed_len), Some(unpacked_len)) = (
            at.checked_add(20).and_then(|i| le(i, 4)),
            at.checked_add(24).and_then(|i| le(i, 4)),
        ) else {
            return Err("导入的文件内容无效".into());
        };
        let (Some(named), Some(extra), Some(comment)) = (
            at.checked_add(28).and_then(|i| le(i, 2)),
            at.checked_add(30).and_then(|i| le(i, 2)),
            at.checked_add(32).and_then(|i| le(i, 2)),
        ) else {
            return Err("导入的文件内容无效".into());
        };
        let Some(name_start) = at.checked_add(46) else {
            return Err("导入的文件内容无效".into());
        };
        let Some(name_end) = name_start.checked_add(named) else {
            return Err("导入的文件内容无效".into());
        };
        let Some(next_at) = name_end
            .checked_add(extra)
            .and_then(|n| n.checked_add(comment))
            .filter(|&n| n <= cd_end)
        else {
            return Err("导入的文件内容无效".into());
        };

        let Some(raw_name) = zip.get(name_start..name_end) else {
            return Err("导入的文件内容无效".into());
        };
        let Ok(entry_name) = std::str::from_utf8(raw_name) else {
            out.skipped.push(SkippedItem {
                source: zip_label.to_owned(),
                reason: "跳过文件名不是有效 UTF-8 的压缩包条目".into(),
                count: 1,
            });
            out.skipped_files += 1;
            at = next_at;
            continue;
        };
        let normalized = entry_name.replace('\\', "/");
        let is_dir = normalized.ends_with('/');
        let is_macosx = normalized.starts_with("__MACOSX/") || normalized.contains("/__MACOSX/");
        let entry_label = safe_label(&normalized);
        let base_lower = entry_label.to_ascii_lowercase();
        let wanted_json = !is_dir
            && !is_macosx
            && (is_conversations_json_name(&base_lower)
                || matches!(
                    base_lower.as_str(),
                    "memories.json" | "genmubot-migration.json"
                ));
        let wanted_text = !wanted_json && !is_dir && !is_macosx && is_text_rules_name(&base_lower);

        if (wanted_json || wanted_text) && unpacked_len > 0 {
            if matched_entries >= MAX_ZIP_MATCHED_ENTRIES {
                out.skipped.push(SkippedItem {
                    source: entry_label,
                    reason: format!("压缩包内可导入文件超过 {MAX_ZIP_MATCHED_ENTRIES} 个上限"),
                    count: 1,
                });
                out.skipped_files += 1;
                at = next_at;
                continue;
            }
            if wanted_text && text_docs_added >= FILE_LIMIT {
                out.skipped.push(SkippedItem {
                    source: entry_label,
                    reason: format!("压缩包内文本规则文件超过 {FILE_LIMIT} 个上限"),
                    count: 1,
                });
                out.skipped_files += 1;
                at = next_at;
                continue;
            }
            let entry_cap = if wanted_json {
                *remaining_budget
            } else {
                MAX_TEXT_FILE_BYTES.min(*remaining_budget)
            };
            if unpacked_len > entry_cap {
                return Err("导入的文件过大".into());
            }
            let Some(local) = at.checked_add(42).and_then(|i| le(i, 4)) else {
                return Err("导入的文件内容无效".into());
            };
            if local.checked_add(4).and_then(|e| zip.get(local..e)) != Some(b"PK\x03\x04") {
                return Err("导入的文件内容无效".into());
            }
            let Some(data_start) = local
                .checked_add(30)
                .and_then(|n| n.checked_add(le(local.checked_add(26)?, 2)?))
                .and_then(|n| n.checked_add(le(local.checked_add(28)?, 2)?))
            else {
                return Err("导入的文件内容无效".into());
            };
            let Some(data_end) = data_start
                .checked_add(packed_len)
                .filter(|&e| e <= cd_offset)
            else {
                return Err("导入的文件内容无效".into());
            };
            if seen_ranges
                .iter()
                .any(|&(start, stop)| local < stop && start < data_end)
            {
                return Err("导入的文件内容无效".into());
            }
            seen_ranges.push((local, data_end));
            let Some(packed) = zip.get(data_start..data_end) else {
                return Err("导入的文件内容无效".into());
            };
            let mut extracted = Vec::with_capacity(unpacked_len.min(1024 * 1024));
            match method {
                0 => {
                    if packed.len() > entry_cap {
                        return Err("导入的文件过大".into());
                    }
                    if packed_len != unpacked_len {
                        return Err("导入的文件内容无效".into());
                    }
                    extracted.extend_from_slice(packed);
                }
                8 => {
                    let decoder = flate2::read::DeflateDecoder::new(packed);
                    decoder
                        .take(entry_cap as u64 + 1)
                        .read_to_end(&mut extracted)
                        .map_err(|_| "导入的文件内容无效".to_owned())?;
                }
                _ => return Err("导入的文件内容无效".into()),
            }
            if extracted.len() > entry_cap {
                return Err("导入的文件过大".into());
            }
            let mut sum = flate2::Crc::new();
            sum.update(&extracted);
            if extracted.len() != unpacked_len || sum.sum() as usize != crc {
                return Err("导入的文件内容无效".into());
            }
            *remaining_budget = remaining_budget.saturating_sub(extracted.len());
            matched_entries += 1;

            let Ok(text) = std::str::from_utf8(&extracted) else {
                out.skipped.push(SkippedItem {
                    source: entry_label,
                    reason: "文件内容不是有效 UTF-8".into(),
                    count: 1,
                });
                out.skipped_files += 1;
                at = next_at;
                continue;
            };
            if wanted_json {
                match parse_json_document(&entry_label, text, out) {
                    Ok(()) => out.accepted_files += 1,
                    Err(reason) => {
                        out.skipped.push(SkippedItem {
                            source: entry_label,
                            reason,
                            count: 1,
                        });
                        out.skipped_files += 1;
                    }
                }
            } else {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if out.push_memory(entry_label, trimmed.to_owned()) {
                        text_docs_added += 1;
                        out.accepted_files += 1;
                    } else {
                        out.skipped_files += 1;
                    }
                }
            }
        }
        at = next_at;
    }

    if out.sources.len() == before_sources
        && out.memory.len() == before_memory
        && out.skipped.len() == before_skipped
    {
        out.skipped.push(SkippedItem {
            source: zip_label.to_owned(),
            reason: "这个压缩包里没有找到可导入的对话或记忆文件".into(),
            count: 1,
        });
        out.skipped_files += 1;
    }
    Ok(())
}

fn parse_json_document(label: &str, text: &str, out: &mut ParsedFiles) -> Result<(), String> {
    let value: Value = serde_json::from_str(text).map_err(|_| "导入的文件内容无效".to_owned())?;
    if try_parse_community_schema(label, &value, out) {
        return Ok(());
    }
    if try_parse_chatgpt_conversations(&value, out) {
        return Ok(());
    }
    if try_parse_claude_conversations(&value, out) {
        return Ok(());
    }
    if try_parse_claude_memories(label, &value, out) {
        return Ok(());
    }
    Err("不支持这个 JSON 文件的格式".into())
}

/// Community standard JSON schema (`genmubot-migration`):
/// `{ "version": 1, "source": "chatgpt", "memory": "...", "instructions": "...", "conversations": [{ "title": "...", "messages": [{ "role": "user"|"assistant", "text": "...", "at": "..." }] }] }`
fn try_parse_community_schema(label: &str, value: &Value, out: &mut ParsedFiles) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let has_conversations = obj.get("conversations").is_some_and(Value::is_array);
    let has_memory = obj.get("memory").is_some_and(Value::is_string);
    let has_instructions = obj.get("instructions").is_some_and(Value::is_string);
    if !has_conversations && !has_memory && !has_instructions {
        return false;
    }
    let provider = obj
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            s.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(24)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "import".into());

    let mut added = false;
    let mut mem_sections = Vec::new();
    if let Some(instructions) = obj.get("instructions").and_then(Value::as_str) {
        let trimmed = instructions.trim();
        if !trimmed.is_empty() {
            mem_sections.push(format!("# 规则与偏好\n\n{trimmed}"));
        }
    }
    if let Some(memory) = obj.get("memory").and_then(Value::as_str) {
        let trimmed = memory.trim();
        if !trimmed.is_empty() {
            mem_sections.push(format!("# 记忆\n\n{trimmed}"));
        }
    }
    if !mem_sections.is_empty() && out.push_memory(label.to_owned(), mem_sections.join("\n\n")) {
        added = true;
    }

    if let Some(conversations) = obj.get("conversations").and_then(Value::as_array) {
        for conv in conversations {
            let mut messages = Vec::new();
            let mut last_ts = 0i64;
            for msg in conv["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .take(EXPORT_MESSAGES)
            {
                let role = match msg["role"].as_str().unwrap_or("") {
                    "user" | "human" => "user",
                    "assistant" | "model" | "ai" => "assistant",
                    _ => continue,
                };
                let text = msg["text"]
                    .as_str()
                    .or_else(|| msg["content"].as_str())
                    .unwrap_or("");
                let clipped = clip_text(text);
                if clipped.is_empty() {
                    continue;
                }
                let raw_at = msg["at"].as_str().unwrap_or("");
                let ts = iso_to_unix(raw_at);
                if ts > last_ts {
                    last_ts = ts;
                }
                let at = iso_to_utc(raw_at);
                messages.push(json!({"role": role, "text": clipped, "at": at}));
            }
            if messages.is_empty() {
                continue;
            }
            let sort_ts = conv
                .get("updated_at")
                .or_else(|| conv.get("created_at"))
                .and_then(|v| {
                    v.as_str()
                        .map(iso_to_unix)
                        .or_else(|| v.as_f64().and_then(clamp_unix_secs))
                })
                .filter(|&t| t > 0)
                .unwrap_or(last_ts);
            let title = conv["title"]
                .as_str()
                .map(first_line)
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| first_line(messages[0]["text"].as_str().unwrap_or("")));
            out.sources.push(TimestampedSource {
                sort_ts,
                source: Source {
                    provider: provider.clone(),
                    title,
                    cwd: None,
                    messages,
                },
            });
            added = true;
        }
    }
    added
}

/// ChatGPT official `conversations.json` (and numbered `conversations-000.json` shards):
/// array of `{ title, create_time, update_time, current_node, mapping: { id: { parent, message } } }`.
fn try_parse_chatgpt_conversations(value: &Value, out: &mut ParsedFiles) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    if !items
        .iter()
        .any(|item| item.get("mapping").is_some_and(Value::is_object))
    {
        return false;
    }
    for conv in items {
        let Some(mapping) = conv.get("mapping").and_then(Value::as_object) else {
            continue;
        };
        let mut chain: Vec<&Value> = Vec::new();
        if let Some(mut node_id) = conv.get("current_node").and_then(Value::as_str) {
            let mut seen = HashSet::new();
            while seen.insert(node_id) {
                let Some(node) = mapping.get(node_id) else {
                    break;
                };
                chain.push(node);
                match node.get("parent").and_then(Value::as_str) {
                    Some(parent) => node_id = parent,
                    None => break,
                }
            }
            chain.reverse();
        } else {
            let mut nodes: Vec<(f64, &Value)> = mapping
                .values()
                .map(|node| {
                    let ts = node
                        .pointer("/message/create_time")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    (ts, node)
                })
                .collect();
            nodes.sort_by(|a, b| a.0.total_cmp(&b.0));
            chain = nodes.into_iter().map(|(_, n)| n).collect();
        }

        let mut messages = Vec::new();
        for node in chain {
            if messages.len() >= EXPORT_MESSAGES {
                break;
            }
            let Some(message) = node.get("message").filter(|m| m.is_object()) else {
                continue;
            };
            let role = match message.pointer("/author/role").and_then(Value::as_str) {
                Some("user") => "user",
                Some("assistant") => "assistant",
                _ => continue,
            };
            let text = extract_chatgpt_content(message.get("content"));
            let clipped = clip_text(&text);
            if clipped.is_empty() {
                continue;
            }
            let at = message
                .get("create_time")
                .and_then(Value::as_f64)
                .map(unix_to_utc)
                .unwrap_or_default();
            messages.push(json!({"role": role, "text": clipped, "at": at}));
        }
        if messages.is_empty() {
            continue;
        }
        let sort_ts = conv
            .get("update_time")
            .and_then(Value::as_f64)
            .and_then(clamp_unix_secs)
            .or_else(|| {
                conv.get("create_time")
                    .and_then(Value::as_f64)
                    .and_then(clamp_unix_secs)
            })
            .unwrap_or(0);
        let title = conv
            .get("title")
            .and_then(Value::as_str)
            .map(first_line)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| first_line(messages[0]["text"].as_str().unwrap_or("")));
        out.sources.push(TimestampedSource {
            sort_ts,
            source: Source {
                provider: "chatgpt".into(),
                title,
                cwd: None,
                messages,
            },
        });
    }
    true
}

fn extract_chatgpt_content(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(parts) = content.get("parts").and_then(Value::as_array) {
        let texts: Vec<&str> = parts
            .iter()
            .filter_map(|part| {
                part.as_str()
                    .or_else(|| part.get("text").and_then(Value::as_str))
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !texts.is_empty() {
            return texts.join("\n");
        }
    }
    content
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// Claude.ai official `conversations.json`: array of `{ name, updated_at, chat_messages: [{ sender, text, content, created_at }] }`.
fn try_parse_claude_conversations(value: &Value, out: &mut ParsedFiles) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    if !items
        .iter()
        .any(|item| item.get("chat_messages").is_some_and(Value::is_array))
    {
        return false;
    }
    for conv in items {
        let Some(chat_messages) = conv.get("chat_messages").and_then(Value::as_array) else {
            continue;
        };
        let mut messages = Vec::new();
        for msg in chat_messages.iter().take(EXPORT_MESSAGES) {
            let role = match msg.get("sender").and_then(Value::as_str) {
                Some("human" | "user") => "user",
                Some("assistant") => "assistant",
                _ => continue,
            };
            let raw_text = extract_claude_message_text(msg);
            let clipped = clip_text(&raw_text);
            if clipped.is_empty() {
                continue;
            }
            let at = msg
                .get("created_at")
                .and_then(Value::as_str)
                .map(iso_to_utc)
                .unwrap_or_default();
            messages.push(json!({"role": role, "text": clipped, "at": at}));
        }
        if messages.is_empty() {
            continue;
        }
        let sort_ts = conv
            .get("updated_at")
            .and_then(Value::as_str)
            .or_else(|| conv.get("created_at").and_then(Value::as_str))
            .map(iso_to_unix)
            .unwrap_or(0);
        let title = conv
            .get("name")
            .and_then(Value::as_str)
            .map(first_line)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| first_line(messages[0]["text"].as_str().unwrap_or("")));
        out.sources.push(TimestampedSource {
            sort_ts,
            source: Source {
                provider: "claude-web".into(),
                title,
                cwd: None,
                messages,
            },
        });
    }
    true
}

fn extract_claude_message_text(msg: &Value) -> String {
    if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
        let parts: Vec<&str> = blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    msg.get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn collect_memory_obj(obj: &serde_json::Map<String, Value>, lines: &mut Vec<String>) {
    if let Some(text) = obj.get("conversations_memory").and_then(Value::as_str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            lines.push(format!("## 对话记忆\n\n{trimmed}"));
        }
    }
    if let Some(projects) = obj.get("project_memories").and_then(Value::as_object) {
        for (proj, body) in projects {
            if let Some(text) = body.as_str().map(str::trim).filter(|t| !t.is_empty()) {
                lines.push(format!("## 项目记忆 · {proj}\n\n{text}"));
            }
        }
    }
    for key in ["memory", "content", "text"] {
        if let Some(text) = obj.get(key).and_then(Value::as_str) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                lines.push(format!("- {trimmed}"));
            }
            break;
        }
    }
}

/// Claude.ai `memories.json`: either `{ conversations_memory, project_memories }` or an array of memory objects/strings.
fn try_parse_claude_memories(label: &str, value: &Value, out: &mut ParsedFiles) -> bool {
    let mut lines = Vec::new();
    match value {
        Value::Object(obj) => collect_memory_obj(obj, &mut lines),
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::String(s) if !s.trim().is_empty() => {
                        lines.push(format!("- {}", s.trim()));
                    }
                    Value::Object(obj) => collect_memory_obj(obj, &mut lines),
                    _ => {}
                }
            }
        }
        _ => return false,
    }

    if lines.is_empty() {
        return false;
    }
    let body = format!("# 导入的记忆\n\n{}", lines.join("\n\n"));
    let _ = out.push_memory(label.to_owned(), body);
    true
}
