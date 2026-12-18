//! Tool schemas exposed to the model.
use super::*;

pub fn definitions() -> Vec<Value> {
    let schema = |required: &[&str], extra: Value| {
        let mut properties =
            json!({"computer":{"type":"string","description":"电脑 ID（不填为当前 Mac）"}});
        if required.contains(&"app") {
            properties["app"] = json!({"type":"string","description":"应用名、bundle id 或进程名"});
        }
        if required.contains(&"element_index") {
            properties["element_index"] = json!({"type":"string","description":"元素序号"});
        }
        for (key, value) in extra.as_object().into_iter().flatten() {
            properties[key] = value.clone();
        }
        json!({"type":"object","required":required,"additionalProperties":false,"properties":properties})
    };
    let text = |description: &str| json!({"type":"string","description":description});
    let number = |description: &str| json!({"type":"number","description":description});
    let key_method = json!({"type":"string","enum":["auto","sky_key"],"description":"后台应用收不到按键时用 sky_key"});
    vec![
        tool(
            "computer_list",
            "列出可用电脑及 apps/commands 权限；若 work_reconnected_at 更新，先核对现状再继续。",
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
        tool(
            "computer_list_apps",
            "列出运行中及最近使用的应用。",
            schema(&[], json!({})),
        ),
        tool(
            "computer_get_app_state",
            "获取应用窗口元素树与截图（操作前先调；首次访问返回 pending_approval 时勿重复提交）。",
            schema(
                &["app"],
                json!({
                    "include_ax":{"type":"boolean","description":"含元素树（默认 true）"},
                    "include_screenshot":{"type":"boolean","description":"含截图（默认 true）"},
                    "text_limit":{"type":"integer","description":"单元素字数上限（默认 500）"}
                }),
            ),
        ),
        tool(
            "computer_click",
            "点击元素序号（优先）或截图坐标。",
            schema(
                &["app"],
                json!({
                    "element_index":{"type":"string","description":"元素序号"},
                    "x":number("横坐标"),
                    "y":number("纵坐标"),
                    "click_count":{"type":"integer","description":"点击次数（默认 1）"},
                    "mouse_button":{"type":"string","enum":["left","right","middle"]},
                    "click_method":{"type":"string","enum":["auto","sky_click"],"description":"后台点击无响应时用 sky_click"}
                }),
            ),
        ),
        tool(
            "computer_drag",
            "按截图坐标拖动。",
            schema(
                &["app", "from_x", "from_y", "to_x", "to_y"],
                json!({
                    "from_x":number("起点 X"),
                    "from_y":number("起点 Y"),
                    "to_x":number("终点 X"),
                    "to_y":number("终点 Y")
                }),
            ),
        ),
        tool(
            "computer_type_text",
            "在当前输入焦点打字。",
            schema(
                &["app", "text"],
                json!({"text":text("输入文本"),"key_method":key_method}),
            ),
        ),
        tool(
            "computer_paste",
            "经剪贴板粘贴文本（适合长文与中文，自动恢复原剪贴板）。",
            schema(&["app", "text"], json!({"text":text("粘贴文本")})),
        ),
        tool(
            "computer_press_key",
            "按下按键或组合键（如 Return、Tab、cmd+c、ctrl+s）。",
            schema(
                &["app", "key"],
                json!({"key":text("按键"),"key_method":key_method}),
            ),
        ),
        tool(
            "computer_scroll",
            "滚动指定元素。",
            schema(
                &["app", "element_index", "direction"],
                json!({
                    "direction":{"type":"string","enum":["up","down","left","right"]},
                    "pages":number("页数（默认 1）")
                }),
            ),
        ),
        tool(
            "computer_set_value",
            "直接设置输入元素的值。",
            schema(
                &["app", "element_index", "value"],
                json!({"value":text("新值")}),
            ),
        ),
        tool(
            "computer_select_text",
            "选中文本元素内一段文字（仅 Mac）。",
            schema(
                &["app", "element_index", "text"],
                json!({
                    "text":text("目标文字"),
                    "prefix":text("前置文字"),
                    "suffix":text("后置文字")
                }),
            ),
        ),
        tool(
            "computer_perform_secondary_action",
            "执行元素的 Secondary Actions 操作。",
            schema(
                &["app", "element_index", "action"],
                json!({"action":text("操作名")}),
            ),
        ),
        tool(
            "computer_run_command",
            "在另一台电脑执行命令（stdout/stderr 各留末尾 32 KB；首次返回 pending_approval 时勿重复提交）。",
            shell_schema(
                &["computer", "command"],
                json!({
                    "command":text("命令"),
                    "cwd":text("工作目录（支持 ~/）"),
                    "timeout_seconds":{"type":"integer","description":"超时秒数（默认 120，最大 600）"}
                }),
            ),
        ),
        tool(
            "computer_read_file",
            "读取另一台电脑文本文件（<=256 KB）。",
            shell_schema(
                &["computer", "path"],
                json!({"path":text("绝对或 ~/ 路径")}),
            ),
        ),
        tool(
            "computer_write_file",
            "整份覆写另一台电脑文本文件（<=256 KB，自动建目录）。",
            shell_schema(
                &["computer", "path", "content"],
                json!({
                    "path":text("绝对或 ~/ 路径"),
                    "content":text("完整文件内容")
                }),
            ),
        ),
    ]
}

/// The tools that reach another computer's commands and files: that computer is required.
fn shell_schema(required: &[&str], extra: Value) -> Value {
    let mut properties =
        json!({"computer":{"type":"string","description":"支持 commands 的电脑 ID"}});
    for (key, value) in extra.as_object().into_iter().flatten() {
        properties[key] = value.clone();
    }
    json!({"type":"object","required":required,"additionalProperties":false,"properties":properties})
}
