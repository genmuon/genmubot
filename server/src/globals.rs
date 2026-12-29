//! One backend will serve many people, so what belongs to a person lives in
//! their `App`, never in the process. This test keeps it that way: every process-wide `static`,
//! `thread_local!` and read of the home or the CLIs' folders from the environment must be on
//! `ALLOWED`, saying why it is nobody's in particular.
use std::{collections::BTreeSet, fs, path::Path};

/// (file under `src/`, what was found, why it is not one person's).
const ALLOWED: &[(&str, &str, &str)] = &[
    ("approvals/permission.rs", "static WAITERS", "Holds nothing: a wake only has each waiting run read its own card again."),
    ("attachments/workspace_files.rs", "static SHARED", "Whether this process is the team service, which serves everyone: set once at start, like its umask."),
    ("backup.rs", "service::home()", "The personal desktop's backups, found at startup; in the team service a member's are their Tenant's."),
    ("backup.rs", "static BACKUP_LOCK", "Personal desktop backup lock; backup routes reject team mode at the top of every handler."),
    ("backup.rs", "static DIR_SIZE_CACHE", "Personal desktop backup directory-size cache keyed by path and mtime; backup routes reject team mode."),
    ("backup.rs", "static FAILED", "Keyed by backup folder; holds when the last daily copy there failed and one of a few fixed reasons, nothing of what was copied."),
    ("backup.rs", "static LIST_IN_FLIGHT", "Personal desktop backup listing coalescer; backup routes reject team mode."),
    ("backup.rs", "static RENAMES_LEFT", "Tests only."),
    ("backup.rs", "thread_local!", "Tests only."),
    ("bot_config.rs", "static ALLOWED", "A fixed list built once from the code."),
    ("bot_config.rs", "static CACHE", "Keyed by absolute path and file stamp (bypassed under shared_fs); caches only static personality label."),
    ("bot_config.rs", "static SOUL_CACHE_REV", "Monotonic invalidation counter bumped on soul cache writes; holds no user data."),
    ("bot_workbench/threads.rs", "home_dir(", "Function name `remove_thread_home_dir` removes a conversation's own home, never the process env's."),
    ("cat.rs", "static BASE", "Reverse Traditional-to-Simplified dictionary built from shipped locale files; the same words for everyone."),
    ("cat.rs", "static CACHE", "Parsed manual sections cached by (Edition, language, extra_manual_registered); contains no user data."),
    ("cat.rs", "static EXTRA_MANUAL", "The build's manual addendum, registered once at startup by the binary that links it; the same text for everyone."),
    ("cat.rs", "static MANUAL", "The cat's manual, unpacked once; the same text for everyone."),
    ("cat.rs", "static WITH_EXTRA", "Reverse Traditional-to-Simplified dictionary including startup extension words; holds no user state."),
    ("bridge_extras/web.rs", "static LOOPBACK_CLIENT", "The same client for tests that call a loopback server; the tools never ask for it."),
    ("bridge_extras/web.rs", "static PUBLIC_CLIENT", "An HTTP client with no cookies and no kept connections; keys travel with each request."),
    ("bridge_extras/web.rs", "static SEARCH_CLIENT", "A pooled HTTPS client for fixed public search APIs with no cookies; search keys travel per request."),
    ("channels.rs", "static HTTP", "An HTTP client holds no one's state."),
    ("channels/telegram.rs", "static HTTP", "An HTTP client holds no one's state."),
    ("checkpoints.rs", "static LIVE", "Keyed by task UUID, read only for a task already found in the asker's own database."),
    ("computer/agent.rs", "static NAME", "This computer's own name; computer use is one per desktop and off in team mode."),
    ("computer/agent.rs", "static SEND_PAUSE", "Computer use is one per desktop and off in team mode."),
    ("computer/direct.rs", "static GOING", "Computer use is one per desktop and off in team mode."),
    ("computer/direct.rs", "static OFFERS", "Computer use is one per desktop and off in team mode."),
    ("computer/direct.rs", "static SESSION", "Computer use is one per desktop and off in team mode."),
    ("computer/files.rs", "static UPLOADS", "Computer use is one per desktop and off in team mode."),
    ("computer/terminal.rs", "static NEXT", "This computer's shells: never offered in team mode (`offered`)."),
    ("computer/terminal.rs", "static SAID", "This computer's shells: never offered in team mode (`offered`)."),
    ("computer/terminal.rs", "static SHELLS", "This computer's shells: never offered in team mode (`offered`)."),
    ("computer/terminal.rs", "var(\"HOME\")", "This computer's own shell starts in the account's home; never offered in team mode."),
    ("computer/windows.rs", "static FORMAT", "Cached Win32 clipboard format atom on this desktop."),
    ("computer/windows.rs", "static HELD", "Windows input on this desktop."),
    ("computer/windows.rs", "static INPUT_STATE", "Windows input on this desktop."),
    ("computer/windows.rs", "static MEMORY", "Windows input on this desktop."),
    ("computer/windows.rs", "thread_local!", "Windows input on this desktop."),
    ("computer/windows_bot.rs", "static BUSY", "Windows desktop only."),
    ("computer/windows_bot.rs", "static SCRIPT", "Windows desktop only."),
    ("computer/windows_bot.rs", "static SEEN", "Windows desktop only."),
    ("credentials.rs", "service::home()", "Where the personal version keeps its own `op`; the team service runs `op` in the person's sandbox job."),
    ("credentials.rs", "static CACHE", "Keyed by resolved `op` path with a short TTL; caches only whether the binary is absent."),
    ("credentials.rs", "static OP_CLIENT", "An HTTP client holds no one's state."),
    ("http_client.rs", "static CLIENT", "An HTTP client holds no one's state."),
    ("islands.rs", "static CLIENTS", "HTTP clients hold no one's state."),
    ("bootstrap.rs", "service::home()", "The process's own crash reports, at startup."),
    ("lib.rs", "static ACTIVE_BUNDLE", "Edition extension bundle registered once at process startup; contains no per-user state."),
    ("lib.rs", "static OSS", "Pure OSS fallback extension bundle; stateless default hooks."),
    ("local_chats/sources.rs", "static HEADS", "Keyed by absolute path and the file's size and time; each person's folders are their own paths."),
    ("mail/mailbox.rs", "static READ", "Keyed like IDLE, with a process-local authentication tag (`read_key`)."),
    ("mail/routes.rs", "static CHANGES", "Keyed by mailbox island UUID, read for islands in the asker's own database."),
    ("mail/transport.rs", "static CACHE_TAG_KEY", "Randomness generated by the process, independent of all accounts. Only authenticates cache keys."),
    ("mail/transport.rs", "static IDLE", "Keyed by server, user and a process-local tag of the secret. Only the same credentials can reuse a session."),
    ("reactions.rs", "static LOOKED", "Keyed by Bot UUID: when that Bot last looked."),
    ("readiness.rs", "static CACHE", "Keyed by CLI binary path with a short TTL; caches only whether host CLIs are installed."),
    ("report.rs", "static TEST_RECEIVER", "Tests only."),
    ("report.rs", "thread_local!", "Tests only."),
    ("runner/command.rs", "static CACHE", "Keyed by CLI binary identity with a short TTL; caches only host CLI plugin capability."),
    ("runner/command.rs", "static OWNER_HOST_CACHE", "Keyed by DNS hostname with a short TTL and bounded capacity; caches only public DNS IP resolutions."),
    ("runner/local_vault.rs", "static CACHE", "Keyed by CLI binary identity with a short TTL; caches only host CLI version checks."),
    ("service.rs", "home_dir(", "`home` itself, read by `Profile::from_env` and startup."),
    ("search.rs", "static REBUILDING", "Held while one chat index is rebuilt, so they take turns; it holds no data."),
    ("service.rs", "static PATH_OVERLAY", "In-process CLI PATH overlay replacing set_var(PATH); host-wide tools only, no user data."),
    ("service.rs", "static SHELL_PROXY", "The proxy the computer account's login shell exports, read with its PATH; host network settings, no user data."),
    ("service.rs", "static TERMINAL_PATH_IN_FLIGHT", "Single-flight guard for login-shell PATH probe at process startup."),
    ("service.rs", "static TERMINAL_PATH_READY", "Process-wide watch channel signalling startup login-shell PATH probe completion."),
    ("settings.rs", "static EXTRA_OPENED", "The build's own dictionaries, each opened once; the same words for everyone."),
    ("settings.rs", "static EXTRA_WORDS", "The build's own dictionaries, registered once at startup by the binary that links it; the same words for everyone."),
    ("settings.rs", "static LANGUAGE_EPOCH", "Monotonic invalidation counter bumped on language writes; per-App cached values stay inside each App."),
    ("settings.rs", "static OPENED", "The dictionaries shipped in the program, each opened once."),
    ("skills.rs", "static CACHE", "Keyed by canonical skill file path and file stamp; each person's folders are their own paths."),
    ("space/sheet.rs", "static TRAILS", "Keyed by absolute path, read only after the asker may write that file; what it holds goes back into that same file."),
    ("turn_engine.rs", "static HINT", "Whether this server's PATH has python3 or node: a fact about the machine, the same for everyone."),
    ("usage.rs", "static CONTEXT_WINDOWS", "Public LiteLLM model context-window catalog; contains no user data."),
    ("usage.rs", "static SILENT", "Keyed by computer UUID: which of the owner's desktops did not answer."),
    ("usage.rs", "static THEIRS", "Keyed by computer UUID: each desktop's last report."),
    ("usage/scan.rs", "service::home()", "Runs inside the person's own sandbox, whose HOME is theirs."),
    ("virtual_browser/mod.rs", "static AVAILABLE", "Host browser executable discovery, shared across the machine."),
];

