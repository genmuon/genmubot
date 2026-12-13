//! Bridge connecting [`VirtualSurfaceManager`] into Genmubot's `computer` Remote Screen endpoints
//! (`/control`, `/screen`, `/input`) and `bot_tools` MCP browser tool schemas & execution.

use super::cdp::{validate_surface_input, CdpError};
#[cfg(test)]
use super::types::SurfaceButton;
use super::types::{SurfaceCmd, SurfaceInput, SurfaceReplyPayload};
use super::{SurfaceError, SurfaceProvider, VirtualBrowserStatus, VirtualSurfaceManager};
use crate::computer::ScreenInput;
use serde::Deserialize;
use serde_json::{json, Value};

/// Surface/computer ID prefix identifying a bot's isolated virtual browser surface.
pub const VIRTUAL_PREFIX: &str = "virtual:";

/// Canonical MCP tool names exposed for isolated background browser control.
pub const BROWSER_TOOL_NAMES: [&str; 5] = [
    "browser_navigate",
    "browser_screenshot",
    "browser_read",
    "browser_click",
    "browser_type",
];

/// Canonical virtual surface ID for a bot (`virtual:<bot_id>`).
pub fn surface_id_for(bot_id: &str) -> String {
    format!("{VIRTUAL_PREFIX}{bot_id}")
}

/// Extracts `<bot_id>` from `virtual:<bot_id>`, rejecting empty IDs.
pub fn bot_id_of(id: &str) -> Option<&str> {
    id.strip_prefix(VIRTUAL_PREFIX).filter(|s| !s.is_empty())
}

/// Serializes a bot's virtual browser status in the wire shape shared by `/chat`, `/control`, and
/// `/browser`.
pub fn status_json(bot_id: &str, status: Option<&VirtualBrowserStatus>) -> Value {
    match status {
        Some(st) => json!({
            "active": true,
            "surface_id": st.surface_id,
            "url": st.url,
            "title": st.title,
            "held": st.held,
            "can_go_back": st.can_go_back,
            "can_go_forward": st.can_go_forward,
        }),
        None => json!({
            "active": false,
            "surface_id": surface_id_for(bot_id),
            "url": "",
            "title": "",
            "held": false,
            "can_go_back": false,
            "can_go_forward": false,
        }),
    }
}

fn browser_action_reply(bot_id: &str, status: Option<&VirtualBrowserStatus>) -> Value {
    let mut out = status_json(bot_id, status);
    out["ok"] = json!(true);
    out
}

/// Toggles Remote Screen Takeover on a bot's virtual browser surface.
pub async fn handle_control(
    surfaces: &VirtualSurfaceManager,
    bot_id: &str,
    held: bool,
) -> Result<Value, String> {
    if !held && surfaces.status_for(bot_id).is_none() {
        return Ok(json!({
            "ok": true,
            "held": false,
            "control": "bot",
            "browser": status_json(bot_id, None),
        }));
    }
    let surface_id = surface_id_for(bot_id);
    let cmd = if held {
        SurfaceCmd::AcquireTakeover
    } else {
        SurfaceCmd::ReleaseTakeover
    };
    let reply = surfaces
        .execute_owner_command(bot_id, &surface_id, cmd)
        .await
        .map_err(|e| e.to_string())?;
    let actual_held = match reply {
        SurfaceReplyPayload::TakeoverState { held } => held,
        SurfaceReplyPayload::Error { message } => return Err(message),
        _ => held,
    };
    let status = surfaces.status_for(bot_id);
    Ok(json!({
        "ok": true,
        "held": actual_held,
        "control": if actual_held { "human" } else { "bot" },
        "browser": status_json(bot_id, status.as_ref()),
    }))
}

