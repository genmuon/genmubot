//! Tool schemas exposed to the model.
use super::*;

pub fn definitions() -> Vec<Value> {
    let schema = |required: &[&str], extra: Value| {
        let mut properties = json!({"computer":{"type":"string","description":"computer_list 里的 id。不填就是运行 bot 的这台 Mac"}});
        if required.contains(&"app") {
            properties["app"] = json!({"type":"string","description":"应用名，或 Mac 的 bundle id、Windows 的进程名"});
        }
        if required.contains(&"element_index") {
            properties["element_index"] =
                json!({"type":"string","description":"computer_get_app_state 返回的元素序号"});
        }
        for (key, value) in extra.as_object().into_iter().flatten() {
            properties[key] = value.clone();
        }
        json!({"type":"object","required":required,"additionalProperties":false,"properties":properties})
    };
    let text = |description: &str| json!({"type":"string","description":description});
    let number = |description: &str| json!({"type":"number","description":description});
    let key_method = json!({"type":"string","enum":["auto","sky_key"],"description":"Mac 上 Chrome、Electron 这类应用在后台收不到按键时用 sky_key"});
    vec![
        tool(
            "computer_list",
            "列出用户的电脑。apps 为 true 时能操作应用，commands 为 true 时能用 computer_run_command、computer_read_file、computer_write_file。work_reconnected_at 是执行服务上次恢复连接的时间，任务期间断线重连后先核对现状再继续，不要直接重复提交。",
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
        tool(
            "computer_list_apps",
            "列出一台电脑上正在运行和最近用过的应用。",
            schema(&[], json!({})),
        ),
        tool(
            "computer_get_app_state",
            "看一个应用当前的窗口，返回界面元素树和截图。每次操作前先调用。第一次用某个应用会返回 pending_approval：用户批准后会有新消息告诉你，不要重复提交。",
            schema(
                &["app"],
                json!({
                    "include_ax":{"type":"boolean","description":"是否返回元素树，默认 true"},
                    "include_screenshot":{"type":"boolean","description":"是否返回截图，默认 true"},
                    "text_limit":{"type":"integer","description":"每个元素最多返回多少字，默认 500"}
                }),
            ),
        ),
        tool(
            "computer_click",
            "点击一个元素，或截图上的坐标。优先用元素序号。",
            schema(
                &["app"],
                json!({
                    "element_index":{"type":"string","description":"computer_get_app_state 返回的元素序号"},
                    "x":number("截图上的横坐标"),
                    "y":number("截图上的纵坐标"),
                    "click_count":{"type":"integer","description":"点击次数，默认 1"},
                    "mouse_button":{"type":"string","enum":["left","right","middle"]},
                    "click_method":{"type":"string","enum":["auto","sky_click"],"description":"Mac 上 Chrome、Electron 这类应用在后台点了没反应时用 sky_click"}
                }),
            ),
        ),
        tool(
            "computer_drag",
            "按截图坐标拖动。",
            schema(
                &["app", "from_x", "from_y", "to_x", "to_y"],
                json!({
                    "from_x":number("起点横坐标"),
                    "from_y":number("起点纵坐标"),
                    "to_x":number("终点横坐标"),
                    "to_y":number("终点纵坐标")
                }),
            ),
        ),
        tool(
            "computer_type_text",
            "往应用当前的输入位置打字。",
            schema(
                &["app", "text"],
                json!({"text":text("要输入的文字"),"key_method":key_method}),
            ),
        ),
        tool(
            "computer_paste",
            "用剪贴板粘贴一段文字，适合长文本和中文，粘贴后恢复用户原来的剪贴板。",
            schema(&["app", "text"], json!({"text":text("要粘贴的文字")})),
        ),
        tool(
            "computer_press_key",
            "按键或组合键，例如 Return、Tab、Up、cmd+c、ctrl+s。",
            schema(
                &["app", "key"],
                json!({"key":text("按键"),"key_method":key_method}),
            ),
        ),
        tool(
            "computer_scroll",
            "滚动一个元素。",
            schema(
                &["app", "element_index", "direction"],
                json!({
                    "direction":{"type":"string","enum":["up","down","left","right"]},
                    "pages":number("滚动几页，可以是小数，默认 1")
                }),
            ),
        ),
        tool(
            "computer_set_value",
            "直接设置输入框这类元素的值。",
            schema(
                &["app", "element_index", "value"],
                json!({"value":text("新的值")}),
            ),
        ),
        tool(
            "computer_select_text",
            "选中文本元素里的一段文字。只有 Mac 支持。",
            schema(
                &["app", "element_index", "text"],
                json!({
                    "text":text("要选中的文字"),
                    "prefix":text("这段文字前面的内容，用来区分重复的文字"),
                    "suffix":text("这段文字后面的内容")
                }),
            ),
        ),
        tool(
            "computer_perform_secondary_action",
            "执行元素支持的次要操作，元素树里 Secondary Actions 列出的那些。",
            schema(
                &["app", "element_index", "action"],
                json!({"action":text("操作名")}),
            ),
        ),
        tool(
            "computer_run_command",
            "在用户的另一台电脑上运行一条命令，返回退出码和输出（stdout、stderr 各保留最后 32 KB）。Mac 和 Linux 用用户的登录 shell，Windows 用 PowerShell。用来在那台电脑上跑测试、查东西、执行脚本，不用把 bot 搬过去。第一次在某台电脑上用会返回 pending_approval：用户批准后会有新消息告诉你，不要重复提交。",
            shell_schema(
                &["computer", "command"],
                json!({
                    "command":text("要运行的命令"),
                    "cwd":text("工作目录，不填是用户的主目录；可以写 ~/ 开头"),
                    "timeout_seconds":{"type":"integer","description":"最多等几秒，默认 120，最多 600；超时会结束这条命令"}
                }),
            ),
        ),
        tool(
            "computer_read_file",
            "读用户另一台电脑上的一个文本文件，最多 256 KB。表格、图片这类二进制文件先用 computer_run_command 转成文本。",
            shell_schema(
                &["computer", "path"],
                json!({"path":text("文件路径，绝对路径或 ~/ 开头")}),
            ),
        ),
        tool(
            "computer_write_file",
            "在用户的另一台电脑上写一个文本文件，整份覆盖，目录不存在会建好。最多 256 KB。",
            shell_schema(
                &["computer", "path", "content"],
                json!({
                    "path":text("文件路径，绝对路径或 ~/ 开头"),
                    "content":text("文件的全部内容")
                }),
            ),
        ),
    ]
}

/// The tools that reach another computer's commands and files: that computer is required.
fn shell_schema(required: &[&str], extra: Value) -> Value {
    let mut properties = json!({"computer":{"type":"string","description":"computer_list 里 commands 为 true 的电脑 id"}});
    for (key, value) in extra.as_object().into_iter().flatten() {
        properties[key] = value.clone();
    }
    json!({"type":"object","required":required,"additionalProperties":false,"properties":properties})
}
