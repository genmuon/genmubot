use super::secret_values::secret_name;
use super::*;
fn found(text: &str) -> Found {
    let mut found = Found::new();
    scan(text, &mut found);
    found
}
#[test]
fn finds_vendor_tokens_assignments_and_private_keys() {
    let token = concat!("sk-ant-", "api03-abcdefghij1234567890");
    let text = format!(
        "用这个 {token}。\nexport GITHUB_TOKEN={github}\n\
         {{\"db_password\": \"hunter2-Xy\"}}\nAuthorization: Bearer abc123def456\n\
         -----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\nrest",
        github = concat!("ghp_", "abcdefghij1234567890"),
    );
    let hits = found(&text);
    assert_eq!(hits[token], "ANTHROPIC_API_KEY");
    assert_eq!(
        hits[concat!("ghp_", "abcdefghij1234567890")],
        "GITHUB_TOKEN"
    );
    assert_eq!(hits["hunter2-Xy"], "DB_PASSWORD");
    assert_eq!(hits["abc123def456"], "BEARER_TOKEN");
    assert!(hits.keys().any(|k| k.ends_with("PRIVATE KEY-----")));
}
#[test]
fn a_basic_authorization_header_is_a_secret_and_the_everyday_word_is_not() {
    let hits = found("Authorization: Basic dXNlcjpodW50ZXIy\na basic python3.12-slim image");
    assert_eq!(hits["dXNlcjpodW50ZXIy"], "BASIC_AUTH");
    assert_eq!(hits.len(), 1);
}
#[test]
fn basic_auth_redacts_credentials_encoded_with_letters_only() {
    let header = "Authorization: Basic ZGVtbzphYmNk";
    assert_eq!(secret_names(header), ["BASIC_AUTH"]);
    assert!(!without_secrets(header).contains("ZGVtbzphYmNk"));
}
#[test]
fn ordinary_code_and_placeholders_are_left_alone() {
    for text in [
        "max_tokens: 4096",
        "password: string",
        "token = getToken()",
        "API_KEY=$OPENAI_API_KEY",
        "api_key=your-key-here1",
        "secret: https://example.test/a1",
        "scikit sk-learn",
        "1Password: vault-item-9",
        "cache_creation_input_token_cost: 3.75e-06",
        "secret_ref: vault-item-9",
        "token_count: 1200abc",
        "jsonwebtoken: v9.0.2-beta",
    ] {
        assert!(found(text).is_empty(), "{text}");
    }
}
#[test]
fn widest_tier_rules_read_what_the_clis_record() {
    assert_eq!(claude_tier("bypassPermissions"), runner::Access::Full);
    assert_eq!(claude_tier("acceptEdits"), runner::Access::Workspace);
    assert_eq!(claude_tier("plan"), runner::Access::ReadOnly);
    assert_eq!(codex_tier(r#"{"type":"disabled"}"#), runner::Access::Full);
    assert_eq!(
        codex_tier(r#"{"type":"managed","entries":[{"access":"read"}]}"#),
        runner::Access::ReadOnly
    );
    assert_eq!(
        codex_tier(r#"{"type":"managed","entries":[{"access":"write"}]}"#),
        runner::Access::Workspace
    );
}
#[cfg(unix)]
fn gathered() -> Gathered {
    let secret = concat!("ghp_", "abcdefghij1234567890").to_owned();
    Gathered {
        sources: vec![Source {
            provider: "claude".into(),
            title: format!("修登录 {secret}"),
            cwd: Some("/work/app".into()),
            messages: vec![json!({"role":"user","text":format!("密钥是 {secret}")})],
        }],
        memory: BTreeMap::from([(
            "/m/note.md".into(),
            ("note.md".into(), format!("记住 {secret}")),
        )]),
        secrets: Found::from([(secret, "GITHUB_TOKEN".to_owned())]),
        widest: None,
        ..Gathered::default()
    }
}
#[cfg(unix)]
#[test]
fn export_never_holds_a_secret_unless_it_was_ticked() {
    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    bot_config::seed_workspace(d.path(), "zh").unwrap();
    fs::create_dir_all(d.path().join(".genmubot")).unwrap();
    let all = gathered();
    let known = secrets(&all.secrets);
    export(&a, d.path(), &all, &known, &[]).unwrap();
    let chat = d.path().join(".genmubot/imported/01-claude-01.md");
    let text = fs::read_to_string(&chat).unwrap();
    assert!(text.contains("[密钥 GITHUB_TOKEN]") && !text.contains("ghp_"));
    let index = fs::read_to_string(d.path().join(".genmubot/imported/INDEX.md")).unwrap();
    assert!(index.contains("- [ ] `01-claude-01.md`") && index.contains("`memory-01-note.md`"));
    assert!(index.contains("[密钥 GITHUB_TOKEN]") && !index.contains("ghp_"));
    let note = d.path().join(".genmubot/imported/memory-01-note.md");
    assert!(!fs::read_to_string(note).unwrap().contains("ghp_"));
    assert!(!d.path().join(SECRET_FILE).exists());
    assert!(fs::read_to_string(d.path().join("MEMORY.md"))
        .unwrap()
        .contains("/work/app"));

    let project = d.path().canonicalize().unwrap();
    export(&a, &project, &all, &known, &[known[0].id.clone()]).unwrap();
    let file = d.path().join(SECRET_FILE);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        kept_values(d.path().to_str().unwrap()),
        vec![concat!("ghp_", "abcdefghij1234567890")]
    );
    let memory = fs::read_to_string(d.path().join("MEMORY.md")).unwrap();
    assert!(memory.contains("`GITHUB_TOKEN`") && !memory.contains("ghp_"));
}
/// In a team the CLI runs in the person's sandbox, as their own user in the service's group.
#[test]
fn long_records_are_cut_between_messages_and_read_over_several_runs() {
    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("MEMORY.md"), "").unwrap();
    let messages = (0..40).map(|i| {
        json!({"role":if i % 2 == 0 { "user" } else { "assistant" },
               "text":format!("第{i}条{}", "字".repeat(5_000)),
               "at":format!("2026-11-{:02} 07:19", i / 2 + 1)})
    });
    let all = Gathered {
        sources: vec![Source {
            provider: "codex".into(),
            title: "长对话".into(),
            cwd: None,
            messages: messages.collect(),
        }],
        ..Gathered::default()
    };
    let batches = export(&a, d.path(), &all, &[], &[]).unwrap();
    let dir = d.path().join(".genmubot/imported");
    let index = fs::read_to_string(dir.join("INDEX.md")).unwrap();
    let listed: Vec<&str> = index.lines().filter(|l| l.starts_with("- [ ] ")).collect();
    let mut seen = String::new();
    for line in &listed {
        let text = fs::read_to_string(dir.join(line.split('`').nth(1).unwrap())).unwrap();
        assert!(text.len() <= PART_BYTES && text.starts_with("# 长对话"));
        seen.push_str(&text);
    }
    // 40 messages of 15 KB: two to a file, and 600 KB is more than one run reads.
    assert_eq!(listed.len(), 20);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 21);
    assert!((0..40).all(|i| seen.matches(&format!("第{i}条字")).count() == 1));
    assert!(seen.contains("## 用户 · 2026-11-01 07:19"));
    assert!(listed[0].contains("长对话 · 2026-11-01 · ") && listed[19].ends_with(" KB"));
    assert_eq!(batches, index.matches("\n## 第 ").count());
    assert!(batches > 1 && index.contains(&format!("## 第 {batches} 批")));
    assert!(reading_prompt(1, 0, 1, batches).contains("「第 1 批」"));
}
#[test]
fn secret_names_go_by_their_last_words() {
    for name in [
        "OPENAI_API_KEY",
        "apiKey",
        "api-key",
        "clientSecret",
        "AWS_SECRET_ACCESS_KEY",
        "password",
    ] {
        assert!(secret_name(name), "{name}");
    }
    for name in [
        "TOKEN_COUNT",
        "secret_ref",
        "jsonwebtoken",
        "tokens",
        "1Password",
    ] {
        assert!(!secret_name(name), "{name}");
    }
}
#[cfg(unix)]
#[test]
fn a_quote_in_a_secret_stays_inside_its_quotes() {
    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    let project = d.path().to_str().unwrap();
    let secret = "-----BEGIN';touch pwned;'-----";
    keep_value(&a, project, "PRIVATE_KEY", secret).unwrap();
    let file = d.path().join(SECRET_FILE);
    let shell = std::process::Command::new("sh")
        .arg("-c")
        .arg(". \"$1\"; printf %s \"$PRIVATE_KEY\"")
        .arg("sh")
        .arg(&file)
        .current_dir(d.path())
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&shell.stdout), secret);
    assert!(!d.path().join("pwned").exists());
    assert_eq!(kept_values(project), [secret]);
}
#[test]
fn masks_show_no_short_secret_and_names_stay_unique() {
    assert_eq!(mask("hunter2-Xy"), "••••••••");
    assert_eq!(mask(concat!("ghp_", "abcdefghij1234567890")), "ghp_…7890");
    assert_eq!(mask("-----BEGIN RSA PRIVATE KEY 结尾的"), "----… 结尾的");
    let found = Found::from([
        ("aaaaaaaa1".to_owned(), "TOKEN".to_owned()),
        ("bbbbbbbb2".to_owned(), "TOKEN".to_owned()),
    ]);
    let named = secrets(&found);
    assert_eq!(
        (named[0].name.as_str(), named[1].name.as_str()),
        ("TOKEN", "TOKEN_2")
    );
}
#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_secrets_file_is_never_written_through() {
    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    let owner = d.path().join("owner.txt");
    fs::write(&owner, "export OWNER_KEY='mine'\n").unwrap();
    let project = d.path().join("bot");
    fs::create_dir_all(project.join(".genmubot")).unwrap();
    std::os::unix::fs::symlink(&owner, project.join(SECRET_FILE)).unwrap();
    assert!(keep_value(&a, project.to_str().unwrap(), "K", "v").is_err());
    assert_eq!(
        fs::read_to_string(&owner).unwrap(),
        "export OWNER_KEY='mine'\n"
    );
    fs::remove_file(project.join(SECRET_FILE)).unwrap();
    fs::remove_dir(project.join(".genmubot")).unwrap();
    std::os::unix::fs::symlink(d.path(), project.join(".genmubot")).unwrap();
    assert!(keep_value(&a, project.to_str().unwrap(), "K", "v").is_err());
    assert!(!d.path().join("secrets.env").exists());
}

