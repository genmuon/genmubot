use super::*;

/// Keys stay in the order JavaScript's sort gives them (UTF-16 code units), as the website's
/// sort-locales.mjs writes them: lines added at the same time then land apart and merge cleanly.
#[test]
fn locale_keys_stay_sorted() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../shared/locales");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let mut previous: Option<Vec<u16>> = None;
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            if !line.starts_with("    \"") {
                previous = None;
                continue;
            }
            let key = serde_json::Deserializer::from_str(line.trim_start())
                .into_iter::<String>()
                .next()
                .unwrap()
                .unwrap();
            let units: Vec<u16> = key.encode_utf16().collect();
            assert!(
                previous.as_ref().is_none_or(|p| *p < units),
                "{} is out of order at {key:?}",
                path.display()
            );
            previous = Some(units);
        }
    }
}

fn dictionary(language: &str, part: &str) -> HashMap<String, String> {
    let all = serde_json::from_str(&bundled_json(language)).unwrap();
    let mut dict: HashMap<String, String> = lines(&all, part).collect();
    let overlay: Value = serde_json::from_str(builtin_overlay_json(language)).unwrap();
    dict.extend(lines(&overlay, part));
    dict
}

#[test]
fn every_packed_dictionary_opens_as_the_file_it_was() {
    for (code, _) in LANGUAGES {
        let file = format!(
            "{}/../shared/locales/{code}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        assert_eq!(bundled_json(code), std::fs::read_to_string(file).unwrap());
    }
}

/// Scripts read the languages from the file names (`bump.py`, the website); the app reads
/// `LANGUAGES`. Adding a language means both.
#[test]
fn the_locale_files_are_exactly_the_languages() {
    let dir = format!("{}/../shared/locales", env!("CARGO_MANIFEST_DIR"));
    let mut files = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|f| {
            let name = f.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".json").map(str::to_owned)
        })
        .collect::<Vec<_>>();
    let mut codes = LANGUAGES.map(|(code, _)| code.to_owned()).to_vec();
    files.sort();
    codes.sort();
    assert_eq!(files, codes);
}

#[test]
fn native_permission_and_disconnect_copy_always_names_the_primary_server() {
    let keys = [
        "允许此 Bot 读写主服务器上的所有文件",
        "它将不受沙盒限制，能读改主服务器上的任何文件，包括 SSH 密钥和其他项目。只给你信任的 Bot。",
        "Gmail、云端硬盘、日历和 Google Play 会一起断开，主服务器上的授权会删除。",
        "主服务器上的授权会删除，Bot 不能再用它。",
    ];
    for language in ["zh", "en", "ja"] {
        let words = dictionary(language, "ui");
        for key in keys {
            let text = words.get(key).map_or(key, String::as_str);
            assert!(text.contains(match language {
                "zh" => "主服务器",
                "ja" => "メインサーバー",
                _ => "primary server",
            }));
            assert!(
                !text.contains("this computer")
                    && !text.contains("このコンピュータ")
                    && !text.contains("本设备")
            );
        }
    }
}

#[test]
fn languages_and_dictionaries() {
    assert_eq!(language("ja-JP"), "ja");
    assert_eq!(language("zh-Hans-CN"), "zh");
    assert_eq!(language("zh-CN"), "zh");
    assert_eq!(language("zh_CN.UTF-8"), "zh");
    assert_eq!(language("zh"), "zh");
    assert_eq!(language("zh-TW"), "zh-Hant");
    assert_eq!(language("zh-Hant-HK"), "zh-Hant");
    assert_eq!(language("zh-Hant"), "zh-Hant");
    assert_eq!(language("ja_JP.UTF-8"), "ja");
    assert_eq!(language("fr"), "fr");
    assert_eq!(language("pt-BR"), "pt");
    assert_eq!(language("in_ID"), "id");
    assert_eq!(language("sv-SE"), "en");
    assert_eq!(language(""), "en");
    for (code, _) in LANGUAGES {
        assert_eq!(language(code), code);
    }
    assert_eq!(
        dictionary("en", "ui").get("发送").map(String::as_str),
        Some("Send")
    );
    assert_eq!(
        matches("剩 {0}%，{1} 重置", "剩 40%，明天 重置"),
        Some(vec!["40".into(), "明天".into()])
    );
    assert_eq!(matches("{0} 个", "3 个"), Some(vec!["3".into()]));
    assert_eq!(matches("{0} 个", " 个"), None);
}

/// A line keeps the {0}s of its English one, or the screen shows a wrong value or none.
#[test]
fn every_language_covers_the_catalog_and_keeps_its_placeholders() {
    fn blanks(line: &str) -> Vec<&str> {
        let mut found: Vec<_> = line
            .split('{')
            .skip(1)
            .filter_map(|rest| Some(rest.split_once('}')?.0))
            .filter(|inside| !inside.is_empty() && inside.bytes().all(|b| b.is_ascii_digit()))
            .collect();
        found.sort_unstable();
        found
    }
    for (code, _) in LANGUAGES {
        for part in ["ui", "server"] {
            let english = dictionary("en", part);
            let translated = dictionary(code, part);
            if code != "zh" {
                for key in english.keys() {
                    assert!(
                        translated
                            .get(key)
                            .is_some_and(|text| !text.trim().is_empty()),
                        "{code}.{part} is missing {key:?}"
                    );
                }
            }
            for (key, line) in translated {
                let source = english.get(&key).unwrap_or(&key);
                assert_eq!(blanks(&line), blanks(source), "{code}.{part}: {key}");
            }
        }
    }
}

