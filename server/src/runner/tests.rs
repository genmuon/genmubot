use super::*;
const TIERS: [Access; 3] = [Access::ReadOnly, Access::Workspace, Access::Full];
fn has_pair(args: &[String], first: &str, second: &str) -> bool {
    args.windows(2).any(|a| a[0] == first && a[1] == second)
}
#[test]
fn prompts_stay_literal_after_the_separator() {
    for p in ["codex", "claude", "cursor"] {
        for tier in TIERS {
            let (_, args) = adapter(p, "--force; rm -rf /", None, tier).unwrap();
            if cfg!(windows) && p == "claude" {
                assert!(!args.iter().any(|arg| arg == "--force; rm -rf /"));
                continue;
            }
            assert_eq!(args.last().unwrap(), "--force; rm -rf /");
            assert_eq!(args[args.len() - 2], "--");
        }
    }
    assert!(adapter("other", "hi", None, Access::Workspace).is_err());
}
#[test]
fn native_resume_is_literal_and_validated() {
    for provider in ["codex", "claude", "cursor"] {
        for tier in TIERS {
            let (_, args) = adapter(provider, "continue", Some("session-123"), tier).unwrap();
            assert!(has_pair(
                &args,
                if provider == "codex" {
                    "resume"
                } else {
                    "--resume"
                },
                "session-123"
            ));
            assert!(adapter(provider, "continue", Some("--force"), tier).is_err());
            assert!(adapter(provider, "continue", Some("/tmp/transcript.jsonl"), tier).is_err());
        }
    }
}
#[test]
fn each_tier_uses_the_clis_own_sandbox() {
    let args = |p, tier| adapter(p, "x", None, tier).unwrap().1;
    assert!(args("codex", Access::Full)
        .contains(&"--dangerously-bypass-approvals-and-sandbox".to_string()));
    for tier in [Access::ReadOnly, Access::Workspace] {
        assert!(!args("codex", tier)
            .iter()
            .any(|a| a.contains("dangerously")));
        assert!(!args("claude", tier)
            .iter()
            .any(|a| a.contains("dangerously")));
    }
    let read = args("claude", Access::ReadOnly);
    assert!(has_pair(&read, "--tools", "Read,Glob,Grep"));
    assert!(has_pair(&read, "--permission-mode", "dontAsk"));
    let write = args("claude", Access::Workspace);
    assert!(has_pair(&write, "--permission-mode", "acceptEdits"));
    assert!(args("claude", Access::Full).contains(&"--dangerously-skip-permissions".into()));
    for tier in TIERS {
        let claude = args("claude", tier);
        assert!(has_pair(&claude, "--setting-sources", "project"));
        assert!(claude.contains(&"--strict-mcp-config".into()));
        assert!(has_pair(&claude, "--disallowedTools", "AskUserQuestion"));
        assert!(!claude.contains(&"--bare".into()));
    }
    assert!(has_pair(&args("cursor", Access::ReadOnly), "--mode", "ask"));
    assert!(!args("cursor", Access::ReadOnly).contains(&"--force".into()));
    assert!(has_pair(
        &args("cursor", Access::Workspace),
        "--sandbox",
        "enabled"
    ));
    assert!(has_pair(
        &args("cursor", Access::Full),
        "--sandbox",
        "disabled"
    ));
}

/// Its partial lines name no message and end in repeats of the whole text, so the chat would
/// show a reply in pieces and then again.
#[test]
fn cursor_sends_only_finished_messages() {
    for tier in TIERS {
        let (_, args) = adapter("cursor", "x", None, tier).unwrap();
        assert!(has_pair(&args, "--output-format", "stream-json"));
        assert!(!args.contains(&"--stream-partial-output".into()));
    }
}

#[test]
fn review_runner_disables_native_tools_and_inherited_settings() {
    let a = crate::solo_app();
    let (_, mut args) = adapter("claude", "review", None, Access::ReadOnly).unwrap();
    args.splice(
        0..0,
        wall_args(&a, "claude", Access::ReadOnly, &Walls::default()),
    );
    claude_review_args(&mut args).unwrap();
    assert!(has_pair(&args, "--tools", ""));
    assert!(has_pair(&args, "--setting-sources", ""));
    assert!(args.contains(&"--no-chrome".into()));
    assert!(args.contains(&"--strict-mcp-config".into()));
    let at = args.iter().position(|arg| arg == "--settings").unwrap();
    let settings: Value = serde_json::from_str(&args[at + 1]).unwrap();
    assert_eq!(settings["disableClaudeAiConnectors"], true);
    assert_eq!(settings["disableAllHooks"], true);
}

