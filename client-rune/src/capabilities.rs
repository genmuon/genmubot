//! Unified capability and feature-gate matrix for editions, purchasable modules, node capabilities,
//! and Normal vs. Developer mode.
//!
//! Keep all UI feature visibility decisions here rather than scattering ad-hoc `s.developer` or
//! `s.team().is_none()` checks across view modules.

use crate::model::State;
use serde_json::Value;
use std::cell::RefCell;
use std::time::{Duration, Instant};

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

/// The IANA name of this device's time zone, where its system tells one. Asking takes a fifth of a
/// millisecond, too long for every card of a list on every frame, so an answer serves for a second.
pub(crate) fn device_zone() -> Option<String> {
    thread_local! {
        static SEEN: RefCell<Option<(Instant, Option<String>)>> = const { RefCell::new(None) };
    }
    SEEN.with_borrow_mut(|seen| match seen {
        Some((at, zone)) if at.elapsed() < Duration::from_secs(1) => zone.clone(),
        _ => {
            // Windows says "Etc/Unknown" for a zone it has no such name for, and Linux and Android
            // can have an empty one set.
            let zone = iana_time_zone::get_timezone()
                .ok()
                .filter(|zone| !zone.is_empty() && zone != "Etc/Unknown");
            *seen = Some((Instant::now(), zone.clone()));
            zone
        }
    })
}

/// Adds the time zone the request was written in, for the routines it makes. An older host refuses
/// the field, and reads their times on its own clock.
pub(crate) fn name_time_zone(body: &mut Value, boot: &Value) {
    if boot["node_capabilities"]["time_zones"] == true
        && let Some(zone) = device_zone()
    {
        body["time_zone"] = zone.into();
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

pub(crate) fn github_repos_for_bot(s: &State, bot: &Value) -> bool {
    bot["team"].is_object() || github_repos_config(s)
}

pub(crate) fn github_auto_follow(s: &State) -> bool {
    s.developer
}

pub(crate) fn github_auto_follow_for_bot(s: &State, bot: &Value) -> bool {
    bot["team"].is_object() || github_auto_follow(s)
}

pub(crate) fn github_approval_for_bot(s: &State, bot: &Value) -> bool {
    bot["team"].is_object() || s.developer
}

pub(crate) fn chat_side_dev_tabs(s: &State) -> bool {
    s.developer
}

/// Team Bot SSH / SFTP governance in `Bot Settings -> Permissions and Connections`.
/// SSH deployment applies exclusively to Team Bots and is never gated on personal Developer Mode.
pub(crate) fn ssh_deployment_for_bot(bot: &Value) -> bool {
    bot["team"].is_object()
}

/// Team Bot Vault SSH key generation and server configuration for Team Admins.
pub(crate) fn team_ssh_deployment(s: &State) -> bool {
    s.team().is_some_and(|team| team["guest"] != true) && s.hooks.session().is_team_admin(s)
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
        let personal = json!({"id": "b1", "provider": "codex"});
        let team_bot = json!({"id": "tb1", "provider": "codex", "team": {"role": "admin"}});
        s.bots.push(personal.clone());
        s.selected = Some("b1".into());
        assert!(plan_mode(&s));
        assert!(chat_side_resizable(&s));
        assert!(!slash_dev(&s));
        assert!(!ssh_deployment_for_bot(&personal));
        assert!(!github_repos_config(&s));
        assert!(!github_repos_for_bot(&s, &personal));
        assert!(!github_auto_follow_for_bot(&s, &personal));
        assert!(!github_approval_for_bot(&s, &personal));
        assert!(ssh_deployment_for_bot(&team_bot));
        assert!(github_repos_for_bot(&s, &team_bot));
        assert!(github_auto_follow_for_bot(&s, &team_bot));
        assert!(github_approval_for_bot(&s, &team_bot));
        assert!(!team_ssh_deployment(&s));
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
        let personal = json!({"id": "b1", "provider": "codex"});
        assert!(slash_dev(&s));
        assert!(!ssh_deployment_for_bot(&personal));
        assert!(github_repos_config(&s));
        assert!(github_repos_for_bot(&s, &personal));
        assert!(github_auto_follow_for_bot(&s, &personal));
        assert!(github_approval_for_bot(&s, &personal));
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
