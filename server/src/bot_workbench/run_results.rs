use serde_json::{json, Value};

/// The command a shell wrapper such as Codex's `/bin/zsh -lc '…'` runs; None when its quoting
/// can't be read plainly.
pub(super) fn unwrapped(command: &str) -> Option<&str> {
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

/// Strip internal server container/bot-workspace prefixes so step lists show
/// clean workspace-relative paths instead of `/srv/.../bots/<uuid>/...`.
pub(crate) fn friendly_step_path(path: &str) -> &str {
    for marker in ["/bots/", "/bot-workspaces/"] {
        if let Some(pos) = path.find(marker) {
            let after_marker = &path[pos + marker.len()..];
            if let Some(slash) = after_marker.find('/') {
                let id = &after_marker[..slash];
                let rest = &after_marker[slash + 1..];
                if !id.is_empty() && !rest.is_empty() {
                    return rest;
                }
            }
        }
    }
    path
}

/// Unwrap Antigravity's `call_mcp_tool` wrapper into the standard `mcp__<server>__<tool>`
/// name and parsed argument object understood by all step/connector formatters.
pub(crate) fn unwrap_mcp_call(name: &str, input: &Value) -> Option<(String, Value)> {
    if name != "call_mcp_tool" {
        return None;
    }
    let tool = input["ToolName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let server = input["ServerName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let unwrapped_name = match server {
        Some(server) if !tool.starts_with("mcp__") => format!("mcp__{server}__{tool}"),
        _ => tool.to_owned(),
    };
    let args = match &input["Arguments"] {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| json!({})),
        Value::Object(_) => input["Arguments"].clone(),
        _ => json!({}),
    };
    Some((unwrapped_name, args))
}

/// Rewrite broken server/container `file://` markdown links (e.g. Antigravity's
/// `[skill.md](file:///srv/.../bots/<uuid>/skills/skill.md)`)
/// into readable inline code while leaving normal web links and local desktop paths intact.
pub(super) fn strip_container_file_links(text: &str) -> String {
    if !text.contains("](file://") {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' && (i == 0 || bytes[i - 1] != b'!') {
            if let Some(close_bracket) = text[i + 1..].find("](file://") {
                let label_end = i + 1 + close_bracket;
                let label = &text[i + 1..label_end];
                if !label.contains('\n') && !label.contains('[') {
                    let url_start = label_end + 2; // points at "file://"
                    if let Some(close_paren) = text[url_start..].find(')') {
                        let url_end = url_start + close_paren;
                        let url = &text[url_start..url_end];
                        let path = url.strip_prefix("file://").unwrap_or("");
                        let is_container_path = !url.contains('\n')
                            && (path.starts_with("/srv/")
                                || path.starts_with("/var/lib/genmubot")
                                || path.contains("/tenants/")
                                || path.contains("/bot-workspaces/"));
                        if is_container_path {
                            let clean = label.trim().trim_matches('`');
                            if clean.is_empty() {
                                let rel =
                                    friendly_step_path(path.split('#').next().unwrap_or(path));
                                out.push('`');
                                out.push_str(rel);
                                out.push('`');
                            } else {
                                out.push('`');
                                out.push_str(clean);
                                out.push('`');
                            }
                            i = url_end + 1;
                            continue;
                        }
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// The path under any engine's tool input key.
pub(super) fn input_path(input: &Value) -> Option<&str> {
    const KEYS: [&str; 9] = [
        "file_path",
        "filePath",
        "notebook_path",
        "path",
        "Path",
        "AbsolutePath",
        "TargetFile",
        "DirectoryPath",
        "SearchPath",
    ];
    KEYS.into_iter()
        .find_map(|key| input[key].as_str().filter(|s| !s.trim().is_empty()))
}

/// Extract a workspace-relative path from common tool input keys.
pub(crate) fn step_path(input: &Value) -> Option<&str> {
    input_path(input).map(friendly_step_path)
}

/// Extract a command string from common tool input keys (`command` string/array or `CommandLine`).
pub(crate) fn extract_command(input: &Value) -> Option<String> {
    let raw = match &input["command"] {
        Value::Array(words) => Some(
            words
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        other => other
            .as_str()
            .filter(|cmd| !cmd.trim().is_empty())
            .or_else(|| input["CommandLine"].as_str())
            .map(str::to_owned),
    };
    raw.filter(|cmd| !cmd.trim().is_empty())
}

/// Strip `<tool_use_error>` tags and parse an optional leading `Exit code N`.
pub(crate) fn clean_tool_error(text: &str) -> (String, Option<i64>) {
    let cleaned = text
        .replace("<tool_use_error>", "")
        .replace("</tool_use_error>", "");
    let trimmed = cleaned.trim();
    let exit_code = trimmed
        .lines()
        .next()
        .and_then(|first| first.trim().strip_prefix("Exit code "))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|num| num.parse::<i64>().ok());
    (trimmed.to_owned(), exit_code)
}

/// What a tool call works on, for one line of the chat's step list: the file, the command, the
/// search, the connector request without its query, the Bot or the question. Nothing else of
/// its input leaves the server.
fn brief(name: &str, input: &Value) -> Option<String> {
    if let Some((unwrapped_name, unwrapped_args)) = unwrap_mcp_call(name, input) {
        return brief(&unwrapped_name, &unwrapped_args);
    }
    if super::plan_tool(name) {
        return None;
    }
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
        Some("Grep" | "Glob" | "grep" | "glob" | "grep_search") => {
            if let Some(pat) = text("pattern").or_else(|| text("Query")) {
                return clip(pat, 100, false);
            }
        }
        _ => {}
    }
    if let Some(path) = step_path(input) {
        return clip(path, 80, true);
    }
    if let Some(command) = extract_command(input) {
        return clip(unwrapped(&command).unwrap_or(&command), 100, false);
    }
    if let Some(found) = [
        "pattern",
        "query",
        "Query",
        "url",
        "Url",
        "description",
        "prompt",
    ]
    .into_iter()
    .find_map(text)
    {
        return clip(found.split('?').next().unwrap_or(found), 100, false);
    }
    if let Some(rest) = name.strip_prefix("mcp__") {
        let mut parts = rest.splitn(2, "__");
        let server = parts.next().unwrap_or("");
        let tool = parts.next().unwrap_or("");
        if !tool.is_empty() {
            let label = if server.is_empty() || server == "genmubot" {
                tool.to_owned()
            } else {
                format!("{server}: {tool}")
            };
            return clip(&label, 100, false);
        }
    }
    None
}

/// A tool call's input, which some engines send as JSON text.
pub(super) fn parsed_input(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

/// The brief of a tool call in any engine's shape: Claude's tool_use (and the engines retold as
/// it), or Codex's items.
pub(crate) fn step_brief(block: &Value) -> Option<String> {
    match block["type"].as_str()? {
        "tool_use" | "server_tool_use" => brief(
            block["name"].as_str().unwrap_or(""),
            &parsed_input(&block["input"]),
        ),
        "mcp_tool_call" => brief(
            block["tool"].as_str().unwrap_or(""),
            &parsed_input(&block["arguments"]),
        ),
        "command_execution" => brief("", &json!({"command": block["command"]})),
        "web_search" => clip(block["query"].as_str()?, 100, false),
        "file_change" => {
            let changes = block["changes"].as_array()?;
            let first = clip(
                friendly_step_path(changes.first()?["path"].as_str()?),
                80,
                true,
            )?;
            Some(match changes.len() {
                1 => first,
                more => format!("{first} +{}", more - 1),
            })
        }
        _ => None,
    }
}

/// One line saying why a tool call failed: the last line it printed, which is usually the error.
pub(crate) fn failure(content: &Value) -> Option<String> {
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
    let (cleaned, _) = clean_tool_error(&text);
    let lines: Vec<&str> = cleaned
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
    use super::strip_container_file_links;
    use serde_json::{json, Value};

    fn slim_output(data: Value) -> Value {
        super::super::slim_output(data, true)
    }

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

    #[test]
    fn tool_result_without_is_error_keeps_tool_use_id_and_defaults_to_ok() {
        let result = slim_output(json!({"type":"user","message":{"content":[{
            "type":"tool_result","tool_use_id":"edit-42","content":"File updated"
        }]}}));
        assert_eq!(
            result["message"]["content"][0],
            json!({"type":"tool_result","tool_use_id":"edit-42","is_error":false})
        );
    }

    #[test]
    fn antigravity_mcp_and_path_steps_extract_clean_names_and_relative_paths() {
        let mcp = slim_output(json!({"type":"assistant","message":{"content":[{
            "type":"tool_use","id":"agy-1","name":"call_mcp_tool",
            "input":{
                "ServerName":"genmubot",
                "ToolName":"connector_request",
                "Arguments":{"connector":"google-ads","method":"POST","path":"/v1/search?secret=1"}
            }
        }]}}));
        let block = &mcp["message"]["content"][0];
        assert_eq!(block["name"], "mcp__genmubot__connector_request");
        assert_eq!(block["input"], json!({"connector":"google-ads"}));
        assert_eq!(block["brief"], "google-ads POST /v1/search");

        let edit = slim_output(json!({"type":"assistant","message":{"content":[{
            "type":"tool_use","id":"agy-2","name":"write_file",
            "input":{"Path":"/srv/app/tenants/owner/bots/00000000-0000-4000-8000-000000000001/skills/guide.md"}
        }]}}));
        assert_eq!(edit["message"]["content"][0]["brief"], "skills/guide.md");
    }

    #[test]
    fn container_file_links_are_rewritten_while_web_and_local_desktop_links_stay() {
        let raw = "已存入 [规范.md](file:///srv/app/tenants/owner/bots/00000000-0000-4000-8000-000000000001/skills/规范.md) 和 [本机](file:///Users/alice/notes.md) 以及 [官网](https://genmubot.com)。";
        let cleaned = strip_container_file_links(raw);
        assert_eq!(
            cleaned,
            "已存入 `规范.md` 和 [本机](file:///Users/alice/notes.md) 以及 [官网](https://genmubot.com)。"
        );
    }
}
