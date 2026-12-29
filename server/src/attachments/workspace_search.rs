//! Fuzzy file search across a bot's workspace without ever following symlinks.
use super::workspace_files::{
    bounded_bytes, is_hidden_or_excluded, open_workspace_child, open_workspace_list_dir,
    open_workspace_list_root, workspace_names_up_to,
};
use super::*;
use std::{ffi::OsStr, fs::File};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub thread: Option<String>,
}

const SEARCH_MAX_DEPTH: usize = 8;
const SEARCH_MAX_VISITED: usize = 8_000;
const GITIGNORE_LIMIT: u64 = 64 * 1024;
const SEARCH_DEFAULT_LIMIT: usize = 30;
const SEARCH_MIN_LIMIT: usize = 1;
const SEARCH_MAX_LIMIT: usize = 60;
const SEARCH_MAX_QUERY_CHARS: usize = 200;
const SEARCH_EXCLUDED: &[&str] = &["node_modules", "target", "dist", ".next", "build"];

/// Fuzzy file search across a bot's workspace without ever following symlinks.
pub async fn search(
    State(a): State<App>,
    Path(bot): Path<String>,
    Query(query): Query<SearchQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let q: String = query
        .q
        .trim()
        .chars()
        .take(SEARCH_MAX_QUERY_CHARS)
        .collect();
    let limit = query
        .limit
        .unwrap_or(SEARCH_DEFAULT_LIMIT)
        .clamp(SEARCH_MIN_LIMIT, SEARCH_MAX_LIMIT);
    let thread = query.thread.as_deref().unwrap_or("").trim();
    if !crate::bot_pulls::thread_visible_for_pulls(&a, &headers, &bot, thread) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "无权访问这段对话的工作区".into(),
        ));
    }

    let project = {
        let c = a.read_db();
        workspace(&a, &c, &bot)?
    };
    let work_root = attachment_home(&a, thread)?.map(|home| home.join(super::WORK));

    if work_root.is_none() && project.is_empty() {
        return Err(missing());
    }

    let (entries, truncated) = tokio::task::spawn_blocking(move || {
        let root_fd = match work_root
            .as_deref()
            .and_then(|work| open_workspace_list_root(work).ok())
        {
            Some(fd) => fd,
            None => {
                let project_root = (!project.is_empty())
                    .then(|| {
                        inside(&a, &project, "").ok().map(|resolved| {
                            if a.in_team() {
                                PathBuf::from(&project)
                            } else {
                                resolved
                            }
                        })
                    })
                    .flatten()
                    .ok_or_else(missing)?;
                open_workspace_list_root(&project_root)?
            }
        };
        Ok::<_, ApiError>(search_workspace_dir(&root_fd, &q, limit))
    })
    .await
    .map_err(|_| missing())??;

    Ok(Json(json!({
        "entries": entries,
        "truncated": truncated,
    })))
}

#[derive(Clone, Debug)]
struct GitIgnoreRule {
    base_dir: String,
    pattern: String,
    negated: bool,
    dir_only: bool,
    anchored: bool,
}

fn parse_gitignore_lines(base_dir: &str, text: &str, out: &mut Vec<GitIgnoreRule>) {
    for raw in text.lines() {
        let trimmed = trim_unescaped_trailing_spaces(raw.strip_suffix('\r').unwrap_or(raw));
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (negated, rest) = if let Some(after) = trimmed.strip_prefix('!') {
            (true, after)
        } else if trimmed.starts_with("\\#") || trimmed.starts_with("\\!") {
            (false, &trimmed[1..])
        } else {
            (false, trimmed)
        };
        let (dir_only, rest) = rest
            .strip_suffix('/')
            .map_or((false, rest), |stripped| (true, stripped));
        let (leading_slash, rest) = rest
            .strip_prefix('/')
            .map_or((false, rest), |stripped| (true, stripped));
        if rest.is_empty() {
            continue;
        }
        out.push(GitIgnoreRule {
            base_dir: base_dir.to_owned(),
            pattern: rest.to_owned(),
            negated,
            dir_only,
            anchored: leading_slash || rest.contains('/'),
        });
    }
}

