use super::*;
use crate::view::market::tests::tap;
use rune::{Cx, Env, Runtime};
use serde_json::json;

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = crate::theme::kit(false);
    let size = cx.window_size();
    el().w_full()
        .h_full()
        .child(panel_with_width(s, &k, size.0).w_full().h_full())
        .children(overlays(s, &k, [size.0, size.1]))
}
fn mobile_view(s: &State, cx: &mut Cx<State>) -> El {
    panel_with_width(s, &crate::theme::kit(false), cx.window_size().0)
        .w_full()
        .h_full()
}
fn state() -> State {
    let mut s = State {
        fixture: true,
        ready: true,
        selected: Some("other".into()),
        developer: false,
        bots: vec![
            json!({"id":"bot","name":"普通助手","provider":"codex","special":null,"main":false,"hidden":false,"can_change_provider":true,"access":"workspace","daily_tokens":null,"backups":[],"connectors":null,"computer_use":false,"computer_grants":[]}),
            json!({"id":"other","name":"另一个","main":true,"special":null,"can_change_provider":true}),
        ],
        boot: json!({"connectors":[{"id":"github","name":"GitHub","status":"connected"},{"id":"gmail","name":"Gmail","status":"configured_unverified"},{"id":"notion","name":"Notion","status":"disconnected"}]}),
        ..State::default()
    };
    open(&mut s, "bot", 390.0);
    s.bot_details.tab = Some(Tab::Profile);
    s
}

#[test]
fn skill_retry_keeps_draft() {
    use crate::view::market::sheet;
    let mut s = state();
    select_tab(&mut s, Tab::Memory);
    let path = sheet::bot_skills_path("bot");
    s.edits
        .insert(sheet::BOT_SKILL_SEARCH.into(), TextEdit::new("Email"));
    s.actions.clear();
    crate::controller::apply_panel(&mut s, path.clone(), Err("Offline".into()));
    let mut rt = Runtime::new(s, view, (390., 800.), Env::new(false, 1.));
    tap(&mut rt, "bot-skills-retry");
    assert!(matches!(rt.state.actions.as_slice(), [Action::ReadPanel(key)] if key == &path));
    assert!(!rt.state.bot_details.errors.contains_key(&path));
    assert_eq!(rt.state.edits[sheet::BOT_SKILL_SEARCH].text, "Email");
}

#[test]
fn memory_skills_are_read_and_imported_only_for_the_bot_being_edited() {
    use crate::view::market::sheet;
    for (width, team) in [(390., false), (850., false), (390., true), (850., true)] {
        let mut s = state();
        if team {
            s.bots[0]["team"] = json!({"role":"admin"});
        }
        select_tab(&mut s, Tab::Memory);
        let path = sheet::bot_skills_path("bot");
        assert!(
            s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(key) if key == &path))
        );
        // A legacy full-catalogue response must never offer the selected chat as a target.
        s.panel_cache.insert(
            path.clone(),
            json!({
                "bots":[{"id":"bot","name":"Current"},{"id":"other","name":"Other"}],
                "skills":[{"bot":"bot","path":"bots/bot/skills/email.md","name":"Email"},
                          {"bot":"other","path":"bots/other/skills/email.md","name":"Other"}]
            }),
        );
        let mut rt = Runtime::new(s, view, (width, 800.), Env::new(false, 1.));
        rt.frame(0.);
        assert!(rt.find("skill-open-bots/bot/skills/email.md").is_some());
        assert!(rt.find("skill-open-bots/other/skills/email.md").is_none());
        assert!(rt.find("skill-toggle-bots/bot/skills/email.md").is_some());
        assert_eq!(
            rt.find("skill-share-bots/bot/skills/email.md").is_some(),
            !team
        );
        let url = "https://github.com/example/example/blob/main/SKILL.md";
        rt.update(|s, _| {
            s.edits
                .insert(sheet::BOT_SKILL_SEARCH.into(), rune::TextEdit::new(url));
            s.actions.clear();
        });
        rt.frame(0.);
        assert!(rt.find("skill-add-other").is_none());
        tap(&mut rt, "skill-add-bot");
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::Team { path, change: crate::model::TeamChange::Post(body), .. }]
            if path == "/skills/github" && body["bot"] == "bot" && body["url"] == url)
        );
        sheet::answered(&mut rt.state, "/skills/added");
        assert!(!rt.state.edits.contains_key(sheet::BOT_SKILL_SEARCH));
        assert!(matches!(rt.state.actions.last(), Some(Action::ReadPanel(key)) if key == &path));
    }
}

#[test]
fn changing_shared_bot_settings_keeps_the_readers_list_state() {
    let mut s = state();
    s.bots[0]["team"] = json!({"role":"admin"});
    s.bots[0]["unread"] = json!(false);
    s.bots[0]["pending_actions"] = json!(0);
    s.bots[0]["last_message_preview"] = json!("自己的对话");
    apply_result(
        &mut s,
        &BotResult {
            resource: Resource::Bot("bot".into()),
            value: json!({"id":"bot","name":"updated","unread":true,"pending_actions":3,"last_failed":true}),
            effect: Effect::Updated,
            refresh_workbench: true,
            readback: None,
        },
    );
    assert_eq!(s.bots[0]["name"], "updated");
    assert_eq!(s.bots[0]["unread"], false);
    assert_eq!(s.bots[0]["pending_actions"], 0);
    assert_eq!(s.bots[0]["last_message_preview"], "自己的对话");
    assert!(s.bots[0].get("last_failed").is_none());
}

#[test]
fn phone_delete_rechecks_work() {
    let mut s = state();
    s.bots[0]["can_change_provider"] = json!(false);
    let mut rt = Runtime::new(s, mobile_view, (390.0, 900.0), Env::new(false, 1.0));
    let reason = tr("Bot 正在工作，请停止后再删除。");
    tap(&mut rt, "bot-details-delete");
    assert!(rt.state.bot_details.confirm.is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_ref() == Some(&reason))
    );

    rt.update(|s, _| s.bots[0]["can_change_provider"] = json!(true));
    tap(&mut rt, "bot-details-delete");
    tap(&mut rt, "bot-delete-files");
    rt.update(|s, _| s.bots[0]["can_change_provider"] = json!(false));
    tap(&mut rt, "bot-confirm-accept");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .all(|action| !action.is_mutation())
    );
    for words in [reason, super::super::bot_menu::delete_details(true)] {
        assert!(
            rt.elements().iter().any(|e| {
                e.path.contains("bot-confirmation") && e.text.as_ref() == Some(&words)
            })
        );
    }
    tap(&mut rt, "bot-confirm-cancel");
    assert!(rt.state.bot_details.confirm.is_none());
}

#[test]
fn phone_bot_settings_can_confirm_deletion_with_files() {
    let mut rt = Runtime::new(state(), mobile_view, (390.0, 900.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-details-delete");
    assert!(matches!(
        rt.state.bot_details.confirm,
        Some(Confirmation::DeleteBot { files: false })
    ));
    let [x, _, width, _] = rt.presented("bot-confirmation").unwrap().0;
    assert_eq!((x, x + width), (14.0, 376.0));
    tap(&mut rt, "bot-delete-files");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .all(|action| !action.is_mutation())
    );
    tap(&mut rt, "bot-confirm-accept");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::DeleteBot{bot,intent:Intent::DeleteBot{bot:confirmed,files:true}} if bot=="bot"&&confirmed=="bot")));
}

#[test]
fn bot_connections_explain_when_the_project_cannot_show_a_secret_card() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["provider"] = json!("cursor");
    s.bots[0]["project_tools_unavailable"] = json!(true);
    let mut rt = Runtime::new(s, view, (820.0, 720.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-project-tools-unavailable").is_some());
    assert!(rt.find("bot-open-connections").is_some());
    assert!(rt.find("bot-open-secret").is_none());
    rt.update(|s, _| s.bots[0]["project_tools_unavailable"] = json!(false));
    rt.frame(0.0);
    assert!(rt.find("bot-project-tools-unavailable").is_none());
}

#[test]
fn bot_secrets_open_in_the_bot_vault_without_a_connector_write() {
    use crate::model::TeamChange;
    use crate::view::{panels, vault};
    for width in [390.0, 820.0] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        let mut rt = Runtime::new(
            s,
            |s, cx| panels::panel(s, &crate::theme::kit(false), cx.window_size().0),
            (width, 1560.0),
            Env::new(false, 1.0),
        );
        tap(&mut rt, "bot-open-secret");
        assert_eq!(rt.state.panel.as_deref(), Some(vault::PERSONAL_PAGE));
        assert!(rt.state.actions.iter().all(|action| !action.is_mutation()));
        rt.update(|s, _| {
            let list = json!({"items":[], "bots":[
                {"id":"other","name":"Support","items":[]},
                {"id":"bot","name":"Reports","items":[]}
            ]});
            assert!(vault::answered(s, vault::PERSONAL_PATH, Ok(list)));
            s.edits
                .insert("company-vault-name".into(), TextEdit::new("REPORTS_KEY"));
            vault::seed_chat_value(s, "synthetic-secret".into());
            s.actions.clear();
        });
        rt.frame(0.0);
        assert!(rt.state.edits["company-vault-value"].is_secure());
        assert!(rt.elements().iter().all(|el| {
            el.text
                .as_deref()
                .is_none_or(|text| !text.contains("synthetic-secret"))
        }));
        tap(&mut rt, "company-vault-save");
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::Team { path, change: TeamChange::Put(body), .. }]
            if path.starts_with("/vault/bots/bot/items/") && body == &json!({"kind":"key","title":"REPORTS_KEY","value":"synthetic-secret"}))
        );
        assert!(vault::answered(
            &mut rt.state,
            "/vault-saved",
            Ok(json!({"ok":true}))
        ));
        assert!(!rt.state.edits.contains_key("company-vault-value"));
    }
}

#[test]
fn bot_add_and_reconnect_open_the_catalog_or_the_exact_credential_editor() {
    for (key, detail) in [
        ("bot-open-connections", false),
        ("bot-reconnect-gmail", true),
    ] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        let mut rt = Runtime::new(s, view, (390.0, 1560.0), Env::new(false, 1.0));
        tap(&mut rt, key);
        assert!(crate::view::market::sheet::shown(&rt.state));
        assert_eq!(
            crate::view::panels::connections::has_detail(&rt.state),
            detail
        );
        assert!(rt.state.actions.iter().all(|action| !action.is_mutation()));
    }
}

