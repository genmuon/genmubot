use serde_json::{json, Value};

/// The command a shell wrapper such as Codex's `/bin/zsh -lc '…'` runs; None when its quoting
/// can't be read plainly.
fn unwrapped(command: &str) -> Option<&str> {
    let command = command.trim();
    ["/bin/zsh -lc ", "/bin/bash -lc ", "zsh -lc ", "bash -lc "]
        .into_iter()
        .find_map(|shell| command.strip_prefix(shell))
        .map_or(Some(command), |args| {
            args.strip_prefix('\'')
                .and_then(|inner| inner.strip_suffix('\''))
                .or_else(|| args.strip_prefix('"')?.strip_suffix('"'))
        })
}

/// The first line of `text` in at most `max` characters; `tail` keeps the end, where a path
/// has its file's name.
fn clip(text: &str, max: usize, tail: bool) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let count = line.chars().count();
    Some(if count <= max {
        line.to_owned()
    } else if tail {
        format!("…{}", line.chars().skip(count - max).collect::<String>())
    } else {
        format!("{}…", line.chars().take(max).collect::<String>())
    })
}

/// What a tool call works on, for one line of the chat's step list: the file, the command, the
/// search, the connector request without its query, the Bot or the question. Nothing else of
/// its input leaves the server.
fn brief(name: &str, input: &Value) -> Option<String> {
    let text = |key: &str| input[key].as_str().filter(|text| !text.trim().is_empty());
    if let Some(connector) = text("connector") {
        let what = text("path")
            .map(|path| path.split('?').next().unwrap_or(path))
            .or(text("tool"));
        let parts = [Some(connector), text("method"), what];
        let line = parts.into_iter().flatten().collect::<Vec<_>>().join(" ");
        return clip(&line, 100, false);
    }
    match name.rsplit("__").next() {
        Some("ask_user") => return clip(input["questions"][0]["question"].as_str()?, 100, false),
        Some("bot_ask") => return clip(text("bot")?, 60, false),
        Some("Grep" | "Glob" | "grep" | "glob") => return clip(text("pattern")?, 100, false),
        _ => {}
    }
    for key in [
        "file_path",
        "filePath",
        "notebook_path",
        "path",
        "AbsolutePath",
        "TargetFile",
    ] {
        if let Some(path) = text(key) {
            return clip(path, 80, true);
        }
    }
    let command = match &input["command"] {
        Value::Array(words) => Some(
            words
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        other => other.as_str().or(text("CommandLine")).map(str::to_owned),
    };
    if let Some(command) = command.filter(|command| !command.trim().is_empty()) {
        return clip(unwrapped(&command).unwrap_or(&command), 100, false);
    }
    let found = ["pattern", "query", "url", "description", "prompt"]
        .into_iter()
        .find_map(text)?;
    clip(found.split('?').next().unwrap_or(found), 100, false)
}

/// The brief of a tool call in any engine's shape: Claude's tool_use (and the engines retold as
/// it), or Codex's items.
pub(super) fn step_brief(block: &Value) -> Option<String> {
    let parsed = |value: &Value| match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    };
    match block["type"].as_str()? {
        "tool_use" | "server_tool_use" => brief(
            block["name"].as_str().unwrap_or(""),
            &parsed(&block["input"]),
        ),
        "mcp_tool_call" => brief(
            block["tool"].as_str().unwrap_or(""),
            &parsed(&block["arguments"]),
        ),
        "command_execution" => brief("", &json!({"command": block["command"]})),
        "web_search" => clip(block["query"].as_str()?, 100, false),
        "file_change" => {
            let changes = block["changes"].as_array()?;
            let first = clip(changes.first()?["path"].as_str()?, 80, true)?;
            Some(match changes.len() {
                1 => first,
                more => format!("{first} +{}", more - 1),
            })
        }
        _ => None,
    }
}

/// One line saying why a tool call failed: the last line it printed, which is usually the error.
pub(super) fn failure(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(error) => error.get("message")?.as_str()?.to_owned(),
        _ => return None,
    };
    let text = text
        .replace("<tool_use_error>", "")
        .replace("</tool_use_error>", "");
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    // Claude starts a failed command's output with its exit code, which says little.
    let line = lines
        .iter()
        .rev()
        .find(|line| !line.starts_with("Exit code"))
        .or(lines.first())?;
    clip(line, 140, false)
}

