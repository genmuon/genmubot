//! UI interaction tests: widgets, rooms, and the composer.
use super::*;

#[test]
fn the_calendar_widget_groups_its_week_and_opens_an_event() {
    let mut s = state();
    s.boot = json!({"connectors":[{"id":"calendar","status":"connected"}]});
    s.islands = vec![json!({"id":"cal","kind":"calendar","name":"日历"})];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("island-add");
    assert!(rt.no("island-add-calendar"), "one widget per app");
    rt.clicks(&["panel-close", "island-bookmark-cal"]);
    assert_eq!(reads(&rt), ["/connector-widgets/calendar"]);
    rt.upd(|s| {
        super::connector_widget::answer(
            s,
            "/connector-widgets/calendar".into(),
            Ok(json!({"events":[
                {"title":"合成会议","start":"2099-01-01T10:00:00Z","end":"2099-01-01T11:00:00Z","all_day":false,"place":"","url":"https://calendar.google.com/event?eid=one"},
                {"title":"","start":"2099-01-02","end":"2099-01-03","all_day":true,"place":"","url":"http://not-https.invalid"}
            ]})),
        );
    });
    assert!(rt.shows("（无标题）"));
    rt.tap_key("widget-row-r.0.0.0");
    assert_eq!(rt.panel(), Some(super::connector_widget::calendar::CARD));
    assert_eq!(
        super::connector_widget::calendar::link(&rt.state).as_deref(),
        Some("https://calendar.google.com/event?eid=one")
    );
}

#[test]
fn the_notion_widget_searches_on_enter_and_lists_pages() {
    let mut s = state();
    s.islands = vec![json!({"id":"no","kind":"notion","name":"Notion"})];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("island-bookmark-no");
    // Before any search the pane is not blank: it reads every shelf of the owner's sidebar and
    // lists each under its name, or says there are no pages.
    let shelves = "/connector-widgets/notion?q=";
    assert_eq!(reads(&rt), [shelves]);
    let answer = |rt: &mut Runtime<State>, reply: Value| {
        rt.upd(|s| {
            s.connector_widgets.reading.insert(shelves.into());
            super::connector_widget::answer(s, shelves.into(), Ok(reply));
            s.actions.clear();
        });
    };
    answer(&mut rt, json!({"sections":[]}));
    assert!(rt.shows("没有页面"));
    answer(
        &mut rt,
        json!({"sections":[{"label":"私人","pages":[{"title":"合成周报","icon":"📊"}]}]}),
    );
    assert!(rt.shows("私人") && rt.shows("📊 合成周报"));
    rt.tap_key("notion-search/value/input");
    commit_ime(&mut rt, "合成 计划");
    key_press(&mut rt, Key::Enter);
    let path = "/connector-widgets/notion?q=%E5%90%88%E6%88%90+%E8%AE%A1%E5%88%92";
    assert_eq!(reads(&rt), [path]);
    rt.upd(|s| {
        super::connector_widget::answer(
            s,
            path.into(),
            Ok(
                json!({"pages":[{"title":"合成页面","url":"https://www.notion.so/page","edited":""}]}),
            ),
        );
    });
    // A page opens in its card here, not in Notion.
    rt.tap_key("widget-row-r.0.0.0");
    let card = super::connector_widget::notion::CARD;
    assert_eq!(rt.panel(), Some(card));
    assert!(!has_action(&rt, |a| matches!(a, Action::OpenUrl(_))));
}

#[test]
fn a_change_of_language_reads_the_connector_widgets_again() {
    let mut s = state();
    s.islands = vec![json!({"id":"no","kind":"notion","name":"Notion"})];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("island-bookmark-no");
    let shelves = "/connector-widgets/notion?q=";
    rt.update(|s, _| {
        super::connector_widget::answer(s, shelves.into(), Ok(json!({"sections":[]})));
        s.actions.clear();
        // What was read is in the old language, shelf names and PR labels alike.
        super::connector_widget::reread(s);
    });
    assert!(!rt.state.panel_cache.contains_key(shelves));
    assert_eq!(reads(&rt), [shelves]);
}

#[test]
fn a_key_pressed_on_an_unfinished_form_goes_to_the_missed_field_and_marks_it() {
    let mut s = state();
    s.panel = Some("new-bot".into());
    let mut rt = runtime(s, (1180.0, 800.0));
    let marked = |rt: &Runtime<State>| {
        let edit = &rt.state.edits["new-bot-name"];
        edit.focused && crate::view::field::state(&rt.state, "new-bot-name", edit).invalid
    };
    click(&mut rt, "create-bot");
    assert!(marked(&rt) && rt.state.actions.is_empty() && rt.state.error.is_none());
    // The mark goes with the first letter, and the same key now creates.
    rt.update(|s, _| s.edit_mut("new-bot-name").text = "甲".into());
    rt.frame(0.0);
    assert!(!marked(&rt));
    click(&mut rt, "create-bot");
    assert_eq!(rt.state.actions.len(), 1);
}

#[test]
fn creating_a_bot_captures_the_selected_group_and_keeps_the_default_engine() {
    let mut s = state();
    s.panel = Some("new-bot".into());
    s.groups = vec![json!({"id":"group-1","name":"工作"})];
    s.ed("new-bot-name", "合成助手");
    s.ed("new-bot-purpose", " 每月对账\n ");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.hidden(&["new-bot-group-trigger", "new-bot-approval-select-trigger"]);
    rt.tap_key("new-bot-options");
    let (group, approval) = (
        rect(&rt, "new-bot-group-trigger"),
        rect(&rt, "new-bot-approval-select-trigger"),
    );
    let (template, name) = (
        rect(&rt, "new-bot-template-trigger"),
        rect(&rt, "field-new-bot-name"),
    );
    // Template and Advanced share the first row, group and approval the second.
    let options = rect(&rt, "new-bot-options");
    assert_eq!((template[0], template[1]), (name[0], options[1]));
    assert!((options[0] + options[2] - name[0] - name[2]).abs() < 1.);
    assert_eq!((group[0], group[1]), (name[0], approval[1]));
    assert!((group[2] - approval[2]).abs() < 1.0 && group[1] >= template[1] + template[3]);
    let face = rect(&rt, "new-bot-avatar");
    assert!(face[2] >= 3.0 * name[3] && face[1] + face[3] <= name[1]);
    assert!((face[0] + face[2] * 0.5 - name[0] - name[2] * 0.5).abs() < 1.0);
    rt.clicks(&[
        "new-bot-group-trigger",
        "option1",
        "new-bot-approval-select-trigger",
    ]);
    rt.clicks(&["option1", "new-bot-options"]);
    rt.shown(&["new-bot-group-trigger", "new-bot-approval-select-trigger"]);
    rt.tap_key("create-bot");
    assert!(matches!(
        last_act(&rt),
        Some(Action::CreateBot { name, emoji, appearance, group: Some(crate::model::GroupPick::Id(group)), approval: Some(mode), purpose, provider: None })
            if name == "合成助手" && emoji == "🤖" && appearance.is_empty() && group == "group-1" && mode == "auto" && purpose == "每月对账"
    ));
}

#[test]
fn a_group_made_with_a_new_bot_keeps_its_whole_name() {
    let name = "组".repeat(30);
    let mut s = state();
    s.panel = Some("new-bot".into());
    s.ed("new-bot-name", "合成助手");
    s.ed("new-bot-group-id", "\u{0}new");
    s.ed("new-bot-group-name", &name);
    let mut rt = runtime(s, (1180.0, 900.0));
    rt.tap_key("create-bot");
    assert!(matches!(
        last_act(&rt),
        Some(Action::CreateBot { group: Some(crate::model::GroupPick::New(sent)), .. }) if *sent == name
    ));
}

#[test]
fn creating_a_robot_captures_the_selected_appearance() {
    let mut s = state();
    s.panel = Some("new-bot".into());
    s.ed("new-bot-name", "机器人");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("new-bot-avatar");
    assert!(rt.has("bot-avatar-dialog"));
    rt.tap_key("bot-avatar-shape_08");
    key_press(&mut rt, Key::Escape);
    assert!(rt.no("bot-avatar-dialog"));
    assert_eq!(
        rt.state.new_bot_look.preview("🤖")["avatar_shape"],
        "shape_05"
    );
    assert_eq!(rt.edit("new-bot-name"), "机器人");
    rt.clicks(&[
        "new-bot-avatar",
        "bot-avatar-shape_09",
        "bot-avatar-face-swatch-1",
    ]);
    rt.tap_key("new-bot-avatar-done");
    assert!(rt.no("bot-avatar-dialog") && rt.state.actions.is_empty());
    rt.tap_key("create-bot");
    assert!(
        matches!(last_act(&rt), Some(Action::CreateBot { emoji, appearance, .. })
        if emoji == "🤖" && *appearance == *json!({"avatar_shape":"shape_09","avatar_face":"#6f50f2"}).as_object().unwrap())
    );
}

#[test]
fn the_avatar_picker_has_no_emoji_and_its_meme_style_picks_a_meme() {
    let mut s = state();
    s.panel = Some("new-bot".into());
    s.ed("new-bot-name", "奶蛙");
    let mut rt = runtime(s, (1180.0, 1400.0));
    rt.tap_key("new-bot-avatar");
    assert!(rt.no("emoji-search/value/input") && rt.has("bot-avatar-shape_09"));
    rt.tap_key("bot-avatar-material-meme");
    assert!(rt.no("bot-avatar-shape_09") && rt.has("bot-avatar-meme-man"));
    rt.clicks(&["bot-avatar-milk-frog", "new-bot-avatar-done", "create-bot"]);
    assert!(
        matches!(last_act(&rt), Some(Action::CreateBot { emoji, appearance, .. })
        if emoji == "🤖" && appearance["avatar_material"] == "milk-frog")
    );
}

#[test]
fn creating_a_room_requires_two_eligible_bots_and_preserves_their_order() {
    let mut s = state();
    s.bots.extend([
        json!({"id":"hidden","name":"隐藏","hidden":true}),
        json!({"id":"special","name":"小猫","special":"cat"}),
        json!({"id":"room","name":"已有群","members":["alpha","beta"]}),
    ]);
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&["new-bot", "bot-add-room"]);
    rt.hidden(&[
        "room-member-hidden",
        "room-member-special",
        "room-member-room",
    ]);
    rt.clicks(&["room-member-beta", "room-save"]);
    assert!(rt.state.actions.is_empty());
    rt.clicks(&["room-member-alpha", "room-save", "room-save"]);
    assert!(
        matches!(last_act(&rt), Some(Action::SaveRoom {id: None, name, members, upgrade:false, ..})
        if name.is_empty() && members == &["beta", "alpha"])
    );
}

#[test]
fn a_group_without_enough_available_bots_keeps_the_create_bot_shortcut() {
    let mut s = state();
    s.selected = None;
    s.bots[1]["deleted"] = json!(true);
    let mut rt = runtime(s, (390., 844.));
    rt.tap_key("new-bot");
    assert_eq!(rt.panel(), Some("new-bot"));
    rt.tap_key("new-bot-cancel");
    rt.upd(|s| island_dock::show(s, island_dock::COLLAB));
    assert!(rt.has("room-list") && rt.no("room-dialog"));
    rt.tap_key("rooms-create-bot");
    assert_eq!(rt.panel(), Some("new-bot"));
}

#[test]
fn one_group_entry_defaults_to_a_commander_at_both_widths() {
    for size in [(1180., 800.), (390., 844.)] {
        let mut s = state();
        s.selected = None;
        let mut rt = runtime(s, size);
        rt.tap_key("new-bot");
        rt.hidden(&["bot-collaboration", "settings-modal", "modal-shade"]);
        rt.shown(&["bot-add-new", "bot-add-room"]);
        rt.tap_key("bot-add-room");
        rt.hidden(&["room-commander", "room-discussion"]);
        assert!(rt.no("room-mode-auto"));
        rt.clicks(&["room-member-alpha", "room-member-beta", "room-save"]);
        assert!(rt.state.actions.is_empty() && rt.has("room-lead-beta"));
        rt.clicks(&["room-lead-beta", "room-save"]);
        assert!(
            matches!(last_act(&rt), Some(Action::SaveRoom { id: None, members, upgrade:false, .. })
            if members == &["beta", "alpha"])
        );
    }
}

#[test]
fn commander_room_picker_excludes_remote_company_bots_only_for_collaboration() {
    let mut s = state();
    s.bots[1]["team"] = json!({"role":"admin"});
    let mut rt = runtime(s, (1180., 800.));
    rt.tap_key("new-bot");
    assert_eq!(rt.panel(), Some("new-bot"));
    rt.clicks(&["new-bot-cancel", "island-bookmark-collaboration"]);
    assert!(rt.has("rooms-create-bot") && rt.no("room-member-beta"));

    let mut s = state();
    s.bots[1]["team"] = json!({"role":"admin"});
    s.bots.push(json!({"id":"gamma","name":"Local"}));
    let mut rt = runtime(s, (1180., 800.));
    rt.clicks(&["new-bot", "bot-add-room"]);
    assert!(rt.has("room-member-gamma") && rt.no("room-member-beta"));
    rt.tap_key("room-member-gamma");
    assert!(rt.no("room-member-beta"));
    rt.clicks(&["room-member-alpha", "room-save", "room-save"]);
    assert!(
        matches!(last_act(&rt), Some(Action::SaveRoom { members, upgrade:false, .. })
        if members == &["gamma", "alpha"])
    );

    let mut s = commander_room();
    s.bots
        .push(json!({"id":"other","name":"共享","team":{"role":"admin"}}));
    let mut rt = runtime(s, (1180., 800.));
    click_chat_action(&mut rt, "bot-settings");
    assert!(rt.no("room-add") && rt.no("room-member-other"));
}