#[test]
fn a_team_workbench_has_no_computer_use() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["computer_use"] = json!(true);
    let mut rt = Runtime::new(s, view, (820.0, 720.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-computer-use").is_some());
    rt.update(|s, _| s.boot["team"] = json!({"company":"gen12345678","user":"tanaka"}));
    rt.frame(0.0);
    assert!(rt.find("bot-computer-use").is_none());
}
fn page(rt: &mut Runtime<State>, tab: Tab) {
    rt.update(|s, _| select_tab(s, tab));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}
fn replace(rt: &mut Runtime<State>, key: &str, value: &str) {
    tap(rt, key);
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('a'),
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.paste(value);
    rt.frame(0.0);
}
fn operation(action: &Action) -> Option<&BotAction> {
    match action {
        Action::BotOperation(operation) => Some(operation),
        Action::Scoped { action, .. } => operation(action),
        _ => None,
    }
}

#[test]
fn a_page_keeps_its_header_fixed_over_long_content() {
    let routines = (0..20)
        .map(|index| json!({"id":format!("routine-{index}"),"bot_id":"bot","name":"Daily","enabled":true}))
        .collect::<Vec<_>>();
    let title = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|item| item.key.as_deref() == Some("bot-details-page-title"))
            .and_then(|item| item.text)
    };

    // Mobile narrow sheet starts on the Bot's page list, then keeps the page header fixed on scroll.
    let mut s = state();
    s.bot_details.tab = None;
    s.panel_cache.insert(
        "/bots/bot/routines".into(),
        json!({"routines": routines.clone()}),
    );
    let mut rt = Runtime::new(s, view, (390.0, 300.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert_eq!(title(&rt).as_deref(), Some("普通助手"));
    tap(&mut rt, "bot-tab-routines");
    assert_eq!(title(&rt), Some(tr("定时任务")));
    assert!(rt.find("bot-tab-profile").is_none());

    let header = rt.presented("bot-details-header").unwrap().0;
    let body = rt.presented("bot-details-body").unwrap().0;
    let first = rt.find("bot-routine-runs-routine-0").unwrap();
    rt.wheel(body[0] + 40.0, body[1] + 40.0, -180.0);
    rt.frame(0.0);
    assert!(rt.find("bot-routine-runs-routine-0").unwrap().1 < first.1);
    assert_eq!(rt.presented("bot-details-header").unwrap().0, header);
    tap(&mut rt, "bot-details-close");
    assert!(rt.state.panel.is_none());

    // Desktop two-column card keeps both the left rail and the right header fixed while scrolling.
    let mut s = state();
    s.bot_details.tab = Some(Tab::Routines);
    s.panel_cache
        .insert("/bots/bot/routines".into(), json!({"routines": routines}));
    let mut rt = Runtime::new(s, view, (820.0, 300.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let nav = rt.presented("bot-details-nav").unwrap().0;
    let header = rt.presented("bot-details-header").unwrap().0;
    let body = rt.presented("bot-details-body").unwrap().0;
    let first = rt.find("bot-routine-runs-routine-0").unwrap();
    assert!(rt.find("bot-tab-profile").is_some());
    rt.wheel(body[0] + 40.0, body[1] + 40.0, -180.0);
    rt.frame(0.0);
    assert!(rt.find("bot-routine-runs-routine-0").unwrap().1 < first.1);
    assert_eq!(rt.presented("bot-details-nav").unwrap().0, nav);
    assert_eq!(rt.presented("bot-details-header").unwrap().0, header);
}

#[test]
fn phone_details_start_on_page_list_and_open_daily_capabilities_without_developer_mode() {
    let mut s = state();
    open(&mut s, "bot", 390.0);
    let mut rt = Runtime::new(s, mobile_view, (390.0, 900.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-name-edit").is_none());
    tap(&mut rt, "bot-tab-memory");
    assert!(!rt.state.developer);
    tap(&mut rt, "bot-details-back");
    assert!(rt.state.bot_details.tab.is_none());
    tap(&mut rt, "bot-tab-memory");
    tap(&mut rt, "bot-note-memory-open");
    assert_eq!(rt.state.panel.as_deref(), Some(crate::view::space::CARD));
    assert_eq!(rt.state.space_shown().as_deref(), Some("bots/bot/memory"));
}
#[test]
fn help_keeps_its_existing_identity_but_never_opens_a_bot_profile() {
    let mut s = state();
    s.bots[0] = json!({
        "id":"bot","name":"小灰","avatar_shape":"shape_13","avatar_angle":-20,
        "special":"cat","main":false,"hidden":true,
        "can_change_provider":true
    });
    let original = s.bots[0].clone();
    // An earlier snapshot may already have had this Bot's settings open.
    assert!(sync_side_bot(&mut s));
    assert!(s.panel.is_none());
    for width in [390., 1180.] {
        open(&mut s, "bot", width);
        assert!(s.panel.is_none());
        assert!(!showing(&s));
        assert!(can_manage_chat(&s.bots[0]));
        assert!(!has_side_settings(&s.bots[0]));
    }
    assert_eq!(s.bots[0], original);
    assert!(
        !s.actions
            .iter()
            .any(|a| matches!(a, Action::SaveBot { .. }))
    );
}

#[test]
fn a_team_bot_is_never_a_main_bot_and_its_admin_renames_and_deletes_it() {
    let mut s = state();
    s.bots[0]["team"] =
        json!({"department":"sales","department_name":"营业部","private":true,"role":"admin"});
    let mut rt = Runtime::new(s, view, (820.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-details-main").is_none());
    assert!(rt.find("bot-details-delete").is_some());
    tap(&mut rt, "bot-name-edit");
    assert!(rt.state.bot_details.renaming);
}

#[test]
fn robot_avatar_edits_preview_and_save_only_changed_fields_on_the_open_bot() {
    let mut s = state();
    s.bots[0]["avatar_emoji"] = json!("🦊");
    s.bots[0]["avatar_angle"] = json!(-15);
    s.bots[0]["avatar_face"] = json!("#ffeeaa");
    let mut rt = Runtime::new(s, view, (820.0, 1600.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-avatar-edit");
    assert!(rt.find("bot-avatar-angle").is_none());
    tap(&mut rt, "bot-avatar-shape_08");
    assert_eq!(rt.state.bot_details.avatar.text, "🤖");
    // A tap in the middle of the angle slider sets 0°; the right arrow steps it to 5°.
    tap(&mut rt, "bot-avatar-angle");
    rt.key(rune::KeyEvent {
        key: rune::Key::Right,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    tap(&mut rt, "bot-avatar-body-swatch-3");
    replace(&mut rt, "bot-avatar-face-color", "invalid");
    tap(&mut rt, "bot-avatar-save");
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|action| matches!(action, Action::SaveBot { .. }))
    );
    tap(&mut rt, "bot-avatar-face-swatch-0");
    tap(&mut rt, "bot-avatar-save");
    assert_eq!(rt.state.selected.as_deref(), Some("other"));
    assert!(rt.state.actions.iter().any(|action| matches!(action,
        Action::SaveBot { id, body } if id == "bot" && *body == json!({
            "avatar_emoji":"🤖", "avatar_shape":"shape_08", "avatar_angle":5,
            "avatar_body":"#12b5a6", "avatar_face":""
        })
    )));
}

#[test]
fn rename_is_bound_to_details_target_not_selected_conversation() {
    let mut rt = Runtime::new(state(), view, (820.0, 1800.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-name-edit");
    replace(&mut rt, "bot-name-input", "新名字");
    tap(&mut rt, "bot-name-save");
    assert_eq!(rt.state.selected.as_deref(), Some("other"));
    assert!(
        rt.state.actions.iter().filter_map(operation).any(
            |action| matches!(action,BotAction::Rename{bot,name} if bot=="bot"&&name=="新名字")
        )
    );
}
#[test]
fn a_company_that_caps_bots_at_read_only_offers_nothing_higher() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.boot["team"] = json!({"company":"gen12345678","user":"tanaka","access":"read_only"});
    let mut rt = Runtime::new(s, view, (820.0, 2200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-access-trigger").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(tr("只读").as_str()))
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(!texts.contains(&tr("工作区")), "{texts:?}");
}
#[test]
fn full_access_only_dispatches_from_confirmation_with_explicit_bot_intent() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    let mut rt = Runtime::new(s, view, (820.0, 2200.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-access-trigger");
    tap(&mut rt, "option2");
    let scope = tr(
        "它将不受沙盒限制，能读改主服务器上的任何文件，包括 SSH 密钥和其他项目。只给你信任的 Bot。",
    );
    assert!(rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains(scope.as_str()))
    }));
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .all(|action| !action.is_mutation())
    );
    assert!(matches!(
        rt.state.bot_details.confirm,
        Some(Confirmation::FullAccess)
    ));
    tap(&mut rt, "bot-confirm-accept");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::SetAccess{bot,access:Access::Full,intent:Intent::FullAccess{bot:confirmed}} if bot=="bot"&&confirmed=="bot")));
}
#[test]
fn access_selects_stay_aligned_after_choosing_a_long_computer_name() {
    let computer = "mac-0123456789ab";
    let name = "这是一个很长的工作电脑名称".repeat(16);
    for (size, narrow) in [((1180.0, 800.0), false), ((320.0, 760.0), true)] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        s.bots[0]["backups"] = json!(["claude", "cursor"]);
        s.panel_cache.insert(
            "/computers".into(),
            json!({"computers":[{"id":"mac"},{"id":computer,"name":name,"online":true}]}),
        );
        let render: fn(&State, &mut Cx<State>) -> El = if narrow {
            view
        } else {
            s.selected = Some("bot".into());
            s.panel = Some("bot-settings".into());
            crate::view::view
        };
        let mut rt = Runtime::new(s, render, size, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let measure = |rt: &Runtime<State>| {
            [
                "bot-access-trigger",
                "bot-cap-trigger",
                "bot-backup-0-trigger",
                "bot-backup-1-trigger",
                "bot-backup-2-trigger",
                "bot-computer-trigger",
            ]
            .map(|key| {
                let ([left, _, width, height], _) = rt.presented(key).unwrap();
                [left, width, height]
            })
        };
        let before = measure(&rt);
        assert!(before.iter().all(|field| *field == before[0]), "{before:?}");
        let child = |rt: &Runtime<State>, key: &str| {
            rt.elements()
                .into_iter()
                .find(|element| element.path.ends_with(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        let value_box = child(&rt, "bot-computer-trigger/value").rect;

        tap(&mut rt, "bot-computer-trigger");
        tap(&mut rt, "option1");
        assert!(matches!(
            &rt.state.bot_details.confirm,
            Some(Confirmation::MoveComputer(Some(id), label, _)) if id == computer && label == &name
        ));
        tap(&mut rt, "bot-confirm-accept");
        rt.update(|s, _| {
            s.bot_details.confirm = None;
            s.bots[0]["computer"] = json!(computer);
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(measure(&rt), before);
        let value = child(&rt, "bot-computer-trigger/value");
        assert_eq!(value.text.as_deref(), Some(name.as_str()));
        assert_eq!(
            value.rect, value_box,
            "the selected text still gets one line"
        );
        let [chevron, ..] = child(&rt, "bot-computer-trigger/chevron").rect;
        assert!(value.rect[0] + value.rect[2] < chevron);
    }
}

#[test]
fn a_bot_moves_to_another_desktop_only_after_saying_its_folder_stays() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.panel_cache.insert(
        "/computers".into(),
        json!({"computers":[{"id":"mac","name":"这台 Mac"},{"id":"mac-0123456789ab","name":"Studio","online":true}]}),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-computer-trigger");
    tap(&mut rt, "option1");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .all(|action| !action.is_mutation())
    );
    // The folder goes along unless left behind.
    let notice = tr("当前模型不可用时，可能恢复此 Bot 在目标设备上用过的模型，包括付费 API。");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_ref().is_some_and(|t| t.contains(&notice)))
    );
    tap(&mut rt, "bot-move-copy");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_ref().is_some_and(|t| t.contains(&notice)))
    );
    assert!(matches!(
        rt.state.bot_details.confirm,
        Some(Confirmation::MoveComputer(_, _, false))
    ));
    tap(&mut rt, "bot-confirm-accept");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action| matches!(
        action,
        BotAction::SetComputer { bot, computer: Some(computer), copy: false } if bot == "bot" && computer == "mac-0123456789ab"
    )));
    // Rooms and the cat stay on the primary.
    rt.update(|s, _| s.bots[0]["special"] = json!("cat"));
    rt.frame(0.0);
    assert!(rt.find("bot-computer-trigger").is_none());
}
#[test]
fn a_failed_folder_copy_keeps_the_active_node_and_can_retry_its_target() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["folder_move"] = json!({
        "status":"failed", "source":null, "target":"mac-studio", "error":"原节点暂时离线"
    });
    s.panel_cache.insert(
        "/computers".into(),
        json!({"computers":[{"id":"main","name":"主服务器"},{"id":"mac-studio","name":"Studio","online":true}]}),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-computer-copy-status").is_some());
    assert!(rt.elements().into_iter().any(|node| {
        node.text.as_deref() == Some("复制失败\u{2003}Studio")
            && node.path.contains("bot-computer-copy-status")
    }));
    tap(&mut rt, "bot-computer-copy-retry");
    assert!(rt.state.bots[0]["computer"].is_null());
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(
                action, BotAction::SetComputer { bot, computer: Some(target), copy: true }
                    if bot == "bot" && target == "mac-studio"
            ))
    );
}

#[test]
fn in_a_team_only_admins_move_bots_and_a_team_bot_runs_on_an_admins_computer() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.boot["team"] = json!({"company": "gen12345678", "user": "tanaka", "admin": false});
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(
        rt.find("bot-computer-trigger").is_none(),
        "a member does not"
    );
    assert!(rt.find("bot-backup-0-trigger").is_none());
    rt.update(|s, _| {
        s.boot["team"]["admin"] = json!(true);
        s.bots[0]["team"] = json!({"role": "admin"});
        s.panel_cache.insert(
            "/computers?bot=bot".into(),
            json!({"computers":[{"id":"dept-bots","name":"团队 Bot"},{"id":"mac-0123456789ab","name":"Studio","online":true}]}),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("bot-backup-0-trigger").is_none());
    tap(&mut rt, "bot-computer-trigger");
    tap(&mut rt, "option1");
    let notice = tr("当前模型不可用时，可能恢复此 Bot 在目标设备上用过的模型，包括付费 API。");
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.text.as_ref().is_some_and(|t| t.contains(&notice)))
    );
    tap(&mut rt, "bot-confirm-accept");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action| matches!(
        action,
        BotAction::SetComputer { bot, computer: Some(computer), .. } if bot == "bot" && computer == "mac-0123456789ab"
    )));
    // There, its models are that computer's.
    rt.update(|s, _| {
        s.actions.clear();
        s.bot_details.confirm = None;
        s.bots[0]["computer"] = json!("mac-0123456789ab");
    });
    rt.frame(0.0);
    tap(&mut rt, "bot-backup-0-trigger");
    tap(&mut rt, "option0");
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "bot-backup-0-trigger");
    tap(&mut rt, "option1");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|
        matches!(action, BotAction::SetBackups { bot, backups } if bot == "bot" && backups.len() == 1)));
    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["backups"] = json!(["claude"]);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-backup-0-trigger").is_some());
    assert!(rt.find("bot-backup-1-trigger").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_ref().is_some_and(|t| t.contains("Claude Code")))
    );
    assert_eq!(
        rt.state.providers_path(Some("bot")),
        "/providers?bot=bot&computer=mac-0123456789ab"
    );
}
#[test]
fn execution_node_permission_applies_only_to_a_members_own_personal_bot() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.boot["team"] =
        json!({"company":"gen12345678","user":"tanaka","admin":false,"move_personal_bots":true});
    s.bots[0]["computer"] = json!("mac-studio");
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-computer-trigger").is_some());
    assert!(rt.find("bot-backup-0-trigger").is_none());
    assert!(!rt.state.moves_bots());
    assert_eq!(rt.state.providers_path(Some("bot")), "/providers");
    rt.update(|s, _| s.boot["team"]["move_personal_bots"] = json!(false));
    rt.frame(0.0);
    assert!(rt.find("bot-computer-trigger").is_none());
    assert_eq!(rt.state.providers_path(Some("bot")), "/providers");
    rt.update(|s, _| {
        s.boot["team"]["move_personal_bots"] = json!(true);
        s.boot["team"]["guest"] = json!(true);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-computer-trigger").is_none());
    assert_eq!(rt.state.providers_path(Some("bot")), "/providers");
    rt.update(|s, _| {
        s.boot["team"]["guest"] = json!(false);
        s.bots[0]["team"] = json!({"role":"member"});
    });
    assert!(!access::moves(&rt.state, &rt.state.bots[0]));
    rt.update(|s, _| {
        s.boot["team"]["admin"] = json!(true);
        s.boot["team"]["move_personal_bots"] = json!(false);
        s.bots[0]["team"] = json!({"role":"admin"});
    });
    assert!(access::moves(&rt.state, &rt.state.bots[0]));
    rt.update(|s, _| s.bots[0]["team"] = Value::Null);
    assert!(!access::moves(&rt.state, &rt.state.bots[0]));
}

#[test]
fn revoked_personal_bot_can_only_return_its_folder() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.boot["team"] =
        json!({"company":"gen12345678","user":"tanaka","admin":false,"move_personal_bots":false});
    s.bots[0]["computer"] = json!("mac-studio");
    s.bots[0]["can_return_to_server"] = json!(true);
    s.bots[0]["node_stop_pending"] = json!(true);
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    let shows = |rt: &Runtime<State>, value| {
        rt.elements()
            .into_iter()
            .any(|node| node.text.as_deref() == Some(value))
    };
    let returned = |rt: &Runtime<State>| {
        rt.state.actions.iter().filter_map(operation).any(|action| {
            matches!(
                action,
                BotAction::SetComputer { bot, computer: None, copy: true } if bot == "bot"
            )
        })
    };

    rt.frame(0.0);
    assert!(shows(&rt, "停止待确认"));
    assert!(rt.find("bot-computer-trigger").is_none());
    tap(&mut rt, "bot-computer-return");
    assert!(!returned(&rt));

    rt.update(|s, _| {
        s.bots[0]["node_stop_pending"] = json!(false);
        s.bots[0]["folder_move"] = json!({
            "status":"failed", "source":"mac-studio", "target":"any-other-node"
        });
    });
    rt.frame(0.0);
    assert!(shows(&rt, "远程执行已暂停"));
    assert!(rt.find("bot-computer-copy-retry").is_none());
    tap(&mut rt, "bot-computer-return");
    assert!(returned(&rt));
    assert!(rt.state.bot_details.confirm.is_none());

    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["folder_move"] = json!({
            "status":"failed", "source":"mac-studio", "target":null, "error":"原节点暂时离线"
        });
    });
    rt.frame(0.0);
    assert!(shows(&rt, "复制失败\u{2003}主服务器"));
    rt.update(|s, _| s.boot["team"]["server_name"] = json!("Studio NAS"));
    rt.frame(0.0);
    assert!(shows(&rt, "复制失败\u{2003}Studio NAS"));
    assert!(rt.find("bot-computer-return").is_none());
    tap(&mut rt, "bot-computer-copy-retry");
    assert!(returned(&rt));

    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["folder_move"]["status"] = json!("copying");
    });
    rt.frame(0.0);
    assert!(rt.find("bot-computer-copy-status").is_some());
    assert!(rt.find("bot-computer-return").is_none());
    assert!(rt.find("bot-computer-copy-retry").is_none());

    rt.update(|s, _| {
        s.bots[0]["folder_move"] = Value::Null;
        s.boot["team"]["guest"] = json!(true);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-computer-return").is_none());

    rt.update(|s, _| {
        s.boot["team"]["guest"] = json!(false);
        s.bots[0]["computer"] = Value::Null;
        s.bots[0]["can_return_to_server"] = json!(false);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-computer-return").is_none());
    assert!(rt.find("bot-computer-paused").is_none());
}

#[test]
fn following_prs_sits_under_github_for_developers() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-connector-github").is_some());
    assert!(rt.find("bot-follow-pulls").is_none());
    rt.update(|s, _| s.developer = true);
    rt.frame(0.0);
    tap(&mut rt, "bot-follow-pulls");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(
                action,
                BotAction::SetFollowPulls { bot, enabled: true } if bot == "bot"
            ))
    );
    // Without GitHub it has nothing to follow.
    rt.update(|s, _| s.bots[0]["connectors"] = json!(["gmail"]));
    rt.frame(0.0);
    assert!(rt.find("bot-follow-pulls").is_none());
}

#[test]
fn github_repositories_are_chosen_under_github_for_everyone() {
    let mut s = state();
    s.developer = true;
    s.bot_details.tab = Some(Tab::Access);
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    tap(&mut rt, "bot-github-repos");
    assert!(rt.state.bot_details.repos_open);
    // A failed read is asked for again when the list is opened again.
    rt.update(|s, _| {
        s.panel_cache.insert(
            "/project-updates/repositories".into(),
            json!({"error": "offline"}),
        );
    });
    rt.frame(0.0);
    tap(&mut rt, "bot-github-repos");
    tap(&mut rt, "bot-github-repos");
    assert!(
        !rt.state
            .panel_cache
            .contains_key("/project-updates/repositories")
    );
    rt.update(|s, _| {
        s.panel_cache.insert(
            "/project-updates/repositories".into(),
            json!([{"name": "org/one"}, {"name": "org/two"}]),
        );
    });
    rt.frame(0.0);
    let chose = |rt: &Runtime<State>, want: Option<Vec<&str>>| {
        rt.state.actions.iter().filter_map(operation).any(|action| matches!(
            action,
            BotAction::SetGithubRepos { bot, repos } if bot == "bot"
                && repos.as_ref().map(|r| r.iter().map(String::as_str).collect::<Vec<_>>()) == want
        ))
    };
    // Every repository to start; turning one off keeps the rest.
    tap(&mut rt, "bot-github-repo-org/one");
    assert!(chose(&rt, Some(vec!["org/two"])));
    // Ticking every shown one stays a list: the read may have missed some.
    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["github_repos"] = json!(["org/two"]);
    });
    rt.frame(0.0);
    tap(&mut rt, "bot-github-repo-org/one");
    assert!(chose(&rt, Some(vec!["org/two", "org/one"])));
    // Every repository is its own switch, and turning it off lists the shown ones.
    rt.update(|s, _| s.actions.clear());
    rt.frame(0.0);
    tap(&mut rt, "bot-github-repos-all");
    assert!(chose(&rt, None));
    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["github_repos"] = Value::Null;
    });
    rt.frame(0.0);
    tap(&mut rt, "bot-github-repos-all");
    assert!(chose(&rt, Some(vec!["org/one", "org/two"])));
    // Without GitHub there are no repositories to choose.
    rt.update(|s, _| s.bots[0]["connectors"] = json!(["gmail"]));
    rt.frame(0.0);
    assert!(rt.find("bot-github-repos").is_none());
}

#[test]
fn an_open_repository_list_is_read_again_for_another_github_account() {
    use crate::view::connector_widget::{answer, changed_accounts};
    let path = "/project-updates/repositories";
    let repo = |name: &str| Ok(json!([{"name": name}]));
    // The last account's list is on screen, or still on its way.
    for shown in [true, false] {
        let mut s = state();
        s.developer = true;
        s.bot_details.tab = Some(Tab::Access);
        let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        tap(&mut rt, "bot-github-repos");
        if shown {
            rt.update(|s, _| answer(s, path.into(), repo("org/old")));
        }
        rt.update(|s, _| {
            s.actions.clear();
            let github = json!({"id": "github", "status": "connected", "account": "next"});
            changed_accounts(s, &json!({"connectors": [github]}), false);
            if !shown {
                answer(s, path.into(), repo("org/old"));
            }
        });
        let asked = |a: &&Action| matches!(a, Action::ReadPanel(asked) if asked == path);
        assert_eq!(rt.state.actions.iter().filter(asked).count(), 1, "{shown}");
        rt.update(|s, _| answer(s, path.into(), repo("org/new")));
        rt.frame(0.0);
        assert!(rt.find("bot-github-repo-org/new").is_some(), "{shown}");
        assert!(rt.find("bot-github-repo-org/old").is_none(), "{shown}");
    }
}

#[test]
fn oversized_github_catalog_can_be_narrowed_to_a_small_selection() {
    let mut s = state();
    s.developer = true;
    s.bot_details.tab = Some(Tab::Access);
    s.bot_details.repos_open = true;
    let names: Vec<_> = (0..1002)
        .map(|index| json!({"name": format!("org/repo{index:04}")}))
        .collect();
    s.panel_cache
        .insert("/project-updates/repositories".into(), json!(names));
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let selected = |rt: &Runtime<State>| {
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .find_map(|action| match action {
                BotAction::SetGithubRepos { repos, .. } => Some(repos.clone()),
                _ => None,
            })
    };
    let limit_shown = |rt: &Runtime<State>, message: &str| {
        let message = tr(message);
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(message.as_str()))
    };
    let oversized = "仓库数量超过 1000 个，请先关闭「全部仓库」后再单独选择。";
    let full = "最多可单独选择 1000 个仓库，如需全部访问请开启「全部仓库」。";
    assert!(limit_shown(&rt, oversized));
    tap(&mut rt, "bot-github-repo-org/repo0000");
    assert_eq!(selected(&rt), None);
    tap(&mut rt, "bot-github-repos-all");
    assert_eq!(selected(&rt), Some(Some(vec![])));
    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["github_repos"] = json!([]);
    });
    rt.frame(0.0);
    assert!(!limit_shown(&rt, oversized) && !limit_shown(&rt, full));
    tap(&mut rt, "bot-github-repo-org/repo0000");
    assert_eq!(selected(&rt), Some(Some(vec!["org/repo0000".into()])));

    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["github_repos"] = json!(
            (1..=1000)
                .map(|index| format!("org/repo{index:04}"))
                .collect::<Vec<_>>()
        );
    });
    rt.frame(0.0);
    assert!(limit_shown(&rt, full));
    tap(&mut rt, "bot-github-repo-org/repo0000");
    assert_eq!(selected(&rt), None);
    tap(&mut rt, "bot-github-repo-org/repo0001");
    let picks = selected(&rt).unwrap().unwrap();
    assert_eq!(picks.len(), 999);
    assert!(!picks.iter().any(|repo| repo == "org/repo0001"));
}

