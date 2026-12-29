//! Stable codes on terminal events. The sentence is retained for older clients.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TurnFailure {
    CliMissing,
    CliAuthExpired,
    ApiKeyRefused,
    ModelUnavailable,
    RateLimited,
    Quota,
    Upstream,
    Network,
    NodeOffline,
    PermissionDenied,
    Other,
}

pub(crate) const MODEL_GONE: &str = "模型已不可用，请重新选择。";
pub(crate) const MODEL_ACCESS_DENIED: &str =
    "模型供应商拒绝了访问，请确认账号有权使用这个模型，或切换模型";
pub const KEY_REFUSED: &str = "模型供应商拒绝了这次请求，可能是 API Key 失效，或不能用这个模型";
pub const NOT_SIGNED_IN: &str = "这个模型还没有登录，或登录已经失效";
pub(crate) const OLD_KEY_REFUSED: &str =
    "模型供应商拒绝了这次请求，到设置的模型供应商页检查 API Key 和模型";

pub(crate) fn matches_notice(message: &str, pattern: &str) -> bool {
    match pattern.split_once("{0}") {
        Some((before, after)) => message
            .split_once(before)
            .is_some_and(|(_, rest)| rest.contains(after)),
        None => message.contains(pattern),
    }
}

impl TurnFailure {
    pub(crate) fn read(data: &Value) -> Option<Self> {
        let code = data.get("failure_code")?.as_str()?;
        Self::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(code))
            .ok()
    }

    // For pre-code messages and notices, which can already be in the user's language.
    pub(crate) fn from_notice(
        message: &str,
        matches: impl Fn(&str, &[&str]) -> bool,
    ) -> Option<Self> {
        use TurnFailure::*;
        if message.contains("Cannot launch ") {
            return Some(CliMissing);
        }
        const CAUSES: &[(TurnFailure, &[&str])] = &[
            (
                CliMissing,
                &[
                    "这个模型的程序还没装好",
                    "这个模型的程序还没装好，到设置的模型页安装",
                    "这个 CLI 还没有安装",
                    "请先安装这个 CLI",
                ],
            ),
            (
                CliAuthExpired,
                &[
                    NOT_SIGNED_IN,
                    "执行设备上的 CLI 未通过身份验证，请在「模型供应商」检查该设备的登录状态",
                    "请在「模型供应商」里这台 Mac 的分页登录对应 CLI，然后重试。",
                    "无法确认这台 Mac 的 Codex 订阅登录。",
                ],
            ),
            (
                ApiKeyRefused,
                &[
                    KEY_REFUSED,
                    OLD_KEY_REFUSED,
                    "该节点尚未配置这个供应商的 API Key",
                    "还没给 {0} 填 API Key，到设置的模型供应商页填上再发消息",
                    "这个 API Key 被拒绝了",
                    "公司的 API Key 无效",
                    "读不到公司的 API Key",
                ],
            ),
            (
                ModelUnavailable,
                &[
                    MODEL_ACCESS_DENIED,
                    MODEL_GONE,
                    "请在「模型供应商」开启「用于团队」并至少开放一个模型",
                    "请先在设置中配置至少一个模型或 CLI",
                    "本机 Claude Code 版本过旧，不支持当前模型。请到「设置 › 模型供应商」升级 Claude Code，或在终端运行 claude update 后重试。",
                ],
            ),
            (
                NodeOffline,
                &[
                    "执行节点不在线。",
                    "没有这个执行节点",
                    "这台电脑已不在团队执行节点中",
                    "执行节点发生变化，请重新检查。",
                    "选的电脑不在线，这段运行没有开始。",
                    "「{0}」不在线，这段运行没有开始。",
                    "没有找到这台电脑。请先在那台电脑上打开 Genmubot 并登录同一个账号。",
                ],
            ),
            (
                PermissionDenied,
                &[
                    "文件权限超出当前团队 Bot 的可用范围，请查看权限上限",
                    "等待期间文件权限变了，请重新发送。",
                    "命令尝试写入只读位置，写入已被拒绝。",
                    "执行节点的网络规则拒绝了此连接。",
                    "Grok Build 只能用「完全」文件权限运行，所以这次没有启动。",
                    "主人没让这个 Bot 用这个邮箱。要用的话，请主人到这个 Bot 的设置、权限和连接里打开",
                    "这个 bot 是只读权限，只能看应用窗口，不能操作。告诉用户需要做什么，由用户调高权限。",
                    "这个 bot 是只读权限，不能往工作目录存文件。",
                    "这个 Bot 未获授权使用 {0}，请在权限和连接中检查。",
                    "This bot has not been given that connector",
                    // The Bot's own daily cap is set on the same page.
                    "今天的用量到上限了，明天自动恢复，也可以在 Bot 设置里调高上限",
                ],
            ),
        ];
        CAUSES
            .iter()
            .find_map(|(code, phrases)| matches(message, phrases).then_some(*code))
    }
}