fn commander_room() -> State {
    let mut s = state();
    s.bots.push(
        json!({"id":"team","name":"协作组","members":["alpha","beta"],
        "room_mode":"commander","coordination":{"commander":"alpha","phase":"idle"}}),
    );
    s.selected = Some("team".into());
    s
}

#[test]
fn commander_room_has_one_recipient_and_no_round_robin_or_peer_model_switches() {
    let mut s = commander_room();
    assert_eq!(
        crate::view::panels::composer_catalogue_paths(&s),
        vec![s.providers_path(Some("alpha"))]
    );
    s.pending_computer_moves.insert("beta".into(), 1);
    assert!(!s.send_waits_for_computer("team"));
    s.pending_computer_moves.insert("alpha".into(), 1);
    assert!(s.send_waits_for_computer("team"));
    s.pending_computer_moves.clear();
    s.bots[2]["coordination"]["phase"] = json!("planning");
    let mut rt = runtime(s, (1180., 800.));
    rt.shown(&[
        "new-bot",
        "island-bookmark-collaboration",
        "commander-recipient",
        "composer-model",
        "room-members-btn",
    ]);
    rt.hidden(&[
        "room-list",
        "bot-team",
        "composer-model-alpha",
        "composer-model-beta",
        "composer-options",
    ]);
    rt.tap_key("island-bookmark-collaboration");
    rt.shown(&[
        "room-list",
        "rooms-search",
        "rooms-new",
        "rooms-minimize",
        "bot-team",
        "new-bot",
        "composer-options",
    ]);
    rt.shown(&["chat-side-toggle"]);
    rt.hidden(&["room-mode-pill", "room-summarize-btn"]);
    rt.tap_key("room-members-btn");
    rt.hidden(&[
        "room-choose-lead",
        "room-remove-alpha",
        "room-remove-beta",
        "room-mode-auto",
        "room-discussion",
    ]);
    rt.clicks(&["room-close", "rooms-minimize"]);
    rt.hidden(&["room-list", "bot-team"]);
    rt.shown(&[
        "new-bot",
        "island-bookmark-collaboration",
        "commander-recipient",
    ]);
    rt.clicks(&["island-bookmark-collaboration", "bot-team"]);
    rt.shown(&[
        "room-list",
        "commander-recipient",
        "new-bot",
        "chat-scroll",
        "room-members-btn",
    ]);

    // Idle commander rooms allow reassigning the commander directly from the members dialog.
    let mut rt = runtime(commander_room(), (1180., 800.));
    rt.clicks(&["room-members-btn", "room-choose-lead"]);
    assert!(rt.has("room-lead-beta"));
    rt.clicks(&["room-lead-beta", "room-save", "room-save"]);
    assert!(
        matches!(last_act(&rt), Some(Action::SaveRoom { id: Some(id), members, reseat: true, .. })
        if id == "team" && members == &["beta", "alpha"])
    );

    // A plan whose commander was deleted takes a new one, even with the same members.
    let mut s = commander_room();
    s.bots[2]["coordination"] = json!({"commander":"deleted","phase":"proposed"});
    let mut rt = runtime(s, (1180., 800.));
    rt.tap_key("room-members-btn");
    assert!(rt.has("room-choose-lead"));
    rt.tap_key("room-save");
    assert!(
        matches!(last_act(&rt), Some(Action::SaveRoom { members, reseat: true, upgrade: false, .. })
        if members == &["alpha", "beta"])
    );

    let mut s = commander_room();
    s.selected = None;
    let mut rt = runtime(s, (390., 844.));
    rt.hidden(&["room-list", "bot-team"]);
    rt.tap_key("tab-widgets");
    rt.shown(&["island-bookmark-collaboration", "room-list", "bot-team"]);
    rt.tap_key("bot-team");
    assert!(rt.has("commander-recipient") && rt.no("room-list"));
    rt.tap_key("chat-heading-btn");
    assert!(rt.has("room-dialog"));
    rt.tap_key("room-close");
    rt.tap_key("back-bots");
    assert!(rt.has("room-list") && rt.no("commander-recipient"));
    rt.tap_key("rooms-new");
    assert!(rt.has("room-dialog") && rt.no("room-discussion"));
    rt.clicks(&["room-close", "tab-bots"]);
    assert!(rt.no("room-list") && rt.has("new-bot"));
}

#[test]
fn collaboration_widget_filters_and_reports_news_separately_from_bots() {
    let mut s = commander_room();
    s.selected = None;
    s.bots[2]["coordination"]["title"] = json!("Launch plan");
    s.bots[2]["unread"] = json!(true);
    s.bots
        .push(json!({"id":"project","name":"Project","members":["alpha","beta"]}));
    let mut rt = runtime(s, (1180., 800.));
    rt.shown(&["island-badge-collaboration", "bot-alpha"]);
    assert!(super::sidebar::news_dot(&rt.state, &crate::theme::kit(false)).is_none());
    rt.clicks(&["island-bookmark-collaboration", "rooms-search"]);
    rt.shown(&["room-filter", "bot-team", "bot-project"]);
    rt.tap_key("room-filter");
    key_press(&mut rt, Key::Text("launch".into()));
    rt.shown(&["bot-team", "bot-alpha"]);
    assert!(rt.no("bot-project"));
    rt.clicks(&["rooms-search", "bot-project"]);
    rt.shown(&["bot-team", "bot-project", "new-bot"]);
    rt.upd(|s| s.bots[2]["unread"] = json!(false));
    rt.hidden(&["island-badge-collaboration", "room-filter"]);
    rt.upd(|s| s.bots[2]["pending_actions"] = json!(2));
    rt.tap_key("group-room-recent");
    rt.shown(&["island-badge-collaboration", "group-approvals-room-recent"]);
    assert!(super::sidebar::news_dot(&rt.state, &crate::theme::kit(false)).is_none());
}

#[test]
fn collaboration_previews_only_name_the_actual_authors_and_members() {
    let mut s = commander_room();
    s.boot["team"] = json!({"me":"self"});
    s.bots.push(json!({"id":"other","name":"Private Bot"}));
    s.messages = vec![
        json!({"id":1,"entry":1,"role":"user","text":"First","author":{"user":"peer","name":"Luna"}}),
        json!({"id":2,"entry":2,"role":"assistant","text":"Done","speaker":"beta"}),
        json!({"id":3,"entry":3,"role":"assistant","text":"Note","speaker":"other"}),
    ];
    let rt = runtime(s, (1180., 800.));
    let texts = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.contains("messages/"))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>();
    for name in ["Luna", "翻译"] {
        assert!(texts.iter().any(|t| t.contains(name)), "{texts:?}");
    }
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("Private Bot") || t == "小助手"),
        "{texts:?}"
    );
}

#[test]
fn reopening_or_switching_collaborations_keeps_each_draft_on_its_own_workspace() {
    let mut s = commander_room();
    s.bots[2]["coordination"] = json!({
        "plan_id":"p1",
        "phase":"running",
        "commander":"alpha",
        "title":"Ship",
        "tasks":[{"bot_id":"beta","title":"Draft","status":"running"}]
    });
    s.bots
        .push(json!({"id":"project","name":"Project","members":["alpha","beta"],"room_mode":"commander","coordination":{"commander":"alpha","phase":"idle"}}));
    s.composer = TextEdit::new("team draft");
    let mut rt = runtime(s, (1180., 800.));
    rt.clicks(&[
        "island-bookmark-collaboration",
        "coord-records",
        "bot-project",
    ]);
    rt.shown(&[
        "chat-scroll",
        "chat-empty",
        "room-members-btn",
        "commander-recipient",
        "input",
    ]);
    rt.hidden(&["coord-board"]);
    assert_eq!(rt.state.selected.as_deref(), Some("project"));
    assert!(rt.state.composer.text.is_empty());
    rt.upd(|s| s.composer = TextEdit::new("project draft"));
    rt.tap_key("bot-project");
    rt.shown(&["chat-scroll", "chat-empty"]);
    assert_eq!(rt.state.composer.text, "project draft");
    rt.tap_key("bot-team");
    rt.shown(&["coord-board", "coord-records", "commander-recipient"]);
    rt.hidden(&["chat-scroll", "chat-side-toggle"]);
    assert_eq!(rt.state.composer.text, "team draft");
    rt.tap_key("coord-records");
    rt.shown(&["chat-scroll", "coord-back", "chat-side-toggle"]);
    rt.tap_key("bot-team");
    rt.shown(&["coord-board", "coord-records"]);
    assert_eq!(rt.state.composer.text, "team draft");
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Send { .. } | Action::Coordinate { .. }))
    );
}

#[test]
fn collaboration_waiting_approvals_belong_to_collaboration_list_and_island_only() {
    let mut s = commander_room();
    s.selected = None;
    s.waiting = vec![json!({
        "id": "act-room-1",
        "status": "pending",
        "can_decide": true,
        "home": "team",
        "bot_id": "beta",
        "connector": "gmail",
        "payload_hash": "h1",
        "request": {"method": "POST", "path": "/send"}
    })];
    let mut rt = runtime(s, (1180., 800.));
    assert!(!super::sidebar::live_attention(&rt.state));
    assert!(super::sidebar::collaboration_live_attention(&rt.state));
    rt.hidden(&["waiting-tray-toggle", "group-waiting"]);
    rt.tap_key("island-bookmark-collaboration");
    rt.shown(&[
        "group-room-waiting",
        "rooms-waiting-tray-toggle",
        "rooms-waiting-tray-item-act-room-1",
    ]);
    rt.tap_key("rooms-waiting-tray-item-act-room-1");
    assert_eq!(rt.state.selected.as_deref(), Some("team"));
}

#[test]
fn hidden_collaborations_are_restored_from_their_own_list() {
    let mut s = commander_room();
    s.selected = None;
    s.bots[2]["hidden"] = json!(true);
    s.bots
        .push(json!({"id":"other","name":"Other","hidden":true}));
    let mut rt = runtime(s, (1180., 800.));
    rt.clicks(&["island-bookmark-collaboration", "group-hidden-rooms"]);
    rt.shown(&["sidebar-unhide-team", "group-hidden"]);
    rt.hidden(&["sidebar-unhide-other", "bot-team"]);
    rt.clicks(&["group-hidden", "group-hidden-rooms"]);
    rt.shown(&["sidebar-unhide-other"]);
    rt.hidden(&["sidebar-unhide-team"]);
}

#[test]
fn collaboration_widget_opens_existing_discussions_without_a_commander() {
    for size in [(1180., 800.), (390., 844.)] {
        let mut s = state();
        s.selected = None;
        s.bots
            .push(json!({"id":"project","name":"Project","members":["alpha","beta"]}));
        let mut rt = runtime(s, size);
        rt.hidden(&["room-list", "bot-project"]);
        rt.tap_key(if size.0 < 760. {
            "tab-widgets"
        } else {
            "island-bookmark-collaboration"
        });
        rt.shown(&["room-list", "bot-project"]);
        rt.tap_key("bot-project");
        assert_eq!(rt.state.selected.as_deref(), Some("project"));
        rt.shown(&["chat-scroll", "chat-empty", "room-upgrade"]);
        rt.hidden(&[
            "coord-work",
            "input",
            "empty-starter-0",
            "room-mode-pill",
            "room-summarize-btn",
            "commander-recipient",
        ]);
        if size.0 < 760. {
            rt.tap_key("back-bots");
            rt.shown(&["bot-project", "room-list", "tab-widgets"]);
            rt.tap_key("tab-bots");
            rt.hidden(&["bot-project", "room-list"]);
        } else {
            rt.shown(&["room-list", "new-bot"]);
        }
    }
}

#[test]
fn commander_room_projects_live_and_finished_plans_only_from_assistant_messages() {
    let mut s = commander_room();
    let draft = "安排如下。\n```genmubot-plan\n{";
    let complete = format!("{draft}}}\n```");
    let messages = vec![
        json!({"role":"user","text":draft}),
        json!({"role":"assistant","streaming":true,"text":draft}),
        json!({"role":"assistant","text":complete,"parts":[{"text":draft},{"text":"}\n```\n结束。"}]}),
        json!({"role":"assistant","streaming":true,"text":"方案\n```genmu"}),
    ];
    s.replace_messages(messages.clone());
    assert_eq!(s.messages[0], messages[0]);
    assert_eq!(s.messages[1]["text"], "安排如下。");
    assert_eq!(s.messages[2]["text"], "安排如下。");
    assert_eq!(s.messages[2]["parts"][0]["text"], "安排如下。");
    assert_eq!(s.messages[2]["parts"][1]["text"], "\n结束。");
    assert_eq!(s.messages[3]["text"], "方案\n");
    s.bots[2]["room_mode"] = json!("auto");
    s.replace_messages(messages.clone());
    assert_eq!(s.messages, messages);
}

#[test]
fn the_room_title_edits_members_without_replacing_the_room_name() {
    let mut s = state();
    s.bots.extend([
        json!({"id":"gamma","name":"校对"}),
        json!({"id":"room","name":"合成群","members":["alpha","beta"],"room_mode":"commander","coordination":{"commander":"alpha","phase":"idle"}}),
    ]);
    s.selected = Some("room".into());
    let mut rt = runtime(s, (1120.0, 780.0));
    click_chat_action(&mut rt, "bot-settings");
    rt.clicks(&["room-add", "room-member-gamma", "room-remove-beta"]);
    rt.tap_key("room-save");
    assert!(matches!(last_act(&rt), Some(Action::SaveRoom {
        id: Some(id), name, members, rename: false, reseat: true, upgrade: false
    }) if id == "room" && name == "合成群" && members == &["alpha", "gamma"]));
}