// Show the kind of a check, never its arguments or terminal output. A compound shell command may
// exit successfully even if its check failed, so only direct invocations are evidence.
fn command_kind(command: &str) -> Option<String> {
    let command = unwrapped(command)?;
    if command.contains([
        '\n', '\r', ';', '|', '&', '<', '>', '$', '`', '\\', '(', ')', '#',
    ]) {
        return None;
    }
    let mut words = command.split_ascii_whitespace();
    let exe = words.next()?;
    let sub = words.next();
    if sub.into_iter().chain(words.clone()).any(|arg| {
        matches!(
            arg.trim_matches(['\'', '"']),
            "--help"
                | "-h"
                | "--version"
                | "-V"
                | "--dry-run"
                | "--list"
                | "--collect-only"
                | "--no-run"
                | "--if-present"
        )
    }) {
        return None;
    }
    let check = match (exe, sub) {
        ("cargo", Some("test")) => Some("cargo test"),
        ("cargo", Some("check")) => Some("cargo check"),
        ("cargo", Some("build")) => Some("cargo build"),
        ("cargo", Some("clippy")) => Some("cargo clippy"),
        ("cargo", Some("fmt")) if words.any(|arg| arg == "--check") => Some("cargo fmt --check"),
        ("go", Some("test")) => Some("go test"),
        ("go", Some("vet")) => Some("go vet"),
        ("swift", Some("test")) => Some("swift test"),
        ("swift", Some("build")) => Some("swift build"),
        ("dotnet", Some("test")) => Some("dotnet test"),
        ("dotnet", Some("build")) => Some("dotnet build"),
        ("pytest", _) => Some("pytest"),
        ("python" | "python3", Some("-m")) if words.next() == Some("pytest") => {
            Some("python -m pytest")
        }
        (
            "npm" | "pnpm" | "yarn" | "bun",
            Some("run" | "test" | "lint" | "check" | "typecheck" | "build"),
        ) => {
            let verb = if sub == Some("run") {
                words.next()?
            } else {
                sub?
            };
            if matches!(verb, "test" | "lint" | "check" | "typecheck" | "build") {
                let run = if sub == Some("run") { " run" } else { "" };
                return Some(format!("{exe}{run} {verb}"));
            }
            None
        }
        ("gh", Some("pr"))
            if words.next() == Some("create")
                && !words.any(|arg| matches!(arg.trim_matches(['\'', '"']), "--web" | "-w")) =>
        {
            Some("gh pr create")
        }
        _ => None,
    }?;
    Some(check.to_owned())
}

pub fn github_pull(url: &str) -> Option<(&str, u64)> {
    if url.len() > 250 {
        return None;
    }
    let path = url.strip_prefix("https://github.com/")?;
    let (repo, number) = path.split_once("/pull/")?;
    let (owner, name) = repo.split_once('/')?;
    if !crate::bot_pulls::part(owner, b"") || !crate::bot_pulls::part(name, b"._") {
        return None;
    }
    let id = number.parse::<u64>().ok().filter(|&n| n > 0)?;
    (id.to_string() == number).then_some((repo, id))
}

pub(super) fn command_result(item: &Value) -> Option<Value> {
    let command = command_kind(item["command"].as_str()?)?;
    let code = item["exit_code"].as_i64()?;
    if command == "gh pr create" {
        if code != 0 || item["status"] != "completed" {
            return None;
        }
        let url = item["aggregated_output"]
            .as_str()?
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())?;
        github_pull(url)?;
        Some(json!({"pull":url}))
    } else if code != 0 || item["status"] == "completed" {
        Some(json!({"check":command, "passed":code == 0, "exit_code":code}))
    } else {
        None
    }
}

pub(super) fn shell_call(block: &Value) -> Option<String> {
    if !matches!(block["name"].as_str(), Some("Bash" | "bash" | "PowerShell")) {
        return None;
    }
    let input = &block["input"];
    // A background tool result acknowledges the launch before the command finishes.
    if input["run_in_background"] == true {
        return None;
    }
    command_kind(input["command"].as_str()?).filter(|command| *command != "gh pr create")
}