#[cfg(unix)]
#[test]
fn an_unreadable_or_malformed_secret_file_is_not_replaced() {
    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    let project = d.path().to_str().unwrap();
    let file = d.path().join(SECRET_FILE);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    for original in [
        b"export OLD='keep'\n\xff".as_slice(),
        b"export OLD='unterminated",
        b"export OLD='keep'\ninvalid line\n",
        b"export OLD='keep' trailing text\n",
    ] {
        fs::write(&file, original).unwrap();
        assert!(keep_value(&a, project, "NEW", "dummy").is_err());
        assert_eq!(fs::read(&file).unwrap(), original);
    }
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(keep_value(&a, project, "NEW", "dummy").is_err());
    assert!(file.is_dir());
    fs::remove_dir(&file).unwrap();
    keep_value(&a, project, "NEW", "dummy").unwrap();
    assert_eq!(kept_values(project), ["dummy"]);
}

#[cfg(unix)]
#[test]
fn replacing_a_secret_preserves_quoted_and_multiline_values() {
    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    let project = d.path().to_str().unwrap();
    let value = "first\nexport OTHER='inside'\\\"\nlast";
    keep_value(&a, project, "OLD", value).unwrap();
    keep_value(&a, project, "NEW", "dummy").unwrap();
    assert_eq!(kept_values(project), [value, "dummy"]);
}