/// Captures a deduplicated JPEG frame from a bot's virtual browser surface matching
/// `POST /api/computers/:id/screen`. Never lazily spawns Chromium when no surface is active.
pub async fn handle_screen(
    surfaces: &VirtualSurfaceManager,
    bot_id: &str,
    seen_mark: Option<String>,
    watching: bool,
) -> Result<Value, String> {
    let Some(st) = surfaces.status_for(bot_id) else {
        return Ok(json!({
            "active": false,
            "mark": "",
        }));
    };
    surfaces.touch_owner(bot_id);
    let (st, mark, image) = if watching {
        (st, seen_mark.unwrap_or_default(), None)
    } else {
        let surface_id = surface_id_for(bot_id);
        match surfaces
            .execute_owner_command(bot_id, &surface_id, SurfaceCmd::Screenshot { seen_mark })
            .await
        {
            Ok(SurfaceReplyPayload::Screenshot { mark, jpeg_base64 }) => {
                (surfaces.status_for(bot_id).unwrap_or(st), mark, jpeg_base64)
            }
            Err(SurfaceError::NotFound(_)) => return Ok(json!({"active": false,"mark": ""})),
            Err(err) => return Err(err.to_string()),
            Ok(SurfaceReplyPayload::Error { message }) => return Err(message),
            Ok(other) => return Err(format!("unexpected surface screenshot reply: {other:?}")),
        }
    };
    let mut out = json!({
        "active": true,
        "mark": mark,
        "url": st.url,
        "title": st.title,
        "held": st.held,
        "can_go_back": st.can_go_back,
        "can_go_forward": st.can_go_forward,
    });
    if let Some(image) = image {
        out["image"] = Value::String(image);
    }
    Ok(out)
}

/// Handles owner browser-control actions (`navigate`, `back`, `forward`, `reload`, `close`,
/// `status`) for `POST /api/computers/virtual:<bot_id>/browser`.
pub async fn handle_browser(
    surfaces: &VirtualSurfaceManager,
    bot_id: &str,
    action: &str,
    url: Option<&str>,
) -> Result<Value, SurfaceError> {
    let surface_id = surface_id_for(bot_id);
    let command = match action {
        "status" => {
            return Ok(browser_action_reply(
                bot_id,
                surfaces.status_for(bot_id).as_ref(),
            ))
        }
        "close" => {
            surfaces
                .execute_owner_command(bot_id, &surface_id, SurfaceCmd::Close)
                .await?;
            return Ok(browser_action_reply(bot_id, None));
        }
        "navigate" => SurfaceCmd::Navigate {
            url: url
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    SurfaceError::Cdp(CdpError::InvalidInput("navigate requires a url".into()))
                })?
                .to_owned(),
        },
        "back" => SurfaceCmd::Back,
        "forward" => SurfaceCmd::Forward,
        "reload" => SurfaceCmd::Reload,
        other => {
            return Err(SurfaceError::Cdp(CdpError::InvalidInput(format!(
                "unsupported browser action: {other}"
            ))))
        }
    };
    surfaces.touch_owner(bot_id);
    let reply = surfaces
        .execute_owner_command(bot_id, &surface_id, command)
        .await?;
    if let SurfaceReplyPayload::Error { message } = reply {
        return Err(SurfaceError::Cdp(CdpError::Navigation(message)));
    }
    Ok(browser_action_reply(
        bot_id,
        surfaces.status_for(bot_id).as_ref(),
    ))
}

/// Parses and validates an incoming Remote Screen input JSON payload into a [`SurfaceInput`].
pub fn parse_surface_input(input_json: &Value) -> Result<SurfaceInput, String> {
    let invalid = |err| format!("invalid surface input: {err}");
    // The bridge accepts string display IDs. The screen endpoint also normalizes numeric IDs.
    if let Some(display) = input_json.get("display") {
        if !display.is_null()
            && !display.is_string()
            && matches!(
                input_json["kind"].as_str(),
                Some("click" | "move" | "mouse_down" | "mouse_up" | "drag" | "scroll")
            )
        {
            String::deserialize(display).map_err(invalid)?;
        }
    }
    surface_input(ScreenInput::deserialize(input_json).map_err(invalid)?)
}

fn surface_input(parsed: ScreenInput) -> Result<SurfaceInput, String> {
    let input = match parsed {
        ScreenInput::Click {
            x,
            y,
            right,
            button,
            count,
            ..
        } => SurfaceInput::Click {
            x,
            y,
            right,
            button,
            count,
        },
        ScreenInput::Move { x, y, .. } => SurfaceInput::Move { x, y },
        ScreenInput::MouseDown {
            x,
            y,
            button,
            count,
            modifiers,
            ..
        } => SurfaceInput::MouseDown {
            x,
            y,
            button,
            count,
            modifiers,
        },
        ScreenInput::MouseUp {
            x,
            y,
            button,
            modifiers,
            ..
        } => SurfaceInput::MouseUp {
            x,
            y,
            button,
            modifiers,
        },
        ScreenInput::Drag {
            x, y, to_x, to_y, ..
        } => SurfaceInput::Drag { x, y, to_x, to_y },
        ScreenInput::Scroll {
            x,
            y,
            dx,
            dy,
            smooth,
            modifiers,
            ..
        } => SurfaceInput::Scroll {
            x,
            y,
            dx,
            dy,
            smooth,
            modifiers,
        },
        ScreenInput::Text { text } => SurfaceInput::Text { text },
        ScreenInput::Key { key } => SurfaceInput::Key { key },
        ScreenInput::KeyDown { key } => SurfaceInput::KeyDown { key },
        ScreenInput::KeyUp { key } => SurfaceInput::KeyUp { key },
    };
    validate_surface_input(&input).map_err(|err| err.to_string())?;
    Ok(input)
}

