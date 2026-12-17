//! The fixed model-settings protocol: catalog choices, vendor saves and CLI setup calls.
//! Nothing here starts itself: only an explicit, session-checked UI mutation calls it.
use crate::model::State;
use genmubot_client_core::{Api, Reply};
use rune::TextEdit;
use serde_json::{Value, json};

enum Method {
    Post,
    Patch,
    Delete,
}

// Deliberately not Debug: a request body can hold an API key or one-time sign-in code.
struct Request {
    method: Method,
    path: String,
    body: Value,
    seconds: u64,
}

impl Request {
    fn execute(self, api: &Api) -> Reply {
        match self.method {
            Method::Post => api.post_slow(&self.path, self.body, self.seconds),
            Method::Patch => api.patch_slow(&self.path, self.body, self.seconds),
            Method::Delete => api.delete_slow(&self.path, None, self.seconds),
        }
    }
}

fn checked_id(id: &str) -> Result<&str, String> {
    if id.is_empty()
        || id.len() > 200
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err("供应商标识无效，请重新读取。".into());
    }
    Ok(id)
}

fn object(body: Value, permitted: &[&str]) -> Result<Value, String> {
    let fields = body.as_object().ok_or("供应商操作内容无效。")?;
    if !fields.keys().all(|key| permitted.contains(&key.as_str())) {
        return Err("供应商操作包含不支持的字段。".into());
    }
    Ok(body)
}

fn plan(id: &str, operation: &str, body: Value) -> Result<Request, String> {
    if operation == "cli-updates" {
        return Ok(Request {
            method: Method::Post,
            path: "/cli-updates".into(),
            body: object(body, &[])?,
            seconds: 15,
        });
    }
    let id = checked_id(id)?;
    if operation != "choices"
        && ![
            "claude",
            "codex",
            "cursor",
            "antigravity",
            "opencode",
            "gemini",
        ]
        .contains(&id)
    {
        return Err("这个 CLI 不支持该操作。".into());
    }
    let path = format!("/providers/{id}");
    let (method, path, body) = match operation {
        "login-key" if id == "opencode" => {
            let body = object(body, &["key"])?;
            if body["key"].as_str().is_none_or(|key| key.trim().is_empty()) {
                return Err("API Key 无效".into());
            }
            return Ok(Request {
                method: Method::Post,
                path: format!("{path}/login/key"),
                body,
                seconds: 60,
            });
        }
        "install" | "login" => (
            Method::Post,
            format!("{path}/{operation}"),
            object(body, &[])?,
        ),
        "logout" | "uninstall" => {
            return Ok(Request {
                method: Method::Post,
                path: format!("{path}/{operation}"),
                body: object(body, &[])?,
                // Uninstall may sign out, run `npm uninstall` (60 s) and remove files (30 s each)
                // on the server, about 135 s at worst.
                seconds: if operation == "uninstall" { 150 } else { 60 },
            });
        }
        "cancel" => (Method::Delete, format!("{path}/job"), object(body, &[])?),
        "default" => (Method::Post, format!("{path}/default"), object(body, &[])?),
        "code" => {
            let body = object(body, &["code", "job"])?;
            checked_id(body["job"].as_str().ok_or("这次登录已经结束。")?)?;
            let code = body["code"].as_str().ok_or("请填写授权码。")?.trim();
            if code.is_empty() || code.len() > 2048 || code.chars().any(char::is_control) {
                return Err("授权码格式无效。".into());
            }
            (Method::Post, format!("{path}/login/code"), body)
        }
        "choices" => {
            let body = object(
                body,
                &[
                    "preferred",
                    "hidden",
                    "added",
                    "efforts",
                    "fast",
                    "team_revision",
                ],
            )?;
            let preferred = body
                .get("preferred")
                .is_some_and(|value| value.is_null() || value.is_string());
            let list = |key: &str| {
                body[key]
                    .as_array()
                    .is_some_and(|values| values.iter().all(Value::is_string))
            };
            if !preferred || !list("hidden") || !list("added") {
                return Err("请提交完整的模型选项后重试。".into());
            }
            (Method::Patch, path, body)
        }
        _ => return Err("不支持的供应商操作。".into()),
    };
    Ok(Request {
        method,
        path,
        body,
        seconds: 15,
    })
}