#[test]
fn room_dialog_requires_a_commander_for_new_and_legacy_rooms() {
    for size in [(390., 844.), (1180., 800.)] {
        for mode in ["auto", "round_robin", "mentions_only"] {
            let mut s = state();
            s.bots.push(json!({"id":"project","name":"Project","members":["alpha","beta"],"room_mode":mode}));
            s.selected = Some("project".into());
            let mut rt = runtime(s, size);
            rt.hidden(&[
                "room-mode-pill",
                "input",
                "room-summarize-btn",
                "composer-model",
            ]);
            rt.clicks(&["room-upgrade", "room-lead-beta", "room-close"]);
            assert!(rt.state.actions.is_empty());
            rt.clicks(&["room-upgrade", "room-lead-beta", "room-save"]);
            assert!(
                matches!(last_act(&rt),Some(Action::SaveRoom{id:Some(id),members,rename:false,reseat:true,upgrade:true,..}) if id=="project" && members==&["beta","alpha"])
            );
        }
    }
}

#[test]
fn a_chat_only_team_bot_with_no_other_threads_needs_no_selector() {
    let mut s = state();
    s.bots[0]["team"] = json!({"department": "", "private": false, "role": "member"});
    s.selected = s.bots[0]["id"].as_str().map(str::to_owned);
    s.messages.clear();
    let mut rt = runtime(s, (1120.0, 780.0));
    assert!(rt.no(conversation::MORE_MENU));
    rt.tap_key("chat-side-toggle");
    assert!(rt.has("chat-side") && rt.no(conversation::THREAD_MENU));
    assert_eq!(rt.state.error, None);
    assert_eq!(rt.state.bot_details.bot, None);
    assert_eq!(rt.state.panel, None);
}

#[test]
fn a_members_team_bot_model_is_visible_but_cannot_be_opened() {
    let mut s = state();
    s.boot["team"] = json!({"user":"tanaka","admin":false});
    s.bots[0]["team"] = json!({"role":"member"});
    s.bots[0]["model"] = json!("admin-chosen");
    // A team Bot assigned to an admin's work computer has no company_model payload.
    let mut rt = runtime(s, (1120.0, 780.0));
    assert!(rt.no("composer-model"));
    assert!(has_key_text(&rt, "team-model-read-only", "admin-chosen"));
    rt.state.actions.clear();
    rt.tap_key("team-model-read-only");
    assert!(rt.state.panel.is_none() && rt.state.actions.is_empty());
}

#[test]
fn an_admin_picks_a_team_bots_model_from_the_companys() {
    let mut s = state();
    s.bots[0]["provider"] = json!("codex");
    s.bots[0]["team"] = json!({"department": "", "private": false, "role": "admin"});
    s.selected = s.bots[0]["id"].as_str().map(str::to_owned);
    let id = s.selected.clone().unwrap();
    let models = |id: &str| {
        json!({"providers":[{"id":"codex","name":"Codex","installed":true,"enabled":true,
            "models":[{"id":id,"name":id}]}]})
    };
    s.put("/providers", models("own-model"));
    s.put(format!("/providers?bot={id}"), models("company-model"));
    s.thread = Some("admin-private".into());
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("composer-model");
    assert!(rt.has("model-codex-company-model") && rt.no("model-codex-own-model"));
    assert!(has_action(&rt, |action| matches!(action,
        Action::ReadChatModels { path, .. } if *path == format!("/providers?bot={id}"))));
    let wrote = |rt: &Runtime<State>| {
        let chosen = |action: &Action| matches!(action, Action::ChooseModel { .. });
        has_action(rt, chosen)
    };
    rt.tap_key("model-codex-company-model");
    assert!(!wrote(&rt));
    rt.tap_key("model-team-cancel");
    assert!(!wrote(&rt));
    assert!(rt.no("model-team-confirm"));
    rt.clicks(&["model-codex-company-model", "model-team-confirm"]);
    assert!(wrote(&rt));
}

#[test]
fn moving_personal_and_team_bots_changes_the_open_model_picker() {
    use crate::bot_operations::{BotResult, Effect, Resource};

    for team in [false, true] {
        let mut s = state();
        let id = "alpha";
        s.bots[0]["provider"] = json!("codex");
        s.bots[0]["computer"] = json!("old-node");
        if team {
            s.boot["team"] = json!({"user":"owner","admin":true});
            s.bots[0]["team"] = json!({"role":"admin"});
        }
        let path = |node| {
            if team {
                format!("/providers?bot=alpha&computer={node}")
            } else {
                format!("/providers?computer={node}")
            }
        };
        let catalogue = |model| {
            json!({"providers":[{"id":"codex","name":"Codex",
            "installed":true,"enabled":true,"models":[{"id":model,"name":model}]}]})
        };
        s.put(path("old-node"), catalogue("old-model"));
        s.put(path("new-node"), catalogue("last-visit"));

        let mut rt = runtime(s, (1120.0, 780.0));
        rt.tap_key("composer-model");
        assert!(rt.has("model-codex-old-model"));
        if team {
            rt.tap_key("model-codex-old-model");
            assert!(rt.has("model-team-confirm"));
        }
        rt.upd(|s| {
            super::bot_details::apply_result(
                s,
                &BotResult {
                    resource: Resource::Bot(id.into()),
                    value: json!({"id":id,"provider":"codex","computer":"new-node"}),
                    effect: Effect::Updated,
                    readback: None,
                    refresh_workbench: true,
                },
            );
        });
        rt.hidden(&["model-team-confirm", "model-codex-old-model"]);
        assert!(rt.no("model-codex-last-visit"));
        assert!(
            matches!(last_act(&rt), Some(Action::ReadChatModels { path: requested, .. })
            if *requested == path("new-node"))
        );
        rt.upd(|s| {
            s.put(path("new-node"), catalogue("new-model"));
        });
        assert!(rt.has("model-codex-new-model"));
    }
}

#[test]
fn a_legacy_gemini_tab_can_reselect_google_without_a_cli() {
    let mut s = state();
    s.thread = Some("tab-1".into());
    s.threads = vec![json!({"id":"tab-1","title":"Existing tab"})];
    s.bots[0]["provider"] = json!("gemini");
    s.bots[0]["vendor"] = Value::Null;
    s.bots[0]["model"] = Value::Null;
    s.bots[0]["can_change_provider"] = json!(true);
    s.put("/providers", json!({
        "providers":[{"id":"gemini","installed":true,"enabled":true,"signed_in":true}],
        "vendors":[{"id":"google","name":"Google","engine":"gemini","has_key":true,"models":[{"id":"gemini-chat"}]}]
    }));
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("composer-model");
    assert!(rt.no("model-gemini-default"));
    rt.clicks(&["model-vendor-google-gemini-chat", "model-recover-confirm"]);
    assert!(matches!(last_act(&rt), Some(Action::ChooseModel{id,body})
        if id=="alpha" && body["provider"]=="gemini" && body["vendor"]=="google" && body["model"]=="gemini-chat"));
}

#[test]
fn a_personal_tab_recovers_its_model_after_moving_to_a_different_vendor() {
    use crate::bot_operations::{BotResult, Effect, Resource};
    use crate::controller::{Command, Event, poll, tests::connected};

    let (connection, commands, events) = connected();
    let mut s = state();
    (s.fixture, s.bots_loaded, s.settled) = (false, true, true);
    (s.bridge, s.backend_session) = (connection.bridge, connection.backend_session);
    s.attachment_ready.insert("alpha#tab-1".into());
    s.thread = Some("tab-1".into());
    s.threads = vec![json!({"id":"tab-1","title":"Existing tab","model":{"model":"old-tab"}})];
    s.composer = TextEdit::new("Draft in the existing tab");
    let mut bot = s.bots[0].clone();
    for (k, v) in [
        ("computer", json!("node-a")),
        ("provider", json!("codex")),
        ("vendor", json!("vendor-a")),
        ("model", json!("old-default")),
        ("can_change_provider", json!(true)),
    ] {
        bot[k] = v;
    }
    s.bots[0] = bot.clone();
    let listing = |vendor, names: &[&str]| {
        json!({"node_vendors":true,
            "providers":[{"id":"codex","installed":true,"enabled":true,"signed_in":false}],
            "vendors":[{"id":vendor,"name":vendor,"engine":"codex","has_key":true,
                "models":names.iter().map(|id| json!({"id":id})).collect::<Vec<_>>()}]})
    };
    s.put(
        "/providers?computer=node-a",
        listing("vendor-a", &["old-default", "old-tab", "alternate"]),
    );
    let mut rt = runtime(s, (1120.0, 780.0));
    let poll_rt = |rt: &mut Runtime<State>| {
        rt.update(|s, tx| {
            poll(s, 0.0, tx);
        })
    };
    rt.clicks(&["composer-model", "model-vendor-vendor-a-alternate"]);
    assert!(has_action(&rt, |action| matches!(action,
        Action::Scoped { action, .. } if matches!(action.as_ref(),
            Action::ChooseTabModel { id, thread, body } if id == "alpha" && thread == "tab-1"
                && body == &json!({"model":"alternate","effort":null})))));
    assert_eq!(rt.state.bots[0]["model"], "old-default");

    bot["computer"] = json!("node-b");
    rt.update(|s, tx| {
        s.actions.clear();
        super::bot_details::apply_result(
            s,
            &BotResult {
                resource: Resource::Bot("alpha".into()),
                value: bot,
                effect: Effect::Updated,
                readback: None,
                refresh_workbench: true,
            },
        );
        poll(s, 0.0, tx);
    });
    let (path, read) = commands
        .try_iter()
        .find_map(|c| match c {
            Command::Async(job) => job.chat_models,
            _ => None,
        })
        .unwrap();
    assert_eq!(path, "/providers?computer=node-b");
    rt.frame(0.0);
    assert!(rt.no("model-vendor-vendor-a-old-tab"));
    let value = Ok(listing("vendor-b", &["new-model"]));
    events
        .send(Event::Ui(crate::controller::UiApply::state(move |s| {
            crate::controller::apply_chat_models(s, 0, path, read, value)
        })))
        .unwrap();
    poll_rt(&mut rt);
    let _ = commands.try_iter().count();

    let destination = "/providers?computer=node-b";
    rt.upd(|s| {
        // An older primary can list its own vendors with the remote CLI models.
        let listing = s.panel_cache.get_mut(destination).unwrap();
        listing.as_object_mut().unwrap().remove("node_vendors");
        listing["providers"][0]["signed_in"] = json!(true);
    });
    rt.shown(&["model-node-api-upgrade", "model-source-codex"]);
    assert!(rt.no("model-vendor-vendor-b-new-model"));
    rt.upd(|s| s.put(destination, listing("vendor-b", &["new-model"])));
    assert!(rt.no("model-node-api-upgrade"));
    assert!(rt.state.node_model_unavailable("alpha"));
    let assert_no_send = |rt: &mut Runtime<State>, close: bool| {
        rt.update(|s, tx| {
            if close {
                super::panels::close(s);
            }
            s.queue_send();
            poll(s, 0.0, tx);
        });
        assert!(
            !commands
                .try_iter()
                .any(|c| matches!(c, Command::Send { .. }))
        );
    };
    assert_no_send(&mut rt, false);
    rt.clicks(&["model-vendor-vendor-b-new-model", "model-recover-cancel"]);
    assert_eq!(rt.state.bots[0]["vendor"], "vendor-a");
    rt.tap_key("model-vendor-vendor-b-new-model");
    assert!(rt.state.actions.is_empty());
    rt.tap_key("model-recover-confirm");
    poll_rt(&mut rt);
    let (operation, body) = commands
        .try_iter()
        .find_map(|c| match c {
            Command::Mutation {
                operation,
                action: Action::ChooseModel { id, body },
                ..
            } => {
                assert_eq!(id, "alpha");
                Some((operation, body))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (&body["vendor"], &body["model"]),
        (&json!("vendor-b"), &json!("new-model"))
    );
    assert_eq!(rt.state.bots[0]["vendor"], "vendor-a");
    assert!(rt.state.conversation_model_status().is_some());
    assert_no_send(&mut rt, true);
    assert_eq!(rt.state.composer.text, "Draft in the existing tab");

    events
        .send(Event::Ui(crate::controller::UiApply::state(|s| {
            crate::controller::apply_bot_saved(
                s,
                0,
                "alpha".into(),
                json!({"id":"alpha","vendor":"vendor-b","provider":"codex","model":"new-model"}),
                false,
            )
        })))
        .unwrap();
    events
        .send(Event::Finished {
            operation,
            reply: Ok(()),
        })
        .unwrap();
    poll_rt(&mut rt);
    assert!(rt.state.conversation_model_status().is_none());
    assert_eq!(rt.state.bots[0]["vendor"], "vendor-b");
    assert_eq!(rt.state.threads[0]["id"], "tab-1");
    assert!(rt.state.threads[0].get("model").is_none());
    assert_eq!(rt.state.messages[0]["id"], "hello");
    rt.tap_key("send");
    poll_rt(&mut rt);
    assert!(commands.try_iter().any(|c| matches!(c,
        Command::Send { bot, thread: Some(thread), body, .. } if bot == "alpha" && thread == "tab-1"
            && body["content"] == "Draft in the existing tab")));
}

#[test]
fn the_composer_shield_changes_the_bots_approval_mode_without_changing_the_draft() {
    for (width, team) in [(1120.0, Value::Null), (375.0, json!({"role":"admin"}))] {
        let mut s = state();
        s.bots[0]["team"] = team;
        s.bots[0]["approval"] = json!("auto");
        s.composer = TextEdit::new("还没发出的文字\n第二行");
        let mut rt = runtime(s, (width, 780.0));
        rt.tap_key("composer-approval");
        rt.shown(&["composer-approval-ask", "composer-approval-never"]);
        for copy in [
            "对整个 Bot 生效",
            "连接器请求写入时询问。",
            "删除、付款或对外发送等操作前询问。",
            "跳过普通确认，必需审批照常。",
        ] {
            assert!(rt.has_text(copy));
        }
        rt.tap_key("composer-approval-auto");
        assert!(rt.state.actions.is_empty());
        rt.clicks(&["composer-approval", "composer-approval-never"]);
        assert!(matches!(
            last_act(&rt),
            Some(Action::BotOperation(crate::bot_operations::BotAction::SetApproval { bot, mode }))
                if bot == "alpha" && mode == "never"
        ));
        assert!(rt.state.panel.is_none());
        assert_eq!(rt.state.composer.text, "还没发出的文字\n第二行");
    }
}

#[test]
fn shared_team_bots_and_rooms_keep_their_existing_approval_boundaries() {
    for (field, value) in [
        ("team", json!({"role":"member"})),
        ("team", json!({"role":"head"})),
        ("special", json!("cat")),
        ("members", json!(["beta"])),
    ] {
        let rt = open_rt((1120.0, 780.0), |s| s.bots[0][field] = value);
        assert!(rt.no("composer-approval"), "{field}");
    }
    let rt = open_rt((1120.0, 780.0), |s| {
        s.bots[0]["team"] = json!({"role": "admin"});
        s.bots[0]["approval_by_operation"] = json!({"files": "ask", "connectors": "ask"});
    });
    assert!(
        rt.no("composer-approval"),
        "team admin per-operation approval"
    );
}

#[test]
fn the_model_picker_remembers_only_visible_models_and_their_own_levels() {
    for size in [(1120.0, 780.0), (390.0, 844.0)] {
        let mut s = state();
        fixtures::model_picker(&mut s);
        let mut rt = runtime(s, size);
        rt.shown(&[
            "model-group-codex",
            "model-group-claude",
            "model-group-vendor-openai",
            "model-group-vendor-deepseek",
            "model-group-vendor-google",
            "model-codex-gpt-5.5",
            "model-effort-value",
        ]);
        rt.hidden(&[
            "model-codex-default",
            "model-claude-opus",
            "model-all",
            "model-vendor-openai-gpt-5.5",
            "model-effort-max",
        ]);
        rt.tap_key("model-group-vendor-deepseek");
        rt.tap_key("model-vendor-deepseek-deepseek-v4-pro");
        assert!(
            matches!(last_act(&rt), Some(Action::ChooseModel{body,..}) if body["vendor"]=="deepseek" && body["effort"]=="max")
        );
        rt.upd(|s| {
            let bot = &mut s.bots[0];
            bot["provider"] = json!("claude");
            bot["vendor"] = json!("deepseek");
            bot["model"] = json!("deepseek-v4-pro");
            bot["effort"] = json!("max");
            s.actions.clear();
        });
        rt.shown(&["model-effort-value", "model-group-codex"]);
        rt.tap_key("model-group-codex");
        assert_eq!(displayed_effort(&rt), "最高");
        rt.hidden(&["model-effort-medium", "model-effort-xhigh"]);
        rt.tap_key("model-codex-gpt-5.5");
        assert!(
            matches!(last_act(&rt),Some(Action::ChooseModel{body,..}) if body["provider"]=="codex" && body["model"].is_null() && body["effort"]=="high")
        );
        rt.tap_key("model-group-vendor-openai");
        rt.shown(&["model-group-codex", "model-vendor-openai-gpt-5.5"]);
        rt.hidden(&["model-codex-gpt-5.5", "model-claude-opus"]);
        rt.tap_key("model-vendor-openai-gpt-5.5");
        assert!(
            matches!(last_act(&rt), Some(Action::ChooseModel{body,..}) if body["vendor"]=="openai" && body["effort"].is_null())
        );
        rt.upd(|s| {
            let mut available = s.catalogue(s.selected.as_deref()).clone();
            available["providers"][0]["models"][0]["efforts"] = json!(["medium", "high"]);
            available["vendors"][1]["models"][0]["efforts"] = json!(["high"]);
            available["vendors"].as_array_mut().unwrap().pop();
            s.put("/providers", available);
        });
        rt.hidden(&["model-group-vendor-google", "model-effort", "model-all"]);
        rt.clicks(&["model-group-claude", "model-claude-opus"]);
        assert!(
            matches!(last_act(&rt), Some(Action::ChooseModel{body,..}) if body["provider"]=="claude" && body["model"].is_null() && body["effort"].is_null())
        );
    }
}

fn displayed_effort(rt: &Runtime<State>) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("model-effort-value"))
        .and_then(|e| e.text)
        .expect("one visible effort value")
}

