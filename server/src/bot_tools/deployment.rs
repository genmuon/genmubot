//! SSH/SFTP for named, explicitly enabled Team Bot connections.
use super::*;

pub const CONNECTOR: &str = "ssh-deploy";
#[cfg(all(test, unix))]
pub const METHOD: &str = "DEPLOY";
#[cfg(all(test, unix))]
pub const ROUTE: &str = "/deploy";
#[cfg(unix)]
const WRITE_METHOD: &str = "SSH";
#[cfg(unix)]
const WRITE_ROUTE: &str = "/ssh";
pub const IMPORT_ROUTE: &str = "/ssh/import";
pub const TOOL: &str = "team_ssh";
pub const SETUP_TOOL: &str = "ssh_deployment_setup";
pub const IMPORT_TOOL: &str = "ssh_deployment_import";

#[cfg(unix)]
use crate::hooks::ssh_deploy::{RemoteOp, SshApproval, SshImportApproval, SshImportRequest};

#[cfg(unix)]
pub struct TeamNodeDownload {
    pub workspace: String,
    pub bytes: Vec<u8>,
}

pub fn is_import(connector: &str, path: &str) -> bool {
    connector == CONNECTOR && path == IMPORT_ROUTE
}

/// The named connection's saved policy is copied by the server into the approval body.
pub fn production(connector: &str, body: &Value) -> bool {
    connector == CONNECTOR && body["production"] == true
}

#[cfg(unix)]
pub fn definition(a: &App, bot: &str) -> Option<Value> {
    if !a.hooks.vault().has_run_vault(a) {
        return None;
    }
    definition_for(a.hooks.vault().ssh_names(a, bot))
}

#[cfg(not(unix))]
pub fn definition(_: &App, _: &str) -> Option<Value> {
    None
}

#[cfg(unix)]
pub fn setup_definition(a: &App) -> Option<Value> {
    if !a.hooks.vault().has_run_vault(a) {
        return None;
    }
    Some(tool(
        SETUP_TOOL,
        "显示团队保险箱的手动 SSH / SFTP 配置入口。用户要求从工作目录导入现有密钥或发审批卡时，使用 ssh_deployment_import。",
        json!({"type":"object","additionalProperties":false,"properties":{}}),
    ))
}

#[cfg(not(unix))]
pub fn setup_definition(_: &App) -> Option<Value> {
    None
}

#[cfg(unix)]
pub fn import_definition(a: &App) -> Option<Value> {
    if !a.hooks.vault().has_run_vault(a) {
        return None;
    }
    Some(tool(
        IMPORT_TOOL,
        "用户要求导入工作目录中的 SSH 私钥或发出「导入并测试连接」审批卡时，提交这个工具。只传文件路径和连接资料。管理员批准后，服务会核对主机指纹并验证 SSH 公钥认证，成功后加密保存。缺少资料时请向用户确认。不要读取或发送私钥内容，也不要猜测文件路径或主机指纹。",
        json!({
            "type":"object",
            "additionalProperties":false,
            "required":["target","workspace","host","user","host_fingerprint"],
            "properties":{
                "target":{"type":"string","description":"给这个 SFTP 连接取的名称。"},
                "workspace":{"type":"string","description":"本次工作目录中 .genmubot/ssh/ 下的已有专用私钥文件。"},
                "host":{"type":"string","description":"用户指定的服务器地址。"},
                "port":{"type":"integer","minimum":1,"maximum":65535,"default":22},
                "user":{"type":"string","description":"用户指定的 SSH 登录账号。"},
                "host_fingerprint":{"type":"string","description":"用户已核验的服务器主机公钥 SHA256 指纹。"}
            }
        }),
    ))
}

#[cfg(not(unix))]
pub fn import_definition(_: &App) -> Option<Value> {
    None
}

#[cfg(unix)]
fn definition_for(targets: Vec<String>) -> Option<Value> {
    if targets.is_empty() {
        return None;
    }
    Some(tool(
        TOOL,
        "使用管理员已批准的具名连接执行 SFTP 列目录、下载或上传，或在允许远程命令的连接执行一条 SSH 命令。正式目标的上传和远程命令必须由管理员批准，其他目标遵循此 Bot 的批准方式。结果另行返回，不要重复提交。只按成员当前请求操作。target 是已配置名称，不是服务器地址。上传替换时，remote 填同目录临时文件路径，replace 填正式路径。workspace 填当前工作区文件路径。连接凭据由团队服务器保管。",
        json!({
            "type": "object", "required": ["operation", "target"], "additionalProperties": false,
            "properties": {
                "target": {"type":"string","enum":targets},
                "operation": {"type":"string","enum":["list","download","upload","command"]},
                "remote": {"type":"string"}, "workspace":{"type":"string"},
                "replace":{"type":"string"}, "command":{"type":"string"}
            }
        }),
    ))
}