#[test]
fn the_approval_mode_is_no_longer_in_bot_settings() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["approval"] = json!("auto");
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-access-trigger").is_some());
    assert!(rt.find("bot-approval-trigger").is_none());
}

#[test]
fn widgets_are_independently_switchable_for_personal_and_team_bots() {
    for team in [false, true] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        if team {
            s.boot["team"] = json!({"user":"owner","admin":true});
            s.bots[0]["team"] = json!({"role":"admin"});
        }
        let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
        rt.frame(0.0);
        tap(&mut rt, "bot-widgets");
        assert!(
            rt.state
                .actions
                .iter()
                .filter_map(operation)
                .any(|action| matches!(
                    action, BotAction::SetWidgets { bot, enabled: false } if bot == "bot"
                ))
        );
        rt.update(|s, _| {
            s.bots[0]["widgets_enabled"] = json!(false);
            s.actions.clear();
        });
        rt.frame(0.0);
        tap(&mut rt, "bot-widgets");
        assert!(
            rt.state
                .actions
                .iter()
                .filter_map(operation)
                .any(|action| matches!(
                    action, BotAction::SetWidgets { bot, enabled: true } if bot == "bot"
                ))
        );
    }
}

#[test]
fn stale_connector_clicks_cannot_change_scope_or_restore_revoked_permissions() {
    let mut s = state();
    s.bots[0]["connectors"] = json!([]);
    access::change_connector(&mut s, "bot", false, "github", true);
    access::change_connector(&mut s, "bot", true, "github", false);
    s.boot["connectors"][0]["policy"] = json!("closed");
    access::change_connector(&mut s, "bot", false, "github", false);
    assert!(s.actions.is_empty());

    s.bots[0]["team"] = json!({"role":"member"});
    let path = crate::model::team_connectors_for(&s.bots[0]).unwrap();
    s.panel_cache.insert(
        path,
        json!({"connectors":[{"id":"github","status":"connected"}]}),
    );
    access::change_connector(&mut s, "bot", true, "github", false);
    assert!(s.actions.is_empty());
}

#[test]
fn shared_custom_connector_grants_remain_explicit_and_default_to_off() {
    const CUSTOM: &str = "custom-0123456789ab";
    let mut s = state();
    s.bots[0]["team"] = json!({"role":"admin"});
    let path = crate::model::team_connectors_for(&s.bots[0]).unwrap();
    s.panel_cache.insert(
        path,
        json!({"connectors":[
            {"id":"github", "name":"GitHub", "status":"connected"},
            {"id":CUSTOM, "name":"Internal service", "status":"connected"},
        ]}),
    );
    select_tab(&mut s, Tab::Access);
    let mut rt = Runtime::new(s, view, (820.0, 1300.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert_eq!(choose_connector(&mut rt, CUSTOM), Some(vec![CUSTOM.into()]));
    rt.update(|s, _| s.bots[0]["connectors"] = json!(["github", CUSTOM]));
    rt.frame(0.0);
    assert_eq!(
        choose_connector(&mut rt, CUSTOM),
        Some(vec!["github".into()])
    );
}

#[test]
fn shared_bot_access_only_lists_its_own_workbench_connectors() {
    let mut s = state();
    s.boot["team"] = json!({"user":"owner","admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    s.bots[0]["connectors"] = json!(["notion"]);
    select_tab(&mut s, Tab::Access);
    let path = crate::model::team_connectors_for(&s.bots[0]).unwrap();
    assert!(
        s.actions
            .iter()
            .any(|action| matches!(action, Action::ReadPanel(read) if read == &path))
    );
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-connector-github").is_none());
    assert!(rt.find("bot-open-connections").is_none());
    rt.update(|s, _| {
        s.actions.clear();
        s.panel_cache.insert(
            path,
            json!({"connectors":[
                {"id":"notion","name":"Notion","status":"connected"}
            ]}),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("bot-connector-github").is_none());

    let mut workbench_reply = rt.state.bots[0].clone();
    workbench_reply.as_object_mut().unwrap().remove("team");
    for (option, expected) in [("option2", Access::Full), ("option0", Access::ReadOnly)] {
        tap(&mut rt, "bot-access-trigger");
        tap(&mut rt, option);
        if expected == Access::Full {
            tap(&mut rt, "bot-confirm-accept");
        }
        assert!(rt.state.actions.iter().filter_map(operation).any(
            |action| matches!(action, BotAction::SetAccess { bot, access, .. }
                    if bot == "bot" && *access == expected)
        ));

        // The workbench replies before the team entry sends another Bot list.
        workbench_reply["access"] = json!(expected.as_str());
        rt.update(|s, _| {
            s.actions.clear();
            apply_result(
                s,
                &BotResult {
                    resource: Resource::Bot("bot".into()),
                    value: workbench_reply.clone(),
                    effect: Effect::Updated,
                    readback: None,
                    refresh_workbench: true,
                },
            );
        });
        rt.frame(0.0);
        assert!(rt.find("bot-connector-github").is_none());
        assert!(rt.find("bot-open-connections").is_none());
        assert!(rt.find("bot-connector-notion").is_some());
        assert_eq!(rt.state.bots[0]["access"], expected.as_str());
    }
    assert_eq!(choose_connector(&mut rt, "notion"), Some(vec![]));
}

#[test]
fn ordinary_access_controls_preserve_disconnected_apps_and_offer_antigravity_caps() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["connectors"] = json!(["github"]);
    s.bots[0]["provider"] = json!("antigravity");
    s.bots[0]["daily_tokens"] = json!(1000000);
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    // Antigravity counts its tokens now, so it gets every cap.
    tap(&mut rt, "bot-cap-trigger");
    assert!(rt.find("option2").is_some());
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "option0");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(action, BotAction::SetDailyTokens { tokens: None, .. }))
    );
    rt.state.actions.clear();
    tap(&mut rt, "bot-connector-gmail");
    let apps = rt
        .state
        .actions
        .iter()
        .filter_map(operation)
        .find_map(|action| match action {
            BotAction::SetConnectors { connectors, .. } => connectors.as_ref(),
            _ => None,
        });
    assert_eq!(apps, Some(&vec!["github".to_owned(), "gmail".to_owned()]));
    let apps = apps.unwrap().clone();
    rt.update(|s, _| {
        s.bots[0]["connectors"] = json!(apps);
        s.boot["connectors"][2]["status"] = json!("connected");
        s.actions.clear();
    });
    rt.frame(0.0);
    assert!(rt.find("bot-connector-notion").is_some());
    assert_eq!(
        choose_connector(&mut rt, "notion"),
        Some(vec!["github".into(), "gmail".into(), "notion".into()]),
        "an explicit list never includes future connections"
    );
}
#[test]
fn company_closed_connectors_do_not_turn_an_explicit_selection_into_all() {
    let mut s = connector_selection_state(json!(["github"]));
    s.boot["connectors"][1]["policy"] = json!("closed");
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-connector-gmail").is_none());

    let next = choose_connector(&mut rt, "slack");
    assert_eq!(next, Some(vec!["github".into(), "slack".into()]));
    rt.update(|s, _| {
        s.bots[0]["connectors"] = json!(next);
        s.actions.clear();
        s.boot["connectors"][1]["policy"] = Value::Null;
    });
    rt.frame(0.0);
    assert!(rt.find("bot-connector-gmail").is_some());
    assert!(rt.state.actions.is_empty());
    assert_eq!(
        choose_connector(&mut rt, "gmail"),
        Some(vec!["github".into(), "slack".into(), "gmail".into()])
    );
}

#[test]
fn company_closed_connectors_remain_selected_when_a_visible_one_is_disabled() {
    let mut s = connector_selection_state(Value::Null);
    s.boot["connectors"][1]["policy"] = json!("closed");
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    let next = choose_connector(&mut rt, "github");
    assert_eq!(
        next,
        Some(vec!["gmail".into(), "notion".into(), "slack".into()])
    );
    rt.update(|s, _| {
        s.bots[0]["connectors"] = json!(next);
        s.actions.clear();
        s.boot["connectors"][1]["policy"] = Value::Null;
    });
    rt.frame(0.0);
    assert!(rt.find("bot-connector-gmail").is_some());
    assert!(rt.state.actions.is_empty());
    assert_eq!(
        choose_connector(&mut rt, "gmail"),
        Some(vec!["notion".into(), "slack".into()])
    );
}

#[test]
fn company_connector_visibility_changes_leave_bot_choices_untouched() {
    for chosen in [Value::Null, json!(["github", "gmail", "notion", "old-app"])] {
        let mut rt = Runtime::new(
            connector_selection_state(chosen.clone()),
            view,
            (820.0, 2400.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        for policy in [json!("closed"), Value::Null] {
            rt.update(|s, _| s.boot["connectors"][1]["policy"] = policy);
            rt.frame(0.0);
            assert_eq!(rt.state.bots[0]["connectors"], chosen);
            assert!(rt.state.actions.is_empty());
        }
    }

    let mut s = connector_selection_state(json!(["github", "gmail", "notion", "old-app"]));
    s.boot["connectors"][1]["policy"] = json!("closed");
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    assert_eq!(
        choose_connector(&mut rt, "github"),
        Some(vec!["gmail".into(), "notion".into(), "old-app".into()])
    );
}

#[test]
fn company_closed_mail_preserves_grants_until_reopened() {
    for on in [false, true] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        s.boot["team"] = json!({"company":"gen12345678","user":"tanaka","mail_allowed":false});
        let path = Resource::Mailboxes("bot".into()).path();
        let grants = json!([{"island":"mailbox","address":"me@example.test","on":on}]);
        s.panel_cache.insert(path.clone(), grants.clone());
        let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
        tap(&mut rt, "bot-mailbox-mailbox");
        assert!(rt.state.actions.is_empty());
        assert_eq!(rt.state.panel_cache[&path], grants);

        rt.update(|s, _| s.boot["team"]["mail_allowed"] = json!(true));
        tap(&mut rt, "bot-mailbox-mailbox");
        assert!(rt.state.actions.iter().filter_map(operation).any(|action| {
            matches!(action, BotAction::SetMailbox { bot, island, on: next }
                if bot == "bot" && island == "mailbox" && *next == !on)
        }));
    }
}

#[test]
fn personal_and_older_team_servers_keep_mail_grant_controls() {
    for team in [
        Value::Null,
        json!({"company":"gen12345678","user":"tanaka"}),
    ] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        s.boot["team"] = team;
        s.panel_cache.insert(
            Resource::Mailboxes("bot".into()).path(),
            json!([{"island":"mailbox","address":"me@example.test","on":false}]),
        );
        let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
        tap(&mut rt, "bot-mailbox-mailbox");
        assert!(rt.state.actions.iter().filter_map(operation).any(|action| {
            matches!(action, BotAction::SetMailbox { bot, island, on: true }
                if bot == "bot" && island == "mailbox")
        }));
    }
}

fn connector_selection_state(chosen: Value) -> State {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.boot["team"] = json!({"company":"gen12345678","user":"tanaka"});
    s.boot["connectors"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"slack","name":"Slack","status":"connected"}));
    s.bots[0]["connectors"] = chosen;
    s
}

fn choose_connector(rt: &mut Runtime<State>, id: &str) -> Option<Vec<String>> {
    rt.state.actions.clear();
    tap(rt, &format!("bot-connector-{id}"));
    rt.state
        .actions
        .iter()
        .filter_map(operation)
        .find_map(|action| match action {
            BotAction::SetConnectors { bot, connectors } if bot == "bot" => {
                Some(connectors.clone())
            }
            _ => None,
        })
        .expect("clicking a connector must request a Bot selection update")
}

#[test]
fn a_standing_tool_yes_is_listed_by_app_and_revoked_one_at_a_time() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    let command = "Bash(inspect fixture files in the workspace\nreport the first result\nreport the second result)";
    s.bots[0]["tool_grants"] = json!([
        {"connector":"notion","tool":"patch_page"},
        {"connector":"custom-0123456789ab","tool":"place_order"},
        {"connector":"permission","tool":command},
    ]);
    let mut rt = Runtime::new(s, view, (340.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let shown = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.text)
    };
    assert!(rt.find("bot-tool-grants").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("patch_page"))
    );
    // The app's name comes from the catalog; one that is not there falls back to its id.
    assert_eq!(shown(&rt, "bot-tool-app-0").as_deref(), Some("Notion"));
    assert_eq!(
        shown(&rt, "bot-tool-app-1").as_deref(),
        Some("custom-0123456789ab")
    );
    let height = |rt: &Runtime<State>, label: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.text.as_deref() == Some(label))
            .unwrap()
            .rect[3]
    };
    assert!(height(&rt, command) <= height(&rt, "patch_page") + 1.0);
    tap(&mut rt, "bot-tool-toggle-2");
    let body = rt.presented("bot-tool-content-2").unwrap().0;
    let row = rt.presented("bot-tool-toggle-2").unwrap().0;
    assert!(body[2] > row[2] && body[3] > height(&rt, "patch_page"));
    tap(&mut rt, "bot-tool-toggle-2");
    assert!(rt.find("bot-tool-content-2").is_none());
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "bot-tool-revoke-1");
    assert!(rt.state.actions.iter().filter_map(operation).any(
        |action| matches!(action, BotAction::RevokeToolGrant { bot, connector, tool }
                if bot == "bot" && connector == "custom-0123456789ab" && tool == "place_order")
    ));
}
#[test]
fn computer_permission_and_handover_requests_require_explicit_buttons() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["computer_use"] = json!(true);
    s.panel_cache.insert("/computers".into(),json!({"computers":[{"id":"mac","name":"This Mac","os":"macos","installed":true,"online":true,"control":"bot","permissions":{"accessibility":false,"screen_recording":false}},{"id":"mac-2","name":"iMac","os":"macos","installed":true,"online":true,"control":"bot","owner_only":false,"permissions":{"accessibility":true,"screen_recording":false}},{"id":"mac-3","name":"STUDY-PC","os":"windows","installed":true,"online":true,"screen":true,"control":"bot","owner_only":false},{"id":"mac-4","name":"nas","os":"linux","installed":true,"online":true,"terminal":true,"control":"bot","owner_only":true}]}));
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.state.actions.is_empty());
    // A Linux computer is the owner's shell; no bot is handed it here. Other Macs and PCs are.
    assert!(rt.find("bot-computer-control-mac-4").is_none());
    assert!(rt.find("bot-computer-permissions-mac-3").is_none());
    tap(&mut rt, "bot-computer-control-mac-3");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::SetComputerControl{computer,held:true,..} if computer=="mac-3")));
    rt.state.actions.clear();
    tap(&mut rt, "bot-computer-control-mac-2");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::SetComputerControl{computer,held:true,..} if computer=="mac-2")));
    rt.state.actions.clear();
    // Its prompts open on that Mac, not this one.
    tap(&mut rt, "bot-computer-permissions-mac-2");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::RequestComputerPermissions{computer,..} if computer=="mac-2")));
    rt.state.actions.clear();
    tap(&mut rt, "bot-computer-permissions-mac");
    assert!(
        rt.state.actions.iter().filter_map(operation).any(
            |action| matches!(action,BotAction::RequestComputerPermissions{bot,computer} if bot=="bot" && computer=="mac")
        )
    );
    rt.state.actions.clear();
    tap(&mut rt, "bot-computer-control-mac");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|matches!(action,BotAction::SetComputerControl{computer,held:true,..} if computer=="mac")));
}
#[test]
fn routine_automatic_pause_requires_resume_and_delete_requires_confirm() {
    use crate::model::RoutineChange;
    fn unscoped(action: &Action) -> &Action {
        match action {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        }
    }
    let mut s = state();
    s.bot_details.tab = Some(Tab::Routines);
    s.panel_cache.insert("/bots/bot/routines".into(),json!({"routines":[{"id":"daily","bot_id":"bot","name":"Daily","schedule":"0 9 * * *","enabled":false,"quiet":false,"failure_count":3,"last_error":"fixture"}]}));
    let mut rt = Runtime::new(s, view, (820.0, 1800.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-routine-more-daily-trigger");
    tap(&mut rt, "bot-routine-run-daily");
    assert!(rt.state.actions.is_empty());
    rt.state.edits.remove(crate::view::SELECT_OPEN);
    rt.frame(0.0);
    // Paused, its switch reads as off; turning it on starts it again.
    tap(&mut rt, "bot-routine-enabled-daily");
    assert!(rt.state.actions.iter().map(unscoped).any(|action| matches!(
        action,
        Action::Routine {
            bot_id,
            change: RoutineChange::Update { id, body }
        } if bot_id == "bot" && id == "daily" && body["enabled"] == true
    )));
    rt.state.actions.clear();
    tap(&mut rt, "bot-routine-quiet-daily");
    assert!(rt.state.actions.iter().map(unscoped).any(|action| matches!(
        action,
        Action::Routine {
            bot_id,
            change: RoutineChange::Update { id, body }
        } if bot_id == "bot" && id == "daily" && body["quiet"] == true
    )));
    rt.state.actions.clear();
    tap(&mut rt, "bot-routine-runs-daily");
    assert!(rt.state.actions.iter().map(unscoped).any(|action| matches!(
        action,
        Action::ReadPanel(path) if path == "/routines/daily/runs"
    )));
    rt.state.actions.clear();
    tap(&mut rt, "bot-routine-more-daily-trigger");
    tap(&mut rt, "bot-routine-delete-daily");
    assert!(rt.state.actions.is_empty());
    assert!(matches!(
        &rt.state.bot_details.confirm,
        Some(Confirmation::DeleteRoutine(id, name)) if id == "daily" && name == "Daily"
    ));
    tap(&mut rt, "bot-confirm-accept");
    assert!(rt.state.actions.iter().map(unscoped).any(|action| matches!(
        action,
        Action::Routine {
            bot_id,
            change: RoutineChange::Delete(id)
        } if bot_id == "bot" && id == "daily"
    )));
}
#[test]
fn process_stop_is_a_scoped_server_request_and_failed_signal_does_not_claim_exit() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.panel_cache.insert(
        "/bots/bot/processes".into(),
        json!([{"pid":31234,"command":"synthetic fixture command"}]),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2200.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-process-stop-31234");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(action,BotAction::StopProcess{bot,pid:31234} if bot=="bot"))
    );
    rt.state.actions.clear();
    apply_error(
        &mut rt.state,
        &BotAction::StopProcess {
            bot: "bot".into(),
            pid: 31234,
        },
        &BotError {
            message: "fixture signal rejected".into(),
            mutation_attempted: true,
            readback: Some(Ok(json!([{"pid":31234,"command":"still running"}]))),
        },
    );
    rt.frame(0.0);
    assert!(rt.find("bot-process-stop-31234").is_some());
    assert!(
        rt.state
            .bot_details
            .errors
            .contains_key("/bots/bot/processes")
    );
}
#[test]
fn fixtures_never_poll_http_and_session_reset_releases_reads() {
    let mut s = state();
    s.bot_details.reading.insert("/bots/bot/routines".into());
    let mut tx = Tx::default();
    assert!(!poll(&mut s, &mut tx));
    assert!(s.actions.is_empty());
    session_reset(&mut s);
    assert!(s.bot_details.reading.is_empty());
}

#[test]
fn bot_library_reads_only_the_open_bot_and_downloads_the_selected_workspace_file() {
    let mut s = state();
    s.bots[0]["project"] = json!("/workspace");
    s.panel_cache.insert(
        Resource::LibraryFiles("bot".into()).path(),
        json!({"attachments":[
            {"id":"sent","filename":"报告.txt","status":"sent","bot_id":"bot","size_bytes":12},
            {"id":"draft","filename":"草稿.txt","status":"draft","bot_id":"bot"},
            {"id":"other","filename":"外部.txt","status":"sent","bot_id":"other"}
        ]}),
    );
    let mut rt = Runtime::new(s, view, (900.0, 660.0), Env::new(false, 1.0));
    page(&mut rt, Tab::Library);
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|a| matches!(a, BotAction::ReadLibraryFiles { bot } if bot == "bot"))
    );
    assert!(
        !rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|a| matches!(a, BotAction::ReadLibraryFolder { .. }))
    );
    assert!(rt.find("bot-library-sent-sent").is_some());
    assert!(rt.find("bot-library-sent-draft").is_none());
    assert!(rt.find("bot-library-sent-other").is_none());
    tap(&mut rt, "bot-library-sent-sent");
    assert_eq!(rt.state.panel.as_deref(), Some("content"));
    super::super::content::close(&mut rt.state);
    assert_eq!(rt.state.panel.as_deref(), Some("bot-settings"));
    tap(&mut rt, "bot-library-toggle");
    assert!(rt.state.actions.iter().filter_map(operation).any(
        |a| matches!(a, BotAction::ReadLibraryFolder { bot, path } if bot == "bot" && path.is_empty())
    ));
    rt.state.panel_cache.insert(
        Resource::LibraryFolder {
            bot: "bot".into(),
            path: "".into(),
        }
        .path(),
        json!({"entries":[
            {"name":"工作文档","path":"工作文档","directory":true},
            {"name":"AGENTS.md","path":"AGENTS.md","directory":false},
            {"name":"穿越.txt","path":"../穿越.txt","directory":false}
        ]}),
    );
    tap(&mut rt, "bot-library-folder-工作文档");
    assert!(rt.state.actions.iter().filter_map(operation).any(
        |a| matches!(a, BotAction::ReadLibraryFolder { bot, path } if bot == "bot" && path == "工作文档")
    ));
    rt.state.panel_cache.insert(
        Resource::LibraryFolder {
            bot: "bot".into(),
            path: "工作文档".into(),
        }
        .path(),
        json!({"entries":[
            {"name":"A ? #.txt","path":"工作文档/A ? #.txt","directory":false,"size_bytes":12},
            {"name":"A ? #.bin","path":"工作文档/A ? #.bin","directory":false,"size_bytes":12}
        ]}),
    );
    // A file a press can show opens its preview; the rest only download.
    tap(&mut rt, "bot-library-file-工作文档/A ? #.txt");
    assert!(matches!(
        rt.state.content.as_ref(),
        Some(crate::content_host::Request::WorkspaceFile { bot, path, .. })
            if bot == "bot" && path == "工作文档/A ? #.txt"
    ));
    super::super::content::close(&mut rt.state);
    assert_eq!(rt.state.panel.as_deref(), Some("bot-settings"));
    tap(&mut rt, "bot-library-file-工作文档/A ? #.bin-download");
    assert!(rt.state.actions.iter().any(|action| matches!(
        action, Action::Download(crate::model::DownloadTarget::Workspace { bot, path, name })
            if bot == "bot" && path == "工作文档/A ? #.bin" && name == "A ? #.bin"
    )));
}

