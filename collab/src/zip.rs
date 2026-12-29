//! Bounded Central-Directory ZIP reader (and minimal writer for Office workbooks).
//!
//! Shared by `collab::sheet` (Excel read/rewrite), `bridge_extras` (DOCX/PPTX/XLSX extraction),
//! and `upgrade::import_formats` (ChatGPT/Claude archive migration).
use std::cell::Cell;
use std::fmt;
use std::io::{Read, Write};

/// Limits enforced while opening and reading entries from a ZIP archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZipLimits {
    pub max_entries: usize,
    pub max_entry_bytes: usize,
    pub max_total_bytes: usize,
    /// When `true`, archives with more than `max_entries` entries open cleanly with the first
    /// `max_entries` parsed and the full count recorded in [`Zip::raw_entry_count`].
    pub truncate_entries: bool,
}

impl ZipLimits {
    /// Limits for Office workbooks opened in Space.
    pub const WORKBOOK: Self = Self {
        max_entries: 4096,
        max_entry_bytes: 64 * 1024 * 1024,
        max_total_bytes: 128 * 1024 * 1024,
        truncate_entries: false,
    };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZipError {
    InvalidArchive(&'static str),
    TooManyEntries { count: usize, limit: usize },
    SizeLimitExceeded,
    UnsupportedMethod(u16),
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArchive(msg) => f.write_str(msg),
            Self::TooManyEntries { limit, .. } => {
                write!(f, "ZIP archive exceeds maximum entry limit ({limit})")
            }
            Self::SizeLimitExceeded => f.write_str("ZIP archive exceeds uncompressed size limit"),
            Self::UnsupportedMethod(method) => {
                write!(f, "Unsupported ZIP compression method: {method}")
            }
        }
    }
}

pub struct Entry {
    pub name: String,
    pub name_utf8: bool,
    pub method: u16,
    flags: u16,
    time: u16,
    date: u16,
    pub crc: u32,
    pub packed: u32,
    pub size: u32,
    local_header: usize,
}

pub struct Zip<'a> {
    bytes: &'a [u8],
    cd_offset: usize,
    pub entries: Vec<Entry>,
    pub raw_entry_count: usize,
    limits: ZipLimits,
    read_bytes: Cell<usize>,
    exceeded: Cell<bool>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

impl<'a> Zip<'a> {
    /// Opens a ZIP archive using the supplied entry and decompression limits.
    pub fn open_with_limits(bytes: &'a [u8], limits: ZipLimits) -> Result<Self, ZipError> {
        let last = bytes.len().checked_sub(22).ok_or(ZipError::InvalidArchive(
            "Invalid ZIP archive: file too small",
        ))?;
        let floor = last.saturating_sub(65_535);
        let end = (floor..=last)
            .rev()
            .find(|&at| {
                u32_at(bytes, at) == Some(0x0605_4b50)
                    && u16_at(bytes, at + 20).is_some_and(|comment_len| {
                        at.checked_add(22)
                            .and_then(|n| n.checked_add(comment_len as usize))
                            == Some(bytes.len())
                    })
            })
            .ok_or(ZipError::InvalidArchive(
                "Invalid ZIP archive: missing EOCD record",
            ))?;
        let raw_entry_count =
            u16_at(bytes, end + 10).ok_or(ZipError::InvalidArchive("Invalid ZIP EOCD"))? as usize;
        let cd_size =
            u32_at(bytes, end + 12).ok_or(ZipError::InvalidArchive("Invalid ZIP EOCD"))? as usize;
        let cd_offset =
            u32_at(bytes, end + 16).ok_or(ZipError::InvalidArchive("Invalid ZIP EOCD"))? as usize;
        let cd_end = cd_offset.checked_add(cd_size).filter(|&e| e <= end).ok_or(
            ZipError::InvalidArchive("Invalid ZIP central directory bounds"),
        )?;
        if raw_entry_count > limits.max_entries && !limits.truncate_entries {
            return Err(ZipError::TooManyEntries {
                count: raw_entry_count,
                limit: limits.max_entries,
            });
        }
        let count = raw_entry_count.min(limits.max_entries);
        let mut at = cd_offset;
        let mut entries = Vec::with_capacity(count.min(256));
        for _ in 0..count {
            if at.checked_add(46).is_none_or(|e| e > cd_end) {
                return Err(ZipError::InvalidArchive(
                    "Truncated ZIP central directory entry",
                ));
            }
            if u32_at(bytes, at) != Some(0x0201_4b50) {
                return Err(ZipError::InvalidArchive(
                    "Invalid ZIP central directory signature",
                ));
            }
            let flags =
                u16_at(bytes, at + 8).ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?;
            let method =
                u16_at(bytes, at + 10).ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?;
            let time =
                u16_at(bytes, at + 12).ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?;
            let date =
                u16_at(bytes, at + 14).ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?;
            let crc =
                u32_at(bytes, at + 16).ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?;
            let packed =
                u32_at(bytes, at + 20).ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?;
            let size =
                u32_at(bytes, at + 24).ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?;
            let name_len = u16_at(bytes, at + 28)
                .ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?
                as usize;
            let extra_len = u16_at(bytes, at + 30)
                .ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?
                as usize;
            let comment_len = u16_at(bytes, at + 32)
                .ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?
                as usize;
            let local_header = u32_at(bytes, at + 42)
                .ok_or(ZipError::InvalidArchive("Invalid ZIP entry"))?
                as usize;
            let name_start = at + 46;
            let name_end = name_start
                .checked_add(name_len)
                .filter(|&e| e <= cd_end)
                .ok_or(ZipError::InvalidArchive("Truncated ZIP entry filename"))?;
            let next_at = name_end
                .checked_add(extra_len)
                .and_then(|n| n.checked_add(comment_len))
                .filter(|&e| e <= cd_end)
                .ok_or(ZipError::InvalidArchive(
                    "Truncated ZIP central directory metadata",
                ))?;
            let raw_name = &bytes[name_start..name_end];
            let (name, name_utf8) = match std::str::from_utf8(raw_name) {
                Ok(valid) => (valid.to_owned(), true),
                Err(_) => (String::from_utf8_lossy(raw_name).into_owned(), false),
            };
            entries.push(Entry {
                name,
                name_utf8,
                method,
                flags,
                time,
                date,
                crc,
                packed,
                size,
                local_header,
            });
            at = next_at;
        }
        Ok(Self {
            bytes,
            cd_offset,
            entries,
            raw_entry_count,
            limits,
            read_bytes: Cell::new(0),
            exceeded: Cell::new(false),
        })
    }