#[cfg(unix)]
#[test]
fn git_cannot_collect_untracked_project_secrets() {
    let a = crate::solo_app();
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(repo.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "--quiet", "--template="]);
    let project = repo.path().join("nested");
    let dir = project.join(".genmubot");
    fs::create_dir_all(&dir).unwrap();
    let ignore = dir.join(".gitignore");
    let original = "/attachments/\n!/secrets.env\n";
    fs::write(&ignore, original).unwrap();
    fs::write(dir.join("secrets.env.example"), "example").unwrap();
    let project = project.to_str().unwrap();
    assert!(keep_value(&a, project, "KEY", "first").is_err());
    assert_eq!(fs::read_to_string(&ignore).unwrap(), original);
    assert!(!dir.join("secrets.env").exists());
    git(&["add", "nested/.genmubot/.gitignore"]);
    fs::remove_file(&ignore).unwrap();
    assert!(keep_value(&a, project, "KEY", "first").is_err());
    assert!(!ignore.exists());
    let rules = format!("{original}/secrets.env\n/.secrets.env.tmp-*\n");
    fs::write(&ignore, &rules).unwrap();
    keep_value(&a, project, "KEY", "first").unwrap();
    fs::write(dir.join(".secrets.env.tmp-synthetic"), "temporary").unwrap();
    git(&["add", "-A"]);
    assert_eq!(
        git(&["ls-files"]),
        "nested/.genmubot/.gitignore\nnested/.genmubot/secrets.env.example\n"
    );
    assert_eq!(fs::read_to_string(ignore).unwrap(), rules);
    // A placeholder already in the index stays unchanged.
    let file = dir.join("secrets.env");
    fs::write(&file, "export KEY='placeholder'\n").unwrap();
    git(&["add", "-f", "nested/.genmubot/secrets.env"]);
    assert!(keep_value(&a, project, "KEY", "second").is_err());
    assert_eq!(
        fs::read_to_string(file).unwrap(),
        "export KEY='placeholder'\n"
    );
}

#[test]
#[ignore = "requires pwsh on PATH"]
fn powershell_loads_quoted_and_multiline_imported_secrets() {
    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    let project = d.path().to_str().unwrap();
    let imported = "a='b\"\\=雪\nexport OTHER='inside'\r\nlast\n";
    let second = "café=end";
    keep_value(&a, project, "GENMUBOT_TEST_MULTILINE", imported).unwrap();
    keep_value(&a, project, "GENMUBOT_TEST_SINGLE_LINE", second).unwrap();
    let script = format!(
        "$ErrorActionPreference = 'Stop'; {}; ConvertTo-Json -Compress -InputObject @($env:GENMUBOT_TEST_MULTILINE,$env:GENMUBOT_TEST_SINGLE_LINE)",
        super::secret_values::POWERSHELL_LOAD,
    );
    let output = std::process::Command::new("pwsh")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .current_dir(d.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let values: Vec<String> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(values, [imported, second]);
}

#[cfg(windows)]
#[test]
fn windows_keeps_project_keys_in_a_private_file() {
    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    let project = d.path().to_str().unwrap();
    keep_value(&a, project, "KEY", "first").unwrap();
    keep_value(&a, project, "KEY", "second").unwrap();
    assert_eq!(kept_values(project), ["second"]);
}

#[cfg(windows)]
#[test]
fn windows_secret_replace_cleans_up_when_the_destination_is_locked() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    let project = d.path().to_str().unwrap();
    keep_value(&a, project, "KEY", "original").unwrap();
    let file = d.path().join(SECRET_FILE);
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&file)
        .unwrap();
    assert!(keep_value(&a, project, "KEY", "replacement").is_err());
    assert_eq!(kept_values(project), ["original"]);
    assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 2);
    drop(held);
}