#[test]
fn text_buttons_hug_their_caption_on_every_page() {
    // A button dropped straight into a column used to stretch to the panel's width.
    let mut s = state();
    s.developer = true;
    let mut rt = Runtime::new(s, view, (1180.0, 900.0), Env::new(false, 1.0));
    rt.settle_all();
    rt.frame(0.0);
    for tab in [
        Tab::Profile,
        Tab::Access,
        Tab::Channels,
        Tab::Memory,
        Tab::Library,
        Tab::Routines,
    ] {
        page(&mut rt, tab);
        for e in rt.elements() {
            let key = e.key.unwrap_or_default();
            // A row that opens is pressed anywhere along it.
            let row = (key.starts_with("bot-note-") && key.ends_with("-open"))
                || key == "bot-github-repos";
            if e.role == "button" && !row {
                assert!(e.rect[2] < 200.0, "{tab:?}: {key} is {} wide", e.rect[2]);
            }
        }
    }
}
#[test]
fn personality_shows_the_personas_choice_and_sends_a_new_one() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Memory);
    // A server that doesn't say, or a bought Bot's: no row.
    let mut rt = Runtime::new(s, view, (820.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-personality-trigger").is_none());
    let mut s = state();
    s.bot_details.tab = Some(Tab::Memory);
    s.bots[0]["personality"] = json!("brief");
    let mut rt = Runtime::new(s, view, (820.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.contains(&tr("干练简洁")), "{texts:?}");
    tap(&mut rt, "bot-personality-trigger");
    tap(&mut rt, "option0");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(
                action,
                BotAction::SetPersonality { bot, personality: None } if bot == "bot"
            ))
    );
}

#[test]
fn personal_developer_mode_unlocks_preview_settings_on_personal_route() {
    let mut s = state();
    s.developer = true;
    s.bot_details.tab = Some(Tab::Access);
    s.bot_details.repos_open = true;
    s.panel_cache.insert(
        "/connectors?bot=bot".into(),
        json!([{"id":"github","name":"GitHub","status":"connected","allowed":true}]),
    );
    s.panel_cache.insert(
        "/project-updates/repositories".into(),
        json!([{"name":"me/web"}]),
    );
    let mut rt = Runtime::new(s, view, (820.0, 1600.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("preview-config-me/web").is_some());
    tap(&mut rt, "preview-config-me/web");
    assert!(rt.state.actions.iter().any(|action| matches!(
        action,
        Action::ReadPanel(asked) if asked == "/developer/preview-provider?repo=me%2Fweb"
    )));

    rt.update(|s, _| s.developer = false);
    rt.frame(0.0);
    assert!(rt.find("preview-config-me/web").is_none());
}

#[test]
fn bot_routines_formats_company_watch_offers_ai_fix_and_jumps_to_thread() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Routines);
    s.panel_cache.insert(
        "/bots/bot/routines".into(),
        json!({
            "routines": [
                {
                    "id": "watch-co",
                    "bot_id": "bot",
                    "name": "合同检查",
                    "schedule": "",
                    "watch": "files/legal/contracts",
                    "prompt": "核对合同条款",
                    "enabled": true,
                    "quiet": false,
                    "failure_count": 1,
                    "last_error": "disk timeout"
                }
            ]
        }),
    );
    s.panel_cache.insert(
        "/routines/watch-co/runs".into(),
        json!({
            "runs": [
                {
                    "status": "completed",
                    "at": 1789000000,
                    "reply": "已完成合同核对",
                    "task_id": "task-1",
                    "thread": "thread-legal"
                }
            ]
        }),
    );
    let mut rt = Runtime::new(s, view, (820.0, 1800.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts
            .iter()
            .any(|text| text.contains("公司空间/legal/contracts")),
        "{texts:?}"
    );
    assert!(rt.find("bot-routines-new").is_some());
    assert!(rt.find("bot-routines-all").is_some());
    assert!(rt.find("bot-routine-ai-fix-watch-co").is_some());

    // Expand run history and jump to thread
    tap(&mut rt, "bot-routine-runs-watch-co");
    assert!(rt.find("bot-routine-run-jump-watch-co-0").is_some());
    tap(&mut rt, "bot-routine-run-jump-watch-co-0");
    assert_eq!(rt.state.panel, None);
    assert_eq!(rt.state.selected.as_deref(), Some("bot"));
    assert_eq!(rt.state.thread.as_deref(), Some("thread-legal"));

    open(&mut rt.state, "bot", 820.0);
    select_tab(&mut rt.state, Tab::Routines);
    rt.state.composer = TextEdit::new("unfinished");
    rt.frame(0.0);
    tap(&mut rt, "bot-routine-ai-fix-watch-co");
    assert_eq!(rt.state.panel.as_deref(), Some("bot-settings"));
    assert_eq!(rt.state.thread.as_deref(), Some("thread-legal"));
    assert_eq!(rt.state.composer.text, "unfinished");
    assert!(rt.state.actions.iter().any(|a| matches!(a,
        Action::Send{bot, thread:None, sent, snapshot, ..} if bot == "bot" && sent.contains("合同检查") &&
        !sent.contains("disk timeout") && !sent.contains("unfinished") && snapshot.references.reply.as_ref().is_some_and(|r|
            r.text.contains("watch-co") && r.text.contains("disk timeout") && r.text.contains("核对合同条款"))
    )));

    rt.state.panel = Some("bot-settings".into());
    rt.frame(0.0);
    tap(&mut rt, "bot-routines-new");
    assert_eq!(
        rt.state.panel.as_deref(),
        Some(crate::view::panels::routines::PAGE)
    );
    let form = rt.state.routines.form.as_ref().expect("builder form open");
    assert_eq!(form.bot_id, "bot");
    assert!(form.bot_locked);
}

#[test]
fn a_failed_routine_message_is_not_squeezed_by_its_buttons() {
    // 300pt is the chat side panel, where the squeezed message showed up.
    for width in [820.0, 300.0] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Routines);
        s.panel_cache.insert(
            "/bots/bot/routines".into(),
            json!({
                "routines": [{
                    "id": "weekly",
                    "bot_id": "bot",
                    "name": "周报",
                    "schedule": "0 18 * * 5",
                    "prompt": "写周报",
                    "enabled": false,
                    "failure_count": 3,
                    "last_error": "连接超时"
                }]
            }),
        );
        let mut rt = Runtime::new(s, view, (width, 1800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let rect = |text: &str| {
            rt.elements()
                .into_iter()
                .find(|element| element.text.as_deref() == Some(text))
                .unwrap_or_else(|| panic!("missing {text}"))
                .rect
        };
        // What went wrong follows on the same line.
        let warning = rect("连续失败 3 次，已自动暂停\u{2003}连接超时");
        let [_, retry_top, ..] = rt.presented("bot-routine-retry-weekly").unwrap().0;
        let [_, _, card_width, _] = rt.presented("bot-routine-weekly").unwrap().0;
        // Beside its buttons where there is room for both, over them where there is not.
        if width > 400.0 {
            assert!(warning[2] > card_width * 0.5, "{warning:?} in {card_width}");
            assert!(
                retry_top < warning[1] + warning[3],
                "{retry_top} {warning:?}"
            );
        } else {
            assert!(warning[2] > card_width * 0.8, "{warning:?} in {card_width}");
            assert!(
                retry_top >= warning[1] + warning[3],
                "{retry_top} {warning:?}"
            );
        }
    }
}

#[test]
fn bot_access_shows_thread_grants_and_revokes_via_revoke_tool_grant() {
    let mut s = state();
    s.selected = Some("bot".into());
    s.bot_details.tab = Some(Tab::Access);
    s.threads = vec![json!({"id": "t-1", "title": "发布检查"})];
    s.bots[0]["thread_grants"] = json!([
        {"connector": "permission@t-1", "thread": "t-1", "tool": "Bash(cargo test)"},
        {"connector": "permission@abcdef123456", "thread": "abcdef123456", "tool": "Write(src/**)"}
    ]);
    let mut rt = Runtime::new(s, view, (820.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);

    assert!(rt.find("bot-thread-grants").is_some());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "仅单次对话允许"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Bash(cargo test)"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "发布检查"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "对话 abcdef12"), "{texts:?}");

    // Expanding shows full rule copy.
    tap(&mut rt, "bot-thread-grant-toggle-0");
    assert!(rt.find("bot-thread-grant-content-0").is_some());

    // Revoking dispatches the exact RevokeToolGrant action with connector + tool.
    tap(&mut rt, "bot-thread-grant-revoke-0");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(
                action,
                BotAction::RevokeToolGrant { bot, connector, tool }
                    if bot == "bot"
                        && connector == "permission@t-1"
                        && tool == "Bash(cargo test)"
            )),
        "expected RevokeToolGrant for thread grant"
    );
}

mod team_connector_properties {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    fn connector_id_strategy() -> impl Strategy<Value = String> {
        prop_oneof![
            Just("github".to_owned()),
            Just("gmail".to_owned()),
            Just("notion".to_owned()),
            Just("linear".to_owned()),
            Just("slack".to_owned()),
            "[a-z]{3,10}".prop_map(|s| format!("app-{s}")),
        ]
    }

    fn connector_json(id: &str) -> Value {
        json!({
            "id": id,
            "name": id.to_uppercase(),
            "status": "connected"
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn team_bot_never_displays_or_retains_personal_connectors_in_details(
            personal_ids in prop::collection::btree_set(connector_id_strategy(), 1..=5),
            team_ids in prop::collection::btree_set(connector_id_strategy(), 0..=4),
            access in prop_oneof![Just("read_only"), Just("workspace"), Just("full")],
        ) {
            let personal_only: BTreeSet<String> = personal_ids.difference(&team_ids).cloned().collect();
            let personal_list: Vec<Value> = personal_ids.iter().map(|id| connector_json(id)).collect();
            let team_list: Vec<Value> = team_ids.iter().map(|id| connector_json(id)).collect();

            let mut s = state();
            s.bot_details.tab = Some(Tab::Access);
            s.bots[0]["team"] = json!({"role": "admin"});
            s.boot["connectors"] = json!(personal_list.clone());
            s.panel_cache.insert("/connectors".into(), json!({"connectors": personal_list}));
            let team_path = crate::model::team_connectors_for(&s.bots[0]).expect("team connectors path");
            s.panel_cache.insert(team_path, json!({"connectors": team_list}));

            // Simulate a workbench BotResult that omits `team` metadata.
            let mut reply = s.bots[0].clone();
            reply.as_object_mut().unwrap().remove("team");
            reply["access"] = json!(access);
            apply_result(
                &mut s,
                &BotResult {
                    resource: Resource::Bot("bot".into()),
                    value: reply,
                    effect: Effect::Updated,
                    readback: None,
                    refresh_workbench: true,
                },
            );

            // `team` metadata must survive workbench replies.
            prop_assert!(s.bots[0]["team"].is_object());
            prop_assert_eq!(s.bots[0]["access"].as_str(), Some(access));

            // Render Bot Details Access and assert NO personal-only connector appears.
            let mut rt = Runtime::new(s, view, (820.0, 1200.0), Env::new(false, 1.0));
            rt.frame(0.0);
            prop_assert!(rt.find("bot-open-connections").is_none());
            for pid in &personal_only {
                prop_assert!(
                    rt.find(&format!("bot-connector-{pid}")).is_none(),
                    "team Bot exposed personal-only connector {pid}"
                );
            }
            for tid in &team_ids {
                prop_assert!(
                    rt.find(&format!("bot-connector-{tid}")).is_some(),
                    "team Bot missing its own team connector {tid}"
                );
            }
        }
    }
}

#[test]
fn bot_backups_offer_mixed_cli_and_vendor_candidates_excluding_primary_and_errored() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    // Bot runs on Anthropic API vendor; Codex CLI, Claude CLI, Ollama (no key), and OpenRouter are eligible,
    // while Anthropic (primary vendor) and offline LM Studio (errored) must be excluded.
    s.bots[0]["provider"] = json!("claude");
    s.bots[0]["vendor"] = json!("anthropic");
    s.bots[0]["backups"] = json!([]);
    s.panel_cache.insert(
        "/providers".into(),
        json!({
            "providers": [],
            "vendors": [
                {"id": "anthropic", "name": "Anthropic", "engine": "claude", "has_key": true, "models": [{"id": "claude-sonnet"}]},
                {"id": "ollama", "name": "Ollama", "engine": "codex", "key_optional": true, "has_key": false, "models": [{"id": "llama3.2"}]},
                {"id": "openrouter", "name": "OpenRouter", "engine": "codex", "has_key": true, "models": [{"id": "gpt-5"}]},
                {"id": "lmstudio", "name": "LM Studio", "engine": "codex", "key_optional": true, "has_key": false, "error": "连不上本地模型服务，请先启动 Ollama 或 LM Studio", "models": []}
            ]
        }),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-backup-0-trigger").is_some());
    let hint = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("bot-backup-hint"))
            .and_then(|element| element.text)
    };
    assert!(hint(&rt).is_none());

    tap(&mut rt, "bot-backup-0-trigger");
    let option_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        option_texts.iter().any(|t| t.contains("Ollama")),
        "missing Ollama option: {option_texts:?}"
    );
    assert!(
        option_texts.iter().any(|t| t.contains("OpenRouter")),
        "missing OpenRouter option: {option_texts:?}"
    );
    assert!(
        option_texts.iter().any(|t| t.contains("Claude Code")),
        "CLI subscription must remain selectable when primary is an API vendor: {option_texts:?}"
    );
    assert!(
        !option_texts.iter().any(|t| t.contains("Anthropic")),
        "primary vendor must be excluded: {option_texts:?}"
    );
    assert!(
        !option_texts.iter().any(|t| t.contains("LM Studio")),
        "errored vendor must be excluded: {option_texts:?}"
    );

    tap(&mut rt, "option6");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(
                action,
                BotAction::SetBackups { bot, backups } if bot == "bot" && backups == &vec!["vendor:ollama".to_owned()]
            ))
    );

    // After saving ["vendor:ollama"], slot 1 opens and lets user append a CLI backup ("claude").
    rt.update(|s, _| {
        s.actions.clear();
        s.bots[0]["backups"] = json!(["vendor:ollama"]);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-backup-hint").is_none());
    tap(&mut rt, "bot-backup-1-trigger");
    tap(&mut rt, "option2");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(
                action,
                BotAction::SetBackups { bot, backups }
                    if bot == "bot" && backups == &vec!["vendor:ollama".to_owned(), "claude".to_owned()]
            ))
    );
}

