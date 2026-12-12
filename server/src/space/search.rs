//! Finding things in the space by their name or by what a page or table says (docs/space.md).
//! A walk through the files, no index: a space is a person's or a company's folder.
use super::*;

/// The most one search finds, and the most files it looks through.
const RESULTS: usize = 50;
// Known limit: a walk with no index; an index kept by the sessions if spaces grow past this.
const LOOKS: usize = 5000;
const SNIPPET: usize = 120;

pub struct Search {
    words: String,
    found: Vec<Value>,
    looks: usize,
}

impl Search {
    pub fn new(query: &str) -> Result<Search, ApiError> {
        let words = query.trim().to_lowercase();
        if words.is_empty() || words.chars().count() > 100 {
            return Err(bad("写一到一百个字来找"));
        }
        Ok(Search {
            words,
            found: Vec::new(),
            looks: 0,
        })
    }

    fn full(&self) -> bool {
        self.found.len() >= RESULTS || self.looks >= LOOKS
    }

    /// `item` when its name has the words, or else with the line of `text` that has them.
    pub fn text(&mut self, mut item: Value, text: Option<&str>, table: bool) {
        if self.full() {
            return;
        }
        self.looks += 1;
        let name = item["name"].as_str().unwrap_or_default().to_lowercase();
        if !name.contains(&self.words) {
            let Some(snippet) = text.and_then(|text| {
                if table {
                    in_table(text, &self.words)
                } else {
                    in_page(text, &self.words)
                }
            }) else {
                return;
            };
            item["snippet"] = snippet.into();
        }
        self.found.push(item);
    }

    /// A file at `path`: its name, and what it says when it is a page or table.
    pub fn file(&mut self, file: &FsPath, path: &str, name: &str) {
        let Ok(metadata) = std::fs::symlink_metadata(file) else {
            return;
        };
        let item = super::item(path, name, &metadata);
        let kind = Kind::of(name);
        // Only read when the name alone does not do.
        let text = (can_search_contents(kind, &metadata)
            && !name.to_lowercase().contains(&self.words))
        .then(|| {
            if crate::attachments::workspace_files::shared_fs() {
                crate::attachments::read_text_no_follow(file, TABLE_LIMIT as u64)
            } else {
                std::fs::read_to_string(file).ok()
            }
        })
        .flatten();
        self.text(item, text.as_deref(), kind == Some(Kind::Table));
    }

    /// Everything in `dir`, the folder at `prefix`, and in the folders inside it.
    pub fn tree(&mut self, dir: &FsPath, prefix: &str) {
        self.walk(dir, prefix, 0, false);
    }

    pub fn mine(&mut self, root: &FsPath, prefix: &str) {
        self.walk(root, prefix, 0, true);
    }

    fn walk(&mut self, dir: &FsPath, prefix: &str, depth: usize, mine: bool) {
        if depth >= DEPTH {
            return;
        }
        let Ok(pinned) = crate::attachments::workspace_files::PinnedPath::directory(dir) else {
            return;
        };
        let mut entries: Vec<(String, std::fs::Metadata)> = std::fs::read_dir(pinned.as_path())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let metadata = std::fs::symlink_metadata(entry.path()).ok()?;
                (segment(&name)
                    && !metadata.file_type().is_symlink()
                    && !(mine && depth == 0 && super::root::is_bots(&name)))
                .then_some((name, metadata))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, metadata) in entries {
            if self.full() {
                return;
            }
            let path = join(prefix, &name);
            if metadata.is_dir() {
                self.text(super::item(&path, &name, &metadata), None, false);
                self.walk(&dir.join(&name), &path, depth + 1, mine);
            } else {
                self.file(&dir.join(&name), &path, &name);
            }
        }
    }

    pub fn found(self) -> Vec<Value> {
        self.found
    }
}

fn can_search_contents(kind: Option<Kind>, metadata: &std::fs::Metadata) -> bool {
    let limit = match kind {
        Some(Kind::Page) => PAGE_LIMIT,
        Some(Kind::Table) => TABLE_LIMIT,
        None => return false,
    };
    metadata.is_file() && metadata.len() <= limit as u64
}

#[test]
fn search_content_requires_a_regular_document() {
    let dir = tempfile::tempdir().unwrap();
    let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    let regular = std::fs::symlink_metadata(file.path()).unwrap();
    let folder = std::fs::symlink_metadata(dir.path()).unwrap();
    for name in ["notes.md", "clients.table"] {
        assert!(can_search_contents(Kind::of(name), &regular));
        assert!(!can_search_contents(Kind::of(name), &folder));
    }
}

/// Up to 120 characters of the line with `words`, around them.
fn around(line: &str, words: &str) -> Option<String> {
    let lower = line.to_lowercase();
    let at = lower.find(words)?;
    let before = lower[..at].chars().count();
    let chars: Vec<char> = line.trim_end().chars().collect();
    let start = before.saturating_sub(30).min(chars.len());
    let end = (start + SNIPPET).min(chars.len());
    let mut snippet: String = chars[start..end].iter().collect();
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < chars.len() {
        snippet.push('…');
    }
    Some(snippet.trim().to_owned())
}

fn in_page(text: &str, words: &str) -> Option<String> {
    text.lines().find_map(|line| around(line, words))
}

/// The first cell with the words, as `field: value`.
fn in_table(text: &str, words: &str) -> Option<String> {
    let table = collab::table::parse(text).ok()?;
    for row in &table.rows {
        for field in &table.fields {
            let shown = match row.cells.get(&field.id) {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Array(all)) => all
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                Some(Value::Number(n)) => n.to_string(),
                _ => continue,
            };
            if let Some(snippet) = around(&shown, words) {
                return Some(format!("{}: {snippet}", field.name));
            }
        }
    }
    table
        .fields
        .iter()
        .find_map(|field| around(&field.name, words))
}