#[test]
fn widget_permission_lines_have_one_template_each() {
    // The server writes these with the names filled in. A second template that also fits
    // would leave the translation to the map's order.
    let asks = [
        ("读取你的 github", "读取你的 {0}"),
        ("访问 api.example.com", "访问 {0}"),
        (
            "使用你填的「kuro」，只发给 127.0.0.1",
            "使用你填的「{0}」，只发给 {1}",
        ),
        (
            "每 30 分钟在后台运行一次，可能给你发提醒",
            "每 {0} 分钟在后台运行一次，可能给你发提醒",
        ),
    ];
    for language in ["en", "ja"] {
        let server = dictionary(language, "server");
        for (ask, key) in asks {
            let fits: Vec<&str> = server
                .keys()
                .map(String::as_str)
                .filter(|key| matches(key, ask).is_some())
                .collect();
            assert_eq!(fits, [key], "{language}: {ask}");
        }
    }
}

#[test]
fn mention_error_keeps_the_plugin_id() {
    let key = "所选插件不可用或未授权：{0}";
    let message = "所选插件不可用或未授权：fixture.plugin-1";
    let values = matches(key, message).unwrap();
    assert_eq!(values, ["fixture.plugin-1"]);
    for language in ["en", "ja"] {
        let server = dictionary(language, "server");
        assert!(fill(&server[key], &[&values[0]]).ends_with(&values[0]));
    }
}

#[test]
fn native_update_labels_keep_the_version_in_both_translations() {
    for language in ["en", "ja"] {
        let words = dictionary(language, "ui");
        for key in [
            "正在下载 {0}…",
            "{0} 已下载",
            "正在准备更新到 {0}…",
            "重启将停止正在运行的任务",
            "重启更新",
            "更新失败",
            "更新配置缺失或无效",
            "请重新打开应用以重试。",
            "请重新打开应用以重试更新。",
        ] {
            let translated = words.get(key).unwrap();
            assert_ne!(translated, key);
            if key.contains("{0}") {
                assert!(fill(translated, &["0.3.3"]).contains("0.3.3"));
            }
        }
    }
}

#[test]
fn native_update_error_translation_has_fixed_captions() {
    for (message, key) in [
        ("Update request timed out", "更新请求超时"),
        (
            "Could not connect to the update server",
            "无法连接更新服务器",
        ),
        ("Update request failed", "更新请求失败"),
        (
            "Update configuration is missing or invalid",
            "更新配置缺失或无效",
        ),
    ] {
        assert_eq!(update_error(message), Some(key));
        assert_eq!(dictionary("en", "ui")[key], message);
        assert_ne!(dictionary("ja", "ui")[key], message);
    }
    for other in [
        "Update request failed: private detail",
        "Update server returned HTTP 40",
        "Update server returned HTTP ４０４",
        "Update server returned HTTP 404 extra detail",
        "unrelated error",
    ] {
        assert_eq!(update_error(other), None);
    }
}

#[test]
fn an_update_server_http_status_shows_a_plain_caption_without_the_code() {
    let (en, ja) = (dictionary("en", "ui"), dictionary("ja", "ui"));
    for status in ["401", "404", "500", "503"] {
        let message = format!("Update server returned HTTP {status}");
        let key = update_error(&message).unwrap();
        assert_eq!(key, "暂时拿不到更新，稍后再试");
        for caption in [key, en[key].as_str(), ja[key].as_str()] {
            assert!(!caption.contains(status) && !caption.contains("HTTP"));
        }
    }
}

#[test]
fn every_updater_message_has_a_caption() {
    let (en, ja) = (dictionary("en", "ui"), dictionary("ja", "ui"));
    for message in [
        "Could not initialize the update connection",
        "Could not read update metadata",
        "Could not open staged update",
        "Update package does not match its manifest",
        "Update package size does not match its manifest",
        "Update installer product version does not match",
        "Update installer signing certificate does not match",
        "Could not start the update installer",
        "Invalid update signature",
        "Invalid update manifest",
        "Unexpected update channel",
        "Missing update version",
        "Invalid update version",
        "Invalid update asset URL",
        "Invalid update hash",
        "Invalid update size",
        "Update metadata is too large",
        "Could not create update directory",
        "Could not stage update package",
        "Could not save update package",
        "Cannot find Windows PowerShell",
        "Could not start Windows installer verification",
        "Could not read Windows installer verification",
        "Windows could not verify the update installer",
    ] {
        let Some(key) = update_error(message) else {
            panic!("no caption: {message}");
        };
        assert!(en.contains_key(key) && ja.contains_key(key), "{key}");
    }
}

fn translation_key(source: &str) -> String {
    assert!(source.starts_with('"'), "quoted translation key");
    let mut escaped = false;
    for (at, ch) in source.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            // Use Rust's literal rules, including \n, \" and Unicode escapes.
            return syn::parse_str::<syn::LitStr>(&source[..=at])
                .expect("valid Rust translation string")
                .value();
        }
    }
    panic!("unterminated translation string");
}

