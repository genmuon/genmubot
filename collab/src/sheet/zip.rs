//! The zip an Office file is: read its parts, and write it back with some parts replaced and
//! every other part's bytes exactly as they were.
use std::cell::Cell;
use std::io::{Read, Write};

/// No workbook has more parts than this; a zip claiming more is not read.
const ENTRY_LIMIT: usize = 4096;
/// No part of a 25 MB workbook inflates past this; a file that claims more is not read.
const PART_LIMIT: u64 = 64 * 1024 * 1024;
/// Total uncompressed bytes read across the whole workbook.
const TOTAL_LIMIT: usize = 128 * 1024 * 1024;

pub(crate) struct Entry {
    pub(crate) name: String,
    method: u16,
    flags: u16,
    time: u16,
    date: u16,
    crc: u32,
    packed: u32,
    size: u32,
    /// Where the compressed bytes start.
    data: usize,
}

pub(crate) struct Zip<'a> {
    bytes: &'a [u8],
    pub(crate) entries: Vec<Entry>,
    read_bytes: Cell<usize>,
    exceeded: Cell<bool>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

impl<'a> Zip<'a> {
    pub(crate) fn open(bytes: &'a [u8]) -> Option<Self> {
        let floor = bytes.len().saturating_sub(22 + 65535);
        let end = (floor..=bytes.len().checked_sub(22)?)
            .rev()
            .find(|&at| u32_at(bytes, at) == Some(0x0605_4b50))?;
        let count = u16_at(bytes, end + 10)? as usize;
        if count > ENTRY_LIMIT {
            return None;
        }
        let mut at = u32_at(bytes, end + 16)? as usize;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if u32_at(bytes, at)? != 0x0201_4b50 {
                return None;
            }
            let name_len = u16_at(bytes, at + 28)? as usize;
            let header = u32_at(bytes, at + 42)? as usize;
            if u32_at(bytes, header)? != 0x0403_4b50 {
                return None;
            }
            let data = header
                .checked_add(30)?
                .checked_add(u16_at(bytes, header + 26)? as usize)?
                .checked_add(u16_at(bytes, header + 28)? as usize)?;
            let packed = u32_at(bytes, at + 20)?;
            bytes.get(data..data.checked_add(packed as usize)?)?;
            let name_end = at.checked_add(46)?.checked_add(name_len)?;
            entries.push(Entry {
                name: String::from_utf8_lossy(bytes.get(at + 46..name_end)?).into_owned(),
                flags: u16_at(bytes, at + 8)?,
                method: u16_at(bytes, at + 10)?,
                time: u16_at(bytes, at + 12)?,
                date: u16_at(bytes, at + 14)?,
                crc: u32_at(bytes, at + 16)?,
                packed,
                size: u32_at(bytes, at + 24)?,
                data,
            });
            at = name_end
                .checked_add(u16_at(bytes, at + 30)? as usize)?
                .checked_add(u16_at(bytes, at + 32)? as usize)?;
        }
        Some(Self {
            bytes,
            entries,
            read_bytes: Cell::new(0),
            exceeded: Cell::new(false),
        })
    }

    pub(crate) fn limit_exceeded(&self) -> bool {
        self.exceeded.get()
    }

    fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.entry(name).is_some()
    }

    pub(crate) fn read(&self, name: &str) -> Option<Vec<u8>> {
        let entry = self.entry(name)?;
        let Some(remaining) = TOTAL_LIMIT.checked_sub(self.read_bytes.get()) else {
            self.exceeded.set(true);
            return None;
        };
        let limit = PART_LIMIT.min(remaining as u64);
        let packed = &self.bytes[entry.data..entry.data + entry.packed as usize];
        let mut out = Vec::new();
        match entry.method {
            0 => {
                if packed.len() as u64 > limit {
                    self.exceeded.set(true);
                    return None;
                }
                out.extend_from_slice(packed);
            }
            8 => {
                flate2::read::DeflateDecoder::new(packed)
                    .take(limit + 1)
                    .read_to_end(&mut out)
                    .ok()?;
                if out.len() as u64 > limit {
                    self.exceeded.set(true);
                    return None;
                }
            }
            _ => return None,
        }
        self.read_bytes
            .set(self.read_bytes.get().saturating_add(out.len()));
        Some(out)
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
                    None => (
                        entry.method,
                        entry.crc,
                        entry.packed,
                        entry.size,
                        self.bytes[entry.data..entry.data + entry.packed as usize].into(),
                    ),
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