    /// Opens a workbook ZIP with [`ZipLimits::WORKBOOK`], eagerly validating local headers so
    /// [`Self::rewrite`] can copy untouched entries directly.
    pub(crate) fn open(bytes: &'a [u8]) -> Option<Self> {
        let zip = Self::open_with_limits(bytes, ZipLimits::WORKBOOK).ok()?;
        for entry in &zip.entries {
            zip.entry_data_range(entry).ok()?;
        }
        Some(zip)
    }

    pub fn limit_exceeded(&self) -> bool {
        self.exceeded.get()
    }

    /// Validates an entry's local file header and returns `(data_start, data_end)`.
    pub fn entry_data_range(&self, entry: &Entry) -> Result<(usize, usize), ZipError> {
        let lfh = entry.local_header;
        if lfh.checked_add(30).is_none_or(|e| e > self.cd_offset) {
            return Err(ZipError::InvalidArchive("Invalid ZIP local header offset"));
        }
        if u32_at(self.bytes, lfh) != Some(0x0403_4b50) {
            return Err(ZipError::InvalidArchive(
                "Invalid ZIP local header signature",
            ));
        }
        let name_len = u16_at(self.bytes, lfh + 26)
            .ok_or(ZipError::InvalidArchive("Invalid ZIP LFH"))? as usize;
        let extra_len = u16_at(self.bytes, lfh + 28)
            .ok_or(ZipError::InvalidArchive("Invalid ZIP LFH"))? as usize;
        let data_start = lfh
            .checked_add(30)
            .and_then(|v| v.checked_add(name_len))
            .and_then(|v| v.checked_add(extra_len))
            .ok_or(ZipError::InvalidArchive("ZIP local header overflow"))?;
        let data_end = data_start
            .checked_add(entry.packed as usize)
            .filter(|&e| e <= self.cd_offset)
            .ok_or(ZipError::InvalidArchive(
                "ZIP entry data exceeds archive bounds",
            ))?;
        Ok((data_start, data_end))
    }

    /// Returns `(local_header_offset, data_end)` for overlap detection against other entries.
    pub fn entry_span(&self, entry: &Entry) -> Result<(usize, usize), ZipError> {
        let (_, data_end) = self.entry_data_range(entry)?;
        Ok((entry.local_header, data_end))
    }

    /// Reads an entry with an explicit byte cap (also bounded by [`ZipLimits`]) and optional
    /// CRC-32 / exact-size verification.
    pub fn read_entry_capped(
        &self,
        entry: &Entry,
        cap: usize,
        verify_crc: bool,
    ) -> Result<Vec<u8>, ZipError> {
        let Some(remaining) = self
            .limits
            .max_total_bytes
            .checked_sub(self.read_bytes.get())
        else {
            self.exceeded.set(true);
            return Err(ZipError::SizeLimitExceeded);
        };
        let limit = cap.min(self.limits.max_entry_bytes).min(remaining);
        if verify_crc && (entry.size as usize) > limit {
            self.exceeded.set(true);
            return Err(ZipError::SizeLimitExceeded);
        }
        let (data_start, data_end) = self.entry_data_range(entry)?;
        let packed = &self.bytes[data_start..data_end];
        let mut out = Vec::new();
        match entry.method {
            0 => {
                if packed.len() > limit {
                    self.exceeded.set(true);
                    return Err(ZipError::SizeLimitExceeded);
                }
                if verify_crc && entry.packed != entry.size {
                    return Err(ZipError::InvalidArchive("ZIP stored entry size mismatch"));
                }
                out.extend_from_slice(packed);
            }
            8 => {
                flate2::read::DeflateDecoder::new(packed)
                    .take((limit as u64).saturating_add(1))
                    .read_to_end(&mut out)
                    .map_err(|_| ZipError::InvalidArchive("Failed to decompress ZIP entry"))?;
                if out.len() > limit {
                    self.exceeded.set(true);
                    return Err(ZipError::SizeLimitExceeded);
                }
            }
            other => return Err(ZipError::UnsupportedMethod(other)),
        }
        if verify_crc && (out.len() != entry.size as usize || crc32fast::hash(&out) != entry.crc) {
            return Err(ZipError::InvalidArchive(
                "ZIP entry CRC or uncompressed length mismatch",
            ));
        }
        self.read_bytes
            .set(self.read_bytes.get().saturating_add(out.len()));
        Ok(out)
    }