#[test]
fn source_translation_keys_decode_rust_strings() {
    for (source, expected) in [
        (r#""普通 {0}", rest"#, "普通 {0}"),
        (r#""换行\n\n{0}", rest"#, "换行\n\n{0}"),
        (
            r#""引号 \"{0}\"，路径 C:\\tmp", rest"#,
            "引号 \"{0}\"，路径 C:\\tmp",
        ),
        (r#""\0\t\r\x41\u{732b}", rest"#, "\0\t\rA猫"),
        (r#""尾部\\", rest"#, "尾部\\"),
        (r#""反斜杠加引号\\\"", rest"#, "反斜杠加引号\\\""),
        ("\"跨行\\\n    接续\", rest", "跨行接续"),
        ("\"原样\n换行\", rest", "原样\n换行"),
    ] {
        assert_eq!(translation_key(source), expected, "{source}");
    }
}

#[test]
fn ask_cat_error_prompt_keeps_newlines_and_error() {
    let key = translation_key(r#""遇到这个报错，该怎么办？\n\n{0}", &[&words])"#);
    assert_eq!(key, "遇到这个报错，该怎么办？\n\n{0}");
    for language in ["en", "ja"] {
        let words = dictionary(language, "ui");
        let question = fill(&words[&key], &["fixture error"]);
        assert!(
            question.ends_with("\n\nfixture error"),
            "{language}: {question}"
        );
        assert!(!question.contains("{0}"));
    }
}

/// The web's rule for the desktop's words too: every t("…") has both translations.
#[test]
fn every_line_has_its_translations() {
    let (en, ja) = (dictionary("en", "ui"), dictionary("ja", "ui"));
    let mut missing = Vec::new();
    let mut files = vec![
        std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
        std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../client-rune/src")),
    ];
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(&path).unwrap().map(|f| f.unwrap().path()));
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy();
        if path.ends_with("i18n.rs")
            || path.extension().is_none_or(|e| e != "rs")
            || name.contains("test")
            || name.contains("fixture")
            || path.components().any(|c| c.as_os_str() == "tests")
        {
            continue; // As on the web, the module that defines t() is not read.
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let calls = source
            .match_indices("t(\"")
            .map(|(at, _)| (at, at + 3))
            .chain(source.match_indices("tr(\"").map(|(at, _)| (at, at + 4)))
            .chain(
                source
                    .match_indices("bundled_t(\"")
                    .map(|(at, _)| (at, at + 11)),
            );
        for (at, start) in calls {
            // Ignore suffix matches inside longer identifiers.
            if source[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let key = translation_key(&source[start - 1..]);
            if !(en.contains_key(&key) && ja.contains_key(&key)) {
                missing.push(format!(
                    "{}: {key}",
                    path.file_name().unwrap().to_string_lossy()
                ));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "needs en and ja:\n{}",
        missing.join("\n")
    );
}

/// The client's error exits translate what they show, and the server's words arrive
/// translated already: a line in the reader's language must come back unchanged.
#[test]
fn a_translated_line_reads_back_as_itself() {
    for (language, _) in LANGUAGES.iter().filter(|(code, _)| *code != "zh") {
        let words = Words::load(language, None);
        for line in words.ui.values().chain(words.server.values()) {
            let shown = fill(line, &["7"; 4]);
            if words.ui.contains_key(&shown) || words.server.contains_key(&shown) {
                continue;
            }
            assert_eq!(server_text(&words, &shown), shown, "{language}");
        }
    }
}

#[test]
fn a_text_pack_goes_over_the_bundled_lines_and_only_those_it_names() {
    let pack = serde_json::json!({
        "en": {"ui": {"发送": "Post", "新按钮": "New button", "不是文字": 3}, "server": {"新的一句": "A new line"}},
        "zh": {"ui": {"发送": "发出"}},
    });
    let en = Words::load("en", Some(&pack));
    assert_eq!(en.ui("发送"), Some("Post"));
    assert_eq!(en.ui("不是文字"), None);
    assert_eq!(en.ui.get("发送"), Words::load("en", None).ui.get("发送"));
    assert_eq!(server_text(&en, "新的一句"), "A new line");
    assert_eq!(Words::load("zh", Some(&pack)).ui("发送"), Some("发出"));
    // A language the pack leaves out keeps what came with the app.
    let ja = Words::load("ja", Some(&pack));
    assert_eq!(ja.ui("发送"), Words::load("ja", None).ui("发送"));
    let fr = Words::load("fr", Some(&pack));
    assert_eq!(fr.ui("发送"), Words::load("fr", None).ui("发送"));
    assert_eq!(fr.ui("新按钮"), Some("New button"));
    assert!(!fr.ui.contains_key("新按钮"));
    assert_eq!(server_text(&fr, "新的一句"), "A new line");
}

#[test]
fn first_pack_and_init_stay_in_sync_in_both_orders() {
    for pack_first in [false, true] {
        let localization = RwLock::new(Localization::new());
        let pack = || {
            serde_json::json!({
                "en": {"ui": {"发送": "Post"}},
                "ja": {"ui": {"发送": "投函"}},
            })
        };
        std::thread::scope(|scope| {
            let mut state = localization.write().unwrap();
            let (ready, started) = std::sync::mpsc::sync_channel(0);
            let localization = &localization;
            scope.spawn(move || {
                ready.send(()).unwrap();
                let mut state = localization.write().unwrap();
                if pack_first {
                    state.init("en");
                } else {
                    state.overlay(Some(pack()));
                }
            });
            started.recv().unwrap();
            if pack_first {
                state.overlay(Some(pack()));
                assert_eq!(state.hot("发送"), Some("Post"));
            } else {
                state.init("en");
            }
        });
        let mut state = localization.into_inner().unwrap();
        assert_eq!(state.hot("发送"), Some("Post"));
        assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("Post"));
        state.set_language("ja-JP");
        assert_eq!(state.hot("发送"), Some("投函"));
        assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("投函"));
        state.overlay(None);
        assert_eq!(state.hot("发送"), None);
        assert_eq!(
            state.words.as_ref().unwrap().ui("发送"),
            Words::load("ja", None).ui("发送")
        );
    }
}

#[test]
fn compressed_pack_overlay_survives_language_switches_and_releases_pre_init_cache() {
    let mut state = Localization::new();
    let pack = serde_json::json!({
        "en": {"ui": {"发送": "Ship", "新按钮": "New button"}, "server": {"服务行": "Server EN"}},
        "ja": {"ui": {"发送": "送る"}, "server": {"服务行": "サーバー JA"}},
        "fr": {"ui": {"发送": "Envoyer"}},
    });
    state.overlay(Some(pack));
    assert_eq!(state.hot("发送"), Some("Ship"));
    assert!(!state.pack.as_ref().unwrap().compressed.is_empty());
    assert!(!state.pack.as_ref().unwrap().en_ui_pre_init.is_empty());

    state.init("en");
    assert!(state.pack.as_ref().unwrap().en_ui_pre_init.is_empty());
    assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("Ship"));

    state.set_language("ja-JP");
    assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("送る"));
    assert_eq!(
        server_text(state.words.as_ref().unwrap(), "服务行"),
        "サーバー JA"
    );

    state.set_language("fr-FR");
    assert_eq!(state.words.as_ref().unwrap().ui("发送"), Some("Envoyer"));
    assert_eq!(
        state.words.as_ref().unwrap().ui("新按钮"),
        Some("New button")
    );

    state.overlay(None);
    assert!(state.pack.is_none());
    assert_eq!(
        state.words.as_ref().unwrap().ui("发送"),
        Words::load("fr", None).ui("发送")
    );
}

#[test]
fn next_release_shows_bundled_chinese_without_the_previous_pack() {
    let shipped: Value = serde_json::from_str(&bundled_json("zh")).unwrap();
    assert!(shipped["ui"].is_object() && shipped["server"].is_object());

    let next_release = r#"{"ui":{"发送":"发出"},"server":{"已用 {0} 个":"使用了 {0} 个"}}"#;
    let words = Words::from_json("zh", next_release, None);
    assert_eq!(words.ui("发送"), Some("发出"));
    assert_eq!(server_text(&words, "已用 3 个"), "使用了 3 个");
    assert_eq!(words.ui("其他原文"), None);

    let pack = serde_json::json!({"zh": {"ui": {"发送": "立即发送"}}});
    let words = Words::from_json("zh", next_release, Some(&pack));
    assert_eq!(words.ui("发送"), Some("立即发送"));
    assert_eq!(words.ui["发送"], "发出");
    assert_eq!(server_text(&words, "已用 3 个"), "使用了 3 个");
}

#[test]
fn region_parser_handles_bcp47_posix_extensions_and_overrides() {
    assert_eq!(region_from_tag("en_GB.UTF-8").as_deref(), Some("GB"));
    assert_eq!(region_from_tag("en_UK.UTF-8").as_deref(), Some("UK"));
    assert_eq!(region_from_tag("zh-Hans-CN").as_deref(), Some("CN"));
    assert_eq!(region_from_tag("de-DE@euro").as_deref(), Some("DE"));
    assert_eq!(region_from_tag("en-US").as_deref(), Some("US"));
    assert_eq!(region_from_tag("en-US-u-rg-dezzzz").as_deref(), Some("DE"));
    assert_eq!(region_from_tag("en_US@rg=gbzzzz").as_deref(), Some("GB"));
    // Extensions, charsets, UN M.49 regions, and POSIX C must never invent a false region.
    assert_eq!(region_from_tag("C"), None);
    assert_eq!(region_from_tag("POSIX"), None);
    assert_eq!(region_from_tag("de-u-ca-gregory"), None);
    assert_eq!(region_from_tag("fr-u-hc-h23"), None);
    assert_eq!(region_from_tag("en-150-u-ca-gregory"), None);
    assert_eq!(region_from_tag("de.EUC-JP"), None);
    assert_eq!(region_from_tag("fr@ab"), None);
}

#[test]
fn ios_explains_every_system_permission_in_every_app_language() {
    let ios_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../client-rune/ios");
    if !ios_dir.is_dir() {
        // Proprietary iOS shell is stripped in the Personal Open-Source Edition.
        return;
    }
    let plist = std::fs::read_to_string(ios_dir.join("Genmubot/Info.plist")).unwrap();
    let catalog: Value = serde_json::from_str(
        &std::fs::read_to_string(ios_dir.join("Genmubot/InfoPlist.xcstrings")).unwrap(),
    )
    .unwrap();
    let keys: Vec<_> = plist
        .split("<key>")
        .filter_map(|entry| entry.split_once("</key>"))
        .map(|(key, _)| key)
        .filter(|key| key.ends_with("UsageDescription"))
        .collect();
    assert!(!keys.is_empty());
    for (locale, _) in LANGUAGES {
        let apple = match locale {
            "zh" => "zh-Hans",
            "pt" => "pt-BR",
            other => other,
        };
        for key in &keys {
            let unit = &catalog["strings"][*key]["localizations"][apple]["stringUnit"];
            assert_eq!(unit["state"], "translated", "{apple}: {key}");
            assert!(
                unit["value"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty()),
                "{apple}: {key}"
            );
        }
    }
}

/// Every locale JSON file has zero duplicate keys
/// in raw JSON text (which `serde_json` silently overwrites!) and exact key-set parity
/// across all non-`zh` locales against `en.json`.
#[test]
fn locale_json_files_have_no_raw_duplicate_keys_and_exact_key_parity() {
    /// Walks a flat JSON object (`"ui"` or `"server"`) and returns its keys in raw file order.
    fn raw_object_keys(section: &str) -> Vec<String> {
        let mut keys = Vec::new();
        let bytes = section.as_bytes();
        let mut i = 0;
        let mut depth = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => {
                    depth += 1;
                    i += 1;
                }
                b'}' => {
                    depth = depth.saturating_sub(1);
                    i += 1;
                }
                b'"' => {
                    let start = i;
                    i += 1;
                    let mut esc = false;
                    while i < bytes.len() {
                        if esc {
                            esc = false;
                        } else if bytes[i] == b'\\' {
                            esc = true;
                        } else if bytes[i] == b'"' {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                    let raw_str = &section[start..i];
                    let mut j = i;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if depth == 2 && j < bytes.len() && bytes[j] == b':' {
                        let decoded: String =
                            serde_json::from_str(raw_str).expect("valid JSON string key");
                        keys.push(decoded);
                    }
                }
                _ => i += 1,
            }
        }
        keys
    }

    let en_ui: std::collections::BTreeSet<String> = dictionary("en", "ui").into_keys().collect();
    let en_server: std::collections::BTreeSet<String> =
        dictionary("en", "server").into_keys().collect();

    for (code, _) in LANGUAGES {
        let raw = bundled_json(code);
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        let ui_len = parsed["ui"].as_object().unwrap().len();
        let server_len = parsed["server"].as_object().unwrap().len();
        let raw_keys = raw_object_keys(&raw);
        assert_eq!(
            raw_keys.len(),
            ui_len + server_len,
            "{code}.json contains duplicate keys (raw={} vs parsed={})",
            raw_keys.len(),
            ui_len + server_len
        );
        if code != "zh" {
            let ui: std::collections::BTreeSet<String> =
                dictionary(code, "ui").into_keys().collect();
            let server: std::collections::BTreeSet<String> =
                dictionary(code, "server").into_keys().collect();
            assert_eq!(ui, en_ui, "{code}.json ui keys diverge from en.json");
            assert_eq!(
                server, en_server,
                "{code}.json server keys diverge from en.json"
            );
        }
    }
}

#[test]
fn compiled_templates_match_prefix_wildcard_lazy_and_edge_cases() {
    let json = r#"{
            "ui": {"发送": "Send"},
            "server": {
                "精确匹配": "Exact match",
                "已用 {0}，剩 {1}": "Used {0}, left {1}",
                "{0} 个文件已上传": "{0} files uploaded",
                "路径 {0}/{1}/{2}": "Path {0}/{1}/{2}"
            }
        }"#;
    let words = Words::from_json("en", json, None);
    assert!(words.templates_by_first.contains_key(&'已'));
    assert!(words.templates_by_first.contains_key(&'路'));
    assert_eq!(words.wildcard_templates.len(), 1);

    // Exact server & UI hits
    assert_eq!(server_text(&words, "精确匹配"), "Exact match");
    assert_eq!(server_text(&words, "发送"), "Send");
    assert_eq!(server_text(&words, ""), "");

    // Prefix-bucketed templates (lazy multi-placeholder & CJK)
    assert_eq!(server_text(&words, "已用 3，剩 7"), "Used 3, left 7");
    assert_eq!(
        server_text(&words, "已用 1，剩 2，剩 3"),
        "Used 1, left 2，剩 3"
    );
    assert_eq!(server_text(&words, "已用 ，剩 7"), "已用 ，剩 7");
    assert_eq!(server_text(&words, "已用 3，剩 "), "已用 3，剩 ");
    assert_eq!(server_text(&words, "路径 a/b/c/d"), "Path a/b/c/d");

    // Wildcard-bucketed templates (starting with {0})
    assert_eq!(server_text(&words, "42 个文件已上传"), "42 files uploaded");
    assert_eq!(server_text(&words, " 个文件已上传"), " 个文件已上传");
    assert_eq!(matches("{0}{1}", "a"), None);
    assert_eq!(matches("{0}{1}", "ab"), Some(vec!["a".into(), "b".into()]));

    // update_error fast-path still covers 'G' and 'T' prefixes
    assert_eq!(
        update_error("Genmubot must run from its app bundle to update"),
        Some("Genmubot 需要从应用程序包运行才能更新")
    );
    assert_eq!(
        update_error("The update could not be installed"),
        Some("更新没能装上")
    );
    assert_eq!(update_error("发送"), None);

    // Recursive value translation translates only server_words keys
    let mut payload = serde_json::json!({
        "message": "已用 3，剩 7",
        "title": "42 个文件已上传",
        "ignored": "已用 3，剩 7",
        "nested": [{"error": "精确匹配", "text": "精确匹配"}]
    });
    translate_value_with(&mut payload, &words, &["message", "title", "error"], false);
    assert_eq!(payload["message"], "Used 3, left 7");
    assert_eq!(payload["title"], "42 files uploaded");
    assert_eq!(payload["ignored"], "已用 3，剩 7");
    assert_eq!(payload["nested"][0]["error"], "Exact match");
    assert_eq!(payload["nested"][0]["text"], "精确匹配");
}

struct GlobalI18nGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl GlobalI18nGuard {
    fn lock(reset_words: bool) -> Self {
        let lock = lock_test_language();
        clear_overlays_for_test();
        overlay(None);
        if reset_words {
            let mut guard = LOCALIZATION.write().unwrap();
            guard.words = None;
            bump_epoch();
        }
        Self { _lock: lock }
    }
}

impl Drop for GlobalI18nGuard {
    fn drop(&mut self) {
        overlay(None);
        clear_overlays_for_test();
    }
}

#[test]
fn overlay_registered_before_set_language_translates_ui_and_server_templates() {
    let _guard = GlobalI18nGuard::lock(true);

    register_overlay(
        "en",
        r#"{
                "ui": {
                    "企业工作台": "Enterprise Workspace",
                    "企业席位 {0}": "Enterprise seats {0}"
                },
                "server": {
                    "企业认证失败": "Enterprise authentication failed",
                    "企业配额已用 {0}/{1}": "Enterprise quota used {0}/{1}",
                    "{0} 个企业成员待审批": "{0} enterprise members pending approval"
                }
            }"#,
    );
    // Registration before init/set_language does not eagerly load dictionaries.
    assert!(LOCALIZATION.read().unwrap().words.is_none());

    set_language("en");

    assert_eq!(t("企业工作台", &[]), "Enterprise Workspace");
    assert_eq!(t("企业席位 {0}", &["12"]), "Enterprise seats 12");
    assert_eq!(bundled_t("企业工作台", &[]), "Enterprise Workspace");
    // Untouched core keys continue to work.
    assert_eq!(t("发送", &[]), dictionary("en", "ui")["发送"]);

    assert_eq!(t_server("企业认证失败"), "Enterprise authentication failed");
    assert_eq!(t_server("企业配额已用 8/10"), "Enterprise quota used 8/10");
    assert_eq!(
        t_server("5 个企业成员待审批"),
        "5 enterprise members pending approval"
    );

    let mut payload = serde_json::json!({
        "error": "企业配额已用 8/10",
        "message": "5 个企业成员待审批",
        "ignored": "企业认证失败"
    });
    translate_server_value(&mut payload, &["error", "message"]);
    assert_eq!(payload["error"], "Enterprise quota used 8/10");
    assert_eq!(payload["message"], "5 enterprise members pending approval");
    assert_eq!(payload["ignored"], "企业认证失败");
}

#[test]
fn a_chat_event_keeps_its_message_as_written() {
    let _guard = GlobalI18nGuard::lock(true);
    set_language("en");
    let line = "执行节点不在线。";
    let mut payload = serde_json::json!({
        "message": line,
        "entries": [{"event": {"kind": "failed", "data": {
            "message": line, "error": {"message": line}, "label": line
        }}}]
    });
    translate_server_value(&mut payload, &["message", "label"]);
    let data = &payload["entries"][0]["event"]["data"];
    assert_eq!(data["message"], line);
    assert_eq!(data["error"]["message"], line);
    assert_ne!(data["label"], line);
    assert_ne!(payload["message"], line);
}

#[test]
fn overlay_registered_after_set_language_updates_active_words_immediately() {
    let _guard = GlobalI18nGuard::lock(false);

    set_language("en");
    let core_send = dictionary("en", "ui")["发送"].clone();
    let core_new = dictionary("en", "ui")["+ 新建"].clone();
    let core_plugin_err = fill(
        &dictionary("en", "server")["所选插件不可用或未授权：{0}"],
        &["alpha"],
    );
    assert_eq!(t("发送", &[]), core_send);
    assert_eq!(t_server("所选插件不可用或未授权：alpha"), core_plugin_err);

    register_overlay(
        "en",
        r#"{
                "ui": {
                    "发送": "Dispatch",
                    "企业审计日志": "Enterprise Audit Log"
                },
                "server": {
                    "所选插件不可用或未授权：{0}": "Enterprise policy blocked plugin: {0}",
                    "同步 {0} 条审计记录失败": "Failed to sync {0} audit records",
                    "{0} 策略已过期": "{0} policy expired"
                }
            }"#,
    );

    // Active dictionary updates immediately without calling set_language again.
    assert_eq!(t("发送", &[]), "Dispatch");
    assert_eq!(bundled_t("发送", &[]), "Dispatch");
    assert_eq!(t("企业审计日志", &[]), "Enterprise Audit Log");
    // Untouched core keys stay intact.
    assert_eq!(t("+ 新建", &[]), core_new);
    // Overridden and new {0} server templates work immediately (stale templates replaced).
    assert_eq!(
        t_server("所选插件不可用或未授权：alpha"),
        "Enterprise policy blocked plugin: alpha"
    );
    assert_eq!(
        t_server("同步 14 条审计记录失败"),
        "Failed to sync 14 audit records"
    );
    assert_eq!(t_server("SSO 策略已过期"), "SSO policy expired");

    let mut payload = serde_json::json!({
        "error": "所选插件不可用或未授权：alpha",
        "detail": "同步 14 条审计记录失败"
    });
    translate_server_value(&mut payload, &["error", "detail"]);
    assert_eq!(payload["error"], "Enterprise policy blocked plugin: alpha");
    assert_eq!(payload["detail"], "Failed to sync 14 audit records");

    // Clearing overlays restores core keys and core templates cleanly.
    clear_overlays_for_test();
    assert_eq!(t("发送", &[]), core_send);
    assert_eq!(t("企业审计日志", &[]), "企业审计日志");
    assert_eq!(t_server("所选插件不可用或未授权：alpha"), core_plugin_err);
}

#[test]
fn multiple_overlays_merge_in_order_and_survive_locale_switches() {
    let _guard = GlobalI18nGuard::lock(true);

    register_overlay(
        "en",
        r#"{
                "ui": {
                    "企业开关": "Enterprise Toggle v1",
                    "仅第一层": "Layer 1 Only"
                },
                "server": {
                    "组织 {0} 已冻结": "Org {0} frozen (v1)",
                    "仅一层服务 {0}": "Layer 1 server {0}"
                }
            }"#,
    );
    register_overlay(
        "en",
        r#"{
                "ui": {
                    "企业开关": "Enterprise Toggle v2",
                    "仅第二层": "Layer 2 Only"
                },
                "server": {
                    "组织 {0} 已冻结": "Org {0} frozen (v2)"
                }
            }"#,
    );
    register_overlay(
        "ja",
        r#"{
                "ui": {
                    "企业开关": "エンタープライズ切替"
                },
                "server": {
                    "组织 {0} 已冻结": "組織 {0} は凍結されました"
                }
            }"#,
    );
    register_overlay(
        "zh-TW",
        r#"{
                "ui": {
                    "企业开关": "企業開關"
                }
            }"#,
    );
    // Unsupported locale codes must be ignored rather than polluting English.
    register_overlay(
        "xx-YY",
        r#"{
                "ui": {
                    "发送": "Corrupted"
                }
            }"#,
    );

    set_language("en");
    assert_eq!(t("企业开关", &[]), "Enterprise Toggle v2");
    assert_eq!(t("仅第一层", &[]), "Layer 1 Only");
    assert_eq!(t("仅第二层", &[]), "Layer 2 Only");
    assert_eq!(t("发送", &[]), dictionary("en", "ui")["发送"]);
    assert_eq!(t_server("组织 acme 已冻结"), "Org acme frozen (v2)");
    assert_eq!(t_server("仅一层服务 9"), "Layer 1 server 9");

    // Switch en -> ja: ja overlay applies, en overlay does not bleed through.
    set_language("ja");
    assert_eq!(t("企业开关", &[]), "エンタープライズ切替");
    assert_eq!(t("仅第一层", &[]), "仅第一层");
    assert_eq!(t("发送", &[]), dictionary("ja", "ui")["发送"]);
    assert_eq!(t_server("组织 acme 已冻结"), "組織 acme は凍結されました");

    // Switch ja -> zh-Hant: "zh-TW" registration normalized to "zh-Hant".
    set_language("zh-Hant");
    assert_eq!(t("企业开关", &[]), "企業開關");

    // Switch back -> en: both en overlays remain intact in registration order.
    set_language("en");
    assert_eq!(t("企业开关", &[]), "Enterprise Toggle v2");
    assert_eq!(t("仅第一层", &[]), "Layer 1 Only");
    assert_eq!(t("仅第二层", &[]), "Layer 2 Only");
    assert_eq!(t_server("组织 acme 已冻结"), "Org acme frozen (v2)");
    assert_eq!(t_server("仅一层服务 9"), "Layer 1 server 9");
}