pub fn github_created(path: &str, result: &Value) -> Option<String> {
    if result["status"] != 201 {
        return None;
    }
    let requested = path.strip_prefix("/repos/")?.strip_suffix("/pulls")?;
    let url = result["data"]["html_url"].as_str()?;
    let (repo, id) = github_pull(url)?;
    if !repo.eq_ignore_ascii_case(requested) || result["data"]["number"].as_u64()? != id {
        return None;
    }
    Some(url.to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::slim_output;
    use serde_json::json;

    #[test]
    fn chat_distinguishes_background_shell_receipts_from_synchronous_checks() {
        for name in ["Bash", "PowerShell"] {
            for (background, is_error, expected_check) in [
                (Some(true), false, None),
                (Some(false), false, Some("cargo test")),
                (None, true, Some("cargo test")),
            ] {
                let mut input = json!({"command":"cargo test private_filter"});
                if let Some(background) = background {
                    input["run_in_background"] = json!(background);
                }
                let call = slim_output(json!({
                    "type":"assistant", "message":{"content":[{
                        "type":"tool_use", "id":"shell-1", "name":name, "input":input
                    }]}
                }));
                let call = &call["message"]["content"][0];
                assert_eq!(call["name"], name);
                assert_eq!(call["id"], "shell-1");
                assert_eq!(call["result_check"].as_str(), expected_check, "{name}");

                let result = slim_output(json!({
                    "type":"user", "message":{"content":[{
                        "type":"tool_result", "tool_use_id":"shell-1", "is_error":is_error,
                        "content":"private output"
                    }]}
                }));
                let mut kept = json!({
                    "type":"tool_result", "tool_use_id":"shell-1", "is_error":is_error
                });
                if is_error {
                    kept["failure"] = json!("private output");
                }
                assert_eq!(result["message"]["content"][0], kept);
            }
        }
    }

    #[test]
    fn a_tool_call_keeps_one_short_line_of_what_it_works_on_and_why_it_failed() {
        let call = |name: &str, input: serde_json::Value| {
            let slim = slim_output(json!({"type":"assistant","message":{"content":[{
                "type":"tool_use","id":"1","name":name,"input":input
            }]}}));
            slim["message"]["content"][0]["brief"].clone()
        };
        let long = format!("/work/{}/main.rs", "deep/".repeat(30));
        assert_eq!(
            call("Read", json!({"file_path":long})),
            json!(format!("…{}", &long[long.len() - 80..]))
        );
        assert_eq!(
            call("Grep", json!({"pattern":"fn main","path":"src"})),
            "fn main"
        );
        assert_eq!(
            call("Bash", json!({"command":"cargo test\nsecond line"})),
            "cargo test"
        );
        assert_eq!(
            call(
                "mcp__genmubot__connector_request",
                json!({"connector":"github","method":"GET","path":"/repos/a/b?token=x","body":{"secret":"s"}})
            ),
            "github GET /repos/a/b"
        );
        assert_eq!(
            call(
                "mcp__genmubot__ask_user",
                json!({"questions":[{"question":"哪个？","options":[]}]})
            ),
            "哪个？"
        );
        assert_eq!(
            call(
                "mcp__genmubot__bot_ask",
                json!({"bot":"小张","task":"long"})
            ),
            "小张"
        );
        assert!(call("TodoWrite", json!({"todos":[]})).is_null());
        let clipped = call("Bash", json!({"command":"x".repeat(300)}));
        assert_eq!(clipped.as_str().unwrap().chars().count(), 101);

        // Codex: a shell wrapper is unwrapped; a failed command says its last line.
        let item = slim_output(json!({"type":"item.completed","item":{
            "type":"command_execution","id":"c","command":"/bin/zsh -lc 'npm run lint'",
            "aggregated_output":"> lint\nerror: 3 problems\n","exit_code":1,"status":"failed"
        }}));
        assert_eq!(item["item"]["brief"], "npm run lint");
        assert_eq!(item["item"]["failed"], true);
        assert_eq!(item["item"]["failure"], "error: 3 problems");
        assert!(item["item"].get("aggregated_output").is_none());
        let files = slim_output(json!({"type":"item.completed","item":{
            "type":"file_change","id":"f","status":"completed",
            "changes":[{"path":"a.rs","kind":"update"},{"path":"b.rs","kind":"add"}]
        }}));
        assert_eq!(files["item"]["brief"], "a.rs +1");
        assert!(files["item"].get("failed").is_none());

        let result = slim_output(json!({"type":"user","message":{"content":[{
            "type":"tool_result","tool_use_id":"1","is_error":true,
            "content":[{"type":"text","text":"<tool_use_error>File does not exist.</tool_use_error>"}]
        }]}}));
        assert_eq!(
            result["message"]["content"][0]["failure"],
            "File does not exist."
        );
    }
}