#[test]
fn the_model_picker_previews_drag_beside_the_heading_then_commits_once() {
    let mut s = state();
    fixtures::model_picker(&mut s);
    s.bots[0]["effort"] = Value::Null;
    s.actions.clear();
    let mut rt = runtime(s, (420.0, 740.0));
    let [x, y, w, h] = rect(&rt, "model-effort");
    let y = y + h * 0.5;
    let title = rect(&rt, "model-effort-title");
    let label = rect(&rt, "model-effort-value");
    assert!(rt.no("model-effort-default"));
    assert_eq!(displayed_effort(&rt), "中等");
    assert!(rt.has_text("GPT-5.5\u{2003}中等"));
    assert!(label[0] >= title[0] + title[2] && (label[1] - title[1]).abs() < 1.0);
    assert!(label[0] + label[2] <= x + w + 0.5);
    rt.pointer_move(x + 9.0, y);
    rt.pointer_down(x + 9.0, y);
    for (fraction, caption) in [(0.04, "低"), (0.34, "中等"), (0.66, "高"), (0.96, "超高")] {
        rt.pointer_move(x + w * fraction, y);
        rt.frame(0.0);
        assert_eq!(displayed_effort(&rt), caption);
        assert_eq!(rect(&rt, "model-effort-title"), title);
        assert!(rt.no("model-effort-default"));
        assert!(
            rt.elements()
                .iter()
                .filter(|e| e.path.contains("model-effort-section") && e.text.is_some())
                .all(|e| e.rect[1] + e.rect[3] < y),
            "no label below the track"
        );
        assert!(rt.state.actions.is_empty());
    }
    rt.pointer_up(x + w - 11.0, y);
    settle_rt(&mut rt);
    assert_eq!(displayed_effort(&rt), "超高");
    assert!(rt.has_text("GPT-5.5\u{2003}超高"));
    assert!(
        matches!(&rt.state.actions[..],[Action::ChooseModel{body,..}] if body==&json!({"effort":"xhigh"}))
    );
    assert!(rt.no("model-effort-default"));
    let [left, top, _, height] = rect(&rt, "model-effort");
    tap(&mut rt, left + 8.0, top + height / 2.0);
    assert_eq!(rt.state.actions.len(), 2);
    assert!(
        matches!(last_act(&rt),Some(Action::ChooseModel{body,..}) if body==&json!({"effort":"low"}))
    );
}

#[test]
fn the_model_picker_cancels_preview_and_steps_with_the_keyboard() {
    let mut s = state();
    fixtures::model_picker(&mut s);
    s.actions.clear();
    let mut rt = runtime(s, (1180.0, 780.0));
    let [x, y, w, h] = rect(&rt, "model-effort");
    rt.pointer_down(x + w - 12.0, y + h / 2.0);
    rt.pointer_move(x + 12.0, y + h / 2.0);
    rt.frame(0.0);
    assert_eq!(displayed_effort(&rt), "低");
    rt.cancel_pointer();
    settle_rt(&mut rt);
    assert_eq!(displayed_effort(&rt), "高");
    assert!(rt.state.actions.is_empty());
    rt.update(|_, tx| tx.focus("model-effort", true));
    rt.frame(0.0);
    for (key, caption) in [
        (Key::Right, "超高"),
        (Key::Left, "高"),
        (Key::Home, "低"),
        (Key::End, "超高"),
    ] {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(displayed_effort(&rt), caption);
    }
    assert_eq!(rt.state.actions.len(), 4);
}