/// `computer` is the desktop whose CLI it is (work computers): its install, sign-in, upgrade and
/// model choices go there. A CLI's colour is the same everywhere.
pub(super) fn provider(
    api: &Api,
    id: &str,
    operation: &str,
    body: Value,
    computer: Option<&str>,
) -> Reply {
    if operation == "sync-key" {
        let computer = checked_id(computer.ok_or("请选择执行节点。")?)?;
        let id = checked_id(id)?;
        let body = object(body, &["api_key"])?;
        let mut request = json!({"computer":computer,"vendors":[id]});
        if let Some(key) = body.get("api_key") {
            let key = key.as_str().map(str::trim).filter(|key| !key.is_empty());
            request["api_key"] = json!(key.ok_or("请输入执行节点专用 API Key。")?);
        }
        return api.post_slow("/providers/sync-keys", request, 60);
    }
    let request = plan(id, operation, body)?;
    on_computer(request, computer)?.execute(api)
}

fn on_computer(mut request: Request, computer: Option<&str>) -> Result<Request, String> {
    if let Some(computer) = computer {
        checked_id(computer)?;
        request.path = format!("{}?computer={computer}", request.path);
    }
    Ok(request)
}

pub(super) fn save_vendor(
    api: &Api,
    id: Option<&str>,
    body: Value,
    computer: Option<&str>,
) -> Reply {
    // Presets intentionally PATCH even before they have a saved row. Empty keys retain the
    // existing credential; it never comes back in a response or a preference snapshot.
    let body = object(body, &["name", "engine", "base_url", "api_key"])?;
    let request = match id {
        Some(id) => Request {
            method: Method::Patch,
            path: format!("/vendors/{}", checked_id(id)?),
            body,
            seconds: 60,
        },
        None => Request {
            method: Method::Post,
            path: "/vendors".into(),
            body,
            seconds: 60,
        },
    };
    on_computer(request, computer)?.execute(api)
}

pub(super) fn delete_vendor(api: &Api, id: &str, computer: Option<&str>) -> Reply {
    on_computer(
        Request {
            method: Method::Delete,
            path: format!("/vendors/{}", checked_id(id)?),
            body: Value::Null,
            seconds: if computer.is_some() { 55 } else { 15 },
        },
        computer,
    )?
    .execute(api)
}

pub(super) fn apply_saved(state: &mut State, id: &str, operation: &str, new_vendor: bool) {
    match operation {
        "vendor-save" | "vendor-delete" => {
            let draft = if new_vendor { "new" } else { id };
            for field in [
                "name",
                "engine",
                "attempt",
                "url",
                "key",
                "confirm",
                "sync-done",
            ] {
                state.edits.remove(&format!("vendor-{field}-{draft}"));
            }
            if state
                .edits
                .get("providers-open")
                .is_some_and(|edit| edit.text == draft)
            {
                if new_vendor {
                    state
                        .edits
                        .insert("providers-open".into(), TextEdit::new(id));
                } else if operation == "vendor-delete" {
                    state.edits.remove("providers-open");
                }
            }
        }
        "logout" | "uninstall" => {
            for prefix in [
                "provider-confirm-logout-",
                "provider-confirm-uninstall-",
                "provider-key-",
                "provider-code-",
            ] {
                state.edits.remove(&format!("{prefix}{id}"));
            }
        }
        _ => {}
    }
}

pub(super) fn code_saved(state: &mut State, id: &str, job: &str) {
    state.provider_code_saved(id, job);
}

#[cfg(test)]
#[path = "provider_actions_tests.rs"]
mod tests;