#[cfg(unix)]
impl Scope {
    pub(super) async fn import_deployment(&self, arguments: Value) -> Result<Value, String> {
        if !(self.team
            && self.app.hooks.policy().shared(&self.app)
            && self.app.hooks.vault().has_run_vault(&self.app))
        {
            return Err("这个 Bot 没有团队 SSH 部署设置。".into());
        }
        let import: SshImportRequest = serde_json::from_value(arguments)
            .map_err(|_| "请提供工作区密钥路径、连接名称、服务器、登录账号和已核验的主机指纹。")?;
        let approval = self
            .app
            .hooks
            .vault()
            .ssh_import_approval(&self.app, &self.bot, &self.task, import)
            .await?;
        let request = ConnectorRequest {
            connector: CONNECTOR.into(),
            method: WRITE_METHOD.into(),
            path: IMPORT_ROUTE.into(),
            query: Default::default(),
            body: Some(json!(approval)),
        };
        crate::approvals::submit_deployment(&self.app, &self.bot, &self.task, &request)
            .map_err(|error| error.1)
    }

    pub(super) fn setup_deployment(&self, arguments: Value) -> Result<Value, String> {
        if !self.team
            || !self.app.hooks.policy().shared(&self.app)
            || !self.app.hooks.vault().has_run_vault(&self.app)
        {
            return Err("这个 Bot 没有团队 SSH 部署设置。".into());
        }
        if !arguments
            .as_object()
            .is_some_and(|fields| fields.is_empty())
        {
            return Err("请使用 ssh_deployment_import 提交密钥导入审批。".into());
        }
        let save = || -> rusqlite::Result<bool> {
            let c = self.app.db();
            let direct: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM bot_messages m JOIN tasks t ON m.task_id=t.id
                 WHERE t.id=?1 AND t.bot_id=?2 AND t.status='running'
                 AND m.origin='user' AND m.author IS NOT NULL)",
                params![self.task, self.bot],
                |row| row.get(0),
            )?;
            if !direct {
                return Ok(false);
            }
            let already_opened: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND kind='runner_notice'
                 AND json_extract(data,'$.reason')='ssh_deployment_setup')",
                [&self.task],
                |row| row.get(0),
            )?;
            if !already_opened {
                event(
                    &c,
                    &self.task,
                    "runner_notice",
                    json!({"reason":"ssh_deployment_setup"}),
                )?;
            }
            Ok(true)
        };
        if !save().map_err(|_| "无法打开 SSH 部署配置。")? {
            return Err("请让成员在团队 Bot 对话中发起配置。".into());
        }
        Ok(json!({
            "status":"shown",
            "message":"配置入口已显示。请让管理员在团队保险箱保存连接，再到这个 Bot 的权限和连接授权目标并开启 SSH / SFTP。"
        }))
    }

    pub(super) async fn use_ssh(&self, arguments: Value) -> Result<Value, String> {
        dispatch_ssh(&self.app, &self.bot, &self.task, arguments, None)
            .await
            .map(|(value, _)| value)
    }
}

/// Called by the authenticated run-tool route only after the designated team node claimed the run.
#[cfg(unix)]
pub async fn use_team_node(
    a: &App,
    job: &str,
    arguments: Value,
) -> Result<(Value, Option<TeamNodeDownload>), String> {
    let denied = "这个执行节点未获准运行团队 Bot。";
    let (task, bot, node): (String, String, String) = a.db().query_row(
        "SELECT t.id,t.bot_id,r.node FROM runs r JOIN tasks t ON t.id=r.task_id
         WHERE r.run=?1 AND r.node<>?2 AND t.status='running' AND json_extract(r.caps,'$.team_run')=1",
        params![job, crate::node::SERVER],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).map_err(|_| denied)?;
    dispatch_ssh(a, &bot, &task, arguments, Some(&node)).await
}