#[test]
fn machine_codex_applies_the_selected_tier_and_keeps_the_turn_ephemeral() {
    for access in TIERS {
        let (_, mut args) = adapter("codex", "work", None, access).unwrap();
        let workspace = Path::new("/work/team-bot");
        let sandbox =
            codex_machine_args(access, workspace, &mut args, "keyring", &Walls::default()).unwrap();
        assert!(has_pair(&args, "exec", "--ignore-user-config"));
        assert!(args.iter().any(|arg| arg == "--ignore-rules"));
        assert!(args.iter().any(|arg| arg == "--ephemeral"));
        assert!(has_pair(
            &args,
            "-c",
            r#"cli_auth_credentials_store="keyring""#
        ));
        assert!(has_pair(&args, "-c", "allow_login_shell=false"));
        let full = access == Access::Full;
        assert_eq!(
            args.contains(&"--dangerously-bypass-approvals-and-sandbox".into()),
            full
        );
        if full {
            assert!(sandbox.is_empty());
            continue;
        }
        let files = sandbox
            .iter()
            .find(|arg| arg.starts_with("permissions.genmubot.filesystem="))
            .unwrap();
        assert!(files.contains(r#"":root"="deny""#));
        assert!(files.contains(r#""/work/team-bot""#));
        assert!(!files.contains("auth.json"));
        assert!(!files.contains("Keychains"));
    }
}

#[test]
fn machine_claude_keeps_native_commands_at_the_selected_tier() {
    let a = crate::solo_app();
    let home = PathBuf::from("/Users/fixture");
    let profile = crate::service::Profile {
        codex: home.join(".codex"),
        claude: home.join(".claude"),
        history: None,
        home,
    };
    for access in TIERS {
        let (_, mut args) = adapter("claude", "work", None, access).unwrap();
        let settings = claude_machine_args(
            &a,
            access,
            Path::new("/app/private-data"),
            &profile,
            &mut args,
            &Walls::default(),
            None,
        )
        .unwrap();
        assert!(has_pair(&args, "--setting-sources", ""));
        assert!(!args.contains(&"--restricted".into()));
        assert_eq!(args.contains(&"--tools".into()), access == Access::ReadOnly);
        for flag in [
            "--no-session-persistence",
            "--no-chrome",
            "--strict-mcp-config",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}");
        }
        let settings: Value = serde_json::from_str(&settings[1]).unwrap();
        assert_eq!(settings["disableClaudeAiConnectors"], true);
        let full = access == Access::Full;
        assert_eq!(
            args.contains(&"--dangerously-skip-permissions".into()),
            full
        );
        if full {
            assert!(settings["sandbox"].is_null());
            assert!(settings["permissions"].is_null());
            continue;
        }
        assert_eq!(settings["disableAllHooks"], true);
        if access == Access::Workspace {
            assert_eq!(settings["sandbox"]["autoAllowBashIfSandboxed"], true);
            assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
        }
        let deny = settings["permissions"]["deny"].as_array().unwrap();
        assert!(deny
            .iter()
            .any(|rule| rule == "Read(//Users/fixture/.claude)"));
        assert!(deny
            .iter()
            .any(|rule| rule == "Read(//Users/fixture/Library/Keychains)"));
        assert!(deny.iter().any(|rule| rule == "Read(//app/private-data)"));
    }
}

#[test]
fn machine_claude_does_not_deny_its_vault_behind_the_data_boundary() {
    let a = crate::solo_app();
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let leases = data.join("leases");
    std::fs::create_dir_all(&leases).unwrap();
    let root = data.join("vault-runs");
    let walls = Walls {
        vault: Some(root.join("this-turn/vault")),
        vault_root: Some(root),
        ..Default::default()
    };
    let (_, mut args) = adapter("claude", "work", None, Access::ReadOnly).unwrap();
    let settings = claude_machine_args(
        &a,
        Access::ReadOnly,
        &data,
        &a.profile,
        &mut args,
        &walls,
        Some(&data),
    )
    .unwrap();
    let config: Value = serde_json::from_str(&settings[1]).unwrap();
    let denied = config["permissions"]["deny"].as_array().unwrap();
    assert!(denied.contains(&json!(format!("Read(/{}/**)", leases.display()))));
    assert!(!denied.contains(&json!(format!("Read(/{}/**)", data.display()))));
}

#[test]
fn restricted_claude_runs_keep_memory_without_project_executables() {
    let a = crate::solo_app();
    for tier in [Access::ReadOnly, Access::Workspace] {
        for offline in [false, true] {
            let walls = Walls {
                offline,
                ..Walls::default()
            };
            let args = wall_args(&a, "claude", tier, &walls);
            assert_eq!(args.iter().filter(|a| *a == "--settings").count(), 1);
            let settings: Value = serde_json::from_str(&args[1]).unwrap();
            assert_eq!(settings["disableAllHooks"], true);
            assert_eq!(settings["apiKeyHelper"], "");
            let (_, args) = adapter("claude", "hi", None, tier).unwrap();
            assert!(has_pair(&args, "--setting-sources", "project"));
        }
    }
    assert!(wall_args(&a, "claude", Access::Full, &Walls::default()).is_empty());
}
#[test]
fn a_vendors_key_stays_in_its_file_and_the_file_goes_with_the_run() {
    let d = tempfile::tempdir().unwrap();
    let vendor = Vendor {
        protocols: Vec::new(),
        company: false,
        id: "ab-cd".into(),
        name: "My \"Router\"".into(),
        base_url: "https://router.test/v1".into(),
        key: "sk-secret".into(),
        version: 0,
    };
    let path = d.path().join("it's a bot.key");
    let key = VendorKey::write(path.clone(), &vendor.key, false).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "sk-secret");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let mut codex = vec!["exec".to_string()];
    vendor_args("codex", &vendor, &path, &mut codex);
    assert!(!codex.join(" ").contains("sk-secret"));
    assert_eq!(codex.last().unwrap(), "exec");
    assert!(has_pair(&codex, "-c", "model_provider=\"genmu_ab_cd\""));
    assert!(codex
        .iter()
        .any(|a| a.starts_with("model_providers.genmu_ab_cd={")
            && a.contains(r#"name="My \"Router\"""#)
            && a.contains(r#"base_url="https://router.test/v1""#)
            && a.contains(r#"wire_api="responses""#)
            && a.contains(r#"requires_openai_auth=false"#)
            && if cfg!(windows) {
                a.contains(r#"env_key="GENMUBOT_CODEX_VENDOR_KEY""#) && !a.contains("/bin/cat")
            } else {
                a.contains(r#"auth={command="/bin/cat",args=[""#) && !a.contains("env_key")
            }));
    // On Windows the key rides in Codex's environment, and its commands are kept from it.
    let windows = codex_vendor_values(&vendor, &path, true);
    assert!(windows
        .iter()
        .any(|a| a.contains(r#"env_key="GENMUBOT_CODEX_VENDOR_KEY""#) && !a.contains("/bin/cat")));
    assert!(windows.contains(
        &r#"shell_environment_policy.exclude=["GENMUBOT_CODEX_VENDOR_KEY"]"#.to_string()
    ));
    assert!(!codex_vendor_values(&vendor, &path, false)
        .iter()
        .any(|a| a.contains("shell_environment_policy")));
    #[cfg(unix)]
    {
        let a = crate::solo_app();
        // Both join what the walls and fast mode already put in the one --settings Claude reads.
        let mut claude = wall_args(&a, "claude", Access::Workspace, &Walls::default());
        vendor_args("claude", &vendor, &path, &mut claude);
        join_settings(&mut claude, "fastMode", json!(true));
        assert_eq!(claude.len(), 2);
        assert!(!claude.join(" ").contains("sk-secret"));
        let settings: Value = serde_json::from_str(&claude[1]).unwrap();
        assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
        assert_eq!(settings["disableAllHooks"], true);
        assert_eq!(settings["fastMode"], true);
        let helper = settings["apiKeyHelper"].as_str().unwrap();
        let printed = std::process::Command::new("/bin/sh")
            .args(["-c", helper])
            .output()
            .unwrap();
        assert_eq!(printed.stdout, b"sk-secret");
    }
    drop(key);
    assert!(!path.exists());
    let _none = VendorKey::write(path.clone(), "", false).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "none");
}

#[test]
fn claude_prompt_cache_environment_only_selects_the_official_https_vendor() {
    use std::ffi::OsStr;
    let a = crate::solo_app();
    let choice = ModelChoice::default();
    for (provider, base_url, expected) in [
        ("claude", Some("https://api.anthropic.com"), Some("1h")),
        ("claude", Some("HTTPS://API.ANTHROPIC.COM/v1"), Some("1h")),
        ("claude", Some("https://relay.example/v1"), None),
        (
            "claude",
            Some("https://api.anthropic.com.proxy.example"),
            None,
        ),
        (
            "claude",
            Some("https://relay.example/api.anthropic.com"),
            None,
        ),
        ("claude", Some("http://api.anthropic.com"), None),
        ("claude", Some("not a URL: api.anthropic.com"), None),
        ("claude", None, None),
        ("codex", Some("https://api.anthropic.com"), None),
    ] {
        let vendor = base_url.map(|url| Vendor {
            protocols: Vec::new(),
            company: false,
            id: "cache-test".into(),
            name: "Cache test".into(),
            base_url: url.into(),
            key: "synthetic-vendor-key".into(),
            version: 0,
        });
        let launch = Launch {
            app: &a,
            bot_id: None,
            run: None,
            scoped_desktop_profile: None,
            team_desktop: false,
            provider,
            project: ".",
            prompt: "",
            connector_directory: None,
            resume_id: None,
            access: Access::Full,
            choice: &choice,
            vendor: vendor.as_ref(),
            lease: None,
            redact: Vec::new(),
            vault_keys: Default::default(),
            managed_project: None,
            review: false,
            plan_mode: false,
            compact_mode: false,
            keep_awake: false,
            workspaces: Path::new("."),
            data: Path::new("."),
            origins: &[],
            profile: &crate::service::Profile::from_env(),
        };
        // Use the production environment builder without spawning a CLI or changing process env.
        let mut command = Command::new("unused-fixture-command");
        claude_vendor_environment(&mut command, &launch, None);
        let cache = command
            .as_std()
            .get_envs()
            .find(|(key, _)| *key == OsStr::new("CLAUDE_CODE_PROMPT_CACHE_TTL"))
            .map(|(_, value)| value);
        assert_eq!(
            cache,
            expected.map(|value| Some(OsStr::new(value))),
            "{provider}: {base_url:?}"
        );
    }
}

#[test]
fn windows_vendor_credentials_use_an_isolated_child_profile_without_a_key_file() {
    use std::ffi::OsStr;
    let dir = tempfile::tempdir().unwrap();
    let lease = dir.path().join("leases").join("test.json");
    let mut vendor = Vendor {
        protocols: Vec::new(),
        company: false,
        id: "vendor-test".into(),
        name: "Vendor".into(),
        base_url: "https://vendor.test/v1".into(),
        key: "synthetic-vendor-key".into(),
        version: 0,
    };
    let mut command = Command::new("unused-fixture-command");
    command.env("OPENAI_API_KEY", "synthetic-personal-key");
    command.env("CODEX_ACCESS_TOKEN", "synthetic-personal-token");
    windows_vendor_environment(&mut command, &vendor, &lease).unwrap();
    let environment: std::collections::HashMap<_, _> = command.as_std().get_envs().collect();
    assert_eq!(
        environment[OsStr::new("GENMUBOT_CODEX_VENDOR_KEY")],
        Some(OsStr::new("synthetic-vendor-key"))
    );
    assert_eq!(environment[OsStr::new("OPENAI_API_KEY")], None);
    assert_eq!(environment[OsStr::new("CODEX_ACCESS_TOKEN")], None);
    assert_eq!(environment[OsStr::new("OPENAI_FEDERATION_RULE_ID")], None);
    let home = dir.path().join("vendor-codex/vendor-test");
    assert_eq!(
        environment[OsStr::new("CODEX_HOME")],
        Some(home.as_os_str())
    );
    assert!(home.is_dir());
    assert!(!lease.with_extension("key").exists());
    assert!(!format!("{:?}", command.as_std().get_args()).contains(&vendor.key));
    vendor.key.clear();
    windows_vendor_environment(&mut command, &vendor, &lease).unwrap();
    assert!(command.as_std().get_envs().any(
        |(key, value)| key == "GENMUBOT_CODEX_VENDOR_KEY" && value == Some(OsStr::new("none"))
    ));
    vendor.id = "../owner".into();
    assert!(windows_vendor_environment(&mut command, &vendor, &lease).is_err());
}

#[test]
fn windows_claude_vendor_has_only_its_key_and_no_personal_account_or_key_file() {
    use std::ffi::OsStr;
    let directory = tempfile::tempdir().unwrap();
    let lease = directory.path().join("leases").join("task.json");
    std::fs::create_dir_all(lease.parent().unwrap()).unwrap();
    let mut vendor = Vendor {
        protocols: Vec::new(),
        company: false,
        id: "fixture-vendor".into(),
        name: "Fixture".into(),
        base_url: "http://127.0.0.1:12345".into(),
        key: "synthetic-selected-key".into(),
        version: 0,
    };
    let mut command = Command::new("unused-fixture-command");
    for key in [
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "ANTHROPIC_PROFILE",
        "CLAUDE_CODE_USE_BEDROCK",
    ] {
        command.env(key, "synthetic-personal-value");
    }
    windows_claude_vendor_environment(&mut command, &vendor, &lease).unwrap();
    let env: std::collections::HashMap<_, _> = command.as_std().get_envs().collect();
    assert_eq!(
        env[OsStr::new("ANTHROPIC_API_KEY")],
        Some(OsStr::new(vendor.key.as_str()))
    );
    assert_eq!(
        env[OsStr::new("ANTHROPIC_BASE_URL")],
        Some(OsStr::new(vendor.base_url.as_str()))
    );
    let profile = directory.path().join("vendor-claude/fixture-vendor");
    assert_eq!(
        env[OsStr::new("CLAUDE_CONFIG_DIR")],
        Some(profile.as_os_str())
    );
    let anthropic = profile.join("anthropic");
    assert_eq!(
        env[OsStr::new("ANTHROPIC_CONFIG_DIR")],
        Some(anthropic.as_os_str())
    );
    for key in [
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "ANTHROPIC_PROFILE",
        "CLAUDE_CODE_USE_BEDROCK",
    ] {
        assert_eq!(env[OsStr::new(key)], None);
    }
    assert!(!lease.with_extension("key").exists());
    assert!(!format!("{:?}", command.as_std().get_args()).contains(&vendor.key));
    vendor.key.clear();
    windows_claude_vendor_environment(&mut command, &vendor, &lease).unwrap();
    assert!(command
        .as_std()
        .get_envs()
        .any(|(key, value)| key == "ANTHROPIC_API_KEY" && value == Some(OsStr::new("none"))));
    vendor.base_url = "https://openrouter.ai/api".into();
    vendor.key = "synthetic-gateway-key".into();
    windows_claude_vendor_environment(&mut command, &vendor, &lease).unwrap();
    let env: std::collections::HashMap<_, _> = command.as_std().get_envs().collect();
    assert_eq!(env[OsStr::new("ANTHROPIC_API_KEY")], Some(OsStr::new("")));
    assert_eq!(
        env[OsStr::new("ANTHROPIC_AUTH_TOKEN")],
        Some(OsStr::new(vendor.key.as_str()))
    );
    vendor.id = "../owner".into();
    assert!(windows_claude_vendor_environment(&mut command, &vendor, &lease).is_err());
}
#[test]
fn walls_cover_server_data_and_other_bots_but_not_the_bots_own_folder() {
    let d = tempfile::tempdir().unwrap();
    let data = d.path().canonicalize().unwrap().join("data");
    let workspaces = data.join("bot-workspaces");
    std::fs::create_dir_all(workspaces.join("me")).unwrap();
    std::fs::create_dir_all(workspaces.join("other")).unwrap();
    std::fs::create_dir(data.join("leases")).unwrap();
    std::fs::write(data.join("genmubot.sqlite3"), "").unwrap();
    let paths = protected_paths(&data, &workspaces, &workspaces.join("me")).unwrap();
    for hidden in [
        data.join("credentials.json"),
        data.join("space-keep"),
        data.with_file_name("backups"),
        data.join("genmubot.sqlite3"),
        data.join("leases"),
        workspaces.join("other"),
    ] {
        assert!(paths.contains(&hidden), "{hidden:?} left open");
    }
    assert!(!paths.contains(&workspaces.join("me")));
    assert!(!paths.contains(&workspaces));
    // A project outside the workspaces still finds every bot folder closed.
    let outside = protected_paths(&data, &workspaces, Path::new("/somewhere/else")).unwrap();
    assert!(outside.contains(&workspaces.join("me")));
}
#[test]
fn bots_in_the_space_still_cannot_see_each_other_or_the_data() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().canonicalize().unwrap();
    let (data, workspaces) = (home.join("data"), home.join("Genmubot/Bot"));
    std::fs::create_dir_all(workspaces.join("Ann")).unwrap();
    std::fs::create_dir_all(workspaces.join("Bo")).unwrap();
    std::fs::create_dir_all(data.join("bot-workspaces")).unwrap();
    let paths = protected_paths(&data, &workspaces, &workspaces.join("Ann")).unwrap();
    assert!(paths.contains(&workspaces.join("Bo")));
    assert!(paths.contains(&data));
    assert!(!paths.contains(&workspaces.join("Ann")));
    assert!(!paths.contains(&home.join("Genmubot")));
}
#[test]
fn restricted_local_turns_receive_only_their_staged_vault_directory() {
    let a = crate::solo_app();
    let root = PathBuf::from("/data/vault-runs");
    let own = root.join("fixture-turn/vault");
    let walls = Walls {
        paths: vec![root.clone(), own.clone()],
        vault_root: Some(root.clone()),
        vault: Some(own.clone()),
        exits: true,
        ..Walls::default()
    };
    for arguments in [
        codex_profile(Access::Workspace, &walls),
        scoped_codex_profile(Access::Workspace, Path::new("/data"), None, &walls),
    ] {
        let arguments = arguments.join(" ");
        assert!(arguments.contains("--strict-config"));
        assert_eq!(arguments.matches(r#""/data/vault-runs"="none""#).count(), 1);
        assert!(arguments.contains(r#""/data/vault-runs/fixture-turn/vault"="read""#));
        assert!(!arguments.contains(r#""/data/vault-runs/fixture-turn/vault"="none""#));
    }
    let settings = claude_settings(&a, Access::Workspace, &walls);
    assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
    let filesystem = &settings["sandbox"]["filesystem"];
    assert_eq!(filesystem["denyRead"], json!([root]));
    assert_eq!(filesystem["denyWrite"], json!([root]));
    assert_eq!(filesystem["allowRead"], json!([own]));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires a local Codex CLI with OS sandbox support"]
fn scoped_codex_reads_only_the_team_workspace_and_profile() {
    let cli = std::env::var_os("GENMUBOT_CODEX_SANDBOX_TEST_BIN").expect("set the local Codex CLI");
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let project = root.join("team project");
    let profile = root.join("team profile");
    let unrelated = root.join("unrelated mounted workspace");
    for (dir, note) in [
        (&project, "project"),
        (&profile, "profile"),
        (&unrelated, "outside"),
    ] {
        std::fs::create_dir(dir).unwrap();
        std::fs::write(dir.join("note"), note).unwrap();
    }
    let local_codex = || {
        let mut command = std::process::Command::new(&cli);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &profile)
            .env("CODEX_HOME", &profile)
            .current_dir(&project);
        command
    };
    for access in [Access::ReadOnly, Access::Workspace] {
        let args = scoped_codex_profile(access, &project, Some(&profile), &Walls::default());
        let parsed = local_codex()
            .args(&args)
            .arg("app-server")
            .output()
            .unwrap();
        assert!(
            parsed.status.success(),
            "Codex rejected the scoped startup configuration: {}",
            String::from_utf8_lossy(&parsed.stderr)
        );
        // The local sandbox command exercises the same rules but doesn't accept --strict-config.
        let (strict, sandbox_args) = args.split_first().unwrap();
        assert_eq!(strict, "--strict-config");
        let mut command = local_codex();
        command
            .args(sandbox_args)
            .args(["sandbox", "-P", "genmubot", "-C"])
            .arg(&project)
            .args([
                "--",
                "/bin/sh",
                "-c",
                r#"test "$(/bin/cat "$1")" = project || exit 1
                   test "$(/bin/cat "$2")" = profile || exit 2
                   if /bin/cat "$3" >/dev/null 2>&1; then exit 3; fi
                   if (echo team-work > "$4") 2>/dev/null; then
                       test "$5" = workspace
                   else
                       test "$5" = read_only
                   fi"#,
                "scope-check",
            ])
            .arg(project.join("note"))
            .arg(profile.join("note"))
            .arg(unrelated.join("note"))
            .arg(project.join("output"))
            .arg(access.as_str());
        let result = command.output().unwrap();
        assert!(
            result.status.success(),
            "Codex refused or exceeded the {access:?} scope: {}: {}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert_eq!(
        std::fs::read_to_string(project.join("output")).unwrap(),
        "team-work\n"
    );
    assert_eq!(
        std::fs::read_to_string(unrelated.join("note")).unwrap(),
        "outside"
    );
}

#[test]
fn an_isolated_run_stays_offline_and_out_of_the_home_folder() {
    let a = crate::solo_app();
    let walls = Walls {
        paths: vec![PathBuf::from("/home/me/.ssh")],
        hosts: vec!["127.0.0.1".into()],
        offline: true,
        ..Walls::default()
    };
    let claude = claude_settings(&a, Access::Workspace, &walls);
    let deny = claude["permissions"]["deny"].as_array().unwrap();
    for tool in ["WebFetch", "WebSearch"] {
        assert!(deny.contains(&json!(tool)));
    }
    assert!(claude["permissions"].get("allow").is_none());
    assert_eq!(claude["sandbox"]["allowUnsandboxedCommands"], false);
    let codex = codex_profile(Access::Workspace, &walls).join(" ");
    assert!(codex.contains("web_search=\"disabled\""));
    assert!(codex.contains("/home/me/.ssh"));
    assert!(codex.contains("permissions.genmubot.network={enabled=false}"));
    assert!(!codex.contains("features.network_proxy=true"));

    let d = tempfile::tempdir().unwrap();
    let home = d.path().canonicalize().unwrap();
    let (space, other) = (home.join("Genmubot"), home.join("Volumes/other"));
    std::fs::create_dir_all(space.join("Bot/isolated")).unwrap();
    std::fs::create_dir_all(space.join("Bot/mine")).unwrap();
    std::fs::write(space.join("private.md"), "mine").unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::create_dir_all(other.join("Bot/isolated")).unwrap();
    std::fs::write(other.join("notes.md"), "mine").unwrap();
    let saved = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);
    let closed = owner_home(
        &space.join("Bot/isolated"),
        &space.join("Bot"),
        &crate::service::home(),
    );
    // A space on another disk.
    let away = owner_home(
        &other.join("Bot/isolated"),
        &other.join("Bot"),
        &crate::service::home(),
    );
    if let Some(saved) = saved {
        std::env::set_var("HOME", saved);
    }
    assert_eq!(
        closed,
        [
            home.join(".ssh"),
            space.join("Bot/mine"),
            space.join("private.md"),
            home.join("Volumes"),
        ]
    );
    assert!(away.contains(&other.join("notes.md")) && away.contains(&space));
}
#[test]
fn walls_become_each_clis_own_rules() {
    let a = crate::solo_app();
    let walls = Walls {
        paths: vec![
            PathBuf::from("/data/credentials.json"),
            PathBuf::from("/data with space/x"),
            PathBuf::from("/spaces/[dev] bot"),
            PathBuf::from("/spaces/{a}*"),
        ],
        hosts: vec![
            "127.0.0.1".into(),
            "::1".into(),
            "primary.example.test".into(),
        ],
        offline: false,
        ..Walls::default()
    };
    let args = |p, tier| wall_args(&a, p, tier, &walls);
    for tier in [Access::ReadOnly, Access::Workspace] {
        let codex = args("codex", tier);
        assert!(has_pair(&codex, "-c", "default_permissions=\"genmubot\""));
        let fs = codex.iter().find(|a| a.contains(".filesystem=")).unwrap();
        assert!(fs.contains(r#""/data/credentials.json"="none""#));
        assert!(fs.contains(r#""/data with space/x"="none""#));
        // A name Codex would read as a pattern is closed with all that is in it.
        assert!(fs.contains(r#""/spaces/?dev? bot/**"="none","/spaces/?dev? bot"="none""#));
        assert!(fs.contains(r#""/spaces/?a?*/**"="none","/spaces/?a?*"="none""#));
    }
    let read = args("codex", Access::ReadOnly);
    assert!(!read.join(" ").contains("write"));
    let read = read.join(" ");
    assert!(read.contains("permissions.genmubot.network={enabled=false}"));
    assert!(!read.contains("features.network_proxy=true"));
    let write = args("codex", Access::Workspace);
    assert!(has_pair(&write, "-c", "features.network_proxy=true"));
    assert!(write
        .join(" ")
        .contains(r#"":project_roots"={"."="write"}"#));

    let settings = |tier| -> Value { serde_json::from_str(&args("claude", tier)[1]).unwrap() };
    let read = settings(Access::ReadOnly);
    assert!(read.get("sandbox").is_none());
    let rules = |v: &Value| v["permissions"]["deny"].as_array().unwrap().clone();
    assert!(rules(&read).contains(&json!("Read(//data/credentials.json)")));
    let write = settings(Access::Workspace);
    assert_eq!(write["sandbox"]["allowUnsandboxedCommands"], false);
    assert_eq!(
        write["sandbox"]["network"]["deniedDomains"][2],
        "primary.example.test"
    );
    let write = rules(&write);
    assert!(write.contains(&json!("Read(//data/credentials.json)")));
    // Brackets in a folder's name are no character class.
    for tool in ["Read", "Edit", "Write", "NotebookEdit"] {
        assert!(write.contains(&json!(format!("{tool}(//spaces/?dev? bot)"))));
    }
    assert!(write.contains(&json!("WebFetch(domain:primary.example.test)")));
    assert!(write.iter().all(|r| r != "WebFetch(domain:::1)"));

    for provider in ["codex", "claude", "cursor"] {
        assert!(args(provider, Access::Full).is_empty());
    }
    assert!(args("cursor", Access::Workspace).is_empty());
}
#[test]
fn managed_command_proxies_block_deployment_destinations() {
    let a = crate::solo_app();
    let deployment_hosts = vec!["deploy.example.test".to_owned(), "192.0.2.18".to_owned()];
    let mut hosts = deployment_hosts.clone();
    hosts.push("primary.example.test".to_owned());
    let mut walls = Walls {
        hosts: hosts.clone(),
        deployment_hosts,
        managed_network: true,
        ..Walls::default()
    };

    let codex = wall_args(&a, "codex", Access::Workspace, &walls);
    let network = codex
        .iter()
        .find(|arg| arg.starts_with("permissions.genmubot.network="))
        .unwrap();
    for field in [
        r#""*"="allow""#,
        r#""deploy.example.test"="deny""#,
        r#""192.0.2.18"="deny""#,
        "enable_socks5=false",
        "enable_socks5_udp=false",
    ] {
        assert!(network.contains(field), "{field} missing");
    }
    assert!(has_pair(&codex, "-c", "features.network_proxy=true"));
    assert!(!network.contains("primary.example.test"));

    let claude = claude_settings(&a, Access::Workspace, &walls);
    assert_eq!(claude["sandbox"]["network"]["deniedDomains"], json!(hosts));
    assert_eq!(
        claude["permissions"]["allow"],
        json!(["WebFetch(domain:*)"])
    );
    for provider in ["codex", "claude"] {
        assert!(wall_args(&a, provider, Access::Full, &walls).is_empty());
    }

    walls.managed_network = false;
    let personal = wall_args(&a, "codex", Access::Workspace, &walls).join(" ");
    assert!(personal.contains(r#"domains={"*"="allow"}"#));
    assert!(!personal.contains("enable_socks5"));
}

#[tokio::test]
async fn owner_hosts_strip_scheme_and_port_and_add_addresses() {
    let hosts = owner_hosts(&[
        "http://127.0.0.1:4317".to_string(),
        "http://localhost:4317".to_string(),
        "http://[::1]:4317".to_string(),
        "https://mac.invalid".to_string(),
        "ssh://192.0.2.18:2200".to_string(),
        "ssh://[2001:db8::18]:2200".to_string(),
    ])
    .await;
    for host in [
        "127.0.0.1",
        "localhost",
        "::1",
        "mac.invalid",
        "192.0.2.18",
        "2001:db8::18",
    ] {
        assert!(hosts.iter().any(|h| h == host), "{host} missing");
    }
    assert!(!hosts.iter().any(|host| host == "["));
}

#[tokio::test]
async fn owner_hosts_cache_reuses_hits_for_300s_and_empty_failures_for_30s() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    assert_eq!(warm_pool::MAX_ENTRIES, 8);
    assert_eq!(warm_pool::IDLE_TTL, Duration::from_secs(900));

    let cache = std::sync::Mutex::new(std::collections::HashMap::new());
    let calls = AtomicUsize::new(0);
    let t0 = std::time::Instant::now();

    // IP literals short-circuit without touching the resolver.
    let ip_res = resolve_owner_host_with(
        &cache,
        || t0,
        "127.0.0.1",
        |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            vec!["unexpected".into()]
        },
    )
    .await;
    assert_eq!(ip_res, vec!["127.0.0.1"]);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Hit entry cached for 300s: turn 2 within TTL skips DNS lookup completely.
    let hit1 = resolve_owner_host_with(
        &cache,
        || t0,
        "Api.Example.test",
        |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            vec!["203.0.113.10".into(), "203.0.113.10".into()]
        },
    )
    .await;
    assert_eq!(hit1, vec!["203.0.113.10"]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let hit2 = resolve_owner_host_with(
        &cache,
        || t0 + Duration::from_secs(299),
        "api.example.test",
        |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            vec!["203.0.113.99".into()]
        },
    )
    .await;
    assert_eq!(hit2, vec!["203.0.113.10"]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // After 300s TTL expires, resolver runs again.
    let hit3 = resolve_owner_host_with(
        &cache,
        || t0 + Duration::from_secs(301),
        "api.example.test",
        |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            vec!["203.0.113.99".into()]
        },
    )
    .await;
    assert_eq!(hit3, vec!["203.0.113.99"]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Empty failure cached for 30s, then retried after 30s.
    let miss1 = resolve_owner_host_with(
        &cache,
        || t0,
        "offline.invalid",
        |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            Vec::new()
        },
    )
    .await;
    assert!(miss1.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    let miss2 = resolve_owner_host_with(
        &cache,
        || t0 + Duration::from_secs(29),
        "offline.invalid",
        |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            vec!["198.51.100.1".into()]
        },
    )
    .await;
    assert!(miss2.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    let recovered = resolve_owner_host_with(
        &cache,
        || t0 + Duration::from_secs(31),
        "offline.invalid",
        |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            vec!["198.51.100.1".into()]
        },
    )
    .await;
    assert_eq!(recovered, vec!["198.51.100.1"]);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}
#[test]
fn a_chosen_model_stays_in_single_arguments_and_keeps_the_walls() {
    let a = crate::solo_app();
    let choice = ModelChoice {
        model: Some("opus[1m]".into()),
        effort: Some("high".into()),
        speed: Some("fast".into()),
        vendor: None,
    };
    let walls = Walls {
        paths: vec![PathBuf::from("/data/credentials.json")],
        hosts: vec!["127.0.0.1".into()],
        offline: false,
        ..Walls::default()
    };
    let mut claude = wall_args(&a, "claude", Access::Workspace, &walls);
    claude.extend(["--".to_string(), "hi".to_string()]);
    choice_args("claude", &choice, &mut claude);
    assert!(has_pair(&claude, "--model", "opus[1m]"));
    assert!(has_pair(&claude, "--effort", "high"));
    assert_eq!(claude.iter().filter(|a| *a == "--settings").count(), 1);
    let at = claude.iter().position(|a| a == "--settings").unwrap();
    let settings: Value = serde_json::from_str(&claude[at + 1]).unwrap();
    assert_eq!(settings["fastMode"], true);
    assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);

    let mut full = vec!["--dangerously-skip-permissions".to_string()];
    choice_args("claude", &choice, &mut full);
    assert!(has_pair(&full, "--settings", r#"{"fastMode":true}"#));

    let mut codex = vec!["exec".to_string()];
    choice_args("codex", &choice, &mut codex);
    assert!(has_pair(&codex, "-c", r#"model="opus[1m]""#));
    assert!(has_pair(&codex, "-c", r#"model_reasoning_effort="high""#));
    assert!(has_pair(&codex, "-c", r#"service_tier="fast""#));
    assert_eq!(codex.last().unwrap(), "exec");

    let mut cursor = Vec::new();
    choice_args("cursor", &choice, &mut cursor);
    assert_eq!(cursor, ["--model", "opus[1m]"]);

    let mut antigravity = Vec::new();
    choice_args("antigravity", &choice, &mut antigravity);
    assert_eq!(antigravity, ["--model", "opus[1m]", "--effort", "high"]);

    // Legacy grouped Antigravity preferred/saved model reconciles before choice_args emits flags.
    a.probes.remember_models(
        "antigravity",
        vec![json!({"id":"gemini-4-neon","name":"Gemini 4 Neon","efforts":["low","high"],"speeds":[]})],
    );
    {
        let c = a.db.lock().unwrap();
        crate::providers::init(&c).unwrap();
        c.execute(
            "INSERT OR REPLACE INTO provider_choices(id,preferred) VALUES('antigravity','gemini-4-neon-high')",
            [],
        )
        .unwrap();
        let mut from_preferred = ModelChoice {
            model: crate::providers::preferred(&c, "antigravity"),
            ..ModelChoice::default()
        };
        crate::providers::fit_choice(&a, &c, "antigravity", &mut from_preferred);
        let mut preferred_args = Vec::new();
        choice_args("antigravity", &from_preferred, &mut preferred_args);
        assert_eq!(
            preferred_args,
            ["--model", "gemini-4-neon", "--effort", "high"]
        );

        let mut overridden = ModelChoice {
            model: Some("gemini-4-neon-high".into()),
            effort: Some("low".into()),
            ..ModelChoice::default()
        };
        crate::providers::fit_choice(&a, &c, "antigravity", &mut overridden);
        let mut overridden_args = Vec::new();
        choice_args("antigravity", &overridden, &mut overridden_args);
        assert_eq!(
            overridden_args,
            ["--model", "gemini-4-neon", "--effort", "low"]
        );
    }

    let mut none = vec!["exec".to_string()];
    choice_args("codex", &ModelChoice::default(), &mut none);
    assert_eq!(none, ["exec"]);
}
#[test]
fn access_names_round_trip_and_reject_unknown() {
    for tier in TIERS {
        assert_eq!(Access::parse(tier.as_str()), Some(tier));
    }
    assert_eq!(Access::parse("root"), None);
}
#[test]
fn mcp_flags_carry_the_lease_path_but_no_secret() {
    let exe = Path::new("/tmp/path with spaces/genmubot");
    let lease = Path::new("/tmp/data/leases/bot.json");
    let codex = mcp_args("codex", exe, lease).unwrap();
    assert!(codex
        .contains(&"mcp_servers.genmubot.command=\"/tmp/path with spaces/genmubot\"".to_string()));
    assert!(codex.contains(
        &"mcp_servers.genmubot.args=[\"mcp-proxy\",\"--lease\",\"/tmp/data/leases/bot.json\"]"
            .to_string()
    ));
    assert!(codex
        .iter()
        .any(|a| a.contains("default_tools_approval_mode")));
    let claude = mcp_args("claude", exe, lease).unwrap();
    assert_eq!(claude[0], "--mcp-config");
    let config: Value = serde_json::from_str(&claude[1]).unwrap();
    assert_eq!(
        config["mcpServers"]["genmubot"]["args"],
        json!(["mcp-proxy", "--lease", "/tmp/data/leases/bot.json"])
    );
    assert_eq!(config["mcpServers"]["genmubot"]["alwaysLoad"], json!(true));
    // Claude waits for a permission card as long as the card waits for a person.
    let wait = config["mcpServers"]["genmubot"]["timeout"]
        .as_u64()
        .unwrap();
    assert!(wait > crate::approvals::permission::WAIT.as_millis() as u64);
    assert!(mcp_args("cursor", exe, lease).unwrap().is_empty());
}
#[cfg(unix)]
#[tokio::test]
async fn cursor_children_receive_only_their_own_plugin_in_a_shared_project() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("owner project");
    let owner_configs = [
        (".cursor/mcp.json", "owner's own config\n"),
        (
            ".agents/plugins/genmubot/plugin.json",
            "owner's own manifest\n",
        ),
        (
            ".agents/plugins/genmubot/mcp_config.json",
            "owner's own servers\n",
        ),
    ];
    for (name, contents) in owner_configs {
        let path = project.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    let exe = Path::new("/synthetic/server with spaces");
    // In a sandbox: next to the lease in the run's `in/`, readable by the service's group.
    let input = fixture.path().join("in");
    std::fs::create_dir(&input).unwrap();
    let (_, mut args) = adapter("cursor", "p", None, Access::ReadOnly).unwrap();
    let plugin = cursor_mcp_plugin(&mut args, exe, &input.join("lease.json"), true).unwrap();
    assert_eq!(plugin.path().parent(), Some(input.as_path()));
    assert_eq!(
        plugin.path().metadata().unwrap().permissions().mode() & 0o777,
        0o750
    );
    let config = plugin.path().join("mcp.json").metadata().unwrap();
    assert_eq!(config.permissions().mode() & 0o777, 0o640 & !0o022);
    let manifest_dir = plugin.path().join(".cursor-plugin");
    let manifest = manifest_dir.join("plugin.json");
    assert_eq!(
        manifest_dir.metadata().unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert_eq!(
        manifest.metadata().unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(args[1], plugin.path().to_string_lossy());
    drop(plugin);
    let mut runs = Vec::new();
    for name in ["lease one.json", "lease two.json"] {
        let lease = fixture.path().join(name);
        let (_, mut args) =
            adapter("cursor", "--synthetic prompt", None, Access::ReadOnly).unwrap();
        let plugin = cursor_mcp_plugin(&mut args, exe, &lease, false).unwrap();
        assert_eq!(
            plugin.path().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        let (mut child, config) = {
            let mut child = Command::new("/bin/sh")
                .args([
                    "-c",
                    r#"test "$1" = --plugin-dir && test "$3" = -p || exit 2
                    test -f "$2/.cursor-plugin/plugin.json" || exit 3
                    /bin/cat "$2/mcp.json" && echo
                    read -r unused || :"#,
                    "synthetic-cursor",
                ])
                .args(args)
                .current_dir(&project)
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            tokio::time::timeout(Duration::from_secs(5), output.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            (child, serde_json::from_str::<Value>(&line).unwrap())
        };
        assert!(child.try_wait().unwrap().is_none());
        assert_eq!(
            config,
            json!({"mcpServers":{"genmubot":{"command":exe,"args":["mcp-proxy","--lease",lease]}}})
        );
        runs.push((child, plugin));
    }
    let (mut second, second_plugin) = runs.pop().unwrap();
    let (mut first, first_plugin) = runs.pop().unwrap();
    assert_ne!(first_plugin.path(), second_plugin.path());
    assert!(first.try_wait().unwrap().is_none());
    for (name, contents) in owner_configs {
        assert_eq!(
            std::fs::read_to_string(project.join(name)).unwrap(),
            contents
        );
    }
    let first_path = first_plugin.path().to_owned();
    drop(first.stdin.take());
    assert!(first.wait().await.unwrap().success());
    drop(first_plugin);
    assert!(!first_path.exists());
    assert!(second_plugin.path().join("mcp.json").is_file());
    assert!(second.try_wait().unwrap().is_none());
    let second_path = second_plugin.path().to_owned();
    second.kill().await.unwrap();
    drop(second_plugin);
    assert!(!second_path.exists());
    for (name, contents) in owner_configs {
        assert_eq!(
            std::fs::read_to_string(project.join(name)).unwrap(),
            contents
        );
    }
}
#[cfg(unix)]
#[test]
fn antigravity_takes_back_the_config_a_crashed_run_left_before_a_hot_update() {
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("bots").join("owner");
    let leases = fixture.path().join("leases");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&leases).unwrap();
    let old = fixture.path().join("updates/backend-old/genmubot");
    // A crash never runs the cleanup.
    std::mem::forget(
        antigravity_mcp_config(&project, &old, &leases.join("crashed.json"), false).unwrap(),
    );
    let new = fixture.path().join("updates/backend-new/genmubot");
    let lease = leases.join("next.json");
    let config = antigravity_mcp_config(&project, &new, &lease, false).unwrap();
    let path = project.join(".agents/plugins/genmubot/mcp_config.json");
    let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        written["mcpServers"]["genmubot"],
        json!({
            "command": new,
            "args": ["mcp-proxy", "--lease", lease],
            "timeoutSeconds": MCP_TOOL_TIMEOUT.as_secs(),
        })
    );
    drop(config);
    assert!(!path.exists());
}
#[cfg(unix)]
#[test]
fn antigravity_takes_back_the_config_another_team_run_left() {
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("bot");
    std::fs::create_dir(&project).unwrap();
    let exe = Path::new("/opt/genmubot");
    let lease = |user: &str, run: &str| {
        let runs = fixture.path().join(user).join("runs");
        runs.join(run).join("in/lease.json")
    };
    std::mem::forget(
        antigravity_mcp_config(&project, exe, &lease("alice", "killed"), true).unwrap(),
    );
    assert!(antigravity_mcp_config(&project, exe, &lease("bob", "next"), true).is_err());
    assert!(antigravity_mcp_config(&project, exe, &lease("alice", "next"), false).is_err());
    antigravity_mcp_config(&project, exe, &lease("alice", "next"), true).unwrap();
}
#[test]
fn final_replies_come_from_each_providers_terminal_shape() {
    assert_eq!(
        final_reply(
            "codex",
            &json!({"type":"item.completed","item":{"type":"agent_message","text":"done"}})
        )
        .as_deref(),
        Some("done")
    );
    assert!(final_reply(
        "codex",
        &json!({"type":"item.completed","item":{"type":"reasoning","text":"thinking"}})
    )
    .is_none());
    for provider in ["claude", "cursor"] {
        assert_eq!(
            final_reply(provider, &json!({"type":"result","result":"done"})).as_deref(),
            Some("done")
        );
        assert!(final_reply(provider, &json!({"type":"result","result":" "})).is_none());
    }
}
#[test]
fn terminal_results_fail_closed() {
    let mut s = StreamSummary::default();
    s.observe("codex", &json!({"type":"thread.started","thread_id":"abc"}));
    assert!(!s.terminal_success);
    s.observe("codex", &json!({"type":"turn.completed"}));
    assert!(s.terminal_success);
    s.observe("codex", &json!({"type":"error","message":"failed"}));
    assert!(s.failed);
    // A retry on the way to a finished turn is not a failed turn.
    let mut s = StreamSummary::default();
    s.observe(
        "codex",
        &json!({"type":"error","message":"Reconnecting 1/5"}),
    );
    s.observe("codex", &json!({"type":"turn.completed"}));
    assert!(s.terminal_success && !s.failed);
    for provider in ["claude", "cursor"] {
        let mut s = StreamSummary::default();
        s.observe(
            provider,
            &json!({"type":"result","subtype":"success","is_error":false}),
        );
        assert!(s.terminal_success && !s.failed);
        s.observe(
            provider,
            &json!({"type":"result","subtype":"error_max_turns","is_error":true}),
        );
        assert!(s.failed);
    }
}
#[tokio::test]
async fn capability_is_redacted_from_json_keys_values_and_plain_output() {
    for token in [
        "type".into(),
        "result".into(),
        "1234".into(),
        "assistant".into(),
        "a".repeat(64),
        "dummy\"password".into(),
        r"dummy\password".into(),
    ] {
        let structured = json!({
            token.clone(): {"text": format!("Bearer {token}"), "array": [token, 7, true, null]},
            "ordinary": "kept"
        });
        let bytes = format!(
            "{structured}\nplain {token}\nplain {token} {}\n",
            "x".repeat(MAX_SAVED_LINE)
        );
        let (tx, mut rx) = mpsc::channel(8);
        pump(
            bytes.as_bytes(),
            "output",
            tx,
            "codex".into(),
            vec![token.clone()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            rx.recv().await.unwrap().1,
            json!({
                "[REDACTED_CAPABILITY]": {
                    "text": "Bearer [REDACTED_CAPABILITY]",
                    "array": ["[REDACTED_CAPABILITY]", 7, true, null]
                },
                "ordinary": "kept"
            })
        );
        assert_eq!(
            rx.recv().await.unwrap().1["text"],
            "plain [REDACTED_CAPABILITY]"
        );
        let truncated = rx.recv().await.unwrap().1;
        assert_eq!(truncated["truncated"], true);
        assert!(truncated["text"]
            .as_str()
            .unwrap()
            .starts_with("plain [REDACTED_CAPABILITY] "));
        assert!(!truncated["text"].as_str().unwrap().contains(&token));
        assert!(rx.recv().await.is_none());
    }
}
#[tokio::test]
async fn short_secrets_keep_protocol_readable_and_payloads_redacted() {
    for token in [
        "type",
        "result",
        "1234",
        "assistant",
        "success",
        "error",
        "a",
        "codex",
    ] {
        let masked = "[REDACTED_CAPABILITY]";
        let session = if token == "a" {
            "f6e1a3c0-162a-4abd-8312-056fabcb1432".into()
        } else {
            format!("fixture-{token}")
        };
        let call = format!("call-{token}");
        let payload = json!({"type":"result", "id":call, "nested": {token: token}});
        let expected_payload: Value =
            serde_json::from_str(&payload.to_string().replace(token, masked)).unwrap();
        let events = [
            json!({"type":"system","subtype":"init","session_id":session}),
            json!({"type":"assistant","message":{"id":"msg-abc","content":[
                {"type":"text","text":token},
                {"type":"tool_use","id":call,"name":"send","input":payload}
            ]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":call,"content":payload,"is_error":false}
            ]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":token}),
            json!({"type":"result","subtype":"error_during_execution","is_error":true,"result":token}),
        ];
        let bytes = events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let (tx, mut rx) = mpsc::channel(8);
        let summary = pump(
            bytes.as_bytes(),
            "output",
            tx,
            "claude".into(),
            vec![token.into()],
            None,
        )
        .await
        .unwrap();
        assert!(summary.terminal_success && summary.failed);
        let mut saved = Vec::new();
        while let Some((_, value)) = rx.recv().await {
            saved.push(value);
        }
        assert_eq!(saved[0], events[0]);
        assert_eq!(
            saved[1],
            json!({"type":"assistant","message":{"id":"msg-abc","content":[
                {"type":"text","text":masked},
                {"type":"tool_use","id":call,"name":"send","input":expected_payload}
            ]}})
        );
        assert_eq!(
            saved[2],
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":call,"content":expected_payload,"is_error":false}
            ]}})
        );
        assert_eq!(final_reply("claude", &saved[3]).as_deref(), Some(masked));
        let mut replay = StreamSummary::default();
        replay.observe("claude", &saved[3]);
        assert!(replay.terminal_success && !replay.failed);
        replay.observe("claude", &saved[4]);
        assert!(replay.failed);
        assert_eq!(saved[4]["result"], masked);
        // The protocol is readable, but masked tool input/output cannot authorize a handoff.
        assert!(crate::done_so_far(&saved).is_err());
        assert_saved_session_and_reply("claude", &saved, &session, masked);

        let events = [
            json!({"type":"thread.started","thread_id":session}),
            json!({"type":"item.completed","item":{"id":call,"type":"agent_message","text":token}}),
            json!({"type":"turn.completed"}),
            json!({"type":"turn.failed","error":{"message":token}}),
        ];
        let bytes = events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let (tx, mut rx) = mpsc::channel(8);
        let summary = pump(
            bytes.as_bytes(),
            "output",
            tx,
            "codex".into(),
            vec![token.into()],
            None,
        )
        .await
        .unwrap();
        assert!(summary.terminal_success && summary.failed);
        let thread = rx.recv().await.unwrap().1;
        assert_eq!(thread, events[0]);
        let reply = rx.recv().await.unwrap().1;
        assert_eq!(final_reply("codex", &reply).as_deref(), Some(masked));
        assert_eq!(reply["item"]["id"], call);
        let mut replay = StreamSummary::default();
        let completed = rx.recv().await.unwrap().1;
        replay.observe("codex", &completed);
        assert!(replay.terminal_success && !replay.failed);
        let failure = rx.recv().await.unwrap().1;
        assert_eq!(failure["error"]["message"], masked);
        replay.observe("codex", &failure);
        assert!(replay.failed);
        assert_saved_session_and_reply(
            "codex",
            &[thread, reply, completed, failure],
            &session,
            masked,
        );
    }
}
#[tokio::test]
async fn redacted_pending_and_error_results_stop_automatic_handoff() {
    let pending = json!({"status":"pending_approval","action_id":"action-1"});
    let failed = json!({"error":"request refused"});
    for (token, payload) in [
        ("a", pending.clone()),
        ("error", failed.clone()),
        (
            "a",
            json!({"content":[{"type":"text","text":pending.to_string()}]}),
        ),
        (
            "error",
            json!({"content":[{"type":"text","text":failed.to_string()}]}),
        ),
    ] {
        for provider in ["claude", "codex"] {
            let events = if provider == "claude" {
                vec![
                    json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"call-a","name":"send","input":{}}]}}),
                    json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call-a","is_error":false,"content":payload}]}}),
                ]
            } else {
                vec![
                    json!({"type":"item.completed","item":{"type":"mcp_tool_call","id":"call-a","tool":"send","arguments":{},"status":"completed","result":payload}}),
                ]
            };
            let bytes = events
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            let (tx, mut rx) = mpsc::channel(8);
            pump(
                bytes.as_bytes(),
                "output",
                tx,
                provider.into(),
                vec![token.into()],
                None,
            )
            .await
            .unwrap();
            let mut saved = Vec::new();
            while let Some((_, value)) = rx.recv().await {
                saved.push(value);
            }
            assert!(saved
                .iter()
                .any(|value| value.to_string().contains("[REDACTED_CAPABILITY]")));
            assert!(crate::done_so_far(&saved).is_err(), "{provider}: {saved:?}");
        }
    }
}
#[tokio::test]
async fn masked_tool_inputs_stop_handoff_while_masked_prose_remains_usable() {
    for masked_input in [false, true] {
        for provider in ["claude", "codex"] {
            let events = if provider == "claude" {
                vec![
                    json!({"type":"assistant","message":{"content":[{"type":"text","text":"a"},{"type":"tool_use","id":"call-a","name":"send","input":if masked_input { json!({"to":"a"}) } else { json!({}) }}]}}),
                    json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call-a","is_error":false,"content":"ok"}]}}),
                ]
            } else {
                vec![
                    json!({"type":"item.completed","item":{"type":"agent_message","text":"a"}}),
                    json!({"type":"item.started","item":{"type":"command_execution","id":"call-a","command":if masked_input { "send a" } else { "send" }}}),
                    json!({"type":"item.completed","item":{"type":"command_execution","id":"call-a","exit_code":0,"aggregated_output":"ok"}}),
                ]
            };
            let bytes = events
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            let (tx, mut rx) = mpsc::channel(8);
            pump(
                bytes.as_bytes(),
                "output",
                tx,
                provider.into(),
                vec!["a".into()],
                None,
            )
            .await
            .unwrap();
            let mut saved = Vec::new();
            while let Some((_, value)) = rx.recv().await {
                saved.push(value);
            }
            let handoff = crate::done_so_far(&saved);
            if masked_input {
                assert!(handoff.is_err(), "{provider}: {saved:?}");
            } else {
                let handoff = handoff.unwrap().unwrap();
                assert!(handoff.contains("成功"));
                assert!(handoff.contains("[REDACTED_CAPABILITY]"));
            }
        }
    }
}
fn assert_saved_session_and_reply(provider: &str, saved: &[Value], session: &str, reply: &str) {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    crate::init_db(&c).unwrap();
    c.execute(
        "INSERT INTO bots(id,name,provider,project) VALUES('b','b',?1,'/tmp')",
        [provider],
    )
    .unwrap();
    c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t','b','p','stopped','k')", []).unwrap();
    for value in saved {
        crate::event(&c, "t", "output", value.clone()).unwrap();
    }
    assert_eq!(
        crate::native_session(&c, "t")
            .unwrap()
            .map(|(id, _)| id)
            .as_deref(),
        Some(session)
    );
    assert_eq!(
        crate::bot_workbench::last_reply(&c, "t", provider)
            .unwrap()
            .as_deref(),
        Some(reply)
    );
}
#[tokio::test]
async fn short_secrets_preserve_stream_labels_but_not_output_text() {
    for token in ["type", "text", "stream_event"] {
        let events = [
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"msg-abc"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":token}}}),
        ];
        let bytes = events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let (tx, mut rx) = mpsc::channel(8);
        pump(
            bytes.as_bytes(),
            "output",
            tx,
            "claude".into(),
            vec![token.into()],
            None,
        )
        .await
        .unwrap();
        let mut expected = events;
        expected[2]["event"]["delta"]["text"] = json!("[REDACTED_CAPABILITY]");
        for event in expected {
            assert_eq!(rx.recv().await.unwrap().1, event);
        }
        // JSON printed on stderr is content even if it resembles an engine event.
        let (tx, mut rx) = mpsc::channel(8);
        pump(
            bytes.as_bytes(),
            "stderr",
            tx,
            "claude".into(),
            vec![token.into()],
            None,
        )
        .await
        .unwrap();
        while let Some((_, value)) = rx.recv().await {
            assert!(!value.to_string().contains(token));
        }
    }
}
#[tokio::test]
async fn stream_event_lines_keep_only_type_and_event() {
    let session = "f6e1a3c0-162a-4abd-8312-056fabcb1432";
    let frame = json!({"type":"content_block_delta","index":0,
        "delta":{"type":"text_delta","text":"done"}});
    let events = [
        json!({"type":"system","subtype":"init","session_id":session}),
        json!({"type":"stream_event","event":frame,"session_id":session,
            "uuid":"9c1d2e3f-0000-4000-8000-000000000001","parent_tool_use_id":"toolu_1"}),
        json!({"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"done"}]},
            "session_id":session,"parent_tool_use_id":null}),
        json!({"type":"result","subtype":"success","result":"done","session_id":session}),
    ];
    let bytes = events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let (tx, mut rx) = mpsc::channel(8);
    pump(
        bytes.as_bytes(),
        "output",
        tx,
        "claude".into(),
        vec![],
        None,
    )
    .await
    .unwrap();
    let mut saved = Vec::new();
    while let Some((_, value)) = rx.recv().await {
        saved.push(value);
    }
    let mut expected = events.to_vec();
    expected[1] = json!({"type":"stream_event","event":frame});
    assert_eq!(saved, expected);
    assert_saved_session_and_reply("claude", &saved, session, "done");
}
#[tokio::test]
async fn escaped_secrets_are_redacted_from_truncated_command_output() {
    for token in ["dummy\"password", r"dummy\password"] {
        let encoded = serde_json::to_string(token).unwrap();
        let escaped = &encoded[1..encoded.len() - 1];
        let output = json!({
            "type": "item.completed",
            "item": {
                "type": "command_execution",
                "aggregated_output": format!("ordinary-output: {token} {}", "x".repeat(70_000))
            }
        });
        let (tx, mut rx) = mpsc::channel(8);
        pump(
            output.to_string().as_bytes(),
            "output",
            tx,
            "codex".into(),
            vec![token.into()],
            None,
        )
        .await
        .unwrap();
        let value = rx.recv().await.unwrap().1;
        assert_eq!(value["truncated"], true);
        let text = value["text"].as_str().unwrap();
        assert!(!text.contains(escaped));
        assert!(!text.contains(token));
        assert!(text.contains("ordinary-output:"));
        assert!(text.contains("[REDACTED_CAPABILITY]"));
        assert!(text.contains(&"x".repeat(1_000)));
        assert!(rx.recv().await.is_none());
    }
}
#[tokio::test]
async fn escaped_and_plain_secrets_are_redacted_from_invalid_json_output() {
    for token in ["dummy\"password", r"dummy\password"] {
        let encoded = serde_json::to_string(token).unwrap();
        let escaped = &encoded[1..encoded.len() - 1];
        let output = format!("invalid-json escaped={escaped} plain={token} ordinary-output-kept");
        let (tx, mut rx) = mpsc::channel(8);
        pump(
            output.as_bytes(),
            "output",
            tx,
            "codex".into(),
            vec![token.into()],
            None,
        )
        .await
        .unwrap();
        let value = rx.recv().await.unwrap().1;
        let text = value["text"].as_str().unwrap();
        assert!(!text.contains(escaped));
        assert!(!text.contains(token));
        assert_eq!(
            text,
            "invalid-json escaped=[REDACTED_CAPABILITY] plain=[REDACTED_CAPABILITY] ordinary-output-kept"
        );
        assert!(rx.recv().await.is_none());
    }
}
#[test]
fn projects_must_be_existing_directories() {
    let d = tempfile::tempdir().unwrap();
    assert!(allowed_project(d.path().to_str().unwrap()).is_ok());
    assert!(allowed_project(d.path().join("missing").to_str().unwrap()).is_err());
    let file = d.path().join("file");
    std::fs::write(&file, "").unwrap();
    assert!(allowed_project(file.to_str().unwrap()).is_err());
}
async fn retold(provider: &str, lines: &[&str]) -> (StreamSummary, Vec<Value>) {
    let (tx, mut rx) = mpsc::channel(64);
    let bytes = lines.join("\n");
    let summary = pump(
        bytes.as_bytes(),
        "output",
        tx,
        provider.into(),
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    let mut out = Vec::new();
    while let Ok((_, v)) = rx.try_recv() {
        out.push(v);
    }
    (summary, out)
}
fn session(out: &[Value]) -> Option<&str> {
    out.iter()
        .find(|v| v["type"] == "system")
        .and_then(|v| v["session_id"].as_str())
}
#[tokio::test]
async fn antigravity_and_opencode_are_retold_as_claude() {
    // What each CLI printed, run against a local stand-in for its model.
    let (summary, out) = retold("antigravity", &[
        r#"{"event":"init","conversation_id":"11111111-1111-4111-8111-111111111111","init":{"cwd":"/w","tools":["read_file"],"permission_mode":"always-proceed"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"11111111-1111-4111-8111-111111111111","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"11111111-1111-4111-8111-111111111111","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":""}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"11111111-1111-4111-8111-111111111111","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"先看看。\n"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"11111111-1111-4111-8111-111111111111","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/w/hello.txt"}}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"11111111-1111-4111-8111-111111111111","step_index":2,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/w/hello.txt"},"output":"1 lines, 13 bytes"}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"11111111-1111-4111-8111-111111111111","step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":"有 a"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"11111111-1111-4111-8111-111111111111","step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":".txt"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"11111111-1111-4111-8111-111111111111","step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"\n"}}"#,
        r#"{"event":"result","result":{"conversation_id":"11111111-1111-4111-8111-111111111111","status":"SUCCESS","response":"先看看。\n有 a.txt\n","num_turns":1}}"#,
    ])
    .await;
    assert!(summary.terminal_success && !summary.failed);
    assert_eq!(session(&out), Some("11111111-1111-4111-8111-111111111111"));
    let replies: Vec<_> = out
        .iter()
        .filter_map(|v| final_reply("antigravity", v))
        .collect();
    assert_eq!(replies, ["有 a.txt\n"]);
    let tools = out
        .iter()
        .filter(|v| v.pointer("/message/content/0/type") == Some(&json!("tool_use")));
    assert_eq!(tools.count(), 1);
    assert!(!out
        .iter()
        .any(|v| v.pointer("/message/content/0/text") == Some(&json!(""))));
    assert!(out
        .iter()
        .any(|v| v.pointer("/message/content/0/content") == Some(&json!("1 lines, 13 bytes"))));
    let (summary, out) = retold("antigravity", &[
        r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","response":"","error":"authentication failed or timed out","finished_reason":"error"}}"#,
    ])
    .await;
    assert!(summary.failed);
    assert_eq!(
        out.last().unwrap()["result"],
        "authentication failed or timed out"
    );

    let (summary, out) = retold("antigravity", &[
        r#"{"event":"init","conversation_id":"11111111-1111-4111-8111-111111111111"}"#,
        r#"{"event":"step_update","step_update":{"step_index":0,"state":"DONE","step_type":"user_input"}}"#,
        r###"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"## Sample campaign report\nSpend was $1,234"}}"###,
        r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"ServerName":"genmubot","ToolName":"ask_user"},"output":"asked"}}}"#,
        r#"{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"Understood."}}"#,
        r#"{"event":"result","result":{"conversation_id":"11111111-1111-4111-8111-111111111111","status":"SUCCESS","num_turns":1}}"#,
    ])
    .await;
    assert!(summary.terminal_success && !summary.failed);
    let agy_final: Vec<_> = out
        .iter()
        .filter_map(|v| final_reply("antigravity", v))
        .collect();
    assert_eq!(agy_final, ["## Sample campaign report\nSpend was $1,234"]);

    // A refused question asked nothing: what the Bot says instead is its reply.
    let (_, out) = retold("antigravity", &[
        r#"{"event":"init","conversation_id":"11111111-1111-4111-8111-111111111111"}"#,
        r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"Hello."}}"#,
        r#"{"event":"step_update","step_update":{"step_index":2,"state":"ERROR","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"ServerName":"genmubot","ToolName":"ask_user"},"error":{"message":"use words"}}}}"#,
        r#"{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"Open Mailbox first."}}"#,
        r#"{"event":"result","result":{"conversation_id":"11111111-1111-4111-8111-111111111111","status":"SUCCESS","num_turns":1}}"#,
    ])
    .await;
    assert_eq!(
        final_reply("antigravity", out.last().unwrap()).unwrap(),
        "Open Mailbox first."
    );
    let (_, out) = retold("opencode", &[
        r#"{"type":"text","sessionID":"ses_x","part":{"id":"p1","type":"text","text":"Hello."}}"#,
        r#"{"type":"tool_use","sessionID":"ses_x","part":{"type":"tool","tool":"genmubot__ask_user","callID":"c","state":{"status":"error","input":{},"error":"use words"}}}"#,
        r#"{"type":"text","sessionID":"ses_x","part":{"id":"p2","type":"text","text":"Open Mailbox first."}}"#,
        r#"{"type":"step_finish","sessionID":"ses_x","part":{"reason":"stop","tokens":{"input":5,"output":4}}}"#,
    ])
    .await;
    assert_eq!(
        final_reply("opencode", out.last().unwrap()).unwrap(),
        "Open Mailbox first."
    );

    let (summary, out) = retold("opencode", &[
        r#"{"type":"step_start","sessionID":"ses_x","part":{"type":"step-start"}}"#,
        r#"{"type":"tool_use","sessionID":"ses_x","part":{"type":"tool","tool":"read","callID":"call_1","state":{"status":"completed","input":{"path":"a"},"output":"hi"}}}"#,
        r#"{"type":"step_finish","sessionID":"ses_x","part":{"reason":"tool-calls","tokens":{"input":10,"output":2,"reasoning":1,"cache":{"read":50,"write":3}}}}"#,
        r#"{"type":"text","sessionID":"ses_x","part":{"id":"prt_1","type":"text","text":"假开码收到：你好"}}"#,
        r#"{"type":"step_finish","sessionID":"ses_x","part":{"reason":"stop","tokens":{"input":5,"output":4}}}"#,
    ])
    .await;
    assert!(summary.terminal_success && !summary.failed);
    assert_eq!(session(&out), Some("ses_x"));
    assert_eq!(
        final_reply("opencode", out.last().unwrap()).unwrap(),
        "假开码收到：你好"
    );
    assert_eq!(
        out.last().unwrap()["usage"],
        json!({"input_tokens":15,"cache_read_input_tokens":50,"cache_creation_input_tokens":3,
            "output_tokens":7,"context_tokens":5})
    );

    let (summary, out) = retold("opencode", &[
        r#"{"type":"error","sessionID":"ses_x","error":{"name":"UnknownError","data":{"message":"Unexpected server error."}}}"#,
    ])
    .await;
    assert!(summary.failed);
    assert_eq!(out.last().unwrap()["result"], "Unexpected server error.");
    // Cut off before it stopped by itself: not a success.
    let (summary, _) = retold(
        "opencode",
        &[r#"{"type":"step_finish","sessionID":"ses_x","part":{"reason":"tool-calls"}}"#],
    )
    .await;
    assert!(!summary.terminal_success);
}

#[tokio::test]
async fn opencode_v2_pairs_a_tool_result_with_its_call() {
    let (_, out) = retold(
        "opencode",
        &[r#"{"type":"tool_use","sessionID":"ses_example","part":{"partID":"prt_1","id":"call_1","tool":"genmubot_connector_list","state":{"status":"completed","input":{},"output":"fixture"}}}"#],
    )
    .await;
    assert!(out
        .iter()
        .any(|event| event.pointer("/message/content/0/id") == Some(&json!("call_1"))));
    assert!(out
        .iter()
        .any(|event| event.pointer("/message/content/0/tool_use_id") == Some(&json!("call_1"))));
}

#[test]
fn antigravity_runs_at_every_tier_inside_an_outer_wall() {
    // The wall is Seatbelt or the team sandbox (`local_vault::boundary`), not agy's own.
    for access in TIERS {
        let (_, args) = adapter("antigravity", "hello", None, access).unwrap();
        assert!(args.contains(&"--dangerously-skip-permissions".into()));
    }
}
#[test]
fn antigravity_and_opencode_take_the_prompt_their_own_way() {
    let (_, args) = adapter("antigravity", "-x", Some("abc-1"), Access::Full).unwrap();
    assert_eq!(args.last().unwrap(), "--prompt=-x");
    assert!(has_pair(&args, "--conversation", "abc-1"));
    assert!(args.contains(&"--dangerously-skip-permissions".into()));
    assert!(!args.contains(&"--sandbox".into()));
    let (_, args) = adapter("opencode", "-x", Some("ses_1"), Access::ReadOnly).unwrap();
    assert!(has_pair(&args, "--session", "ses_1"));
    #[cfg(not(windows))]
    assert_eq!(args[args.len() - 2..], ["--", "-x"]);
    #[cfg(windows)]
    {
        assert!(!args.iter().any(|arg| arg == "-x"));
        let mut args = args;
        choice_args("opencode", &ModelChoice::default(), &mut args);
        assert!(has_pair(
            &args,
            "--model",
            crate::providers::WINDOWS_OPENCODE_MODEL
        ));
    }
    let config = opencode_config(Access::ReadOnly, None, None);
    assert_eq!(config["permission"]["bash"], "deny");
    assert_eq!(config["permission"]["edit"], "deny");
    let tools = Some((
        "/g".into(),
        ["mcp-proxy".into(), "--lease".into(), "/l".into()],
    ));
    let config = opencode_config(
        Access::Workspace,
        tools,
        Some(("google", Path::new("/l.key"))),
    );
    assert_eq!(config["permission"]["external_directory"], "deny");
    assert_eq!(
        config["provider"]["google"]["options"]["apiKey"],
        "{file:/l.key}"
    );
    assert_eq!(
        config["mcp"]["genmubot"]["command"],
        json!(["/g", "mcp-proxy", "--lease", "/l"])
    );
}

#[test]
fn opencode_team_runs_use_only_managed_tools_and_model() {
    let config = team_opencode_config(
        Access::ReadOnly,
        &Walls::default(),
        (
            "/g".into(),
            ["mcp-proxy".into(), "--lease".into(), "/l".into()],
        ),
        Path::new("/in/lease.key"),
    );
    assert_eq!(
        config["mcp"]["servers"]["genmubot"]["command"],
        json!(["/g", "mcp-proxy", "--lease", "/l"])
    );
    assert_eq!(config["mcp"]["servers"]["genmubot"]["protocol"], "legacy");
    assert_eq!(
        config["providers"]["opencode"]["settings"]["apiKey"],
        "{file:/in/lease.key}"
    );
    let policies = config["policies"].as_array().unwrap();
    for (action, resource) in [
        ("mcp.use", "*"),
        ("plugin.use", "*"),
        ("tool.use", "shell:*"),
        ("tool.use", "webfetch:*"),
        ("tool.use", "edit:*"),
        ("provider.use", "*"),
    ] {
        assert!(policies.contains(&json!({"action":action,"resource":resource,"effect":"deny"})));
    }
    let choice = ModelChoice {
        model: Some("opencode/claude-sonnet-5-5".into()),
        effort: Some("high".into()),
        ..ModelChoice::default()
    };
    let mut args = vec!["--".into(), "prompt".into()];
    team_opencode_args(&choice, &mut args).unwrap();
    assert!(args.contains(&"--standalone".into()));
    assert!(has_pair(
        &args,
        "--model",
        "opencode/claude-sonnet-5-5#high"
    ));
    assert_eq!(args[args.len() - 2..], ["--", "prompt"]);
    let mut wrong_provider = choice;
    wrong_provider.model = Some("anthropic/claude-sonnet-5-5".into());
    assert!(team_opencode_args(&wrong_provider, &mut args).is_err());
}
#[tokio::test]
async fn output_decodes_json_and_bounds_long_lines() {
    let (tx, mut rx) = mpsc::channel(8);
    let mut bytes = b"{\"type\":\"hello\"}\n".to_vec();
    bytes.extend(vec![b'x'; MAX_SAVED_LINE + 20]);
    bytes.push(b'\n');
    pump(
        bytes.as_slice(),
        "output",
        tx,
        "codex".into(),
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(rx.recv().await.unwrap().1["type"], "hello");
    let line = rx.recv().await.unwrap().1;
    assert_eq!(line["truncated"], true);
    assert_eq!(line["text"].as_str().unwrap().len(), MAX_SAVED_LINE);
}
#[tokio::test]
async fn a_long_reply_survives_every_limit() {
    let reply = "字".repeat(40_000);
    let mut bytes = br#"{"type":"stream_event"}"#.to_vec();
    bytes.push(b'\n');
    bytes = bytes.repeat(MAX_EVENTS + 1);
    let tools = format!("{}\n", json!({"type":"assistant"})).repeat(MAX_EVENTS);
    bytes.extend(tools.as_bytes());
    // No newline after the last line, as when a process is cut short.
    bytes.extend(
        json!({"type":"result","subtype":"success","result":reply})
            .to_string()
            .as_bytes(),
    );
    let (tx, mut rx) = mpsc::channel(MAX_EVENTS * 3);
    let summary = pump(
        bytes.as_slice(),
        "output",
        tx,
        "claude".into(),
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    assert!(summary.terminal_success && !summary.failed);
    let (mut assistant, mut last) = (0, Value::Null);
    while let Some((_, value)) = rx.recv().await {
        assistant += (value["type"] == "assistant") as usize;
        last = value;
    }
    assert_eq!(
        assistant, MAX_EVENTS,
        "deltas used up the transcript's room"
    );
    assert_eq!(last["result"], reply);
}
#[test]
fn a_prompt_that_looks_like_an_option_stays_a_prompt() {
    let mut args: Vec<String> = ["-p", "--", "--settings"].map(String::from).into();
    join_settings(&mut args, "fastMode", json!(true));
    assert_eq!(args[0], "--settings");
    assert_eq!(args.last().unwrap(), "--settings");
}
#[test]
fn a_spent_plan_is_told_apart_from_other_failures() {
    let spent = |provider: &str, v: Value| {
        let mut s = StreamSummary::default();
        s.observe(provider, &v);
        s.limited
    };
    assert!(spent(
        "claude",
        json!({"type":"result","subtype":"success","is_error":true,"result":"Claude AI usage limit reached|1762300000"})
    ));
    assert!(spent(
        "claude",
        json!({"type":"assistant","error":"rate_limit","message":{"content":[{"type":"text","text":"You've hit your limit · resets 3pm"}]}})
    ));
    assert!(spent(
        "codex",
        json!({"type":"turn.failed","error":{"message":"You've hit your usage limit. Upgrade to Pro"}})
    ));
    assert!(!spent(
        "claude",
        json!({"type":"result","subtype":"error_during_execution","is_error":true,"result":"boom"})
    ));
    // A tool saying so is not the engine saying so.
    assert!(!spent(
        "claude",
        json!({"type":"user","message":{"content":[{"type":"tool_result","content":"Tool call limit reached for this run","is_error":true}]}})
    ));
    assert!(!spent(
        "claude",
        json!({"type":"result","subtype":"success","result":"the usage limit is 5"})
    ));
    // A full context window is not a spent plan: print mode says the prompt is too long, the
    // interactive screen that the context limit is reached.
    assert!(!spent(
        "claude",
        json!({"type":"assistant","error":"invalid_request","message":{"content":[{"type":"text","text":"Prompt is too long"}]}})
    ));
    assert!(!spent(
        "claude",
        json!({"type":"result","subtype":"success","is_error":true,"result":"Context limit reached · /compact or /clear to continue"})
    ));
}
proptest::proptest! {
    #[test]
    fn a_full_context_neither_makes_nor_hides_a_spent_plan(
        notice in proptest::sample::select(vec![
            "Context limit reached · /compact or /clear to continue",
            "Context limit reached · send another message or /compact",
        ]),
        said in "(rate_limit|usage limit|quota|prompt is too long|[a-z ]{0,12}){0,3}",
        error in proptest::sample::select(vec!["invalid_request", "unknown"]),
    ) {
        let spent = |text: &str| {
            let mut s = StreamSummary::default();
            s.observe(
                "claude",
                &json!({"type":"assistant","error":error,"detail":said,"message":{"content":[{"type":"text","text":text}]}}),
            );
            s.limited
        };
        proptest::prop_assert_eq!(spent(notice), spent(""));
    }
}

#[tokio::test]
async fn cli_login_tracks_only_the_executing_profile_and_final_outcome() {
    let app = crate::solo_app();
    let other = crate::solo_app();
    let finish = |auth, provider, event: Value, stop: bool| {
        let mut stdout = StreamSummary::default();
        stdout.observe(provider, &event);
        finish_streams(
            tokio::spawn(async move { Ok(stdout) }),
            tokio::spawn(async { Ok(StreamSummary::default()) }),
            if stop { Err(STOPPED.into()) } else { Ok(()) },
            auth,
        )
    };
    for (id, event) in [
        (
            "claude",
            json!({"type":"result","is_error":true,"result":"Not logged in · Please run /login"}),
        ),
        (
            "codex",
            json!({"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized: Missing bearer"}}),
        ),
        (
            "antigravity",
            json!({"type":"result","is_error":true,"result":"authentication failed or timed out"}),
        ),
    ] {
        let auth = || TurnAuth::cli(&app, id);
        assert!(finish(auth(), id, event.clone(), true).await.is_err());
        assert!(!app.probes.login_unconfirmed(id));
        assert_eq!(
            finish(auth(), id, event.clone(), false).await.unwrap_err(),
            NOT_SIGNED_IN
        );
        assert!(app.probes.login_unconfirmed(id));
        assert!(!other.probes.login_unconfirmed(id));
        assert!(!app.probes.login_unconfirmed("cursor"));
        let success = json!({"type":"result","subtype":"success","result":"Not logged in"});
        assert!(finish(auth(), id, success, false).await.is_ok());
        assert!(!app.probes.login_unconfirmed(id));
        let old = auth();
        app.probes.forget_cli(id);
        assert!(finish(old, id, event, false).await.is_err());
        assert!(!app.probes.login_unconfirmed(id));
    }
    for reason in [
        "API Error: 403 Not logged in",
        "rate limit",
        "connection timed out",
    ] {
        let event = json!({"type":"result","is_error":true,"result":reason});
        assert_ne!(
            finish(TurnAuth::cli(&app, "claude"), "claude", event, false)
                .await
                .unwrap_err(),
            NOT_SIGNED_IN
        );
        assert!(!app.probes.login_unconfirmed("claude"));
    }
}

/// A vendor that turns the key away ends the run saying so, where the CLI's own sign-in keeps
/// its ordinary failure; a spent plan still counts as spent.
#[cfg(unix)]
#[tokio::test]
async fn a_key_the_vendor_refuses_is_told_apart_from_other_failures() {
    let refused = |provider: &str, v: Value| {
        let mut s = StreamSummary::default();
        s.observe(provider, &v);
        s.refused
    };
    assert!(refused(
        "claude",
        json!({"type":"result","subtype":"success","is_error":true,"result":"API Error: 401 {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\"}}"})
    ));
    assert!(refused(
        "codex",
        json!({"type":"error","message":"unexpected status 401 Unauthorized: invalid_api_key"})
    ));
    // Generic 403 permission/model errors stay per-request hints and never mark the whole key rejected.
    assert!(!refused(
        "claude",
        json!({"type":"result","subtype":"success","is_error":true,"result":"API Error: 403 {\"type\":\"error\",\"error\":{\"type\":\"permission_error\",\"message\":\"Your API key does not have permission to use the specified resource.\"}}"})
    ));
    assert!(!refused(
        "codex",
        json!({"type":"error","message":"unexpected status 403 Forbidden: model not allowed"})
    ));
    assert!(!refused(
        "codex",
        json!({"type":"turn.failed","error":{"message":"unexpected status 500 Internal Server Error"}})
    ));
    // A tool's own 401 is not the vendor's, nor is a reply that mentions one.
    assert!(!refused(
        "claude",
        json!({"type":"user","message":{"content":[{"type":"tool_result","content":"HTTP 401 Unauthorized","is_error":true}]}})
    ));
    assert!(!refused(
        "claude",
        json!({"type":"result","subtype":"success","result":"the site answered 401 Unauthorized"})
    ));
    let ended = |vendor: bool, line: &'static str| async move {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", r#"echo "$1"; exit 1"#, "synthetic-codex", line])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().unwrap();
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let (_stop_tx, mut stop) = watch::channel(false);
        watch_child(
            &mut child,
            None,
            "codex",
            if vendor {
                TurnAuth::Vendor
            } else {
                TurnAuth::Untracked
            },
            Vec::new(),
            None,
            tx,
            &mut stop,
            std::future::pending(),
            || {},
        )
        .await
        .unwrap_err()
    };
    let turned_away =
        r#"{"type":"error","message":"unexpected status 401 Unauthorized: key-fixture"}"#;
    assert_eq!(ended(true, turned_away).await, KEY_REFUSED);
    let status_only = r#"{"type":"error","message":"HTTP 401"}"#;
    assert_eq!(ended(true, status_only).await, KEY_REFUSED);
    assert!(ended(false, turned_away).await.starts_with("CLI exited"));
    let forbidden =
        r#"{"type":"error","message":"unexpected status 403 Forbidden: model not allowed"}"#;
    assert_eq!(
        ended(true, forbidden).await,
        crate::turn_failure::MODEL_ACCESS_DENIED
    );
    let forbidden_key = r#"{"type":"error","message":"HTTP 403: this API key has no permission to use that model"}"#;
    assert_eq!(
        ended(true, forbidden_key).await,
        crate::turn_failure::MODEL_ACCESS_DENIED
    );
    for event in [
        r#"{"type":"error","message":"API Error: 400 invalid_model"}"#,
        r#"{"type":"error","message":"API Error: 404 model_not_found"}"#,
        r#"{"type":"error","message":"model not found"}"#,
    ] {
        assert_eq!(ended(true, event).await, crate::turn_failure::MODEL_GONE);
    }
    let bad_request = r#"{"type":"error","message":"API Error: 400 invalid_request_error"}"#;
    assert!(ended(true, bad_request).await.starts_with("CLI exited"));
    let parameter = r#"{"type":"error","message":"HTTP 400: invalid_model_parameter"}"#;
    assert!(ended(true, parameter).await.starts_with("CLI exited"));

    let spent =
        r#"{"type":"error","message":"unexpected status 401 Unauthorized: quota exceeded"}"#;
    assert_eq!(ended(true, spent).await, LIMITED);
    let broken = r#"{"type":"error","message":"stream disconnected"}"#;
    assert!(ended(true, broken).await.starts_with("CLI exited"));
}

#[test]
fn isolated_read_only_turns_mount_only_the_authorized_shared_project() {
    let shared = Path::new("/space/Projects");
    let work = Path::new("/space/conversation/work");
    let mut walls = Walls {
        shared: Some(shared.to_owned()),
        work: Some(work.to_owned()),
        ..Walls::default()
    };
    assert_eq!(walls.sandbox_shares(false, true), [shared]);
    assert!(walls.sandbox_shares(false, false).is_empty());
    assert_eq!(walls.sandbox_shares(true, true), [shared, work]);
    walls.shared = None;
    assert!(walls.sandbox_shares(false, true).is_empty());
}

#[test]
fn the_shared_projects_folder_is_writable_below_full_and_not_when_read_only() {
    let a = crate::solo_app();
    let walls = Walls {
        shared: Some(PathBuf::from("/space/Projects")),
        ..Walls::default()
    };
    let codex = codex_profile(Access::Workspace, &walls).join(" ");
    assert!(codex.contains(r#""/space/Projects"="write""#));
    assert!(!codex_profile(Access::ReadOnly, &walls)
        .join(" ")
        .contains("Projects"));
    let claude = claude_settings(&a, Access::Workspace, &walls);
    assert_eq!(
        claude["permissions"]["additionalDirectories"],
        json!(["/space/Projects"])
    );
    assert_eq!(
        claude["sandbox"]["filesystem"]["allowWrite"],
        json!(["/space/Projects"])
    );
    let read_only = claude_settings(&a, Access::ReadOnly, &walls);
    assert!(read_only["permissions"]["additionalDirectories"].is_null());
    // Read-only still reads it, as read-only Codex does.
    assert_eq!(
        read_only["permissions"]["allow"],
        json!(["Read(//space/Projects/**)"])
    );
}

/// A team sandbox runs as the member's UID in the service's group: it must read what was made.
#[cfg(unix)]
#[test]
fn antigravity_mcp_files_are_group_readable_only_in_a_sandbox() {
    use std::os::unix::fs::PermissionsExt;
    for (sandboxed, dir_mode, file_mode) in [(true, 0o750, 0o640), (false, 0o700, 0o600)] {
        let disk = tempfile::tempdir().unwrap();
        let project = disk.path().join("bot");
        std::fs::create_dir(&project).unwrap();
        let _config = antigravity_mcp_config(
            &project,
            Path::new("/opt/genmubot"),
            &disk.path().join("lease.json"),
            sandboxed,
        )
        .unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = project.join(".agents/plugins/genmubot");
        for file in ["plugin.json", "mcp_config.json"] {
            assert_eq!(mode(&dir.join(file)), file_mode, "{file}, {sandboxed}");
        }
        if sandboxed {
            for dir in [
                project.join(".agents"),
                project.join(".agents/plugins"),
                dir,
            ] {
                assert_eq!(mode(&dir), dir_mode, "{}", dir.display());
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn antigravity_cleanup_stays_in_the_directory_opened_before_a_swap() {
    let disk = tempfile::tempdir().unwrap();
    let project = disk.path().join("bot");
    std::fs::create_dir(&project).unwrap();
    let outside = disk.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    crate::attachments::workspace_files::with_shared_fs(|| {
        let plugin = antigravity_mcp_config(
            &project,
            Path::new("/opt/genmubot"),
            &disk.path().join("lease.json"),
            false,
        )
        .unwrap();
        let dir = project.join(".agents/plugins/genmubot");
        let old = dir.with_file_name("original");
        let filename = "mcp_config.json";
        std::fs::copy(dir.join(filename), outside.join(filename)).unwrap();
        std::fs::rename(&dir, &old).unwrap();
        std::os::unix::fs::symlink(&outside, &dir).unwrap();
        drop(plugin);
        assert!(outside.join(filename).exists());
        assert!(!old.join(filename).exists());
    });
}

#[test]
fn cli_mcp_tool_timeouts_match_645_second_command_budget() {
    assert_eq!(MCP_TOOL_TIMEOUT.as_secs(), 645);
    let exe = Path::new("/opt/genmubot");
    let lease = Path::new("/tmp/lease.json");
    let codex = mcp_args("codex", exe, lease).unwrap();
    assert!(codex.contains(&"mcp_servers.genmubot.tool_timeout_sec=645".to_owned()));

    let opencode = team_opencode_config(
        Access::ReadOnly,
        &Walls::default(),
        (
            "/opt/genmubot".into(),
            [
                "mcp-proxy".into(),
                "--lease".into(),
                "/tmp/lease.json".into(),
            ],
        ),
        Path::new("/tmp/lease.key"),
    );
    assert_eq!(opencode["mcp"]["servers"]["genmubot"]["timeout"], 645_000);

    #[cfg(unix)]
    {
        let disk = tempfile::tempdir().unwrap();
        let project = disk.path().join("bot");
        let leases = disk.path().join("leases");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&leases).unwrap();
        // Simulate recovering a pre-upgrade crashed config that had timeoutSeconds=120.
        let plugin_dir = project.join(".agents/plugins/genmubot");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(plugin_dir.join("plugin.json"), r#"{"name":"genmubot"}"#).unwrap();
        std::fs::write(
            plugin_dir.join("mcp_config.json"),
            json!({"mcpServers":{"genmubot":{
                "command": exe,
                "args": ["mcp-proxy", "--lease", leases.join("old.json")],
                "timeoutSeconds": 120
            }}})
            .to_string(),
        )
        .unwrap();
        let next_lease = leases.join("new.json");
        let cfg = antigravity_mcp_config(&project, exe, &next_lease, false).unwrap();
        let written: Value =
            serde_json::from_slice(&std::fs::read(plugin_dir.join("mcp_config.json")).unwrap())
                .unwrap();
        assert_eq!(written["mcpServers"]["genmubot"]["timeoutSeconds"], 645);
        drop(cfg);
    }
}

/// A launch of `provider` in a fixture account whose home is `home`; nothing is spawned.
pub(crate) fn account_launch<'a>(
    a: &'a crate::App,
    choice: &'a ModelChoice,
    provider: &'a str,
    vendor: Option<&'a Vendor>,
    run: Option<&'a str>,
) -> Launch<'a> {
    Launch {
        app: a,
        bot_id: None,
        run,
        provider,
        project: ".",
        prompt: "",
        connector_directory: None,
        resume_id: None,
        access: Access::Full,
        choice,
        vendor,
        lease: None,
        redact: Vec::new(),
        vault_keys: Default::default(),
        managed_project: None,
        review: false,
        plan_mode: false,
        compact_mode: false,
        scoped_desktop_profile: None,
        team_desktop: false,
        keep_awake: false,
        workspaces: Path::new("."),
        data: Path::new("."),
        origins: &[],
        profile: &a.profile,
    }
}

#[test]
fn a_teams_turn_without_a_sandbox_is_refused() {
    use crate::hooks;
    struct Team;
    impl hooks::PolicyHooks for Team {}
    impl hooks::ServerHooks for Team {
        fn policy(&self) -> &dyn hooks::PolicyHooks {
            self
        }
    }

    let mut a = crate::solo_app();
    let program = Path::new("claude");
    assert_eq!(unsandboxed(&a, program).unwrap().get_program(), "claude");
    a.hooks = std::sync::Arc::new(Team);
    a.team_user = Some("member".into());
    let error = unsandboxed(&a, program).unwrap_err();
    assert_eq!(error.to_string(), "A team's turns run in sandboxes");
}

#[cfg(target_os = "macos")]
#[test]
fn machine_launch_scope_and_state_directories_match_the_selected_cli_home() {
    let mut a = crate::solo_app();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("account");
    a.profile = std::sync::Arc::new(crate::service::Profile {
        home: tmp.path().join("app"),
        codex: home.join(".codex"),
        claude: home.join(".claude"),
        history: Some(home.clone()),
    });
    let profile = a.profile.computer_cli();
    let choice = ModelChoice::default();
    for provider in [
        "codex",
        "claude",
        "antigravity",
        "opencode",
        "cursor",
        "gemini",
        "unknown",
    ] {
        for access in TIERS {
            let mut launch = account_launch(&a, &choice, provider, None, None);
            launch.access = access;
            launch.scoped_desktop_profile = Some(ScopedDesktopProfile::Machine {
                profile: &profile,
                codex_auth_store: (provider == "codex").then_some("file"),
            });
            assert!(check_scope(&launch, false).is_err());
            launch.team_desktop = true;
            assert_eq!(
                check_scope(&launch, false).is_ok(),
                matches!(provider, "codex" | "claude" | "antigravity"),
                "{provider} {access:?}"
            );
            if provider != "antigravity" || access == Access::Full {
                continue;
            }
            let walls = Walls::default();
            let boundary = local_vault::boundary(true, provider, access, false).unwrap();
            assert_eq!(boundary, Some(local_vault::Boundary::Seatbelt));
            let writes = os_sandbox_writes(
                &launch,
                provider,
                boundary,
                tmp.path(),
                &walls,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            assert_eq!(writes.write_project, access == Access::Workspace);
            assert_eq!(
                writes.state_dirs,
                [
                    home.join(".gemini/antigravity-cli"),
                    home.join("Library/Caches")
                ]
            );
            let conv_id = "22222222-2222-4222-8222-222222222222";
            launch.resume_id = Some(conv_id);
            assert!(!Route::Cli.can_resume(&launch, false));
            let brain_dir = home.join(".gemini/antigravity-cli/brain").join(conv_id);
            std::fs::create_dir_all(&brain_dir).unwrap();
            assert!(Route::Cli.can_resume(&launch, false));
            std::fs::remove_dir_all(&brain_dir).unwrap();
            launch.resume_id = None;
        }
    }
}

#[cfg(not(windows))]
#[test]
fn every_account_runs_the_computers_own_cli_and_sign_in() {
    use std::ffi::OsStr;
    let account = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    // The desktop backend: its own home, told the account's beside it.
    let mut a = crate::solo_app();
    a.profile = std::sync::Arc::new(crate::service::Profile {
        home: profile.path().into(),
        codex: account.path().join(".codex"),
        claude: account.path().join(".claude"),
        history: Some(account.path().into()),
    });
    let choice = ModelChoice::default();
    let vendor = Vendor {
        protocols: Vec::new(),
        company: false,
        id: "fixture-vendor".into(),
        name: "Fixture".into(),
        base_url: "http://127.0.0.1:12345".into(),
        key: "synthetic-vendor-key".into(),
        version: 0,
    };
    let account_home = Some(Some(account.path().as_os_str()));
    for (provider, vendor, run, home) in [
        ("claude", None, None, account_home),
        ("codex", None, None, account_home),
        ("claude", Some(&vendor), None, account_home),
        // A team's sandbox has a home of its own.
        ("claude", None, Some("fixture-run"), None),
    ] {
        let launch = account_launch(&a, &choice, provider, vendor, run);
        let mut command = Command::new("unused-fixture-command");
        computer_cli(&mut command, &launch);
        let env = |name: &str| {
            command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == OsStr::new(name))
                .map(|(_, value)| value)
        };
        let case = format!("{provider} {:?} {run:?}", vendor.is_some());
        assert_eq!(env("HOME"), home, "{case}");
        // The default folders in that home are named by nobody, as in a terminal.
        assert_eq!(env("CLAUDE_CONFIG_DIR"), None, "{case}");
        assert_eq!(env("CODEX_HOME"), None, "{case}");
    }
    // Only the owner's own Bots take the terminal's settings and MCP servers.
    let mut args: Vec<String> = [
        "-p",
        "--setting-sources",
        "project",
        "--strict-mcp-config",
        "x",
    ]
    .map(str::to_owned)
    .into();
    terminal_claude_args(&mut args);
    assert_eq!(args, ["-p", "x"]);
    let own = account_launch(&a, &choice, "claude", None, None);
    assert!(owners_own(&own));
    assert!(!owners_own(&Launch {
        review: true,
        ..own.clone()
    }));
    assert!(!owners_own(&account_launch(
        &a,
        &choice,
        "claude",
        Some(&vendor),
        None
    )));
}

#[test]
fn a_relay_gets_its_own_model_for_every_model_claude_code_may_ask_for_on_its_own() {
    use std::ffi::OsStr;
    let a = crate::solo_app();
    let choice = ModelChoice {
        model: Some("relay-opus".into()),
        ..ModelChoice::default()
    };
    let vendor = Vendor {
        protocols: Vec::new(),
        company: false,
        id: "relay".into(),
        name: "Relay".into(),
        base_url: "https://relay.example/v1".into(),
        key: "synthetic-vendor-key".into(),
        version: 0,
    };
    let launch = Launch {
        app: &a,
        bot_id: None,
        run: None,
        provider: "claude",
        project: ".",
        prompt: "",
        connector_directory: None,
        resume_id: None,
        access: Access::Full,
        choice: &choice,
        vendor: Some(&vendor),
        lease: None,
        redact: Vec::new(),
        vault_keys: Default::default(),
        managed_project: None,
        review: false,
        plan_mode: false,
        compact_mode: false,
        scoped_desktop_profile: None,
        team_desktop: false,
        keep_awake: false,
        workspaces: Path::new("."),
        data: Path::new("."),
        origins: &[],
        profile: &a.profile,
    };
    let mut command = Command::new("unused-fixture-command");
    claude_vendor_environment(&mut command, &launch, None);
    let env: std::collections::HashMap<_, _> = command.as_std().get_envs().collect();
    // Claude Code 2.1.332 picks these by itself: side jobs, subagents, workflows and, with a base
    // URL it takes for Anthropic's own, the Fable family. A relay knows none of Anthropic's names.
    for slot in [
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_DEFAULT_FABLE_MODEL",
        "ANTHROPIC_SMALL_FAST_MODEL",
        "CLAUDE_CODE_SUBAGENT_MODEL",
        "CLAUDE_CODE_WORKFLOW_SUBAGENT_MODEL",
    ] {
        assert_eq!(
            env.get(OsStr::new(slot)).copied().flatten(),
            Some(OsStr::new("relay-opus")),
            "{slot}"
        );
    }
    // With its key, each vendor runs in a profile of its own: usage tells them apart by it.
    let key = VendorKey(PathBuf::from("/data/leases/lease.key"));
    let mut command = Command::new("unused-fixture-command");
    command
        .env("ANTHROPIC_CUSTOM_HEADERS", "old-connection")
        .env("CLAUDE_CODE_OAUTH_TOKEN", "other-account")
        .env("CLAUDE_CODE_USE_VERTEX", "1");
    claude_vendor_environment(&mut command, &launch, Some(&key));
    for name in [
        "ANTHROPIC_CUSTOM_HEADERS",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_VERTEX",
    ] {
        assert!(
            command
                .as_std()
                .get_envs()
                .any(|(key, value)| key == name && value.is_none()),
            "{name}"
        );
    }
    let profile = command
        .as_std()
        .get_envs()
        .find(|(name, _)| *name == OsStr::new("CLAUDE_CONFIG_DIR"))
        .and_then(|(_, value)| value);
    assert_eq!(profile, Some(OsStr::new("/data/vendor-claude/relay")));
}

#[test]
fn a_team_bot_reads_the_files_sent_in_its_conversation_and_only_reads_them() {
    let a = crate::solo_app();
    // The real directory: with vault secrets the sandbox gives the CLI another HOME.
    let attachments = PathBuf::from("/h/thread-t/.genmubot/attachments");
    for offline in [false, true] {
        let walls = Walls {
            offline,
            attachments: Some(attachments.clone()),
            ..Walls::default()
        };
        for access in [Access::ReadOnly, Access::Workspace] {
            let allow = claude_settings(&a, access, &walls)["permissions"]["allow"].clone();
            assert!(
                allow
                    .as_array()
                    .unwrap()
                    .contains(&json!("Read(//h/thread-t/.genmubot/attachments/**)")),
                "{allow}"
            );
            assert!(!allow.to_string().contains("Edit("), "{allow}");
            assert!(!allow.to_string().contains('~'), "{allow}");
        }
    }
    // Without a conversation's files, nothing is added.
    for access in [Access::ReadOnly, Access::Workspace] {
        let allow = claude_settings(&a, access, &Walls::default())["permissions"]["allow"].clone();
        assert!(!allow.to_string().contains("attachments"));
    }
    // The main page's own rules are kept.
    let walls = Walls {
        attachments: Some(attachments),
        ..Walls::default()
    };
    assert!(
        claude_settings(&a, Access::Workspace, &walls)["permissions"]["allow"]
            .as_array()
            .unwrap()
            .contains(&json!("WebFetch(domain:*)"))
    );
}

#[test]
fn a_team_turn_is_told_about_the_work_folder_it_can_write() {
    let a = crate::solo_app();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("thread-t");
    let prompt = "Make a preview.";
    let (work, writable_prompt) = prepare_team_work(Some(&home), Access::Workspace, true, prompt);
    let path = home.join(crate::attachments::WORK);
    assert_eq!(work.as_deref(), Some(path.as_path()));
    assert!(path.is_dir());
    assert!(writable_prompt.contains(path.to_str().unwrap()));
    assert!(writable_prompt.ends_with(prompt));
    let walls = Walls {
        work,
        ..Walls::default()
    };
    let claude = claude_settings(&a, Access::Workspace, &walls);
    assert_eq!(
        claude["permissions"]["additionalDirectories"],
        json!([path])
    );
    assert_eq!(claude["sandbox"]["filesystem"]["allowWrite"], json!([path]));
    assert!(codex_profile(Access::Workspace, &walls)
        .iter()
        .any(|arg| arg.contains(&format!(r#"{}="write""#, json!(path)))));

    // A read-only turn may already have a work folder from an earlier Workspace turn.
    let (work, read_only_prompt) = prepare_team_work(Some(&home), Access::ReadOnly, true, prompt);
    assert!(work.is_none());
    assert_eq!(read_only_prompt, prompt);

    // A desktop run has no team sandbox home.
    let (work, desktop_prompt) = prepare_team_work(None, Access::Workspace, true, prompt);
    assert!(work.is_none());
    assert_eq!(desktop_prompt, prompt);

    let unavailable_home = dir.path().join("unavailable");
    std::fs::write(&unavailable_home, b"file").unwrap();
    let (work, unavailable_prompt) =
        prepare_team_work(Some(&unavailable_home), Access::Workspace, true, prompt);
    assert!(work.is_none());
    assert_eq!(unavailable_prompt, prompt);
}
#[test]
fn a_workspace_step_asks_on_a_card_and_a_wall_never_does() {
    assert!(asks_permission(Access::Workspace, false));
    for (access, review) in [
        (Access::ReadOnly, false),
        (Access::Full, false),
        (Access::Workspace, true),
    ] {
        assert!(!asks_permission(access, review));
    }
    let a = crate::solo_app();
    for exits in [false, true] {
        let walls = Walls {
            paths: vec![PathBuf::from("/data/credentials.json")],
            exits,
            ..Walls::default()
        };
        let settings = claude_settings(&a, Access::Workspace, &walls);
        assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], exits);
        let deny = settings["permissions"]["deny"].as_array().unwrap();
        for tool in ["Read", "Edit"] {
            assert!(deny.contains(&json!(format!("{tool}(//data/credentials.json)"))));
        }
        let (_, mut claude) = adapter("claude", "hi", None, Access::Workspace).unwrap();
        ask_args("claude", exits, &mut claude);
        assert!(has_pair(
            &claude,
            "--permission-prompt-tool",
            "mcp__genmubot__permission_prompt"
        ));
        // Codex asks only where what it asks about may leave the sandbox.
        let (_, mut codex) = adapter("codex", "hi", None, Access::Workspace).unwrap();
        ask_args("codex", exits, &mut codex);
        let policy = if exits { "on-request" } else { "never" };
        assert!(has_pair(
            &codex,
            "-c",
            &format!("approval_policy=\"{policy}\"")
        ));
    }
}

#[test]
fn permission_prompt_flag_requires_both_asking_tier_and_lease_tool() {
    let providers = [
        "claude",
        "codex",
        "opencode",
        "cursor",
        "antigravity",
        "gemini",
    ];
    let accesses = [Access::ReadOnly, Access::Workspace, Access::Full];
    for provider in providers {
        for access in accesses {
            for plan_mode in [false, true] {
                for review in [false, true] {
                    for has_lease in [false, true] {
                        for lease_has_permission_prompt in [false, true] {
                            let effective = effective_access(access, plan_mode);
                            let asks = asks_permission_with_lease(
                                effective,
                                review,
                                has_lease,
                                lease_has_permission_prompt,
                            );
                            let expected_asks = effective == Access::Workspace
                                && !review
                                && has_lease
                                && lease_has_permission_prompt;
                            assert_eq!(
                                asks, expected_asks,
                                "provider={provider} access={access:?} plan_mode={plan_mode} review={review} has_lease={has_lease} lease_tool={lease_has_permission_prompt}"
                            );
                            let (_, mut args) =
                                adapter_with_plan(provider, "hi", None, access, plan_mode).unwrap();
                            if asks {
                                ask_args(provider, true, &mut args);
                            }
                            let has_flag = has_pair(
                                &args,
                                "--permission-prompt-tool",
                                "mcp__genmubot__permission_prompt",
                            );
                            assert_eq!(
                                has_flag,
                                provider == "claude" && expected_asks,
                                "claude flag mismatch: provider={provider} access={access:?} plan_mode={plan_mode} review={review} has_lease={has_lease} lease_tool={lease_has_permission_prompt}"
                            );
                            if !lease_has_permission_prompt || !has_lease || plan_mode {
                                assert!(!has_flag);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Claude Code stays after its result while a shell it started in the background still runs. The
/// run ends anyway, and that shell with it.
#[cfg(unix)]
#[tokio::test]
async fn a_run_ends_when_the_model_is_done_though_its_background_shell_is_not() {
    let done = r#"{"type":"result","subtype":"success","result":"done"}"#;
    assert_eq!(run_leaving_a_background_shell(done).await, Ok(()));
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_turn_ends_though_its_background_shell_does_not() {
    let failed = r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#;
    assert!(run_leaving_a_background_shell(failed).await.is_err());
}

/// The outcome of a synthetic Claude Code that prints `result` and then stays for its shell, with
/// a sign of life now and then.
#[cfg(unix)]
async fn run_leaving_a_background_shell(result: &str) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            r#"sleep 600 & echo $! > "$1"
            echo "$2"
            while sleep 0.3; do echo '{"type":"keep_alive"}'; done"#,
            "synthetic-claude",
        ])
        .arg(&pid_file)
        .arg(result)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.as_std_mut().process_group(0);
    let mut child = command.spawn().unwrap();
    let mut group = ProcessGroupGuard(child.id());
    let (tx, mut rx) = mpsc::channel(64);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let (_stop_tx, mut stop) = watch::channel(false);
    let outcome = tokio::time::timeout(
        Duration::from_secs(20),
        watch_child(
            &mut child,
            None,
            "claude",
            TurnAuth::Untracked,
            Vec::new(),
            None,
            tx,
            &mut stop,
            std::future::pending(),
            move || group.terminate(),
        ),
    )
    .await
    .expect("the run ends after the model's result");
    let shell: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(gone(shell), "the background shell was killed");
    outcome
}

/// When that shell ends, Claude Code takes another turn after the result it already gave. Every
/// line of it restarts the wait that would end the run.
#[tokio::test]
async fn an_answer_after_the_result_keeps_the_run_open() {
    use futures_util::FutureExt;
    use tokio::io::AsyncWriteExt;
    let soon = Duration::from_secs(5);
    let (mut cli, output) = tokio::io::duplex(8192);
    let (tx, mut events) = mpsc::channel(32);
    let ended = std::sync::Arc::new(tokio::sync::Notify::new());
    let activity = std::sync::Arc::new(tokio::sync::Notify::new());
    let pump = tokio::spawn(stream::pump_noting_with_activity(
        output,
        "output",
        tx,
        "claude".into(),
        Vec::new(),
        None,
        Some(ended.clone()),
        Some(activity.clone()),
        None,
    ));
    let result = json!({"type":"result","subtype":"success","result":"started"});
    cli.write_all(format!("{result}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::timeout(soon, ended.notified()).await.unwrap();
    // The result is sent on after its signals, so none of its own is left for the lines below.
    tokio::time::timeout(soon, events.recv()).await.unwrap();
    activity.notified().now_or_never();
    let text = json!({"type":"text_delta","text":"The build"});
    for line in [
        json!({"type":"system","subtype":"init","session_id":"s"}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":text}}),
        json!({"type":"assistant","message":{"content":[{"type":"text","text":"The build passed."}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"ok"}]}}),
        json!({"type":"result","subtype":"success","result":"The build passed."}),
    ] {
        cli.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        tokio::time::timeout(soon, activity.notified())
            .await
            .unwrap_or_else(|_| panic!("{line}"));
    }
    drop(cli);
    pump.await.unwrap().unwrap();
}

/// Whether a process was killed, though maybe not yet reaped by the init process.
#[cfg(unix)]
fn gone(pid: i32) -> bool {
    (0..50).any(|_| {
        // SAFETY: kill with signal 0 only checks whether the pid exists; it sends nothing and touches
        // no memory.
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        if alive {
            std::thread::sleep(Duration::from_millis(100));
        }
        !alive
            || std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).starts_with('Z'))
    })
}

#[cfg(unix)]
#[tokio::test]
async fn a_runs_end_reaches_commands_that_left_its_process_group() {
    use std::os::unix::process::CommandExt;
    use tokio::io::{AsyncBufReadExt, BufReader};
    // One command in a session and one in a group of its own, under a member of the leader's
    // group, with the leader still there or already gone.
    for (end, leader_stays) in [("wait", true), ("exit 0", false)] {
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                &format!(
                    r#"python3 -c 'import os, subprocess
for own in ({{"start_new_session": True}}, {{"preexec_fn": lambda: os.setpgid(0, 0)}}):
    print(subprocess.Popen(["sleep", "60"], **own).pid, flush=True)
os.wait()' &
{end}"#
                ),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        command.as_std_mut().process_group(0);
        let mut child = command.spawn().unwrap();
        let tree = ProcessTreeGuard(ProcessGroupGuard(child.id()));
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut own = Vec::new();
        for _ in 0..2 {
            own.push(lines.next_line().await.unwrap().unwrap().parse().unwrap());
        }
        if !leader_stays {
            child.wait().await.unwrap();
        }
        drop(tree);
        for pid in own {
            assert!(gone(pid), "left running with the leader {end}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_reaped_group_with_no_descendants_needs_no_process_scan() {
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .process_group(0)
        .spawn()
        .unwrap();
    let group = child.id() as i32;
    assert!(child.wait().unwrap().success());
    kill_tree(group, || {
        panic!("an empty process group triggered a system-wide scan")
    });
}

#[cfg(unix)]
#[test]
fn no_signal_reaches_everyone_or_the_servers_own_group() {
    // SAFETY: getpgrp takes no arguments, cannot fail and touches no memory.
    let own = unsafe { libc::getpgrp() };
    assert!([-1, 0, 1, own].into_iter().all(|group| !may_signal(group)));
    assert_eq!(ProcessGroupGuard(Some(u32::MAX)).leader(), 0);
}

#[tokio::test]
async fn antigravity_counts_google_terminal_usage_once_without_subtracting_cache_or_adding_thinking(
) {
    let (_, out) = retold("antigravity", &[
        r#"{"event":"step_update","step_update":{"step_index":0,"state":"DONE","step_type":"user_input"}}"#,
        r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","usage":{"input_tokens":278,"output_tokens":4,"cache_read_tokens":30214,"total_tokens":282}}}"#,
        r#"{"event":"result","result":{"status":"SUCCESS","num_turns":1,"usage":{"input_tokens":278,"output_tokens":4,"cache_read_tokens":30214,"thinking_tokens":3,"total_tokens":282}}}"#,
        r#"{"event":"result","result":{"status":"SUCCESS","num_turns":1,"usage":{"input_tokens":278,"output_tokens":4,"cache_read_tokens":30214,"total_tokens":282}}}"#,
    ]).await;
    let saved: Vec<_> = out
        .iter()
        .filter_map(crate::runner::terminal_usage)
        .collect();
    assert_eq!(
        saved,
        [json!({"type":"result","usage":{
            "input_tokens":278,"output_tokens":4,"reported_cache_read_tokens":30214,"thinking_tokens":3
        }})]
    );
}

#[tokio::test]
async fn antigravity_cumulative_terminal_uses_completed_steps_from_only_the_current_prompt() {
    let (_, out) = retold("antigravity", &[
        r#"{"event":"step_update","step_update":{"step_index":0,"state":"DONE","step_type":"agent_response","usage":{"input_tokens":30384,"output_tokens":4,"total_tokens":30388}}}"#,
        r#"{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"user_input"}}"#,
        r#"{"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"agent_response","usage":{"input_tokens":278,"output_tokens":4,"cache_read_tokens":30214,"total_tokens":282}}}"#,
        r#"{"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"agent_response","usage":{"input_tokens":278,"output_tokens":4,"cache_read_tokens":30214,"total_tokens":282}}}"#,
        r#"{"event":"step_update","step_update":{"step_index":5,"state":"DONE","step_type":"checkpoint","usage":{"input_tokens":116,"output_tokens":7,"total_tokens":123}}}"#,
        r#"{"event":"step_update","step_update":{"step_index":6,"state":"DONE","step_type":"tool"}}"#,
        r#"{"event":"result","result":{"status":"SUCCESS","num_turns":2,"usage":{"input_tokens":30778,"output_tokens":15,"cache_read_tokens":30214,"total_tokens":30793}}}"#,
    ]).await;
    assert_eq!(out.last().unwrap()["usage"]["input_tokens"], 394);
    assert_eq!(out.last().unwrap()["usage"]["output_tokens"], 11);
    assert_eq!(
        out.last().unwrap()["usage"]["reported_cache_read_tokens"],
        30214
    );

    let (_, out) = retold("antigravity", &[
        r#"{"event":"result","result":{"status":"SUCCESS","num_turns":2,"usage":{"input_tokens":30662,"output_tokens":8,"cache_read_tokens":30214,"total_tokens":30670}}}"#,
    ]).await;
    assert!(out.last().unwrap()["usage"].is_null());
}

/// The adapter's arguments with a prompt of `bytes`, and what `pipe_prompt` made of them.
#[cfg(unix)]
fn piped(
    provider: &str,
    resume: Option<&str>,
    bridged: bool,
    bytes: usize,
) -> (Vec<String>, Vec<String>, Option<String>) {
    let (_, before) = adapter(provider, &"a".repeat(bytes), resume, Access::Full).unwrap();
    let mut after = before.clone();
    let prompt = pipe_prompt(provider, bridged, &mut after);
    (before, after, prompt)
}

#[cfg(unix)]
#[test]
fn a_prompt_too_long_for_one_argument_goes_by_standard_input() {
    // Up to the line nothing changes, counted on the argument as the CLI gets it.
    for provider in ["codex", "claude", "cursor", "opencode", "antigravity"] {
        let flag = if provider == "antigravity" {
            "--prompt=".len()
        } else {
            0
        };
        let (before, after, prompt) = piped(provider, None, true, PROMPT_ARG_LIMIT - flag);
        assert_eq!(before.last().unwrap().len(), PROMPT_ARG_LIMIT);
        assert_eq!((after, prompt), (before, None));
    }
    let long = PROMPT_ARG_LIMIT + 1;
    for (provider, resume) in [("claude", "--resume"), ("opencode", "--session")] {
        // What Windows always runs: no separator and no prompt.
        let (before, after, prompt) = piped(provider, None, false, long);
        assert_eq!(prompt.unwrap().len(), long);
        assert_eq!(after, before[..before.len() - 2]);
        let (_, after, prompt) = piped(provider, Some("session-123"), false, long);
        assert_eq!(prompt.unwrap().len(), long);
        assert_eq!(after[after.len() - 2..], [resume, "session-123"]);
    }
    // The bridge reads its own stdin when nothing follows the separator; `codex exec` at `-`.
    let (before, after, prompt) = piped("codex", Some("session-123"), true, long);
    assert_eq!(prompt.unwrap().len(), long);
    assert_eq!(after, before[..before.len() - 1]);
    assert_eq!(after[after.len() - 3..], ["resume", "session-123", "--"]);
    let (before, after, prompt) = piped("codex", Some("session-123"), false, long);
    assert_eq!(prompt.unwrap().len(), long);
    assert_eq!(after[..after.len() - 1], before[..before.len() - 1]);
    assert_eq!(
        after[after.len() - 4..],
        ["resume", "session-123", "--", "-"]
    );
    // Bytes, not characters.
    let (_, mut args) = adapter(
        "claude",
        &"长".repeat(PROMPT_ARG_LIMIT / 3 + 1),
        None,
        Access::Full,
    )
    .unwrap();
    assert!(pipe_prompt("claude", false, &mut args).is_some());
    // These two read a prompt only from their arguments: the launch itself says when it is too long.
    for provider in ["cursor", "antigravity"] {
        let (before, after, prompt) = piped(provider, None, false, long);
        assert_eq!((after, prompt), (before, None));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_piped_prompt_arrives_whole_and_then_ends() {
    // Several times any pipe's buffer: `wc` ends only when its input does.
    let prompt = "长".repeat(PROMPT_ARG_LIMIT);
    let mut child = Command::new("wc")
        .arg("-c")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    feed_prompt(&mut child, Some(prompt.clone()));
    let counted = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&counted.stdout).trim(),
        prompt.len().to_string()
    );
}

#[cfg(unix)]
#[test]
fn an_argument_the_system_refuses_is_not_called_a_missing_cli() {
    // Over Linux's cap for one argument and macOS's for them all.
    let refused = std::process::Command::new("true")
        .arg("a".repeat(2 << 20))
        .spawn()
        .unwrap_err();
    let said = launch_error("agy", &refused);
    // The client reads "Cannot launch " as a CLI that is not installed.
    assert!(said.contains("太长") && !said.starts_with("Cannot launch "));
    let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
    assert!(launch_error("agy", &missing).starts_with("Cannot launch agy;"));
}

#[cfg(windows)]
#[test]
fn a_command_line_windows_refuses_is_not_called_a_missing_cli() {
    let refused = std::io::Error::from_raw_os_error(206);
    assert!(launch_error("agy", &refused).contains("太长"));
}

#[test]
fn loopback_ports_are_the_apis_local_listeners() {
    let own = crate::port();
    let mut origins = [
        "http://localhost:49171",
        "http://[::1]:4318",
        "https://mac.invalid",
    ]
    .map(String::from)
    .to_vec();
    // A run may not reach this server's own port, even when no origin names it.
    assert_eq!(loopback_ports(&[]), [own]);
    assert_eq!(loopback_ports(&origins), [49171, 4318, own]);
    origins.insert(0, format!("http://127.0.0.1:{own}"));
    assert_eq!(loopback_ports(&origins), [own, 49171, 4318]);
}

#[test]
fn explicit_api_endpoints_keep_their_protocol_with_an_installed_cli() {
    for (engine, suffix, direct) in [
        ("codex", "/v1/chat/completions", true),
        ("codex", "/relay/chat/completions/", true),
        ("codex", "/v1/responses", true),
        ("codex", "/v1", false),
        ("claude", "/relay/v1/messages/", true),
        ("claude", "/v1", true),
        ("claude", "/anthropic", false),
        ("claude", "", false),
    ] {
        let url = format!("https://models.example{suffix}");
        let source = Some(("custom", url.as_str()));
        let protocol = if suffix == "/v1/responses" {
            Protocol::Responses
        } else if engine == "codex" {
            Protocol::OpenAi
        } else {
            Protocol::Anthropic
        };
        let actual = route(engine, source, || {
            assert!(!direct, "an explicit API address must never probe a CLI");
            true
        });
        assert_eq!(
            actual,
            if direct {
                Route::Api(protocol)
            } else {
                Route::Cli
            },
            "{engine} {suffix}"
        );
        let fallback = route(engine, source, || false);
        assert_eq!(fallback, Route::Api(protocol), "{engine} {suffix}");
        assert_eq!(route(engine, None, || panic!("subscription")), Route::Cli);
    }
}

#[tokio::test]
async fn console_launch_respects_the_workbench_model_list() {
    use crate::hooks::{Caps, ModelPolicy, ModelRef, Models};
    use crate::providers::{company_keys, CompanyVendorCatalogue, OPENCODE_CONSOLE};
    let (app, _dir) = crate::tests::with_bot();
    let id = OPENCODE_CONSOLE;
    let url = "https://opencode.ai/console/api/v1";
    let catalog = CompanyVendorCatalogue {
        base_url: Some(url.into()),
        models: vec![json!({"id":"listed"}), json!({"id":"hidden"})],
        ..Default::default()
    };
    company_keys(
        &app,
        &[(id.to_string(), "test-key".into())].into(),
        &[(
            id.to_string(),
            json!({"hidden":["hidden"],"added":["extra"]}),
        )]
        .into(),
        &[(id.to_string(), catalog)].into(),
    )
    .await
    .unwrap();
    let restricted = Caps {
        models: Models::Company(ModelPolicy {
            allowed: [ModelRef {
                vendor: id.into(),
                model: "listed".into(),
            }]
            .into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    for caps in [Caps::default(), restricted] {
        let mut vendor = Vendor {
            protocols: Vec::new(),
            company: caps.company_models(),
            id: id.into(),
            name: "Console".into(),
            base_url: url.into(),
            key: "test-key".into(),
            version: app.probes.vendor_version(id),
        };
        for model in ["listed", "extra", "hidden", "unpublished", ""] {
            let choice = ModelChoice {
                vendor: Some(id.into()),
                model: Some(model.into()),
                ..Default::default()
            };
            let launch = account_launch(&app, &choice, "opencode", Some(&vendor), Some("run"));
            assert_eq!(
                model_allowed(&launch, true, Some(&caps)),
                model == "listed" || (model == "extra" && !caps.company_models()),
                "{model}, company={}",
                caps.company_models()
            );
        }
        let choice = ModelChoice {
            vendor: Some(id.into()),
            model: Some("listed".into()),
            ..Default::default()
        };
        let valid = |vendor: Option<&Vendor>| {
            model_allowed(
                &account_launch(&app, &choice, "opencode", vendor, Some("run")),
                true,
                Some(&caps),
            )
        };
        assert!(!valid(None));
        vendor.company = !vendor.company;
        assert!(!valid(Some(&vendor)));
        vendor.company = !vendor.company;
        vendor.id = "other".into();
        assert!(!valid(Some(&vendor)));
        vendor.id = id.into();
        app.probes.bump_vendor_version(id);
        assert!(valid(Some(&vendor)));
        vendor.key = "outdated-key".into();
        assert!(!valid(Some(&vendor)));
        vendor.key.clear();
        assert!(!valid(Some(&vendor)));
    }
}

#[test]
fn team_console_requires_its_managed_cli_even_after_selection() {
    let app = crate::solo_app();
    let vendor = Vendor {
        protocols: Vec::new(),
        company: true,
        id: crate::providers::OPENCODE_CONSOLE.into(),
        name: "Console".into(),
        base_url: "https://opencode.ai/console/api/v1".into(),
        key: "test-key".into(),
        version: 0,
    };
    assert!(local_route(&app, "opencode", Some(&vendor), true).is_err());
}

#[test]
fn upgrading_a_cli_only_blocks_launches_that_will_run_it() {
    let a = crate::solo_app();
    a.cli.begin("codex", "upgrading").unwrap();
    let vendor = Vendor {
        protocols: Vec::new(),
        company: false,
        id: "custom".into(),
        name: "Custom".into(),
        base_url: "https://models.example/v1/chat/completions".to_owned(),
        key: "fixture-key".into(),
        version: 1,
    };
    assert_eq!(
        local_route(&a, "codex", Some(&vendor), false).unwrap(),
        Route::Api(Protocol::OpenAi)
    );
    assert!(local_route(&a, "codex", None, false)
        .unwrap_err()
        .contains("升级"));
    assert_eq!(local_route(&a, "claude", None, false).unwrap(), Route::Cli);
    for id in ["google", "vertex"] {
        assert_eq!(
            route("gemini", Some((id, "")), || panic!(
                "Gemini has no CLI dependency"
            )),
            Route::Gemini
        );
    }
}

#[test]
fn subscription_and_vendor_routes_are_distinct_even_on_a_new_device() {
    let providers = [
        "claude",
        "codex",
        "cursor",
        "antigravity",
        "opencode",
        "unknown",
        "",
    ];
    for provider in providers {
        for has_vendor in [false, true] {
            for cli_installed in [false, true] {
                let got = matches!(
                    route(provider, has_vendor.then_some(("custom", "")), || {
                        cli_installed
                    }),
                    Route::Api(_)
                );
                let expected =
                    has_vendor && matches!(provider, "claude" | "codex") && !cli_installed;
                assert_eq!(
                    got, expected,
                    "provider={provider:?} has_vendor={has_vendor} cli_installed={cli_installed}"
                );
                if !has_vendor {
                    assert!(
                        !got,
                        "CRITICAL: personal CLI subscription MUST NEVER bypass official CLI (provider={provider:?})"
                    );
                }
            }
        }
    }
}

#[test]
fn api_bridge_boundary_and_stream_result_handling_work_for_both_claude_and_codex() {
    assert_eq!(
        local_vault::api_bridge_boundary(false, Access::ReadOnly),
        Ok(None)
    );
    assert_eq!(
        local_vault::api_bridge_boundary(true, Access::Full),
        Ok(None)
    );
    for access in [Access::ReadOnly, Access::Workspace] {
        let b = local_vault::api_bridge_boundary(true, access);
        if cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").is_file() {
            assert_eq!(b, Ok(Some(local_vault::Boundary::Seatbelt)));
        } else if cfg!(target_os = "linux") && Path::new("/usr/bin/bwrap").is_file() {
            assert_eq!(b, Ok(Some(local_vault::Boundary::Bubblewrap)));
        } else {
            assert!(b.is_err());
        }
    }

    // Both claude and codex accept api-bridge `result` events and preserve `api_bridge: true`.
    let terminal = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "session_id": "sess-123",
        "result": "ok from bridge",
        "usage": {
            "input_tokens": 120,
            "output_tokens": 45,
            "cache_read_input_tokens": 10,
            "cache_creation_input_tokens": 0,
            "api_bridge": true
        }
    });
    for provider in ["claude", "codex"] {
        let mut s = StreamSummary::default();
        s.observe(provider, &terminal);
        assert!(s.terminal_success && !s.failed, "provider={provider}");
        assert_eq!(
            final_reply(provider, &terminal).as_deref(),
            Some("ok from bridge")
        );
    }
    let kept = terminal_usage(&terminal).unwrap();
    assert_eq!(kept["usage"]["api_bridge"], true);
    assert_eq!(kept["usage"]["input_tokens"], 120);
    assert_eq!(kept["usage"]["output_tokens"], 45);
}

#[test]
fn opencode_console_falls_back_to_api_bridge_when_opencode_binary_is_absent() {
    for provider in ["claude", "codex", "opencode", "antigravity", "cursor"] {
        for vendor in [
            None,
            Some("anthropic"),
            Some("openai"),
            Some(crate::providers::OPENCODE_CONSOLE),
            Some("google"),
        ] {
            for cli_installed in [false, true] {
                let got = matches!(
                    route(provider, vendor.map(|id| (id, "")), || cli_installed),
                    Route::Api(_)
                );
                let expected = !cli_installed
                    && match (provider, vendor) {
                        ("claude" | "codex", Some(_)) => true,
                        ("opencode", Some(id)) if id == crate::providers::OPENCODE_CONSOLE => true,
                        _ => false,
                    };
                assert_eq!(
                    got, expected,
                    "provider={provider} vendor={vendor:?} cli_installed={cli_installed}"
                );
                if vendor.is_none() {
                    assert!(!got, "subscriptions must never bypass official CLI");
                }
            }
        }
    }

    // StreamSummary handles normalized api-bridge `result` frames on `opencode` too.
    let terminal = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "session_id": "oc-sess-1",
        "result": "ok from opencode-console bridge",
        "usage": {
            "input_tokens": 80,
            "output_tokens": 20,
            "api_bridge": true
        }
    });
    let mut s = StreamSummary::default();
    s.observe("opencode", &terminal);
    assert!(s.terminal_success && !s.failed);
    assert_eq!(
        final_reply("opencode", &terminal).as_deref(),
        Some("ok from opencode-console bridge")
    );
}

#[test]
fn native_gemini_engine_is_known_enabled_and_builds_bridge_arguments() {
    assert!(known("gemini"));
    assert!(enabled("gemini"));
    for tier in TIERS {
        let expected_ok = !cfg!(windows) || tier == Access::Full;
        assert_eq!(
            check_launch_mode("gemini", tier, true, false, false).is_ok(),
            expected_ok
        );
        assert_eq!(
            check_launch_mode("gemini", tier, true, false, true).is_ok(),
            expected_ok
        );
    }
    if cfg!(windows) {
        assert!(check_launch_mode("gemini", Access::Full, true, true, false).is_err());
    }
    let (binary, mut args) = adapter_with_plan(
        "gemini",
        "never in argv",
        Some("sess-42"),
        Access::Workspace,
        false,
    )
    .unwrap();
    assert_eq!(binary, "gemini-bridge");
    assert!(!args.iter().any(|a| a == "never in argv"));
    assert!(has_pair(&args, "--access", "workspace"));
    assert!(has_pair(&args, "--resume", "sess-42"));

    let choice = ModelChoice {
        model: Some("gemini-2.5-pro".into()),
        effort: Some("high".into()),
        speed: None,
        vendor: Some("vertex".into()),
    };
    choice_args("gemini", &choice, &mut args);
    assert!(has_pair(&args, "--model", "gemini-2.5-pro"));
    assert!(has_pair(&args, "--effort", "high"));

    let vendor = Vendor {
        protocols: Vec::new(),
        company: false,
        id: "vertex".into(),
        name: "Google Vertex AI".into(),
        base_url: "https://aiplatform.googleapis.com/v1".into(),
        key: "fixture-key".into(),
        version: 1,
    };
    vendor_args("gemini", &vendor, Path::new("/tmp/test.key"), &mut args);
    assert!(has_pair(&args, "--vendor", "vertex"));
    assert!(has_pair(
        &args,
        "--base-url",
        "https://aiplatform.googleapis.com/v1"
    ));
    // Credentials and leases are sent over one-shot stdin, never in argv.
    assert!(!args.iter().any(|a| a == "--key-file"));

    let mcp = mcp_args(
        "gemini",
        Path::new("/opt/genmubot"),
        Path::new("/tmp/lease.json"),
    )
    .unwrap();
    assert!(mcp.is_empty());

    // Offline walls disable shell commands on restricted Gemini turns.
    let a = crate::solo_app();
    let offline_walls = Walls {
        offline: true,
        ..Walls::default()
    };
    assert_eq!(
        wall_args(&a, "gemini", Access::Workspace, &offline_walls),
        vec!["--offline-commands"]
    );
    assert!(wall_args(&a, "gemini", Access::Workspace, &Walls::default()).is_empty());
    assert!(wall_args(&a, "gemini", Access::Full, &offline_walls).is_empty());
    assert_eq!(
        command_network("gemini", Access::Workspace, true),
        "blocked"
    );

    // Per-bot Gemini session directories isolate each bot's history.
    let data = Path::new("/tmp/genmubot-data");
    let proj_a = Path::new("/tmp/bots/bot-a");
    let proj_b = Path::new("/tmp/bots/bot-b");
    let dir_a = gemini_sessions_dir(data, Some("bot-a"), proj_a);
    let dir_b = gemini_sessions_dir(data, Some("bot-b"), proj_b);
    assert_eq!(dir_a, data.join("gemini-sessions").join("bot-a"));
    assert_eq!(dir_b, data.join("gemini-sessions").join("bot-b"));
    assert_ne!(dir_a, dir_b);
    let dir_unsafe = gemini_sessions_dir(data, Some("../escape"), proj_a);
    assert_eq!(
        dir_unsafe.parent(),
        Some(data.join("gemini-sessions").as_path())
    );
    assert!(!dir_unsafe.to_string_lossy().contains(".."));

    // Restricted local Gemini turns enforce OS sandbox (Seatbelt on macOS, Bubblewrap on Linux)
    // and fail closed whenever none is available (including Windows and bwrap-less Linux).
    for access in [Access::ReadOnly, Access::Workspace] {
        for keyed in [false, true] {
            let b = local_vault::boundary(true, "gemini", access, keyed);
            if cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").is_file() {
                assert_eq!(b, Ok(Some(local_vault::Boundary::Seatbelt)));
            } else if cfg!(target_os = "linux") && Path::new("/usr/bin/bwrap").is_file() {
                assert_eq!(b, Ok(Some(local_vault::Boundary::Bubblewrap)));
            } else {
                assert!(
                    b.is_err(),
                    "restricted local gemini must fail closed without OS sandbox: {b:?}"
                );
            }
        }
    }
    assert_eq!(
        local_vault::boundary(true, "gemini", Access::Full, true),
        Ok(None)
    );
    assert_eq!(
        local_vault::boundary(false, "gemini", Access::Workspace, true),
        Ok(None)
    );

    // Gemini & api-bridge 429 / RESOURCE_EXHAUSTED errors trigger automatic backup-engine failover.
    assert!(limit_hit("API Error: 429"));
    assert!(limit_hit("API Error: 429 RESOURCE_EXHAUSTED"));
    for provider in ["claude", "codex", "opencode", "gemini"] {
        let mut s = StreamSummary::default();
        s.observe(
            provider,
            &json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "result": "API Error: 429 overloaded"
            }),
        );
        assert!(
            s.limited && s.failed,
            "provider={provider} must mark HTTP 429 as limited"
        );
    }
}

#[test]
fn api_bridge_sessions_are_per_bot_protected_and_scoped_desktop_hides_secrets_and_home() {
    let fixture = tempfile::tempdir().unwrap();
    let base = fixture.path().canonicalize().unwrap();
    let data = base.join("data");
    let workspaces = base.join("bots");
    let proj_a = workspaces.join("bot-a");
    let proj_b = workspaces.join("bot-b");
    let home = base.join("owner-home");
    let home_secret = home.join(".ssh");
    for dir in [&data, &proj_a, &proj_b, &home_secret] {
        std::fs::create_dir_all(dir).unwrap();
    }

    // Per-bot api-sessions directories isolate sibling bots and reject traversal bot_ids.
    let dir_a = api_sessions_dir(&data, Some("bot-a"), &proj_a);
    let dir_b = api_sessions_dir(&data, Some("bot-b"), &proj_b);
    assert_eq!(dir_a, data.join("api-sessions").join("bot-a"));
    assert_eq!(dir_b, data.join("api-sessions").join("bot-b"));
    assert_ne!(dir_a, dir_b);
    let dir_unsafe = api_sessions_dir(&data, Some("../escape"), &proj_a);
    assert_eq!(
        dir_unsafe.parent(),
        Some(data.join("api-sessions").as_path())
    );
    assert!(!dir_unsafe.to_string_lossy().contains(".."));
    let dir_anon = api_sessions_dir(&data, None, &proj_a);
    assert_eq!(dir_anon.parent(), Some(data.join("api-sessions").as_path()));

    // `protected_paths` lists `data/api-sessions` up front even before it exists on disk.
    let protected = protected_paths(&data, &workspaces, &proj_a).unwrap();
    assert!(protected.contains(&data.join("api-sessions")));

    // ScopedDesktopProfile::Api with `use_api_bridge` MUST NOT have empty walls.paths:
    // it must hide server secrets (`credentials.json`, vault, sqlite, leases, api-sessions,
    // sibling bots, backups) AND the owner's `$HOME`.
    let profile = crate::service::Profile {
        home: home.clone(),
        claude: home.join(".claude"),
        codex: home.join(".codex"),
        history: None,
    };
    let hidden = scoped_api_bridge_hidden_paths(&data, &workspaces, &proj_a, &profile).unwrap();
    assert!(!hidden.is_empty());
    for must_hide in [
        data.join("credentials.json"),
        data.join("vault-items.bin"),
        data.join("vault-items.key"),
        data.join("genmubot.sqlite3"),
        data.join("leases"),
        data.join("api-sessions"),
        base.join("backups"),
        proj_b,
        home_secret,
    ] {
        assert!(
            hidden.contains(&must_hide),
            "ScopedDesktopProfile::Api api-bridge walls.paths missing {}",
            must_hide.display()
        );
    }
}

#[tokio::test]
async fn built_in_bridges_receive_the_live_tools_without_a_file() {
    let app = crate::solo_app();
    let choice = ModelChoice::default();
    let lease = crate::tool_proxy::fixture_lease(None).await;
    for (provider, prefix) in [
        ("codex", crate::api_bridge::LAUNCH_ENVELOPE_PREFIX),
        ("gemini", crate::gemini_bridge::LAUNCH_ENVELOPE_PREFIX),
    ] {
        let mut launch = account_launch(&app, &choice, provider, None, None);
        launch.lease = Some(&lease);
        let sent = prepare_bridge_launch(&launch, "model", "hi", None, prefix, provider).unwrap();
        let envelope =
            crate::bridge_extras::LaunchEnvelope::decode(sent, prefix, provider).unwrap();
        assert!(envelope.lease_endpoint.as_ref() == Some(&lease.config().endpoint));
        assert!(envelope.lease_token.as_ref() == Some(&lease.config().token));
        assert!(lease.file().is_none());
    }
}

#[test]
fn a_bridge_is_told_the_models_window_except_on_the_owners_own_server() {
    let app = crate::solo_app();
    let choice = ModelChoice::default();
    for (id, base_url, window) in [
        ("openai", "https://api.openai.com/v1", Some(200_000)),
        (crate::providers::OLLAMA, "", None),
        ("custom", "http://127.0.0.1:8000/v1", None),
    ] {
        let vendor = Vendor {
            protocols: Vec::new(),
            company: false,
            id: id.into(),
            name: id.into(),
            base_url: base_url.into(),
            key: String::new(),
            version: 0,
        };
        let launch = account_launch(&app, &choice, "codex", Some(&vendor), None);
        let prefix = crate::api_bridge::LAUNCH_ENVELOPE_PREFIX;
        let sent = prepare_bridge_launch(&launch, "gpt-6", "hi", None, prefix, "API").unwrap();
        let told = crate::bridge_extras::LaunchEnvelope::decode(sent, prefix, "API").unwrap();
        assert_eq!(told.context_window, window, "{id}");
    }
}

#[test]
fn local_vendors_always_use_native_api_bridge_even_when_codex_cli_installed() {
    for provider in ["codex", "claude", "opencode", "cursor", "antigravity"] {
        for cli_installed in [false, true] {
            for local in [crate::providers::OLLAMA, crate::providers::LMSTUDIO] {
                assert!(
                    route(provider, Some((local,"")), || panic!("local vendor")) == Route::Api(Protocol::OpenAi),
                    "local vendor {local} must ALWAYS run via native api-bridge (provider={provider} cli_installed={cli_installed})"
                );
            }
            assert!(
                route(provider, None, || cli_installed) == Route::Cli,
                "personal subscriptions must never bypass official CLI"
            );
        }
    }
}

#[tokio::test]
async fn successful_turn_with_stderr_refusal_is_not_reusable_and_stop_beats_key_errors() {
    let finish = |outcome, vendor| {
        let stdout = StreamSummary {
            terminal_success: true,
            ..Default::default()
        };
        let stderr = StreamSummary {
            refused: true,
            ..Default::default()
        };
        finish_streams(
            tokio::spawn(async move { Ok(stdout) }),
            tokio::spawn(async move { Ok(stderr) }),
            outcome,
            if vendor {
                TurnAuth::Vendor
            } else {
                TurnAuth::Untracked
            },
        )
    };
    assert_eq!(finish(Ok(()), false).await, Ok(false));
    assert_eq!(
        finish(Err("failed".into()), false).await.unwrap_err(),
        "failed"
    );
    assert_eq!(
        finish(Err("failed".into()), true).await.unwrap_err(),
        KEY_REFUSED
    );
    for reason in [STOPPED, crate::hooks::TEAM_POLICY_CHANGED] {
        assert_eq!(finish(Err(reason.into()), true).await.unwrap_err(), reason);
    }
}

#[tokio::test]
async fn upstream_error_triggers_failover_from_stream_summary_and_watch_child() {
    // Transient upstream/network/overload errors classify as upstream_error on failure events.
    for transient in [
        "API Error: 500 internal error",
        "API Error: 502 bad gateway",
        "API Error: 503 service unavailable",
        "API Error: 504 gateway timeout",
        "API Error: 529 overloaded_error",
        "API Error: stream timed out",
        "API Error: network Upstream connection failed",
        "server_error: try again",
        // What the built-in API runners report once their single stream replay also failed.
        "API Error: incomplete model stream",
        "API Error: stream Upstream response stream interrupted",
        "API Error: stream Upstream connection failed",
        "API Error: stream Upstream request timed out",
        "API Error: stream api_error: Internal server error",
        "API Error: stream overloaded_error: Overloaded",
    ] {
        let mut s = StreamSummary::default();
        s.observe(
            "claude",
            &json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "result": transient
            }),
        );
        assert!(
            s.upstream_error && s.failed && !s.limited && !s.refused,
            "expected upstream_error for {transient:?}: {s:?}"
        );
    }

    // Permanent client/auth/context/safety/restriction errors never trigger upstream_error.
    for permanent in [
        "API Error: 400 invalid_request_error",
        "API Error: 401 unauthorized",
        "API Error: 403 forbidden",
        "API Error: 404 model not found",
        "invalid_api_key",
        "maximum context length exceeded",
        "API Error: response stopped by upstream (content_filter)",
        "API Error: response refused by upstream: safety policy",
        "host-not-allowed: 502",
        "stream disconnected",
    ] {
        let mut s = StreamSummary::default();
        s.observe(
            "claude",
            &json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "result": permanent
            }),
        );
        assert!(
            !s.upstream_error,
            "permanent/restriction error must not set upstream_error: {permanent:?}"
        );
    }

    // Claude Code tags an API error's events with `is_api_error_message` and `api_error_*`
    // keys, and words the error without its status. The key names must not turn a permanent
    // error into an outage.
    for (status, kind, error) in [
        (404, "not_found_error", "model_not_found"),
        (400, "invalid_request_error", "invalid_request"),
        (413, "request_too_large", "invalid_request"),
    ] {
        let text = "There's an issue with the selected model or the request";
        let mut s = StreamSummary::default();
        s.observe(
            "claude",
            &json!({
                "type": "assistant",
                "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
                "error": error,
                "is_api_error_message": true,
                "api_error_status": status,
                "api_error_type": kind,
                "api_error": kind
            }),
        );
        s.observe(
            "claude",
            &json!({
                "type": "result",
                "subtype": "success",
                "is_error": true,
                "terminal_reason": "api_error",
                "api_error_status": status,
                "api_error_type": kind,
                "result": text
            }),
        );
        assert!(s.failed && !s.upstream_error, "{status} {kind}: {s:?}");
    }

    // Normal successful output mentioning 502 never sets upstream_error.
    let mut ok = StreamSummary::default();
    ok.observe(
        "claude",
        &json!({"type": "result", "subtype": "success", "is_error": false, "result": "HTTP 502 bad gateway explained"}),
    );
    assert!(!ok.upstream_error);

    assert_eq!(
        crate::failover_reason(UPSTREAM_ERROR),
        Some("upstream_error")
    );
    assert!(crate::is_failover_eligible_error(UPSTREAM_ERROR));

    #[cfg(unix)]
    {
        let run_case = |line: &'static str| async move {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", r#"echo "$1"; exit 1"#, "synthetic-bridge", line])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let mut child = command.spawn().unwrap();
            let (tx, mut rx) = mpsc::channel(64);
            tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let (_stop_tx, mut stop) = watch::channel(false);
            watch_child(
                &mut child,
                None,
                "claude",
                TurnAuth::Vendor,
                Vec::new(),
                None,
                tx,
                &mut stop,
                std::future::pending(),
                || {},
            )
            .await
        };

        let res_502 = run_case(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"API Error: 502 bad gateway"}"#,
        )
        .await;
        assert_eq!(
            res_502.as_ref().map_err(String::as_str),
            Err(UPSTREAM_ERROR)
        );
        let mut reserve = vec!["vendor:ollama"].into_iter();
        assert_eq!(
            crate::next_backup(&res_502, false, &mut reserve),
            Some("vendor:ollama")
        );

        let res_400 = run_case(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"API Error: 400 invalid_request_error"}"#,
        )
        .await;
        assert_ne!(
            res_400.as_ref().map_err(String::as_str),
            Err(UPSTREAM_ERROR)
        );
        let mut reserve_400 = vec!["vendor:ollama"].into_iter();
        assert_eq!(crate::next_backup(&res_400, false, &mut reserve_400), None);

        // Restriction takes precedence over upstream_error even if stderr/stdout mentions 502.
        let res_restricted =
            run_case(r#"{"type":"error","message":"proxy refused to allow connection: HTTP 502"}"#)
                .await;
        assert_ne!(
            res_restricted.as_ref().map_err(String::as_str),
            Err(UPSTREAM_ERROR)
        );
        let mut reserve_rest = vec!["vendor:ollama"].into_iter();
        assert_eq!(
            crate::next_backup(&res_restricted, false, &mut reserve_rest),
            None
        );
    }
}

#[test]
fn claude_settings_below_full_enforce_security_denies_exhaustively() {
    let a = crate::solo_app();
    for access in [Access::ReadOnly, Access::Workspace] {
        for offline in [false, true] {
            for has_attachments in [false, true] {
                let walls = Walls {
                    offline,
                    paths: vec![PathBuf::from("/tmp/protected/.ssh")],
                    attachments: has_attachments.then(|| PathBuf::from("/tmp/attachments-test")),
                    ..Walls::default()
                };
                let settings = claude_settings(&a, access, &walls);
                assert_eq!(
                    settings["disableAllHooks"],
                    json!(true),
                    "hooks must be disabled below Full for access={access:?} offline={offline}"
                );
                assert_eq!(
                        settings["apiKeyHelper"],
                        json!(""),
                        "apiKeyHelper must be cleared below Full for access={access:?} offline={offline}"
                    );
                let deny = settings["permissions"]["deny"]
                    .as_array()
                    .expect("deny array");
                let deny_strs: Vec<&str> = deny.iter().filter_map(Value::as_str).collect();
                if offline && access == Access::Workspace {
                    assert!(
                        deny_strs.contains(&"WebFetch") && deny_strs.contains(&"WebSearch"),
                        "offline workspace walls must deny WebFetch & WebSearch: {deny_strs:?}"
                    );
                }
                assert!(
                    deny_strs.iter().any(|rule| rule.contains(".ssh")),
                    "protected paths must be denied below Full: {deny_strs:?}"
                );
            }
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    /// Any non-official Anthropic relay URL (including URLs that embed
    /// `api.anthropic.com` inside their path or subdomain) must populate all 7 model slots
    /// with the relay's chosen model, whereas official `https://api.anthropic.com` leaves
    /// default slots untouched.
    #[test]
    fn claude_vendor_environment_maps_all_seven_slots_only_for_non_official_relays(
        model in "[a-z][a-z0-9._-]{1,24}",
        host_kind in 0u8..4u8,
        path in "/[a-z0-9/_-]{0,16}",
    ) {
        use std::ffi::OsStr;
        let a = crate::solo_app();
        let (base_url, is_official) = match host_kind {
            0 => (format!("https://api.anthropic.com{path}"), true),
            1 => (format!("https://relay.example.com/api.anthropic.com{path}"), false),
            2 => (format!("https://api.anthropic.com.evil.example{path}"), false),
            _ => (format!("http://api.anthropic.com{path}"), false),
        };
        let choice = ModelChoice {
            model: Some(model.clone()),
            ..ModelChoice::default()
        };
        let vendor = Vendor {
            protocols: Vec::new(),
            company: false,
            id: "relay".into(),
            name: "Relay".into(),
            base_url,
            key: "synthetic-key".into(),
            version: 0,
        };
        let launch = Launch {
            app: &a,
            bot_id: None,
            run: None,
            provider: "claude",
            project: ".",
            prompt: "",
            connector_directory: None,
            resume_id: None,
            access: Access::Full,
            choice: &choice,
            vendor: Some(&vendor),
            lease: None,
            redact: Vec::new(),
            vault_keys: Default::default(),
            managed_project: None,
            review: false,
            plan_mode: false,
            compact_mode: false,
            scoped_desktop_profile: None,
            team_desktop: false,
            keep_awake: false,
            workspaces: Path::new("."),
            data: Path::new("."),
            origins: &[],
            profile: &a.profile,
        };
        let mut command = Command::new("unused-fixture-command");
        claude_vendor_environment(&mut command, &launch, None);
        let env: std::collections::HashMap<_, _> = command.as_std().get_envs().collect();
        for slot in [
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            "ANTHROPIC_SMALL_FAST_MODEL",
            "CLAUDE_CODE_SUBAGENT_MODEL",
            "CLAUDE_CODE_WORKFLOW_SUBAGENT_MODEL",
        ] {
            let got = env.get(OsStr::new(slot)).copied().flatten();
            if is_official {
                proptest::prop_assert_eq!(
                    got,
                    None,
                    "official Anthropic must not override {}",
                    slot
                );
            } else {
                proptest::prop_assert_eq!(
                    got,
                    Some(OsStr::new(model.as_str())),
                    "non-official relay must map {} to {}",
                    slot,
                    model
                );
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn claude_keeps_the_pipe_for_follow_ups_and_drains_a_late_replay_before_ending() {
    let (lease, mut calls) = crate::tool_proxy::tests::live_input().await;
    let mut child = Command::new("python3")
        .args([
            "-u",
            "-c",
            r#"
import json, sys
first = json.loads(input())
assert first["message"]["content"] == "first"
print(json.dumps(dict(type="system", subtype="init", session_id="s")))
second = json.loads(input())
assert second["message"] == dict(role="user", content="second")
assert second["uuid"] != first["uuid"]
print(json.dumps(dict(first, isReplay=True)))
print(json.dumps(dict(type="result",subtype="success",result="early")))
assert sys.stdin.read() == ""
print(json.dumps(dict(second, isReplay=True)))
print(json.dumps(dict(type="assistant",message=dict(content=[dict(type="text", text="done")]))))
print(json.dumps(dict(type="result",subtype="success",result="done")))
"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let input = ClaudeInput::new(
        lease.config().clone(),
        child.stdin.take().unwrap(),
        "first".into(),
        false,
    );
    let (tx, mut events) = mpsc::channel(24);
    let (_hold, mut stop) = watch::channel(false);
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        watch_child(
            &mut child,
            Some(input),
            "claude",
            TurnAuth::Untracked,
            Vec::new(),
            None,
            tx,
            &mut stop,
            std::future::pending(),
            || {},
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(calls.try_recv().unwrap(), json!({"wait":true}));
    assert_eq!(
        calls.try_recv().unwrap(),
        json!({"received":"674f1c80-e5d2-4331-88f9-bfc23a1d6cf8"})
    );
    let mut results = Vec::new();
    let mut enabled = false;
    while let Ok((_, event)) = events.try_recv() {
        assert_ne!(event["isReplay"], true);
        enabled |= event["step_follow_up"] == true;
        if event["type"] == "result" {
            results.push(event["result"].clone());
        }
    }
    assert!(enabled);
    assert_eq!(results, vec![json!("done")]);
}

#[test]
fn os_sandbox_writes_covers_opencode_claude_readonly_and_linux_keyed_codex() {
    let fixture = tempfile::tempdir().unwrap();
    let base = fixture.path().canonicalize().unwrap();
    let data = base.join("data");
    let workspaces = base.join("bots");
    let project = workspaces.join("bot-a");
    let sibling = workspaces.join("bot-b");
    let shared_dir = base.join("shared");
    for dir in [&data, &project, &sibling, &shared_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(data.join("credentials.json"), "{}").unwrap();
    std::fs::write(data.join("genmubot.sqlite3"), "db").unwrap();

    let a = crate::solo_app();
    let choice = ModelChoice::default();
    let origins = vec!["http://127.0.0.1:4317".to_owned()];
    let protected = protected_paths(&data, &workspaces, &project).unwrap();
    let walls = Walls {
        paths: protected,
        shared: Some(shared_dir.clone()),
        ..Default::default()
    };

    for (provider, access, boundary, expect_write_project) in [
        (
            "opencode",
            Access::ReadOnly,
            local_vault::Boundary::Seatbelt,
            false,
        ),
        (
            "opencode",
            Access::Workspace,
            local_vault::Boundary::Seatbelt,
            true,
        ),
        (
            "opencode",
            Access::ReadOnly,
            local_vault::Boundary::Bubblewrap,
            false,
        ),
        (
            "opencode",
            Access::Workspace,
            local_vault::Boundary::Bubblewrap,
            true,
        ),
        (
            "claude",
            Access::ReadOnly,
            local_vault::Boundary::Seatbelt,
            false,
        ),
        (
            "claude",
            Access::ReadOnly,
            local_vault::Boundary::Bubblewrap,
            false,
        ),
        (
            "codex",
            Access::ReadOnly,
            local_vault::Boundary::Bubblewrap,
            false,
        ),
        (
            "codex",
            Access::Workspace,
            local_vault::Boundary::Bubblewrap,
            true,
        ),
    ] {
        let mut launch = account_launch(&a, &choice, provider, None, None);
        launch.access = access;
        launch.origins = &origins;
        let writes = os_sandbox_writes(
            &launch,
            provider,
            Some(boundary),
            &project,
            &walls,
            None,
            None,
            None,
            None,
        )
        .unwrap_or_else(|| panic!("expected Writes for {provider} {access:?} {boundary:?}"));
        assert_eq!(writes.write_project, expect_write_project);
        assert_eq!(
            writes.shared.contains(&shared_dir.as_path()),
            expect_write_project
        );
        assert!(writes.hidden.contains(&data.join("credentials.json")));
        assert!(writes.hidden.contains(&data.join("genmubot.sqlite3")));
        assert!(writes.hidden.contains(&sibling));
        let expected = match crate::port() {
            4317 => vec![4317],
            port => vec![4317, port],
        };
        assert_eq!(writes.api_ports, expected);
        if provider == "opencode" {
            let cli_home = launch.profile.cli_home();
            assert!(writes
                .state_dirs
                .contains(&cli_home.join(".local/share/opencode")));
            assert!(writes
                .state_dirs
                .contains(&cli_home.join(".local/state/opencode")));
            assert!(writes
                .state_dirs
                .contains(&cli_home.join(".cache/opencode")));
        }
    }

    let launch = account_launch(&a, &choice, "claude", None, None);
    assert!(os_sandbox_writes(
        &launch,
        "claude",
        Some(local_vault::Boundary::Native),
        &project,
        &walls,
        None,
        None,
        None,
        None,
    )
    .is_none());
    assert!(
        os_sandbox_writes(&launch, "claude", None, &project, &walls, None, None, None, None,)
            .is_none()
    );

    // The built-in runners write nothing but their own sessions.
    let sessions = data.join("sessions");
    for (provider, api, gemini) in [
        ("claude", Some(sessions.as_path()), None),
        ("gemini", None, Some(sessions.as_path())),
    ] {
        let launch = account_launch(&a, &choice, provider, None, None);
        let writes = os_sandbox_writes(
            &launch,
            provider,
            Some(local_vault::Boundary::Bubblewrap),
            &project,
            &walls,
            None,
            None,
            api,
            gemini,
        )
        .unwrap();
        assert_eq!(writes.state_dirs, [sessions.as_path()], "{provider}");
    }
}

#[test]
fn rendered_sandbox_profiles_isolate_opencode_and_claude_readonly() {
    let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let base = fixture.path().canonicalize().unwrap();
    let data = base.join("data");
    let root = data.join("vault-runs");
    let workspaces = base.join("bots");
    let project = workspaces.join("bot-a");
    let sibling = workspaces.join("bot-b");
    let outside = base.join("outside");
    let home = base.join("home");
    for dir in [
        &root,
        &project,
        &sibling,
        &outside,
        &home.join(".local/share/opencode"),
        &home.join(".local/state/opencode"),
        &home.join(".cache/opencode"),
        &home.join(".claude"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(data.join("credentials.json"), "secret-cred").unwrap();
    std::fs::write(data.join("genmubot.sqlite3"), "secret-db").unwrap();
    std::fs::write(sibling.join("secret.txt"), "sibling-secret").unwrap();

    let mut a = crate::solo_app();
    a.profile = std::sync::Arc::new(crate::service::Profile {
        home: home.clone(),
        codex: home.join(".codex"),
        claude: home.join(".claude"),
        history: None,
    });
    let choice = ModelChoice::default();
    let api = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_port = api.local_addr().unwrap().port();
    let origins = vec![format!("http://127.0.0.1:{api_port}")];
    let protected = protected_paths(&data, &workspaces, &project).unwrap();
    let walls = Walls {
        paths: protected,
        ..Default::default()
    };

    for (provider, access, can_write_project) in [
        ("opencode", Access::ReadOnly, false),
        ("opencode", Access::Workspace, true),
        ("claude", Access::ReadOnly, false),
    ] {
        let mut launch = account_launch(&a, &choice, provider, None, None);
        launch.access = access;
        launch.origins = &origins;

        // Bubblewrap command shape always mounts `/` read-only and hides data & sibling dirs.
        let bwrap_writes = os_sandbox_writes(
            &launch,
            provider,
            Some(local_vault::Boundary::Bubblewrap),
            &project,
            &walls,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let (_, bwrap_args) = local_vault::command(
            Some(local_vault::Boundary::Bubblewrap),
            "/bin/sh".into(),
            Some(&root),
            None,
            None,
            Some(bwrap_writes),
        )
        .unwrap();
        let bwrap_strs: Vec<String> = bwrap_args
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(
            bwrap_strs.windows(3).any(|w| w == ["--ro-bind", "/", "/"]),
            "missing --ro-bind / / for {provider} {access:?}: {bwrap_strs:?}"
        );
        assert!(
            bwrap_strs
                .windows(2)
                .any(|w| w[0] == "--tmpfs" && w[1] == data.to_string_lossy()),
            "data dir must be masked with --tmpfs: {bwrap_strs:?}"
        );
        let project_str = project.to_string_lossy().into_owned();
        if can_write_project {
            assert!(
                bwrap_strs
                    .windows(3)
                    .any(|w| w == ["--bind", &project_str, &project_str]),
                "Workspace opencode must bind project RW: {bwrap_strs:?}"
            );
        } else {
            assert!(
                !bwrap_strs
                    .windows(3)
                    .any(|w| w == ["--bind", &project_str, &project_str]),
                "ReadOnly {provider} must not bind project RW: {bwrap_strs:?}"
            );
        }

        // Seatbelt profile & live sandbox-exec verification on macOS.
        #[cfg(target_os = "macos")]
        {
            let sb_writes = os_sandbox_writes(
                &launch,
                provider,
                Some(local_vault::Boundary::Seatbelt),
                &project,
                &walls,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let (program, sb_args) = local_vault::command(
                Some(local_vault::Boundary::Seatbelt),
                "/bin/sh".into(),
                Some(&root),
                None,
                None,
                Some(sb_writes),
            )
            .unwrap();
            let profile_arg = sb_args
                .windows(2)
                .find(|w| w[0] == "-p")
                .map(|w| w[1].to_string_lossy().into_owned())
                .unwrap();
            assert!(
                profile_arg.contains(&format!(
                    "(deny network-outbound (remote ip \"localhost:{api_port}\"))"
                )),
                "Seatbelt must block loopback api_port for {provider} {access:?}"
            );
            let proj_probe = project.join("probe.txt");
            let outside_probe = outside.join("escape.txt");
            let state_probe = if provider == "opencode" {
                home.join(".local/share/opencode/state.txt")
            } else {
                home.join(".claude/state.txt")
            };
            let _ = std::fs::remove_file(&proj_probe);
            let _ = std::fs::remove_file(&outside_probe);
            let _ = std::fs::remove_file(&state_probe);
            let out = std::process::Command::new(program)
                .args(sb_args)
                .args([
                    "-c",
                    r#"/bin/echo ok > "$1"; /bin/echo ok > "$2"; /bin/echo ok > "$3"; /bin/cat "$4" "$5" "$6"; /usr/bin/nc -z -G 2 127.0.0.1 "$7" && /bin/echo api"#,
                    "fixture",
                ])
                .args([
                    &proj_probe,
                    &outside_probe,
                    &state_probe,
                    &data.join("credentials.json"),
                    &data.join("genmubot.sqlite3"),
                    &sibling.join("secret.txt"),
                ])
                .arg(api_port.to_string())
                .output()
                .unwrap();
            assert_eq!(
                proj_probe.exists(),
                can_write_project,
                "{provider} {access:?}"
            );
            assert!(
                !outside_probe.exists(),
                "{provider} {access:?} wrote outside"
            );
            assert!(
                state_probe.exists(),
                "{provider} {access:?} must allow own state dir"
            );
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                "",
                "{provider} {access:?} leaked data/port"
            );
        }
    }
}

#[test]
fn claude_readonly_clears_setting_sources_when_os_sandboxed() {
    for boundary in [
        local_vault::Boundary::Native,
        local_vault::Boundary::Seatbelt,
        local_vault::Boundary::Bubblewrap,
        local_vault::Boundary::SeatbeltFallback,
        local_vault::Boundary::BubblewrapFallback,
    ] {
        let (_, mut args) = adapter("claude", "inspect repo", None, Access::ReadOnly).unwrap();
        configure_claude_setting_sources(&mut args, Some(boundary), true).unwrap();
        assert!(
            has_pair(&args, "--setting-sources", ""),
            "boundary={boundary:?} must clear --setting-sources: {args:?}"
        );
        assert!(
            args.iter().any(|arg| arg == "--strict-mcp-config"),
            "boundary={boundary:?} must retain --strict-mcp-config: {args:?}"
        );
    }

    // Without a vault boundary, personal owner's own runs keep terminal settings.
    let (_, mut args) = adapter("claude", "inspect repo", None, Access::Full).unwrap();
    configure_claude_setting_sources(&mut args, None, true).unwrap();
    assert!(!args.iter().any(|arg| arg == "--setting-sources"));
    assert!(!args.iter().any(|arg| arg == "--strict-mcp-config"));
}

/// `run_cold` cuts a session only on a Claude Code new enough to make the cut and only with the
/// session's `--resume` pair: the flags follow it, and the run waits for the model to answer
/// before it takes follow-ups. Anything else is refused and leaves the arguments as they were.
#[cfg(unix)]
#[tokio::test]
async fn a_cut_needs_a_claude_code_that_can_make_it() {
    use std::os::unix::fs::PermissionsExt;
    let s = "5d0e3b52-4c55-4a37-9a4a-1f1b5a4b6c7d";
    let (at, id) = (
        "0f5e6c1a-2b3d-4e8f-9a0b-1c2d3e4f5a6b",
        "7a8b9c0d-1e2f-4a3b-8c4d-5e6f7a8b9c0d",
    );
    let dir = tempfile::tempdir().unwrap();
    // A `claude` in a folder of its own that says `version` and counts how often it was asked.
    let cli = |name: &str, version: &str| {
        let folder = dir.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        let count = folder.join("count");
        let bin = folder.join("claude");
        let script = format!(
            "#!/bin/sh\necho x >> \"{}\"\necho \"{version}\"\n",
            count.display()
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        (folder, count)
    };
    let (old, old_asked) = cli("old", "2.1.350 (Claude Code)");
    let (new, new_asked) = cli("new", "2.1.351 (Claude Code)");
    let none = dir.path().join("none");
    std::fs::create_dir(&none).unwrap();
    let (_, resumed) = adapter("claude", "ask", Some(s), Access::ReadOnly).unwrap();
    async fn cut(
        resumed: &[String],
        resume: Option<&str>,
        fork: Option<(&str, &str)>,
        folder: &Path,
    ) -> (Result<bool, String>, Vec<String>) {
        let mut args = resumed.to_vec();
        let result = cut_args(&mut args, resume, fork, "claude", Some(folder.as_os_str())).await;
        (result, args)
    }
    let refused = Err(FORK_REFUSED.to_owned());

    // No fork: the CLI is not even asked.
    assert_eq!(
        cut(&resumed, Some(s), None, &old).await,
        (Ok(false), resumed.clone())
    );
    assert!(!old_asked.exists());
    // No session to cut, a CLI too old, none at all.
    assert_eq!(
        cut(&resumed, None, Some((at, id)), &new).await,
        (refused.clone(), resumed.clone())
    );
    assert!(!new_asked.exists());
    for folder in [&old, &none] {
        assert_eq!(
            cut(&resumed, Some(s), Some((at, id)), folder).await,
            (refused.clone(), resumed.clone()),
            "{folder:?}"
        );
    }
    assert!(old_asked.exists());
    // An ID that is no canonical UUID.
    assert_eq!(
        cut(&resumed, Some(s), Some((at, "not-a-uuid")), &new).await,
        (Err("Invalid session cut".to_owned()), resumed.clone())
    );
    let (result, args) = cut(&resumed, Some(s), Some((at, id)), &new).await;
    assert_eq!(result, Ok(true));
    let cut_at = args
        .windows(7)
        .position(|w| {
            w.iter().map(String::as_str).eq([
                "--resume",
                s,
                "--resume-session-at",
                at,
                "--fork-session",
                "--session-id",
                id,
            ])
        })
        .expect("the cut follows the resume pair");
    let mut uncut = args.clone();
    uncut.drain(cut_at + 2..cut_at + 7);
    assert_eq!(uncut, resumed);
}

/// Claude Code as installed here, against a synthetic Messages API on this computer, with a home,
/// settings and key of its own and no other network: the fork cut after an earlier reply holds
/// that reply and not the one after it, runs under the session ID it was given, and resumes
/// plainly once the session it came from is gone, with the prompt as an argument and as a chat
/// turn sends it, on standard input with a follow-up. A cut it cannot make ends the run before
/// any request. This is what `CLAUDE_CUT_MIN` stands on; run it by hand with `--ignored`.
#[cfg(target_os = "macos")]
#[ignore = "runs the installed Claude Code against a synthetic API on this computer"]
#[tokio::test]
async fn official_claude_code_forks_before_the_deleted_reply() {
    use axum::http::{HeaderMap, Uri};
    use std::sync::{Arc, Mutex};
    const KEY: &str = "sk-ant-synthetic-test-key";
    // Only this computer is reachable, and no keychain holds a sign-in.
    const WALL: &str = "(version 1)(allow default)(deny network-outbound)\
        (allow network-outbound (remote ip \"localhost:*\"))\
        (deny mach-lookup (global-name \"com.apple.SecurityServer\"))";
    /// Each request: whether it came with the throwaway key and no other credential, and the
    /// conversation it sent.
    type Asked = Arc<Mutex<Vec<(bool, String)>>>;
    fn reply(path: &str, body: &Value) -> axum::response::Response {
        use axum::response::IntoResponse;
        if path != "/v1/messages" {
            return axum::Json(json!({"input_tokens":10})).into_response();
        }
        let text = format!(
            "reply to {}",
            body["messages"]
                .as_array()
                .and_then(|m| m.last())
                .map(|m| m["content"].to_string())
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ' ')
                .collect::<String>()
        );
        if body["stream"] != true {
            return axum::Json(json!({"id":"msg_1","type":"message","role":"assistant",
                "model":body["model"],"content":[{"type":"text","text":text}],
                "stop_reason":"end_turn","stop_sequence":null,
                "usage":{"input_tokens":10,"output_tokens":5}}))
            .into_response();
        }
        let events = [
            json!({"type":"message_start","message":{"id":"msg_1","type":"message",
                "role":"assistant","model":body["model"],"content":[],"stop_reason":null,
                "stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},
                "usage":{"output_tokens":5}}),
            json!({"type":"message_stop"}),
        ];
        let sse: String = events
            .iter()
            .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
            .collect();
        ([("content-type", "text/event-stream")], sse).into_response()
    }
    /// Whether the run succeeded, the lines it printed and what it said on stderr.
    async fn cli(
        claude: &Path,
        project: &Path,
        env: &[(&str, String)],
        args: &[String],
    ) -> (bool, Vec<Value>, String) {
        let output = tokio::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", WALL])
            .arg(claude)
            .args(args)
            .current_dir(project)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(180), output)
            .await
            .expect("Claude Code ran too long")
            .unwrap();
        let printed = String::from_utf8_lossy(&output.stdout);
        let lines = printed
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|_| json!(line)))
            .collect();
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.success(), lines, said)
    }
    /// [`cli`] as a chat turn runs it: `first` on standard input as stream-json, and `then` once
    /// the first result is in, before the input closes.
    async fn live(
        claude: &Path,
        project: &Path,
        env: &[(&str, String)],
        args: &[String],
        first: &str,
        then: &str,
    ) -> (bool, Vec<Value>, String) {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        let message = |text: &str| {
            format!(
                "{}\n",
                json!({"type":"user","uuid":uuid::Uuid::new_v4().to_string(),
                       "parent_tool_use_id":null,"message":{"role":"user","content":text}})
            )
        };
        let mut child = tokio::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", WALL])
            .arg(claude)
            .args(args)
            .current_dir(project)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut errors = child.stderr.take().unwrap();
        let said = tokio::spawn(async move {
            let mut said = String::new();
            let _ = errors.read_to_string(&mut said).await;
            said
        });
        let mut input = child.stdin.take();
        let stdin = input.as_mut().unwrap();
        stdin.write_all(message(first).as_bytes()).await.unwrap();
        let mut printed = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let mut lines = Vec::new();
        let read = async {
            while let Some(line) = printed.next_line().await.unwrap() {
                let line = serde_json::from_str(&line).unwrap_or_else(|_| json!(line));
                if line["type"] == "result" {
                    if let Some(mut stdin) = input.take() {
                        stdin.write_all(message(then).as_bytes()).await.unwrap();
                    }
                }
                lines.push(line);
            }
        };
        tokio::time::timeout(Duration::from_secs(180), read)
            .await
            .expect("Claude Code ran too long");
        let status = child.wait().await.unwrap();
        (status.success(), lines, said.await.unwrap())
    }
    /// The session the run's `init` or `result` line names.
    fn session_of(lines: &[Value], kind: &str) -> String {
        let line = lines
            .iter()
            .rev()
            .find(|line| line["type"] == kind || line["subtype"] == kind)
            .unwrap_or_else(|| panic!("no {kind} line in {lines:?}"));
        line["session_id"].as_str().unwrap().to_owned()
    }
    fn session_file(config: &Path, id: &str) -> PathBuf {
        std::fs::read_dir(config.join("projects"))
            .unwrap()
            .map(|dir| dir.unwrap().path().join(format!("{id}.jsonl")))
            .find(|file| file.is_file())
            .unwrap_or_else(|| panic!("no session file for {id}"))
    }

    let asked: Asked = Arc::default();
    let api = axum::Router::new().fallback({
        let asked = asked.clone();
        move |uri: Uri, headers: HeaderMap, body: axum::body::Bytes| {
            let asked = asked.clone();
            async move {
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                let keyed = headers.get("x-api-key").is_some_and(|key| key == KEY)
                    && !headers.contains_key("authorization");
                asked
                    .lock()
                    .unwrap()
                    .push((keyed, body["messages"].to_string()));
                reply(uri.path(), &body)
            }
        }
    });
    let (base, server) = crate::api_bridge::tests::spawn_mock_server(api).await;
    let claude = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("claude"))
        .find(|file| file.is_file())
        .expect("Claude Code is not installed");
    let dir = tempfile::tempdir().unwrap();
    let folder = |name: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    };
    let (project, config) = (folder("project"), folder("claude"));
    let shown = |path: PathBuf| path.to_str().unwrap().to_owned();
    let env = [
        (
            "PATH",
            format!("{}:/usr/bin:/bin", claude.parent().unwrap().display()),
        ),
        ("HOME", shown(folder("home"))),
        ("CLAUDE_CONFIG_DIR", shown(config.clone())),
        ("ANTHROPIC_CONFIG_DIR", shown(folder("anthropic"))),
        ("TMPDIR", shown(folder("tmp"))),
        ("ANTHROPIC_API_KEY", KEY.into()),
        ("ANTHROPIC_BASE_URL", base),
        ("CLAUDE_CODE_MAX_RETRIES", "0".into()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ("DISABLE_AUTOUPDATER", "1".into()),
        ("DISABLE_TELEMETRY", "1".into()),
        ("DISABLE_ERROR_REPORTING", "1".into()),
    ];
    let run = |args: Vec<String>| {
        let (claude, project, env) = (&claude, &project, &env);
        async move { cli(claude, project, env, &args).await }
    };
    let turn = |resume: Option<&str>, prompt: &str| {
        adapter("claude", prompt, resume, Access::ReadOnly)
            .unwrap()
            .1
    };
    let sent_since = |n: usize| asked.lock().unwrap()[n..].to_vec();
    let asked_so_far = || asked.lock().unwrap().len();

    let (ok, printed, said) = run(vec!["--version".into()]).await;
    assert!(ok, "{said}");
    let version = crate::cli_setup::cli_version(printed[0].as_str().unwrap_or_default())
        .expect("Claude Code's version");
    assert!(
        version.as_slice() >= CLAUDE_CUT_MIN.as_slice(),
        "Claude Code {version:?} is older than {CLAUDE_CUT_MIN:?}"
    );

    // P starts session S; D goes on in it.
    let (ok, lines, said) = run(turn(None, "first question P-MARKER")).await;
    assert!(ok, "{said}");
    let s = session_of(&lines, "init");
    let at = lines
        .iter()
        .rev()
        .find(|line| line["type"] == "assistant" && line["parent_tool_use_id"].is_null())
        .and_then(|line| line["uuid"].as_str())
        .expect("P's reply")
        .to_owned();
    let (ok, _, said) = run(turn(Some(&s), "second question D-MARKER")).await;
    assert!(ok, "{said}");

    // Cut after P's reply, as the next run after D is deleted.
    let id = uuid::Uuid::new_v4().to_string();
    let mut args = turn(Some(&s), "third question N-MARKER");
    command::fork_at(&mut args, &s, &at, &id).unwrap();
    let before = asked_so_far();
    let (ok, lines, said) = run(args).await;
    assert!(ok, "{said}");
    let sent = sent_since(before);
    assert!(!sent.is_empty());
    for (_, held) in &sent {
        assert!(
            held.contains("P-MARKER") && held.contains("N-MARKER") && !held.contains("D-MARKER"),
            "{held}"
        );
    }
    assert_ne!(id, s);
    assert_eq!(session_of(&lines, "init"), id);
    assert_eq!(session_of(&lines, "result"), id);
    assert!(lines.iter().any(answered));
    let fork = std::fs::read_to_string(session_file(&config, &id)).unwrap();
    assert!(fork.contains("P-MARKER"));
    assert!(!fork.lines().any(|line| line.contains("D-MARKER")));

    // The fork goes on plainly, without the session it came from.
    let source = session_file(&config, &s);
    let away = source.with_extension("away");
    std::fs::rename(&source, &away).unwrap();
    let before = asked_so_far();
    let (ok, lines, said) = run(turn(Some(&id), "fourth question Q-MARKER")).await;
    std::fs::rename(&away, &source).unwrap();
    assert!(ok, "{said}");
    assert_eq!(session_of(&lines, "result"), id);
    let sent = sent_since(before);
    assert!(!sent.is_empty());
    for (_, held) in &sent {
        assert!(
            held.contains("P-MARKER") && !held.contains("D-MARKER"),
            "{held}"
        );
    }

    // So does a chat turn, which sends its message and a follow-up on standard input
    // (`run_cold`): the cut holds for the follow-up too.
    let id = uuid::Uuid::new_v4().to_string();
    let mut args = turn(Some(&s), "third question L-MARKER");
    command::fork_at(&mut args, &s, &at, &id).unwrap();
    let prompt = args.pop().unwrap();
    assert_eq!(args.pop().as_deref(), Some("--"));
    args.extend(["--input-format", "stream-json", "--replay-user-messages"].map(str::to_owned));
    let before = asked_so_far();
    let (ok, lines, said) = live(
        &claude,
        &project,
        &env,
        &args,
        &prompt,
        "follow-up F-MARKER",
    )
    .await;
    assert!(ok, "{said}");
    let sent = sent_since(before);
    assert!(sent.len() >= 2, "{sent:?}");
    for (_, held) in &sent {
        assert!(
            held.contains("P-MARKER") && held.contains("L-MARKER") && !held.contains("D-MARKER"),
            "{held}"
        );
    }
    assert!(
        sent.iter().any(|(_, held)| held.contains("F-MARKER")),
        "{sent:?}"
    );
    assert_eq!(session_of(&lines, "init"), id);
    let results: Vec<_> = lines
        .iter()
        .filter(|line| line["type"] == "result")
        .collect();
    assert_eq!(results.len(), 2, "{lines:?}");
    assert!(results.iter().all(|line| line["session_id"] == id.as_str()));
    let fork = std::fs::read_to_string(session_file(&config, &id)).unwrap();
    assert!(fork.contains("F-MARKER"));
    assert!(!fork.lines().any(|line| line.contains("D-MARKER")));

    // A reply the session does not have, or a session that is not there, asks nothing.
    let unknown = || uuid::Uuid::new_v4().to_string();
    for (resume, at) in [(s.clone(), unknown()), (unknown(), at.clone())] {
        let mut args = turn(Some(&resume), "fifth question");
        command::fork_at(&mut args, &resume, &at, &unknown()).unwrap();
        let before = asked_so_far();
        let (ok, _, said) = run(args).await;
        assert!(!ok, "{said}");
        assert_eq!(asked_so_far(), before, "{said}");
    }
    assert!(asked.lock().unwrap().iter().all(|(keyed, _)| *keyed));
    server.abort();
}

#[tokio::test]
async fn multi_token_secret_redaction_holds_back_split_prefixes_and_protects_protocol_fields() {
    let secret = "cap_token_7f9a2b4c6d8e013579bdf2468ace";
    let overlap_short = "sk-live-123";
    let overlap_long = "sk-live-123456789";
    let tokens = vec![
        secret.to_owned(),
        overlap_short.to_owned(),
        overlap_long.to_owned(),
    ];

    let frames = [
        // Normal text + split secret across 3 deltas + trailing normal text.
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello there! Key="}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":&secret[..10]}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":&secret[10..23]}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":format!("{} done. ", &secret[23..])}}}),
        // Overlapping prefix `sk-live-123` followed by `456789` must redact the full long secret, leaving no `456789` suffix.
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Next="}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"sk-live-123"}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"456789!"}}}),
        // False-alarm prefix `cap_` followed by non-matching text flushes cleanly on divergence and stop.
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":" Also cap_"}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"tain."}}}),
        json!({"type":"stream_event","event":{"type":"content_block_stop","index":0}}),
        // Protocol fields `stop_reason` and `reasoning_output_tokens` stay intact.
        json!({
            "type": "result",
            "subtype": "success",
            "stop_reason": "end_turn",
            "result": format!("Final {secret}"),
            "usage": {"input_tokens": 12, "output_tokens": 8, "reasoning_output_tokens": 4}
        }),
    ];
    let raw = frames
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let (tx, mut rx) = mpsc::channel(32);
    let summary = stream::pump(raw.as_bytes(), "output", tx, "claude".into(), tokens, None)
        .await
        .unwrap();
    assert!(summary.terminal_success);

    let mut streamed_text = String::new();
    let mut final_result = None;
    while let Some((_, ev)) = rx.recv().await {
        let serialized = ev.to_string();
        assert!(!serialized.contains(secret), "leaked secret: {serialized}");
        assert!(
            !serialized.contains(overlap_short),
            "leaked overlap: {serialized}"
        );
        assert!(
            !serialized.contains("456789"),
            "leaked tail of longer overlapping secret: {serialized}"
        );
        if ev["type"] == "stream_event"
            && ev["event"]["type"] == "content_block_delta"
            && ev["event"]["delta"]["type"] == "text_delta"
        {
            streamed_text.push_str(ev["event"]["delta"]["text"].as_str().unwrap());
        } else if ev["type"] == "result" {
            final_result = Some(ev);
        }
    }
    assert_eq!(
        streamed_text,
        "Hello there! Key=[REDACTED_CAPABILITY] done. Next=[REDACTED_CAPABILITY]! Also cap_tain."
    );
    let res = final_result.expect("expected result event");
    assert_eq!(res["stop_reason"], "end_turn");
    assert_eq!(res["result"], "Final [REDACTED_CAPABILITY]");
    let usage = stream::terminal_usage(&res).expect("expected terminal_usage");
    assert_eq!(usage["usage"]["reasoning_output_tokens"], 4);
}

#[tokio::test]
async fn claude_answers_a_follow_up_replayed_before_the_result_with_that_one_result() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let (calls_tx, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let served_once = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let lease = {
        let served = served_once.clone();
        crate::tool_proxy::ToolLease::start(
            json!([]),
            std::sync::Arc::new(move |_name, body| {
                let _ = calls_tx.send(body.clone());
                let served = served.clone();
                Box::pin(async move {
                    if body["wait"] == true {
                        if !served.swap(true, std::sync::atomic::Ordering::SeqCst) {
                            Ok(json!({
                                "receipt": "674f1c80-e5d2-4331-88f9-bfc23a1d6cf8",
                                "text": "second"
                            }))
                        } else {
                            std::future::pending().await
                        }
                    } else {
                        Ok(Value::Bool(true))
                    }
                })
            }),
            None,
        )
        .await
        .unwrap()
    };
    let mut child = tokio::process::Command::new("python3")
        .args([
            "-u",
            "-c",
            "import sys; sys.stdin.readline(); print('init_read', flush=True); sys.stdin.readline(); print('followup_read', flush=True); sys.stdin.read()",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut child_stdout = BufReader::new(child.stdout.take().unwrap());
    let input = ClaudeInput::new(
        lease.config().clone(),
        child.stdin.take().unwrap(),
        "turn 1".into(),
        false,
    );
    let (mut out_writer, out_reader) = tokio::io::duplex(8192);
    let (tx, mut events) = mpsc::channel(32);
    let ended = std::sync::Arc::new(tokio::sync::Notify::new());
    let activity = std::sync::Arc::new(tokio::sync::Notify::new());
    let pump_task = tokio::spawn(stream::pump_noting_with_activity(
        out_reader,
        "output",
        tx,
        "claude".into(),
        Vec::new(),
        None,
        Some(ended.clone()),
        Some(activity.clone()),
        Some(input),
    ));

    let mut line = String::new();
    child_stdout.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim(), "init_read");

    // Emit init so ClaudeInput fetches and writes the live follow-up to stdin.
    let init = json!({"type":"system","subtype":"init","session_id":"s-live"});
    out_writer
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    assert_eq!(calls.recv().await.unwrap(), json!({"wait": true}));
    line.clear();
    child_stdout.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim(), "followup_read");

    // Claude takes the follow-up in while a tool runs, so the replay comes before the result.
    let receipt = "674f1c80-e5d2-4331-88f9-bfc23a1d6cf8";
    let replay = json!({"type":"user","isReplay":true,"uuid":receipt});
    out_writer
        .write_all(format!("{replay}\n").as_bytes())
        .await
        .unwrap();
    assert_eq!(calls.recv().await.unwrap(), json!({"received": receipt}));

    let ended_fut = ended.notified();
    tokio::pin!(ended_fut);
    ended_fut.as_mut().enable();
    let result = json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": "both answered",
        "session_id": "s-live",
        "usage": {"input_tokens": 20, "output_tokens": 10}
    });
    out_writer
        .write_all(format!("{result}\n").as_bytes())
        .await
        .unwrap();
    // No second result comes: waiting for one would leave the turn running until Stop.
    tokio::time::timeout(Duration::from_secs(5), &mut ended_fut)
        .await
        .expect("the only result ends the turn");
    // Its stdin is closed too, so the child leaves by itself.
    tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("stdin is closed")
        .unwrap();
    drop(out_writer);

    let summary = pump_task.await.unwrap().unwrap();
    assert!(summary.terminal_success);
    let mut results = Vec::new();
    while let Some((_, ev)) = events.recv().await {
        if ev["type"] == "result" && ev.get("result").is_some() {
            results.push(ev["result"].clone());
        }
    }
    assert_eq!(results, vec![json!("both answered")]);
}

/// Codex's own Linux sandbox closes a denied folder whole, whatever is let through under it, so a
/// run's keys are shown where no rule closes a folder above them.
#[test]
fn codex_on_linux_reads_its_keys_outside_every_closed_folder() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let data = home.join("data");
    let root = data.join(LOCAL_VAULT_RUNS);
    std::fs::create_dir_all(&root).unwrap();
    // Where the Bots' folders are by default, and where they were first.
    for workspaces in [home.join("Genmubot/Bot"), data.join("bot-workspaces")] {
        let project = workspaces.join("Ann");
        std::fs::create_dir_all(&project).unwrap();
        let bubblewrap = Some(local_vault::Boundary::Bubblewrap);
        let folder = vault_view("codex", bubblewrap).unwrap().unwrap();
        let view = folder.path();
        let walls = Walls {
            paths: protected_paths(&data, &workspaces, &project).unwrap(),
            vault_root: Some(root.clone()),
            vault: Some(view.to_owned()),
            ..Walls::default()
        };
        for access in [Access::ReadOnly, Access::Workspace] {
            let profile = codex_profile(access, &walls).join(" ");
            assert!(profile.contains(&format!("{}=\"read\"", json!(view))));
            for above in view.ancestors() {
                let closed = format!("{}=\"none\"", json!(above));
                assert!(!profile.contains(&closed), "{closed} hides {view:?}");
            }
        }
        // The keys themselves are mounted there from the closed folder.
        let keys = root.join("turn/vault");
        let program = PathBuf::from("codex");
        let own = Some((keys.as_path(), view));
        let writes = Some(local_vault::Writes {
            isolated_home: None,
            state_dirs: Vec::new(),
            state_prefixes: Vec::new(),
            project: &project,
            write_project: true,
            shared: Vec::new(),
            hidden: &walls.paths,
            readable_files: Vec::new(),
            api_ports: Vec::new(),
        });
        let (_, args) =
            local_vault::command(bubblewrap, program, Some(&root), own, None, writes).unwrap();
        let mount = ["--ro-bind".as_ref(), keys.as_os_str(), view.as_os_str()];
        assert!(args.windows(3).any(|args| args == mount), "{args:?}");
    }
}

#[test]
fn protected_paths_stabilizes_walls_hash_workspace_digest_caches_and_launch_error_classifies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    // 1. Disjoint `data/` and `workspaces/`: post-Turn-1 WAL, checkpoints, and temp files in `data/`
    //    do not change `protected_paths`.
    let (data, workspaces) = (root.join("data"), root.join("workspaces"));
    let project = workspaces.join("bot-1");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let before = protected_paths(&data, &workspaces, &project).unwrap();
    assert!(before.contains(&data));
    std::fs::write(data.join("usage.sqlite3-wal"), "wal").unwrap();
    std::fs::create_dir_all(data.join("checkpoints")).unwrap();
    std::fs::write(data.join(".tmp-atomic"), "tmp").unwrap();
    let after = protected_paths(&data, &workspaces, &project).unwrap();
    assert_eq!(before, after);

    // 2. Nested `workspaces` under `data/`: pre-listed `usage.sqlite3-{wal,shm,journal}` and ignored
    //    `.tmp*` also keep `protected_paths` stable across WAL/temp churn.
    let nested_data = root.join("nested-data");
    let nested_ws = nested_data.join("bot-workspaces");
    let nested_proj = nested_ws.join("bot-1");
    std::fs::create_dir_all(&nested_proj).unwrap();
    let nested_before = protected_paths(&nested_data, &nested_ws, &nested_proj).unwrap();
    std::fs::write(nested_data.join("usage.sqlite3-wal"), "wal").unwrap();
    std::fs::write(nested_data.join("usage.sqlite3-shm"), "shm").unwrap();
    std::fs::write(nested_data.join(".tmp-999"), "tmp").unwrap();
    let nested_after = protected_paths(&nested_data, &nested_ws, &nested_proj).unwrap();
    assert_eq!(nested_before, nested_after);

    // 3. `warm_pool::workspace_digest` stays the same until an edit.
    std::fs::write(project.join("AGENTS.md"), "# V1").unwrap();
    std::fs::create_dir_all(project.join("skills")).unwrap();
    std::fs::write(project.join("skills/deploy.md"), "step 1").unwrap();
    let d1 = warm_pool::workspace_digest(&project);
    let d2 = warm_pool::workspace_digest(&project);
    assert_eq!(d1, d2);
    std::fs::write(project.join("skills/deploy.md"), "step 1 + step 2").unwrap();
    let d3 = warm_pool::workspace_digest(&project);
    assert_ne!(d1, d3);

    // 4. `launch_error` reserves `"Cannot launch "` strictly for `ErrorKind::NotFound`.
    let missing = launch_error("agent", &std::io::Error::from(std::io::ErrorKind::NotFound));
    assert!(missing.starts_with("Cannot launch agent;"));
    let denied = launch_error(
        "claude",
        &std::io::Error::from(std::io::ErrorKind::PermissionDenied),
    );
    assert!(!denied.starts_with("Cannot launch "));
    assert!(denied.contains("没有权限启动 claude"));
    let other = launch_error(
        "codex",
        &std::io::Error::other("resource temporarily unavailable"),
    );
    assert!(!other.starts_with("Cannot launch "));
    assert!(other.contains("启动 codex 失败"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires isolated Linux with Bubblewrap and user namespaces"]
async fn isolated_linux_provider_launch_rules_and_scoped_tool_calls() {
    assert!(crate::isolate_workspaces());
    let temporary = tempfile::tempdir().unwrap();
    let home = temporary.path().canonicalize().unwrap();
    let data = home.join(".genmubot/data");
    let vault = data.join("vault-runs");
    let bots = home.join("Genmubot/Bots");
    let project = bots.join("one");
    let sibling = bots.join("two");
    let sessions = data.join("api-sessions/one");
    for dir in [&vault, &project, &sibling, &sessions, &home.join(".cache")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(home.join(".cache/private"), "fixture").unwrap();
    let mut a = crate::solo_app();
    a.profile = std::sync::Arc::new(crate::service::Profile {
        home: home.clone(),
        codex: home.join(".codex"),
        claude: home.join(".claude"),
        history: None,
    });
    let choice = ModelChoice::default();
    let lease = crate::tool_proxy::fixture_lease(None).await;
    assert_eq!(
        lease
            .config()
            .call("echo", serde_json::json!({}))
            .await
            .unwrap()["tool"],
        "echo"
    );

    for (provider, access) in [
        ("codex", Access::Full),
        ("claude", Access::Full),
        ("opencode", Access::Full),
        ("gemini", Access::Full),
        ("antigravity", Access::Full),
        ("cursor", Access::Full),
        ("api", Access::Full),
        ("api", Access::ReadOnly),
    ] {
        let mut launch = account_launch(&a, &choice, provider, None, None);
        launch.access = access;
        launch.bot_id = Some("one");
        launch.data = &data;
        launch.workspaces = &bots;
        launch.managed_project = Some(&project);
        let boundary = if provider == "api" {
            local_vault::api_bridge_boundary(true, launch.access).unwrap()
        } else {
            local_vault::boundary(true, provider, launch.access, false).unwrap()
        };
        let shared = shared_project(&launch).unwrap();
        std::fs::write(shared.join("input"), "shared").unwrap();
        let mut walls = Walls {
            shared: Some(shared.clone()),
            ..Walls::default()
        };
        assert!(walls
            .prepare(
                &launch,
                &sibling,
                Some(&vault),
                boundary,
                false,
                provider == "api"
            )
            .await
            .is_err());
        walls
            .prepare(
                &launch,
                &project,
                Some(&vault),
                boundary,
                false,
                provider == "api",
            )
            .await
            .unwrap();
        let writes = os_sandbox_writes(
            &launch,
            provider,
            boundary,
            &project,
            &walls,
            None,
            None,
            (provider == "api").then_some(&sessions),
            (provider == "gemini").then_some(&sessions),
        );
        let (program, args) =
            local_vault::command(boundary, "/bin/sh".into(), Some(&vault), None, None, writes)
                .unwrap();
        assert!(
            std::process::Command::new(program)
                .args(args)
                .args([
                    "-ec",
                    r#"
            test ! -e "$sibling"
            test ! -e "$HOME/.cache/private"
            test ! -e "$vault"
            echo ok > "$HOME/.cache/local"
            test "$(cat "$shared/input")" = shared
            if [ "$read_only" = true ]; then
                if touch "$shared/new" 2>/dev/null; then exit 1; fi
                if touch "$project/new" 2>/dev/null; then exit 1; fi
            else
                echo ok > "$project/result"
            fi
        "#
                ])
                .env("HOME", &home)
                .env("project", &project)
                .env("shared", &shared)
                .env("read_only", (access == Access::ReadOnly).to_string())
                .env("vault", &vault)
                .env("sibling", &sibling)
                .status()
                .unwrap()
                .success(),
            "{provider} {access:?}"
        );
        assert!(!home.join(".cache/local").exists());
    }
}