fn make_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    use std::io::Write;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data, deflate) in entries {
        let local_offset = out.len() as u32;
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let crc_val = crc.sum();
        let (method, packed) = if *deflate {
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(data).unwrap();
            (8u16, enc.finish().unwrap())
        } else {
            (0u16, data.to_vec())
        };
        let name_bytes = name.as_bytes();
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc_val.to_le_bytes());
        out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&packed);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&crc_val.to_le_bytes());
        central.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn migration_parses_pasted_memory_and_redacts_secrets() {
    let input = MigrationInput {
        chats: Vec::new(),
        pasted_text: Some(
            concat!(
                "# 产品负责人画像\n\n偏好简洁中文回复。\nOPENAI_API_KEY=sk-proj-",
                "1234567890abcdef1234567890abcdef\n"
            )
            .into(),
        ),
        files: Vec::new(),
    };
    let gathered = gather_migration(None, &input).unwrap();
    assert!(gathered.sources.is_empty());
    assert_eq!(gathered.memory.len(), 1);
    let known = secrets(&gathered.secrets);
    assert_eq!(known.len(), 1);
    assert_eq!(default_name(&gathered, &known), "产品负责人画像");

    let a = crate::solo_app();
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("MEMORY.md"), "# Memory\n").unwrap();
    let batches = export(&a, d.path(), &gathered, &known, &[]).unwrap();
    assert_eq!(batches, 1);
    let exported = fs::read_to_string(
        d.path()
            .join(".genmubot/imported/memory-01-pasted-memory.md"),
    )
    .unwrap();
    assert!(!exported.contains(concat!("sk-proj-", "1234567890abcdef1234567890abcdef")));
    assert!(exported.contains("[密钥 "));
}

#[test]
fn migration_parses_chatgpt_zip_claude_exports_community_json_and_rules_files() {
    use base64::Engine as _;

    let chatgpt_json = serde_json::to_vec(&json!([
        {
            "title": "Rust 架构讨论",
            "create_time": 1735689600.0,
            "update_time": 1735693200.0,
            "current_node": "n2",
            "mapping": {
                "root": {"parent": null, "message": null},
                "n1": {
                    "parent": "root",
                    "message": {
                        "author": {"role": "user"},
                        "create_time": 1735689600.0,
                        "content": {"parts": ["帮我拆分 crate"]}
                    }
                },
                "n2": {
                    "parent": "n1",
                    "message": {
                        "author": {"role": "assistant"},
                        "create_time": 1735690000.0,
                        "content": {"parts": ["建议先按功能边界隔离"]}
                    }
                }
            }
        }
    ]))
    .unwrap();
    let zip_bytes = make_zip(&[("conversations.json", &chatgpt_json, true)]);

    let claude_json = json!([
        {
            "name": "UI 评审",
            "updated_at": "2026-01-02T03:04:00Z",
            "chat_messages": [
                {"sender": "human", "text": "弹窗高度检查一下", "created_at": "2026-01-02T03:00:00Z"},
                {"sender": "assistant", "content": [{"type": "text", "text": "已验证 12-20pt 字号"}], "created_at": "2026-01-02T03:04:00Z"}
            ]
        }
    ])
    .to_string();

    let claude_memories = json!({
        "conversations_memory": "用户习惯中文交流",
        "project_memories": {"genmubot": "Rust + Rune 客户端"}
    })
    .to_string();

    let community_json = json!({
        "version": 1,
        "source": "deepseek",
        "instructions": "回答先给结论",
        "memory": "主力机是 macOS ARM64",
        "conversations": [
            {
                "title": "部署排查",
                "messages": [
                    {"role": "user", "text": "检查端口", "at": "2026-02-01T10:00:00Z"},
                    {"role": "assistant", "text": "监听在 127.0.0.1", "at": "2026-02-01T10:01:00Z"}
                ]
            }
        ]
    })
    .to_string();

    let input = MigrationInput {
        chats: Vec::new(),
        pasted_text: None,
        files: vec![
            ImportedFile {
                name: "chatgpt-export.zip".into(),
                content: None,
                content_base64: Some(base64::engine::general_purpose::STANDARD.encode(&zip_bytes)),
            },
            ImportedFile {
                name: "claude-conversations.json".into(),
                content: Some(claude_json),
                content_base64: None,
            },
            ImportedFile {
                name: "memories.json".into(),
                content: Some(claude_memories),
                content_base64: None,
            },
            ImportedFile {
                name: "migration.json".into(),
                content: Some(community_json),
                content_base64: None,
            },
            ImportedFile {
                name: ".cursorrules".into(),
                content: Some("Always run clippy with -D warnings.".into()),
                content_base64: None,
            },
        ],
    };

    let gathered = gather_migration(None, &input).unwrap();
    assert_eq!(gathered.sources.len(), 3);
    // Conversations across files are sorted by timestamp descending:
    // deepseek (2026-02-01) -> claude-web (2026-01-02) -> chatgpt (2025-01-01).
    assert_eq!(gathered.sources[0].provider, "deepseek");
    assert_eq!(gathered.sources[1].provider, "claude-web");
    assert_eq!(gathered.sources[2].provider, "chatgpt");
    assert_eq!(gathered.sources[2].title, "Rust 架构讨论");
    assert_eq!(gathered.sources[2].messages.len(), 2);
    assert_eq!(gathered.memory.len(), 3);
}

