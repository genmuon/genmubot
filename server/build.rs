//! Records the exact source in the program, for the release manifest and acceptance report.
use std::{env, fs, path::Path, process::Command};

#[allow(dead_code)]
#[path = "../shared/packed.rs"]
mod packed;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn write_if_changed(path: &Path, content: impl AsRef<[u8]>) {
    let content = content.as_ref();
    if fs::read(path).ok().as_deref() != Some(content) {
        fs::write(path, content).unwrap();
    }
}

/// The setup wizard loads before the app. Ship only its own lines from the shared dictionaries
/// in its existing script, so the page needs no extra request.
fn localized_assets() {
    use serde_json::Value;
    let keys: Value = serde_json::from_str(include_str!("src/browser_words.json")).unwrap();
    let setup_keys = keys["setup"].as_object().unwrap();
    let mut setup = serde_json::Map::new();
    for entry in fs::read_dir("../shared/locales").unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let locale = path.file_stem().unwrap().to_str().unwrap();
        let words: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let lines = setup_keys
            .iter()
            .map(|(name, key)| {
                let key = key.as_str().unwrap();
                let value = words["ui"][key].as_str().unwrap_or_else(|| {
                    assert_eq!(
                        locale, "zh",
                        "missing {locale} translation for setup: {key}"
                    );
                    key
                });
                (name.clone(), Value::from(value))
            })
            .collect();
        setup.insert(locale.to_owned(), Value::Object(lines));
    }
    let out = env::var_os("OUT_DIR").unwrap();
    // Keep dictionary text inside the script even when a translated line contains HTML.
    let json = Value::Object(setup).to_string().replace('<', "\\u003c");
    let script = fs::read_to_string("src/setup.html")
        .unwrap()
        .replace("/* bundled words */{}", &json);
    write_if_changed(&Path::new(&out).join("setup.html"), script);
    println!("cargo:rerun-if-changed=src/setup.html");
    println!("cargo:rerun-if-changed=src/browser_words.json");
}

/// Paths relative to `server/` whose contents affect the `genmubot-server` build.
/// Watching only these avoids invalidating release builds on edits in unrelated directories
/// (such as `web/`, `docs/`, `mobile/`, `client-*`, or `enterprise-*`).
const SERVER_INPUT_PATHS: &[&str] = &[
    ".",
    "../shared",
    "../widget",
    "../collab",
    "../helper/windows",
    "../Cargo.toml",
    "../Cargo.lock",
];

fn collect_braced_labels(text: &str, out: &mut std::collections::BTreeSet<String>) {
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            break;
        };
        let candidate = &after[..end];
        if !candidate.is_empty() && !candidate.contains('\n') && !candidate.contains('{') {
            out.insert(candidate.to_owned());
        }
        rest = &after[end + 1..];
    }
}

fn collect_heading_substrings(text: &str, out: &mut std::collections::BTreeSet<String>) {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('#') {
            continue;
        }
        let title = trimmed.trim_start_matches('#').trim();
        let chars: Vec<char> = title.chars().collect();
        for start in 0..chars.len() {
            for end in (start + 2)..=chars.len() {
                out.insert(chars[start..end].iter().collect());
            }
        }
    }
}

fn collect_rust_string_literals(text: &str, out: &mut std::collections::BTreeSet<String>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                let mut depth = 1usize;
                while i + 1 < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
        }
        if bytes[i] == b'r' {
            let is_raw_prefix = i == 0
                || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                || (matches!(bytes[i - 1], b'b' | b'c')
                    && (i == 1 || (!bytes[i - 2].is_ascii_alphanumeric() && bytes[i - 2] != b'_')));
            if is_raw_prefix {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] == b'#' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    let is_plain_str = i == 0 || !matches!(bytes[i - 1], b'b' | b'c');
                    let hashes = j - (i + 1);
                    let content_start = j + 1;
                    i = content_start;
                    let mut content_end = None;
                    while i < bytes.len() {
                        if bytes[i] == b'"'
                            && i + 1 + hashes <= bytes.len()
                            && bytes[i + 1..i + 1 + hashes].iter().all(|&b| b == b'#')
                        {
                            content_end = Some(i);
                            i += 1 + hashes;
                            break;
                        }
                        i += 1;
                    }
                    if is_plain_str {
                        if let Some(end) = content_end {
                            let literal = &text[content_start..end];
                            if !literal.is_empty() && literal.len() <= 256 {
                                out.insert(literal.to_owned());
                            }
                        }
                    }
                    continue;
                }
            }
        }
        if bytes[i] == b'"' && (i == 0 || bytes[i - 1] != b'\'') {
            i += 1;
            let mut literal = String::new();
            let mut valid = true;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\\' {
                    i += 1;
                    if i >= bytes.len() {
                        valid = false;
                        break;
                    }
                    match bytes[i] {
                        b'"' if valid => literal.push('"'),
                        b'\\' if valid => literal.push('\\'),
                        b'n' if valid => literal.push('\n'),
                        b'r' if valid => literal.push('\r'),
                        b't' if valid => literal.push('\t'),
                        b'"' | b'\\' | b'n' | b'r' | b't' => {}
                        _ => {
                            valid = false;
                        }
                    }
                    i += text[i..].chars().next().map_or(1, char::len_utf8);
                } else {
                    let ch = text[i..].chars().next().unwrap();
                    if valid {
                        literal.push(ch);
                    }
                    i += ch.len_utf8();
                }
            }
            if valid && !literal.is_empty() && literal.len() <= 256 {
                out.insert(literal);
            }
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
}

