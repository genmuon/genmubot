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

fn main() {
    println!("cargo:rerun-if-env-changed=GENMUBOT_EMBED_GIT_STAMP");
    println!("cargo:rerun-if-changed=../shared/packed.rs");
    let embed_git_stamp = env::var("PROFILE").as_deref() == Ok("release")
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
    packed::pack_dictionaries("../shared/locales");
    println!("cargo:rerun-if-changed=build.rs");
}