#[test]
fn bot_backups_gate_vendors_on_work_computer_and_disable_on_company_policy() {
    // 1. Work-computer bot offers CLI backups, but omits `vendor:<id>` from remote catalogue.
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["provider"] = json!("codex");
    s.bots[0]["computer"] = json!("mac-2");
    s.bots[0]["backups"] = json!([]);
    s.panel_cache.insert(
        "/providers?computer=mac-2".into(),
        json!({
            "providers": [],
            "vendors": [
                {"id": "openrouter", "name": "OpenRouter", "engine": "codex", "has_key": true, "models": [{"id": "gpt-5"}]}
            ]
        }),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-backup-0-trigger").is_some());
    tap(&mut rt, "bot-backup-0-trigger");
    let option_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        option_texts.iter().any(|t| t.contains("Claude Code")),
        "work-computer bot should still offer CLI backups: {option_texts:?}"
    );
    assert!(
        !option_texts.iter().any(|t| t.contains("OpenRouter")),
        "work-computer bot must not offer vendor backups: {option_texts:?}"
    );

    // 2. Personal bot on primary under company policy disables backups altogether.
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["provider"] = json!("codex");
    s.bots[0]["backups"] = json!([]);
    s.panel_cache.insert(
        "/providers".into(),
        json!({
            "company": true,
            "providers": [],
            "vendors": [
                {"id": "openrouter", "name": "OpenRouter", "engine": "codex", "has_key": true, "models": [{"id": "gpt-5"}]}
            ]
        }),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-backup-0-trigger").is_none());
    assert!(rt.find("bot-backup-hint").is_none());
    tap(&mut rt, "bot-cap-trigger");
    tap(&mut rt, "option0");
    assert!(rt.state.actions.is_empty());
    tap(&mut rt, "bot-cap-trigger");
    tap(&mut rt, "option1");
    assert!(rt.state.actions.iter().filter_map(operation).any(|action|
        matches!(action, BotAction::SetDailyTokens { bot, tokens: Some(_) } if bot == "bot")));
}

#[test]
fn bot_backups_cap_at_eight_slots_and_tighten_candidate_usability() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["provider"] = json!("claude");
    s.bots[0]["vendor"] = json!("anthropic");
    // 5 CLIs + 5 usable vendors = 10 eligible candidates, plus 3 unusable vendors that must be excluded.
    let mut vendors = vec![
        json!({"id": "nokey", "name": "NoKey Cached", "engine": "codex", "has_key": false, "models": [{"id": "m1"}]}),
        json!({"id": "ollama", "name": "Ollama", "engine": "codex", "key_optional": true, "has_key": false, "models": []}),
        json!({"id": "hiddenonly", "name": "Hidden Only", "engine": "codex", "has_key": true, "models": [{"id": "m1"}], "hidden": ["m1"]}),
    ];
    for i in 0..5 {
        vendors.push(json!({
            "id": format!("v{i}"),
            "name": format!("Vendor {i}"),
            "engine": "codex",
            "has_key": true,
            "models": [{"id": format!("m{i}")}]
        }));
    }
    s.panel_cache.insert(
        "/providers".into(),
        json!({
            "providers": [],
            "vendors": vendors
        }),
    );
    s.bots[0]["backups"] = json!([]);
    let mut rt = Runtime::new(s, view, (820.0, 2600.0), Env::new(false, 1.0));
    rt.frame(0.0);
    tap(&mut rt, "bot-backup-0-trigger");
    let option_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(!option_texts.iter().any(|t| t.contains("NoKey Cached")));
    assert!(!option_texts.iter().any(|t| t.contains("Ollama")));
    assert!(!option_texts.iter().any(|t| t.contains("Hidden Only")));
    assert!(option_texts.iter().any(|t| t.contains("Vendor 0")));

    // With 8 configured backups and more eligible candidates remaining, slot 8 must never render.
    rt.update(|s, _| {
        s.edits.clear();
        s.bots[0]["backups"] = json!([
            "codex",
            "claude",
            "cursor",
            "antigravity",
            "opencode",
            "vendor:v0",
            "vendor:v1",
            "vendor:v2"
        ]);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-backup-7-trigger").is_some());
    assert!(rt.find("bot-backup-8-trigger").is_none());
}

#[test]
fn bot_backups_preserve_offline_local_vendor_in_slot_zero_when_editing_slot_one() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["provider"] = json!("claude");
    s.bots[0]["vendor"] = json!("anthropic");
    s.bots[0]["backups"] = json!(["vendor:ollama"]);
    // Ollama daemon is currently stopped (error set, 0 models), while slot 0 holds `vendor:ollama`.
    s.panel_cache.insert(
        "/providers".into(),
        json!({
            "providers": [],
            "vendors": [
                {"id": "anthropic", "name": "Anthropic", "engine": "claude", "has_key": true, "models": [{"id": "claude-sonnet"}]},
                {"id": "ollama", "name": "Ollama", "engine": "codex", "key_optional": true, "has_key": false, "error": "连不上本地模型服务，请先启动 Ollama 或 LM Studio", "models": []}
            ]
        }),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-backup-0-trigger").is_some());
    assert!(rt.find("bot-backup-1-trigger").is_some());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts.iter().any(|t| t.contains("Ollama")),
        "slot 0 must retain offline Ollama display name: {texts:?}"
    );

    // Editing slot 1 appends `claude` while preserving slot 0's offline `vendor:ollama`.
    tap(&mut rt, "bot-backup-1-trigger");
    tap(&mut rt, "option2");
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|action| matches!(
                action,
                BotAction::SetBackups { bot, backups }
                    if bot == "bot"
                        && backups == &vec!["vendor:ollama".to_owned(), "claude".to_owned()]
            ))
    );
}

#[test]
fn access_overview_uses_effective_limits_and_only_visible_approval_modes() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["file_access_limit"] = json!("read_only");
    s.bots[0]["access"] = json!("full");
    s.bots[0]["approval_by_operation"] =
        json!({"files":"auto","connectors":"auto","ssh":"ask","github":"ask"});
    let mut rt = Runtime::new(s, view, (390.0, 780.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let labels = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
    };
    assert!(labels(&rt).contains(&tr("只读")));
    assert!(!labels(&rt).contains(&tr("完全")));
    assert!(labels(&rt).contains(&tr("自动")));
    assert!(labels(&rt).contains(&tr("权限上限")));
    assert!(rt.find("bot-sharing-trigger").is_none());
    assert!(rt.find("team-approval-files-trigger").is_some());
    assert!(rt.find("team-approval-github-trigger").is_none());
    assert!(rt.find("team-approval-ssh-trigger").is_none());
    rt.update(|s, _| s.developer = true);
    rt.frame(0.0);
    assert!(rt.find("team-approval-files-trigger").is_some());
    assert!(rt.find("team-approval-github-trigger").is_some());
    assert!(
        rt.find("team-approval-ssh-trigger").is_none(),
        "SSH approval applies only to Team Bots, never Personal Bots"
    );
    rt.update(|s, _| {
        s.developer = false;
        s.bots[0]["team"] = json!({"role": "admin"});
    });
    rt.frame(0.0);
    assert!(rt.find("team-approval-files-trigger").is_some());
    assert!(rt.find("team-approval-github-trigger").is_some());
    assert!(rt.find("team-approval-ssh-trigger").is_some());
}

#[test]
fn narrow_access_returns_to_the_same_row_and_only_retries_a_failed_read() {
    let mut s = state();
    s.bot_details.tab = None;
    let mut rt = Runtime::new(s, mobile_view, (320.0, 285.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let row = rt.presented("bot-tab-channels").unwrap().0;
    tap(&mut rt, "bot-tab-channels");
    assert!(rt.find("bot-channels-card").is_some(), "{row:?}");
    assert!(rt.find("telegram-read-again").is_none());
    rt.update(|s, _| {
        s.bot_details
            .errors
            .insert("/bots/bot/telegram".into(), "Offline".into());
    });
    rt.frame(0.0);
    assert!(rt.find("telegram-read-again").is_some());
    tap(&mut rt, "bot-details-back");
    assert_eq!(rt.presented("bot-tab-channels").unwrap().0, row);
}

#[test]
fn team_access_reads_nodes_once_on_entry_and_refreshes_after_the_interval() {
    let mut s = state();
    s.fixture = false;
    s.boot["team"] = json!({"admin":true,"user":"owner"});
    s.bots[0]["team"] = json!({"role":"admin"});
    let path = crate::model::computers_for(&s.bots[0]);
    let reads = |s: &State| {
        s.actions
            .iter()
            .filter(|a| matches!(a, Action::ReadPanel(p) if p == &path))
            .count()
    };
    select_tab(&mut s, Tab::Access);
    assert_eq!(reads(&s), 1);
    poll(&mut s, &mut Tx::default());
    assert_eq!(reads(&s), 1);
    s.actions.clear();
    s.bot_details.next_poll = Some(Instant::now());
    poll(&mut s, &mut Tx::default());
    assert_eq!(reads(&s), 1);
}

#[test]
fn closing_settings_stops_tab_reads_while_the_same_chat_stays_open() {
    for tab in [Tab::Channels, Tab::Access, Tab::Routines] {
        let mut s = state();
        s.fixture = false;
        s.selected = Some("bot".into());
        s.chat_side = true;
        s.chat_side_tab = crate::model::ChatSideTab::Overview;
        for visible in [true, false, true] {
            if visible {
                open(&mut s, "bot", 1180.0);
                select_tab(&mut s, tab);
            } else {
                super::super::panels::close(&mut s);
                assert!(s.chat_side && s.panel.is_none());
            }
            s.actions.clear();
            s.bot_details.reading.clear();
            s.bot_details.next_poll = None;
            poll(&mut s, &mut Tx::default());
            assert_eq!(!s.actions.is_empty(), visible, "{tab:?}");
        }
    }
}

#[test]
fn access_overview_does_not_poll_hidden_controls() {
    let mut s = state();
    s.fixture = false;
    s.bot_details.tab = Some(Tab::Access);
    s.actions.clear();
    let mut rt = Runtime::new(s, view, (820.0, 900.0), Env::new(false, 1.0));
    rt.update(|s, tx| {
        poll(s, tx);
    });
    let actions = rt
        .state
        .actions
        .iter()
        .filter_map(operation)
        .collect::<Vec<_>>();
    assert!(matches!(
        actions.as_slice(),
        [
            BotAction::ReadComputers { bot: c_bot },
            BotAction::ReadProcesses { bot: p_bot },
        ] if c_bot == "bot" && p_bot == "bot"
    ));
    rt.state.actions.clear();
    rt.update(|s, tx| {
        s.boot["team"] = json!({"user":"member","admin":false});
        s.bots[0]["members"] = json!(["other"]);
        s.bot_details.reading.clear();
        s.bot_details.next_poll = None;
        poll(s, tx);
    });
    assert!(rt.state.actions.is_empty());
    rt.update(|s, _| {
        s.boot["team"] = Value::Null;
        s.bots[0].as_object_mut().unwrap().remove("members");
    });
    rt.frame(0.0);
    tap(&mut rt, "bot-tab-channels");
    rt.update(|s, tx| {
        s.actions.clear();
        s.bot_details.reading.clear();
        s.bot_details.next_poll = None;
        poll(s, tx);
    });
    let actions = rt
        .state
        .actions
        .iter()
        .filter_map(operation)
        .collect::<Vec<_>>();
    assert_eq!(actions.len(), 3);
    assert!(
        actions
            .iter()
            .all(|a| matches!(a, BotAction::Channel { .. }))
    );
}

#[test]
fn access_overview_opens_one_section_and_resets_on_bot_switch() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["connectors"] = json!(["github"]);
    s.bots[0]["tool_grants"] = json!([{"connector": "notion", "tool": "patch_page"}]);
    s.panel_cache.insert(
        "/bots/bot/telegram".into(),
        json!({"telegram": {"username": "helper_bot", "paired": true, "error": null}}),
    );
    s.panel_cache
        .insert("/bots/bot/slack".into(), json!({"slack": null}));
    s.panel_cache
        .insert("/bots/bot/discord".into(), json!({"discord": null}));
    s.panel_cache
        .insert("/bots/bot/feishu".into(), json!({"feishu": null}));
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);

    // Permissions, inline connectors, and grants coexist directly on Tab::Access while Channels has its own rail tab.
    assert!(rt.find("bot-access-trigger").is_some());
    assert!(rt.find("bot-connectors-card").is_some());
    assert!(rt.find("bot-grants-card").is_some());
    assert!(rt.find("bot-channels-card").is_none());
    assert!(rt.find("bot-tab-channels").is_some());
    let badge = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("bot-connectors-count"))
        .and_then(|e| e.label);
    assert_eq!(badge.as_deref(), Some("1\u{2003}2 已启用"));

    rt.update(|s, _| {
        let open = TextEdit::new("bot-stale-select");
        s.edits.insert(crate::view::SELECT_OPEN.into(), open);
    });
    tap(&mut rt, "bot-tab-channels");
    assert!(!rt.state.edits.contains_key(crate::view::SELECT_OPEN));
    assert!(rt.find("bot-connectors-card").is_none());
    assert!(rt.find("bot-channels-card").is_some());
    assert!(rt.find("bot-feishu").is_none());

    rt.update(|s, _| {
        open(s, "other", 820.0);
        s.bot_details.tab = Some(Tab::Access);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-access-trigger").is_some());
    assert!(rt.find("bot-connectors-card").is_some());
    assert!(rt.find("bot-channels-card").is_none());

    // Session reset and closing the panel reset access view state as well.
    rt.update(|s, _| {
        s.bot_details.grants_collapsed = true;
        s.bot_details.connectors_expanded = true;
        session_reset(s);
    });
    assert!(!rt.state.bot_details.grants_collapsed);
    assert!(!rt.state.bot_details.connectors_expanded);

    rt.update(|s, _| {
        s.bot_details.grants_collapsed = true;
        s.bot_details.connectors_expanded = true;
        close_panel(s);
    });
    assert!(!rt.state.bot_details.grants_collapsed);
    assert!(!rt.state.bot_details.connectors_expanded);

    // Room bots hide the Channels tab and fall back to Access if Channels was selected.
    rt.update(|s, _| {
        s.bots[1]["members"] = json!(["bot"]);
        s.bot_details.tab = Some(Tab::Channels);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-tab-channels").is_none());
    assert!(rt.find("bot-channels-card").is_none());
    assert!(rt.find("bot-access-trigger").is_some());
}

#[test]
fn unified_channels_card_sorts_active_first_and_opens_one_idle_form_at_a_time() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Channels);
    s.panel_cache
        .insert("/bots/bot/telegram".into(), json!({"telegram": null}));
    s.panel_cache.insert(
        "/bots/bot/slack".into(),
        json!({"slack": null, "steps": ["在 Slack 创建应用"]}),
    );
    s.panel_cache.insert(
        "/bots/bot/discord".into(),
        json!({
            "discord": {"name": "GuildBot", "paired": true, "error": null},
            "steps": ["在 Discord 创建应用"]
        }),
    );
    s.panel_cache.insert(
        "/bots/bot/feishu".into(),
        json!({"feishu": null, "steps": ["在飞书创建应用"]}),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);

    // One card for every channel.
    assert!(rt.find("bot-channels-card").is_some());
    // The open build has no Feishu channel; a build that adds it tests it there.
    assert!(rt.find("bot-feishu").is_none());

    // Connected Discord sorts above idle Telegram and Slack (which keep canonical order).
    let y = |rt: &Runtime<State>, key: &str| rt.presented(key).unwrap().0[1];
    assert!(y(&rt, "bot-discord") < y(&rt, "bot-telegram"));
    assert!(y(&rt, "bot-telegram") < y(&rt, "bot-slack"));

    // Connected channel starts expanded with disconnect visible, and collapses via manage toggle
    // with a channel-specific accessible label.
    assert!(rt.find("discord-disconnect").is_some());
    let manage_label = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("discord-manage"))
            .and_then(|e| e.label)
    };
    assert_eq!(manage_label(&rt).as_deref(), Some("收起 Discord"));
    tap(&mut rt, "discord-manage");
    assert!(rt.find("discord-disconnect").is_none());
    assert_eq!(manage_label(&rt).as_deref(), Some("展开 Discord"));
    tap(&mut rt, "discord-manage");
    assert!(rt.find("discord-disconnect").is_some());

    // Idle channels start compact; opening Slack opens its form in place without jumping above Telegram.
    assert!(rt.find("slack-token").is_none());
    tap(&mut rt, "slack-connect");
    assert!(rt.find("slack-token").is_some());
    assert!(y(&rt, "bot-telegram") < y(&rt, "bot-slack"));

    // When Discord is also idle and opened, an empty Slack form closes so only one idle form stays open.
    rt.update(|s, _| {
        s.panel_cache.insert(
            "/bots/bot/discord".into(),
            json!({"discord": null, "steps": ["在 Discord 创建应用"]}),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("slack-token").is_some());
    tap(&mut rt, "discord-connect");
    assert!(rt.find("discord-token").is_some());
    assert!(rt.find("slack-token").is_none());
    assert!(rt.find("slack-connect").is_some());

    // A non-empty token draft is preserved when opening another channel.
    replace(&mut rt, "discord-token", "draft-discord-token");
    tap(&mut rt, "slack-connect");
    assert!(rt.find("slack-token").is_some());
    assert!(rt.find("discord-token").is_some());
}

#[test]
fn access_overview_only_opens_menus_with_alternatives() {
    for remote in [false, true] {
        for (cap, levels) in [("read_only", 1), ("workspace", 2), ("full", 3)] {
            let mut s = state();
            s.bot_details.tab = Some(Tab::Access);
            s.bots[0]["file_access_limit"] = json!(cap);
            let mut computers = vec![json!({"id":"main"})];
            if remote {
                computers.push(json!({"id":"studio","name":"Studio","online":true}));
            }
            s.panel_cache
                .insert("/computers".into(), json!({"computers":computers}));
            let mut rt = Runtime::new(s, view, (320.0, 760.0), Env::new(false, 1.0));
            rt.frame(0.0);
            assert_eq!(rt.find("bot-computer-trigger").is_some(), remote);
            assert_eq!(rt.find("bot-access-trigger").is_some(), levels > 1);
            assert_eq!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(tr("权限上限").as_str())),
                levels == 1
            );
            assert!(rt.find("bot-widgets").is_some());
            if levels > 1 {
                tap(&mut rt, "bot-access-trigger");
                assert!(rt.find("option1").is_some());
                assert_eq!(rt.find("option2").is_some(), levels == 3);
                tap(&mut rt, "option0");
                assert!(rt.state.actions.iter().filter_map(operation).any(|a| matches!(
                    a, BotAction::SetAccess { bot, access: Access::ReadOnly, .. } if bot == "bot"
                )));
            }
        }
    }
}

