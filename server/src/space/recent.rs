//! Aggregated recent files walk for Space (`GET /api/space/recent` & `/api/team/space/recent`).
//! Walks bounded depth and entry count with symlink and junction safety.
use super::*;
use std::time::{Duration, UNIX_EPOCH};

/// Maximum directory nesting depth walked below each root (`mine/`, `bots/{id}/outputs/`, company folders).
pub const MAX_DEPTH: usize = 6;
/// Maximum directory entries inspected across one request so huge trees never hang.
pub const MAX_VISITED: usize = 2000;
/// Maximum recent items returned to the client.
pub const LIMIT: usize = 30;

fn modified_precision(metadata: &std::fs::Metadata) -> Duration {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default()
}

/// Fair share of `remaining` budget across `groups` remaining groups (at least 1 while budget remains).
pub fn share(remaining: usize, groups: usize) -> usize {
    if remaining == 0 || groups == 0 {
        return 0;
    }
    (remaining / groups).max(1)
}

pub struct Collector {
    items: Vec<(Duration, String, Value)>,
    visited: usize,
}

#[derive(Clone, Copy)]
struct Walk<'a> {
    mine: bool,
    source: &'static str,
    bot: Option<(&'a str, &'a str)>,
    limit: usize,
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            visited: 0,
        }
    }

    pub fn visited(&self) -> usize {
        self.visited
    }

    pub fn remaining(&self) -> usize {
        MAX_VISITED.saturating_sub(self.visited)
    }

    pub fn mine(&mut self, root: &FsPath, prefix: &str, budget: usize) {
        let limit = self.visited.saturating_add(budget).min(MAX_VISITED);
        self.walk(
            root,
            prefix,
            0,
            Walk {
                mine: true,
                source: "mine",
                bot: None,
                limit,
            },
        );
    }

    /// Walks `dir` at `prefix`, tagging every collected file with `source` and optional `(bot_id, bot_name)`.
    pub fn tree(
        &mut self,
        dir: &FsPath,
        prefix: &str,
        source: &'static str,
        bot: Option<(&str, &str)>,
        budget: usize,
    ) {
        let limit = self.visited.saturating_add(budget).min(MAX_VISITED);
        self.walk(
            dir,
            prefix,
            0,
            Walk {
                mine: false,
                source,
                bot,
                limit,
            },
        );
    }

    fn walk(&mut self, dir: &FsPath, prefix: &str, depth: usize, spec: Walk<'_>) {
        if depth >= MAX_DEPTH || self.visited >= spec.limit {
            return;
        }
        let Ok(pinned) = workspace_fs::PinnedPath::directory(dir) else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(pinned.as_path()) else {
            return;
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            if self.visited >= spec.limit {
                break;
            }
            self.visited += 1;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !segment(&name) || (spec.mine && depth == 0 && root::is_bots(&name)) {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if workspace_fs::is_link(&metadata) {
                continue;
            }
            let path = join(prefix, &name);
            if metadata.is_dir() {
                if depth + 1 < MAX_DEPTH {
                    subdirs.push((dir.join(&name), path));
                }
            } else if metadata.is_file() {
                let mtime = modified_precision(&metadata);
                let mut entry_item = item(&path, &name, &metadata);
                entry_item["source"] = spec.source.into();
                if let Some((bot_id, bot_name)) = spec.bot {
                    entry_item["bot"] = bot_id.into();
                    entry_item["bot_name"] = bot_name.into();
                }
                self.items.push((mtime, path, entry_item));
            }
        }
        for (subdir, subpath) in subdirs {
            if self.visited >= spec.limit {
                break;
            }
            if std::fs::symlink_metadata(&subdir)
                .is_ok_and(|m| m.is_dir() && !workspace_fs::is_link(&m))
            {
                self.walk(&subdir, &subpath, depth + 1, spec);
            }
        }
    }

    pub fn finish(mut self) -> Vec<Value> {
        self.items
            .sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.items.truncate(LIMIT);
        self.items.into_iter().map(|(_, _, item)| item).collect()
    }
}