fn trim_unescaped_trailing_spaces(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' && !(end >= 2 && bytes[end - 2] == b'\\') {
        end -= 1;
    }
    &line[..end]
}

fn single_seg_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star_pi, mut star_ti) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn glob_match(pattern: &str, path: &str) -> bool {
    let pat_segs: Vec<&str> = pattern.split('/').collect();
    let path_segs: Vec<&str> = path.split('/').collect();
    let (m, n) = (pat_segs.len(), path_segs.len());
    let mut dp = vec![false; n + 1];
    let mut next = vec![false; n + 1];
    dp[0] = true;
    for (i, &pseg) in pat_segs.iter().enumerate() {
        next.fill(false);
        if pseg == "**" {
            let start = usize::from(i + 1 == m && m > 1);
            let mut seen = false;
            for j in start..=n {
                seen |= dp[j - start];
                next[j] = seen;
            }
        } else {
            for j in 1..=n {
                if dp[j - 1] && single_seg_match(pseg, path_segs[j - 1]) {
                    next[j] = true;
                }
            }
        }
        std::mem::swap(&mut dp, &mut next);
    }
    dp[n]
}

fn is_gitignored(rules: &[GitIgnoreRule], rel_path: &str, is_dir: bool) -> bool {
    let mut ignored = false;
    for rule in rules {
        if rule.dir_only && !is_dir {
            continue;
        }
        let sub = if rule.base_dir.is_empty() {
            rel_path
        } else {
            let Some(rest) = rel_path
                .strip_prefix(&rule.base_dir)
                .and_then(|s| s.strip_prefix('/'))
            else {
                continue;
            };
            rest
        };
        let matched = if rule.anchored {
            glob_match(&rule.pattern, sub)
        } else {
            single_seg_match(&rule.pattern, sub.rsplit('/').next().unwrap_or(sub))
        };
        if matched {
            ignored = !rule.negated;
        }
    }
    ignored
}

struct SearchEntry {
    name: String,
    path: String,
    size_bytes: u64,
    score: i64,
}

enum ChildKind {
    File(u64),
    Dir,
    Skip,
}

fn stat_workspace_child(dir: &File, name: &OsStr) -> ChildKind {
    #[cfg(unix)]
    {
        let Some(info) = super::workspace_files::fstatat_no_follow(dir, name) else {
            return ChildKind::Skip;
        };
        match info.st_mode & libc::S_IFMT {
            libc::S_IFREG => ChildKind::File(info.st_size.max(0) as u64),
            libc::S_IFDIR => ChildKind::Dir,
            _ => ChildKind::Skip,
        }
    }
    #[cfg(windows)]
    {
        if open_workspace_list_dir(dir, name).is_ok() {
            return ChildKind::Dir;
        }
        if let Ok(file) = open_workspace_child(dir, name, false) {
            if let Ok(meta) = file.metadata() {
                if meta.is_file() {
                    return ChildKind::File(meta.len());
                }
            }
        }
        ChildKind::Skip
    }
}

struct SearchWalker {
    query_lower_str: String,
    query_lower: Vec<char>,
    rules: Vec<GitIgnoreRule>,
    visited: usize,
    truncated: bool,
    matches: Vec<SearchEntry>,
}