#[test]
fn access_overview_keeps_grouped_quota_and_skips_runtime_settings_for_rooms() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["backups"] = json!(["claude"]);
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    tap(&mut rt, "bot-computer-use");
    assert!(rt.state.actions.iter().filter_map(operation).any(
        |action| matches!(action, BotAction::SetComputerUse { bot, enabled: true } if bot == "bot")
    ));
    rt.state.actions.clear();
    assert!(rt.find("bot-cap-trigger").is_some());
    assert!(rt.find("bot-backup-0-trigger").is_some());
    assert!(rt.find("bot-widgets").is_some());
    rt.update(|s, _| s.bots[0]["members"] = json!(["other"]));
    rt.frame(0.0);
    assert!(rt.find("bot-access-trigger").is_some());
    assert!(rt.find("bot-computer-trigger").is_none());
    assert!(rt.find("bot-cap-trigger").is_none());
    assert!(rt.find("bot-backup-0-trigger").is_none());
    assert!(rt.find("bot-widgets").is_none());
}

#[test]
fn opening_grants_lists_all_records_and_allows_manual_collapse() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    // 0 grants: card hidden.
    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-grants-card").is_none());

    // Both app and tool grants are visible immediately.
    rt.update(|s, _| {
        s.bots[0]["computer_grants"] = json!([
            {"computer": "mac", "app": "Finder", "name": "Finder"},
            {"computer": "mac", "app": "Safari", "name": "Safari"},
        ]);
        s.bots[0]["tool_grants"] = json!([
            {"connector": "notion", "tool": "read_page"},
            {"connector": "github", "tool": "create_issue"},
        ]);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-grants-card").is_some());
    assert!(rt.find("bot-grant-revoke-0").is_some());
    assert!(rt.find("bot-tool-grants").is_some());

    // Newly arriving records must not hide the controls the user is reading.
    rt.update(|s, _| {
        s.bots[0]["thread_grants"] = json!([
            {"connector": "permission@t-1", "thread": "t-1", "tool": "Bash(ls)"}
        ]);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-grants-card").is_some());
    assert!(rt.find("bot-grant-revoke-0").is_some());
    assert!(rt.find("bot-tool-grants").is_some());
    assert!(rt.find("bot-thread-grants").is_some());
    tap(&mut rt, "bot-grants-toggle");
    assert!(rt.find("bot-grant-revoke-0").is_none());
    assert!(rt.find("bot-tool-grants").is_none());
    assert!(rt.find("bot-thread-grants").is_none());
    tap(&mut rt, "bot-grants-toggle");
    assert!(rt.find("bot-thread-grants").is_some());
}

#[test]
fn connectors_sort_enabled_first_and_collapse_overflow_beyond_six_disabled() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    let mut catalog = Vec::new();
    for i in 0..8 {
        catalog.push(json!({
            "id": format!("off-{i}"),
            "name": format!("Disabled {i}"),
            "status": "connected"
        }));
    }
    catalog.push(json!({"id": "on-a", "name": "Enabled A", "status": "connected"}));
    catalog.push(json!({"id": "on-b", "name": "Enabled B", "status": "connected"}));
    s.boot["connectors"] = json!(catalog);
    s.bots[0]["connectors"] = json!(["on-a", "on-b"]);

    let mut rt = Runtime::new(s, view, (820.0, 2400.0), Env::new(false, 1.0));
    rt.frame(0.0);

    // Count badge reflects 2/10 enabled.
    let badge = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("bot-connectors-count"))
        .and_then(|e| e.label);
    assert_eq!(badge.as_deref(), Some("2\u{2003}10 已启用"));

    // Enabled connectors sort above disabled ones while preserving relative order.
    let y = |rt: &Runtime<State>, key: &str| rt.presented(key).unwrap().0[1];
    assert!(y(&rt, "bot-connector-on-a") < y(&rt, "bot-connector-on-b"));
    assert!(y(&rt, "bot-connector-on-b") < y(&rt, "bot-connector-off-0"));
    assert!(y(&rt, "bot-connector-off-0") < y(&rt, "bot-connector-off-5"));

    // Only 6 disabled connectors are initially visible; 7th and 8th hide behind bot-connectors-more.
    assert!(rt.find("bot-connector-off-5").is_some());
    assert!(rt.find("bot-connector-off-6").is_none());
    assert!(rt.find("bot-connector-off-7").is_none());
    assert!(rt.find("bot-connectors-more").is_some());

    // Clicking bot-connectors-more expands the remaining 2, and clicking again collapses them.
    tap(&mut rt, "bot-connectors-more");
    assert!(rt.find("bot-connector-off-6").is_some());
    assert!(rt.find("bot-connector-off-7").is_some());
    tap(&mut rt, "bot-connectors-more");
    assert!(rt.find("bot-connector-off-6").is_none());
    assert!(rt.find("bot-connector-off-7").is_none());

    // With <= 6 disabled connectors, all render directly with no overflow toggle.
    rt.update(|s, _| {
        let trimmed: Vec<Value> = (0..6)
            .map(|i| json!({"id": format!("off-{i}"), "name": format!("Disabled {i}"), "status": "connected"}))
            .chain(std::iter::once(json!({"id": "on-a", "name": "Enabled A", "status": "connected"})))
            .collect();
        s.boot["connectors"] = json!(trimmed);
        s.bots[0]["connectors"] = json!(["on-a"]);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-connector-off-5").is_some());
    assert!(rt.find("bot-connectors-more").is_none());
}

#[test]
fn bot_details_page_title_vertically_aligns_with_back_and_close_buttons() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Profile);
    let mut rt = Runtime::new(s, view, (390.0, 760.0), Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    let center_y = |key: &str| {
        let ([_, y, _, h], _) = rt.presented(key).unwrap_or_else(|| panic!("missing {key}"));
        y + h * 0.5
    };
    let title = center_y("bot-details-page-title");
    let back = center_y("bot-details-back");
    let close = center_y("bot-details-close");
    assert!(
        (title - back).abs() < 0.5,
        "title center {title} drifted from back center {back}"
    );
    assert!(
        (title - close).abs() < 0.5,
        "title center {title} drifted from close center {close}"
    );
}

#[test]
fn team_connector_retry_keeps_its_scope_and_never_reveals_the_personal_catalog() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["team"] = json!({"role":"admin"});
    let path = crate::model::team_connectors_for(&s.bots[0]).unwrap();
    crate::controller::apply_panel(&mut s, path.clone(), Err("Offline".into()));
    let mut rt = Runtime::new(s, view, (390.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("bot-open-connections").is_none());
    assert!(rt.find("bot-connector-github").is_none());
    tap(&mut rt, "bot-connectors-retry");
    assert!(
        rt.state
            .actions
            .iter()
            .any(|action| matches!(action,Action::ReadPanel(p) if p==&path))
    );
    assert!(rt.find("bot-connectors-retry").is_none());
    assert!(rt.find("bot-connector-github").is_none());
}

#[test]
fn channel_retry_leaves_other_failures_and_reads_alone() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Channels);
    // A failed refresh of an idle channel must not open the setup form.
    s.panel_cache
        .insert("/bots/bot/telegram".into(), json!({"telegram":null}));
    for path in ["/bots/bot/telegram", "/bots/bot/slack"] {
        s.bot_details.errors.insert(path.into(), "Offline".into());
    }
    s.actions.clear();
    let mut rt = Runtime::new(s, view, (320.0, 760.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.find("telegram-cancel").is_none());
    tap(&mut rt, "telegram-read-again");
    assert!(rt.find("slack-read-again").is_some());
    assert!(rt.find("telegram-read-again").is_none());
    assert_eq!(rt.state.actions.iter().filter_map(operation).count(), 1);
    assert!(rt.state.bot_details.reading.contains("/bots/bot/telegram"));
}

#[test]
fn team_connectors_show_one_loading_state_and_count_only_effective_mail_access() {
    let mut s = state();
    s.bots[0]["team"] = json!({"role":"admin"});
    s.boot["team"] = json!({"company":"gen12345678","user":"tanaka","mail_allowed":false});
    let path = crate::model::team_connectors_for(&s.bots[0]).unwrap();
    let mail = Resource::Mailboxes("bot".into()).path();
    select_tab(&mut s, Tab::Access);
    let mut rt = Runtime::new(s, view, (320.0, 760.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let loading = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .filter(|e| e.key.as_deref() == Some("reading"))
            .count()
    };
    assert_eq!(loading(&rt), 1);
    rt.update(|s, _| {
        s.panel_cache.insert(
            path.clone(),
            json!({"connectors":[{"id":"github","name":"GitHub","status":"connected"}]}),
        );
    });
    rt.frame(0.);
    assert_eq!(loading(&rt), 0);
    rt.update(|s, _| {
        s.panel_cache.insert(path, json!({"connectors":[]}));
        s.bot_details.reading.remove(&mail);
        s.panel_cache.insert(
            mail,
            json!([{"island":"mailbox","address":"me@example.test","on":true}]),
        );
    });
    rt.frame(0.0);
    let badge = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-connectors-count"))
            .and_then(|e| e.label)
    };
    assert_eq!(badge(&rt).as_deref(), Some("0\u{2003}1 已启用"));
    rt.update(|s, _| s.boot["team"]["mail_allowed"] = json!(true));
    rt.frame(0.0);
    assert_eq!(badge(&rt).as_deref(), Some("1\u{2003}1 已启用"));
}

#[test]
fn access_details_keep_each_page_title_once() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["tool_grants"] = json!([{"connector":"github","tool":"read_issue"}]);
    s.panel_cache.insert(
        Resource::Processes("bot".into()).path(),
        json!([{"pid":1,"command":"test"}]),
    );
    let mut rt = Runtime::new(s, mobile_view, (320.0, 760.0), Env::new(false, 1.0));
    rt.frame(0.0);
    for section_title in ["权限和连接", "应用连接", "已授权记录", "还在后台运行"]
    {
        let expected = tr(section_title);
        assert_eq!(
            rt.elements()
                .into_iter()
                .filter_map(|e| e.text)
                .filter(|text| text == &expected)
                .count(),
            1,
            "{section_title}"
        );
    }
    rt.update(|s, _| s.bot_details.tab = Some(Tab::Channels));
    rt.frame(0.0);
    let channels_title = tr("消息通道");
    assert_eq!(
        rt.elements()
            .into_iter()
            .filter_map(|e| e.text)
            .filter(|text| text == &channels_title)
            .count(),
        1,
    );
}

#[test]
fn leaving_overview_or_demoting_role_cleans_up_ephemeral_settings_and_overlays() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Channels);
    s.panel_cache.insert(
        "/bots/bot/slack".into(),
        json!({"slack": null, "steps": ["Create app"]}),
    );
    let mut rt = Runtime::new(s, view, (820.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);
    tap(&mut rt, "slack-connect");
    replace(&mut rt, "slack-token", "xoxb-secret-token");
    assert!(rt.find("slack-token").is_some());

    // Closing the Bot settings dialog resets open channel drafts, inline edits, and dropdown menus.
    rt.update(|s, _| {
        s.bot_details.renaming = true;
        s.bot_details.avatar_editing = true;
        s.edits.insert(AVATAR_HOVER.into(), TextEdit::default());
        s.edits
            .insert(crate::view::SELECT_OPEN.into(), TextEdit::new("bot-access"));
        s.edits.insert(
            "github-preview-config".into(),
            TextEdit::new("/developer/preview-provider?repo=org%2Frepo"),
        );
        s.edits.insert(
            "/developer/preview-provider?repo=org%2Frepo-host".into(),
            TextEdit::new("preview.example.com"),
        );
        close_panel(s);
        s.panel = None;
    });
    assert!(!rt.state.bot_details.renaming);
    assert!(!rt.state.bot_details.avatar_editing);
    assert!(!rt.state.edits.contains_key(AVATAR_HOVER));
    assert!(!rt.state.edits.contains_key(crate::view::SELECT_OPEN));
    assert!(!rt.state.edits.contains_key("github-preview-config"));

    // Reopening Channels shows the open Slack form and secret draft were cleared.
    rt.update(|s, _| {
        s.panel = Some("bot-settings".into());
        s.bot_details.tab = Some(Tab::Channels);
    });
    rt.frame(0.0);
    assert!(rt.find("slack-token").is_none());

    // Switching sidebar tabs away from Overview clears inline rename and avatar hover state too.
    rt.update(|s, _| {
        s.panel = None;
        s.chat_side = true;
        s.chat_side_tab = crate::model::ChatSideTab::Overview;
        s.selected = Some("bot".into());
        s.bot_details.bot = Some("bot".into());
        s.bot_details.renaming = true;
        s.bot_details.avatar_editing = true;
        s.edits.insert(AVATAR_HOVER.into(), TextEdit::default());
        crate::view::chat_side::open_tab(s, crate::model::ChatSideTab::Changes);
    });
    assert!(!rt.state.bot_details.renaming);
    assert!(!rt.state.bot_details.avatar_editing);
    assert!(!rt.state.edits.contains_key(AVATAR_HOVER));
    assert!(
        overlays(&rt.state, &crate::theme::kit(false), [1200.0, 800.0]).is_empty(),
        "settings dropdown layers must not render over non-Overview tabs"
    );

    // Role demotion while the Bot settings dialog is open closes it cleanly.
    rt.update(|s, _| {
        s.panel = Some("bot-settings".into());
        s.bots[0]["team"] = json!({"role": "member"});
        assert!(sync_side_bot(s));
        assert_eq!(s.panel, None);
    });
}

#[test]
fn routines_page_surfaces_refresh_error_even_with_cached_list() {
    let mut s = state();
    let path = Resource::Routines("bot".into()).path();
    s.panel_cache.insert(
        path.clone(),
        json!({"routines": [{"id": "r1", "bot_id": "bot", "name": "Daily", "enabled": true}]}),
    );
    s.bot_details
        .errors
        .insert(path, "Failed to reload routines".into());
    let mut rt = Runtime::new(
        s,
        |s, _| routines::view(s, &crate::theme::kit(false), &s.bots[0]),
        (320.0, 480.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(
        rt.elements()
            .into_iter()
            .any(|el| el.text.as_deref() == Some("Failed to reload routines"))
    );
}

#[test]
fn confirmation_modals_show_and_clear_errors_for_all_confirmations() {
    for (confirmation, resource, message) in [
        (
            Confirmation::FullAccess,
            Resource::Bot("bot".into()),
            "full access denied",
        ),
        (
            Confirmation::MoveComputer(Some("studio".into()), "Studio".into(), true),
            Resource::Bot("bot".into()),
            "computer offline",
        ),
        (
            Confirmation::DisconnectChannel(Channel::Slack),
            Resource::Channel {
                bot: "bot".into(),
                channel: Channel::Slack,
            },
            "channel disconnect failed",
        ),
    ] {
        let mut s = state();
        s.bot_details
            .errors
            .insert(resource.path(), "stale error".into());
        start_confirm(&mut s, confirmation.clone());
        assert!(
            !s.bot_details.errors.contains_key(&resource.path()),
            "opening confirmation must clear stale resource error"
        );
        s.bot_details.errors.insert(resource.path(), message.into());
        let mut rt = Runtime::new(s, view, (820.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some(message)),
            "confirmation modal must display error {message}"
        );
    }
}

#[test]
fn tab_switch_clears_ephemeral_editors_and_escape_dismisses_reroll_first() {
    let mut s = state();
    s.bots[0]["avatar_shape"] = json!("shape_16");
    let target = s.bots[0].clone();
    edit_avatar(&mut s, &target);
    s.edits
        .insert("bot-avatar-body-custom".into(), TextEdit::new("on"));
    let mut rt = Runtime::new(s, view, (820.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    tap(&mut rt, "bot-avatar-random");
    assert!(rt.state.bot_details.avatar_look.asking());

    rt.update(|s, _| {
        assert!(step_back_panel(s));
    });
    assert!(!rt.state.bot_details.avatar_look.asking());
    assert!(rt.state.bot_details.avatar_editing);

    rt.update(|s, _| {
        assert!(step_back_panel(s));
    });
    assert!(!rt.state.bot_details.avatar_editing);
    assert!(!rt.state.edits.contains_key("bot-avatar-body-custom"));

    rt.update(|s, _| {
        s.bot_details.avatar_editing = true;
        s.bot_details.renaming = true;
        s.edits
            .insert("bot-avatar-face-custom".into(), TextEdit::new("on"));
        s.edits.insert(
            "github-preview-config".into(),
            TextEdit::new("/developer/preview-provider?repo=org%2Frepo"),
        );
        select_tab(s, Tab::Access);
    });
    assert!(!rt.state.bot_details.avatar_editing);
    assert!(!rt.state.bot_details.renaming);
    assert!(!rt.state.edits.contains_key("bot-avatar-face-custom"));
    assert!(!rt.state.edits.contains_key("github-preview-config"));
}

#[test]
fn profile_rename_resets_cancelled_draft_focuses_and_ignores_unrelated_refresh() {
    let mut rt = Runtime::new(state(), view, (820.0, 1200.0), Env::new(false, 1.0));
    tap(&mut rt, "bot-name-edit");
    assert!(rt.state.bot_details.name.focused);
    replace(&mut rt, "bot-name-input", "临时草稿");
    tap(&mut rt, "bot-name-cancel");
    assert!(!rt.state.bot_details.renaming);

    tap(&mut rt, "bot-name-edit");
    assert_eq!(rt.state.bot_details.name.text, "普通助手");
    assert!(rt.state.bot_details.name.focused);

    // Unrelated Bot refresh with the same name must not exit inline rename mode.
    rt.update(|s, _| {
        apply_result(
            s,
            &BotResult {
                resource: Resource::Bot("bot".into()),
                value: json!({"id": "bot", "name": "普通助手"}),
                effect: Effect::Read,
                readback: None,
                refresh_workbench: false,
            },
        );
    });
    assert!(rt.state.bot_details.renaming);

    replace(&mut rt, "bot-name-input", "新助手");
    tap(&mut rt, "bot-name-save");
    rt.update(|s, _| {
        apply_result(
            s,
            &BotResult {
                resource: Resource::Bot("bot".into()),
                value: json!({"id": "bot", "name": "新助手"}),
                effect: Effect::Updated,
                readback: None,
                refresh_workbench: false,
            },
        );
    });
    assert!(!rt.state.bot_details.renaming);
}

#[test]
fn channels_keep_lit_connect_ask_for_bottom_disconnect_and_offline_guard() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Channels);
    s.ready = false;
    s.panel_cache.insert(
        "/bots/bot/slack".into(),
        json!({"slack": null, "steps": ["在 Slack 创建应用"]}),
    );
    let mut rt = Runtime::new(s, view, (820.0, 1200.0), Env::new(false, 1.0));
    rt.frame(0.0);
    let connect_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("slack-connect"))
        .unwrap();
    assert!(connect_btn.disabled);

    rt.update(|s, _| s.ready = true);
    rt.frame(0.0);
    tap(&mut rt, "slack-connect");
    let submit_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("slack-token-connect"))
        .unwrap();
    assert!(!submit_btn.disabled);
    tap(&mut rt, "slack-token-connect");
    assert!(rt.state.actions.is_empty());
    assert!(
        rt.state
            .bot_details
            .channels
            .form_token_focused(Channel::Slack)
    );

    // Connected channel puts Disconnect below Open Chat.
    rt.update(|s, _| {
        s.panel_cache.insert(
            "/bots/bot/slack".into(),
            json!({"slack": {"name": "helper", "open": "https://slack.com/app_redirect?app=A1", "paired": true, "error": null}}),
        );
    });
    rt.frame(0.0);
    let open_y = rt.presented("slack-open-chat").unwrap().0[1];
    let disc_y = rt.presented("slack-disconnect").unwrap().0[1];
    assert!(open_y < disc_y, "disconnect must sit below open chat");
}