#[test]
fn migration_rejects_empty_input_and_unsupported_json() {
    assert!(gather_migration(None, &MigrationInput::default()).is_err());
    let bad_json = MigrationInput {
        chats: Vec::new(),
        pasted_text: None,
        files: vec![ImportedFile {
            name: "random.json".into(),
            content: Some(r#"{"foo": 123}"#.into()),
            content_base64: None,
        }],
    };
    assert!(gather_migration(None, &bad_json).is_err());
}

fn chatgpt_conv(title: &str, update_time: f64, user_msg: &str) -> Value {
    json!({
        "title": title,
        "create_time": update_time - 60.0,
        "update_time": update_time,
        "current_node": "n2",
        "mapping": {
            "root": {"parent": null, "message": null},
            "n1": {
                "parent": "root",
                "message": {
                    "author": {"role": "user"},
                    "create_time": update_time - 60.0,
                    "content": {"parts": [user_msg]}
                }
            },
            "n2": {
                "parent": "n1",
                "message": {
                    "author": {"role": "assistant"},
                    "create_time": update_time,
                    "content": {"parts": ["收到"]}
                }
            }
        }
    })
}

fn make_zip_raw(entries: &[(&[u8], &[u8], bool)]) -> Vec<u8> {
    use std::io::Write;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name_bytes, data, deflate) in entries {
        let local_offset = out.len() as u32;
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let crc_val = crc.sum();
        let (method, packed) = if *deflate {
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(data).unwrap();
            (8u16, enc.finish().unwrap())
        } else {
            (0u16, data.to_vec())
        };
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc_val.to_le_bytes());
        out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&packed);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&crc_val.to_le_bytes());
        central.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn chatgpt_numbered_zip_shards_merge_sort_across_shards_and_report_truncation() {
    use base64::Engine as _;

    // Shard 0 has 30 older conversations (timestamps 1_700_000_000..+29);
    // Shard 1 has 30 newer conversations (timestamps 1_750_000_000..+29).
    // Plus memories.json and a __MACOSX shadow copy that must be ignored.
    let shard0: Vec<Value> = (0..30)
        .map(|i| {
            let msg = if i == 0 {
                // This oldest chat will be dropped past CHAT_LIMIT; its secret MUST NOT surface!
                concat!("DROPPED_SECRET=ghp_", "droppedsecret1234567890")
            } else {
                "旧对话内容"
            };
            chatgpt_conv(
                &format!("旧对话-{i:02}"),
                1_700_000_000.0 + i as f64 * 60.0,
                msg,
            )
        })
        .collect();
    let shard1: Vec<Value> = (0..30)
        .map(|i| {
            let title = if i == 29 {
                // Newest chat has a secret in its TITLE; title secrets MUST be scanned!
                concat!("最新对话 ghp_", "titlesecret1234567890").to_owned()
            } else {
                format!("新对话-{i:02}")
            };
            chatgpt_conv(&title, 1_750_000_000.0 + i as f64 * 60.0, "新对话内容")
        })
        .collect();
    let memories = serde_json::to_vec(&json!({
        "conversations_memory": "用户偏好 Rust 与简洁回复"
    }))
    .unwrap();
    let shard0_bytes = serde_json::to_vec(&shard0).unwrap();
    let shard1_bytes = serde_json::to_vec(&shard1).unwrap();
    let macosx_junk = b"not valid json";

    let zip_bytes = make_zip(&[
        ("export/conversations-000.json", &shard0_bytes, true),
        ("export/conversations-001.json", &shard1_bytes, true),
        ("export/memories.json", &memories, true),
        ("__MACOSX/export/conversations-000.json", macosx_junk, false),
    ]);

    let input = MigrationInput {
        chats: Vec::new(),
        pasted_text: None,
        files: vec![ImportedFile {
            name: "chatgpt-sharded.zip".into(),
            content: None,
            content_base64: Some(base64::engine::general_purpose::STANDARD.encode(&zip_bytes)),
        }],
    };

    let gathered = gather_migration(None, &input).unwrap();
    assert_eq!(gathered.sources.len(), CHAT_LIMIT);
    assert_eq!(gathered.skipped_chats, 10);
    assert_eq!(gathered.accepted_files, 3);
    assert_eq!(gathered.skipped_files, 0);
    assert_eq!(gathered.memory.len(), 1);
    // Newest chat from shard 1 must be first (not truncated by shard 0 order).
    assert!(gathered.sources[0].title.starts_with("最新对话"));
    assert_eq!(gathered.sources[29].title, "新对话-00");
    assert_eq!(gathered.sources[30].title, "旧对话-29");
    assert_eq!(gathered.sources[49].title, "旧对话-10");
    assert!(gathered
        .secrets
        .contains_key(concat!("ghp_", "titlesecret1234567890")));
    assert!(!gathered
        .secrets
        .contains_key(concat!("ghp_", "droppedsecret1234567890")));
    assert_eq!(gathered.skipped.len(), 1);
    assert_eq!(gathered.skipped[0].count, 10);
}