impl SearchWalker {
    fn walk(&mut self, dir: &File, rel_dir: &str, depth: usize) {
        if self.visited >= SEARCH_MAX_VISITED {
            self.truncated = true;
            return;
        }
        let saved_rules = self.rules.len();
        if let Ok(gitignore) = open_workspace_child(dir, OsStr::new(".gitignore"), false) {
            if let Ok(bytes) = bounded_bytes(gitignore, GITIGNORE_LIMIT, "gitignore too large") {
                if let Ok(text) = String::from_utf8(bytes) {
                    parse_gitignore_lines(rel_dir, &text, &mut self.rules);
                }
            }
        }

        let remaining = SEARCH_MAX_VISITED
            .saturating_sub(self.visited)
            .saturating_add(1);
        let Ok(mut names) = workspace_names_up_to(dir, remaining) else {
            self.rules.truncate(saved_rules);
            return;
        };
        names.sort();

        for os_name in names {
            if self.visited >= SEARCH_MAX_VISITED {
                self.truncated = true;
                break;
            }
            self.visited += 1;

            let Some(name) = os_name.to_str() else {
                continue;
            };
            if is_hidden_or_excluded(name, SEARCH_EXCLUDED) {
                continue;
            }

            let rel_path = if rel_dir.is_empty() {
                name.to_owned()
            } else {
                format!("{rel_dir}/{name}")
            };

            match stat_workspace_child(dir, &os_name) {
                ChildKind::Dir => {
                    if is_gitignored(&self.rules, &rel_path, true) {
                        continue;
                    }
                    if depth < SEARCH_MAX_DEPTH {
                        if let Ok(child_dir) = open_workspace_list_dir(dir, &os_name) {
                            self.walk(&child_dir, &rel_path, depth + 1);
                        }
                    }
                }
                ChildKind::File(size_bytes) => {
                    if is_gitignored(&self.rules, &rel_path, false) {
                        continue;
                    }
                    let Some(score) = (if self.query_lower.is_empty() {
                        Some(0)
                    } else {
                        fuzzy_score(&self.query_lower, &self.query_lower_str, &rel_path)
                    }) else {
                        continue;
                    };
                    self.matches.push(SearchEntry {
                        name: name.to_owned(),
                        path: rel_path,
                        size_bytes,
                        score,
                    });
                }
                ChildKind::Skip => {}
            }
        }

        self.rules.truncate(saved_rules);
    }
}

fn char_match_bonus(j: usize, filename_start: usize, orig: &[char], contiguous: bool) -> i64 {
    let mut bonus = 10 + if contiguous { 25 } else { 0 };
    if j == 0 || orig[j - 1] == '/' {
        bonus += 40;
    } else if matches!(orig[j - 1], '_' | '-' | '.' | ' ') {
        bonus += 30;
    } else if orig[j].is_uppercase() && orig[j - 1].is_lowercase() {
        bonus += 20;
    }
    if j >= filename_start {
        bonus += 15;
    }
    bonus
}

fn fuzzy_score(query_lower: &[char], query_lower_str: &str, rel_path: &str) -> Option<i64> {
    if query_lower.is_empty() {
        return Some(0);
    }
    let path_lower_str = rel_path.to_lowercase();
    let lower: Vec<char> = path_lower_str.chars().collect();
    let (m, n) = (query_lower.len(), lower.len());
    if m > n {
        return None;
    }
    // Fast subsequence pre-check before running DP.
    let mut qi = 0;
    for &ch in &lower {
        if ch == query_lower[qi] {
            qi += 1;
            if qi == m {
                break;
            }
        }
    }
    if qi < m {
        return None;
    }

    let orig: Vec<char> = rel_path.chars().collect();
    let name_lower_str = path_lower_str.rsplit('/').next().unwrap_or(&path_lower_str);
    let filename_start = n.saturating_sub(name_lower_str.chars().count());
    let orig_for_bonus = if orig.len() == n { &orig } else { &lower };

    const NEG_INF: i64 = i64::MIN / 4;
    let mut prev = vec![NEG_INF; n];
    for j in 0..n {
        if lower[j] == query_lower[0] {
            prev[j] = char_match_bonus(j, filename_start, orig_for_bonus, false);
        }
    }

    let mut cur = vec![NEG_INF; n];
    for &qch in &query_lower[1..] {
        cur.fill(NEG_INF);
        let mut best_before = NEG_INF;
        for j in 0..n {
            if lower[j] == qch {
                let mut best = NEG_INF;
                if j > 0 && prev[j - 1] > NEG_INF {
                    best = best.max(
                        prev[j - 1] + char_match_bonus(j, filename_start, orig_for_bonus, true),
                    );
                }
                if best_before > NEG_INF {
                    best = best.max(
                        best_before + char_match_bonus(j, filename_start, orig_for_bonus, false),
                    );
                }
                cur[j] = best;
            }
            best_before = best_before.max(prev[j]);
        }
        std::mem::swap(&mut prev, &mut cur);
    }

    let base_score = prev.into_iter().max()?;
    if base_score <= NEG_INF / 2 {
        return None;
    }

    let bonus = if path_lower_str == query_lower_str {
        120_000
    } else if name_lower_str == query_lower_str {
        100_000
    } else if name_lower_str.starts_with(query_lower_str) {
        50_000
    } else if name_lower_str.contains(query_lower_str) {
        25_000
    } else {
        0
    };
    let depth = rel_path.bytes().filter(|&b| b == b'/').count() as i64;
    Some(base_score + bonus - (n as i64) * 2 - depth * 5)
}