#[test]
fn the_model_picker_confirms_team_effort_and_cancels_without_writing() {
    let mut s = state();
    s.boot["team"] = json!({"user":"owner","admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    s.thread = Some("private".into());
    s.company_conversation_model = json!({"bot":"alpha","thread":"private","available":true,"provider":"codex","vendor":"openai","model":"chosen","effort":"high"});
    s.put("/providers?bot=alpha",json!({"company":true,"vendors":[
        {"id":"openai","name":"OpenAI","engine":"codex","models":[{"id":"chosen","name":"Chosen","efforts":["low","high","max"]}]}
    ]}));
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("composer-model");
    assert!(rt.has_text("所有成员"));
    assert!(rt.no("model-effort-default"));
    assert_eq!(displayed_effort(&rt), "高");
    let [x, y, w, h] = rect(&rt, "model-effort");
    tap(&mut rt, x + w - 12.0, y + h / 2.0);
    rt.tap_key("model-team-cancel");
    assert_eq!(displayed_effort(&rt), "高");
    assert!(!has_action(&rt, |a| matches!(
        a,
        Action::ChooseCompanyModel { .. }
    )));
    tap(&mut rt, x + w - 12.0, y + h / 2.0);
    rt.tap_key("model-team-confirm");
    assert!(
        matches!(last_act(&rt),Some(Action::ChooseCompanyModel{id,body})
        if id=="alpha" && body==&json!({"thread":"","effort":"max"}))
    );
    assert_eq!(displayed_effort(&rt), "最高");
}

#[test]
fn the_model_picker_folds_in_place_without_touching_the_draft_or_model() {
    for size in [(1120.0, 780.0), (350.0, 700.0)] {
        let mut s = state();
        fixtures::model_picker(&mut s);
        s.composer = TextEdit::new("Draft");
        s.actions.clear();
        let mut rt = runtime(s, size);
        let before = rect(&rt, "model-effort");
        for key in [
            "model-group-codex",
            "model-group-claude",
            "model-group-claude",
            "model-group-codex",
        ] {
            rt.tap_key(key);
            rt.shown(&[
                "model-group-codex",
                "model-group-claude",
                "model-group-vendor-openai",
            ]);
            rt.hidden(&[
                "model-back",
                "model-all",
                "model-search",
                "field-chat-model-search",
                "model-manage",
            ]);
            assert!(!rt.has_text("最近使用") && !rt.has_text("首选模型"));
            assert_eq!(rect(&rt, "model-effort"), before);
            assert_eq!(rt.state.composer.text, "Draft");
            assert!(rt.state.actions.is_empty());
        }
        rt.shown(&["model-codex-gpt-5.5", "model-codex-gpt-5.5-mini"]);
        rt.hidden(&["model-claude-opus", "model-vendor-openai-gpt-5.5"]);
    }
}

#[test]
fn a_cli_without_named_models_is_selectable_without_a_default_row() {
    let mut rt = open_rt((1120.0, 780.0), |s| {
        s.bots[0]["provider"] = json!("claude");
        s.put(
            "/providers",
            json!({"providers":[
                {"id":"claude","enabled":true,"installed":true,"models":[{"id":"opus"}]},
                {"id":"codex","enabled":true,"installed":true,"signed_in":true,"models":[]}
            ]}),
        );
    });
    rt.tap_key("composer-model");
    assert!(rt.has("model-source-codex"));
    assert!(rt.no("model-group-codex") && rt.no("model-codex-default"));
    rt.tap_key("model-source-codex");
    assert!(matches!(last_act(&rt), Some(Action::ChooseModel {body, ..})
        if body["provider"] == "codex" && body["model"].is_null()));
}

#[test]
fn the_preferred_cli_model_is_listed_only_once_by_name() {
    for size in [(1120.0, 780.0), (380.0, 700.0)] {
        for saved in [json!("selected"), Value::Null] {
            let mut rt = open_rt(size, |s| {
                s.bots[0]["provider"] = json!("codex");
                s.bots[0]["model"] = saved;
                s.bots[0]["effort"] = json!("high");
                s.put(
                    "/providers",
                    json!({"providers":[{
                        "id":"codex", "installed":true, "enabled":true, "preferred":"selected",
                        "models":[{"id":"selected","name":"Selected","efforts":["low","high"]},
                                  {"id":"other","name":"Other"}]
                    }]}),
                );
            });
            if rt.no("composer-model") {
                rt.tap_key("composer-options");
            }
            rt.tap_key("composer-model");
            rt.shown(&["model-codex-selected", "model-codex-other", "model-effort"]);
            rt.hidden(&[
                "model-codex-default",
                "model-mode",
                "model-mode-pin",
                "field-chat-model-search",
            ]);
            assert!(rt.has_text("Selected"));
            rt.tap_key("model-codex-other");
            assert!(has_action(
                &rt,
                |a| matches!(a, Action::ChooseModel {body, ..}
                if body["model"] == "other" && body["effort"].is_null())
            ));
            rt.upd(|s| {
                s.bots[0]["model"] = json!("other");
                s.actions.clear();
            });
            rt.tap_key("model-codex-selected");
            assert!(has_action(
                &rt,
                |a| matches!(a, Action::ChooseModel {body, ..}
                if body.get("model").is_some_and(Value::is_null))
            ));
        }
    }
}

#[test]
fn long_model_picker_keeps_the_current_row_visible_and_scrolls_inside_the_same_list() {
    for size in [(1120.0, 780.0), (380.0, 700.0)] {
        let mut rt = open_rt(size, |s| {
            s.bots[0]["provider"] = "codex".into();
            s.bots[0]["vendor"] = "openrouter".into();
            s.bots[0]["model"] = "m-36".into();
            let models: Vec<_> = (1..=40)
                .map(|id| json!({"id":format!("m-{id}"), "name":format!("Model {id}")}))
                .collect();
            s.put("/providers",json!({"providers":[],"vendors":[
                {"id":"anthropic","name":"Anthropic","engine":"claude","models":[{"id":"other"}]},
                {"id":"openrouter","name":"OpenRouter","engine":"codex","models":models}
            ]}));
        });
        if rt.no("composer-model") {
            rt.tap_key("composer-options");
        }
        rt.tap_key("composer-model");
        let menu = rect(&rt, "workbench-menu");
        let selected = rect(&rt, "model-vendor-openrouter-m-36");
        rt.hidden(&["field-chat-model-search", "model-back", "model-all"]);
        assert!(rt.has_text("OpenRouter"));
        assert!(menu[0] >= 0.0 && menu[0] + menu[2] <= size.0);
        assert!(
            selected[1] >= menu[1] && selected[1] + selected[3] <= menu[1] + menu[3] + 0.5,
            "selected {selected:?} outside {menu:?}"
        );
        rt.shown(&[
            "model-group-vendor-openrouter",
            "model-group-vendor-anthropic",
        ]);
        rt.tap_key("model-group-vendor-anthropic");
        rt.shown(&[
            "model-vendor-anthropic-other",
            "model-group-vendor-openrouter",
        ]);
        rt.hidden(&[
            "model-vendor-openrouter-m-36",
            "model-vendor-openrouter-m-1",
        ]);
        rt.tap_key("model-group-vendor-openrouter");
        let [x, y, w, h] = rect(&rt, "model-list");
        rt.wheel(x + w / 2.0, y + h / 2.0, -3000.0);
        settle_rt(&mut rt);
        rt.tap_key("model-vendor-openrouter-m-40");
        assert!(
            matches!(last_act(&rt), Some(Action::ChooseModel{body,..}) if body["model"]=="m-40")
        );
    }
}

#[test]
fn cached_model_choices_stay_read_only_after_refresh_fails_until_retry_succeeds() {
    let mut rt = open_rt((1120.0, 780.0), |s| {
        s.bots[0]["provider"] = "codex".into();
        s.put("/providers", fixtures::providers());
    });
    rt.tap_key("composer-model");
    rt.upd(|s| {
        s.actions.clear();
        s.chat_model_reads.insert(
            "/providers".into(),
            crate::model::CatalogueRead::Failed("offline".into()),
        );
    });
    rt.shown(&[
        "model-node-read-error",
        "load-models",
        "model-codex-gpt-5.5",
    ]);
    let selectable = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .find(|item| item.key.as_deref() == Some("model-codex-gpt-5.5"))
            .expect("cached row remains visible")
            .focusable
    };
    assert!(!selectable(&rt));
    rt.tap_key("load-models");
    assert!(!selectable(&rt));
    assert!(has_action(
        &rt,
        |a| matches!(a,Action::ReadChatModels{path,..} if path == "/providers")
    ));
    assert!(!has_action(&rt, |a| matches!(
        a,
        Action::ChooseModel { .. }
    )));
    rt.upd(|s| {
        s.chat_model_reads.clear();
    });
    rt.hidden(&["model-node-read-error", "load-models"]);
    assert!(selectable(&rt));
    rt.tap_key("model-codex-gpt-5.5");
    assert!(has_action(
        &rt,
        |a| matches!(a,Action::ChooseModel{body,..} if body["model"] == "gpt-5.5")
    ));
}

#[test]
fn empty_team_model_catalogue_has_no_phantom_default_or_member_setup() {
    for admin in [false, true] {
        let mut rt = open_rt((1120.0, 780.0), |s| {
            s.fixture = false;
            s.boot["team"] = json!({"admin":admin});
            if admin {
                s.bots[0]["team"] = json!({"role":"admin"});
            }
            s.put(
                s.providers_path(Some("alpha")),
                json!({"company":true, "providers":[], "vendors":[], "default_model":null}),
            );
        });
        rt.tap_key("composer-model");
        rt.upd(|s| s.chat_model_reads.clear());
        rt.shown(&["model-company-empty", "load-models"]);
        rt.hidden(&[
            "model-inherit-bot",
            "model-follow-company",
            "model-set-bot-default",
        ]);
        assert_eq!(rt.has("model-manage"), admin);
    }
}

#[test]
fn a_members_model_menu_has_only_the_company_models_left_showing() {
    let mut s = state();
    s.boot["team"] = json!({"user":"tanaka","admin":false});
    s.bots[0]["provider"] = json!("codex");
    s.bots[0]["vendor"] = json!("openai");
    s.bots[0]["model"] = json!("gone");
    s.bots[0]["computer"] = json!("mac-0123456789ab");
    s.selected = s.bots[0]["id"].as_str().map(str::to_owned);
    s.put("/providers", json!({"company":true,"providers":[],"vendors":[
            {"id":"openai","name":"OpenAI","engine":"codex","hidden":["gone"],
                "models":[{"id":"kept","name":"kept"},{"id":"gone","name":"gone"}]},
            {"id":"anthropic","name":"Anthropic","engine":"claude","models":[{"id":"approved-other"}]},
            {"id":"deepseek","name":"DeepSeek","engine":"codex","models":[]}
        ]}),
    );
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("composer-model");
    assert!(rt.no("model-source-codex"));
    assert!(has_action(&rt, |action| matches!(action,
        Action::ReadChatModels { path, .. } if path == "/providers")));
    rt.shown(&["model-vendor-openai-kept", "model-group-vendor-anthropic"]);
    rt.hidden(&[
        "model-vendor-openai-gone",
        "model-group-vendor-deepseek",
        "model-group-codex",
    ]);
    rt.tap_key("model-group-vendor-anthropic");
    rt.shown(&[
        "model-vendor-anthropic-approved-other",
        "model-group-vendor-openai",
    ]);
    assert!(rt.has_text("OpenAI") && rt.has_text("Anthropic"));
    rt.hidden(&[
        "model-vendor-openai-gone",
        "model-filters",
        "model-codex-default",
    ]);
    assert!(!rt.has_text("DeepSeek"));
    rt.upd(|s| {
        s.put("/providers",
            json!({"providers":[
                {"id":"codex","name":"Codex","installed":true,"enabled":true,"models":[{"id":"old-local"}]},
            ]}),
        );
    });
    assert!(rt.no("model-source-codex") && rt.has("load-models"));
}

#[test]
fn a_company_model_pick_targets_the_conversation_without_changing_inherited_defaults() {
    let mut s = state();
    s.boot["team"] = json!({"user":"tanaka","admin":false});
    let id = s.bots[0]["id"].as_str().unwrap().to_owned();
    let picked = |model: &str, follows: bool| {
        json!({"bot":id,"thread":"","available":true,"overridden":!follows,
        "follows_team":follows,"provider":"codex","vendor":"openai","model":model})
    };
    s.bots[0]["company_model"] = picked("first", true);
    s.selected = Some(id.clone());
    s.put(
        "/providers",
        json!({
            "company":true,"providers":[],
            "default_model":{"vendor":"openai","model":"first"},
            "vendors":[{"id":"openai","name":"OpenAI","engine":"codex","models":[
                {"id":"first","name":"First","efforts":["low","high"]},
                {"id":"second","name":"Second","efforts":["low","high"]}
            ]}]
        }),
    );
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("composer-model");
    rt.shown(&["model-scope", "model-effort", "model-vendor-openai-first"]);
    rt.hidden(&[
        "model-mode",
        "model-mode-pin",
        "model-inherit-bot",
        "model-follow-company",
        "model-set-bot-default",
    ]);
    rt.tap_key("model-vendor-openai-second");
    assert!(has_action(&rt, |action| matches!(action,
        Action::ChooseCompanyModel { id: bot, body } if bot == &id
            && body["thread"] == "" && body["model"]["model"] == "second")));
    rt.upd(|s| s.company_conversation_model = picked("second", false));
    rt.hidden(&[
        "model-set-bot-default",
        "model-inherit-bot",
        "model-follow-company",
    ]);
    assert!(!has_action(
        &rt,
        |action| matches!(action, Action::ChooseCompanyModel { body,.. } if body["thread"].is_null())
    ));
}

#[test]
fn an_admins_company_model_pick_from_a_private_tab_changes_the_whole_team_bot() {
    let mut s = state();
    s.boot["team"] = json!({"user":"owner","admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    s.thread = Some("admin-private".into());
    s.put(
        "/providers?bot=alpha",
        json!({"company":true,"vendors":[{"id":"openai","name":"OpenAI","engine":"codex",
            "models":[{"id":"chosen","name":"Chosen"}]}]}),
    );
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("composer-model");
    assert!(rt.has("model-vendor-openai-chosen") && rt.no("model-set-bot-default"));
    rt.tap_key("model-vendor-openai-chosen");
    assert!(!has_action(&rt, |action| matches!(
        action,
        Action::ChooseCompanyModel { .. }
    )));
    rt.tap_key("model-team-confirm");
    assert!(has_action(&rt, |action| matches!(action,
        Action::ChooseCompanyModel {id,body} if id == "alpha"
            && body == &json!({"thread":"","model":{"vendor":"openai","model":"chosen"}}))));
    rt.update(|s, _| {
        s.company_conversation_model = json!({"bot":"alpha","thread":"a-setup","available":true,
            "provider":"codex","vendor":"openai","model":"chosen","effort":"high"});
        s.actions.clear();
    });
    rt.tap_key("model-vendor-openai-chosen");
    assert!(rt.state.actions.is_empty());
}

#[test]
fn room_chips_show_the_company_model_picker() {
    let mut room = state();
    let bot_id = room.bots[0]["id"].as_str().unwrap().to_owned();
    room.bots[0]["provider"] = json!("codex");
    room.bots[0]["vendor"] = json!("openai");
    room.bots[0]["model"] = json!("first");
    room.bots[0]["company_model"] = json!({
        "bot": bot_id, "thread": null, "follows_team": true, "available": true,
        "provider": "codex", "vendor": "openai", "model": "first"
    });
    room.bots.push(json!({
        "id": "room-1", "name": "Group", "provider": "room", "members": [bot_id], "room_mode":"commander","coordination":{"commander":bot_id,"phase":"idle"}
    }));
    room.selected = Some("room-1".into());
    room.panel_cache.insert(
        "/providers".into(),
        json!({
            "company": true, "providers": [],
            "default_model": {"vendor": "openai", "model": "first"},
            "vendors": [{
                "id": "openai", "name": "OpenAI", "engine": "codex",
                "models": [{"id": "first", "name": "First"}]
            }]
        }),
    );
    let mut room_rt = runtime(room, (1220.0, 850.0));
    room_rt.tap_key("composer-model");
    room_rt.hidden(&["model-mode", "model-mode-pin"]);
    room_rt.shown(&["model-group-vendor-openai", "model-vendor-openai-first"]);
    assert!(room_rt.no("model-follow-company"));
}

#[test]
fn a_tab_keeps_its_own_model_and_the_main_conversation_keeps_the_bots() {
    let mut s = state();
    s.bots[0]["provider"] = json!("codex");
    s.bots[0]["model"] = json!("bot-model");
    s.selected = s.bots[0]["id"].as_str().map(str::to_owned);
    let id = s.selected.clone().unwrap();
    s.threads = vec![
        json!({"id":"t1","title":"","model":{"model":"tab-model","effort":"low","speed":null}}),
    ];
    s.thread = Some("t1".into());
    s.put("/providers", json!({"providers":[{
        "id":"codex","name":"Codex","installed":true,"enabled":true,
        "preferred":"preferred-model",
        "models":[
            {"id":"preferred-model","name":"Preferred","efforts":["low","high"],"speeds":[{"id":"fast","name":"Fast"}]},
            {"id":"bot-model","name":"Bot","efforts":["low","high"],"speeds":[{"id":"fast","name":"Fast"}]},
            {"id":"tab-model","name":"Tab","efforts":["low","high"],"speeds":[{"id":"fast","name":"Fast"}]}
        ]
    }]}));
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.clicks(&["composer-speed", "composer-model"]);
    // No refreshed chat arrives between picks: every view still sees low/standard.
    let (x, y) = rt.find("model-effort").unwrap();
    tap(&mut rt, x + 120.0, y);
    rt.clicks(&["model-codex-bot-model", "model-codex-preferred-model"]);
    let bodies: Vec<Value> = rt
        .state
        .actions
        .iter()
        .filter_map(|action| match action {
            Action::ChooseTabModel {
                id: bot,
                thread,
                body,
            } => {
                assert_eq!(bot, &id);
                assert_eq!(thread, "t1");
                Some(body.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        bodies,
        vec![
            json!({"speed":"fast"}),
            json!({"effort":"high"}),
            json!({"model":"bot-model","effort":null}),
            json!({"model":null,"effort":null})
        ]
    );
    assert_eq!(rt.state.threads[0]["model"]["effort"], "low");
    rt.update(|s, _| {
        super::panels::close(s);
        s.thread = None;
    });
    rt.tap_key("composer-speed");
    assert!(
        matches!(last_act(&rt), Some(Action::ChooseModel {id: bot, body})
        if bot == &id && body == &json!({"speed":"fast"}))
    );
}

#[test]
fn the_composer_cycles_only_the_model_s_advertised_speeds_before_save_replies() {
    let mut s = state();
    s.bots[0]["provider"] = json!("codex");
    s.put(
        "/providers",
        json!({"providers":[{
            "id":"codex","name":"Codex","installed":true,"enabled":true,
            "models":[{"id":null,"name":"默认","speeds":[
                {"id":"ultrafast","name":"Ultrafast"},{"id":"priority","name":"Fast"}
            ]}]
        }]}),
    );
    let mut rt = runtime(s, (375.0, 800.0));
    rt.tap_key("composer-options");
    for (speed, label, second_bolt) in [
        (json!("priority"), "速度, 快速", false),
        (json!("ultrafast"), "速度, 极速", true),
        (Value::Null, "速度, 标准", false),
    ] {
        rt.tap_key("composer-speed");
        assert!(matches!(last_act(&rt), Some(Action::ChooseModel {id, body})
            if id == "alpha" && body == &json!({"speed":speed})));
        assert!(rt.elements().iter().any(|e| {
            e.key.as_deref() == Some("composer-speed") && e.label.as_deref() == Some(label)
        }));
        assert_eq!(rt.has("composer-speed-bolt-1"), second_bolt);
    }
    rt.update(|s, _| {
        s.actions.clear();
        s.panel_cache.get_mut("/providers").unwrap()["providers"][0]["models"][0]["speeds"] =
            json!([]);
    });
    settle_rt(&mut rt);
    assert!(rt.no("composer-speed"));
    assert!(rt.state.actions.is_empty());
}

#[test]
fn an_engine_a_bot_cannot_run_is_greyed_out_with_the_reason_on_hover() {
    let mut s = state();
    fixtures::models(&mut s);
    for cli in s.panel_cache.get_mut("/providers").unwrap()["providers"]
        .as_array_mut()
        .unwrap()
    {
        if cli["id"] == "antigravity" {
            cli["bots_unavailable"] = json!("该服务商不支持团队 Bot");
        }
    }
    let mut rt = runtime(s, (1260.0, 820.0));
    rt.tap_key("composer-model");
    assert!(rt.has("model-source-antigravity") && rt.no("model-antigravity-default"));
    // Provider headings can put the unavailable group below the fold.
    let (x, y) = rt.find("model-list").unwrap();
    rt.wheel(x, y, -1200.0);
    settle_rt(&mut rt);
    hover(&mut rt, "model-source-antigravity");
    rt.frame(0.7);
    assert_eq!(
        rt.help_tooltip().map(|(text, _)| text),
        Some("该服务商不支持团队 Bot")
    );
    rt.tap_key("model-source-antigravity");
    assert!(rt.no("model-antigravity-default"));
    assert!(!has_action(&rt, |action| matches!(
        action,
        Action::ChooseModel { .. }
    )));
}

#[test]
fn antigravity_legacy_grouped_chat_chip_and_menu_show_effort_without_unavailable() {
    let mut s = state();
    s.bots[0]["provider"] = json!("antigravity");
    s.bots[0]["model"] = Value::Null;
    s.bots[0]["effort"] = Value::Null;
    s.put("/providers", json!({
            "providers": [{
                "id": "antigravity",
                "name": "Antigravity",
                "installed": true,
                "enabled": true,
                "signed_in": true,
                "preferred": "gemini-4-neon-high",
                "hidden": [],
                "added": [],
                "models": [
                    {"id": null, "name": "默认", "efforts": [], "speeds": []},
                    {"id": "gemini-4-neon", "name": "Gemini 4 Neon", "efforts": ["low", "high"], "speeds": []}
                ]
            }],
            "vendors": [],
            "presets": []
        }),
    );
    let mut rt = runtime(s, (1260.0, 820.0));
    let texts = |rt: &rune::Runtime<State>| -> Vec<String> { all_texts(rt) };
    assert!(
        texts(&rt)
            .iter()
            .any(|text| text == "Gemini 4 Neon\u{2003}高"),
        "expected composer chip to show base model + High, got: {:?}",
        texts(&rt)
    );
    rt.tap_key("composer-model");
    assert!(
        !texts(&rt).iter().any(|text| text.contains("模型已不可用")),
        "default preferred row should not be unavailable"
    );
    assert!(rt.has("model-effort"));

    // A Bot with saved legacy `gemini-4-neon-high` also stays available and preselects High.
    rt.update(|s, _| {
        s.bots[0]["model"] = json!("gemini-4-neon-high");
        s.bots[0]["effort"] = Value::Null;
    });
    assert!(
        texts(&rt)
            .iter()
            .any(|text| text == "Gemini 4 Neon\u{2003}高"),
        "expected saved legacy model chip to show base model + High, got: {:?}",
        texts(&rt)
    );
    assert!(
        !texts(&rt).iter().any(|text| text.contains("模型已不可用")),
        "saved legacy Antigravity model should not be unavailable"
    );
    assert!(rt.has("model-effort"));
}

#[test]
fn switching_model_back_before_a_reply_keeps_the_explicit_provider_and_the_same_draft() {
    use crate::model::{ModelChangeStatus, ModelTarget};

    let mut s = state();
    fixtures::models(&mut s);
    s.composer = TextEdit::new("Continue this task");
    let history = s.messages.clone();
    let mut rt = runtime(s, (1260.0, 820.0));
    rt.clicks(&["composer-model", "model-group-claude", "model-claude-opus"]);
    rt.upd(|s| {
        s.model_changes.insert(
            ModelTarget {
                bot: "fixture-main".into(),
                thread: None,
            },
            ModelChangeStatus::Saving(1),
        );
    });
    assert!(rt.has("model-picker-status") && rt.no("composer-model-status"));
    rt.clicks(&["model-group-codex", "model-codex-gpt-5.5"]);

    let providers = rt
        .state
        .actions
        .iter()
        .filter_map(|action| match action {
            Action::ChooseModel { id, body } if id == "fixture-main" => {
                Some((body["provider"].as_str(), body["model"].as_str()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        providers,
        [
            (Some("claude"), Some("opus")),
            (Some("codex"), Some("gpt-5.5"))
        ]
    );
    assert_eq!(rt.state.selected.as_deref(), Some("fixture-main"));
    assert_eq!(rt.state.composer.text, "Continue this task");
    assert_eq!(rt.state.messages, history);
}

#[test]
fn desktop_widget_bookmarks_do_not_take_space_from_the_conversation() {
    let rt = runtime(state(), (1180.0, 800.0));
    let elements = rt.elements();
    let rect = |key: &str| {
        elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect
    };
    assert_eq!(rect("island-shelf")[0], 286.0);
    assert_eq!(rect("chat-surface")[0], 296.0);
    assert_eq!(rect("composer")[0], rect("message-bubble")[0]);
    // Clear of the shelf, in the middle of the room beside it.
    assert!(rect("composer")[0] >= rect("chat-surface")[0] + rect("island-shelf")[2] + 20.0);
}

#[test]
fn a_multiline_draft_stays_aligned_when_the_sidebar_is_minimized() {
    let mut s = state();
    s.island_dock.layout.columns.clear();
    s.messages[0]["text"] = json!("A reply that wraps across several lines. ".repeat(16));
    s.composer = TextEdit::new("First line\nSecond line");
    let rt = runtime(s, (1180.0, 800.0));
    let owner = rect(&rt, "owner-bar");
    let reply = rect(&rt, "message-bubble");
    let composer = rect(&rt, "composer");
    assert!(composer[0] >= owner[0] + owner[2] + 10.0);
    assert_eq!((composer[0], composer[2]), (reply[0], reply[2]));
}

#[test]
fn desktop_bookmark_hover_keeps_the_reply_and_composer_in_place() {
    // A reply reaches its 640pt cap here. At 880pt, the old bookmark gutter left under 400pt.
    for (width, ui_size, owner_avatar, min_reply) in [
        (1110.0, 100.0, true, 630.0),
        (1110.0, 100.0, false, 630.0),
        (1180.0, 100.0, true, 630.0),
        (1440.0, 100.0, true, 630.0),
        (1440.0, 100.0, false, 630.0),
        (880.0, 100.0, true, 400.0),
        (1100.0, 125.0, true, 400.0),
    ] {
        let mut s = state();
        s.ui_size = ui_size;
        s.avatars_owner = owner_avatar;
        s.islands = vec![json!({"id":"notes","name":"Project notes"})];
        s.messages[0]["text"] = json!("A reply that wraps across several lines. ".repeat(16));
        s.composer = TextEdit::new("Keep this draft in place");
        let zoom = crate::theme::zoom(&s);
        let mut rt = runtime(s, (width, 900.0));
        let layout = |rt: &Runtime<State>| {
            [
                "chat-surface",
                "messages",
                "message-bubble",
                "composer",
                "composer-input",
            ]
            .map(|key| rect(rt, key))
        };
        let before = layout(&rt);
        let reply = before[2];
        let composer = before[3];
        assert!(
            (reply[0] - composer[0]).abs() < 1.0
                && (reply[0] + reply[2] - composer[0] - composer[2]).abs() < 1.0,
            "{width} at {ui_size}%: reply {reply:?}, composer {composer:?}"
        );
        assert!(
            reply[2] > min_reply * zoom,
            "{width} at {ui_size}%: {reply:?}"
        );
        let key = "island-bookmark-notes";
        let resting = rect(&rt, key);
        assert!((resting[2] - 32.0 * zoom).abs() < 1.0, "{resting:?}");
        assert!(resting[0] + resting[2] <= reply[0]);

        hover(&mut rt, key);
        rt.frame(0.15);
        settle_rt(&mut rt);
        let expanded = rect(&rt, key);
        assert!(
            expanded[2] - resting[2] >= 64.0 * zoom - 1.0,
            "{expanded:?}"
        );
        assert_eq!(layout(&rt), before, "hover at {width}, {ui_size}%");
        rt.pointer_move(0.0, 0.0);
        rt.frame(0.0);
        rt.frame(0.15);
        settle_rt(&mut rt);
        assert_eq!(rect(&rt, key), resting);
        assert_eq!(layout(&rt), before, "leave at {width}, {ui_size}%");
    }
}

#[test]
fn desktop_widget_bookmarks_share_one_surface_past_sixty_four() {
    use rune::render::KIND_EFFECT;

    for mode in ["flow", "solid", "clay"] {
        let mut s = state();
        s.glass_mode = mode.into();
        s.islands = (0..70)
            .map(|index| json!({"id":format!("widget-{index}"), "name":format!("Widget {index}")}))
            .collect();
        let rt = runtime(s, (1180.0, 3000.0));
        let elements = rt.elements();
        let rail = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("island-shelf-glass"))
            .expect("shared bookmark surface");
        let lenses = |bounds| {
            rt.instances
                .iter()
                .filter(|i| i.params[1] == KIND_EFFECT && i.rect == bounds)
                .count()
        };
        assert_eq!(lenses(rail.rect), usize::from(mode == "flow"), "{mode}");
        if mode != "flow" {
            let k = crate::theme::with_system(&rt.state, false);
            assert_eq!(rail.fill, crate::theme::sheet(&rt.state, &k), "{mode}");
        }
        for index in 0..70 {
            let key = format!("island-bookmark-widget-{index}");
            let bookmark = el_key_rect(&elements, &key);
            assert_eq!(lenses(bookmark), 0, "{key} has a separate lens in {mode}");
            assert!(
                bookmark[1] >= rail.rect[1]
                    && bookmark[1] + bookmark[3] <= rail.rect[1] + rail.rect[3],
                "{key} outside the shared surface in {mode}"
            );
        }
    }
}

#[test]
fn a_zoomed_composer_wraps_the_draft_and_keeps_the_recipient_accessible() {
    let mut rt = open_rt((1180., 800.), |s| {
        fixtures::github_widget(s);
        s.ui_size = 130.;
        s.bots
            .iter_mut()
            .find(|b| b["id"].as_str() == s.selected.as_deref())
            .unwrap()["name"] = json!("Customer support and translations");
    });
    let initial = rt.accessibility_json();
    let pill_height = rect(&rt, "composer")[3];
    rt.tap_key("composer-input");
    assert!(rt.state.composer.focused);
    // A face can substitute narrower glyphs for CJK. Cross the actual line
    // boundary by one character instead of assuming how many glyphs will fit.
    let k = crate::theme::with_system(&rt.state, false);
    let font = crate::theme::font(&k, 15., 400.);
    let width = rect(&rt, "composer-input")[2] / crate::theme::zoom(&rt.state);
    let text = (1..=64)
        .map(|n| format!("确认{}", "M".repeat(n)))
        .find(|draft| rune::text::measure(draft, &[], font, None).0 > width)
        .expect("a draft just wider than the editor");
    commit_ime(&mut rt, &text);
    for _ in 0..12 {
        rt.frame(1. / 60.);
        let frame = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("composer"))
            .unwrap();
        assert!(
            frame.radius <= pill_height / 2. + 1.,
            "radius {}",
            frame.radius
        );
    }
    assert_eq!(rt.state.composer.text, text);
    assert!(
        rt.has("composer-height-grip"),
        "room {:?}",
        rt.state.composer_room
    );
    fn editor(node: &rune::rune_json::Value) -> Option<&rune::rune_json::Value> {
        if node["role"] == "multiline-text-input" {
            return Some(node);
        }
        node["children"].as_array()?.iter().find_map(editor)
    }
    let input = editor(&initial).unwrap();
    assert_eq!(input["name"], "给 Customer support and translations 发消息");
    assert_eq!(input["placeholder"], "发送消息");
    settle_rt(&mut rt);
    let same_row = |rt: &Runtime<State>| {
        let top = rect(rt, "composer-plus")[1];
        for key in ["send", "composer-voice", "composer-options"] {
            assert!((rect(rt, key)[1] - top).abs() < 1., "{key} wrapped");
        }
    };
    same_row(&rt);
    rt.tap_key("composer-options");
    assert!(rt.has("composer-model") && rt.has("composer-approval"));
    rt.tap_key("composer-options");
    same_row(&rt);
    rt.set_viewport((1800., 800.), 1.);
    for _ in 0..4 {
        rt.frame(0.);
    }
    assert!(rt.no("composer-height-grip"));
    assert_eq!(rt.state.composer.text, text);
}

#[test]
fn desktop_composer_resizes_by_key_and_drag_and_double_click_restores_auto_height() {
    let mut rt = open_rt((1180.0, 800.0), |s| {
        s.composer = TextEdit::new("未提交的草稿\n第二行")
    });
    rt.tap_key("composer-height-grip");
    key_press(&mut rt, Key::Up);
    assert!(rt.state.composer_height.is_some_and(|height| height > 34.0));
    let (x, y) = rt.find("composer-height-grip").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x, y - 600.0);
    rt.frame(0.);
    let before = rt.stats.commits;
    rt.pointer_move(x, y - 650.);
    rt.frame(0.);
    assert_eq!(
        rt.stats.commits, before,
        "the composer already reached its height limit"
    );
    rt.pointer_up(x, y - 600.0);
    rt.frame(0.0);
    assert_eq!(rt.state.composer_height, Some(480.0));
    assert!(rt.state.composer_drag_height.is_none());
    rt.clicks(&["composer-height-grip", "composer-height-grip"]);
    assert!(rt.state.composer_height.is_none());
    assert!(!rt.state.composer_hold_height);
    assert_eq!(rt.state.composer.text, "未提交的草稿\n第二行");
}

#[test]
fn a_minimized_composer_keeps_a_full_line_visible_at_each_font_size() {
    let draft = "你看得见github连接器吗";
    for (font_size, ui_size) in [(14.0, 100.0), (18.0, 130.0)] {
        let mut s = state();
        s.font_size = font_size;
        s.ui_size = ui_size;
        s.composer = TextEdit::new(draft);
        s.composer_height = Some(34.0); // Saved with the old minimum.
        let mut rt = runtime(s, (1180.0, 800.0));
        let full_line = |rt: &Runtime<State>| {
            let editor = rt
                .elements()
                .into_iter()
                .find(|el| el.path.ends_with("/composer-input/scroll/input"))
                .expect("composer editor");
            let text = editor.rect[3];
            let visible = editor.visible[3];
            assert!(
                visible + 0.5 >= text,
                "{font_size}pt at {ui_size}%: only {visible}pt of this {text}pt line is visible"
            );
        };
        full_line(&rt);
        rt.tap_key("composer-height-grip");
        key_press(&mut rt, Key::Down);
        settle_rt(&mut rt);
        full_line(&rt);
        assert_eq!(rt.state.composer.text, draft);
    }
}

#[test]
fn chinese_composition_is_not_a_send_until_the_user_commits_and_submits() {
    let mut rt = runtime(state(), (1120.0, 780.0));
    rt.tap_key("composer-input/scroll/input");
    rt.ime(Ime::Preedit("nihao".into(), Some((0, 5)), Vec::new()));
    rt.frame(0.0);
    assert!(rt.state.composer.text.is_empty() && rt.state.actions.is_empty());
    commit_ime(&mut rt, "你好，世界");
    assert_eq!(rt.state.composer.text, "你好，世界");
    key_mods(
        &mut rt,
        Key::Enter,
        Mods {
            cmd: true,
            ..Mods::default()
        },
    );
    assert!(matches!(last_act(&rt), Some(Action::Send { .. })));
}

#[test]
fn a_message_quote_stays_with_its_conversation_and_is_included_in_the_send() {
    let mut s = state();
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "assistant", "text": "**引用**  内容",
        "created_at": "2026-11-06T12:00:00Z"
    })];
    let mut rt = runtime(s, (1120.0, 780.0));
    hover(&mut rt, "message-bubble");
    rt.tap_key("message-reply-7");
    {
        // The quote rides inside the composer's box, not loose above it.
        let all = rt.elements();
        let rect = |key: &str| {
            all.iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect
        };
        let (quote, form) = (rect("composer-reply"), rect("composer"));
        assert!(
            quote[1] >= form[1] && quote[1] + quote[3] <= form[1] + form[3],
            "{quote:?} {form:?}"
        );
    }
    rt.tap_key("composer-cancel-reply");
    assert!(rt.state.selected_references().reply.is_none());
    hover(&mut rt, "message-bubble");
    rt.clicks(&["message-reply-7", "bot-beta"]);
    assert!(rt.state.selected_references().reply.is_none());
    rt.tap_key("bot-alpha");
    assert!(rt.has("composer-reply"));
    rt.tap_key("composer-input/scroll/input");
    commit_ime(&mut rt, "继续");
    rt.tap_key("send");
    assert!(has_action(&rt, |action| matches!(
        action,
        Action::Send { snapshot, .. }
            if snapshot.payload()["reply"] == json!({
                "entry": 7, "from": "bot", "text": "引用 内容", "name": "小助手"
            })
    )));
}

#[test]
fn composer_at_menu_supports_keyboard_selection_and_scoped_payload() {
    let mut s = state();
    s.bots[0]["provider"] = json!("codex");
    s.boot = json!({"providers":[{"id":"codex","models":[{"id":"test-model","name":"模型甲"}]}]});
    s.islands = vec![json!({"id":"test-widget","name":"合成挂件"})];
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("composer-input/scroll/input");
    commit_ime(&mut rt, "检查 ＠");
    rt.shown(&["mention-menu", "mention-option-space"]);
    for key in [Key::Down, Key::Down, Key::Enter] {
        key_press(&mut rt, key);
    }
    assert_eq!(rt.state.composer.text, "检查 ");
    assert!(rt.has("mention-clear-widget-test-widget") && rt.state.actions.is_empty());
    rt.tap_key("send");
    assert!(matches!(
        last_act(&rt),
        Some(Action::Send { snapshot, .. })
            if snapshot.payload()["mentions"]["widgets"]
                == json!([{"id":"test-widget","name":"合成挂件"}])
    ));
}

#[test]
fn an_owner_message_s_tools_stay_while_the_pointer_moves_up_onto_them() {
    let mut s = state();
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "user", "text": "这是一条消息",
        "created_at": "2026-11-06T12:00:00Z"
    })];
    let mut rt = runtime(s, (1120.0, 780.0));
    let point = |rt: &mut Runtime<State>, (x, y): (f32, f32)| {
        rt.pointer_move(x, y);
        // Hover fades out over 0.1 s, so the clock has to run.
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let group = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("message-hover"));
        group.map_or(0.0, |e| e.hover)
    };
    let bubble = rt.find("message-bubble").unwrap();
    assert_eq!(point(&mut rt, bubble), 1.0);
    // The bar sits above the bubble's corner; on the way to it the pointer leaves the bubble.
    let copy = rt.find("message-copy-7").unwrap();
    assert!(copy.1 < rect(&rt, "message-bubble")[1]);
    assert_eq!(point(&mut rt, copy), 1.0);
    assert_eq!(point(&mut rt, (copy.0, 400.0)), 0.0);
    point(&mut rt, copy);
    tap(&mut rt, copy.0, copy.1);
    assert!(rt.state.copied("message-copy-7"));
}