#[test]
fn zip_security_rejects_cumulative_bomb_duplicate_offsets_bad_crc_store_mismatch_and_corrupt_cd() {
    use base64::Engine as _;

    // 1. Cumulative decompression cap across multiple entries (2 × 18 MiB = 36 MiB > 32 MiB cap,
    //    each individually under 32 MiB and highly compressible!).
    let big_chunk = vec![b' '; 18 * 1024 * 1024];
    let bomb_zip = make_zip(&[
        ("conversations-000.json", &big_chunk, true),
        ("conversations-001.json", &big_chunk, true),
    ]);
    let bomb_input = MigrationInput {
        files: vec![ImportedFile {
            name: "bomb.zip".into(),
            content: None,
            content_base64: Some(base64::engine::general_purpose::STANDARD.encode(&bomb_zip)),
        }],
        ..MigrationInput::default()
    };
    let err = gather_migration(None, &bomb_input)
        .err()
        .expect("must reject cumulative zip bomb");
    assert_eq!(err, "导入的文件过大");

    // 2. Duplicate local header offset in Central Directory (aliased entry attack).
    let valid_json =
        serde_json::to_vec(&json!([chatgpt_conv("A", 1_735_689_600.0, "hi")])).unwrap();
    let mut dup_zip = make_zip(&[
        ("conversations-000.json", &valid_json, false),
        ("conversations-001.json", &valid_json, false),
    ]);
    // Find second CD header ("PK\x01\x02") and overwrite its local header offset (bytes 42..46) to 0.
    let first_cd = dup_zip.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let second_cd = first_cd
        + 4
        + dup_zip[first_cd + 4..]
            .windows(4)
            .position(|w| w == b"PK\x01\x02")
            .unwrap();
    dup_zip[second_cd + 42..second_cd + 46].copy_from_slice(&0u32.to_le_bytes());
    let dup_input = MigrationInput {
        files: vec![ImportedFile {
            name: "dup.zip".into(),
            content: None,
            content_base64: Some(base64::engine::general_purpose::STANDARD.encode(&dup_zip)),
        }],
        ..MigrationInput::default()
    };
    assert!(gather_migration(None, &dup_input).is_err());

    // 3. Bad CRC32 rejection.
    let mut bad_crc = make_zip(&[("conversations.json", &valid_json, false)]);
    let cd = bad_crc.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    bad_crc[cd + 16] ^= 0xff;
    let bad_crc_input = MigrationInput {
        files: vec![ImportedFile {
            name: "bad-crc.zip".into(),
            content: None,
            content_base64: Some(base64::engine::general_purpose::STANDARD.encode(&bad_crc)),
        }],
        ..MigrationInput::default()
    };
    assert!(gather_migration(None, &bad_crc_input).is_err());

    // 4. Store (method == 0) packed_len != unpacked_len mismatch.
    let mut store_mismatch = make_zip(&[("conversations.json", &valid_json, false)]);
    let cd = store_mismatch
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .unwrap();
    let fake_unpacked = (valid_json.len() as u32) - 1;
    store_mismatch[cd + 24..cd + 28].copy_from_slice(&fake_unpacked.to_le_bytes());
    let store_input = MigrationInput {
        files: vec![ImportedFile {
            name: "store-mismatch.zip".into(),
            content: None,
            content_base64: Some(base64::engine::general_purpose::STANDARD.encode(&store_mismatch)),
        }],
        ..MigrationInput::default()
    };
    assert!(gather_migration(None, &store_input).is_err());

    // 5. Corrupt Central Directory signature fails instead of silently breaking.
    let mut corrupt_cd = make_zip(&[
        ("conversations-000.json", &valid_json, false),
        ("conversations-001.json", &valid_json, false),
    ]);
    let first_cd = corrupt_cd
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .unwrap();
    let second_cd = first_cd
        + 4
        + corrupt_cd[first_cd + 4..]
            .windows(4)
            .position(|w| w == b"PK\x01\x02")
            .unwrap();
    corrupt_cd[second_cd..second_cd + 4].copy_from_slice(b"XXXX");
    let corrupt_input = MigrationInput {
        files: vec![ImportedFile {
            name: "corrupt-cd.zip".into(),
            content: None,
            content_base64: Some(base64::engine::general_purpose::STANDARD.encode(&corrupt_cd)),
        }],
        ..MigrationInput::default()
    };
    assert!(gather_migration(None, &corrupt_input).is_err());

    // 6. Non-UTF-8 ZIP entry name is skipped cleanly (never imported as `import.txt`), while
    //    valid entries alongside it still succeed and record the skip!
    let non_utf8_zip = make_zip_raw(&[
        (b"\xff\xfeinvalid.bin", b"secret binary payload", false),
        (b"dir\\CLAUDE.md", b"Use Rust cleanly.", false),
    ]);
    let non_utf8_input = MigrationInput {
        files: vec![ImportedFile {
            name: "mixed.zip".into(),
            content: None,
            content_base64: Some(base64::engine::general_purpose::STANDARD.encode(&non_utf8_zip)),
        }],
        ..MigrationInput::default()
    };
    let gathered = gather_migration(None, &non_utf8_input).unwrap();
    assert_eq!(gathered.memory.len(), 1);
    assert!(gathered
        .memory
        .values()
        .all(|(name, _)| name == "CLAUDE.md"));
    assert_eq!(gathered.skipped_files, 1);
    assert_eq!(gathered.skipped.len(), 1);
}