    pub fn entry_names_normalized(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| e.name.replace('\\', "/"))
            .collect()
    }

    fn find_entry(&self, target: &str, case_insensitive: bool) -> Option<&Entry> {
        self.entries.iter().find(|e| {
            if e.name == target {
                return true;
            }
            if !case_insensitive {
                return false;
            }
            let normalized = e.name.replace('\\', "/");
            normalized == target || normalized.eq_ignore_ascii_case(target)
        })
    }

    pub fn read_by_name(
        &self,
        target: &str,
        case_insensitive: bool,
    ) -> Result<Option<Vec<u8>>, ZipError> {
        let Some(entry) = self.find_entry(target, case_insensitive) else {
            return Ok(None);
        };
        self.read_entry_capped(entry, self.limits.max_entry_bytes, false)
            .map(Some)
    }

    pub fn read_string_lossy(
        &self,
        target: &str,
        case_insensitive: bool,
    ) -> Result<Option<String>, ZipError> {
        Ok(self
            .read_by_name(target, case_insensitive)?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.find_entry(name, false).is_some()
    }

    pub(crate) fn read(&self, name: &str) -> Option<Vec<u8>> {
        self.read_by_name(name, false).ok().flatten()
    }

    pub(crate) fn text(&self, name: &str) -> Option<String> {
        String::from_utf8(self.read(name)?).ok()
    }

    /// The same zip with `replaced` parts swapped (`None` drops the part). Parts keep their order
    /// and every untouched part its compressed bytes.
    pub(crate) fn rewrite(&self, replaced: &[(String, Option<Vec<u8>>)]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bytes.len() + 4096);
        let mut central = Vec::new();
        let mut count = 0u16;
        for entry in &self.entries {
            let new = replaced.iter().find(|(name, _)| *name == entry.name);
            let (method, crc, packed, size, data): (u16, u32, u32, u32, std::borrow::Cow<[u8]>) =
                match new {
                    Some((_, None)) => continue,
                    Some((_, Some(bytes))) => {
                        let mut deflate = flate2::write::DeflateEncoder::new(
                            Vec::new(),
                            flate2::Compression::default(),
                        );
                        let _ = deflate.write_all(bytes);
                        let packed = deflate.finish().unwrap_or_default();
                        (
                            8,
                            crc32fast::hash(bytes),
                            packed.len() as u32,
                            bytes.len() as u32,
                            packed.into(),
                        )
                    }
                    None => {
                        let Ok((data_start, data_end)) = self.entry_data_range(entry) else {
                            continue;
                        };
                        (
                            entry.method,
                            entry.crc,
                            entry.packed,
                            entry.size,
                            self.bytes[data_start..data_end].into(),
                        )
                    }
                };
            // Sizes go in the header, so no data descriptor follows the bytes.
            let flags = entry.flags & !0x0008;
            let name = entry.name.as_bytes();
            let offset = out.len() as u32;
            let head = |sig: u32, central: bool| {
                let mut head = Vec::with_capacity(46 + name.len());
                head.extend_from_slice(&sig.to_le_bytes());
                if central {
                    head.extend_from_slice(&20u16.to_le_bytes());
                }
                head.extend_from_slice(&20u16.to_le_bytes());
                head.extend_from_slice(&flags.to_le_bytes());
                head.extend_from_slice(&method.to_le_bytes());
                head.extend_from_slice(&entry.time.to_le_bytes());
                head.extend_from_slice(&entry.date.to_le_bytes());
                head.extend_from_slice(&crc.to_le_bytes());
                head.extend_from_slice(&packed.to_le_bytes());
                head.extend_from_slice(&size.to_le_bytes());
                head.extend_from_slice(&(name.len() as u16).to_le_bytes());
                head.extend_from_slice(&0u16.to_le_bytes());
                if central {
                    // Comment, disk, internal and external attributes, then the offset.
                    head.extend_from_slice(&[0; 10]);
                    head.extend_from_slice(&offset.to_le_bytes());
                }
                head.extend_from_slice(name);
                head
            };
            out.extend_from_slice(&head(0x0403_4b50, false));
            out.extend_from_slice(&data);
            central.extend_from_slice(&head(0x0201_4b50, true));
            count += 1;
        }
        let start = out.len() as u32;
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
}