#[test]
fn access_shell_member_label_ssh_space_repos_expanded_and_invalid_processes() {
    let mut s = state();
    s.developer = true;
    s.bot_details.tab = Some(Tab::Access);
    s.bots[0]["computer_grants"] = json!([
        {"computer": "mac", "app": "shell:suzuki"}
    ]);
    s.bots[0]["connectors"] = json!(["github"]);
    s.boot["connectors"] = json!([{"id": "github", "name": "GitHub", "status": "connected"}]);
    s.panel_cache.insert(
        Resource::Processes("bot".into()).path(),
        json!([{"pid": 0, "command": "ignored"}]),
    );
    let mut rt = Runtime::new(s, view, (820.0, 2200.0), Env::new(false, 1.0));
    rt.frame(0.0);

    assert!(
        rt.elements().iter().any(|e| {
            e.text
                .as_deref()
                .is_some_and(|text| text.contains("suzuki"))
        }),
        "shell:<member> grant must display the member identifier"
    );
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(tr("还在后台运行").as_str())),
        "invalid-only process list with no error must not render an empty processes card"
    );

    let repos_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("bot-github-repos"))
        .unwrap();
    assert_eq!(repos_btn.expanded, Some(false));
    tap(&mut rt, "bot-github-repos");
    let repos_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("bot-github-repos"))
        .unwrap();
    assert_eq!(repos_btn.expanded, Some(true));
}

#[test]
fn active_ad_apps_and_private_chat_expand_beside_their_own_switches() {
    for width in [320., 480., 1180.] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        s.boot["team"] = json!({"user":"owner","admin":true});
        s.bots[0]["team"] =
            json!({"role":"admin","private":true,"department":"sales","private_members":["sam"]});
        s.bots[0]["resource_limits_supported"] = true.into();
        s.bots[0]["ad_platforms"] = json!(["google_ads", "meta_ads", "x_ads"]);
        s.bots[0]["connectors"] = s.bots[0]["ad_platforms"].clone();
        s.panel_cache.insert(
            "/connectors?bot=bot".into(),
            json!({"connectors":[
            {"id":"google_ads","name":"Google Ads","status":"connected"},
            {"id":"meta_ads","name":"Meta Ads","status":"connected"},
            {"id":"x_ads","name":"X Ads","status":"connected"}]}),
        );
        let mut rt = Runtime::new(s, view, (width, 2200.), Env::new(false, 1.));
        rt.frame(0.);
        rt.update(|s, _| s.actions.clear());
        let activate = |rt: &mut Runtime<State>, key: &'static str| {
            if width == 320. {
                let (x, y) = rt.find(key).expect(key);
                rt.touch(1, rune::TouchPhase::Started, x, y, 0.1);
                rt.touch(1, rune::TouchPhase::Ended, x, y, 0.2);
                rt.frame(0.);
            } else if width == 480. {
                rt.update(|_, tx| tx.focus(key, true));
                rt.frame(0.);
                rt.key(rune::KeyEvent {
                    key: rune::Key::Enter,
                    mods: Default::default(),
                });
                rt.frame(0.);
            } else {
                tap(rt, key);
            }
        };
        for (picker, toggle) in [
            ("bot-resource-private-members", "bot-private-chat"),
            ("bot-resource-google_ads", "bot-connector-google_ads"),
            ("bot-resource-meta_ads", "bot-connector-meta_ads"),
            ("bot-resource-x_ads", "bot-connector-x_ads"),
        ] {
            let [x, y, w, _] = rt.presented(picker).expect(picker).0;
            let [xx, yy, ww, hh] = rt.presented(toggle).expect(toggle).0;
            assert!(
                ww >= 180. && hh >= 32.,
                "{toggle} must be a full-width single-action switch row: {ww}x{hh}"
            );
            assert!(
                w >= 180. && (x - xx).abs() < 1. && y >= yy + hh - 0.5,
                "{picker} must render as a separate single-target disclosure row below {toggle}"
            );
            activate(&mut rt, picker);
            let scope = tr("仅增加私聊权限。主对话和审批权限仍按原设置执行。");
            assert_eq!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(scope.as_str())),
                picker == "bot-resource-private-members"
            );
            assert!(
                rt.state
                    .bot_details
                    .resources_open
                    .contains(picker.trim_start_matches("bot-resource-"))
            );
            tap(&mut rt, picker);
        }
        assert!(
            rt.state
                .actions
                .iter()
                .all(|a| matches!(operation(a), Some(BotAction::ReadResourceOptions { .. })))
        );
        rt.update(|s, _| s.actions.clear());
        activate(&mut rt, "bot-connector-google_ads");
        assert_eq!(rt.state.actions.len(), 1);
        assert!(matches!(rt.state.actions.iter().find_map(operation),
            Some(BotAction::SetConnectors{bot,connectors:Some(enabled)})
                if bot=="bot" && enabled==&["meta_ads","x_ads"]));
        assert!(!rt.state.bot_details.resources_open.contains("google_ads"));
    }
}

#[test]
fn resource_choices_stay_with_the_bot_source_and_revision() {
    for width in [390., 480., 1180.] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        s.boot["team"] = json!({"user":"owner","admin":true});
        s.bots[0]["team"] = json!({"role":"admin"});
        s.bots[0]["connectors"] = json!(["google_ads"]);
        s.panel_cache.insert(
            "/connectors?bot=bot".into(),
            json!({"connectors":[{"id":"google_ads","name":"Google Ads","status":"connected"}]}),
        );
        let mut rt = Runtime::new(s, view, (width, 2600.), Env::new(false, 1.));
        rt.frame(0.);
        assert!(rt.find("bot-resource-folders").is_none());
        rt.update(|s, _| s.bots[0]["resource_limits_supported"] = true.into());
        rt.frame(0.);
        rt.update(|_, tx| tx.focus("bot-resource-folders", true));
        rt.frame(0.);
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: Default::default(),
        });
        rt.frame(0.);
        let expected = Resource::ResourceOptions("bot".into(), "files");
        assert!(rt.state.bot_details.reading.contains(&expected.path()));
        assert!(rt.find("bot-resource-delivery").is_none());
        assert!(
            !rt.state
                .bot_details
                .reading
                .contains(&Resource::ResourceOptions("bot".into(), "links").path())
        );
        assert!(
            !rt.state
                .bot_details
                .reading
                .contains(&Resource::ResourceOptions("bot".into(), "delivery").path())
        );
        let first = json!({"path":"Artwork","identity":"asset"});
        let second = json!({"path":"A very long folder name for original campaign files","identity":"other"});
        let folders = json!({"source":"files","available":true,"revision":3,"targets":[first],
            "options":[{"target":first},{"target":second}]});
        rt.update(|s,_|{
            s.bot_details.reading.clear();
            s.panel_cache.insert(expected.path(),folders.clone());
            s.panel_cache.insert(Resource::ResourceOptions("bot".into(),"company").path(),
                json!({"source":"company","revision":2,"available":false,"targets":[],"options":[]}));
            s.actions.clear();
        });
        rt.frame(0.);
        let summary = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("bot-resource-files"))
                .and_then(|e| e.label)
                .unwrap()
        };
        assert!(summary(&rt).contains("Artwork"));
        tap(&mut rt, "bot-resource-files");
        rt.update(|_, tx| tx.focus("bot-resource-files-1", true));
        rt.frame(0.);
        rt.key(rune::KeyEvent {
            key: rune::Key::Text(" ".into()),
            mods: Default::default(),
        });
        rt.frame(0.);
        let save = rt
            .state
            .actions
            .iter()
            .filter_map(operation)
            .find(|item| matches!(item, BotAction::SetResourceLimit { .. }))
            .cloned()
            .unwrap();
        assert!(
            matches!(&save,BotAction::SetResourceLimit{bot,source:"files",revision:3,targets}
            if bot=="bot" && targets==&vec![first.clone(),second.clone()])
        );
        rt.update(|s, _| {
            s.actions.clear();
            apply_error(
                s,
                &save,
                &BotError {
                    message: "Conflict".into(),
                    mutation_attempted: true,
                    readback: None,
                },
            );
        });
        rt.frame(0.);
        assert_eq!(rt.state.panel_cache[&expected.path()], folders);
        assert!(rt.find("bot-retry-files").is_some());
        tap(&mut rt, "bot-resource-files");
        assert!(
            !summary(&rt).contains("Artwork"),
            "a failed readback cannot confirm the old choice"
        );
        tap(&mut rt, "bot-resource-folders");
        let unavailable = tr("不可用");
        assert!(rt.elements().iter().any(|e| {
            e.key.as_deref() == Some("bot-resource-folders")
                && e.label.as_deref().is_some_and(|v| v.contains(&unavailable))
        }));
        assert!(rt.find("bot-resource-google_ads").is_some());
        rt.update(|s, _| {
            s.bot_details.reading.clear();
            s.panel_cache.insert(
                "/connectors?bot=bot".into(),
                json!({"connectors":[{"id":"google_ads","status":"disconnected"}]}),
            );
            s.bot_details.resources_open.insert("google_ads");
            s.panel_cache.insert(
                Resource::ResourceOptions("bot".into(), "google_ads").path(),
                json!({"source":"google_ads","revision":4,"available":false,
                    "targets":[{"customer_id":"1000000001"}],"options":[]}),
            );
            s.actions.clear();
        });
        rt.frame(0.);
        assert!(rt.find("bot-clear-google_ads").is_none());
        assert!(rt.find("bot-retry-google_ads").is_some());
        tap(&mut rt, "bot-resource-google_ads-0");
        assert!(rt.state.actions.iter().filter_map(operation).any(|a|
            matches!(a, BotAction::SetResourceLimit{source:"google_ads", revision:4, targets,..} if targets.is_empty())));
        // Switching the login for one customer must not add two ambiguous routes or drop another account.
        let direct = json!({"customer_id":"1000000001"});
        let via_manager = json!({"customer_id":"1000000001","login_customer_id":"3000000003"});
        let other = json!({"customer_id":"2000000002"});
        rt.update(|s, _| {
            s.actions.clear();
            s.bot_details.reading.clear();
            s.panel_cache.insert(
                Resource::ResourceOptions("bot".into(), "google_ads").path(),
                json!({"source":"google_ads","revision":5,"available":true,"targets":[direct,other],
                "options":[{"target":direct},{"target":via_manager},{"target":other}]}),
            );
        });
        rt.frame(0.);
        tap(&mut rt, "bot-resource-google_ads-1");
        assert!(rt.state.actions.iter().filter_map(operation).any(
            |a| matches!(a, BotAction::SetResourceLimit{source:"google_ads", revision:5, targets,..}
                if targets == &vec![other.clone(),via_manager.clone()])
        ));
        rt.update(|s, _| s.bots[0]["team"]["role"] = "member".into());
        rt.frame(0.);
        assert!(rt.find("bot-resource-folders").is_none());
        assert!(rt.find("bot-resource-google_ads").is_none());
    }
}

#[test]
fn disabled_link_formats_offer_removal_only_for_saved_links() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.boot["team"] = json!({"user":"owner","admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    s.bots[0]["resource_limits_supported"] = true.into();
    s.bots[0]["resource_formats"] = json!([]);
    s.bots[0]["link_removal_supported"] = true.into();
    let path = Resource::ResourceOptions("bot".into(), "links").path();
    let mut rt = Runtime::new(s, view, (390., 2600.), Env::new(false, 1.));
    rt.frame(0.);
    tap(&mut rt, "bot-resource-folders");
    assert!(rt.state.bot_details.reading.contains(&path));
    assert!(rt.find("bot-resource-links").is_none());
    rt.update(|s, _| {
        s.bot_details.reading.clear();
        s.panel_cache.insert(
            path.clone(),
            json!({"source":"links","revision":3,"available":true,
            "targets":[{"name":"News","address":"https://docs.example.org/news"}]}),
        );
        s.actions.clear();
    });
    rt.frame(0.);
    tap(&mut rt, "bot-resource-links");
    assert!(rt.find("bot-link-new").is_none());
    assert!(rt.find("bot-link-save").is_none());
    assert!(rt.elements().iter().any(|e| {
        e.key.as_deref() == Some("bot-remove-link-0")
            && e.label.as_deref().is_some_and(|v| v.contains("News"))
    }));
    tap(&mut rt, "bot-remove-link-0");
    assert!(rt.state.actions.iter().filter_map(operation).any(
        |a| matches!(a, BotAction::SetResourceLimit{bot,source:"links",revision:3,targets}
            if bot=="bot" && targets.is_empty())
    ));
    rt.update(|s, _| s.bots[0]["team"]["role"] = "member".into());
    rt.frame(0.);
    assert!(rt.find("bot-resource-links").is_none());
    rt.update(|s, _| {
        s.bots[0]["team"]["role"] = "admin".into();
        s.panel_cache.get_mut(&path).unwrap()["targets"] = json!([]);
    });
    rt.frame(0.);
    assert!(rt.find("bot-resource-links").is_none());
    assert!(rt.find("bot-link-save").is_none());
}

#[test]
fn business_link_editor_marks_missing_fields_and_keeps_unsaved_input() {
    for width in [360., 480., 1180.] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        s.boot["team"] = json!({"user":"owner","admin":true});
        s.bots[0]["team"] = json!({"role":"admin"});
        s.bots[0]["resource_limits_supported"] = true.into();
        s.bots[0]["resource_formats"] =
            json!(["https://docs.example.org/{project}?locale={locale}"]);
        s.bot_details.resources_open.extend(["folders", "links"]);
        let path = Resource::ResourceOptions("bot".into(), "links").path();
        let record =
            json!({"source":"links","revision":2,"available":true,"targets":[],"options":[]});
        s.panel_cache.insert(path.clone(), record.clone());
        let mut rt = Runtime::new(s, view, (width, 3000.), Env::new(false, 1.));
        rt.frame(0.);
        assert!(rt.find("bot-link-new").is_none());
        assert!(
            rt.find("bot-link-save").is_some(),
            "the first address can be entered immediately"
        );
        tap(&mut rt, "bot-link-cancel");
        assert!(rt.find("bot-link-save").is_none());
        tap(&mut rt, "bot-resource-links");
        let example = "https://docs.example.org/{project}?locale={locale}";
        assert!(rt.find("bot-resource-link-formats").is_none());
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(example))
        );
        let prose = tr("仅填写以下格式的链接。密钥请保存在个人保险箱。");
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(prose.as_str()))
        );
        let name = "bot-link-edit-bot-name";
        let addr = "bot-link-edit-bot-address";
        tap(&mut rt, "bot-link-save");
        assert!(crate::view::field::marked(
            &rt.state,
            name,
            &rt.state.edits[name]
        ));
        replace(&mut rt, name, "  Design  ");
        tap(&mut rt, "bot-link-save");
        assert!(crate::view::field::marked(
            &rt.state,
            addr,
            &rt.state.edits[addr]
        ));
        replace(&mut rt, addr, "http://invalid.example.org");
        tap(&mut rt, "bot-link-save");
        assert!(
            !rt.state
                .actions
                .iter()
                .filter_map(operation)
                .any(|a| matches!(a, BotAction::SetResourceLimit { .. }))
        );
        let address = "https://docs.example.org/studio?locale=ja";
        replace(&mut rt, addr, address);
        tap(&mut rt, "bot-link-save");
        let save = rt
            .state
            .actions
            .iter()
            .filter_map(operation)
            .find(|a| matches!(a, BotAction::SetResourceLimit { .. }))
            .unwrap()
            .clone();
        let target = json!({"name":"Design","address":address});
        assert!(
            matches!(&save,BotAction::SetResourceLimit{bot,source:"links",revision:2,targets}
            if bot=="bot"&&targets==std::slice::from_ref(&target))
        );
        rt.update(|s, _| {
            s.busy = false;
            s.actions.clear();
            apply_error(
                s,
                &save,
                &BotError {
                    message: "Conflict".into(),
                    mutation_attempted: true,
                    readback: None,
                },
            );
        });
        rt.frame(0.);
        assert!(rt.find("bot-retry-links").is_some());
        assert_eq!(rt.state.edits[addr].text, address);
        assert_eq!(rt.state.panel_cache[&path], record);
        // A coworker added the first link while this edit was in progress.
        rt.update(|s, _| {
            s.panel_cache.get_mut(&path).unwrap()["targets"] =
                json!([{"name":"Notes","address":"https://docs.example.org/notes"}]);
        });
        rt.frame(0.);
        assert!(rt.find("bot-link-save").is_some());
        assert_eq!(rt.state.edits[addr].text, address);
        rt.update(|s, _| {
            let update = json!({"source":"links","revision":3,"available":true,"targets":[target]});
            // The controller caches a successful readback before notifying the panel.
            s.panel_cache.insert(path.clone(), update.clone());
            apply_result(
                s,
                &BotResult {
                    resource: Resource::ResourceOptions("bot".into(), "links"),
                    value: Value::Null,
                    effect: Effect::Updated,
                    readback: Some(Ok(update)),
                    refresh_workbench: false,
                },
            );
        });
        rt.frame(0.);
        assert!(!rt.state.edits.contains_key(name) && !rt.state.edits.contains_key(addr));
        assert!(rt.find("bot-link-new").is_some());
        tap(&mut rt, "bot-link-new");
        replace(&mut rt, name, "Scratch");
        tap(&mut rt, "bot-link-cancel");
        assert!(!rt.state.edits.contains_key(name));
    }
}

