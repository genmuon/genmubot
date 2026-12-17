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
    // Keep dictionary text inside the script even when a translated line contains HTML.
    let json = Value::Object(setup).to_string().replace('<', "\\u003c");
    let script = fs::read_to_string("src/setup.html")
        .unwrap()
        .replace("/* bundled words */{}", &json);
    packed::pack_bytes("setup.html", script.as_bytes());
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

/// Packs only the `"server"` map and the `"ui"` keys referenced by server manuals, greetings,
/// setup pages, and OSS server HTML responses (reading only files inside `oss/`).
fn pack_server_dictionaries() {
    use serde_json::{Map, Value};
    use std::collections::BTreeSet;

    let mut ui_keys = BTreeSet::new();
    packed::collect_rust_sources(Path::new("src"), &mut ui_keys);
    for path in ["src/cat/manual.md", "src/cat.rs", "src/bot_config.rs"] {
        println!("cargo:rerun-if-changed={path}");
        let text = fs::read_to_string(path).unwrap();
        packed::collect_braced_labels(&text, &mut ui_keys);
        if path == "src/cat/manual.md" {
            packed::collect_heading_substrings(&text, &mut ui_keys);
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

fn pack_emoji_allowlist() {
    println!("cargo:rerun-if-changed=../shared/emoji/catalog.json");
    let entries: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read("../shared/emoji/catalog.json").unwrap()).unwrap();
    let mut lines = Vec::new();
    for entry in &entries {
        lines.push(entry[0].as_str().unwrap());
        if let Some(variants) = entry.get(4).and_then(serde_json::Value::as_array) {
            for v in variants {
                lines.push(v[0].as_str().unwrap());
            }
        }
    }
    packed::pack_bytes("emoji-allowed.txt", lines.join("\n").as_bytes());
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
    pack_emoji_allowlist();
    packed::pack("src/cat/manual.md");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        packed::pack("../helper/windows/bridge.ps1");
        packed::pack("../helper/windows/runtime.ps1");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