#[test]
fn long_replies_keep_actions_below_the_body_without_a_header_on_both_widths() {
    let body = "先确认账单金额，再核对审批记录。\n\n**交付结果**\n\n[查看详情](https://example.invalid/details)";
    for size in [(375.0, 812.0), (1180.0, 800.0)] {
        let mut s = state();
        s.messages = vec![json!({
            "id": 7, "entry": 7, "role": "assistant", "text": body,
            "created_at": "2026-11-06T12:00:00Z"
        })];
        let mut rt = runtime(s, size);
        let [left, top, width, height] = rect(&rt, "message-bubble");
        rt.hidden(&["message-head", "message-model", "message-bot-avatar"]);
        let [actions, actions_y, actions_w, _] = rect(&rt, "reply-actions");
        assert!((left - actions).abs() < 0.5);
        assert!(actions_y >= top + height - 0.5);
        assert!(actions_w <= width && left + width <= size.0);
        assert!(rt.no("message-hover"));
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.tap_key("message-copy-7");
        assert!(rt.state.copied("message-copy-7"));
        assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(body));
        rt.tap_key("message-reply-7");
        let refs = rt.state.selected_references();
        let reply = refs.reply.as_ref().unwrap();
        assert_eq!(reply.entry, 7);
        assert_eq!(reply.text, crate::composition::excerpt(body));
    }
}