/// Dispatches an owner input event to a bot's virtual browser surface (requires active takeover).
pub async fn handle_input(
    surfaces: &VirtualSurfaceManager,
    bot_id: &str,
    input_json: Value,
) -> Result<Value, String> {
    send_owner_input(surfaces, bot_id, parse_surface_input(&input_json)?).await
}

/// The HTTP route already validated the display and refreshed the owner's lease.
pub(crate) async fn handle_screen_input(
    surfaces: &VirtualSurfaceManager,
    bot_id: &str,
    input: ScreenInput,
) -> Result<Value, String> {
    send_owner_input(surfaces, bot_id, surface_input(input)?).await
}

async fn send_owner_input(
    surfaces: &VirtualSurfaceManager,
    bot_id: &str,
    input: SurfaceInput,
) -> Result<Value, String> {
    surfaces.touch_owner(bot_id);
    let surface_id = surface_id_for(bot_id);
    let reply = surfaces
        .execute_owner_command(bot_id, &surface_id, SurfaceCmd::Input { input })
        .await
        .map_err(|e| e.to_string())?;
    match reply {
        SurfaceReplyPayload::Error { message } => Err(message),
        _ => Ok(json!({ "ok": true })),
    }
}

fn mcp_tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
        "annotations": {
            "readOnlyHint": true,
            "destructiveHint": false,
            "openWorldHint": true,
        }
    })
}

/// MCP tool schemas for the isolated background virtual browser.
pub fn browser_tool_schemas() -> Vec<Value> {
    vec![
        mcp_tool(
            "browser_navigate",
            "在隔离的后台虚拟浏览器中打开公开网页，返回最终地址和标题。localhost 指向浏览器所在环境，不能访问执行节点的本地服务。预览优先使用项目已有的部署链接，没有可用链接时说明需要在运行项目的电脑上查看。",
            json!({
                "type": "object",
                "required": ["url"],
                "additionalProperties": false,
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "要打开的 http:// 或 https:// 网址"
                    }
                }
            }),
        ),
        mcp_tool(
            "browser_screenshot",
            "截取后台虚拟浏览器当前页面画面（JPEG）。如果页面未变化则仅返回画面指纹 mark。",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "seen_mark": {
                        "type": "string",
                        "description": "可选，上次截图返回的 mark，用于去重"
                    }
                }
            }),
        ),
        mcp_tool(
            "browser_read",
            "读取后台虚拟浏览器当前页面的标题、正文摘要和可交互元素坐标（0.0~1.0 归一化坐标），便于点击和输入。",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        ),
        mcp_tool(
            "browser_click",
            "按归一化坐标（0.0~1.0）点击后台虚拟浏览器页面上的位置。",
            json!({
                "type": "object",
                "required": ["x", "y"],
                "additionalProperties": false,
                "properties": {
                    "x": {
                        "type": "number",
                        "minimum": 0.0,
                        "maximum": 1.0,
                        "description": "横向归一化坐标（0.0 为最左，1.0 为最右）"
                    },
                    "y": {
                        "type": "number",
                        "minimum": 0.0,
                        "maximum": 1.0,
                        "description": "纵向归一化坐标（0.0 为最上，1.0 为最下）"
                    },
                    "right": {
                        "type": "boolean",
                        "description": "是否右键点击，默认 false"
                    },
                    "count": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 3,
                        "description": "点击次数（1=单击，2=双击），默认 1"
                    }
                }
            }),
        ),
        mcp_tool(
            "browser_type",
            "向后台虚拟浏览器当前焦点输入文字或按下按键（如 Enter、Tab、Escape）。",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "text": {
                        "type": "string",
                        "description": "要输入的文本内容"
                    },
                    "key": {
                        "type": "string",
                        "description": "可选，要按下的按键（如 Enter、Tab、Backspace、cmd+a）"
                    }
                }
            }),
        ),
    ]
}