/// Reads of where a person's things are. `Profile::from_env` is the one place they belong.
const ENV: &[&str] = &[
    "home_dir(",
    "service::home()",
    "set_var(",
    "remove_var(",
    "var_os(\"HOME\")",
    "var(\"HOME\")",
    "var_os(\"CODEX_HOME\")",
    "var_os(\"CLAUDE_CONFIG_DIR\")",
    "var_os(\"GENMUBOT_LOCAL_CHATS_HOME\")",
];

/// `static NAME:` on the line, not `'static`.
fn statics(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (at, _) in line.match_indices("static ") {
        if line[..at].ends_with(|c: char| c == '\'' || c.is_alphanumeric() || c == '_') {
            continue;
        }
        let rest = &line[at + "static ".len()..];
        let rest = rest.strip_prefix("mut ").unwrap_or(rest);
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
            .collect();
        if !name.is_empty() && rest[name.len()..].trim_start().starts_with(':') {
            found.push(format!("static {name}"));
        }
    }
    found
}

fn scan(dir: &Path, root: &Path, found: &mut BTreeSet<(String, String)>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            scan(&path, root, found);
            continue;
        }
        if !name.ends_with(".rs") || name == "tests.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        if name == "globals.rs" {
            continue;
        }
        let file = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        for line in fs::read_to_string(&path).unwrap().lines() {
            let code = line.trim_start();
            let declaration = code.strip_prefix("pub(crate) ").unwrap_or(code);
            // Inline unit tests are at the end. An external module may be declared anywhere.
            if declaration.starts_with("mod tests {") {
                break;
            }
            if declaration.starts_with("mod tests;") || code.starts_with("//") {
                continue;
            }
            let mut keys = statics(code);
            if code.contains("thread_local!") {
                keys.push("thread_local!".into());
            }
            keys.extend(
                ENV.iter()
                    .filter(|n| code.contains(*n))
                    .map(|n| n.to_string()),
            );
            found.extend(keys.into_iter().map(|key| (file.clone(), key)));
        }
    }
}