fn search_workspace_dir(root: &File, query: &str, limit: usize) -> (Vec<Value>, bool) {
    let query_lower_str = query.to_lowercase();
    let mut walker = SearchWalker {
        query_lower: query_lower_str.chars().collect(),
        query_lower_str,
        rules: Vec::new(),
        visited: 0,
        truncated: false,
        matches: Vec::new(),
    };
    walker.walk(root, "", 0);

    if walker.query_lower.is_empty() {
        walker.matches.sort_by(|a, b| {
            let da = a.path.bytes().filter(|&c| c == b'/').count();
            let db = b.path.bytes().filter(|&c| c == b'/').count();
            (da, a.path.to_lowercase()).cmp(&(db, b.path.to_lowercase()))
        });
    } else {
        walker.matches.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
        });
    }

    let truncated = walker.truncated || walker.matches.len() > limit;
    let entries = walker
        .matches
        .into_iter()
        .take(limit)
        .map(|entry| {
            json!({
                "name": entry.name,
                "path": entry.path,
                "directory": false,
                "size_bytes": entry.size_bytes,
            })
        })
        .collect();
    (entries, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fuzzy_search_finds_nested_files_and_ranks_exact_and_prefix_first() {
        let (a, temp) = super::super::tests::fixture();
        let root = temp.path();
        std::fs::create_dir_all(root.join("src/runtime")).unwrap();
        std::fs::create_dir_all(root.join("src/other")).unwrap();
        std::fs::write(root.join("src/runtime/controller.rs"), b"fn ctrl() {}").unwrap();
        std::fs::write(root.join("src/other/central_log.txt"), b"log").unwrap();
        std::fs::write(root.join("ctrl"), b"exact").unwrap();

        let hit = search(
            State(a.clone()),
            Path("b".into()),
            Query(SearchQuery {
                q: "ctrl".into(),
                limit: Some(10),
                thread: None,
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;

        let entries = hit["entries"].as_array().unwrap();
        let paths: Vec<&str> = entries.iter().filter_map(|e| e["path"].as_str()).collect();
        assert_eq!(paths[0], "ctrl", "exact filename match should rank first");
        assert!(
            paths.contains(&"src/runtime/controller.rs"),
            "fuzzy subsequence 'ctrl' should match src/runtime/controller.rs, got {paths:?}"
        );
        assert_eq!(entries[0]["directory"], false);
        assert_eq!(hit["truncated"], false);

        // Empty query returns shallow files first sorted alphabetically.
        let empty = search(
            State(a),
            Path("b".into()),
            Query(SearchQuery {
                q: "".into(),
                limit: Some(10),
                thread: None,
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;
        let empty_paths: Vec<&str> = empty["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["path"].as_str())
            .collect();
        assert_eq!(empty_paths[0], "ctrl");
    }

    #[tokio::test]
    async fn fuzzy_search_respects_gitignore_and_excludes_dotfiles_and_node_modules() {
        let (a, temp) = super::super::tests::fixture();
        let root = temp.path();
        std::fs::write(
            root.join(".gitignore"),
            "# comment\n*.log\n!keep.log\n/root_only.txt\ngenerated/\n**/cache/*.tmp\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("sub/cache")).unwrap();
        std::fs::create_dir_all(root.join("generated")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::create_dir_all(root.join("dist")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();

        std::fs::write(root.join("debug.log"), b"ignored").unwrap();
        std::fs::write(root.join("keep.log"), b"kept").unwrap();
        std::fs::write(root.join("root_only.txt"), b"ignored at root").unwrap();
        std::fs::write(root.join("sub/root_only.txt"), b"kept in sub").unwrap();
        std::fs::write(root.join("sub/cache/a.tmp"), b"ignored via **").unwrap();
        std::fs::write(root.join("generated/out.rs"), b"ignored dir").unwrap();
        std::fs::write(root.join("node_modules/pkg/index.js"), b"excluded").unwrap();
        std::fs::write(root.join("target/debug/bin"), b"excluded").unwrap();
        std::fs::write(root.join("dist/bundle.js"), b"excluded").unwrap();
        std::fs::write(root.join(".env"), b"SECRET=1").unwrap();
        std::fs::write(root.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
        std::fs::write(root.join("src_main.rs"), b"fn main() {}").unwrap();

        let res = search(
            State(a),
            Path("b".into()),
            Query(SearchQuery {
                q: "".into(),
                limit: Some(60),
                thread: None,
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;

        let paths: Vec<&str> = res["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["path"].as_str())
            .collect();
        assert!(
            paths.contains(&"keep.log"),
            "negated rule should keep keep.log: {paths:?}"
        );
        assert!(
            paths.contains(&"sub/root_only.txt"),
            "anchored rule only ignores root: {paths:?}"
        );
        assert!(paths.contains(&"src_main.rs"), "{paths:?}");
        for forbidden in [
            "debug.log",
            "root_only.txt",
            "sub/cache/a.tmp",
            "generated/out.rs",
            "node_modules/pkg/index.js",
            "target/debug/bin",
            "dist/bundle.js",
            ".env",
            ".git/HEAD",
            ".gitignore",
        ] {
            assert!(
                !paths.contains(&forbidden),
                "{forbidden} must be excluded: {paths:?}"
            );
        }
    }

    /// Only the exact names are build folders, also where the disk ignores case.
    #[tokio::test]
    async fn a_folder_named_target_can_be_opened_searched_and_attached_from() {
        use super::super::workspace_files::{draft_from_workspace, files, WorkspaceAttachment};
        let (a, temp) = super::super::tests::fixture();
        for path in ["Target/brief.txt", "Build/plan.txt"] {
            let path = temp.path().join(path);
            std::fs::create_dir(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"Example").unwrap();
        }
        let list = files(
            State(a.clone()),
            Path("b".into()),
            HeaderMap::new(),
            Query(super::super::FileQuery {
                path: String::new(),
                inline: false,
            }),
        )
        .await
        .unwrap()
        .0;
        let found = search(
            State(a.clone()),
            Path("b".into()),
            Query(SearchQuery {
                q: ".txt".into(),
                limit: None,
                thread: None,
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;
        for (shown, expected) in [
            (list, ["Build", "Target"]),
            (found, ["Build/plan.txt", "Target/brief.txt"]),
        ] {
            let mut paths: Vec<_> = shown["entries"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|entry| entry["path"].as_str())
                .collect();
            paths.sort();
            assert_eq!(paths, expected);
        }
        let attached = draft_from_workspace(
            State(a),
            Path("b".into()),
            HeaderMap::new(),
            Query(WorkspaceAttachment {
                path: "Target/brief.txt".into(),
                thread: String::new(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(attached.0["filename"], "brief.txt");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fuzzy_search_refuses_symlinks_to_files_and_directories() {
        let (a, temp) = super::super::tests::fixture();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"top-secret").unwrap();
        std::fs::write(temp.path().join("normal.txt"), b"ok").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            temp.path().join("linked_secret.txt"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join("linked_dir")).unwrap();

        let res = search(
            State(a),
            Path("b".into()),
            Query(SearchQuery {
                q: "".into(),
                limit: Some(60),
                thread: None,
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap()
        .0;

        let paths: Vec<&str> = res["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["path"].as_str())
            .collect();
        assert_eq!(paths, vec!["normal.txt"]);
    }
}