#[cfg(unix)]
async fn dispatch_ssh(
    a: &App,
    bot: &str,
    task: &str,
    mut arguments: Value,
    node: Option<&str>,
) -> Result<(Value, Option<TeamNodeDownload>), String> {
    let invalid = || "请填写 SSH / SFTP 连接名称和操作。".to_owned();
    let target = arguments
        .as_object_mut()
        .and_then(|object| object.remove("target"))
        .and_then(|name| {
            name.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .ok_or_else(invalid)?;
    let request: RemoteOp = serde_json::from_value(arguments).map_err(|_| invalid())?;
    if !a.hooks.vault().has_run_vault(a) {
        return Err("这个 Bot 没有 SSH / SFTP 连接。".into());
    }
    if let Some(path) = request
        .source_path()
        .or(request.download_path())
        .filter(|_| node.is_some())
    {
        let path = std::path::Path::new(path);
        if path.as_os_str().len() > 4096
            || path.file_name().is_none()
            || path.is_absolute() && request.download_path().is_some()
            || path.components().any(|part| match part {
                std::path::Component::Normal(name) => {
                    let name = name.to_string_lossy();
                    name.eq_ignore_ascii_case(".genmubot") || name.chars().any(char::is_control)
                }
                std::path::Component::ParentDir => true,
                _ => false,
            })
        {
            return Err("请填写执行节点工作目录中的文件路径。".into());
        }
    }
    if request.requires_approval() {
        let (approved, artifact) = a
            .hooks
            .vault()
            .ssh_approval_on(a, bot, task, &target, request, node)
            .await?;
        let recorded = ConnectorRequest {
            connector: CONNECTOR.into(),
            method: WRITE_METHOD.into(),
            path: WRITE_ROUTE.into(),
            query: Default::default(),
            body: Some(json!(approved)),
        };
        let reply = crate::approvals::submit_prepared(a, bot, task, &recorded, || {
            if let Some(bytes) = artifact {
                let digest = approved
                    .file_sha256
                    .as_deref()
                    .ok_or_else(|| bad("上传文件已变更，请重新提交。"))?;
                a.hooks
                    .vault()
                    .store_ssh_artifact(a, task, digest, &bytes)?;
            }
            Ok(())
        })
        .map_err(|error| error.1)?;
        return Ok((reply, None));
    }
    let (reply, bytes) = a
        .hooks
        .vault()
        .use_ssh_on(a, bot, task, &target, &request, None, node)
        .await?;
    let download = bytes
        .zip(request.download_path())
        .map(|(bytes, workspace)| TeamNodeDownload {
            workspace: workspace.to_owned(),
            bytes,
        });
    Ok((reply, download))
}

// Saved, old approval records remain readable, but are never executed.
#[cfg(unix)]
pub async fn run(
    a: &App,
    bot: &str,
    task: &str,
    id: &str,
    request: &ConnectorRequest,
    allow_ssh_command: bool,
) -> Result<Value, String> {
    if request.method == WRITE_METHOD && request.path == IMPORT_ROUTE {
        let import: SshImportApproval =
            serde_json::from_value(request.body.clone().unwrap_or_default())
                .map_err(|_| "操作和显示的内容不一致")?;
        let mut result = a
            .hooks
            .vault()
            .import_ssh(a, bot, task, id, &import, allow_ssh_command)
            .await?;
        result["status"] = json!(200);
        return Ok(result);
    }
    if request.method != WRITE_METHOD || request.path != WRITE_ROUTE {
        return Err("固定脚本部署已停用，请改用团队 Bot 的 SSH / SFTP 连接。".into());
    }
    let approved: SshApproval = serde_json::from_value(request.body.clone().unwrap_or_default())
        .map_err(|_| "操作和显示的内容不一致")?;
    let (mut result, _) = a
        .hooks
        .vault()
        .use_ssh_on(
            a,
            bot,
            task,
            &approved.target,
            &approved.request,
            Some((id, &approved)),
            approved.node.as_deref(),
        )
        .await?;
    result["status"] = json!(200);
    Ok(result)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn exposes_only_configured_target_names_and_requires_the_requested_name() {
        assert!(definition_for(vec![]).is_none());
        let one = definition_for(vec!["测试".into()]).unwrap();
        assert_eq!(
            one["inputSchema"]["required"],
            json!(["operation", "target"])
        );
        assert_eq!(
            one["inputSchema"]["properties"]["target"]["enum"],
            json!(["测试"])
        );

        let several = definition_for(vec!["测试".into(), "正式".into()]).unwrap();
        assert_eq!(
            several["inputSchema"]["required"],
            json!(["operation", "target"])
        );
        assert_eq!(
            several["inputSchema"]["properties"]["target"]["enum"],
            json!(["测试", "正式"])
        );
        assert_eq!(several["inputSchema"]["additionalProperties"], false);
        assert!(several["inputSchema"]["properties"]["host"].is_null());
    }
}