#[test]
fn message_reactions_and_turn_deletion_use_the_selected_entry() {
    let mut s = state();
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "assistant", "text": "这是回复",
        "task_id": "run-7", "task_status": "done", "created_at": "2026-11-06T12:00:00Z"
    })];
    let mut rt = runtime(s, (1120.0, 780.0));
    hover(&mut rt, "message-bubble");
    rt.tap_key("message-react-7");
    let menu = rect(&rt, "workbench-menu");
    let more = rect(&rt, "message-reaction-more");
    assert!(menu[2] < 200.0, "the menu is {} wide", menu[2]);
    assert!(
        more[0] + more[2] <= menu[0] + menu[2] - 4.0,
        "{more:?} {menu:?}"
    );
    assert!(rt.has("message-reaction-2") && rt.no("message-reaction-3"));
    rt.tap_key("message-reaction-0");
    assert!(matches!(
        last_act(&rt),
        Some(Action::Reaction(reaction)) if reaction.entry == 7
            && reaction.emoji.as_deref() == Some("👍")
            && reaction.scope.conversation.bot == "alpha"
    ));
    hover(&mut rt, "message-bubble");
    rt.clicks(&["message-tools-7", "message-delete-open"]);
    assert!(!has_action(&rt, |action| matches!(
        action,
        Action::ForgetTurn(_)
    )));
    rt.tap_key("message-delete-confirm");
    assert!(matches!(
        last_act(&rt),
        Some(Action::ForgetTurn(deletion)) if deletion.task == "run-7"
            && deletion.scope.conversation.bot == "alpha"
    ));
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn a_message_is_read_aloud_and_stopped_from_its_menu() {
    let mut s = state();
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "assistant", "text": "**修好了**\n```\nlet x = 1;\n```",
        "created_at": "2026-11-06T12:00:00Z"
    })];
    let mut rt = runtime(s, (1120.0, 780.0));
    hover(&mut rt, "message-bubble");
    rt.clicks(&["message-tools-7", "message-read"]);
    // The words go to the voice, not the marks or the code.
    assert_eq!(crate::desktop::speech::heard().0.as_deref(), Some("修好了"));
    hover(&mut rt, "message-bubble");
    rt.tap_key("message-tools-7");
    assert!(rt.no("message-read"));
    rt.tap_key("message-read-stop");
    assert_eq!(crate::desktop::speech::heard().0, None);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn the_microphone_key_dictates_into_the_composer() {
    let mut rt = open_rt((1120.0, 780.0), |s| s.composer.focused = false);
    rt.tap_key("composer-voice");
    assert!(rt.state.composer.focused);
    assert!(crate::desktop::speech::heard().1);
}

#[test]
fn a_long_chat_only_mounts_a_bounded_window_of_messages() {
    let mut s = state();
    s.messages = (0..10_000).map(|i| json!({"id":format!("m-{i}"),"role":"assistant","text":format!("第 {i} 条消息。") })).collect();
    let rt = runtime(s, (1120.0, 780.0));
    let mounted = rt
        .elements()
        .iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("message-m-"))
        })
        .count();
    assert!(
        mounted > 0 && mounted < 100,
        "mounted {mounted} of 10000 rows"
    );
    assert!(
        rt.has("composer-input"),
        "composer stays outside scrolling content"
    );
}

#[test]
fn narrow_layout_keeps_chat_controls_inside_the_window_and_can_return_to_bots() {
    let mut rt = runtime(state(), (390.0, 780.0));
    assert!(rt.no("sidebar"));
    for key in ["chat-header", "composer", "composer-options"] {
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap();
        assert!(
            element.rect[0] >= -0.5 && element.rect[0] + element.rect[2] <= 390.5,
            "{key}: {:?}",
            element.rect
        );
    }
    rt.tap_key("back-bots");
    rt.frame(0.0);
    assert!(rt.has("sidebar") && rt.no("chat-surface"));
}

#[test]
fn a_phone_reaches_bots_widgets_and_the_owner_pages_from_its_tab_bar() {
    let mut s = state();
    s.selected = None;
    s.bots[1]["pending_actions"] = 2.into();
    s.islands = vec![
        json!({"id":"w","name":"天气","version":"v1","bot_id":"alpha"}),
        json!({"id":"n","name":"笔记","version":"v1","bot_id":"alpha"}),
    ];
    let mut rt = runtime(s, (390.0, 780.0));
    // The tabs stand where the desktop has the owner bar, and the list keeps to itself.
    rt.hidden(&[
        "owner-bar",
        "settings-entry",
        "island-shelf",
        "sidebar-minimize",
    ]);
    let presented = |rt: &Runtime<State>, key: &str| rect(rt, key);
    let bar = presented(&rt, "tab-bar");
    assert!(bar[0] >= 0.0 && bar[0] + bar[2] <= 390.0 && bar[1] + bar[3] <= 780.0);
    for tab in ["tab-bots", "tab-widgets", "tab-me"] {
        assert!(presented(&rt, tab)[3] >= 44.0, "{tab} is a thumb tall");
    }
    assert!(rt.has("bot-beta"));

    rt.tap_key("tab-widgets");
    assert!(super::island_dock::is_shown(&rt.state, "w"));
    assert!(rt.has("island-bookmark-n"));
    rt.hidden(&["bot-beta", "island-bookmark-bots"]);
    rt.tap_key("island-bookmark-n");
    assert!(super::island_dock::is_shown(&rt.state, "n"));
    // Tapping the tab again keeps the widget the owner chose.
    rt.tap_key("tab-widgets");
    assert!(super::island_dock::is_shown(&rt.state, "n"));

    rt.tap_key("tab-bots");
    assert!(rt.has("bot-beta") && rt.no("island-shelf"));

    rt.tap_key("tab-me");
    assert_eq!(rt.panel(), Some("settings"));
    rt.shown(&["settings-appearance", "settings-usage", "settings-screen"]);
    rt.shown(&["settings-cat"]);
    rt.tap_key("settings-market");
    assert!(super::market::sheet::shown(&rt.state));

    // In a chat the bar steps aside for the composer.
    rt.upd(|s| {
        s.panel = None;
        s.selected = Some("alpha".into());
    });
    assert!(rt.no("tab-bar"));
}