/// Executes one of the 5 virtual browser MCP tools against `VirtualSurfaceManager`.
///
/// Screenshots are wrapped in `mcp_content` image blocks so raw base64 bytes go directly to the
/// model without bloating SQLite event storage.
pub async fn execute_browser_tool(
    surfaces: &VirtualSurfaceManager,
    bot_id: &str,
    tool_name: &str,
    args: Value,
) -> Result<Value, String> {
    let surface_id = &surface_id_for(bot_id);

    let send_input = |input| async move {
        validate_surface_input(&input).map_err(|e| e.to_string())?;
        let reply = surfaces
            .execute_bot_command(bot_id, surface_id, SurfaceCmd::Input { input })
            .await
            .map_err(|e| e.to_string())?;
        match reply {
            SurfaceReplyPayload::Ack { .. } => Ok(()),
            SurfaceReplyPayload::Error { message } => Err(message),
            _ => Err(SurfaceError::InputUnconfirmed.to_string()),
        }
    };

    match tool_name {
        "browser_navigate" => {
            let url = args["url"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "browser_navigate requires a non-empty 'url'".to_string())?
                .to_string();
            let reply = surfaces
                .execute_bot_command(bot_id, surface_id, SurfaceCmd::Navigate { url })
                .await
                .map_err(|e| e.to_string())?;
            match reply {
                SurfaceReplyPayload::Ack { url, title } => Ok(json!({
                    "ok": true,
                    "url": url,
                    "title": title,
                })),
                SurfaceReplyPayload::Error { message } => Err(message),
                other => Err(format!("unexpected navigate reply: {other:?}")),
            }
        }

        "browser_screenshot" => {
            let seen_mark = args["seen_mark"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let reply = surfaces
                .execute_bot_command(bot_id, surface_id, SurfaceCmd::Screenshot { seen_mark })
                .await
                .map_err(|e| e.to_string())?;
            match reply {
                SurfaceReplyPayload::Screenshot { mark, jpeg_base64 } => {
                    let mut content = vec![json!({
                        "type": "text",
                        "text": json!({
                            "mark": mark,
                            "unchanged": jpeg_base64.is_none(),
                        }).to_string(),
                    })];
                    if let Some(data) = jpeg_base64 {
                        let mut image = json!({"type": "image", "mimeType": "image/jpeg"});
                        image["data"] = Value::String(data);
                        content.push(image);
                    }
                    // Returned via `mcp_content` so screenshots bypass SQLite event persistence.
                    let mut reply = json!({});
                    reply["mcp_content"] = Value::Array(content);
                    Ok(reply)
                }
                SurfaceReplyPayload::Error { message } => Err(message),
                other => Err(format!("unexpected screenshot reply: {other:?}")),
            }
        }

        "browser_read" => {
            let dom = surfaces
                .get_dom_summary(bot_id, surface_id)
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_value(dom).map_err(|e| e.to_string())
        }

        "browser_click" => {
            let x = args["x"]
                .as_f64()
                .ok_or_else(|| "browser_click requires numeric 'x' in 0.0..=1.0".to_string())?;
            let y = args["y"]
                .as_f64()
                .ok_or_else(|| "browser_click requires numeric 'y' in 0.0..=1.0".to_string())?;
            let right = args["right"].as_bool().unwrap_or(false);
            let count = args["count"]
                .as_u64()
                .map(|v| v.min(u8::MAX as u64) as u8)
                .unwrap_or(1);
            let input = SurfaceInput::Click {
                x,
                y,
                right,
                button: None,
                count,
            };
            send_input(input).await?;
            Ok(json!({ "ok": true }))
        }

        "browser_type" => {
            let text = args["text"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let key = args["key"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if text.is_none() && key.is_none() {
                return Err("browser_type requires 'text' or 'key'".to_string());
            }
            if let Some(text) = text {
                send_input(SurfaceInput::Text { text }).await?;
            }
            if let Some(key) = key {
                send_input(SurfaceInput::Key { key }).await?;
            }
            Ok(json!({ "ok": true }))
        }

        other => Err(format!("unknown virtual browser tool: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_surface_id_helpers_match_api_contract() {
        assert_eq!(surface_id_for("bot-42"), "virtual:bot-42");
        assert_eq!(bot_id_of("virtual:bot-42"), Some("bot-42"));
        assert_eq!(bot_id_of("virtual:"), None);
        assert_eq!(bot_id_of("mac"), None);
    }

    #[test]
    fn surface_input_parsing_supports_defaults_and_rejects_out_of_bounds() {
        let click = parse_surface_input(&json!({
            "kind": "click",
            "x": 0.5,
            "y": 0.25,
        }))
        .unwrap();
        assert_eq!(
            click,
            SurfaceInput::Click {
                x: 0.5,
                y: 0.25,
                right: false,
                button: None,
                count: 1,
            }
        );

        let key = parse_surface_input(&json!({
            "kind": "key",
            "key": "Enter",
        }))
        .unwrap();
        assert_eq!(
            key,
            SurfaceInput::Key {
                key: "Enter".into()
            }
        );

        // Out-of-bounds coordinates rejected.
        assert!(parse_surface_input(&json!({
            "kind": "click",
            "x": 1.5,
            "y": 0.2,
        }))
        .is_err());

        // Unknown field rejected.
        assert!(parse_surface_input(&json!({
            "kind": "text",
            "text": "hi",
            "unexpected": true,
        }))
        .is_err());

        let move_event = json!({"kind":"move", "x":0.4, "y":0.6, "display":2});
        assert!(parse_surface_input(&move_event).is_err());
        let screen = ScreenInput::deserialize(&move_event).unwrap();
        assert_eq!(
            surface_input(screen).unwrap(),
            SurfaceInput::Move { x: 0.4, y: 0.6 }
        );

        // Extended pointer/scroll/key variants matching computer::screen::Input.
        assert_eq!(
            parse_surface_input(&json!({"kind": "move", "x": 0.4, "y": 0.6, "display": "main"}))
                .unwrap(),
            SurfaceInput::Move { x: 0.4, y: 0.6 }
        );
        assert_eq!(
            parse_surface_input(&json!({
                "kind": "mouse_down",
                "x": 0.5,
                "y": 0.5,
                "button": "middle",
                "count": 1,
                "modifiers": ["cmd"]
            }))
            .unwrap(),
            SurfaceInput::MouseDown {
                x: 0.5,
                y: 0.5,
                button: SurfaceButton::Middle,
                count: 1,
                modifiers: vec!["cmd".into()],
            }
        );
        assert_eq!(
            parse_surface_input(&json!({
                "kind": "mouse_up",
                "x": 0.5,
                "y": 0.5,
                "button": "middle"
            }))
            .unwrap(),
            SurfaceInput::MouseUp {
                x: 0.5,
                y: 0.5,
                button: SurfaceButton::Middle,
                modifiers: vec![],
            }
        );
        assert_eq!(
            parse_surface_input(&json!({
                "kind": "scroll",
                "x": 0.5,
                "y": 0.5,
                "dx": -120.0,
                "dy": 240.0,
                "smooth": true,
                "modifiers": ["ctrl"]
            }))
            .unwrap(),
            SurfaceInput::Scroll {
                x: 0.5,
                y: 0.5,
                dx: -120.0,
                dy: 240.0,
                smooth: true,
                modifiers: vec!["ctrl".into()],
            }
        );
        assert_eq!(
            parse_surface_input(&json!({"kind": "key_down", "key": "shift+a"})).unwrap(),
            SurfaceInput::KeyDown {
                key: "shift+a".into()
            }
        );
        assert_eq!(
            parse_surface_input(&json!({"kind": "key_up", "key": "shift+a"})).unwrap(),
            SurfaceInput::KeyUp {
                key: "shift+a".into()
            }
        );
    }

    #[test]
    fn browser_tool_schemas_expose_all_five_expected_tools() {
        let schemas = browser_tool_schemas();
        let names: Vec<&str> = schemas.iter().filter_map(|s| s["name"].as_str()).collect();
        assert_eq!(
            names,
            vec![
                "browser_navigate",
                "browser_screenshot",
                "browser_read",
                "browser_click",
                "browser_type",
            ]
        );
        for schema in &schemas {
            assert!(schema["description"]
                .as_str()
                .is_some_and(|s| !s.is_empty()));
            assert_eq!(schema["inputSchema"]["type"], "object");
            assert_eq!(schema["annotations"]["readOnlyHint"], true);
        }
    }
}