#[test]
fn external_test_modules_do_not_hide_production_code() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("regular.rs"),
        "#[cfg(test)]\nmod tests;\nstatic PRODUCTION: u8 = 0;\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("visible.rs"),
        "#[cfg(test)]\npub(crate) mod tests;\nstatic PRODUCTION: u8 = 0;\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("inline.rs"),
        "#[cfg(test)]\nmod tests {\n    static FIXTURE: u8 = 0;\n}\n",
    )
    .unwrap();
    let mut found = BTreeSet::new();
    scan(dir.path(), dir.path(), &mut found);
    assert_eq!(
        found,
        BTreeSet::from([
            ("regular.rs".into(), "static PRODUCTION".into()),
            ("visible.rs".into(), "static PRODUCTION".into()),
        ])
    );
}

#[test]
fn nothing_of_one_persons_is_kept_for_the_whole_process() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeSet::new();
    scan(&root, &root, &mut found);
    let allowed: BTreeSet<(String, String)> = ALLOWED
        .iter()
        .map(|(file, key, _)| (file.to_string(), key.to_string()))
        .collect();
    let new: Vec<_> = found.difference(&allowed).collect();
    let gone: Vec<_> = allowed.difference(&found).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "Put what is one person's in their App, or say on ALLOWED why it is nobody's.\nNot on ALLOWED: {new:#?}\nOn ALLOWED but gone: {gone:#?}"
    );
}