#[test]
fn interface_zoom_scales_controls_within_the_physical_viewport_and_keeps_them_clickable() {
    for (width, percent) in [(1180.0, 130.0), (900.0, 130.0), (390.0, 80.0)] {
        let mut s = state();
        s.ui_size = percent;
        s.composer = TextEdit::new("测试缩放后的发送");
        let mut rt = runtime(s, (width, 800.0));
        assert_eq!(rt.has("sidebar"), width > 760.0);
        for key in ["composer", "send"] {
            let e = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap();
            assert!(
                e.rect[0] >= -0.5 && e.rect[0] + e.rect[2] <= width + 0.5,
                "{percent}% {key}: {:?}",
                e.rect
            );
            assert!(
                e.rect[1] >= -0.5 && e.rect[1] + e.rect[3] <= 800.5,
                "{percent}% {key}: {:?}",
                e.rect
            );
        }
        rt.tap_key("send");
        assert!(matches!(last_act(&rt),Some(Action::Send{sent,..}) if sent=="测试缩放后的发送"));
    }
}

#[test]
fn font_size_and_interface_size_move_independently_as_on_the_web() {
    let mut s = state();
    for percent in [80.0, 100.0, 130.0] {
        s.ui_size = percent;
        for font_size in [12.0, 14.0, 18.0] {
            s.font_size = font_size;
            let kit = crate::theme::for_state(&s);
            let physical_size = font(&kit, 14.0, 400.0).size * crate::theme::zoom(&s);
            assert!((physical_size - font_size).abs() < 0.001);
        }
    }
}

#[test]
fn loading_model_effort_does_not_move_or_rewrap_the_draft() {
    for draft in [
        "再帮我检查一下这份报告",
        "请帮我检查今天的工作报告并整理给各部门",
        "请帮我检查今天的工作报告\n并整理给各部门",
    ] {
        let mut s = state();
        fixtures::models(&mut s);
        s.panel_cache.remove("/providers");
        s.composer = TextEdit::new(draft);
        s.composer.focused = true;
        let mut rt = runtime(s, (1180., 800.));
        let anchors = |rt: &Runtime<State>| {
            [
                rect(rt, "composer"),
                rect(rt, "composer-input"),
                rect(rt, "composer-model"),
            ]
        };
        let before = anchors(&rt);
        assert!(rect(&rt, "composer-model-caption")[2] >= 40.);
        rt.upd(|s| s.put("/providers", fixtures::providers()));
        for _ in 0..8 {
            assert_eq!(anchors(&rt), before);
            rt.frame(1. / 60.);
        }
        assert!(rect(&rt, "composer-model-caption")[2] >= 40.);
        assert_eq!(rt.state.composer.text, draft);
    }
}

#[test]
fn loading_send_options_keeps_the_draft_and_toolbar_in_place() {
    for (width, size) in [(1180., 14.), (480., 14.), (320., 21.)] {
        for draft in ["收到", "收到\n继续"] {
            let mut s = state();
            s.running = true;
            s.thinking = vec![("t1".into(), "alpha".into(), "read:1".into())];
            s.font_size = size;
            s.composer = TextEdit::new(draft);
            let mut rt = runtime(s, (width, 800.));
            let anchors = |rt: &Runtime<State>| {
                ["composer", "composer-input", "composer-voice", "send"].map(|key| rect(rt, key))
            };
            let before = anchors(&rt);
            assert!(rt.no("composer-queue-send"));
            if !draft.contains('\n') {
                assert!(before[0][3] < 55.);
            }
            rt.upd(|s| s.queued_messages = Some(vec![]));
            settle_rt(&mut rt);
            assert_eq!(anchors(&rt), before);
            let [x, _, w, _] = rect(&rt, "composer-queue-send");
            let [_, _, voice, send] = before;
            assert!(w > 0. && x >= voice[0] + voice[2] && x + w <= send[0]);
            rt.upd(|s| {
                s.supplement_task = Some("t1".into());
                s.follow_up = Some(true);
            });
            settle_rt(&mut rt);
            assert_eq!(anchors(&rt), before);
            let options = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("composer-queue-send"))
                .unwrap();
            assert_eq!(options.help.as_deref(), Some(tr("发送选项").as_str()));
            rt.tap_key("composer-queue-send");
            assert_eq!(rt.panel(), Some("composer-send-options"));
            assert_eq!(rt.state.composer.text, draft);
        }
    }
}

#[test]
fn zoomed_input_options_leave_the_model_and_delivery_keys_reachable() {
    for (width, zoom) in [(761., 130.), (320., 130.), (761., 100.), (350., 100.)] {
        let mut s = state();
        fixtures::models(&mut s);
        s.ui_size = zoom;
        s.running = true;
        s.thinking = vec![("run".into(), "fixture-main".into(), "read:1".into())];
        let mut rt = runtime(s, (width, 800.));
        rt.tap_key("composer-options");
        settle_rt(&mut rt);
        assert!(rect(&rt, "composer-model-caption")[2] >= 24.);
        rt.upd(|s| s.composer = TextEdit::new("收到\n继续"));
        settle_rt(&mut rt);
        let keys = [
            "composer-plus",
            "composer-model",
            "composer-options",
            "composer-voice",
            "composer-approval",
            "send",
        ];
        let before = keys.map(|key| rect(&rt, key));
        rt.upd(|s| s.queued_messages = Some(vec![]));
        settle_rt(&mut rt);
        assert_eq!(keys.map(|key| rect(&rt, key)), before);
        let [left, top, width, height] = rect(&rt, "composer");
        let mut bounds = before.to_vec();
        bounds.push(rect(&rt, "composer-queue-send"));
        for (i, &[x, y, w, h]) in bounds.iter().enumerate() {
            assert!(w >= 28. && x >= left && x + w <= left + width + 0.5);
            assert!(y >= top && y + h <= top + height + 0.5);
            for &[a, b, c, d] in &bounds[..i] {
                assert!(x + w <= a || a + c <= x || y + h <= b || b + d <= y);
            }
        }
        rt.tap_key("composer-model");
        assert_eq!(rt.panel(), Some("composer-model"));
    }
}

#[test]
fn composer_bar_adapts_controls_dynamically_to_each_provider_and_vendor_modes() {
    let mut s = state();
    s.put(
        "/providers",
        json!({
            "providers": [
                {
                    "id": "codex",
                    "name": "Codex",
                    "installed": true,
                    "enabled": true,
                    "signed_in": true,
                    "models": [
                        {"id": null, "name": "默认", "efforts": ["low", "medium", "high"], "speeds": [{"id": "priority", "name": "Fast"}]},
                        {
                            "id": "gpt-6.2-astra",
                            "name": "GPT-6.2-Astra",
                            "default_effort": "low",
                            "efforts": ["low", "medium", "high", "xhigh", "max"],
                            "speeds": [{"id": "priority", "name": "Fast"}, {"id": "ultrafast", "name": "Ultrafast"}]
                        },
                        {
                            "id": "gpt-6.3-astra",
                            "name": "GPT-6.3-Astra",
                            "default_effort": "medium",
                            "efforts": ["low", "medium", "high", "xhigh", "max"],
                            "speeds": [{"id": "priority", "name": "Fast"}]
                        }
                    ]
                },
                {
                    "id": "claude",
                    "name": "Claude Code",
                    "installed": true,
                    "enabled": true,
                    "signed_in": true,
                    "models": [
                        {"id": null, "name": "默认", "efforts": ["low", "medium", "high", "max"], "speeds": []},
                        {"id": "fable", "name": "Fable 5.2", "default_effort": "high", "efforts": ["low", "medium", "high", "xhigh", "max"], "speeds": [{"id": "fast", "name": "Fast"}]},
                        {"id": "opus", "name": "Opus 5.6", "default_effort": "high", "efforts": ["low", "medium", "high", "xhigh", "max"], "speeds": []}
                    ]
                },
                {
                    "id": "antigravity",
                    "name": "Antigravity",
                    "installed": true,
                    "enabled": true,
                    "signed_in": true,
                    "models": [
                        {"id": "gemini-4-neon", "name": "Gemini 4 Neon", "default_effort": "high", "efforts": ["low", "medium", "high", "xhigh"], "speeds": []}
                    ]
                },
                {
                    "id": "cursor",
                    "name": "Grok Build",
                    "installed": true,
                    "enabled": true,
                    "signed_in": true,
                    "models": [
                        {"id": "auto", "name": "Auto", "efforts": [], "speeds": []}
                    ]
                }
            ],
            "vendors": [
                {
                    "id": "openrouter",
                    "name": "OpenRouter",
                    "engine": "claude",
                    "has_key": true,
                    "models": [
                        {"id": "openai/gpt-6.2-astra", "name": "OpenAI: GPT-6.2-Astra", "default_effort": "low", "efforts": ["low", "medium", "high", "xhigh", "max"], "speeds": [{"id": "nitro", "name": "Fast"}]},
                        {"id": "deepseek/deepseek-r1:free", "name": "DeepSeek R1 (free)", "efforts": [], "speeds": []}
                    ]
                }
            ],
            "presets": [
                {"id": "openrouter", "name": "OpenRouter", "engine": "claude"}
            ]
        }),
    );
    s.bots[0]["provider"] = json!("codex");
    s.bots[0]["model"] = json!("gpt-6.2-astra");
    s.composer = TextEdit::new("keep selection");
    s.composer.focused = true;
    s.composer.anchor = 0;
    s.composer.focus = 4;

    let mut rt = runtime(s, (1180.0, 800.0));
    settle_rt(&mut rt);

    // 1. Codex GPT-6.2-Astra shows speed button, plan mode, approval, and cycles Standard -> Fast -> Ultrafast via real pointer clicks while preserving text selection.
    assert!(rt.has("composer-speed"));
    assert!(rt.has("composer-plan-mode"));
    assert!(rt.has("composer-approval"));
    click(&mut rt, "composer-speed");
    settle_rt(&mut rt);
    assert_eq!((rt.state.composer.anchor, rt.state.composer.focus), (0, 4));
    assert!(
        matches!(last_act(&rt), Some(Action::ChooseModel { id, body })
        if id == "alpha" && body == &json!({"speed": "priority"}))
    );
    click(&mut rt, "composer-speed");
    settle_rt(&mut rt);
    assert!(
        matches!(last_act(&rt), Some(Action::ChooseModel { id, body })
        if id == "alpha" && body == &json!({"speed": "ultrafast"}))
    );
    assert!(rt.has("composer-speed-bolt-1"));

    // Enable Plan Mode on Codex, then verify switching to a non-plan provider hides the button and suppresses `is_plan_mode()`.
    click(&mut rt, "composer-plan-mode");
    settle_rt(&mut rt);
    assert!(rt.state.is_plan_mode());

    // 2. Switching to Antigravity Gemini 4 Neon hides `composer-speed` completely (no dead lightning icon).
    rt.upd(|s| {
        s.pending_composer_speeds.clear();
        s.bots[0]["provider"] = json!("antigravity");
        s.bots[0]["vendor"] = Value::Null;
        s.bots[0]["model"] = json!("gemini-4-neon");
        s.bots[0]["speed"] = Value::Null;
    });
    settle_rt(&mut rt);
    assert!(rt.no("composer-speed"));

    // 3. Switching to Claude Code: Fable 5.2 shows `composer-speed` (1-tier Fast), Opus 5.6 hides `composer-speed`.
    rt.upd(|s| {
        s.bots[0]["provider"] = json!("claude");
        s.bots[0]["model"] = json!("fable");
    });
    settle_rt(&mut rt);
    assert!(rt.has("composer-speed"));
    rt.upd(|s| {
        s.bots[0]["model"] = json!("opus");
    });
    settle_rt(&mut rt);
    assert!(rt.no("composer-speed"));

    // 4. Switching to OpenRouter API vendor: standard model shows `:nitro` Fast mode, `:free` model hides `composer-speed` and effort slider.
    rt.upd(|s| {
        s.bots[0]["provider"] = json!("claude");
        s.bots[0]["vendor"] = json!("openrouter");
        s.bots[0]["model"] = json!("openai/gpt-6.2-astra");
    });
    settle_rt(&mut rt);
    assert!(rt.has("composer-speed"));
    click(&mut rt, "composer-speed");
    settle_rt(&mut rt);
    assert!(
        matches!(last_act(&rt), Some(Action::ChooseModel { id, body })
        if id == "alpha" && body == &json!({"speed": "nitro"}))
    );

    rt.upd(|s| {
        s.pending_composer_speeds.clear();
        s.bots[0]["model"] = json!("deepseek/deepseek-r1:free");
        s.bots[0]["speed"] = Value::Null;
    });
    settle_rt(&mut rt);
    assert!(rt.no("composer-speed"));

    // 5. Switching to Cursor (Grok Build) hides both `composer-speed` and `composer-plan-mode` and suppresses active Plan Mode.
    rt.upd(|s| {
        s.bots[0]["provider"] = json!("cursor");
        s.bots[0]["vendor"] = Value::Null;
        s.bots[0]["model"] = json!("auto");
    });
    settle_rt(&mut rt);
    assert!(rt.no("composer-speed"));
    assert!(rt.no("composer-plan-mode"));
    assert!(!rt.state.is_plan_mode());

    // 6. On a secondary conversation tab, switching from an Ultrafast model to a 1-tier Fast model clears unsupported `ultrafast` in `ChooseTabModel`.
    rt.upd(|s| {
        s.actions.clear();
        s.bots[0]["provider"] = json!("codex");
        s.bots[0]["vendor"] = Value::Null;
        s.bots[0]["model"] = json!("gpt-6.2-astra");
        s.thread = Some("tab-2".into());
        s.threads = vec![json!({
            "id": "tab-2",
            "title": "Second",
            "model": {"model": "gpt-6.2-astra", "effort": "low", "speed": "ultrafast"}
        })];
    });
    settle_rt(&mut rt);
    rt.tap_key("composer-model");
    settle_rt(&mut rt);
    rt.tap_key("model-codex-gpt-6.3-astra");
    settle_rt(&mut rt);
    assert!(matches!(
        last_act(&rt),
        Some(Action::ChooseTabModel { id, thread, body })
            if id == "alpha"
                && thread == "tab-2"
                && body["model"] == "gpt-6.3-astra"
                && body["speed"].is_null()
    ));
}