#[test]
fn registered_overlays_compose_under_hot_text_pack() {
    let mut state = Localization::new();
    state.register_overlay(
        "en",
        r#"{
                "ui": {
                    "企业按钮": "Enterprise Button",
                    "企业标题": "Enterprise Title"
                },
                "server": {
                    "企业提示 {0}": "Enterprise notice {0}"
                }
            }"#,
    );
    state.init("en");
    assert_eq!(
        state.words.as_ref().unwrap().ui("企业按钮"),
        Some("Enterprise Button")
    );

    // Hot text pack overrides registered overlay in ui(), while registered overlay stays in bundled ui map.
    state.overlay(Some(serde_json::json!({
        "en": {
            "ui": {"企业按钮": "Hot Enterprise Button"},
            "server": {"企业提示 {0}": "Hot notice {0}"}
        }
    })));
    let words = state.words.as_ref().unwrap();
    assert_eq!(words.ui("企业按钮"), Some("Hot Enterprise Button"));
    assert_eq!(
        words.ui.get("企业按钮").map(String::as_str),
        Some("Enterprise Button")
    );
    assert_eq!(words.ui("企业标题"), Some("Enterprise Title"));
    assert_eq!(server_text(words, "企业提示 3"), "Hot notice 3");

    // Registering another overlay while a hot text pack is active keeps the hot pack on top.
    state.register_overlay(
        "en",
        r#"{
                "ui": {
                    "企业按钮": "Enterprise Button v2",
                    "企业脚注": "Enterprise Footer"
                }
            }"#,
    );
    let words = state.words.as_ref().unwrap();
    assert_eq!(words.ui("企业按钮"), Some("Hot Enterprise Button"));
    assert_eq!(
        words.ui.get("企业按钮").map(String::as_str),
        Some("Enterprise Button v2")
    );
    assert_eq!(words.ui("企业脚注"), Some("Enterprise Footer"));

    // Removing the hot text pack reveals the registered overlays underneath.
    state.overlay(None);
    let words = state.words.as_ref().unwrap();
    assert_eq!(words.ui("企业按钮"), Some("Enterprise Button v2"));
    assert_eq!(words.ui("企业脚注"), Some("Enterprise Footer"));
    assert_eq!(server_text(words, "企业提示 3"), "Enterprise notice 3");
}

