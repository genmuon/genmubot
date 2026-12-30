use super::*;
use crate::bot_operations::{BotResult, Resource};
use crate::view::market::tests::tap;
use rune::{Cx, Env, Runtime};
use serde_json::json;

fn view(s: &State, _: &mut Cx<State>) -> El {
    let k = crate::theme::kit(false);
    let Some(actions) = menu(s, &k) else {
        return panel(s, &k).w_full().h_full();
    };
    col()
        .w_full()
        .h_full()
        .padding(8.0)
        .gap(4.0)
        .child(actions.build(&k))
        .children(submenu(s, &k).map(|g| g.build(&k)))
}
fn state() -> State {
    let mut s = State {
        fixture: true,
        ready: true,
        selected: Some("main".into()),
        bots: vec![
            json!({"id":"main","name":"Main","main":true,"special":null,"can_change_provider":true}),
            json!({"id":"target","name":"Target","main":false,"special":null,"can_change_provider":true,"pinned":false,"group_id":null}),
        ],
        groups: vec![
            json!({"id":null,"name":"未分组"}),
            json!({"id":"work","name":"Work"}),
        ],
        ..State::default()
    };
    open(&mut s, "target");
    s
}
fn operation(action: &Action) -> Option<&BotAction> {
    match action {
        Action::BotOperation(operation) => Some(operation),
        Action::Scoped { action, .. } => operation(action),
        _ => None,
    }
}

#[test]
fn context_menu_updates_its_target_without_changing_the_selected_chat() {
    let mut rt = Runtime::new(state(), view, (300.0, 650.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-menu-pin");
    assert_eq!(rt.state.selected.as_deref(), Some("main"));
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(action,BotAction::SetPinned{bot,pinned:true} if bot=="target"))
    );
    assert!(rt.state.panel.is_none());
}
#[test]
fn main_menu_never_offers_hide_or_delete_and_busy_delete_does_not_fire() {
    let mut s = state();
    open(&mut s, "main");
    let mut rt = Runtime::new(s, view, (300.0, 650.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-menu-hide").is_none());
    assert!(rt.find("bot-menu-delete").is_none());
    let mut s = state();
    s.bots[1]["can_change_provider"] = json!(false);
    let mut rt = Runtime::new(s, view, (300.0, 650.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-menu-delete");
    let reason = tr("任务运行中，完成后可删除");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(reason.as_str()))
    );
    assert!(!rt.state.bot_menu.deleting);
    assert!(rt.state.actions.is_empty());
}
#[test]
fn delete_needs_the_explicit_confirmation_button_and_binds_the_bot_id() {
    let mut rt = Runtime::new(state(), view, (300.0, 650.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-menu-delete");
    assert!(rt.state.actions.is_empty());
    assert!(rt.state.bot_menu.deleting);
    tap(&mut rt, "bot-delete-files");
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "bot-delete-cancel");
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "bot-menu-delete");
    tap(&mut rt, "bot-delete-confirm");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::DeleteBot{bot,intent:Intent::DeleteBot{bot:confirmed,files:false}} if bot=="target"&&confirmed=="target")));
}
#[test]
fn delete_can_include_the_context_bots_files() {
    let mut s = state();
    s.bots[1]["team"] = json!({"role":"admin"});
    let mut rt = Runtime::new(s, view, (300.0, 650.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-menu-delete");
    tap(&mut rt, "bot-delete-files");
    tap(&mut rt, "bot-delete-confirm");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::DeleteBot{bot,intent:Intent::DeleteBot{bot:confirmed,files:true}} if bot=="target"&&confirmed=="target")));
}
#[test]
fn keyboard_respects_the_move_lock() {
    let mut s = state();
    s.busy = true;
    assert!(!open_focused(&mut s, "bot-menu-move"));
    assert!(!s.bot_menu.moving && s.actions.is_empty());
    s.busy = false;
    assert!(open_focused(&mut s, "bot-menu-move"));
    assert!(s.bot_menu.moving);
}

#[test]
fn creating_a_group_moves_only_the_original_context_target_after_success() {
    let mut rt = Runtime::new(state(), view, (300.0, 650.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-menu-move");
    tap(&mut rt, "bot-group-name");
    // As long as the hint allows, and three bytes a character.
    let name = "カ".repeat(30);
    rt.paste(&name);
    rt.frame(0.0);
    tap(&mut rt, "bot-group-create");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(action,BotAction::CreateGroup{name:sent} if *sent==name))
    );
    rt.state.actions.clear();
    rt.state.selected = Some("main".into());
    apply_result(
        &mut rt.state,
        &BotResult {
            resource: Resource::Groups,
            value: json!({"id":"created"}),
            effect: Effect::CreatedGroup("created".into()),
            readback: None,
            refresh_workbench: true,
        },
    );
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::MoveToGroup{bot,group:Some(group)} if bot=="target"&&group=="created")));
}
#[test]
fn a_group_created_before_session_change_is_not_moved_using_a_new_session() {
    let mut s = state();
    s.fixture = false;
    s.backend_session = Some(2);
    s.bot_menu.pending_group = Some(PendingGroup {
        bot: "target".into(),
        session: Some(1),
    });
    apply_result(
        &mut s,
        &BotResult {
            resource: Resource::Groups,
            value: json!({"id":"created"}),
            effect: Effect::CreatedGroup("created".into()),
            readback: None,
            refresh_workbench: true,
        },
    );
    assert!(s.actions.is_empty());
    assert!(s.error.is_some());
}