#[test]
fn resource_choices_expand_in_place_without_changing_a_grant() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.boot["team"] = json!({"user":"owner","admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    s.bots[0]["resource_limits_supported"] = true.into();
    s.bots[0]["resource_formats"] = json!(["https://docs.example.org/{project}?locale={locale}"]);
    s.bot_details
        .resources_open
        .extend(["folders", "links", "files"]);
    let links: Vec<_> = (0..10).map(|n| json!({"name":format!("Docs {n}"),
        "address":format!("https://docs.example.org/longunbrokenexamplenameforaproject{n}?locale=ja")})).collect();
    let files: Vec<_> = (0..9)
        .map(|n| json!({"target":{"path":format!("Art-{n}"),"identity":n.to_string()}}))
        .collect();
    s.panel_cache.insert(
        Resource::ResourceOptions("bot".into(), "links").path(),
        json!({"source":"links","revision":2,"available":true,"targets":links,"options":[]}),
    );
    s.panel_cache.insert(
        Resource::ResourceOptions("bot".into(), "files").path(),
        json!({"source":"files","revision":3,"available":true,"targets":[],"options":files}),
    );
    let mut rt = Runtime::new(s, view, (320., 4200.), Env::new(true, 1.));
    rt.frame(0.);
    assert!(rt.find("bot-remove-link-7").is_some() && rt.find("bot-remove-link-8").is_none());
    tap(&mut rt, "bot-resource-more-links");
    assert!(rt.find("bot-remove-link-9").is_some());
    assert!(rt.find("bot-resource-files-8").is_none());
    tap(&mut rt, "bot-resource-more-files");
    assert!(rt.find("bot-resource-files-8").is_some());
    tap(&mut rt, "bot-resource-more-links");
    assert!(rt.find("bot-remove-link-9").is_none());
    assert!(rt.find("bot-resource-files-8").is_some());
    assert!(
        !rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|a| matches!(a, BotAction::SetResourceLimit { .. }))
    );
}

#[test]
fn delivery_permissions_are_separate_from_company_folders() {
    for (revision, selected) in [(0, false), (2, true)] {
        let mut s = state();
        s.bot_details.tab = Some(Tab::Access);
        s.boot["team"] = json!({"user":"owner","admin":true});
        s.bots[0]["team"] = json!({"role":"admin"});
        s.bots[0]["resource_limits_supported"] = true.into();
        s.bots[0]["delivery_supported"] = true.into();
        s.bot_details.resources_open.insert("folders");
        let target = json!({"path":"Copies","identity":"folder"});
        let saved = if selected {
            vec![target.clone()]
        } else {
            vec![]
        };
        s.panel_cache.insert(
            Resource::ResourceOptions("bot".into(), "delivery").path(),
            json!({"source":"delivery","revision":revision,"available":true,
                "targets":saved,"options":[{"target":target}]}),
        );
        let mut rt = Runtime::new(s, view, (390., 2600.), Env::new(false, 1.));
        rt.frame(0.);
        if !selected {
            let label = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("bot-resource-delivery"))
                .and_then(|e| e.label)
                .unwrap();
            assert!(label.contains(&tr("未配置")));
        }
        let scope = tr("仅允许经确认后另存副本。不会覆盖已有文件。");
        let explained = |rt: &Runtime<State>| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(scope.as_str()))
        };
        assert!(!explained(&rt));
        tap(&mut rt, "bot-resource-delivery");
        assert!(explained(&rt));
        assert!(rt.find("bot-clear-delivery").is_none());
        assert!(
            !rt.state
                .actions
                .iter()
                .filter_map(operation)
                .any(|a| matches!(a, BotAction::SetResourceLimit { .. }))
        );
        tap(&mut rt, "bot-resource-delivery-0");
        let writes: Vec<_> = rt
            .state
            .actions
            .iter()
            .filter_map(operation)
            .filter(|a| matches!(a, BotAction::SetResourceLimit { .. }))
            .collect();
        let expected = if selected { vec![] } else { vec![target] };
        assert!(matches!(writes.as_slice(), [BotAction::SetResourceLimit {
            bot, source: "delivery", revision: saved_revision, targets
        }] if bot == "bot" && *saved_revision == revision && *targets == expected));
    }
}

#[test]
fn business_links_respect_the_servers_project_formats() {
    let mut s = state();
    s.bot_details.tab = Some(Tab::Access);
    s.boot["team"] = json!({"user":"owner","admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    s.bots[0]["resource_limits_supported"] = true.into();
    let localized = "https://docs.example.org/admin/{project}/entries?locale={ja|en|zh-hans}";
    let plain = "https://docs.example.org/admin/{project}/entries";
    s.bots[0]["resource_formats"] = json!([localized]);
    let project = "https://docs.example.org/admin/studio/entries";
    let explicit = format!("{project}?locale=ja");
    assert!(access::normalize_link(&s, "bot", "studio").is_none());
    assert!(access::normalize_link(&s, "bot", project).is_none());
    assert_eq!(access::normalize_link(&s, "bot", &explicit), Some(explicit));
    assert!(access::normalize_link(&s, "bot", &format!("{project}?locale=unknown")).is_none());
    s.bot_details.resources_open.extend(["folders", "links"]);
    s.panel_cache.insert(
        Resource::ResourceOptions("bot".into(), "links").path(),
        json!({"source":"links","revision":0,"available":true,"targets":[]}),
    );
    let mut rt = Runtime::new(s, view, (390., 2600.), Env::new(false, 1.));
    rt.frame(0.);
    tap(&mut rt, "bot-resource-link-formats");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(localized) && !e.text_cut)
    );
    rt.update(|s, _| s.bots[0]["resource_formats"] = json!([localized, plain]));
    rt.frame(0.);
    assert!(rt.find("bot-resource-link-formats").is_none());
    let link = |raw: &str| access::normalize_link(&rt.state, "bot", raw);
    for bad in ["studio_1", "-studio", "studio-", &"x".repeat(64)] {
        assert!(link(bad).is_none());
        assert!(link(&format!("https://docs.example.org/admin/{bad}/entries")).is_none());
    }
    assert!(link(&"x".repeat(63)).is_some());
    assert!(access::normalize_link(&rt.state, "other", "studio").is_none());
    assert_eq!(link("studio").as_deref(), Some(project));
}

#[test]
fn team_bot_governance_unifies_quota_github_ssh_and_inline_unverified_connectors() {
    let mut s = state();
    s.developer = false;
    s.boot["team"] = json!({"user": "owner", "admin": true});
    s.bots[0]["team"] = json!({"role": "admin"});
    s.bots[0]["daily_tokens"] = json!(2_000_000);
    s.bots[0]["connectors"] = json!(["github", "gmail"]);
    s.bots[0]["resource_limits_supported"] = true.into();
    s.bots[0]["delivery_supported"] = true.into();
    s.bots[0]["resource_formats"] = json!(["https://docs.example.org/admin/{project}/entries"]);
    s.panel_cache.insert(
        "/connectors?bot=bot".into(),
        json!({"connectors": [
            {"id": "github", "name": "GitHub", "status": "connected"},
            {"id": "gmail", "name": "Gmail", "status": "configured_unverified"}
        ]}),
    );
    select_tab(&mut s, Tab::Access);
    assert!(
        s.actions
            .iter()
            .any(|a| matches!(a, Action::ReadPanel(p) if p == "/team/bots/bot/deployment")),
        "opening Team Bot Access must fetch SSH deployment state even with developer mode off"
    );
    s.panel_cache.insert(
        "/team/bots/bot/deployment".into(),
        json!({"ssh_enabled": true, "can_manage_ssh": true, "available_targets": []}),
    );

    let mut rt = Runtime::new(s, view, (920.0, 2600.0), Env::new(false, 1.0));
    rt.frame(0.0);

    // Team Bot exposes daily_tokens, GitHub governance, and SSH controls without developer mode.
    assert!(rt.find("bot-cap-trigger").is_some());
    assert!(rt.find("bot-follow-pulls").is_some());
    assert!(rt.find("bot-github-repos").is_some());
    assert!(rt.find("bot-ssh-toggle").is_some());

    // Unverified connector renders status inline on the row's trailing side, never a second small line.
    let elements = rt.elements();
    let gmail_title = elements
        .iter()
        .find(|e| e.text.as_deref() == Some("Gmail"))
        .unwrap();
    let unverified = tr("已保存，未通过验证");
    let gmail_status = elements
        .iter()
        .find(|e| e.text.as_deref() == Some(unverified.as_str()))
        .unwrap();
    let mid = |r: [f32; 4]| r[1] + r[3] * 0.5;
    assert!(
        (mid(gmail_title.rect) - mid(gmail_status.rect)).abs() < 2.0
            && gmail_status.rect[0] > gmail_title.rect[0],
        "unverified status must sit inline to the right of title: {:?} vs {:?}",
        gmail_title.rect,
        gmail_status.rect
    );

    // Closed folders row starts with empty summary before loading, then shows count once loaded,
    // including the independently authorized delivery folders.
    let folders_label = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-resource-folders"))
            .and_then(|e| e.label)
            .unwrap()
    };
    assert_eq!(folders_label(&rt), tr("可用资料"));
    tap(&mut rt, "bot-resource-folders");
    assert!(rt.find("bot-resource-files").is_some());
    assert!(rt.find("bot-resource-company").is_some());
    assert!(rt.find("bot-resource-delivery").is_some());
    assert!(
        rt.state
            .bot_details
            .reading
            .contains(&Resource::ResourceOptions("bot".into(), "delivery").path())
    );

    rt.update(|s, _| {
        s.bot_details.reading.clear();
        s.panel_cache.insert(
            Resource::ResourceOptions("bot".into(), "company").path(),
            json!({"source": "company", "revision": 1, "available": true,
                "targets": [{"path": "Docs", "identity": "d1"}], "options": []}),
        );
        s.panel_cache.insert(
            Resource::ResourceOptions("bot".into(), "delivery").path(),
            json!({"source":"delivery","revision":2,"available":true,
                "targets":[{"path":"Copies","identity":"d2"}],"options":[]}),
        );
        s.panel_cache.insert(
            Resource::ResourceOptions("bot".into(), "links").path(),
            json!({"source": "links", "revision": 1, "available": true, "targets": [], "options": []}),
        );
        s.bot_details.resources_open.remove("folders");
    });
    let pending = Resource::ResourceOptions("bot".into(), "files").path();
    rt.update(|s, _| {
        s.bot_details.reading.insert(pending.clone());
    });
    rt.frame(0.0);
    assert!(folders_label(&rt).contains(&tr("加载中")));
    rt.update(|s, _| {
        s.bot_details.reading.remove(&pending);
    });
    rt.frame(0.0);
    let expected_summary = genmubot_client_core::i18n::t("已选 {0} 项", &["2"]);
    assert!(
        folders_label(&rt).contains(&expected_summary),
        "closed folders row must show loaded count summary: {}",
        folders_label(&rt)
    );

    let link = |raw: &str| access::normalize_link(&rt.state, "bot", raw);
    assert_eq!(
        link("https://docs.example.org/admin/my-game-1/entries/").as_deref(),
        Some("https://docs.example.org/admin/my-game-1/entries")
    );
    let report = "https://reports.example.org/summary?region=west";
    assert_eq!(link(report).as_deref(), Some(report));

    rt.update(|s, _| {
        s.bot_details.resources_open.extend(["folders", "links"]);
        s.actions.clear();
    });
    rt.frame(0.0);
    let name_key = "bot-link-edit-bot-name";
    let addr_key = "bot-link-edit-bot-address";
    replace(&mut rt, name_key, "MyGame Wiki");
    replace(&mut rt, addr_key, "mygame");
    tap(&mut rt, "bot-link-save");
    let expected_target = json!({
        "name": "MyGame Wiki",
        "address": "https://docs.example.org/admin/mygame/entries"
    });
    assert!(
        rt.state
            .actions
            .iter()
            .filter_map(operation)
            .any(|a| matches!(
                a,
                BotAction::SetResourceLimit { bot, source: "links", revision: 1, targets }
                    if bot == "bot" && targets == std::slice::from_ref(&expected_target)
            ))
    );
    rt.update(|s, _| {
        let updated = json!({"source": "links", "revision": 2, "available": true,
            "targets": [expected_target], "options": []});
        s.panel_cache.insert(
            Resource::ResourceOptions("bot".into(), "links").path(),
            updated.clone(),
        );
        apply_result(
            s,
            &BotResult {
                resource: Resource::ResourceOptions("bot".into(), "links"),
                value: Value::Null,
                effect: Effect::Updated,
                readback: Some(Ok(updated)),
                refresh_workbench: false,
            },
        );
    });
    assert!(
        !rt.state.edits.contains_key(name_key) && !rt.state.edits.contains_key(addr_key),
        "normalized bare-slug link save must clear the draft after readback"
    );
}

struct TeamAdminSessionHooks;
impl crate::hooks::SessionHooks for TeamAdminSessionHooks {
    fn is_team_admin(&self, _: &State) -> bool {
        true
    }
}
impl crate::hooks::ClientHooks for TeamAdminSessionHooks {
    fn session(&self) -> &dyn crate::hooks::SessionHooks {
        self
    }
}

#[test]
fn team_bot_access_keeps_business_link_and_repo_preview_submit_forms_mutually_exclusive() {
    let mut s = state();
    s.developer = false;
    s.hooks = std::sync::Arc::new(TeamAdminSessionHooks);
    s.boot["team"] = json!({"company": "c1", "user": "owner", "admin": true});
    s.bots[0]["team"] = json!({"role": "admin", "department": "eng"});
    s.bots[0]["resource_limits_supported"] = true.into();
    s.bots[0]["delivery_supported"] = true.into();
    s.bots[0]["resource_formats"] = json!(["https://docs.example.org/admin/{project}/entries"]);
    s.bots[0]["connectors"] = json!(["github"]);
    select_tab(&mut s, Tab::Access);
    s.bot_details.repos_open = true;
    s.bot_details.resources_open.insert("folders");
    s.panel_cache.insert(
        "/connectors?bot=bot".into(),
        json!({"connectors": [
            {"id": "github", "name": "GitHub", "status": "connected"}
        ]}),
    );
    s.panel_cache.insert(
        "/team/bots/bot/deployment".into(),
        json!({"ssh_enabled": true, "can_manage_ssh": true, "available_targets": []}),
    );
    s.panel_cache.insert(
        "/team/project-updates/repositories".into(),
        json!([{"name": "org/web"}]),
    );
    let preview_route = "/team/developer/preview-provider?repo=org%2Fweb";
    let preview_payload = json!({"provider": {"environment": "preview", "host": "preview.example.com", "creator_id": 42}});
    let links_path = Resource::ResourceOptions("bot".into(), "links").path();
    s.panel_cache.insert(
        links_path.clone(),
        json!({"source": "links", "revision": 1, "available": true, "targets": [], "options": []}),
    );

    let mut rt = Runtime::new(s, view, (920.0, 2600.0), Env::new(false, 1.0));
    rt.frame(0.0);

    let preview_save = format!("{preview_route}-save");
    let open_preview = |rt: &mut Runtime<State>| {
        tap(rt, "preview-config-org/web");
        rt.update(|s, _| {
            preview::answered(s, preview_route.into(), Ok(preview_payload.clone()));
        });
        rt.frame(0.0);
    };

    // 1. Expanding empty business links opens its inline Submit form; opening repo preview closes it.
    tap(&mut rt, "bot-resource-links");
    assert!(rt.find("bot-link-save").is_some());
    assert!(rt.find(&preview_save).is_none());

    open_preview(&mut rt);
    assert!(rt.find(&preview_save).is_some());
    assert!(rt.find("bot-link-save").is_none());
    assert!(!rt.state.bot_details.resources_open.contains("links"));

    // 2. Re-expanding empty business links closes the repo preview Submit form.
    tap(&mut rt, "bot-resource-links");
    assert!(rt.find("bot-link-save").is_some());
    assert!(rt.find(&preview_save).is_none());

    // 3. When saved links exist, pressing bot-link-new and preview-config-org/web stay mutually exclusive.
    rt.update(|s, _| {
        s.panel_cache.insert(
            links_path.clone(),
            json!({
                "source": "links",
                "revision": 2,
                "available": true,
                "targets": [{"name": "MyGame Wiki", "address": "https://docs.example.org/admin/mygame/entries"}],
                "options": []
            }),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("bot-remove-link-0").is_some());
    assert!(rt.find("bot-link-new").is_some());
    assert!(rt.find("bot-link-save").is_none());

    open_preview(&mut rt);
    assert!(rt.find(&preview_save).is_some());
    assert!(rt.find("bot-link-save").is_none());

    tap(&mut rt, "bot-link-new");
    assert!(rt.find("bot-link-save").is_some());
    assert!(rt.find(&preview_save).is_none());

    open_preview(&mut rt);
    assert!(rt.find(&preview_save).is_some());
    assert!(rt.find("bot-link-save").is_none());
    assert!(rt.state.bot_details.resources_open.contains("links"));
}