fn collect_rust_sources(dir: &Path, out: &mut std::collections::BTreeSet<String>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            println!("cargo:rerun-if-changed={}", path.display());
            if let Ok(text) = fs::read_to_string(&path) {
                collect_rust_string_literals(&text, out);
            }
        }
    }
}

/// Packs only the `"server"` map and the `"ui"` keys referenced by server manuals, greetings,
/// setup pages, and OSS server HTML responses (reading only files inside `oss/`).
fn pack_server_dictionaries() {
    use serde_json::{Map, Value};
    use std::collections::BTreeSet;

    let mut ui_keys = BTreeSet::new();
    collect_rust_sources(Path::new("src"), &mut ui_keys);
    for path in ["src/cat/manual.md", "src/cat.rs", "src/bot_config.rs"] {
        println!("cargo:rerun-if-changed={path}");
        let text = fs::read_to_string(path).unwrap();
        collect_braced_labels(&text, &mut ui_keys);
        if path == "src/cat/manual.md" {
            collect_heading_substrings(&text, &mut ui_keys);
        }
    }
    let browser: Value = serde_json::from_str(include_str!("src/browser_words.json")).unwrap();
    if let Some(setup) = browser["setup"].as_object() {
        for key in setup.values().filter_map(Value::as_str) {
            ui_keys.insert(key.to_owned());
        }
    }
    for key in [
        "小猫",
        "Genmu Account 登录还没接入。",
        "登录",
        "测试登录",
        "名字",
        "Genmubot 市场",
        "待审核",
        "定时任务",
        "挂件",
        "通过",
        "驳回原因",
        "驳回",
        "举报列表",
        "强制下架",
        "关闭举报",
        "审核",
        "连接已完成",
        "连接未完成，请在客户端重试",
        "返回 Genmubot",
    ] {
        ui_keys.insert(key.to_owned());
    }

    println!("cargo:rerun-if-changed=../shared/locales");
    for entry in fs::read_dir("../shared/locales").unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_some_and(|kind| kind == "json") && !file.ends_with("zh.json") {
            println!("cargo:rerun-if-changed={}", file.display());
            let words: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            let mut ui = Map::new();
            if let Some(source_ui) = words["ui"].as_object() {
                for key in &ui_keys {
                    if let Some(value) = source_ui.get(key) {
                        ui.insert(key.clone(), value.clone());
                    }
                }
            }
            let mut subset = Map::new();
            subset.insert("ui".to_owned(), Value::Object(ui));
            subset.insert("server".to_owned(), words["server"].clone());
            let raw = serde_json::to_vec(&Value::Object(subset)).unwrap();
            let name = file.file_name().unwrap().to_str().unwrap();
            packed::pack_bytes(name, &raw);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=GENMUBOT_EMBED_GIT_STAMP");
    println!("cargo:rerun-if-changed=../shared/packed.rs");
    let embed_git_stamp = matches!(env::var("PROFILE").as_deref(), Ok("release" | "dist"))
        || env::var("GENMUBOT_EMBED_GIT_STAMP").is_ok_and(|v| !v.is_empty() && v != "0");
    if embed_git_stamp {
        // The release manifest and acceptance report must name the exact source in the binary.
        for path in ["HEAD", "index", "packed-refs"] {
            if let Some(path) = git(&["rev-parse", "--git-path", path]) {
                println!("cargo:rerun-if-changed={path}");
            }
        }
        if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"]) {
            if let Some(path) = git(&["rev-parse", "--git-path", &reference]) {
                println!("cargo:rerun-if-changed={path}");
            }
        }
        let mut ls_args = vec!["ls-files", "--"];
        ls_args.extend_from_slice(SERVER_INPUT_PATHS);
        if let Some(files) = git(&ls_args) {
            for file in files.lines() {
                println!("cargo:rerun-if-changed={file}");
            }
        }
        let revision = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into());
        let mut status_args = vec!["status", "--porcelain", "--untracked-files=normal", "--"];
        status_args.extend_from_slice(SERVER_INPUT_PATHS);
        let dirty = git(&status_args).is_none_or(|status| !status.is_empty());
        println!("cargo:rustc-env=GENMUBOT_REVISION={revision}");
        println!("cargo:rustc-env=GENMUBOT_DIRTY={dirty}");
    } else {
        // Dev/test builds skip repo-wide git watching so unrelated edits never invalidate server.
        println!("cargo:rustc-env=GENMUBOT_REVISION=dev");
        println!("cargo:rustc-env=GENMUBOT_DIRTY=false");
    }
    println!(
        "cargo:rustc-env=GENMUBOT_TARGET={}",
        env::var("TARGET").unwrap()
    );
    localized_assets();
    pack_server_dictionaries();
    println!("cargo:rerun-if-changed=build.rs");
}