#[test]
fn group_delete_requires_two_steps_resets_on_close_and_room_delete_hides_delete_files() {
    let mut s = state();
    s.groups = vec![json!({"id": "g1", "name": "工作"})];
    s.bot_menu.moving = true;
    s.bot_menu.aside = Aside::Groups;
    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            submenu(s, &k).map_or_else(rune::el, |m| m.build(&k))
        },
        (360.0, 420.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    // Step 1: clicking trash arms confirmation without dispatching DeleteGroup yet.
    tap(&mut rt, "bot-group-delete-g1");
    assert_eq!(
        rt.state.bot_menu.confirm_delete_group.as_deref(),
        Some("g1")
    );
    assert!(rt.state.actions.is_empty());
    assert!(rt.find("bot-group-delete-confirm-g1").is_some());
    let nodes = rt.accessibility_tree().nodes;
    let (_, confirm) = nodes
        .iter()
        .find(|(_, node)| node.author_id() == Some("bot-group-delete-confirm-g1"))
        .unwrap();
    let label = genmubot_client_core::i18n::t("删除分组 {0}", &["工作"]);
    assert_eq!(confirm.label(), Some(label.as_str()));

    // Closing the menu/submenu resets armed confirmation.
    crate::view::panels::close(&mut rt.state);
    assert!(rt.state.bot_menu.confirm_delete_group.is_none());
    assert!(!rt.state.bot_menu.moving);

    // Re-arm and confirm -> dispatches DeleteGroup and clears confirmation.
    rt.state.bot_menu.moving = true;
    rt.frame(0.0);
    tap(&mut rt, "bot-group-delete-g1");
    tap(&mut rt, "bot-group-delete-confirm-g1");
    assert!(rt.state.bot_menu.confirm_delete_group.is_none());
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|a| matches!(
                a,
                BotAction::DeleteGroup { group } if group == "g1"
            ))
    );

    // Room delete dialog must not offer `bot-delete-files` checkbox.
    let mut room_s = state();
    room_s.bots.push(json!({
        "id": "room-1",
        "name": "设计群",
        "members": ["target", "other"]
    }));
    room_s.bot_menu.bot = Some("room-1".into());
    room_s.bot_menu.deleting = true;
    let mut rt_room = Runtime::new(
        room_s,
        |s, _| {
            let k = crate::theme::kit(false);
            panel(s, &k)
        },
        (360.0, 320.0),
        Env::new(false, 1.0),
    );
    rt_room.frame(0.0);
    assert!(
        rt_room.find("bot-delete-files").is_none(),
        "room delete confirmation must not show delete-files checkbox"
    );
}

#[test]
fn opening_bot_menu_resets_stale_group_name_draft() {
    let mut s = state();
    s.bot_menu.group_name = TextEdit::new("stale-group");
    open(&mut s, "other");
    assert!(s.bot_menu.group_name.text.is_empty());
}

#[test]
fn chat_only_team_bot_menu_offers_personal_actions_and_hides_admin_mutations() {
    let mut s = state();
    s.bots.push(json!({
        "id": "team-member",
        "name": "Team Helper",
        "main": false,
        "special": null,
        "pinned": false,
        "can_change_provider": true,
        "team": {"role": "member"}
    }));
    open(&mut s, "team-member");
    assert_eq!(s.panel.as_deref(), Some("bot-menu"));
    assert_eq!(s.bot_menu.bot.as_deref(), Some("team-member"));

    let mut rt = Runtime::new(s, view, (300.0, 650.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-menu-pin").is_some());
    assert!(rt.find("bot-menu-unread").is_some());
    assert!(rt.find("bot-menu-hide").is_some());
    assert!(rt.find("bot-menu-rename").is_none());
    assert!(rt.find("bot-menu-delete").is_none());
    assert!(rt.find("bot-menu-main").is_none());
    assert!(rt.find("bot-menu-move").is_none());

    tap(&mut rt, "bot-menu-pin");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|a| matches!(
                a,
                BotAction::SetPinned { bot, pinned: true } if bot == "team-member"
            ))
    );
    rt.update(|s, _| {
        s.actions.clear();
        open(s, "team-member");
    });
    rt.frame(0.0);
    tap(&mut rt, "bot-menu-unread");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|a| matches!(
                a,
                BotAction::MarkUnread { bot } if bot == "team-member"
            ))
    );
    rt.update(|s, _| {
        s.actions.clear();
        open(s, "team-member");
    });
    rt.frame(0.0);
    tap(&mut rt, "bot-menu-hide");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|a| matches!(
                a,
                BotAction::SetHidden { bot, hidden: true } if bot == "team-member"
            ))
    );
}