#[test]
fn parser_edge_cases_cursorrules_json_like_content_windows_labels_and_memory_cap() {
    // `.cursorrules` starting with `[` must NOT be misclassified as JSON.
    let input = MigrationInput {
        files: vec![
            ImportedFile {
                name: r#"C:\proj\.cursorrules"#.into(),
                content: Some("[rules]\nalways_test = true".into()),
                content_base64: None,
            },
            ImportedFile {
                name: r#"C:\proj\bad:name*`?.md"#.into(),
                content: Some("sanitized label".into()),
                content_base64: None,
            },
        ],
        ..MigrationInput::default()
    };
    let gathered = gather_migration(None, &input).unwrap();
    assert_eq!(gathered.memory.len(), 2);
    let labels: Vec<&str> = gathered.memory.values().map(|(l, _)| l.as_str()).collect();
    assert!(labels.contains(&".cursorrules"));
    assert!(labels.contains(&"badname.md"));

    // Inline memory cap enforces 1 MiB total limit across remember_inline() calls.
    let big_mem = "a".repeat(700 * 1024);
    let cap_input = MigrationInput {
        pasted_text: Some(big_mem.clone()),
        files: vec![ImportedFile {
            name: "extra.md".into(),
            content: Some(big_mem),
            content_base64: None,
        }],
        ..MigrationInput::default()
    };
    let capped = gather_migration(None, &cap_input).unwrap();
    assert!(capped.memory_bytes <= MEMORY_LIMIT);
    assert!(!capped.skipped.is_empty());

    // PreviewRequest custom Deserialize supports both legacy array and rich object.
    let legacy: PreviewRequest =
        serde_json::from_str(r#"[{"provider":"codex","id":"abc"}]"#).unwrap();
    assert_eq!(legacy.into_input().chats.len(), 1);
    let rich: PreviewRequest =
        serde_json::from_str(r#"{"pasted_text":"hello","files":[]}"#).unwrap();
    assert_eq!(rich.into_input().pasted_text.as_deref(), Some("hello"));
    assert!(serde_json::from_str::<PreviewRequest>(r#"{"unknown":1}"#).is_err());

    // Malformed multi-byte UTF-8 timezone suffixes in ISO timestamps must never panic.
    assert!(import_formats::iso_to_unix("2026-01-01T00:00+00:中") > 0);
    assert!(import_formats::iso_to_unix("2026-01-01T00:00+00:aé") > 0);
    let midnight = crate::time_util::unix("2026-01-01T00:00:00Z").unwrap();
    for (stamp, seconds) in [
        ("2026-01-01T00:00:00Z", 0),
        ("2026-01-01T00:00", 0),
        ("2026-01-01 00:00:07", 7),
        ("2026-01-01 00:00:07.5+00", 7),
        ("2026-01-01T09:00:07.123456+09:00", 7),
        ("2026-01-01T09:00+09:00", 0),
        ("2025-12-31T19:00-05:00", 0),
        ("2026-01-01 09:00:07 +09:00", 7),
        ("2026-01-01T09:00:07+09:00[Asia/Tokyo]", 7),
    ] {
        assert_eq!(
            import_formats::iso_to_unix(stamp),
            midnight + seconds,
            "{stamp}"
        );
    }
    for stamp in ["2026-01-01", "2026-13-01T00:00:00Z", "2026-01-01T24:00"] {
        assert_eq!(import_formats::iso_to_unix(stamp), 0, "{stamp}");
    }
}

#[tokio::test]
async fn preview_reports_partial_import_counts_and_reasons() {
    let a = crate::solo_app();
    let good_conv =
        serde_json::to_string(&json!([chatgpt_conv("好对话", 1_735_689_600.0, "hi")])).unwrap();
    let req = PreviewRequest::Rich(MigrationInput {
        chats: Vec::new(),
        pasted_text: None,
        files: vec![
            ImportedFile {
                name: "conversations.json".into(),
                content: Some(good_conv),
                content_base64: None,
            },
            ImportedFile {
                name: "unsupported.json".into(),
                content: Some(r#"{"random":true}"#.into()),
                content_base64: None,
            },
        ],
    });
    let Json(body) = preview(State(a), Json(req)).await.unwrap();
    assert_eq!(body["accepted_chats"], 1);
    assert_eq!(body["skipped_chats"], 0);
    assert_eq!(body["accepted_files"], 1);
    assert_eq!(body["skipped_files"], 1);
    let skipped = body["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0]["source"], "unsupported.json");
}

#[tokio::test]
async fn api_key_only_migration_excludes_unusable_vendors_and_attaches_resolved_vendor() {
    let c = Connection::open_in_memory().unwrap();
    init_db(&c).unwrap();
    let d = tempfile::tempdir().unwrap();
    let mut a = app(c);
    a.workspace_root = Arc::new(d.path().join("bot-workspaces"));
    a.connectors = Arc::new(connectors::Hub::new(credentials::Store::memory()));
    a.catalog_override = Some(json!([
        {"id":"codex","name":"Codex","installed":false,"signed_in":false,"enabled":true},
        {"id":"claude","name":"Claude Code","installed":false,"signed_in":false,"enabled":true},
        {"id":"gemini","name":"Gemini","installed":false,"signed_in":false,"enabled":true}
    ]));

    {
        let c = a.db.lock().unwrap();
        // 1. Keyless vendor -> MUST be excluded from engines().
        c.execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('openai-nokey','OpenAI','codex','https://example.invalid','[{\"id\":\"gpt-5\"}]')",
            [],
        )
        .unwrap();
        // 2. Errored vendor (with key, but error IS NOT NULL) -> MUST be excluded from engines().
        c.execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models,error) VALUES('anthropic-err','Anthropic','claude','https://example.invalid','[{\"id\":\"claude-sonnet-4\"}]','401 unauthorized')",
            [],
        )
        .unwrap();
        // 3. Valid Google AI Studio vendor (with key and model) -> MUST be included and attached!
        c.execute(
            "INSERT INTO model_vendors(id,name,engine,base_url,models) VALUES('google-ai','Google AI Studio','gemini','https://example.invalid','[{\"id\":\"gemini-2.5-pro\"}]')",
            [],
        )
        .unwrap();
    }
    a.connectors
        .store
        .update("vendor:anthropic-err", |entry| {
            entry.fields.insert("api_key".into(), "sk-bad".into());
        })
        .unwrap();
    a.connectors
        .store
        .update("vendor:google-ai", |entry| {
            entry
                .fields
                .insert("api_key".into(), "AIza-valid-key".into());
        })
        .unwrap();

    let available = engines(&a);
    assert_eq!(available, vec!["gemini"]);

    let (provider, vendor) = resolve_provider_and_vendor(&a, Some("gemini"));
    assert_eq!(provider.as_deref(), Some("gemini"));
    assert_eq!(vendor.as_deref(), Some("google-ai"));

    // Run full upgrade() flow (with shutting_down=false during creation, then inspect DB row).
    a.shutting_down.store(false, Ordering::SeqCst);
    let Json(bot) = upgrade(
        State(a.clone()),
        Json(
            serde_json::from_value(json!({
                "pasted_text": "# 偏好\n\n回复简洁",
                "name": "Gemini Migrated",
                "purpose": "协助整理研发周报",
                "provider": "gemini"
            }))
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    let bot_id = bot["id"].as_str().unwrap();
    let (saved_provider, saved_vendor, saved_model): (String, Option<String>, Option<String>) = a
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT b.provider, m.vendor, m.model FROM bots b JOIN bot_metadata m ON m.bot_id=b.id WHERE b.id=?1",
            [bot_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(saved_provider, "gemini");
    assert_eq!(saved_vendor.as_deref(), Some("google-ai"));
    assert_eq!(saved_model.as_deref(), Some("gemini-2.5-pro"));
    let (task_title, exec_prompt): (String, String) = a
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT t.prompt, p.prompt FROM bot_messages m JOIN tasks t ON t.id=m.task_id JOIN task_execution_prompts p ON p.task_id=t.id WHERE m.bot_id=?1 AND m.request_id='upgrade'",
            [bot_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(task_title, "把迁移资料整理成记忆");
    assert!(exec_prompt.contains("协助整理研发周报"), "{exec_prompt}");
    assert!(!exec_prompt.contains("本地对话"), "{exec_prompt}");
}

#[test]
fn upgrade_uses_the_preview_fields_without_changing_the_wire_format() {
    let request: Upgrade = serde_json::from_str(
        r#"{
        "name":"bot", "chats":[{"provider":"codex","id":"abc"}],
        "files":[{"name":"notes.txt","content":"sample"}], "pasted_text":"hello"
    }"#,
    )
    .unwrap();
    assert_eq!(request.input.chats[0].id, "abc");
    assert_eq!(request.input.files[0].name, "notes.txt");
    assert_eq!(request.input.pasted_text.as_deref(), Some("hello"));
    assert!(serde_json::from_str::<Upgrade>(r#"{"name":"bot"}"#).is_ok());
    for invalid in [
        r#"{"name":"bot","unknown":true}"#,
        r#"{"name":"bot","files":[],"files":[]}"#,
        r#"{"name":"bot","chats":[{"id":"abc"}]}"#,
        r#"{"name":"bot","input":{}}"#,
    ] {
        assert!(
            serde_json::from_str::<Upgrade>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn memory_files_past_the_limits_are_reported_once_and_the_index_is_taken() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join(".claude/projects/-work-app");
    let memory = project.join("memory");
    fs::create_dir_all(&memory).unwrap();
    let line = json!({"type":"user","cwd":"/work/app","message":{"content":"hello"}});
    for chat in ["one", "two"] {
        fs::write(project.join(format!("{chat}.jsonl")), format!("{line}\n")).unwrap();
    }
    for n in 0..import_formats::MAX_MEMORY_ITEMS - 1 {
        fs::write(memory.join(format!("{n:03}.md")), "note").unwrap();
    }
    fs::write(memory.join("000-binary.md"), [0xff, 0xfe]).unwrap();
    fs::write(memory.join("000-large.md"), "x".repeat(MEMORY_LIMIT)).unwrap();
    fs::write(memory.join("MEMORY.md"), "index").unwrap();
    fs::write(memory.join("zzz.md"), "one too many").unwrap();
    let roots = Roots::from_profile(&crate::service::Profile {
        home: home.path().into(),
        codex: home.path().join(".codex"),
        claude: home.path().join(".claude"),
        history: Some(home.path().into()),
    })
    .unwrap();
    let pick = |id: &str| Pick {
        provider: "claude".into(),
        id: id.into(),
    };
    let input = MigrationInput {
        chats: vec![pick("one"), pick("two")],
        ..MigrationInput::default()
    };
    let gathered = gather_migration(Some(&roots), &input).unwrap();
    assert_eq!(gathered.memory.len(), import_formats::MAX_MEMORY_ITEMS);
    assert!(gathered
        .memory
        .values()
        .any(|(name, _)| name == "MEMORY.md"));
    let skipped: Vec<_> = gathered
        .skipped
        .iter()
        .map(|item| (item.source.as_str(), item.reason.as_str()))
        .collect();
    assert_eq!(
        skipped,
        [
            ("000-binary.md", "文件内容不是有效 UTF-8"),
            ("000-large.md", "记忆资料总大小超过 1 MB 上限"),
            ("zzz.md", "记忆资料条数超过上限"),
        ]
    );
    assert_eq!(gathered.skipped_files, 3);
}