#[test]
fn single_pass_fill_and_lockfree_cow_lookups_preserve_semantics() {
    assert_eq!(fill("hello world", &[]), "hello world");
    assert_eq!(fill("plain text", &["a", "b"]), "plain text");
    assert_eq!(fill("{0} -> {1} ({0})", &["A", "B"]), "A -> B (A)");
    assert_eq!(fill("{0} {9} {bad} {", &["ok"]), "ok {9} {bad} {");
    // Single-pass avoids re-expanding placeholder syntax inside user-provided values.
    assert_eq!(fill("{0} and {1}", &["{1}", "real"]), "{1} and real");
}

#[test]
fn lazy_overlay_loader_only_invokes_for_active_language() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static EN_LOADS: AtomicUsize = AtomicUsize::new(0);
    static JA_LOADS: AtomicUsize = AtomicUsize::new(0);

    fn load_en() -> Cow<'static, str> {
        EN_LOADS.fetch_add(1, Ordering::SeqCst);
        Cow::Owned(r#"{"ui":{"懒加载键":"Lazy EN"}}"#.to_owned())
    }
    fn load_ja() -> Cow<'static, str> {
        JA_LOADS.fetch_add(1, Ordering::SeqCst);
        Cow::Owned(r#"{"ui":{"懒加载键":"Lazy JA"}}"#.to_owned())
    }

    let mut state = Localization::new();
    state.register_overlay_source("en", OverlaySource::Lazy(load_en));
    state.register_overlay_source("ja", OverlaySource::Lazy(load_ja));
    // Registration alone must not inflate any locale.
    assert_eq!(EN_LOADS.load(Ordering::SeqCst), 0);
    assert_eq!(JA_LOADS.load(Ordering::SeqCst), 0);

    state.init("zh");
    assert_eq!(EN_LOADS.load(Ordering::SeqCst), 0);
    assert_eq!(JA_LOADS.load(Ordering::SeqCst), 0);

    state.set_language("ja");
    assert_eq!(EN_LOADS.load(Ordering::SeqCst), 0);
    assert_eq!(JA_LOADS.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.words.as_ref().unwrap().ui("懒加载键"),
        Some("Lazy JA")
    );

    state.set_language("en");
    assert_eq!(EN_LOADS.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.words.as_ref().unwrap().ui("懒加载键"),
        Some("Lazy EN")
    );
}

