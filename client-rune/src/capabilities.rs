//! Unified capability and feature-gate matrix for editions, purchasable modules, node capabilities,
//! and Normal vs. Developer mode.
//!
//! Keep all UI feature visibility decisions here rather than scattering ad-hoc `s.developer` or
//! `s.team().is_none()` checks across view modules.

use crate::model::State;
use serde_json::Value;

fn node_cap(s: &State, key: &str, default: bool) -> bool {
    s.boot["node_capabilities"][key]
        .as_bool()
        .unwrap_or(default)
}

// ---- Node / Edition capabilities ----

/// Adapt only the outbound body. A failed send must restore the original draft.
pub(crate) fn adapt_widget_reply(body: &mut Value, boot: &Value) {
    let Some(reply) = body.get_mut("reply") else {
        return;
    };
    let caps = &boot["node_capabilities"];
    if caps["widget_sources"] != true
        && let Some(plain) = crate::composition::WidgetSource::selection(reply)
    {
        *reply = plain;
    }
    if caps["widget_cards"] != true
        && let Some(fields) = reply.as_object_mut()
    {
        fields.remove("card");
    }
}

/// The host keeps an answer that is regenerated; an older one can only delete it.
pub(crate) fn node_answer_versions(boot: &Value) -> bool {
    boot["node_capabilities"]["answer_versions"] == true
}

pub(crate) fn node_terminal(s: &State) -> bool {
    node_cap(s, "terminal", s.team().is_none())
}

pub(crate) fn node_computer_use(s: &State) -> bool {
    node_cap(s, "computer_use", s.team().is_none())
}

pub(crate) fn node_remote_screen(s: &State) -> bool {
    node_cap(s, "remote_screen", s.team().is_none())
}

pub(crate) fn node_local_chats(s: &State) -> bool {
    node_cap(s, "local_chats", s.team().is_none())
}

pub(crate) fn node_custom_vendors(s: &State) -> bool {
    node_cap(s, "custom_vendors", true)
}

pub(crate) fn terminal_for_bot(s: &State, bot: &Value) -> bool {
    s.developer
        && node_terminal(s)
        && !crate::model::chat_only(bot)
        && !bot["members"].is_array()
        && bot["special"].is_null()
}

pub fn is_team_owner(s: &State) -> bool {
    s.hooks.session().company_signed_in_user(s) == Some("owner")
}

/// Team owners can inspect billing & invoices without leaving their team workbench.
pub fn billing_available(s: &State) -> bool {
    s.hooks.session().has_account(s) && (s.team().is_none() || is_team_owner(s))
}

// ---- Normal Mode capabilities (always available regardless of developer switch) ----

/// General `/` commands: Bot skills, `/compact`, `/clear`, `/plan`.
pub(crate) fn slash_general(_s: &State) -> bool {
    true
}

fn primary_platform(s: &State) -> &str {
    s.boot["platform"]
        .as_str()
        .filter(|p| !p.is_empty())
        .unwrap_or(std::env::consts::OS)
}

/// Whether the server can launch a read-only Plan Mode turn for `bot` without failing closed.
pub(crate) fn plan_mode_for_bot(s: &State, bot: &Value) -> bool {
    if bot["members"].is_array() || !bot["special"].is_null() {
        return false;
    }
    let source = crate::view::panels::extras::portrait_model(s, bot)
        .map(|(_, source)| source)
        .unwrap_or(bot);
    let provider = source["provider"]
        .as_str()
        .filter(|p| !p.is_empty())
        .or_else(|| bot["provider"].as_str())
        .unwrap_or("");
    let has_vendor = source["vendor"].as_str().is_some_and(|v| !v.is_empty());
    let team = bot["team"].is_object() || s.team().is_some();
    if team {
        return provider != "antigravity";
    }
    // Personal/local Cursor (Grok Build) always fails closed under the local vault boundary.
    if provider == "cursor" {
        return false;
    }
    let remote_computer = bot["computer"]
        .as_str()
        .is_some_and(|id| !id.is_empty() && id != "server");
    if remote_computer {
        // Remote execution nodes enforce their own OS sandbox rather than the primary's OS.
        return true;
    }
    let platform = primary_platform(s);
    if provider == "antigravity" && platform != "macos" {
        return false;
    }
    if platform == "windows" {
        // On Windows, read-only local turns only pass the vault boundary on native Codex CLI.
        return provider == "codex" && !has_vendor;
    }
    true
}

