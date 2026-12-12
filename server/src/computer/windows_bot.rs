//! A bot's hands on this PC, when its Genmubot forwards to the owner's primary. The primary
//! already applied every rule (the bot's switch, the owner's grant, blocked apps) before the call
//! came down the tunnel. `helper/windows/runtime.ps1` reads windows and sends input, in one
//! PowerShell kept running beside this backend (`bridge.ps1`, one JSON line each way); this turns
//! a tool into the script's request and its answer into what the bot sees, and remembers the
//! window each bot last looked at, which every action is checked against.
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// What the script is asked for one tool, and the app whose window the answer shows.
#[derive(Debug)]
pub(super) struct Step {
    request: Value,
    window: Option<String>,
}

/// The window each app was last seen in, by the name the bot uses and by its process id.
#[derive(Default)]
pub(super) struct Windows {
    seen: BTreeMap<String, Value>,
}

static SEEN: Mutex<Windows> = Mutex::new(Windows {
    seen: BTreeMap::new(),
});

fn plain(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn text(text: &str, error: bool) -> Value {
    json!({"isError":error,"content":[{"type":"text","text":text}]})
}

impl Windows {
    pub(super) fn step(&self, tool: &str, arguments: &Value) -> Result<Step, String> {
        let app = plain(&arguments["app"]);
        let ask = |request: Value| Step {
            request,
            window: None,
        };
        let seen = || {
            self.seen.get(&app.to_lowercase()).ok_or_else(|| {
                format!("No window state for {app} yet. Call computer_get_app_state first.")
            })
        };
        // Coordinates are in the picture the bot was shown, which may be scaled down.
        let point = |key: &str| -> Result<Value, String> {
            let scale = seen()?["imageScale"]
                .as_f64()
                .filter(|s| *s > 0.0)
                .unwrap_or(1.0);
            let value = arguments[key]
                .as_f64()
                .ok_or_else(|| format!("{key} is required."))?;
            Ok(json!(value / scale))
        };
        let mut fields = serde_json::Map::new();
        let mut element = false;
        match tool {
            "list_apps" => return Ok(ask(json!({"op":"list_apps"}))),
            "resolve_app" => return Ok(ask(json!({"op":"resolve","app":app}))),
            "get_app_state" => {
                let mut operation = arguments.clone();
                operation["tool"] = json!("get_app_state");
                return Ok(Step {
                    request: json!({"op":"state","operation":operation}),
                    window: Some(app),
                });
            }
            "click" => {
                element = !arguments["element_index"].is_null();
                if !element && (arguments["x"].is_null() || arguments["y"].is_null()) {
                    return Err("click needs element_index or x and y.".into());
                }
                // The bot's click_method names Mac ways; here the script picks its own.
                fields.insert("click_method".into(), json!("auto"));
                fields.insert("mouse_button".into(), json!("left"));
                fields.insert("click_count".into(), json!(1));
                for key in ["mouse_button", "click_count"] {
                    if !arguments[key].is_null() {
                        fields.insert(key.into(), arguments[key].clone());
                    }
                }
                if !element {
                    fields.insert("x".into(), point("x")?);
                    fields.insert("y".into(), point("y")?);
                }
            }
            "drag" => {
                for key in ["from_x", "from_y", "to_x", "to_y"] {
                    fields.insert(key.into(), point(key)?);
                }
            }
            "type_text" | "paste" => {
                fields.insert("text".into(), json!(plain(&arguments["text"])));
            }
            "press_key" => {
                fields.insert("key".into(), json!(plain(&arguments["key"])));
            }
            "scroll" => {
                element = true;
                let direction = plain(&arguments["direction"]).to_lowercase();
                fields.insert("direction".into(), json!(direction));
                fields.insert(
                    "pages".into(),
                    json!(arguments["pages"].as_f64().unwrap_or(1.0)),
                );
            }
            "set_value" => {
                element = true;
                fields.insert("value".into(), json!(plain(&arguments["value"])));
            }
            "perform_secondary_action" => {
                element = true;
                fields.insert("action".into(), json!(plain(&arguments["action"])));
            }
            _ => return Err(format!("{tool} is not available on Windows.")),
        }
        // Act on the window the bot last saw: the script refuses if its process or window changed.
        let snapshot = seen()?;
        let mut operation = json!({
            "tool":tool,
            "app":app,
            "expected_pid":snapshot["app"]["pid"],
            "windowHandle":snapshot["windowHandle"],
            "windowBounds":snapshot["windowBounds"]
        });
        if element {
            let index = &arguments["element_index"];
            if index.is_null() {
                return Err("element_index is required.".into());
            }
            let record = snapshot["elements"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|record| plain(&record["index"]) == plain(index))
                .ok_or_else(|| {
                    format!(
                        "Unknown element_index {}. Call computer_get_app_state again.",
                        plain(index)
                    )
                })?;
            operation["element"] = record.clone();
        }
        for (key, value) in fields {
            operation[key] = value;
        }
        Ok(Step {
            request: json!({"op":"act","operation":operation}),
            window: Some(app),
        })
    }

    /// The script's answer as the bot sees it. A window it showed becomes the one to act on next.
    pub(super) fn answer(&mut self, step: &Step, done: &Value) -> Value {
        if done["ok"] != true {
            let error = done["error"]
                .as_str()
                .unwrap_or("The Windows helper failed");
            return text(error, true);
        }
        let Some(app) = &step.window else {
            if step.request["op"] == "resolve" {
                return text(&done["target"].to_string(), false);
            }
            return text(done["text"].as_str().unwrap_or(""), false);
        };
        let snapshot = &done["snapshot"];
        let result = shown(snapshot);
        // What later actions need, without the picture and the text the bot already has.
        let mut kept = snapshot.clone();
        if let Some(fields) = kept.as_object_mut() {
            fields.retain(|key, _| {
                [
                    "app",
                    "windowHandle",
                    "windowBounds",
                    "imageScale",
                    "elements",
                ]
                .contains(&key.as_str())
            });
        }
        for key in [app.to_lowercase(), plain(&snapshot["app"]["pid"])] {
            self.seen.insert(key, kept.clone());
        }
        result
    }

    /// After a stop or a lost script, every window must be looked at again.
    pub(super) fn forget(&mut self) {
        self.seen.clear();
    }
}

/// A window as text and picture, as the Mac's helper shows one.
fn shown(snapshot: &Value) -> Value {
    let words = |key: &str| {
        snapshot[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let name = plain(&snapshot["app"]["name"]);
    let title = words("windowTitle").unwrap_or_else(|| name.clone());
    let mut lines = vec![
        format!("App={name} (pid {})", plain(&snapshot["app"]["pid"])),
        format!("Window: \"{title}\", App: {name}."),
    ];
    // PowerShell writes a list of one as the item itself.
    match &snapshot["treeLines"] {
        Value::Array(tree) => lines.extend(tree.iter().map(plain)),
        Value::String(line) => lines.push(line.clone()),
        _ => {}
    }
    let image = snapshot["screenshotBase64"]
        .as_str()
        .filter(|data| !data.is_empty());
    if image.is_none() {
        lines.push(String::new());
        lines.push(
            "Screenshot unavailable. Restore a visible, non-minimized window before using coordinates."
                .into(),
        );
    }
    if let Some(selected) = words("selectedText") {
        lines.push(String::new());
        lines.push(format!("Selected text: [{selected}]"));
    } else if let Some(focused) = words("focusedSummary") {
        lines.push(String::new());
        lines.push(format!("The focused UI element is {focused}."));
    }
    let mut content = vec![json!({"type":"text","text":lines.join("\n")})];
    if let Some(data) = image {
        content.push(json!({"type":"image","data":data,"mimeType":"image/jpeg"}));
    }
    json!({"isError":false,"content":content})
}

/// Runs one of a bot's calls. `go` asks the primary whether it may carry on; the script asks
/// before its first step and before each input after it, at most every 100 ms.
#[cfg(windows)]
pub(super) async fn run<G: std::future::Future<Output = bool>>(
    tool: &str,
    arguments: Value,
    go: impl FnMut() -> G,
) -> Result<Value, String> {
    let step = SEEN.lock().unwrap().step(tool, &arguments)?;
    let (done, stopped) = bridge::ask(&step.request, go).await;
    let mut seen = SEEN.lock().unwrap();
    if stopped || done.is_err() {
        seen.forget();
    }
    Ok(seen.answer(&step, &done?))
}

/// Forgets what the bots last saw, as a takeover must.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn forget() {
    SEEN.lock().unwrap().forget();
}

/// True while a bot action is actively running or stopping inside PowerShell.
#[cfg(windows)]
pub(super) fn busy() -> bool {
    bridge::busy()
}

/// The scripts, written out each time PowerShell starts, so they always match this backend.
const BRIDGE: &str = include_str!("../../../helper/windows/bridge.ps1");
const RUNTIME: &str = include_str!("../../../helper/windows/runtime.ps1");

#[cfg(windows)]
mod bridge {
    use super::{BRIDGE, RUNTIME};
    use serde_json::{json, Value};
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::process::{Child, ChildStdin, ChildStdout};

    struct Script {
        _dir: tempfile::TempDir,
        _child: Child,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    }

    static SCRIPT: tokio::sync::Mutex<Option<Script>> = tokio::sync::Mutex::const_new(None);
    static BUSY: AtomicBool = AtomicBool::new(false);

    pub(super) fn busy() -> bool {
        BUSY.load(Ordering::SeqCst)
    }

    fn start() -> Result<Script, String> {
        let failed = |_| "无法启动 Windows 电脑操作。".to_owned();
        let dir = tempfile::Builder::new()
            .prefix("genmubot-cu-")
            .tempdir()
            .map_err(failed)?;
        let (bridge, runtime) = (
            dir.path().join("bridge.ps1"),
            dir.path().join("runtime.ps1"),
        );
        std::fs::write(&bridge, BRIDGE).map_err(failed)?;
        std::fs::write(&runtime, RUNTIME).map_err(failed)?;
        // The system's own PowerShell, not whatever a PATH entry calls by that name.
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let shell =
            std::path::Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = tokio::process::Command::new(shell)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-STA"])
            .args(["-ExecutionPolicy", "Bypass", "-File"])
            .arg(&bridge)
            .arg("-Runtime")
            .arg(&runtime)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .spawn()
            .map_err(failed)?;
        let input = child.stdin.take().ok_or("无法启动 Windows 电脑操作。")?;
        let output = BufReader::new(child.stdout.take().ok_or("无法启动 Windows 电脑操作。")?);
        Ok(Script {
            _dir: dir,
            _child: child,
            input,
            output,
        })
    }

    /// One request, its checks answered as they come, and whether one said to stop.
    /// One at a time: the bots share one desktop.
    pub(super) async fn ask<G: std::future::Future<Output = bool>>(
        request: &Value,
        mut go: impl FnMut() -> G,
    ) -> (Result<Value, String>, bool) {
        struct Active;
        impl Drop for Active {
            fn drop(&mut self) {
                BUSY.store(false, Ordering::SeqCst);
            }
        }
        let mut script = SCRIPT.lock().await;
        BUSY.store(true, Ordering::SeqCst);
        let _active = Active;
        // Take ownership before any await so cancellation kills the child instead of leaving a
        // desynchronized pipe behind.
        let mut running = match script.take() {
            Some(started) => started,
            None => match start() {
                Ok(started) => started,
                Err(error) => return (Err(error), false),
            },
        };
        let mut stopped = false;
        let exchange = async {
            let lost = |_| "Windows 电脑操作中断了。".to_owned();
            let line = request.to_string() + "\n";
            running
                .input
                .write_all(line.as_bytes())
                .await
                .map_err(lost)?;
            let limit = super::super::RESULT_LIMIT;
            let mut buf = Vec::new();
            loop {
                buf.clear();
                let read = (&mut running.output)
                    .take((limit + 1) as u64)
                    .read_until(b'\n', &mut buf)
                    .await
                    .map_err(lost)?;
                if read == 0 || buf.len() > limit {
                    return Err("Windows 电脑操作中断了。".to_owned());
                }
                // Anything else the script printed (including non-UTF-8 OEM noise) is not for us.
                let Ok(said) = serde_json::from_slice::<Value>(&buf) else {
                    continue;
                };
                if said["check"] == true {
                    let going = go().await;
                    stopped |= !going;
                    let answer = json!({"go":going}).to_string() + "\n";
                    running
                        .input
                        .write_all(answer.as_bytes())
                        .await
                        .map_err(lost)?;
                } else if let Some(done) = said.get("done") {
                    return Ok(done.clone());
                }
            }
        };
        let timeout = std::time::Duration::from_secs(super::super::CALL_SECONDS);
        let done = match tokio::time::timeout(timeout, exchange).await {
            Ok(done) => done,
            Err(_) => Err("电脑操作超时了。".to_owned()),
        };
        if done.is_ok() {
            *script = Some(running);
        }
        (done, stopped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looked(windows: &mut Windows) {
        let step = windows
            .step("get_app_state", &json!({"app":"1234","text_limit":80}))
            .unwrap();
        assert_eq!(
            step.request,
            json!({"op":"state","operation":{"app":"1234","text_limit":80,"tool":"get_app_state"}})
        );
        let snapshot = json!({
            "app":{"name":"notepad","bundleIdentifier":"notepad","pid":1234},
            "windowHandle":5678,
            "windowTitle":"",
            "windowBounds":{"x":10.0,"y":20.0,"width":800.0,"height":600.0},
            "imageScale":0.5,
            "screenshotBase64":"eA==",
            "treeLines":"\t0 window Untitled",
            "focusedSummary":"edit Text",
            "elements":[{"index":0,"name":"Untitled","frame":{"x":0.0,"y":0.0,"width":800.0,"height":600.0}},{"index":3,"name":"Text"}]
        });
        let shown = windows.answer(&step, &json!({"ok":true,"snapshot":snapshot}));
        assert_eq!(
            shown,
            json!({"isError":false,"content":[
                {"type":"text","text":"App=notepad (pid 1234)\nWindow: \"notepad\", App: notepad.\n\t0 window Untitled\n\nThe focused UI element is edit Text."},
                {"type":"image","data":"eA==","mimeType":"image/jpeg"}
            ]})
        );
    }

    #[test]
    fn the_scripts_stay_ascii_and_replace_the_runtimes_empty_checkpoint() {
        // Windows PowerShell reads a BOM-less script in the system code page.
        assert!(BRIDGE.is_ascii() && RUNTIME.is_ascii());
        assert!(RUNTIME.starts_with("function Assert-OperationActive { }"));
        let runtime = BRIDGE.find(". $Runtime").unwrap();
        assert!(BRIDGE.find("function Assert-OperationActive").unwrap() > runtime);
    }

    #[test]
    fn actions_go_to_the_window_last_seen_in_its_own_coordinates() {
        let mut windows = Windows::default();
        assert!(windows
            .step("click", &json!({"app":"1234","x":5,"y":5}))
            .unwrap_err()
            .contains("computer_get_app_state"));
        looked(&mut windows);
        let click = windows
            .step(
                "click",
                &json!({"app":"1234","x":50,"y":30,"click_method":"sky_click"}),
            )
            .unwrap();
        assert_eq!(click.request["op"], "act");
        let operation = &click.request["operation"];
        assert_eq!(operation["expected_pid"], 1234);
        assert_eq!(operation["windowHandle"], 5678);
        assert_eq!(operation["windowBounds"]["width"], 800.0);
        assert_eq!(
            (operation["x"].clone(), operation["y"].clone()),
            (json!(100.0), json!(60.0))
        );
        assert_eq!(operation["click_method"], "auto");
        assert!(operation.get("element").is_none());

        let scroll = windows
            .step(
                "scroll",
                &json!({"app":"1234","element_index":"3","direction":"DOWN"}),
            )
            .unwrap();
        let operation = &scroll.request["operation"];
        assert_eq!(operation["element"]["name"], "Text");
        assert_eq!(
            (operation["direction"].clone(), operation["pages"].clone()),
            (json!("down"), json!(1.0))
        );
        assert!(windows
            .step(
                "set_value",
                &json!({"app":"1234","element_index":"9","value":"x"})
            )
            .unwrap_err()
            .contains("Unknown element_index 9"));
        assert!(windows
            .step("set_value", &json!({"app":"1234","value":"x"}))
            .unwrap_err()
            .contains("element_index is required"));
        let drag = windows
            .step(
                "drag",
                &json!({"app":"1234","from_x":2,"from_y":4,"to_x":6,"to_y":8}),
            )
            .unwrap();
        assert_eq!(drag.request["operation"]["to_y"], 16.0);
        // The process id names the same window, as an id from `resolve_app` does.
        assert!(windows
            .step("press_key", &json!({"app":"1234","key":"ctrl+s"}))
            .is_ok());
        assert!(windows
            .step("select_text", &json!({"app":"1234"}))
            .unwrap_err()
            .contains("not available on Windows"));

        windows.forget();
        assert!(windows
            .step("type_text", &json!({"app":"1234","text":"hi"}))
            .is_err());
    }

    #[test]
    fn answers_read_as_the_macs_do() {
        let mut windows = Windows::default();
        let resolve = windows
            .step("resolve_app", &json!({"app":"Notepad"}))
            .unwrap();
        let target = json!({"id":"notepad","name":"notepad","title":"Untitled","handle":"1234"});
        let said = windows.answer(&resolve, &json!({"ok":true,"target":target}));
        let text: Value =
            serde_json::from_str(said["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, target);

        let list = windows.step("list_apps", &json!({})).unwrap();
        assert_eq!(
            windows.answer(&list, &json!({"ok":true,"text":"notepad -- notepad"}))["content"][0]
                ["text"],
            "notepad -- notepad"
        );
        let failed = windows.answer(
            &list,
            &json!({"ok":false,"error":"Computer action cancelled."}),
        );
        assert_eq!(failed["isError"], true);
        assert_eq!(failed["content"][0]["text"], "Computer action cancelled.");

        // A window without a picture says so, and the bot is not shown what it cannot use.
        let step = windows
            .step("get_app_state", &json!({"app":"Paint"}))
            .unwrap();
        let snapshot = json!({"app":{"name":"mspaint","pid":9},"windowTitle":"Untitled - Paint","treeLines":["a","b"],"selectedText":"hi","elements":[]});
        let shown = windows.answer(&step, &json!({"ok":true,"snapshot":snapshot}));
        assert_eq!(shown["content"].as_array().unwrap().len(), 1);
        assert_eq!(
            shown["content"][0]["text"],
            "App=mspaint (pid 9)\nWindow: \"Untitled - Paint\", App: mspaint.\na\nb\n\nScreenshot unavailable. Restore a visible, non-minimized window before using coordinates.\n\nSelected text: [hi]"
        );
        assert!(windows
            .step("type_text", &json!({"app":"paint","text":"x"}))
            .is_ok());
        assert!(windows.seen["9"].get("treeLines").is_none());
    }
}