#[test]
fn missing_keys_in_non_chinese_locales_fall_back_to_bundled_english_without_pack() {
    let partial_de = r#"{
        "ui": {
            "发送": "Senden"
        },
        "server": {
            "精确匹配": "Exakter Treffer"
        }
    }"#;
    let de = Words::from_json("de", partial_de, None);
    // Translated German keys keep their German lines.
    assert_eq!(de.ui("发送"), Some("Senden"));
    assert_eq!(server_text(&de, "精确匹配"), "Exakter Treffer");
    // Missing UI, builtin-overlay, and server template keys fall back to bundled English instead of Chinese.
    let en_new = dictionary("en", "ui")["+ 新建"].clone();
    assert_eq!(de.ui("+ 新建"), Some(en_new.as_str()));
    assert_eq!(de.ui("思考过程"), Some("Thought"));
    assert_eq!(
        server_text(&de, "所选插件不可用或未授权：demo"),
        fill(
            &dictionary("en", "server")["所选插件不可用或未授权：{0}"],
            &["demo"]
        )
    );

    // Hot English pack updates still take precedence over bundled English fallback for missing keys,
    // without overriding keys that German itself already translates.
    let pack = serde_json::json!({
        "en": {
            "ui": {
                "发送": "Post",
                "+ 新建": "Hot New"
            }
        }
    });
    let de_hot = Words::from_json("de", partial_de, Some(&pack));
    assert_eq!(de_hot.ui("发送"), Some("Senden"));
    assert_eq!(de_hot.ui("+ 新建"), Some("Hot New"));
    assert_eq!(
        de_hot.ui.get("+ 新建").map(String::as_str),
        Some(en_new.as_str())
    );

    // Traditional Chinese still falls back to Simplified Chinese keys rather than English.
    let partial_hant = r#"{"ui":{"发送":"傳送"},"server":{}}"#;
    let hant = Words::from_json("zh-Hant", partial_hant, None);
    assert_eq!(hant.ui("发送"), Some("傳送"));
    assert_eq!(hant.ui("+ 新建"), None);
}