pub(crate) fn plan_mode(s: &State) -> bool {
    s.selected
        .as_deref()
        .and_then(|id| s.bots.iter().find(|b| b["id"].as_str() == Some(id)))
        .is_some_and(|bot| plan_mode_for_bot(s, bot))
}

pub(crate) fn chat_side_resizable(_s: &State) -> bool {
    true
}

// ---- Developer Mode capabilities (explicitly gated on `s.developer`) ----

/// Developer-only `/` commands such as `/review`.
pub(crate) fn slash_dev(s: &State) -> bool {
    s.developer
}

pub(crate) fn github_repos_config(s: &State) -> bool {
    s.developer
}

pub(crate) fn github_auto_follow(s: &State) -> bool {
    s.developer
}

pub(crate) fn chat_side_dev_tabs(s: &State) -> bool {
    s.developer
}

/// Unified gate for all SSH / SFTP vault keygen, chat notices, Bot deployment toggles,
/// and per-operation SSH/GitHub approval controls.
pub(crate) fn ssh_deployment(s: &State) -> bool {
    s.developer
}

pub(crate) fn custom_mcp(s: &State) -> bool {
    s.developer
}

/// Importing AI memories, chat exports, and agent rules into a Bot (Normal Mode, personal only).
pub(crate) fn local_chat_import(s: &State) -> bool {
    node_local_chats(s)
}

/// Importing local Codex / Claude Code CLI transcripts into a Bot (Normal Mode, personal only).
pub(crate) fn local_cli_chat_import(s: &State) -> bool {
    node_local_chats(s)
}

/// When false (Normal mode), productivity & communication connector groups lead the catalog.
pub(crate) fn connector_dev_categories_first(s: &State) -> bool {
    s.developer
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normal_mode_exposes_general_efficiency_and_hides_dev_tools() {
        let mut s = State::default();
        assert!(!s.developer);
        assert!(slash_general(&s));
        assert!(!plan_mode(&s));
        s.bots.push(json!({"id": "b1", "provider": "codex"}));
        s.selected = Some("b1".into());
        assert!(plan_mode(&s));
        assert!(chat_side_resizable(&s));
        assert!(!slash_dev(&s));
        assert!(!ssh_deployment(&s));
        assert!(!github_repos_config(&s));
        assert!(!custom_mcp(&s));
        assert!(local_chat_import(&s));
        assert!(local_cli_chat_import(&s));
        assert!(!connector_dev_categories_first(&s));
    }

    #[test]
    fn developer_mode_unlocks_dev_tools_and_respects_node_capabilities() {
        let mut s = State {
            developer: true,
            ..State::default()
        };
        assert!(slash_dev(&s));
        assert!(ssh_deployment(&s));
        assert!(github_repos_config(&s));
        assert!(custom_mcp(&s));
        assert!(local_chat_import(&s));
        assert!(local_cli_chat_import(&s));

        // Team container without local chats hides local chat import even in developer mode.
        s.boot = json!({"team": {"company": "c1", "user": "tanaka", "modules": ["team.core"]}});
        assert!(!local_chat_import(&s));
        assert!(!local_cli_chat_import(&s));

        // Node capability explicitly unlocks terminal in team edition.
        s.boot["node_capabilities"] = json!({"terminal": true});
        assert!(terminal_for_bot(&s, &json!({"id": "b1"})));
    }
}