#[test]
fn singular_one_inflects_english_and_german_counts_and_reads_back_cleanly() {
    let _guard = GlobalI18nGuard::lock(true);

    set_language("en");
    assert_eq!(t("修改了 {0} 个文件", &["1"]), "Updated 1 file");
    assert_eq!(t("修改了 {0} 个文件", &["2"]), "Updated 2 files");
    assert_eq!(t("改了 {0} 个文件", &["1"]), "Changed 1 file");
    assert_eq!(t("{0} 项检查未通过", &["1"]), "1 check failed");
    assert_eq!(t("{0} 步", &["1"]), "1 step");
    assert_eq!(t("{0} 个书签", &["1"]), "1 bookmark");
    assert_eq!(t("每 {0} 分钟", &["1"]), "Every 1 minute");
    assert_eq!(
        t("已跳过 {0} 个文件：{1}", &["1", "a.bin"]),
        "Skipped 1 file: a.bin"
    );
    assert_eq!(
        t("彻底删除这 {0} 封邮件？", &["1"]),
        "Permanently delete this 1 email?"
    );
    assert_eq!(t("确认全部批准 {0} 项？", &["1"]), "Approve 1 item?");
    assert_eq!(t("展开全部 {0} 行", &["1"]), "Show 1 line");
    assert_eq!(t("{0} 个 Bot 在工作", &["1"]), "1 Bot working");
    let skipped = "部分内容已跳过（{0} 段对话、{1} 个文件），请确认后再点创建";
    assert_eq!(
        t(skipped, &["1", "2"]),
        "Some content was skipped (1 conversation, 2 files). Review and click Create to continue"
    );
    assert_eq!(
        t(skipped, &["2", "1"]),
        "Some content was skipped (2 conversations, 1 file). Review and click Create to continue"
    );
    // Placeholder pass-through and user-provided values are never altered.
    assert_eq!(t("只显示前 {0} 行", &["{0}"]), "Showing the first {0} rows");
    assert_eq!(fill_for(Some("en"), "{0}", &["1 files"]), "1 files");

    set_language("de");
    assert_eq!(t("明天", &[]), "Morgen");
    assert_eq!(t("下一题", &[]), "Weiter");
    assert_eq!(t("修改了 {0} 个文件", &["1"]), "1 Datei geändert");
    assert_eq!(t("修改了 {0} 个文件", &["3"]), "3 Dateien geändert");
    assert_eq!(t("{0} 项检查未通过", &["1"]), "1 Prüfung fehlgeschlagen");
    assert_eq!(t("{0} 步", &["1"]), "1 Schritt");
    assert_eq!(t("{0} 项等你处理", &["1"]), "1 wartet auf dich");
    assert_eq!(t("{0} 个 Bot 在工作", &["1"]), "1 Bot arbeitet");
    assert_eq!(t("每 {0} 分钟", &["1"]), "Jede Minute");
    assert_eq!(
        t("将导入 {0} 份记忆资料", &["1"]),
        "1 Erinnerungsdatei wird importiert"
    );
    assert_eq!(
        t("将导入 {0} 段对话、{1} 份记忆资料", &["1", "1"]),
        "1 Unterhaltung und 1 Erinnerungsdatei werden importiert"
    );

    // Every singular-1 rendered line in every non-zh locale still round-trips through server_text.
    for (code, _) in LANGUAGES.iter().filter(|(code, _)| *code != "zh") {
        let words = Words::load(code, None);
        for line in words.ui.values().chain(words.server.values()) {
            let shown = fill_for(Some(code), line, &["1"; 4]);
            if words.ui.contains_key(&shown) || words.server.contains_key(&shown) {
                continue;
            }
            assert_eq!(server_text(&words, &shown), shown, "{code}: {line}");
        }
    }
}
