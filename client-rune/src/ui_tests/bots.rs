//! UI interaction tests: the chat side, links to files, and the new bot dialog.
use super::*;

#[test]
fn the_chat_side_hides_its_terminal_where_the_bot_cannot_open_one() {
    let mut rt = open_rt((1440.0, 900.0), |s| {
        s.developer = true;
        s.backend_session = Some(1);
    });
    rt.tap_key("chat-side-toggle");
    rt.shown(&[
        "chat-side-toggle",
        "chat-side-tab-changes",
        "chat-side-tab-terminal",
    ]);
    rt.tap_key("chat-side-tab-terminal");
    // A backend that can't open a Bot's folder in a shell (Windows, a team) says so at start.
    rt.upd(|s| s.boot["node_capabilities"] = json!({"terminal": false}));
    rt.shown(&["chat-side-toggle", "chat-side-tab-changes"]);
    assert!(rt.no("chat-side-tab-terminal"));
    assert!(
        rt.has("chat-side-body"),
        "the panel falls back to the overview"
    );
    rt.upd(|s| s.boot["node_capabilities"] = json!({"terminal": true}));
    rt.shown(&["chat-side-tab-terminal"]);
}

#[test]
fn the_chat_side_edits_the_current_bots_avatar_and_background() {
    use crate::bot_operations::BotAction;
    use std::path::PathBuf;

    let backgrounds = |s: &State| {
        s.actions
            .iter()
            .filter_map(|action| match action {
                Action::BotOperation(BotAction::SetBackground {
                    bot,
                    file: Some(file),
                }) => Some((bot.clone(), file.clone())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut rt = runtime(state(), (1180.0, 800.0));
    rt.tap_key("chat-side-toggle");
    assert_eq!(rt.state.bot_details.bot.as_deref(), Some("alpha"));
    rt.tap_key("bot-avatar-edit");
    assert!(rt.has("bot-avatar-dialog"));
    rt.clicks(&[
        "bot-avatar-cancel",
        "bot-side-settings",
        "bot-background-choose",
    ]);
    rt.resolve_file_dialog(Some("/tmp/alpha.png".into()))
        .unwrap();
    rt.frame(0.0);
    assert_eq!(
        backgrounds(&rt.state),
        [("alpha".to_owned(), PathBuf::from("/tmp/alpha.png"))]
    );
    rt.clear();

    rt.tap_key("bot-name-edit");
    rt.update(|s, _| s.bot_details.name.replace_text("未保存的名字"));
    rt.clicks(&["bot-background-choose", "bot-details-close", "bot-beta"]);
    assert!(rt.state.chat_side && rt.state.panel.is_none());
    assert_eq!(rt.state.bot_details.bot.as_deref(), Some("beta"));
    assert_eq!(rt.state.bot_details.name.text, "翻译");
    assert!(!rt.state.bot_details.renaming && rt.no("bot-name-input"));
    rt.resolve_file_dialog(Some("/tmp/old-alpha.png".into()))
        .unwrap();
    rt.frame(0.0);
    assert!(backgrounds(&rt.state).is_empty());

    rt.clicks(&["bot-side-settings", "bot-background-choose"]);
    rt.resolve_file_dialog(Some("/tmp/beta.png".into()))
        .unwrap();
    rt.frame(0.0);
    assert_eq!(
        backgrounds(&rt.state),
        [("beta".to_owned(), PathBuf::from("/tmp/beta.png"))]
    );
    rt.clear();
    rt.tap_key("bot-avatar-edit");
    assert_eq!(rt.state.bot_details.avatar.text, "🐱");
    rt.clicks(&["bot-avatar-shape_08", "bot-avatar-save"]);
    let saves: Vec<_> = rt
        .state
        .actions
        .iter()
        .filter_map(|action| match action {
            Action::SaveBot { id, body } => Some((id.as_str(), body)),
            _ => None,
        })
        .collect();
    assert!(matches!(saves.as_slice(), [(id, body)]
        if *id == "beta" && body["avatar_shape"] == "shape_08"));
}

/// The next focus stop is the picture above the name, where a space opens the picker of faces.
#[test]
fn a_rename_given_up_leaves_the_focus_on_the_name() {
    for escape in [false, true] {
        let mut rt = open_rt((1180.0, 800.0), |_| {});
        rt.clicks(&["chat-side-toggle", "bot-name-edit"]);
        assert!(rt.state.bot_details.name.focused);
        if escape {
            key_press(&mut rt, Key::Escape);
        } else {
            rt.tap_key("bot-name-cancel");
        }
        settle_rt(&mut rt);
        assert!(!rt.state.bot_details.renaming && rt.state.chat_side);
        let focus = rt.elements().into_iter().find(|e| e.focused);
        let key = focus.and_then(|e| e.key);
        assert_eq!(key.as_deref(), Some("bot-name-edit"), "{escape}");
    }
}

#[test]
fn the_chat_side_does_not_attach_settings_to_a_chat_only_bot() {
    let mut s = state();
    s.bots[1]["team"] = json!({"department":"sales","department_name":"营业部","role":"member"});
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&["chat-side-toggle", "bot-name-edit"]);
    assert!(rt.state.bot_details.renaming);
    rt.tap_key("bot-beta");
    assert_eq!(rt.state.selected.as_deref(), Some("beta"));
    assert!(rt.state.chat_only() && rt.state.chat_side);
    assert!(rt.state.bot_details.bot.is_none() && !rt.state.bot_details.renaming);
    assert!(rt.no("bot-side-home") && rt.no("bot-background-choose"));
}

#[test]
fn the_chat_side_reads_solid_background_thumbnails_for_its_visible_home() {
    use crate::view::bot_details::background;

    let mut s = state();
    s.glass_mode = "solid".into();
    s.backend_session = Some(7);
    s.bots[0]["background"] = json!("0123456789abcdef");
    s.bots[1]["background"] = json!("fedcba9876543210");
    let mut rt = runtime(s, (1180.0, 800.0));
    let pixels = rune::Pixels::new();
    pixels.set(1, 1, vec![0, 0, 0, 255]);

    assert!(background::next_read(&mut rt.state).is_none());
    rt.tap_key("chat-side-toggle");
    // Conversation overview does not decode solid-theme background thumbnails until Bot settings open.
    assert!(background::next_read(&mut rt.state).is_none());
    rt.tap_key("bot-side-settings");
    assert!(!background::pending(&rt.state));
    let alpha = background::next_read(&mut rt.state).unwrap();
    rt.upd(|s| assert!(background::receive(s, alpha, Ok(pixels.clone()))));
    assert!(rt.has("bot-background-preview") && rt.no("bot-chat-background"));

    rt.tap_key("bot-tab-routines");
    assert!(background::next_read(&mut rt.state).is_none());
    assert!(background::selected(&rt.state).is_none());
    rt.tap_key("bot-tab-profile");
    let late_alpha = background::next_read(&mut rt.state).unwrap();
    rt.clicks(&["bot-details-close", "bot-beta"]);
    assert!(rt.no("bot-background-preview") && rt.has("bot-side-settings"));
    rt.tap_key("bot-side-settings");
    assert!(!background::receive(
        &mut rt.state,
        late_alpha,
        Ok(pixels.clone())
    ));
    let beta = background::next_read(&mut rt.state).unwrap();
    rt.upd(|s| assert!(background::receive(s, beta, Ok(pixels))));
    assert!(rt.has("bot-background-preview"));

    rt.tap_key("bot-details-close");
    assert!(background::next_read(&mut rt.state).is_none());
    assert!(background::selected(&rt.state).is_none());
}

#[test]
fn a_team_bot_checks_development_on_demand_and_hides_a_report_for_the_old_node() {
    for (width, narrow) in [(390.0, true), (1180.0, false)] {
        let mut s = state();
        s.bots[0]["team"] = json!({"role":"member"});
        s.bots[0]["computer"] = json!("assigned-mac");
        s.messages.clear();
        let mut rt = runtime(s, (width, 800.0));
        let button = "bot-development-readiness";
        rt.hidden(&[conversation::MORE_MENU, button]);
        assert_eq!(rt.has("chat-side-toggle"), !narrow);
        rt.upd(|s| s.developer = true);
        if narrow {
            assert!(rt.no("chat-side-toggle"));
            rt.tap_key(conversation::MORE_MENU);
            assert!(rt.no("bot-settings"));
            rt.tap_key(conversation::READINESS_PANEL);
            assert!(rt.has("panel-close"));
        } else {
            rt.tap_key("chat-side-toggle");
            rt.tap_key(button);
        }
        assert!(rt.has(button) && rt.no("bot-tab-access"));
        let path = "/bots/alpha/development-readiness";
        assert_eq!(last_read(&rt), Some(path));
        assert!(rt.state.bot_details.reading.contains(path));
        rt.upd(|s| {
            s.bot_details.reading.remove(path);
            s.put(
                path,
                json!({
                    "status":"checked", "node":{"kind":"server"},"assigned_computer":"assigned-mac",
                    "access":"workspace","github":"connected","repositories":"partial",
                    "tools":[{"name":"python3","installed":false}],
                }),
            );
        });
        assert!(rt.shows("python3"));
        for status in ["仅确认部分仓库", "项目依赖尚未验证。"] {
            assert!(rt.shows(&super::tr(status)));
        }
        rt.upd(|s| s.bots[0]["computer"] = json!("replacement-mac"));
        assert!(!rt.shows("python3"));
        if narrow {
            rt.tap_key("panel-close");
            assert!(rt.no(button) && rt.has(conversation::MORE_MENU));
        }
    }
}

#[test]
fn a_pin_alone_needs_no_group_but_a_saved_fold_can_still_be_opened() {
    let mut s = state();
    s.bots[0]["pinned"] = json!(true);
    let mut rt = runtime(s, (1180., 800.));
    rt.shown(&["bot-alpha", "bot-beta"]);
    rt.hidden(&["group-none"]);
    rt.upd(|s| {
        s.folded_groups.insert("none".into());
    });
    rt.hidden(&["bot-beta"]);
    rt.tap_key("group-none");
    rt.shown(&["bot-beta"]);
    rt.upd(|s| {
        s.groups.push(json!({"id":"work","name":"Work"}));
        s.bots
            .push(json!({"id":"gamma","name":"Gamma","group_id":"work"}));
    });
    rt.shown(&["group-none", "group-work", "bot-gamma"]);
}

#[test]
fn a_single_creation_choice_opens_the_bot_form_directly() {
    for size in [(1180., 800.), (390., 844.)] {
        let mut s = state();
        s.selected = None;
        s.bots[1]["hidden"] = json!(true);
        let mut rt = runtime(s, size);
        rt.tap_key("new-bot");
        rt.shown(&["field-new-bot-name", "create-bot"]);
        rt.hidden(&["bot-add-new", "bot-add-room"]);
        assert!(rt.state.actions.is_empty());
        rt.tap_key("new-bot-cancel");
        rt.upd(|s| s.bots[1]["hidden"] = json!(false));
        rt.tap_key("new-bot");
        rt.shown(&["bot-add-new", "bot-add-room"]);
    }
}

#[test]
fn bot_add_opens_only_a_menu_until_a_creation_action_is_chosen() {
    for size in [(1180., 800.), (390., 844.)] {
        let mut s = state();
        s.selected = None;
        let mut rt = runtime(s, size);
        rt.tap_key("new-bot");
        rt.shown(&["bot-add-new", "bot-add-room"]);
        rt.hidden(&["settings-modal", "modal-shade", "settings-sheet"]);
        assert!(!super::popout::has_sheet(&rt.state));

        key_press(&mut rt, Key::Escape);
        assert_eq!(rt.panel(), None);
        rt.clicks(&["new-bot", "bot-add-new"]);
        assert_eq!(rt.panel(), Some("new-bot"));
        rt.shown(&["field-new-bot-name", "new-bot-cancel"]);
        assert!(rt.no("bot-add-new"));
    }
}

#[test]
fn a_new_bot_half_described_is_there_when_the_dialog_opens_again() {
    let mut rt = runtime(state(), (1180.0, 800.0));
    let open = |rt: &mut Runtime<State>| {
        rt.clicks(&["new-bot", "bot-add-new"]);
        assert_eq!(rt.panel(), Some("new-bot"));
    };
    let words = |rt: &Runtime<State>| {
        ["new-bot-name", "new-bot-purpose"].map(|key| {
            rt.state
                .edits
                .get(key)
                .map_or("", |edit| &edit.text)
                .to_owned()
        })
    };
    open(&mut rt);
    commit_ime(&mut rt, "管家");
    rt.tap_key("field-new-bot-purpose");
    commit_ime(&mut rt, "记账");
    key_press(&mut rt, Key::Escape);
    assert_eq!(rt.panel(), None);
    open(&mut rt);
    assert_eq!(words(&rt), ["管家", "记账"]);
    // The name takes the next words, after those that are there.
    commit_ime(&mut rt, "二号");
    assert_eq!(words(&rt), ["管家二号", "记账"]);
    rt.tap_key("new-bot-cancel");
    open(&mut rt);
    assert_eq!(words(&rt), ["", ""]);
    // A template only looked at leaves nothing behind.
    rt.tap_key("new-bot-template-trigger");
    key_press(&mut rt, Key::Down);
    key_press(&mut rt, Key::Enter);
    assert!(words(&rt).iter().all(|words| !words.is_empty()));
    key_press(&mut rt, Key::Escape);
    open(&mut rt);
    assert_eq!(words(&rt), ["", ""]);
}

#[test]
fn a_bot_s_settings_open_beside_its_chat_and_as_a_sheet_on_a_phone() {
    let mut rt = runtime(state(), (1180.0, 800.0));
    rt.tap_key("chat-side-toggle");
    assert!(rt.state.chat_side && rt.state.panel.is_none());
    assert!(
        rt.has("bot-side-home")
            && rt.has("bot-name-edit")
            && rt.has("bot-side-settings")
            && rt.no("bot-details-delete")
            && rt.no("bot-tab-memory")
    );
    // Inline rename and avatar dialog remain directly reachable on the conversation overview.
    rt.tap_key("bot-name-edit");
    assert!(rt.state.bot_details.renaming && rt.state.bot_details.name.focused);
    assert!(rt.has("bot-name-input") && rt.no("bot-name-edit"));
    rt.upd(|s| s.bot_details.renaming = false);
    rt.tap_key("bot-avatar-edit");
    assert!(rt.has("bot-avatar-dialog"));
    rt.tap_key("bot-avatar-cancel");

    // Bot settings open in a two-column centered card window while keeping the sidebar intact.
    click_chat_action(&mut rt, "bot-settings");
    assert_eq!(rt.panel(), Some("bot-settings"));
    assert!(
        rt.has("settings-modal")
            && rt.has("bot-details-nav")
            && rt.has("bot-nav-avatar")
            && rt.has("bot-tab-profile")
            && rt.has("bot-tab-access")
            && rt.has("bot-tab-channels")
            && rt.has("bot-tab-memory")
            && rt.has("bot-tab-library")
            && rt.has("bot-tab-routines")
            && rt.has("bot-details-page")
    );
    assert!(rect(&rt, "bot-details-page")[0] > rect(&rt, "bot-details-nav")[0]);
    rt.tap_key("bot-details-delete");
    assert!(rt.has("bot-confirmation"));
    rt.tap_key("bot-confirm-cancel");
    assert!(rt.no("bot-confirmation"));

    // Switching categories keeps the left rail visible without multi-level back navigation.
    rt.tap_key("bot-tab-routines");
    assert_eq!(rt.state.bot_details.tab, Some(bot_details::Tab::Routines));
    assert!(rt.has("bot-details-nav") && rt.has("bot-tab-memory") && rt.has("bot-details-page"));
    rt.tap_key("bot-details-close");
    assert!(
        rt.panel().is_none()
            && rt.has("bot-side-home")
            && rt.has("bot-side-settings")
            && rt.no("bot-tab-memory")
            && rt.no("bot-details-delete")
    );
    // Switching Bots keeps the right sidebar on that Bot's clean conversation overview.
    rt.upd(|s| s.select_bot("beta".into()));
    assert!(
        rt.has("bot-side-home")
            && rt.has("bot-side-settings")
            && rt.no("bot-tab-routines")
            && rt.no("bot-details-page")
    );
    rt.tap_key("chat-side-toggle");
    assert!(!rt.state.chat_side && rt.no("chat-side"));

    // With no room beside the chat it stands over the chat's right edge under the top-right toggle.
    let mut rt = runtime(state(), (800.0, 700.0));
    rt.tap_key("chat-side-toggle");
    assert!(rt.has("chat-side-toggle") && rt.no("chat-side-close"));
    let [left, _, width, _] = rect(&rt, "chat-side");
    assert_eq!(left + width, 790.0);

    // The conversation sidebar hugs its compact live content, and clamps 10pt above the window's foot when short.
    for size in [(1180.0, 800.0), (800.0, 700.0)] {
        let mut rt = runtime(state(), size);
        rt.tap_key("chat-side-toggle");
        let [_, top, _, tall] = rect(&rt, "chat-side");
        assert!(top + tall < size.1 - 100.0, "{size:?}: {tall}");
    }
    let mut rt = runtime(state(), (1180.0, 240.0));
    rt.tap_key("chat-side-toggle");
    let [_, top, _, tall] = rect(&rt, "chat-side");
    assert!(top + tall <= 230.0);

    // A phone opens a single-column category list sheet with a back button on sub-pages.
    let mut rt = runtime(state(), (390.0, 800.0));
    click_chat_action(&mut rt, "bot-settings");
    assert_eq!(rt.panel(), Some("bot-settings"));
    assert!(
        !rt.state.chat_side
            && rt.state.bot_details.tab.is_none()
            && rt.has("bot-tab-profile")
            && rt.no("bot-details-nav")
    );
    rt.tap_key("bot-tab-profile");
    assert!(rt.has("bot-details-back"));
    rt.tap_key("bot-details-back");
    assert!(rt.state.bot_details.tab.is_none() && rt.has("bot-tab-profile"));
}

#[test]
fn a_lost_service_says_so_once_above_the_box_with_its_retry() {
    let mut s = state();
    s.ready = false;
    s.status = "公司权限尚未同步，请稍后再试".into();
    s.chat_read_error = Some("公司权限尚未同步，请稍后再试".into());
    // What failed because of the same loss is not a second popup beside the bar.
    s.error = Some("后台连接已结束。".into());
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("error-toast"));
    let [_, bar_y, _, bar_h] = rect(&rt, "chat-read-error");
    let [_, retry_y, _, retry_h] = rect(&rt, "reconnect");
    let [_, box_y, _, _] = rect(&rt, "composer");
    assert!(retry_y >= bar_y && retry_y + retry_h <= bar_y + bar_h);
    assert!(bar_y + bar_h <= box_y, "the bar sits above the box");
    rt.tap_key("reconnect");
    assert!(matches!(last_act(&rt), Some(Action::Refresh)));
}

#[test]
fn the_bots_details_beside_the_chat_say_its_error_once() {
    let mut s = state();
    s.ready = false;
    s.panel = Some("bot-settings".into());
    s.bot_details.bot = Some("alpha".into());
    s.bot_details.tab = Some(bot_details::Tab::Profile);
    s.error = Some("保存失败".into());
    let rt = runtime(s, (1280.0, 860.0));
    rt.shown(&["bot-details-error", "chat-read-error"]);
    assert!(rt.no("error-toast"));
}

#[test]
fn the_bot_settings_navigation_keeps_the_chat_error_visible() {
    let mut rt = runtime(state(), (390.0, 860.0));
    click_chat_action(&mut rt, "bot-settings");
    rt.upd(|s| s.error = Some("无法选择附件".into()));
    rt.shown(&["bot-tab-routines", "error-toast"]);
    assert!(rt.no("bot-details-error"));

    rt.tap_key("bot-tab-routines");
    assert!(rt.has("bot-details-error") && rt.no("error-toast"));

    rt.tap_key("bot-details-back");
    assert!(rt.no("bot-details-error") && rt.has("error-toast"));
}

#[test]
fn a_bot_settings_page_without_the_notice_keeps_the_chat_error_visible() {
    let mut s = state();
    s.panel = Some("bot-settings".into());
    s.bot_details.bot = Some("alpha".into());
    s.bot_details.tab = Some(bot_details::Tab::Profile);
    s.error = Some("保存失败".into());
    s.bot_details
        .errors
        .insert("/bots/beta".into(), "保存失败".into());
    let rt = runtime(s, (1280.0, 860.0));
    rt.shown(&["bot-details-page", "error-toast"]);
    assert!(rt.no("bot-details-error"));
}

#[test]
fn the_side_panel_starts_under_a_windows_window_s_own_buttons() {
    // No caption of ours: level with the panels on the left.
    assert_eq!(side_top(10.0, 0.0, 1.0), 10.0);
    assert_eq!(side_top(34.0, 0.0, 1.0), 34.0);
    // The buttons keep their size whatever the page's zoom.
    assert_eq!(side_top(10.0, 34.0, 1.0), 36.0);
    assert_eq!(side_top(10.0, 34.0, 1.5), 24.0);
}

#[test]
fn sheets_clear_windows_caption_buttons_even_at_the_minimum_window_size() {
    for zoom in [0.8, 1.0, 1.3] {
        let height = 500.0 / zoom;
        let sheet = [0.0, 8.0, 380.0 / zoom, height - 8.0];
        assert_eq!(sheet_below_caption(sheet, height, 0.0, zoom), sheet);
        let [_, top, _, h] = sheet_below_caption(sheet, height, 34.0, zoom);
        assert!((top * zoom - 36.0).abs() < 0.01);
        assert!(((top + h) * zoom - 500.0).abs() < 0.01);
    }
    // A resizable card keeps its bottom margin in a short, wide window.
    let card = [16.0, 16.0, 728.0, 468.0];
    assert_eq!(
        sheet_below_caption(card, 484.0, 34.0, 1.0),
        [16.0, 36.0, 728.0, 448.0],
    );
    let centred = [210.0, 120.0, 760.0, 560.0];
    assert_eq!(sheet_below_caption(centred, 784.0, 34.0, 1.0), centred);
}

#[test]
fn the_model_menu_stays_put_while_the_thinking_level_changes() {
    let mut s = state();
    s.bots[0]["provider"] = json!("codex");
    s.bots[0]["model"] = json!("bot-model");
    s.bots[0]["effort"] = json!("medium");
    s.selected = s.bots[0]["id"].as_str().map(str::to_owned);
    s.put("/providers", json!({"providers":[{
        "id":"codex","name":"Codex","installed":true,"enabled":true,
        "models":[{"id":"bot-model","name":"Bot","efforts":["low","medium","high","xhigh","max"]}]
    }]}));
    // Wide enough that the menu would fit start-aligned under the chip.
    let mut rt = runtime(s, (1600.0, 1000.0));
    rt.tap_key("composer-model");
    settle_rt(&mut rt);
    let menu = rect(&rt, "workbench-menu");
    let chip = rect(&rt, "composer-model");
    assert!(
        (menu[0] + menu[2] - chip[0] - chip[2]).abs() < 0.5,
        "{menu:?} {chip:?}"
    );
    // Let go at the far end: the thumb stays there while the write is on its way.
    let slider = rect(&rt, "model-effort");
    let (x, y) = (slider[0] + slider[2] - 2.0, slider[1] + 12.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(has_action(&rt, |action| matches!(action,
        Action::ChooseModel { body, .. } if body["effort"] == "max")));
    let texts: Vec<String> = all_texts(&rt);
    assert!(texts.iter().any(|t| t == "最高"), "{texts:?}");
    let back = slider[0] + slider[2] / 4.0;
    rt.pointer_down(back, y);
    rt.pointer_move(back, y);
    rt.pointer_up(back, y);
    rt.frame(0.0);
    assert!(matches!(last_act(&rt),
        Some(Action::ChooseModel { body, .. }) if body["effort"] == "medium"));
    rt.pointer_down(x, y);
    rt.pointer_move(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(matches!(last_act(&rt),
        Some(Action::ChooseModel { body, .. }) if body["effort"] == "max"));
    // The chip's words grow with the new level; the menu keeps its right edge on the chip's.
    rt.update(|s, _| s.bots[0]["effort"] = json!("max"));
    settle_rt(&mut rt);
    let moved = rect(&rt, "workbench-menu");
    let grown = rect(&rt, "composer-model");
    assert!(
        (moved[0] + moved[2] - grown[0] - grown[2]).abs() < 0.5,
        "{moved:?} {grown:?}"
    );
    assert_eq!(moved[1], menu[1]);
}

#[test]
fn a_short_message_stays_on_one_line_at_any_zoom() {
    // These sizes used to give the bubble back its words' width a hair short: a line broke.
    for (scale, ui, font) in [
        (1.0, 90.0, 15.0),
        (1.0, 125.0, 16.0),
        (2.0, 120.0, 17.0),
        (2.0, 125.0, 17.0),
    ] {
        let mut s = state();
        s.font_size = font;
        s.ui_size = ui;
        s.messages = vec![
            json!({"id":"1","entry":1,"role":"user","text":"你现在可以做修复之类的工作了吗"}),
            json!({"id":"2","entry":2,"role":"user","text":"ok"}),
        ];
        let mut rt = Runtime::new(s, view, (1280.0, 860.0), Env::new(false, scale));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        settle_rt(&mut rt);
        let heights: Vec<f32> = rt
            .elements()
            .into_iter()
            .filter(|e| e.key.as_deref() == Some("message-bubble"))
            .map(|e| e.rect[3])
            .collect();
        assert!(
            (heights[0] - heights[1]).abs() < 1.0,
            "{scale} {ui} {font}: {heights:?}"
        );
    }
}

#[test]
fn a_bot_s_link_to_a_file_in_its_folder_opens_that_file() {
    use crate::desktop::content::Request;
    let opened = |link: &str| {
        let mut s = state();
        s.bots[0]["project"] = json!("/srv/w/alpha");
        s.bots[1]["project"] = json!("/srv/w/beta");
        open_link(&mut s, link);
        match (s.content, s.actions.last(), s.error) {
            (Some(Request::WorkspaceFile { bot, path, .. }), ..) => format!("open {bot} {path}"),
            (
                _,
                Some(Action::Download(crate::model::DownloadTarget::Workspace {
                    bot, path, ..
                })),
                _,
            ) => {
                format!("download {bot} {path}")
            }
            (_, Some(Action::OpenUrl(url)), _) => format!("url {url}"),
            _ => "nothing".into(),
        }
    };
    assert_eq!(
        opened("/srv/w/alpha/notes/Mac 的 SSH 登录.md"),
        "open alpha notes/Mac 的 SSH 登录.md"
    );
    assert_eq!(
        opened("/srv/w/alpha/src/main.rs:12"),
        "open alpha src/main.rs"
    );
    assert_eq!(opened("file:///srv/w/beta/a.md"), "open beta a.md");
    assert_eq!(
        opened("file:///srv/w/beta/Mac%20SSH.md"),
        "open beta Mac SSH.md"
    );
    assert_eq!(
        opened("file:///srv/w/alpha/src/main.rs:12"),
        "open alpha src/main.rs"
    );
    // A Windows Bot's folder is kept as `\\?\C:\…`; links name it plainly, in any case.
    for link in [
        r"C:\Users\a\bot\notes.md",
        "file:///C:/Users/a/bot/notes.md",
        r"c:\users\A\Bot\notes.md",
    ] {
        let mut s = state();
        s.boot = json!({"platform": "windows"});
        s.bots[0]["project"] = json!(r"\\?\C:\Users\a\bot");
        open_link(&mut s, link);
        assert!(
            matches!(&s.content, Some(Request::WorkspaceFile { path, .. }) if path == "notes.md"),
            "{link}"
        );
    }
    assert_eq!(opened("notes/a.md#L3"), "open alpha notes/a.md");
    // In a group the chat is the room, with no folder: a reply's link is to its member's file.
    let mut s = state();
    s.bots
        .push(json!({"id":"room","members":["alpha","beta"],"project":""}));
    s.selected = Some("room".into());
    open_link_from(&mut s, "notes/a.md", Some("beta"));
    assert!(matches!(&s.content,
        Some(Request::WorkspaceFile { bot, path, .. }) if bot == "beta" && path == "notes/a.md"));
    // Nor does the room's empty folder hold another member's full path.
    s.bots.swap(1, 2);
    s.bots[0]["project"] = json!("/srv/w/alpha");
    s.bots[2]["project"] = json!("/srv/w/beta");
    open_link_from(&mut s, "/srv/w/beta/a.md", Some("alpha"));
    assert!(matches!(&s.content,
        Some(Request::WorkspaceFile { bot, path, .. }) if bot == "beta" && path == "a.md"));
    assert_eq!(opened("./build.tar.gz"), "download alpha build.tar.gz");
    // Outside any Bot's folder, up out of it, or the web: not a Bot's file.
    assert_eq!(opened("/etc/passwd"), "url /etc/passwd");
    assert_eq!(opened("../alpha.md"), "url ../alpha.md");
    assert_eq!(
        opened("https://example.com/a.md"),
        "url https://example.com/a.md"
    );
}

#[test]
fn file_urls_use_the_backends_workspace_paths() {
    use crate::desktop::content::Request;

    let linux_bot = || {
        let mut s = state();
        s.bots[0]["project"] = json!("/srv/w/alpha");
        s
    };
    let mut s = linux_bot();
    open_link(
        &mut s,
        "file:///srv/w/alpha/notes/build%20summary.md:12:3#L12",
    );
    assert!(matches!(&s.content,
        Some(Request::WorkspaceFile { bot, path, name })
            if bot == "alpha" && path == "notes/build summary.md" && name == "build summary.md"));

    for url in [
        "file:///srv/w/alpha-other/notes.md",
        "file:///srv/w/alpha/notes%2F..%2F..%2Foutside.md",
        "file://other.example/srv/w/alpha/notes.md",
        "ftp://other.example/srv/w/alpha/notes.md",
    ] {
        let mut s = linux_bot();
        open_link(&mut s, url);
        assert!(s.content.is_none(), "{url}");
        assert!(matches!(&s.actions[..], [Action::OpenUrl(address)] if address == url));
    }

    // A share's folder is kept canonical, as `\\?\UNC\…`.
    for project in [r"\\files\share\alpha", r"\\?\UNC\files\share\alpha"] {
        for link in [
            "file://files/share/alpha/build.tar.gz",
            r"\\files\share\alpha\build.tar.gz",
        ] {
            let mut s = state();
            s.bots[0]["project"] = json!(project);
            open_link(&mut s, link);
            assert!(
                matches!(&s.actions[..],
                    [Action::Download(crate::model::DownloadTarget::Workspace { bot, path, name })]
                        if bot == "alpha" && path == "build.tar.gz" && name == "build.tar.gz"),
                "{project} {link}"
            );
        }
    }
}

#[test]
fn windows_file_links_match_workspace_case_and_keep_the_boundary() {
    use crate::desktop::content::Request;

    let drive_project = r"\\?\C:\Users\Alice\Bot";
    let windows_bot = |project: &str| {
        let mut s = state();
        s.boot = json!({"platform": "windows"});
        s.bots[0]["project"] = json!(project);
        s
    };
    for (project, link) in [
        (drive_project, r"c:\users\ALICE\bot\Notes\Guide.md"),
        (drive_project, "file:///c:/users/ALICE/bot/Notes/Guide.md"),
        (
            r"\\FILES\Share\Bot",
            "file://files/SHARE/bot/Notes/Guide.md",
        ),
    ] {
        let mut s = windows_bot(project);
        open_link(&mut s, link);
        assert!(
            matches!(&s.content, Some(Request::WorkspaceFile { bot, path, name })
                if bot == "alpha" && path == "Notes/Guide.md" && name == "Guide.md"),
            "{link}"
        );
    }

    for link in [
        "file:///c:/users/ALICE/bot-other/Notes/Guide.md",
        "file:///c:/users/ALICE/bot/Notes%2F..%2F..%2Foutside.md",
    ] {
        let mut s = windows_bot(drive_project);
        open_link(&mut s, link);
        assert!(s.content.is_none(), "{link}");
        assert!(matches!(&s.actions[..], [Action::OpenUrl(address)] if address == link));
    }
}

#[test]
fn unix_file_links_require_matching_workspace_case() {
    use crate::desktop::content::Request;

    // A directory named "C:" can also be part of a Unix path.
    for root in ["/srv/w", "/C:"] {
        let mut s = state();
        s.boot = json!({"platform": "linux"});
        s.bots[0]["project"] = json!(format!("{root}/Alpha"));
        let other_case = format!("file://{root}/alpha/Notes/Guide.md");
        open_link(&mut s, &other_case);
        assert!(s.content.is_none(), "{other_case}");
        assert!(matches!(&s.actions[..], [Action::OpenUrl(address)] if address == &other_case));

        open_link(&mut s, &format!("file://{root}/Alpha/Notes/Guide.md"));
        assert!(
            matches!(&s.content, Some(Request::WorkspaceFile { bot, path, name })
            if bot == "alpha" && path == "Notes/Guide.md" && name == "Guide.md")
        );
    }
}

/// These links are written into messages, so words that are no team never reach the notice.
#[test]
fn a_company_link_opens_its_record_in_its_own_team_and_names_another_one() {
    use crate::hooks::{ClientHooks, CompanyStageHooks, NavigationHooks};

    const TEAM: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const OTHER: &str = "11111111-2222-4333-8444-555555555555";
    struct Records;
    impl ClientHooks for Records {
        fn navigation(&self) -> &dyn NavigationHooks {
            self
        }
    }
    impl NavigationHooks for Records {
        fn company_stage(&self) -> Option<&dyn CompanyStageHooks> {
            Some(self)
        }
    }
    #[rustfmt::skip]
    impl CompanyStageHooks for Records {
        fn open_record(&self, s: &mut State, path: &str) -> bool {
            s.notice = Some(path.into());
            true
        }
        fn available(&self, _: &State) -> bool { unreachable!() }
        fn title(&self, _: &State) -> &'static str { unreachable!() }
        fn waiting_count(&self, _: &State) -> u64 { unreachable!() }
        fn on_opened(&self, _: &mut State) { unreachable!() }
        fn on_closed(&self, _: &mut State) { unreachable!() }
        fn page(&self, _: &State, _: &Kit, _: bool) -> El { unreachable!() }
        fn management_page(&self, _: &State) -> Option<&'static str> { unreachable!() }
        fn manages_providers(&self, _: &State) -> bool { unreachable!() }
        fn open_page(&self, _: &mut State, _: &'static str) { unreachable!() }
        fn overlays(&self, _: &State, _: &Kit, _: &mut Vec<El>) { unreachable!() }
        fn peek_overlay(&self, _: &State, _: &Kit, _: [f32; 2]) -> Option<El> { unreachable!() }
    }

    let pressed = |team: &str| {
        let mut s = State {
            hooks: std::sync::Arc::new(Records),
            ..state()
        };
        s.boot["team"] = json!({"company": TEAM, "user": "tanaka"});
        open_link(&mut s, &format!("genmubot-company:team/{team}/invoice/11"));
        assert!(s.actions.is_empty(), "{team} is no web address");
        let notice = s.edits.get(COMPANY_LINK_NOTICE);
        (s.notice.clone(), notice.map(|edit| edit.text.clone()))
    };
    assert_eq!(pressed(TEAM), (Some("invoice/11".into()), None));
    assert_eq!(
        pressed(OTHER),
        (
            None,
            Some(format!(
                "这条单据链接属于团队 {OTHER}。请切换到该团队后重新打开。"
            ))
        )
    );
    for wrong in [
        "",
        "已停用，请致电 0120",
        "gen12345678",
        &TEAM.replace('-', ""),
        &format!("{{{TEAM}}}"),
        &format!("urn:uuid:{TEAM}"),
        &format!("{TEAM} "),
        &TEAM.replace('a', "g"),
    ] {
        assert_eq!(
            pressed(wrong),
            (None, Some("无法打开这条公司单据链接。".into())),
            "{wrong}"
        );
    }
}

#[test]
fn a_group_reply_file_link_uses_its_speaker_through_the_context_menu() {
    use crate::desktop::content::Request;

    let mut s = state();
    s.bots[1]["project"] = json!("/srv/w/beta");
    s.bots.push(json!({
        "id": "room", "name": "合成群", "members": ["alpha", "beta"], "project": ""
    }));
    s.selected = Some("room".into());
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "assistant", "speaker": "beta",
        "text": "[会议记录](notes/a.md)"
    })];
    let mut rt = runtime(s, (1180.0, 800.0));
    let opened_members_file = |rt: &Runtime<State>| {
        assert!(matches!(&rt.state.content,
            Some(Request::WorkspaceFile { bot, path, name })
                if bot == "beta" && path == "notes/a.md" && name == "a.md"));
    };
    rt.tap_key("notes/a.md");
    opened_members_file(&rt);
    rt.tap_key("content-close");
    assert!(rt.state.content.is_none());

    right_click(&mut rt, "notes/a.md");
    assert_eq!(rt.panel(), Some(context_menu::PANEL));
    rt.tap_key("context-item-0");
    opened_members_file(&rt);
}

#[test]
fn a_bot_delivers_an_attachment_with_room_attribution_outside_the_reply() {
    use crate::presentation::{dialogue_with_models, reply_bubbles};

    let mut s = state();
    s.bots.extend([
        json!({
            "id":"wiki","name":"Wiki","provider":"codex","model":"gpt-current-fixture",
            "avatar_material":"portrait-auto-gpt"
        }),
        json!({"id":"room","name":"Wiki 编辑组","members":["alpha","wiki"]}),
    ]);
    s.selected = Some("room".into());
    let event = |id, kind, data| {
        json!({
            "id":id,"kind":"task_event","task_id":"wiki-turn",
            "task":{"bot_id":"wiki","status":"completed"},
            "event":{"kind":kind,"data":data}
        })
    };
    let entries = [
        json!({"id":1,"kind":"user_message","task_id":"wiki-turn","origin":"room","content":"发一份网页预览"}),
        event(
            2,
            "running",
            json!({"provider":"claude","model":"claude-wiki-fixture"}),
        ),
        event(
            3,
            "bot_file",
            json!({
                "file":{"id":"wiki-html","bot_id":"wiki","filename":"webstore-preview.html"}
            }),
        ),
        event(
            4,
            "output",
            json!({
                "type":"assistant","message":{"id":"words","content":[{"type":"text","text":"预览做好了"}]}
            }),
        ),
        event(5, "completed", json!({})),
    ];
    let (mut rows, models) = dialogue_with_models(&entries);
    for row in &mut rows {
        if row["id"].is_i64() {
            row["entry"] = row["id"].clone();
        }
    }
    s.replace_messages(reply_bubbles(rows, &[], &models));
    let mut rt = runtime(s, (1180.0, 860.0));

    let in_reply = |path: &str| {
        path.contains("message-reply:wiki-turn:0/") && path.contains("message-bubble/")
    };
    let elements = rt.elements();
    let text = elements
        .iter()
        .find(|element| element.text.as_deref() == Some("预览做好了"))
        .expect("reply text");
    let file = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("file-card-wiki-html"))
        .expect("delivered HTML");
    assert!(in_reply(&text.path) && in_reply(&file.path));
    assert!(text.rect[1] < file.rect[1]);
    assert!(rt.has("reply-actions"));
    for key in ["message-head", "message-model", "message-bot-avatar"] {
        assert!(!rt.has(key), "{key}");
    }
    assert!(elements.iter().any(|e| {
        e.key.as_deref() == Some("message-speaker")
            && !e.path.contains("message-bubble/")
            && e.text.as_deref() == Some("Wiki")
    }));
    assert!(!rt.shows("wiki-fixture"));

    let (x, y) = rt.find("file-card-wiki-html").expect("the file card");
    right_tap(&mut rt, x, y);
    assert_eq!(rt.panel(), Some(context_menu::PANEL));
    rt.tap_key("context-item-1");
    assert!(
        matches!(last_act(&rt), Some(Action::Download(crate::model::DownloadTarget::File { bot, id, .. }))
        if bot == "wiki" && id == "wiki-html")
    );
}

fn only_in_chat_side(rt: &Runtime<State>, key: &str) {
    let paths = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.key.as_deref() == Some(key))
        .map(|e| e.path)
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 1, "{key}: {paths:?}");
    let path = &paths[0];
    assert!(
        (path.contains("chat-side/") || path.contains("chat-side-body/"))
            && !path.contains("message-bubble/"),
        "{key}: {path}"
    );
}

fn working_line(rt: &Runtime<State>, task: &str) {
    let row = format!("thinking-{task}/");
    let elements = rt.elements();
    for key in [
        "thinking-avatar",
        "message-working",
        &format!("thinking-speaker-{task}"),
    ] {
        let mut matches = elements
            .iter()
            .filter(|e| !e.exiting && e.key.as_deref() == Some(key));
        let element = matches.next().unwrap_or_else(|| panic!("missing {key}"));
        let path = &element.path;
        assert!(
            path.contains(&row)
                && !path.contains("message-bubble/")
                && !path.contains("message-head/")
                && !path.contains("chat-side/"),
            "{key}: {path}"
        );
        assert!(matches.next().is_none(), "duplicate {key}");
    }
    assert!(!elements.iter().any(|e| {
        !e.exiting
            && e.path.contains("message-bubble/")
            && matches!(
                e.key.as_deref(),
                Some("message-head" | "message-model" | "message-bot-avatar")
            )
    }));
}

#[test]
fn a_note_after_a_live_reply_keeps_work_separate_from_the_message() {
    let mut s = state();
    s.developer = true;
    s.running = true;
    s.thinking = vec![("t1".into(), "alpha".into(), String::new())];
    s.messages = vec![
        json!({"id":7,"entry":7,"role":"assistant","text":"写到一半","task_id":"t1",
               "streaming":true,"created_at":"2026-11-06T12:00:00Z",
               "steps":[["检查配置","in_progress",0,["read"]]],
               "run_steps":[{"kind":"read","text":"查","status":"running"}]}),
        json!({"id":8,"role":"system","origin":"report","from":"前端","text":"做完了",
               "created_at":"2026-11-06T12:01:00Z"}),
    ];
    let mut rt = runtime(s, (1280.0, 900.0));
    assert!(rt.shows("写到一半") && !rt.shows("检查配置"));
    rt.hidden(&["plan-t1", "run-steps-t1-0", "checklist-0-t1"]);
    working_line(&rt, "t1");
    rt.tap_key("chat-side-toggle");
    for key in ["plan-t1-card", "run-steps-t1-0", "checklist-0-t1-item-0"] {
        only_in_chat_side(&rt, key);
    }
    working_line(&rt, "t1");
}

#[test]
fn a_reply_keeps_its_words_and_one_side_summary_across_model_fallback() {
    use crate::presentation::{dialogue_with_models, reply_bubbles};

    let prompt = json!({"id":1,"kind":"user_message","task_id":"t","content":"查一下"});
    let event = |id, kind, data| json!({"id":id,"kind":"task_event","task_id":"t","event":{"kind":kind,"data":data}});
    let words = |id, text| {
        event(
            id,
            "output",
            json!({"type":"item.completed","item":{"type":"agent_message","id":format!("m{id}"),"text":text}}),
        )
    };
    let mut running = event(2, "running", json!({"provider":"codex","model":"gpt-5.5"}));
    running["created_at"] = json!("2026-11-06T12:00:00Z");
    let mut timeline = vec![
        prompt,
        running,
        event(
            10,
            "output",
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"r1","name":"Read","brief":"src/config.rs"}]}}),
        ),
    ];
    let mut s = state();
    s.developer = true;
    s.chat_side = true;
    let mut rt = runtime(s, (1180.0, 880.0));
    let update = |rt: &mut Runtime<State>, entries: &[Value], live| {
        rt.update(|s, _| {
            let (rows, models) = dialogue_with_models(entries);
            s.running = live;
            s.thinking.clear();
            if live {
                s.thinking.push(("t".into(), "alpha".into(), "核对".into()));
            }
            s.replace_messages(reply_bubbles(rows, &s.thinking, &models));
        });
        settle_rt(rt);
    };
    let first = "message-reply:t:0/";
    let second = "message-reply:t:1/";
    update(&mut rt, &timeline, true);
    only_in_chat_side(&rt, "plan-t");
    working_line(&rt, "t");

    timeline.extend([words(3, "第一条进展"), words(4, "第二条进展")]);
    update(&mut rt, &timeline, true);
    for words in ["第一条进展", "第二条进展"] {
        assert!(
            rt.elements().into_iter().any(|e| {
                e.text.as_deref() == Some(words)
                    && e.path.contains(first)
                    && e.path.contains("message-bubble/")
            }),
            "{words}"
        );
    }
    only_in_chat_side(&rt, "plan-t");
    working_line(&rt, "t");
    assert!(rt.elements().iter().any(|e| {
        e.path.contains("thinking-t/")
            && e.key.as_deref() == Some("thinking-model-t")
            && e.text.as_deref() == Some("gpt-5.5")
    }));

    timeline.push(event(
        5,
        "fallback",
        json!({
            "from":"codex","to":"claude","provider":"claude","model":"opus"
        }),
    ));
    update(&mut rt, &timeline, true);
    assert!(rt.shows("第一条进展") && rt.shows("第二条进展"));
    only_in_chat_side(&rt, "plan-t");
    only_in_chat_side(&rt, "plan-t-card");
    working_line(&rt, "t");
    assert!(rt.elements().iter().any(|e| {
        e.path.contains("thinking-t/")
            && e.key.as_deref() == Some("thinking-model-t")
            && e.text.as_deref() == Some("opus")
    }));

    timeline.push(words(7, "备用模型已完成"));
    update(&mut rt, &timeline, false);
    assert!(rt.elements().iter().any(|e| {
        e.text.as_deref() == Some("备用模型已完成")
            && e.path.contains(second)
            && e.path.contains("message-bubble/")
    }));
    // The finished run stays folded in the side panel.
    only_in_chat_side(&rt, "plan-done-t");
    rt.hidden(&[
        "thinking-t",
        "thinking-avatar",
        "thinking-speaker-t",
        "thinking-model-t",
        "message-head",
        "message-model",
        "message-bot-avatar",
        "message-working",
        "plan-t",
        "plan-done-t-card",
    ]);
    rt.tap_key("plan-done-t");
    only_in_chat_side(&rt, "plan-done-t-card");
    only_in_chat_side(&rt, "run-steps-t-0");
    rt.tap_key("plan-done-t");
    assert!(rt.no("plan-done-t-card") && rt.shows("备用模型已完成"));
}

#[test]
fn a_long_code_block_keeps_its_fold_choice_while_its_reply_streams_and_ends() {
    use crate::presentation::{dialogue_with_models, reply_bubbles};

    // Claude-style frames: a 30-line fence streams open, gains a line, then the snapshot,
    // result and completion close the reply. The reply part keeps its anchor's key throughout.
    let lines = |n: usize| {
        (1..=n)
            .map(|i| format!("let line_{i} = {i};\n"))
            .collect::<String>()
    };
    let event = |id, kind, data, status| {
        json!({"id":id,"kind":"task_event","task_id":"t","task":{"id":"t","status":status},
               "event":{"kind":kind,"data":data}})
    };
    let frame = |id, body| {
        event(
            id,
            "output",
            json!({"type":"stream_event","event":body}),
            "running",
        )
    };
    let delta = |id, text: String| {
        frame(
            id,
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
        )
    };
    let update = |rt: &mut Runtime<State>, entries: &[Value]| {
        rt.update(|s, _| {
            let (rows, models) = dialogue_with_models(entries);
            s.replace_messages(reply_bubbles(rows, &[], &models));
        });
        settle_rt(rt);
    };
    // The reply part holding the block: the id its key is made of, and whether it streams.
    let part = |rt: &Runtime<State>| {
        let reply = rt.state.messages.iter().find(|m| m["parts"].is_array());
        let part = &reply.expect("the reply")["parts"][0];
        (part["id"].clone(), part["streaming"] == true)
    };
    for developer in [false, true] {
        let mut timeline = vec![
            json!({"id":1,"kind":"user_message","task_id":"t","content":"Write it"}),
            frame(2, json!({"type":"message_start","message":{"id":"m"}})),
            frame(
                3,
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            ),
            delta(4, format!("Example:\n\n```rust\n{}", lines(30))),
        ];
        let mut s = state();
        s.developer = developer;
        let mut rt = runtime(s, (1180.0, 1600.0));
        update(&mut rt, &timeline);
        let (anchor, streaming) = part(&rt);
        assert!(streaming);
        assert!(!rt.has("code-expand-1"));
        assert!(rt.has("code-fold-1"));
        rt.tap_key("code-fold-1");
        assert!(rt.has("code-expand-1"));

        timeline.push(delta(5, "let line_31 = 31;\n".into()));
        update(&mut rt, &timeline);
        assert_eq!(part(&rt), (anchor.clone(), true));
        assert!(
            rt.has("code-expand-1"),
            "developer {developer}, after a chunk"
        );

        let text = format!("Example:\n\n```rust\n{}```", lines(31));
        let snapshot = json!({"type":"assistant","message":{"id":"m","content":[{"type":"text","text":text}]}});
        let result = json!({"type":"result","subtype":"success","result":text});
        timeline.extend([
            event(6, "output", snapshot, "running"),
            event(7, "output", result, "running"),
            event(8, "completed", json!({}), "completed"),
        ]);
        update(&mut rt, &timeline);
        assert_eq!(part(&rt), (anchor, false));
        assert!(rt.has("code-expand-1"), "developer {developer}, finished");
        assert_eq!(rt.state.collapsed_code.len(), 1);
    }
}

#[test]
fn a_run_s_changes_and_duration_share_a_side_summary_with_the_diff() {
    let mut s = state();
    s.developer = true;
    s.messages = vec![
        json!({"id":1,"role":"assistant","text":"改好了","task_id":"t1",
            "activity":{"elapsed_secs":72,"finished":true}}),
        json!({"id":2,"role":"changes","task_id":"t1","files":[
            {"path":"a.txt","before":"x","after":"y","added":2,"removed":1,
             "diff":"@@ -10,3 +10,4 @@\n keep\n-x\n+y\n+z\n tail\n"}]}),
    ];
    let mut rt = runtime(s, (1280.0, 860.0));
    rt.hidden(&["plan-done-t1", "changes-t1"]);
    assert!(rt.shows("改好了") && !rt.shows("用时"));
    rt.tap_key("chat-side-toggle");
    for key in ["plan-done-t1", "changes-t1"] {
        only_in_chat_side(&rt, key);
        assert!(has_key_in(&rt, key, "plan-done-t1-summary/"));
    }
    assert!(rt.shows("用时 1 分 12 秒"));
    rt.tap_key("changes-t1");
    // The code has its own tab, where a single changed file opens directly to its diff.
    assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Changes);
    only_in_chat_side(&rt, "side-changes-t1-a.txt");
    // The gutter numbers each side from the hunk's header: -x was old line 11, +y new line 11.
    let numbers = |rt: &Runtime<State>, line: &str| {
        let y = el_text_rect(&rt.elements(), line)[1];
        let mut found: Vec<(f32, String)> = rt
            .elements()
            .into_iter()
            .filter(|e| e.path.contains("chat-side/") && (e.rect[1] - y).abs() < 1.0)
            .filter_map(|e| Some((e.rect[0], e.text?)))
            .filter(|(_, t)| t.chars().all(|c| c.is_ascii_digit()))
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, t)| t).collect::<Vec<_>>()
    };
    assert_eq!(numbers(&rt, " keep"), ["10", "10"]);
    assert_eq!(numbers(&rt, "-x"), ["11", ""]);
    assert_eq!(numbers(&rt, "+y"), ["", "11"]);
    assert_eq!(numbers(&rt, "+z"), ["", "12"]);
    assert_eq!(numbers(&rt, " tail"), ["12", "13"]);
    rt.tap_key("side-changes-t1-a.txt");
    assert!(!rt.has_text("+y"));

    // Normal mode keeps file diffs separate from delivered results.
    rt.upd(|s| s.developer = false);
    assert!(rt.has("plan-done-t1") && rt.no("changes-t1"));
    rt.upd(|s| {
        s.messages[1]["result"] =
            json!({"delivered":[{"id":"sent-report","bot_id":"alpha","filename":"report.txt"}]});
    });
    assert!(rt.shows("本轮结果") && !rt.has_text("改了 1 个文件"));
    rt.tap_key("changes-t1");
    only_in_chat_side(&rt, "changes-t1-delivered-sent-report");
    assert!(rt.no("changes-t1-a.txt") && !rt.shows("+y"));
}

#[test]
fn a_settled_list_is_named_only_where_no_question_heads_its_turn() {
    let mut s = state();
    (s.developer, s.chat_side) = (true, true);
    s.messages = vec![
        json!({"id":1,"role":"assistant","text":"好了","task_id":"t1",
            "steps":[["查","completed",3,[]]],"activity":{"elapsed_secs":72,"finished":true}}),
    ];
    let mut rt = runtime(s, (1280.0, 860.0));
    let named = format!("{} 1/1", tr("任务清单"));
    assert!(rt.has_text(&named));
    rt.upd(|s| {
        s.messages.insert(
            0,
            json!({"id":0,"role":"user","text":"收尾","task_id":"t1"}),
        )
    });
    assert!(rt.has_text("1/1") && !rt.has_text(&named));
    assert!(rt.shows("1 分 12 秒") && !rt.shows("用时"));
}

#[test]
fn a_run_s_changes_checks_and_deliveries_open_in_the_desktop_and_phone_side_panel() {
    let made = || {
        let mut s = state();
        s.developer = true;
        s.messages = vec![
            json!({"id":1,"role":"assistant","text":"改好了","task_id":"t1"}),
            json!({"id":2,"role":"changes","task_id":"t1","files":[
                {"path":"a.txt","before":"x","after":"y","added":1,"removed":1,"diff":"-x\n+y\n"},
                {"path":"b.txt","before":"x","after":"y","added":1,"removed":1,"diff":"-x\n+z\n"}
            ],"result":{
                "delivered":[{"id":"sent-report","bot_id":"alpha","filename":"report.txt"}],
                "pulls":[{"url":"https://github.com/acme/client/pull/25"}],
                "checks":[{"command":"cargo test","passed":false,"exit_code":101}]
            }}),
        ];
        s
    };
    for size in [(1280.0, 860.0), (390.0, 780.0)] {
        let mut rt = runtime(made(), size);
        rt.hidden(&["changes-t1", "changes-t1-failure", "changes-t1-revert"]);
        assert!(rt.shows("改好了"));
        rt.tap_key("chat-side-toggle");
        only_in_chat_side(&rt, "changes-t1-failure");
        rt.hidden(&["changes-t1-revert", "changes-t1-check-0"]);
        rt.tap_key("changes-t1");
        // The Code tab where there is room for one, else in place.
        let list = if size.0 > 1000.0 {
            "side-changes-t1"
        } else {
            "changes-t1"
        };
        for part in ["a.txt", "revert", "check-0"] {
            only_in_chat_side(&rt, &format!("{list}-{part}"));
        }
        assert!(rt.shows("cargo test"));
        // Two files: each opens its own code.
        assert!(!rt.shows("+y") && !rt.shows("+z"));
        rt.tap_key(&format!("{list}-b.txt"));
        assert!(!rt.shows("+y") && rt.shows("+z"));
        rt.tap_key(&format!("{list}-delivered-sent-report"));
        assert!(
            matches!(rt.state.content.as_ref(), Some(crate::content_host::Request::File{bot,id,name})
            if bot=="alpha" && id=="sent-report" && name=="report.txt")
        );
    }
    let mut rt = runtime(made(), (1280.0, 860.0));
    rt.clicks(&[
        "chat-side-toggle",
        "changes-t1",
        "side-changes-t1-pull-acme/client-25",
    ]);
    assert_eq!(rt.panel(), Some("pull-card"));

    // The task list beside the chat folds.
    let mut s = made();
    s.chat_side = true;
    s.messages
        .push(json!({"role":"plan","task_id":"t1","steps":[["查","completed",3,[]]]}));
    let mut rt = runtime(s, (1280.0, 860.0));
    only_in_chat_side(&rt, "checklist-0-t1");
    rt.tap_key("chat-side-plan");
    assert!(rt.has("chat-side-plan") && rt.no("checklist-0-t1"));
    rt.tap_key("chat-side-plan");
    rt.tap_key("checklist-0-t1");
    only_in_chat_side(&rt, "checklist-0-t1-item-0");

    let mut s = made();
    s.messages[1].as_object_mut().unwrap().remove("files");
    let mut rt = runtime(s, (390.0, 780.0));
    rt.clicks(&["chat-side-toggle", "changes-t1"]);
    assert!(rt.has("changes-t1-check-0") && rt.no("changes-t1-revert"));
}

#[test]
fn a_deleted_app_widget_can_be_added_back_from_the_plus_menu() {
    let mut s = state();
    s.developer = true;
    s.boot = json!({"connectors":[
        {"id":"github","status":"connected"},
        {"id":"calendar","status":"connected"},
        {"id":"notion","status":"configured_unverified"},
        {"id":"gmail","status":"connected"}
    ]});
    s.islands = vec![
        json!({"id":"gh","kind":"github","name":"GitHub"}),
        json!({"id":"cal","kind":"calendar","name":"日历"}),
        json!({"id":"no","kind":"notion","name":"Notion"}),
    ];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("island-add");
    for kind in ["github", "calendar", "notion"] {
        assert!(rt.no(&format!("island-add-{kind}")), "{kind}: one each");
    }
    let mut s = state();
    s.developer = true;
    s.boot = rt.state.boot.clone();
    s.backend_session = Some(7);
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("island-add");
    for kind in ["github", "calendar", "notion"] {
        assert!(rt.has(&format!("island-add-{kind}")), "{kind} comes back");
    }
    rt.tap_key("island-add-github");
    assert!(matches!(last_act(&rt),
        Some(Action::CreateConnectorIsland(kind)) if kind == "github"));
    rt.upd(|s| {
        s.islands = vec![json!({"id":"gh2","kind":"github","name":"GitHub"})];
        s.boot["connectors"][2]["status"] = json!("disconnected");
        super::island_dock::sync(s);
    });
    assert!(rt.no("island-pane-gh2"), "the list alone cannot open it");
    rt.upd(|s| {
        let added = |session| crate::controller::UiApply::connector_added(session, "github".into());
        assert!(!added(6).run(s, &mut rune::Tx::default()));
        assert!(added(7).run(s, &mut rune::Tx::default()));
    });
    assert!(rt.has("island-pane-gh2"), "the widget is back");
    let mut rt = open_rt((1180.0, 800.0), |s| s.boot = rt.state.boot.clone());
    rt.tap_key("island-add");
    assert!(rt.no("island-add-github"), "GitHub is for developer mode");
    assert!(rt.no("island-add-notion"), "Notion is signed out");
    assert!(rt.has("island-add-calendar"));
}

#[test]
fn the_selection_bar_follows_its_words_as_the_chat_scrolls() {
    let mut s = state();
    s.messages = (0..40)
        .map(|i| json!({"id": format!("m{i}"), "role": "assistant", "text": format!("words{i} 第{i}条")}))
        .collect();
    let mut rt = runtime(s, (1000.0, 700.0));
    let words = double_click_text(&mut rt, "words35 第35条");
    let bar = selection_bar_at(&rt).unwrap();
    assert_eq!(bar[1] + bar[3], words[1] - 6.0);
    rt.wheel(words[0], words[1] + 40.0, 100.0);
    for _ in 0..30 {
        rt.frame(0.016);
    }
    let [_, top, ..] = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some("words35 第35条"))
        .unwrap()
        .rect;
    assert!(top > words[1] + 50.0, "the chat scrolled");
    let bar = selection_bar_at(&rt).unwrap();
    assert!((bar[1] + bar[3] - (top - 6.0)).abs() < 1.0, "{bar:?} {top}");
}

/// How the new-bot dialog at text `size` misses hugging its fields: cut off, or too much room.
fn new_bot_misfit(size: f32, team: bool) -> Option<String> {
    let rect = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect
    };
    let mut s = state();
    s.panel = Some("new-bot".into());
    s.font_size = size;
    if team {
        s.ed(crate::view::panels::TEAM_BOT, "on");
    }
    let rt = runtime(s, (1180.0, 900.0));
    let (shown, body) = (
        rect(&rt, "settings-page-scroll")[3],
        rect(&rt, "panel-body")[3],
    );
    (body > shown || shown - body >= 24.0)
        .then(|| format!("text {size}, team {team}: {body} in {shown}"))
}

#[test]
fn the_new_bot_dialog_fits_its_fields_without_scrolling() {
    for size in [12.0, 14.0, 17.0, 20.0] {
        assert_eq!(new_bot_misfit(size, false), None);
        assert_eq!(new_bot_misfit(size, true), None);
    }
}

mod localization_tests {
    use super::*;

    /// Long labels wrap to more lines than Chinese ones do.
    #[test]
    #[ignore = "switches the whole process's language; run alone: cargo test --lib localization_tests -- --ignored --test-threads=1"]
    fn the_new_bot_dialog_fits_its_fields_in_long_label_languages() {
        let mut misfits = Vec::new();
        for lang in ["en", "de", "fr", "es", "ru", "pt", "it"] {
            genmubot_client_core::i18n::set_language(lang);
            for size in [14.0, 20.0] {
                for team in [false, true] {
                    misfits.extend(new_bot_misfit(size, team).map(|m| format!("{lang} {m}")));
                }
            }
        }
        genmubot_client_core::i18n::set_language("zh");
        assert!(misfits.is_empty(), "{misfits:?}");
    }
}

/// Over the Bot's face the pencil is just there, not growing in.
#[test]
fn the_avatar_pencil_shows_at_once() {
    let mut rt = runtime(state(), (1180.0, 800.0));
    rt.tap_key("chat-side-toggle");
    settle_rt(&mut rt);
    let (x, y) = rt.find("bot-avatar-edit").unwrap();
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    let (rect, opacity) = rt.presented("bot-avatar-pencil").expect("the pencil");
    assert_eq!(([rect[2], rect[3]], opacity), ([24.0, 24.0], 1.0));
}

#[test]
fn a_run_quiet_for_ten_minutes_says_it_may_be_stuck_with_stop_at_hand() {
    let mut s = state();
    s.running = true;
    s.thinking = vec![("task-1".into(), "alpha".into(), String::new())];
    let now = chrono::Utc::now().timestamp_millis();
    s.task_clock_ms = now;
    s.task_heard.insert("task-1".into(), now - 60_000);
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(
        rt.has("message-working") && rt.no("message-quiet"),
        "a minute is no worry"
    );
    rt.upd(|s| {
        s.task_heard.insert("task-1".into(), now - 12 * 60_000);
    });
    assert!(rt.has("message-quiet"));
    // A synthetic pending approval card (empty top-level task_id, matching action.task_id) suppresses the quiet warning.
    rt.upd(|s| {
        s.messages.push(json!({
            "id": 99,
            "role": "approval",
            "task_id": "",
            "action": {"id": "act-1", "task_id": "task-1", "status": "pending", "connector": "permission"}
        }));
    });
    rt.hidden(&["message-quiet", "thinking-task-1", "message-working"]);
    rt.upd(|s| {
        s.messages.pop();
    });
    assert!(rt.has("message-quiet"));
    rt.tap_key("message-quiet-stop");
    assert!(matches!(last_act(&rt), Some(Action::Stop(task)) if task == "task-1"));
}

/// "‹ 2/3 ›" under the newest reply shows the answers beside the one drawn.
#[test]
fn the_newest_reply_switches_between_its_answers() {
    let mut s = state();
    s.messages = vec![
        json!({"id":1,"entry":1,"role":"user","text":"问","task_id":"b","task_status":"completed","answers":["a","b","c"]}),
        json!({"id":2,"entry":2,"role":"assistant","text":"答","task_id":"b","task_status":"completed"}),
    ];
    let sent = crate::composition::SendSnapshot::retry(
        crate::composition::Scope::new(0, "alpha", None),
        &json!({"id":1,"kind":"user_message","content":"问"}),
    )
    .unwrap();
    s.retry_sources.insert("b".into(), sent);
    let mut rt = runtime(s, (1180.0, 800.0));
    for (key, answer) in [("previous", "a"), ("next", "c")] {
        rt.clear();
        rt.tap_key(&format!("message-answer-{key}"));
        assert!(matches!(
            last_act(&rt),
            Some(Action::ShowAnswer(show)) if show.task == "b" && show.answer == answer
        ));
    }
    // At either end there is nothing further that way.
    rt.upd(|s| s.messages[0]["answers"] = json!(["b", "c"]));
    rt.clear();
    rt.tap_key("message-answer-previous");
    assert!(rt.state.actions.is_empty());
    for only in [json!(["b"]), Value::Null] {
        rt.upd(|s| s.messages[0]["answers"] = only);
        assert!(!rt.has("message-answers"));
    }
    rt.upd(|s| {
        s.messages[0]["answers"] = json!(["a", "b"]);
        s.running = true;
    });
    assert!(!rt.has("message-answers"));
}

/// The arrows stand once under the newest turn however it ended, on the rows the app makes of it,
/// and only while the server offers its versions.
#[test]
fn an_unfinished_new_answer_keeps_the_old_one_in_reach() {
    let entry = |id: i64, kind: &str, event: Value| {
        json!({"id":id,"cursor":id,"kind":kind,"origin":"user","task_id":"b","content":"Ask",
            "event":event,"created_at":"2026-12-24T00:00:00Z"})
    };
    let event = |id: i64, kind: &str, data: Value| {
        let event = json!({"id":id,"task_id":"b","kind":kind,"data":data});
        entry(id, "task_event", event)
    };
    let words = json!({"type":"item.completed","item":{"type":"agent_message","text":"words"}});
    for status in ["completed", "failed", "stopped", "interrupted"] {
        for (started, said, offered) in [
            (true, true, true),
            (true, false, true),
            (false, false, true),
            (true, true, false),
        ] {
            let mut entries = vec![entry(1, "user_message", Value::Null)];
            if started {
                entries.push(event(2, "running", json!({"provider":"codex"})));
            }
            if said {
                entries.push(event(3, "output", words.clone()));
            }
            entries.push(event(4, status, json!({"message":"why"})));
            let tasks = [(
                "b".to_owned(),
                json!({"id":"b","bot_id":"alpha","status":status}),
            )];
            let answers = if offered {
                json!(["a", "b"])
            } else {
                json!([])
            };
            let mut s = state();
            s.messages = crate::controller::prepare_chat_from_parts(
                &entries,
                Vec::new(),
                Some(&tasks.into()),
                json!({"answers":answers}),
                Some((false, Vec::new())),
                false,
                4,
            )
            .messages;
            let sent = crate::composition::SendSnapshot::retry(
                crate::composition::Scope::new(0, "alpha", None),
                &json!({"id":1,"kind":"user_message","content":"Ask"}),
            )
            .unwrap();
            s.retry_sources.insert("b".into(), sent);
            let mut rt = runtime(s, (1180.0, 800.0));
            let case = format!(
                "{status}, started {started}, said {said}: {:?}",
                rt.state.messages
            );
            assert_eq!(rt.has("message-answers"), offered, "{case}");
            if offered {
                rt.clear();
                rt.tap_key("message-answer-previous");
                assert!(
                    matches!(
                        last_act(&rt),
                        Some(Action::ShowAnswer(show)) if show.task == "b" && show.answer == "a"
                    ),
                    "{case}"
                );
            }
        }
    }
}

#[test]
fn the_latest_turn_can_be_edited_or_its_reply_regenerated() {
    let mut s = state();
    s.messages = vec![
        json!({"id":1,"entry":1,"role":"user","text":"原来的问题","task_id":"t","task_status":"completed"}),
        json!({"id":2,"entry":2,"role":"assistant","text":"回答","task_id":"t","task_status":"completed"}),
    ];
    let conversation = crate::composition::Conversation::new("alpha", None);
    let snapshot = crate::composition::SendSnapshot::retry(
        crate::composition::Scope::new(0, "alpha", None),
        &json!({"id":1,"kind":"user_message","content":"原来的问题","mentions":{"plugins":["github"]}}),
    )
    .unwrap();
    s.retry_sources.insert("t".into(), snapshot);
    // An unsent draft with its own plugin must survive editing & cancelling cleanly.
    s.composer = TextEdit::new("新的未发送草稿");
    s.composition
        .set_mentions(
            conversation.clone(),
            Some(crate::composition::Mentions {
                plugins: Some(vec!["slack".into()]),
                ..Default::default()
            }),
        )
        .unwrap();
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("message-regenerate-2");
    assert!(matches!(
        last_act(&rt),
        Some(Action::RetrySnapshot(sent)) if sent.replaces.as_deref() == Some("t")
    ));
    rt.clear();
    hover(&mut rt, "message-bubble");
    rt.tap_key("message-edit-1");
    // Loaded cleanly without mixing into the unsent draft, and original turn is NOT deleted yet.
    assert_eq!(rt.state.composer.text, "原来的问题");
    assert!(rt.state.actions.is_empty());
    let refs = rt.state.composition.references(&conversation);
    assert_eq!(
        refs.mentions.and_then(|m| m.plugins),
        Some(vec!["github".to_owned()])
    );
    // Cancelling restores the prior draft and its plugin, leaving the original turn intact.
    assert!(rt.has("cancel-edit-turn"));
    rt.tap_key("cancel-edit-turn");
    assert_eq!(rt.state.composer.text, "新的未发送草稿");
    assert_eq!(
        rt.state
            .composition
            .references(&conversation)
            .mentions
            .and_then(|m| m.plugins),
        Some(vec!["slack".to_owned()])
    );
    assert!(rt.state.actions.is_empty());
    // Editing and sending emits Action::Send carrying snapshot.replaces == Some("t").
    hover(&mut rt, "message-bubble");
    rt.tap_key("message-edit-1");
    rt.update(|s, _| {
        s.composer = TextEdit::new("修改后的问题");
        s.queue_send();
    });
    assert!(matches!(
        last_act(&rt),
        Some(Action::Send { sent, snapshot, .. }) if sent == "修改后的问题" && snapshot.replaces.as_deref() == Some("t")
    ));
    // Collaborations never offer edit_turn on user messages.
    rt.upd(|s| {
        s.cancel_edit_turn();
        s.bots[0]["members"] = json!(["alpha"]);
    });
    hover(&mut rt, "message-bubble");
    assert!(rt.no("message-edit-1"));
}

#[test]
fn chat_header_avatar_leads_to_the_current_bot_on_desktop_and_phone() {
    // A wide window has Overview to show the Bot in, and its settings are one key on from there.
    let mut wide = open_rt((1180., 800.), |s| s.avatars_bot = false);
    wide.tap_key("chat-bot-avatar");
    assert!(wide.state.chat_side && wide.panel().is_none());
    wide.tap_key("bot-side-settings");
    assert_eq!(wide.panel(), Some("bot-settings"));
    for size in [(320., 700.), (390., 844.)] {
        let mut rt = open_rt(size, |s| s.avatars_bot = false);
        let [x, y, w, h] = rect(&rt, "chat-bot-avatar");
        let [sx, sy, sw, sh] = rect(&rt, "chat-side-toggle");
        assert!((sx - x - w).abs() <= 4. && y == sy && w == sw && h == sh);
        rt.tap_key("chat-bot-avatar");
        assert_eq!(rt.panel(), Some("bot-settings"));
        assert_eq!(rt.state.bot_details.bot.as_deref(), Some("alpha"));
        assert!(!rt.state.chat_side);
    }
}

#[test]
fn chat_header_avatar_tracks_the_model_and_respects_team_access() {
    let mut rt = open_rt((1180., 800.), |s| {
        s.bots[0]["avatar_material"] = json!("portrait-auto-deepseek");
        s.bots[0]["provider"] = json!("claude");
        s.bots[0]["vendor"] = json!("deepseek");
        s.bots[0]["model"] = json!("deepseek-v4-pro");
        s.bots[1]["team"] = json!({"role":"member"});
    });
    let portrait = |rt: &Runtime<State>, key: &str| {
        rt.elements().iter().any(|e| {
            !e.exiting && e.path.contains("chat-bot-avatar/") && e.key.as_deref() == Some(key)
        })
    };
    assert!(portrait(&rt, "ai-portrait-deepseek"));
    rt.upd(|s| {
        s.bots[0]["vendor"] = json!("anthropic");
        s.bots[0]["model"] = json!("claude-opus-4");
    });
    assert!(portrait(&rt, "ai-portrait-claude"));
    rt.clicks(&["bot-beta", "chat-bot-avatar"]);
    assert!(rt.state.chat_side && rt.no("bot-side-settings"));
    assert!(!portrait(&rt, "ai-portrait-claude"));
    rt.upd(|s| s.bots[1]["team"]["role"] = json!("admin"));
    rt.tap_key("bot-side-settings");
    assert_eq!(rt.panel(), Some("bot-settings"));
    assert_eq!(rt.state.bot_details.bot.as_deref(), Some("beta"));
}

#[test]
fn the_side_panel_and_more_keys_share_the_window_toolbar() {
    let mut rt = runtime(state(), (1180.0, 800.0));
    let inside = |outer: [f32; 4], inner: [f32; 4]| {
        inner[0] >= outer[0]
            && inner[1] >= outer[1]
            && inner[0] + inner[2] <= outer[0] + outer[2]
            && inner[1] + inner[3] <= outer[1] + outer[3]
    };
    let tools = rect(&rt, "chat-tools");
    assert!(rt.no(conversation::THREAD_MENU));
    for key in [
        "chat-bot-avatar",
        "chat-side-toggle",
        conversation::MORE_MENU,
    ] {
        assert!(inside(tools, rect(&rt, key)), "{key} in the toolbar");
    }
    assert!(
        (tools[0] + tools[2] - (1180.0 - 10.0)).abs() <= 1.0,
        "{tools:?}"
    );
    assert!(tools[1] < 10.0, "{tools:?}");
    assert!(tools[1] + tools[3] <= rect(&rt, "chat-scroll")[1]);
    // They still work from there, and the side panel opens under the corner.
    rt.tap_key("chat-side-toggle");
    assert!(rt.state.chat_side);
    let side = rect(&rt, "chat-side");
    let tools = rect(&rt, "chat-tools");
    assert!(side[1] >= tools[1] + tools[3], "{side:?} under {tools:?}");
    let picker = rect(&rt, conversation::THREAD_MENU);
    let name = rect(&rt, "bot-name-edit");
    assert!(inside(side, picker) && picker[1] >= name[1] + name[3]);
    rt.tap_key(conversation::MORE_MENU);
    assert_eq!(rt.panel(), Some(conversation::MORE_MENU));
}

/// A phone's workbench starts below the status bar, and positions are read from the window's top.
#[test]
fn the_conversation_drawer_hangs_from_its_key_inside_a_phones_safe_area() {
    const SAFE: [f32; 2] = [0.0, 59.0];
    fn phone(s: &State, cx: &mut Cx<State>) -> El {
        let k = crate::theme::with_system(s, false);
        let size = [390.0, 785.0];
        let canvas = el()
            .absolute(SAFE[0], SAFE[1])
            .size(size[0], size[1])
            .child(
                el().key("chat-side-toggle")
                    .absolute(340.0, 8.0)
                    .size(32.0, 32.0),
            )
            .children(menu_layer(s, &k, size, 1.0, SAFE, cx, true));
        el().w_full().h_full().child(canvas)
    }
    let mut s = state();
    s.panel = Some(conversation::THREAD_MENU.into());
    let mut rt = Runtime::new(s, phone, (390.0, 844.0), Env::new(false, 1.0));
    rt.frame(0.0);
    settle_rt(&mut rt);
    let [_, key, _, height] = rect(&rt, "chat-side-toggle");
    assert_eq!(rect(&rt, "workbench-menu")[1], key + height + 6.0);
}

/// The toolbar never runs over the Bot list, and has every key in the narrowest wide window.
#[test]
fn the_toolbar_stands_right_of_the_bot_list_with_every_key() {
    for width in [800.0, 1000.0, 1440.0] {
        let rt = open_rt((width, 800.0), |s| {
            fixtures::chat_dev_corner(s);
            s.backend_session = Some(1);
            s.threads = vec![json!({"id":"saved","title":"本周计划","pending_approvals":3})];
        });
        rt.shown(&[
            "chat-side-toggle",
            conversation::CONTEXT_MENU,
            "chat-side-tab-changes",
            "chat-side-tab-terminal",
            conversation::MORE_MENU,
        ]);
        let (tools, list) = (rect(&rt, "chat-tools"), rect(&rt, "sidebar"));
        assert!(
            tools[0] >= list[0] + list[2] && tools[0] + tools[2] <= width - 9.0,
            "{width}: {tools:?} right of {list:?}"
        );
    }
}

#[test]
fn everyone_sees_the_context_ring_and_only_developers_the_repository() {
    let mut plain = open_rt((1440.0, 900.0), |s| {
        fixtures::chat_dev_corner(s);
        s.developer = false;
    });
    assert!(plain.has(conversation::CONTEXT_MENU) && plain.has("chat-side-toggle"));
    assert!(plain.no("chat-side-tab-changes") && plain.no("dev-capsule-pull"));
    plain.tap_key(conversation::CONTEXT_MENU);
    assert_eq!(
        plain.state.chat_side_tab,
        crate::model::ChatSideTab::Context
    );
    // Outside developer mode the docked-shell sync keeps it there.
    crate::view::panels::screen::sync_docked(&mut plain.state);
    assert_eq!(
        plain.state.chat_side_tab,
        crate::model::ChatSideTab::Context
    );
    plain.tap_key("chat-side-context-handoff");
    assert!(plain.state.handoff_in_flight.is_some());
    assert!(has_action(&plain, |a| match a {
        Action::Scoped { action, .. } => matches!(action.as_ref(), Action::HandoffThread { .. }),
        other => matches!(other, Action::HandoffThread { .. }),
    }));
    // No usage yet, no key.
    let fresh = open_rt((1440.0, 900.0), |s| {
        fixtures::chat_dev_corner(s);
        s.developer = false;
        let bot = s.selected.clone().unwrap_or_default();
        s.put(
            crate::view::dev_context_path(&bot, s.thread.as_deref()),
            json!({"repo": "genmuon/genmubot"}),
        );
    });
    assert!(fresh.no(conversation::CONTEXT_MENU) && fresh.has("chat-side-toggle"));
    let mut unknown_max = open_rt((1440.0, 900.0), |s| {
        fixtures::chat_dev_corner(s);
        s.developer = false;
        let bot = s.selected.clone().unwrap_or_default();
        s.put(
            crate::view::dev_context_path(&bot, s.thread.as_deref()),
            json!({"context": {"used_tokens": 12000, "turns": 3, "model": "custom-model"}}),
        );
    });
    unknown_max.tap_key(conversation::CONTEXT_MENU);
    assert!(unknown_max.state.chat_side);
    assert_eq!(
        unknown_max.state.chat_side_tab,
        crate::model::ChatSideTab::Context
    );
    assert!(unknown_max.has("chat-side-context"));
    assert!(unknown_max.has_text(&genmubot_client_core::i18n::t("上下文已用 {0}", &["12k"])));
    assert!(!unknown_max.elements().iter().any(|e| {
        e.path.contains("chat-side-context/")
            && (e.role == "progressbar" || e.text.as_deref() == Some(""))
    }));
    // A member who may only chat compacts in the same tab.
    let mut chat_only = open_rt((1440.0, 900.0), |s| {
        fixtures::chat_dev_corner(s);
        s.developer = false;
        let bot = s.selected.clone().unwrap_or_default();
        if let Some(entry) = s.bots.iter_mut().find(|b| b["id"] == bot) {
            entry["team"] = json!({"department": "", "role": "member"});
        }
    });
    assert!(chat_only.state.chat_only());
    chat_only.tap_key(conversation::CONTEXT_MENU);
    assert!(chat_only.state.chat_side && chat_only.panel().is_none());
    assert!(chat_only.has("chat-side-context-handoff"));
}

/// Every tab's words stand on a card: none lie on the panel's own glass.
#[test]
fn the_sidebar_s_words_stand_on_cards() {
    use crate::model::ChatSideTab;
    for tab in [
        ChatSideTab::Overview,
        ChatSideTab::Context,
        ChatSideTab::Changes,
    ] {
        let rt = open_rt((1280.0, 860.0), |s| {
            fixtures::chat_side_turns(s);
            s.chat_side_tab = tab;
        });
        let words: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.path.contains(&format!("chat-side-pane-{tab:?}/")))
            .filter(|e| e.text.as_deref().is_some_and(|text| !text.is_empty()))
            .collect();
        assert!(words.len() > 6, "{tab:?}");
        for e in words {
            assert!(
                e.path.contains("-section/") || e.path.contains("bot-side-home/"),
                "{tab:?}: {:?} at {}",
                e.text,
                e.path
            );
        }
    }
}

/// A second press at the same spot closes what the first one opened, whatever else the toolbar
/// holds and however wide the panel makes it.
#[test]
fn the_context_ring_stays_under_the_pointer_when_its_tab_opens() {
    for (developer, waiting, overview) in [
        (true, 0, false),
        (false, 0, false),
        (false, 2, false),
        (false, 2, true),
    ] {
        let case = format!("{developer} {waiting} {overview}");
        let mut rt = open_rt((1280.0, 860.0), |s| {
            fixtures::chat_dev_corner(s);
            s.developer = developer;
            s.threads = vec![json!({"id":"saved","title":"本周计划","pending_approvals":waiting})];
        });
        assert_eq!(rt.has("thread-pending-badge"), waiting > 0);
        if overview {
            // Its picker shows the count, so the toolbar leaves it out.
            rt.tap_key("chat-side-toggle");
        }
        let ring = rect(&rt, conversation::CONTEXT_MENU);
        let (x, y) = rt.find(conversation::CONTEXT_MENU).unwrap();
        tap(&mut rt, x, y);
        settle_rt(&mut rt);
        assert!(rt.has("chat-side-context"), "{case}");
        assert_eq!(rect(&rt, conversation::CONTEXT_MENU), ring, "{case}");
        tap(&mut rt, x, y);
        settle_rt(&mut rt);
        assert!(!rt.state.chat_side, "{case}");
    }
}

/// A tooltip would cover the title of the panel its control just opened. The control keeps its
/// name: whether the panel is open is said by its state.
#[test]
fn a_control_that_opens_the_side_panel_has_no_tooltip_while_it_shows() {
    let mut rt = open_rt((1280.0, 860.0), fixtures::chat_dev_corner);
    for key in [
        "chat-side-toggle",
        conversation::CONTEXT_MENU,
        "chat-side-tab-changes",
    ] {
        let control = |rt: &Runtime<State>| {
            let shown = rt.elements();
            let control = shown.into_iter().find(|e| e.key.as_deref() == Some(key));
            control.map(|e| (e.label, e.help)).unwrap()
        };
        let (name, help) = control(&rt);
        assert!(help.is_some(), "{key}");
        rt.tap_key(key);
        assert!(rt.state.chat_side);
        assert_eq!(control(&rt), (name.clone(), None), "{key}");
        rt.tap_key(key);
        assert!(!rt.state.chat_side);
        assert_eq!(control(&rt), (name, help), "{key}");
    }
}

/// The first row of the side panel holds its title. Without one, the Bot comes first.
#[test]
fn the_side_panel_draws_no_empty_row_above_the_bot() {
    let mut rt = open_rt((1280.0, 860.0), fixtures::chat_dev_corner);
    rt.tap_key("chat-side-toggle");
    rt.hidden(&["chat-side-title"]);
    let top = rect(&rt, "bot-side-home")[1] - rect(&rt, "chat-side")[1];
    assert!(top < 20.0, "{top}");
    rt.tap_key(conversation::CONTEXT_MENU);
    rt.shown(&["chat-side-title"]);
}

#[test]
fn an_offline_computer_keeps_its_status_beside_a_long_name() {
    let name = "Studio with a very long computer name and a long room number";
    let rt = open_rt((1440.0, 900.0), |s| {
        fixtures::chat_dev_corner(s);
        let bot = s.selected.as_deref().unwrap();
        let path = crate::view::dev_context_path(bot, s.thread.as_deref());
        s.panel_cache.get_mut(&path).unwrap()["node"] = json!({"name":name, "online":false});
    });
    let nodes = rt.elements();
    let chip = nodes
        .iter()
        .find(|e| e.key.as_deref() == Some("dev-capsule-node"))
        .unwrap();
    assert!(
        chip.label
            .as_deref()
            .is_some_and(|label| label.contains(name))
    );
    assert!(nodes.iter().any(
        |e| e.path.starts_with(&chip.path) && e.text.as_deref() == Some(tr("不在线").as_str())
    ));
}

/// Opening the side panel, on any tab and however wide, moves nothing in the toolbar.
#[test]
fn the_toolbar_stays_as_it_is_when_the_side_panel_opens() {
    let every = [
        "chat-tools",
        "dev-capsule-pull",
        "chat-side-toggle",
        "chat-conversation",
        "thread-pending-badge",
        conversation::CONTEXT_MENU,
        "chat-side-tab-changes",
        "dev-repo-name",
        "chat-side-tab-terminal",
        conversation::MORE_MENU,
    ];
    for width in [0.0, 520.0] {
        let mut rt = open_rt((1440.0, 900.0), |s| {
            fixtures::chat_dev_corner(s);
            s.backend_session = Some(1);
            s.chat_side_width = width;
            s.threads = vec![json!({"id":"saved","title":"本周计划","pending_approvals":2})];
        });
        let places = |rt: &Runtime<State>| every.map(|key| rect(rt, key));
        let before = places(&rt);
        for key in [
            "chat-side-toggle",
            conversation::CONTEXT_MENU,
            "chat-side-tab-changes",
            "chat-side-tab-terminal",
        ] {
            rt.tap_key(key);
            assert!(rt.state.chat_side, "{key}");
            assert_eq!(places(&rt), before, "{key} open");
        }
        rt.tap_key("chat-side-tab-terminal");
        assert!(!rt.state.chat_side);
        assert_eq!(places(&rt), before, "closed");
    }
}

/// On a computer the toolbar says which of a Bot's conversations is open, as a phone's header does.
#[test]
fn the_toolbar_names_the_open_conversation_of_a_bot_that_has_several() {
    const NAME: &str = "chat-conversation";
    let open = |width: f32, threads: usize, members: Value| {
        open_rt((width, 860.0), |s| {
            fixtures::chat_dev_corner(s);
            s.developer = false;
            let bot = s.selected.clone().unwrap();
            s.bots.iter_mut().find(|b| b["id"] == bot).unwrap()["members"] = members;
            s.threads = vec![json!({"id":"saved","title":"本周计划"}); threads];
        })
    };
    assert!(open(1280.0, 0, Value::Null).no(NAME));
    assert!(open(1280.0, 1, json!(["fixture-work"])).no(NAME));
    assert!(open(390.0, 1, Value::Null).no(NAME));
    let mut rt = open(1280.0, 1, Value::Null);
    let (key, name) = (rect(&rt, "chat-side-toggle"), rect(&rt, NAME));
    assert!(rt.has_text("主对话") && name[0] > key[0] && name[0] + name[2] < key[0] + key[2]);
    rt.tap_key(NAME);
    assert!(rt.state.chat_side && rt.has(conversation::THREAD_MENU));
    rt.tap_key(NAME);
    assert!(!rt.state.chat_side);
    // Who is typing goes on: a space does not press the key again.
    rt.tap_key("composer-input");
    rt.tap_key(NAME);
    key_press(&mut rt, Key::Text(" ".into()));
    assert!(rt.state.chat_side);
    assert_eq!(rt.state.composer.text, " ");
    rt.tap_key("chat-side-toggle");
    rt.upd(|s| {
        s.queued_messages = Some(vec![crate::model::QueuedMessage {
            task: "later".into(),
            text: "later".into(),
            held: false,
            follow_up: None,
            has_attachments: false,
            receiving: false,
        }]);
    });
    rt.clicks(&["queue-edit-later", NAME]);
    key_press(&mut rt, Key::Text(" ".into()));
    assert!(rt.state.chat_side);
    assert_eq!(rt.state.queue_editor.as_ref().unwrap().text.text, "later ");
}

/// What is typed is read by whoever reads the conversation: one the team reads says so, and a
/// member's own, an admin's extra one and those of a Bot nobody else has do not.
#[test]
fn only_a_conversation_the_team_reads_says_so_beside_its_name() {
    let member = |private: bool| json!({"role":"member","department":"","private":private});
    let admin = |department: Value| json!({"role":"admin","department":department,"private":true,"main_thread":"main-1"});
    let own = Some("u-test-alpha");
    for (team, thread, own, read) in [
        (Value::Null, None, None, false),
        (member(true), Some(":shared"), own, true),
        (member(true), None, own, false),
        (member(true), Some("u-test-alpha-2"), own, false),
        (member(false), None, None, true),
        (admin(json!("")), None, None, true),
        (admin(json!("")), Some("main-1"), None, true),
        (admin(json!("")), Some("u-test-alpha"), None, false),
        (admin(json!("")), Some("extra"), None, false),
        (admin(Value::Null), None, None, false),
    ] {
        let mut rt = open_rt((1180.0, 800.0), |s| {
            s.bots[0]["team"] = team.clone();
            s.threads = vec![json!({"id":"extra","title":"本周计划"})];
            s.thread = thread.map(str::to_owned);
            s.private_thread = own.map(str::to_owned);
        });
        assert_eq!(rt.has_text("团队可见"), read, "{team} {thread:?}");
        rt.tap_key("chat-conversation");
        assert!(rt.has("chat-conversation") && rt.has(conversation::THREAD_MENU));
        assert_eq!(rt.has_text("团队可见"), read, "{team} {thread:?}");
    }
}

/// A screen reader says the label, then the tooltip unless that begins with the whole label.
#[test]
fn a_conversation_the_team_reads_is_named_once_to_a_screen_reader() {
    let mut rt = open_rt((1180.0, 800.0), |s| {
        s.bots[0]["team"] = json!({"role":"admin","department":""});
        s.threads = vec![json!({"id":"extra","title":"本周计划"})];
    });
    for control in ["chat-side-toggle", conversation::THREAD_MENU] {
        if control == conversation::THREAD_MENU {
            rt.tap_key("chat-side-toggle");
        }
        let nodes = rt.accessibility_tree().nodes;
        let (_, key) = nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some(control))
            .unwrap();
        let heard = [key.label(), key.value(), key.description()];
        let heard = heard.into_iter().flatten().collect::<Vec<_>>().join("\n");
        for word in ["主对话", "团队可见"] {
            assert_eq!(heard.matches(word).count(), 1, "{control}: {heard}");
        }
    }
}

/// On Windows the toolbar sits under the caption keys, right-aligned as on
/// a Mac, where the side panel starts.
#[test]
fn the_corner_sits_under_windows_caption_keys_and_by_a_mac_s_traffic_lights() {
    assert_eq!(super::corner_top(34.0, 1.0), 36.0);
    assert_eq!(super::corner_top(34.0, 1.0), side_top(10.0, 34.0, 1.0));
    // At a larger interface size the canvas is scaled: the same gap on screen.
    assert_eq!(super::corner_top(34.0, 1.5), 24.0);
    // Elsewhere, level with a Mac's traffic lights.
    assert_eq!(
        super::corner_top(0.0, 1.0) + 16.0,
        super::TRAFFIC_LIGHT_CENTER
    );
}

#[test]
fn recent_cards_share_the_phone_and_member_drawer_and_dismiss_it_on_jump() {
    let mut phone = open_rt((390., 844.), fixtures::recent_cards);
    phone.tap_key("chat-side-toggle");
    phone.shown(&["thread-main", "chat-side-recent", "chat-side-card-15-1"]);
    let [_, top, _, h] = rect(&phone, "chat-side");
    let [_, y, _, row] = rect(&phone, "chat-side-card-3-0");
    assert!(y + row <= top + h);
    phone.tap_key("chat-side-recent");
    assert!(phone.no("chat-side-card-20-0"));
    phone.tap_key("chat-side-recent");
    phone.tap_key("chat-side-card-20-0");
    assert_eq!(phone.panel(), None);
    assert!(!phone.state.chat_side);

    // A single shared conversation needs neither a selector nor Bot settings.
    let mut member = open_rt((390., 844.), |s| {
        s.bots[0]["team"] = json!({"role":"member","private":false});
        s.messages[0]["entry"] = json!(9);
        s.panel_cache.insert(
            crate::model::recent_cards_path("alpha"),
            json!({"cards":[{"title":"Review","thread":"","entry_id":9,"ordinal":0}]}),
        );
    });
    member.tap_key("chat-side-toggle");
    member.shown(&["chat-side-recent", "chat-side-card-9-0"]);
    member.hidden(&["thread-main", "bot-side-home", "thread-menu-new"]);
    member.tap_key("chat-side-card-9-0");
    assert_eq!(member.panel(), None);
}

#[test]
fn the_phone_room_drawer_opens_saved_messages_without_a_task() {
    let mut rt = open_rt((390., 844.), |s| {
        s.bots
            .push(json!({"id":"room","name":"Room","members":["alpha", "beta"]}));
        s.selected = Some("room".into());
        s.threads.clear();
        s.messages = vec![json!({"role":"user","entry":40,"text":"Saved"})];
        s.panel_cache.insert(
            crate::model::bookmarks_path("room"),
            json!({"bookmarks":[{"entry_id":40,"preview":"Saved"}]}),
        );
        crate::view::coordination::open_records(s);
    });
    rt.clicks(&["chat-side-toggle", "chat-side-bookmark-40"]);
    assert!(rt.panel().is_none() && !rt.state.chat_loading);
    assert!(rt.state.search.location.is_none());
}

#[test]
fn the_phone_drawer_keeps_inside_taps_and_closes_only_outside() {
    let mut rt = open_rt((390., 844.), fixtures::recent_cards);
    rt.tap_key("chat-side-toggle");
    let [x, y, w, h] = rect(&rt, "chat-side-title");
    tap(&mut rt, x + w / 2., y + h / 2.);
    settle_rt(&mut rt);
    assert!(rt.has("chat-side"));
    let [x, y, ..] = rect(&rt, "chat-side");
    tap(&mut rt, x + 2., y + 12.);
    assert!(rt.has("chat-side"));
    tap(&mut rt, x - 8., y + 12.);
    assert!(rt.no("chat-side"));
}

#[test]
fn keyboard_back_from_chat_returns_focus_to_the_bot() {
    let mut rt = open_rt((390., 844.), |_| {});
    rt.update(|_, tx| tx.focus("back-bots", true));
    rt.frame(0.);
    key_press(&mut rt, rune::Key::Text(" ".into()));
    settle_rt(&mut rt);
    assert!(rt.has("bot-alpha"));
    let focused = rt.elements().into_iter().find(|e| e.focused);
    assert_eq!(focused.and_then(|e| e.key).as_deref(), Some("bot-alpha"));
}

#[test]
fn the_phone_s_drawer_has_what_waits_and_the_files_and_makes_way_for_a_choice() {
    let ask = |id: &str, entry: i64, question: &str| {
        json!({"id":entry.to_string(),"entry":entry,"role":"question","action":{"id":id,
            "status":"pending","connector":"question","request":{"body":{"questions":[{"question":question}]}}}})
    };
    let mut rt = open_rt((390., 844.), |s| {
        s.messages = vec![
            json!({"id":"1","entry":1,"role":"user","text":"见 [周报](<genmubot-space:mine/周报.md>)",
                "attachments":[{"id":"a","filename":"报价.pdf"},{"id":"b","filename":"素材.rar"}]}),
            ask("q-1", 2, &"这一版的报价先发给谁确认？".repeat(20)),
            ask("q-2", 3, "发给谁？\n先看价格再定。"),
        ];
        s.put(
            crate::model::recent_cards_path("alpha"),
            json!({"cards":[{"title":"报价","thread":"","entry_id":1,"ordinal":0}]}),
        );
    });
    // Each stands clear of the next, a long question and one of two lines too.
    let order = [
        "chat-side-waiting",
        "chat-side-waiting-0",
        "chat-side-waiting-1",
        "thread-main",
        "thread-menu-new",
        "chat-side-recent",
        "chat-side-card-1-0",
        "chat-side-files",
        "chat-side-file-a",
        "chat-side-file-b",
        "chat-side-doc-mine/周报.md",
    ];
    rt.tap_key("chat-side-toggle");
    let places = order.map(|key| rect(&rt, key));
    for (pair, keys) in places.windows(2).zip(order.windows(2)) {
        let gap = pair[1][1] - pair[0][1] - pair[0][3];
        assert!((-0.5..16.0).contains(&gap), "{gap} between {keys:?}");
    }
    let drawer = rect(&rt, "chat-side");
    assert!(places[10][1] + places[10][3] <= drawer[1] + drawer[3]);
    for (key, action, name) in [
        ("chat-side-file-a", tr("打开"), "报价.pdf"),
        ("chat-side-file-b", tr("下载"), "素材.rar"),
        ("chat-side-doc-mine/周报.md", tr("打开"), "周报.md"),
    ] {
        let label = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label);
        assert_eq!(label, Some(format!("{action} {name}")));
    }

    rt.tap_key("chat-side-waiting-1");
    assert!(rt.no("chat-side") && rt.panel().is_none());
    assert_eq!(rt.state.search.highlight.unwrap().0, 2);
    rt.clicks(&["chat-side-toggle", "chat-side-file-b"]);
    assert!(rt.no("chat-side") && rt.panel().is_none());
    assert!(matches!(last_act(&rt), Some(Action::Download(_))));
    rt.clicks(&["chat-side-toggle", "chat-side-file-a"]);
    assert!(rt.no("chat-side") && rt.state.content.is_some());
    rt.upd(crate::view::content::close);
    assert!(rt.no("chat-side"));
    rt.clicks(&["chat-side-toggle", "chat-side-doc-mine/周报.md"]);
    assert!(rt.no("chat-side") && rt.no("chat-header"));

    // Nothing waits: the conversations come first.
    let mut rt = open_rt((390., 844.), |_| {});
    rt.tap_key("chat-side-toggle");
    rt.shown(&["thread-main"]);
    rt.hidden(&["chat-side-waiting", "chat-side-files"]);
}

/// The mark of a jump is the message's own card, not a band behind it.
#[test]
fn a_jump_tints_the_card_it_lands_on_and_nothing_around_it() {
    let action = |body: serde_json::Value| {
        json!({"id":"q","payload_hash":"h","status":"pending","connector":"github",
            "operation":"star","request":{"body":body}})
    };
    let question = json!({"questions":[{"question":"发给谁？","options":["甲","乙"]}]});
    for (message, card) in [
        (
            json!({"role":"question","action":action(question)}),
            "message-bubble",
        ),
        (json!({"role":"user","text":"报价"}), "message-bubble"),
        (json!({"role":"assistant","text":"好"}), "message-bubble"),
        (
            json!({"role":"approval","action":action(json!({}))}),
            "action-q",
        ),
    ] {
        let mut message = message;
        message["id"] = json!("7");
        message["entry"] = json!(7);
        let role = message["role"].clone();
        let mut rt = open_rt((1180., 844.), |s| s.messages = vec![message]);
        let plain = rt.elements();
        rt.upd(|s| {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(600);
            s.search.highlight = Some((7, until));
        });
        let changed: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| plain.iter().any(|p| p.path == e.path && p.fill != e.fill))
            .map(|e| e.key.unwrap_or_default())
            .collect();
        assert_eq!(changed, [card], "{role}");
    }
}

#[test]
fn the_phone_s_drawer_asks_for_recent_cards_each_time_it_opens() {
    let mut rt = open_rt((390., 844.), |s| {
        s.fixture = false;
        s.threads = vec![json!({"id":"saved","title":"本周计划"})];
    });
    for _ in 0..2 {
        rt.clear();
        rt.tap_key("chat-side-toggle");
        assert_eq!(reads(&rt), [crate::model::recent_cards_path("alpha")]);
        rt.tap_key("chat-side-close");
    }
}

#[test]
fn thread_selection_only_belongs_to_the_current_bots_right_panel() {
    let check = |rt: &Runtime<State>| {
        let elements = rt.elements();
        let mut pickers = elements
            .iter()
            .filter(|e| e.key.as_deref() == Some(conversation::THREAD_MENU));
        let picker = pickers.next().unwrap();
        assert!(
            picker.path.contains("chat-side/") && picker.path.contains("bot-side-home"),
            "{}",
            picker.path
        );
        assert_eq!(picker.role, "combobox");
        assert!(pickers.next().is_none());
        assert!(rt.no("chat-title"));
    };
    let mut s = state();
    s.threads = vec![json!({"id":"saved","title":"本周计划"})];
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no(conversation::THREAD_MENU));
    assert_eq!(rect(&rt, "chat-header")[3], 8.0);
    rt.tap_key("sidebar-minimize");
    assert!(rt.no(conversation::THREAD_MENU));
    rt.tap_key("chat-side-toggle");
    check(&rt);
    rt.tap_key(conversation::THREAD_MENU);
    assert!(rt.has("thread-main"));
    rt.tap_key("thread-saved");
    assert_eq!(rt.state.thread.as_deref(), Some("saved"));
    rt.tap_key("sidebar-restore");
    check(&rt);
    rt.tap_key("bot-beta");
    check(&rt);
    rt.tap_key(conversation::THREAD_MENU);
    assert!(rt.has("thread-main") && rt.no("thread-saved"));
    rt.tap_key("thread-main");
    rt.tap_key("chat-side-toggle");
    assert!(rt.no(conversation::THREAD_MENU));
}

#[test]
fn the_thread_menu_follows_its_moving_field_and_a_bot_change_closes_it() {
    let mut rt = open_rt((1180.0, 800.0), |s| {
        s.threads = vec![json!({"id":"saved","title":"本周计划","pending_approvals":2})];
    });
    // Do not settle the sidebar before clicking. An anchor cached only when its spring
    // comes to rest used to leave the menu in the middle of the window for the first click.
    for (key, frames) in [("chat-side-toggle", 16), (conversation::THREAD_MENU, 8)] {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..frames {
            rt.frame(1.0 / 60.0);
        }
    }
    let field = rect(&rt, conversation::THREAD_MENU);
    let menu = rect(&rt, "workbench-menu");
    assert!(
        (menu[0] - field[0]).abs() < 2.0 && menu[1] >= field[1] + field[3],
        "{menu:?} {field:?}"
    );
    assert!(rt.has("thread-pending-badge"));
    rt.tap_key("thread-actions-saved");
    assert!(rt.has("thread-pin-saved"));
    rt.upd(|s| s.select_bot("beta".into()));
    settle_rt(&mut rt);
    assert!(rt.state.thread_tools.is_none() && rt.state.panel.is_none());
    rt.hidden(&["workbench-menu", "thread-pin-saved", "thread-pending-badge"]);
    rt.tap_key(conversation::THREAD_MENU);
    assert!(rt.has("thread-main") && rt.no("thread-saved"));
}

#[test]
fn selecting_a_conversation_uncovers_the_chat_only_when_the_panel_overlaps_it() {
    for (width, docked) in [(860.0, false), (1260.0, true)] {
        let mut rt = open_rt((width, 720.0), |s| {
            s.threads = vec![json!({"id":"saved","title":"本周计划"})];
        });
        rt.clicks(&[
            "chat-side-toggle",
            conversation::THREAD_MENU,
            "thread-saved",
        ]);
        assert_eq!(rt.state.thread.as_deref(), Some("saved"));
        assert_eq!(rt.has("chat-side"), docked, "{width}");
    }
}

/// The panel leaves the chat what the panes on the left leave it, and floats only in less.
#[test]
fn the_side_panel_docks_until_the_chat_would_be_narrower_than_beside_a_pane() {
    let open = |width: f32| {
        let mut rt = open_rt((width, 720.0), |_| {});
        rt.tap_key("chat-side-toggle");
        let (list, side) = (rect(&rt, "sidebar"), rect(&rt, "chat-side"));
        let chat = rect(&rt, "chat-scroll");
        let docked = chat[0] + chat[2] <= side[0];
        (side[0] - list[0] - list[2] - 20.0, docked)
    };
    let (room, docked) = open(1180.0);
    assert!(docked, "{room}");
    let limit = 1180.0 - (room - 360.0);
    assert!(open(limit + 1.0).1);
    assert!(!open(limit - 1.0).1);
}

#[test]
fn a_narrow_chat_opens_only_its_conversations_on_the_right() {
    let width = 320.0;
    for member in [false, true] {
        let mut s = state();
        if member {
            s.bots[0]["team"] = json!({"role":"member"});
            s.private_thread = Some("u-test-alpha".into());
        }
        s.threads = vec![json!({"id":"saved","title":"本周计划"})];
        let mut rt = runtime(s, (width, 680.0));
        assert!(rt.no(conversation::THREAD_MENU));
        assert!(rt.has("back-bots") && rt.has(conversation::MORE_MENU));
        assert!(rect(&rt, "chat-header")[3] <= 48.0);
        rt.tap_key("chat-side-toggle");
        rt.shown(&[
            "chat-side",
            "chat-side-title",
            "thread-main",
            "thread-saved",
        ]);
        rt.hidden(&["bot-side-home", "bot-name-edit", "bot-tab-access"]);
        let side = rect(&rt, "chat-side");
        assert!((side[0] + side[2] - width + 8.0).abs() < 0.5, "{side:?}");
        let key = rect(&rt, "chat-side-toggle");
        assert!(side[1] >= key[1] + key[3]);
        assert_eq!(rt.has("thread-private"), member);
        assert_eq!(rt.has("thread-actions-saved"), !member);
        rt.tap_key("chat-side-close");
        assert!(rt.no("chat-side") && rt.state.bot_details.bot.is_none());
        rt.tap_key("back-bots");
        assert!(rt.has("bot-panel-header") && rt.no(conversation::THREAD_MENU));
    }
}

/// Whoever may only chat with a team Bot finds in the side panel of a computer what the
/// conversation holds, and none of what only its admins may do or read.
#[test]
fn a_member_s_side_panel_has_the_chat_s_contents_and_none_of_the_bot_s_settings() {
    for developer in [false, true] {
        let mut rt = open_rt((1280.0, 860.0), |s| {
            s.fixture = false;
            s.developer = developer;
            s.bots[0]["team"] = json!({"role":"member","department":"","private":true});
            s.private_thread = Some("u-test-alpha".into());
            s.messages = vec![
                json!({"id":"1","entry":1,"role":"user","text":"整理报价","attachments":[{"id":"a","filename":"报价.pdf"}]}),
                json!({"id":"2","entry":2,"role":"plan","task_id":"t1","steps":[["整理","completed",3,[]]]}),
                json!({"id":"3","entry":3,"role":"question","action":{"id":"q","status":"pending","connector":"question",
                    "request":{"body":{"questions":[{"question":"发给谁？"}]}}}}),
            ];
        });
        rt.tap_key("chat-side-toggle");
        assert!(rt.state.chat_side && rt.panel().is_none(), "{developer}");
        let context = dev_context_path("alpha", None);
        rt.upd(|s| {
            s.put(
                crate::model::bookmarks_path("alpha"),
                json!({"bookmarks":[{"entry_id":2,"preview":"整理"}]}),
            );
            s.put(
                crate::model::recent_cards_path("alpha"),
                json!({"cards":[{"title":"报价","thread":"","entry_id":2,"ordinal":0}]}),
            );
            s.put(
                context.clone(),
                json!({"context":{"used_tokens":170_000,"max_tokens":200_000,"turns":24}}),
            );
        });
        rt.shown(&[
            conversation::THREAD_MENU,
            "chat-side-waiting-0",
            "chat-side-plan",
            "chat-side-recent",
            "chat-side-bookmark-2",
            "chat-side-file-a",
            "dev-capsule-context",
        ]);
        rt.hidden(&[
            "bot-side-home",
            "bot-side-settings",
            "bot-name-edit",
            "bot-avatar-edit",
            "chat-side-tab-terminal",
        ]);
        assert_eq!(rt.has("chat-side-tab-changes"), developer);
        rt.tap_key(conversation::THREAD_MENU);
        rt.shown(&["thread-main", "thread-private", "thread-menu-new"]);
        rt.tap_key("thread-private");
        rt.tap_key("dev-capsule-context");
        rt.shown(&["chat-side-context-handoff"]);
        if developer {
            rt.tap_key("chat-side-tab-changes");
        }
        rt.tap_key("chat-side-toggle");
        // Nothing the server would refuse a member was asked for.
        let mut asked = reads(&rt);
        assert_eq!(asked.len(), rt.state.actions.len());
        asked.sort();
        asked.dedup();
        assert_eq!(
            asked,
            [
                crate::model::bookmarks_path("alpha"),
                context,
                crate::model::recent_cards_path("alpha"),
            ],
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn the_general_page_keeps_the_usage_bar_without_a_chat_overlay_setting() {
    let mut s = state();
    s.panel = Some("settings".into());
    let mut rt = runtime(s, (1180.0, 800.0));
    let (x, y) = rt.find("general-settings").expect("the settings page");
    rt.wheel(x, y, -2000.0);
    rt.frame(0.0);
    let label = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label)
    };
    assert_eq!(
        label(&rt, "general-usage-edge").as_deref(),
        Some("侧边用量栏")
    );
    assert!(!rt.shows("屏幕边显示用量"));
    assert!(rt.no("general-screen-island"));
}

#[test]
fn a_handed_workbench_names_whose_it_is_and_leads_back_from_the_bot_list() {
    let mut rt = open_rt((1120.0, 900.0), |s| {
        s.boot["team"] =
            json!({"company":"gen12345678","user":"suzuki","me":"tanaka","admin":false});
    });
    assert!(rt.no("sidebar-guest-back"));
    rt.upd(|s| s.boot["team"]["guest"] = true.into());
    assert!(rt.has("sidebar-guest-back") && rt.has_text("suzuki的工作台"));
}

/// The heading stays where it was, and so does the focus of whoever folds it with the keyboard.
#[test]
fn folding_a_section_of_the_side_panel_keeps_the_focus_on_its_heading() {
    let mut rt = open_rt((1180.0, 800.0), |s| {
        s.messages = vec![
            json!({"id":"1","entry":1,"role":"user","text":"","attachments":[{"id":"a","filename":"a.pdf"}]}),
            json!({"id":"2","entry":2,"role":"plan","task_id":"t1","steps":[["整理","completed",3,[]]]}),
            json!({"id":"3","entry":3,"role":"question","action":{"id":"q","status":"pending","connector":"question",
                "request":{"body":{"questions":[{"question":"发给谁？"}]}}}}),
        ];
    });
    rt.tap_key("chat-side-toggle");
    rt.upd(|s| {
        s.put(
            crate::model::bookmarks_path("alpha"),
            json!({"bookmarks":[{"entry_id":2,"preview":"整理"}]}),
        );
        s.put(
            crate::model::recent_cards_path("alpha"),
            json!({"cards":[{"title":"报价","thread":"","entry_id":2,"ordinal":0}]}),
        );
    });
    for (key, row) in [
        ("chat-side-waiting", "chat-side-waiting-0"),
        ("chat-side-plan", "chat-side-task-t1"),
        ("chat-side-recent", "chat-side-card-2-0"),
        ("chat-side-bookmarks", "chat-side-bookmark-2"),
        ("chat-side-files", "chat-side-file-a"),
    ] {
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(0.0);
        for open in [false, true] {
            key_press(&mut rt, rune::Key::Text(" ".into()));
            settle_rt(&mut rt);
            assert_eq!(rt.has(row), open, "{key}");
            let focused = rt.elements().into_iter().find(|e| e.focused);
            assert_eq!(focused.and_then(|e| e.key).as_deref(), Some(key));
        }
    }
}

#[test]
fn normal_mode_file_changes_and_diffs_expand_only_in_the_side_panel() {
    let mut s = state();
    s.developer = false;
    s.messages = vec![
        json!({
            "id": 1,
            "role": "assistant",
            "text": "Updated library exports.",
            "task_id": "t-norm",
            "activity": {"elapsed_secs": 14, "finished": true}
        }),
        json!({
            "id": 2,
            "role": "changes",
            "task_id": "t-norm",
            "files": [
                {
                    "path": "src/lib.rs",
                    "before": "old",
                    "after": "new",
                    "added": 3,
                    "removed": 1,
                    "diff": "@@ -1,2 +1,4 @@\n keep\n-old_export();\n+pub mod fast_stream;\n"
                },
                {
                    "path": "src/fast.rs",
                    "before": "",
                    "after": "pub fn tick() {}",
                    "added": 1,
                    "removed": 0,
                    "diff": "@@ -0,0 +1 @@\n+pub fn tick() {}\n"
                }
            ]
        }),
    ];
    let mut rt = runtime(s, (1280.0, 860.0));
    assert!(!rt.state.developer);
    // Compact change pill is surfaced on the bubble while full file lists and diffs stay in chat-side.
    assert!(rt.no("normal-changes-t-norm") && rt.has("bubble-changes-t-norm-open"));
    assert!(!rt.shows("src/lib.rs") && !rt.shows("+pub mod fast_stream;"));
    rt.tap_key("chat-side-toggle");
    only_in_chat_side(&rt, "normal-changes-t-norm");
    assert!(rt.shows("修改了 2 个文件"));
    assert!(rt.no("normal-changes-card-t-norm"));

    // Clicking the summary pill in normal mode expands the file list without turning on developer mode.
    rt.tap_key("normal-changes-t-norm");
    assert!(!rt.state.developer);
    only_in_chat_side(&rt, "normal-changes-card-t-norm");
    only_in_chat_side(&rt, "normal-changes-t-norm-src/lib.rs");
    assert!(rt.shows("src/lib.rs"));
    assert!(!rt.shows("+pub mod fast_stream;"));

    // Clicking a file row reveals its inline diff preview directly in normal mode.
    rt.tap_key("normal-changes-t-norm-src/lib.rs");
    assert!(rt.shows("+pub mod fast_stream;"));

    // Clicking the summary pill again collapses the changed-files list.
    rt.tap_key("normal-changes-t-norm");
    assert!(rt.no("normal-changes-card-t-norm"));
    rt.tap_key("chat-side-toggle");
    assert!(
        rt.no("normal-changes-t-norm")
            && rt.has("bubble-changes-t-norm-open")
            && rt.shows("Updated library exports.")
    );
}

#[test]
fn workspace_file_citations_preserve_line_and_range_targets() {
    use crate::desktop::content::Request;

    let check = |link: &str| {
        let mut s = state();
        s.bots[0]["project"] = json!("/srv/w/alpha");
        open_link(&mut s, link);
        let path = match &s.content {
            Some(Request::WorkspaceFile { path, .. }) => path.clone(),
            other => panic!("expected WorkspaceFile for {link}, got {other:?}"),
        };
        (path, s.content_line)
    };

    assert_eq!(
        check("/srv/w/alpha/src/main.rs:42"),
        ("src/main.rs".into(), Some((42, 42)))
    );
    assert_eq!(
        check("src/main.rs:42:10"),
        ("src/main.rs".into(), Some((42, 42)))
    );
    assert_eq!(
        check("src/main.rs#L42"),
        ("src/main.rs".into(), Some((42, 42)))
    );
    assert_eq!(
        check("file:///srv/w/alpha/src/main.rs#L42-L60"),
        ("src/main.rs".into(), Some((42, 60)))
    );
    assert_eq!(check("src/main.rs"), ("src/main.rs".into(), None));

    // Verify the content reader header renders the line range badge and clears on close.
    let mut s = state();
    s.bots[0]["project"] = json!("/srv/w/alpha");
    open_link(&mut s, "file:///srv/w/alpha/src/main.rs#L42-L60");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has("content-line-badge"));
    assert!(rt.shows("L42–L60"));
    rt.tap_key("content-close");
    assert_eq!(rt.state.content_line, None);
}

#[test]
fn optimistic_send_renders_outgoing_user_bubble_and_working_row_on_frame_zero() {
    let (connected_state, _receive, _events) = crate::controller::tests::connected();
    let mut s = state();
    s.bridge = connected_state.bridge;
    s.backend_session = Some(0);
    s.settled = true;
    s.messages.clear();
    s.composer = rune::TextEdit::new("Instant frame zero prompt");
    s.queue_send();
    assert_eq!(s.composer.text, "");

    let rt = runtime(s, (1180.0, 800.0));
    assert!(rt.shows("Instant frame zero prompt"));
    assert!(rt.has("pending-send-status"));
    assert!(rt.shows("发送中…"));
    working_line(&rt, "pending-send");
}

#[test]
fn sidebar_settings_are_reachable_from_every_workbench_tab() {
    use crate::model::ChatSideTab::*;
    for tab in [Overview, Context, Changes, Terminal, Browser] {
        let mut rt = open_rt((1140., 740.), fixtures::chat_dev_corner);
        rt.upd(|s| {
            let bot = s.selected.clone().unwrap();
            s.chat_side = true;
            s.chat_side_tab = tab;
            crate::view::bot_details::rename(s, &bot);
        });
        assert_eq!(rt.panel(), Some("bot-settings"));
        assert!(rt.has("bot-name-input"), "rename from {tab:?}");
        assert_eq!(rt.state.chat_side_tab, tab);
        assert!(rt.has("chat-tools"));
        rt.tap_key("bot-tab-library");
        rt.shown(&["bot-details-nav", "bot-details-page", "chat-tools"]);
        rt.tap_key("bot-details-close");
        assert!(rt.panel().is_none());
        rt.shown(&["chat-tools", "chat-side-tab-changes"]);
    }
}

#[test]
fn sidebar_lists_shared_context_categories_once_and_keeps_their_details() {
    let mut rt = open_rt((1140., 840.), fixtures::chat_dev_corner);
    rt.tap_key(conversation::CONTEXT_MENU);
    let title = tr("记忆文件");
    assert_eq!(
        rt.elements()
            .iter()
            .filter(|e| !e.exiting && e.text.as_deref() == Some(&title))
            .count(),
        1
    );
    rt.tap_key("chat-side-context-section-memory");
    rt.shown(&[
        "chat-side-context-items-memory",
        "chat-side-context-cat-free",
    ]);
}

#[test]
fn sidebar_shows_fixed_notes_only_on_their_settings_page() {
    let mut rt = open_rt((1140., 740.), |s| {
        fixtures::chat_side(s, crate::view::bot_details::Tab::Library)
    });
    let bot = rt.state.selected.clone().unwrap();
    assert!(rt.has(&format!("bot-library-space-bots/{bot}/outputs")));
    for part in ["memory", "persona"] {
        assert!(rt.no(&format!("bot-library-space-bots/{bot}/{part}")));
    }
    rt.tap_key("bot-tab-memory");
    rt.shown(&["bot-note-persona-open", "bot-note-memory-open"]);
}

#[test]
fn sidebar_room_can_reopen_its_plan_without_bot_management_tools() {
    let mut rt = open_rt((1280., 800.), fixtures::working_room);
    // Its key says which room it is and how many Bots are in it, as a Bot's says its conversation.
    let id = rt.state.selected.clone().unwrap();
    let room = rt.state.bots.iter().find(|b| b["id"] == id).unwrap();
    let (name, members) = (room["name"].as_str().unwrap(), room["members"].as_array());
    let count = members.unwrap().len().to_string();
    let count = genmubot_client_core::i18n::t("{0} 个 Bot", &[&count]);
    let says = format!("{}, {count}, {name}", tr("概览"));
    let shown = rt.elements();
    let key = shown
        .iter()
        .find(|e| e.key.as_deref() == Some("chat-side-toggle"));
    assert_eq!(key.unwrap().help.as_deref(), Some(says.as_str()));
    rt.clicks(&["chat-side-toggle", "chat-side-toggle", "chat-side-toggle"]);
    only_in_chat_side(&rt, "chat-side-plan");
    rt.hidden(&[
        "chat-side-close",
        "bot-side-settings",
        "bot-name-edit",
        "bot-tab-access",
        "chat-side-tabs",
    ]);
}

#[test]
fn sidebar_room_names_the_bot_beside_each_task() {
    let step = |status: &str| ("读一遍".to_owned(), status.to_owned(), 0, vec![]);
    let mut rt = open_rt((1280., 1000.), |s| {
        fixtures::working_room(s);
        s.plans.insert(
            "task-cat".into(),
            vec![step("completed"), step("in_progress")],
        );
        // One at work without a list.
        s.thinking
            .push(("task-fox".into(), "fixture-fox".into(), String::new()));
        s.messages.push(
            json!({"role":"assistant","task_id":"done","speaker":"fixture-frog",
            "text":"好了","steps":[["查一遍","completed",3,[]]]}),
        );
        s.chat_side = true;
        crate::view::coordination::open_records(s);
    });
    let named = |rt: &Runtime<State>, task: &str, bot: &str| {
        let bot = rt.state.bots.iter().find(|b| b["id"] == bot).unwrap();
        let row = format!("chat-side-task-{task}/");
        let words = rt.elements().into_iter();
        words
            .filter(|e| {
                !e.exiting && e.path.contains(&row) && e.text.as_deref() == bot["name"].as_str()
            })
            .count()
    };
    assert_eq!(named(&rt, "task-wizard", "fixture-wizard"), 1);
    assert_eq!(named(&rt, "task-cat", "fixture-cat"), 1);
    assert_eq!(named(&rt, "task-fox", "fixture-fox"), 1);
    assert_eq!(named(&rt, "done", "fixture-frog"), 1);

    // The others are done: the one still at work keeps its row and its name.
    rt.upd(|s| {
        s.thinking.retain(|(task, ..)| task == "task-cat");
        s.plans.remove("task-wizard");
    });
    rt.hidden(&["chat-side-task-task-wizard", "chat-side-task-task-fox"]);
    assert_eq!(named(&rt, "task-cat", "fixture-cat"), 1);
}

#[test]
fn sidebar_questions_open_in_place_and_only_show_the_latest_pending_decision() {
    let mut rt = open_rt((1280., 900.), |s| {
        fixtures::questions(s);
        s.messages.last_mut().unwrap()["entry"] = json!(41);
        let mut last = s.messages.last().unwrap().clone();
        last["id"] = json!("other-event");
        last["entry"] = json!(42);
        s.messages.push(last);
    });
    rt.tap_key("chat-side-toggle");
    rt.shown(&["chat-side-waiting-0", "chat-side-waiting-1"]);
    assert!(rt.no("chat-side-waiting-2"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.path.contains("chat-side-waiting-1/") && e.text == Some(tr("安全输入")))
    );
    rt.tap_key("chat-side-waiting-0");
    assert!(rt.state.search.location.is_none());
    assert_eq!(rt.state.search.highlight.unwrap().0, 42);
    rt.tap_key("chat-side-waiting");
    assert!(rt.no("chat-side-waiting-0"));
}

#[test]
fn sidebar_bookmarks_do_not_reload_a_visible_turn_or_duplicate_an_entry() {
    let mut rt = open_rt((1280., 840.), |s| {
        s.messages[0]["entry"] = json!(40);
        s.panel_cache.insert(crate::model::bookmarks_path("alpha"),
            json!({"bookmarks":[{"entry_id":40,"preview":"Release notes"},{"entry_id":40,"preview":"Duplicate"}]}));
    });
    rt.tap_key("chat-side-toggle");
    assert!(rt.shows("Release notes") && !rt.shows("Duplicate"));
    rt.tap_key("chat-side-bookmark-40");
    assert!(rt.state.search.location.is_none() && !rt.state.chat_loading);
    rt.tap_key("chat-side-bookmarks");
    assert!(rt.no("chat-side-bookmark-40"));
}

#[test]
fn sidebar_keeps_the_main_bot_badge_next_to_the_name() {
    for (width, name) in [
        (1180., "Genmubot"),
        (800., "客户服务与技术支持CustomerSupportBot"),
    ] {
        let mut rt = open_rt((width, 740.), |s| {
            s.chat_side = true;
            s.bots[0]["main"] = json!(true);
            s.bots[0]["name"] = json!(name);
        });
        let title = rect(&rt, "bot-name-edit");
        let tag = rect(&rt, "bot-side-main-tag");
        let gear = rect(&rt, "bot-side-settings");
        let mid = |r: [f32; 4]| r[1] + r[3] / 2.;
        assert!((mid(title) - mid(tag)).abs() <= 1. && (mid(tag) - mid(gear)).abs() <= 1.);
        assert!((0.0..=8.0).contains(&(tag[0] - title[0] - title[2])));
        assert!(title[2] > 0. && tag[0] + tag[2] <= gear[0]);
        if name == "Genmubot" {
            assert!(tag[0] + tag[2] + 12. < gear[0], "badge follows short names");
        }
        rt.tap_key("bot-name-edit");
        assert!(rt.has("bot-name-input"));
    }
}

#[test]
fn sidebar_fallback_after_switching_bots_still_accepts_settings() {
    let mut rt = open_rt((1180., 740.), |s| {
        s.chat_side = true;
        s.chat_side_tab = crate::model::ChatSideTab::Context;
        s.bots[0]["name"] = json!("SupercalifragilisticLongName88");
    });
    settle_rt(&mut rt);
    let side = rect(&rt, "chat-side");
    let name = rect(&rt, "bot-name-edit");
    assert!(name[0] >= side[0] && name[0] + name[2] <= side[0] + side[2] - 8.);
    rt.clicks(&["bot-side-settings", "bot-tab-access"]);
    rt.shown(&["bot-details-nav", "bot-details-page"]);
}

#[test]
fn the_sidebar_shows_its_tab_again_after_a_visit_to_a_chat_without_it() {
    let browser =
        json!({"active": true, "surface_id": "virtual:alpha", "url": "https://example.com"});
    let mut rt = open_rt((1440., 900.), |s| {
        s.developer = true;
        s.backend_session = Some(1);
        s.bots
            .push(json!({"id": "room", "name": "Room", "members": ["alpha", "beta"]}));
        s.panel_cache.insert(
            dev_context_path("alpha", None),
            json!({"context": {"used_tokens": 60_000, "max_tokens": 200_000}}),
        );
        s.virtual_browser = Some(browser.clone());
    });
    let visit = |rt: &mut Runtime<State>, bot: &str| {
        rt.update(|s, tx| {
            s.select_bot(bot.into());
            // A room has the sidebar beside its messages.
            crate::view::coordination::open_records(s);
            crate::controller::poll(s, 0., tx);
            s.virtual_browser = (bot == "alpha").then(|| browser.clone());
            crate::controller::poll(s, 0., tx);
        });
        settle_rt(rt);
    };
    rt.tap_key("chat-side-toggle");
    for (tab, body) in [
        ("dev-capsule-context", "chat-side-context"),
        ("chat-side-tab-changes", "chat-side-changes-empty"),
        ("chat-side-tab-terminal", "chat-side-terminal-body"),
        ("chat-side-tab-browser", "chat-side-browser-scroll"),
    ] {
        rt.tap_key(tab);
        assert!(rt.has(body), "{tab}");
        visit(&mut rt, "room");
        assert!(rt.has("chat-side-body") && rt.no(body), "{tab} in the room");
        visit(&mut rt, "alpha");
        assert!(rt.has(body), "{tab} after the room");
    }
    // A browser that ends takes its tab along: the next one does not push Overview away.
    for next in [None, Some(browser.clone())] {
        rt.update(|s, tx| {
            s.virtual_browser = next;
            crate::view::panels::screen::sync_virtual_browser_metadata(s);
            crate::controller::poll(s, 0., tx);
        });
        settle_rt(&mut rt);
        assert!(rt.has("chat-side-body") && rt.no("chat-side-browser-scroll"));
    }
}

/// The chosen tab can come into being while Overview, shown until then, is in use. What was begun
/// there ends there, and the toolbar still leads to the tab at once.
#[test]
fn a_tab_that_comes_into_being_waits_for_what_was_begun_on_overview() {
    use crate::model::ChatSideTab;
    for (tab, body, key) in [
        (
            ChatSideTab::Context,
            "chat-side-context",
            conversation::CONTEXT_MENU,
        ),
        (
            ChatSideTab::Browser,
            "chat-side-browser-scroll",
            "chat-side-tab-browser",
        ),
    ] {
        for (begin, begun) in [
            (conversation::THREAD_MENU, "thread-main"),
            ("bot-name-edit", "bot-name-input"),
            ("bot-avatar-edit", "bot-avatar-dialog"),
        ] {
            let mut rt = open_rt((1280., 860.), |s| {
                s.threads = vec![json!({"id": "saved", "title": "本周计划"})];
                s.chat_side = true;
                s.chat_side_tab = tab;
            });
            rt.on_key = Some(window_key);
            rt.tap_key(begin);
            let width = rect(&rt, "chat-side")[2];
            rt.upd(|s| {
                s.virtual_browser = Some(json!({"active": true, "url": "https://example.com"}));
                s.put(
                    dev_context_path("alpha", None),
                    json!({"context": {"used_tokens": 60_000, "max_tokens": 200_000}}),
                );
            });
            settle_rt(&mut rt);
            assert!(rt.has(begun) && rt.no(body), "{begin}");
            assert_eq!(rect(&rt, "chat-side")[2], width, "{begin}");
            if begin == "bot-name-edit" {
                rt.tap_key(key);
            } else {
                key_press(&mut rt, Key::Escape);
            }
            settle_rt(&mut rt);
            assert!(rt.no(begun) && rt.has(body), "{begin}");
        }
    }
}

#[test]
fn sidebar_escape_steps_back_from_settings_page_and_dismisses_floating_overlay() {
    let mut wide = open_rt((1180.0, 800.0), |s| {
        s.chat_side = true;
    });
    wide.on_key = Some(window_key);
    wide.clicks(&["bot-side-settings", "bot-name-edit"]);
    assert!(wide.panel() == Some("bot-settings") && wide.state.bot_details.renaming);
    key_press(&mut wide, Key::Escape);
    settle_rt(&mut wide);
    assert!(wide.panel() == Some("bot-settings") && !wide.state.bot_details.renaming);
    wide.tap_key("bot-tab-memory");
    key_press(&mut wide, Key::Escape);
    settle_rt(&mut wide);
    assert!(wide.panel().is_none() && wide.state.chat_side && wide.has("bot-side-home"));

    let mut floating = runtime(state(), (800.0, 700.0));
    floating.on_key = Some(window_key);
    floating.tap_key("chat-side-toggle");
    assert!(floating.state.chat_side && floating.has("chat-side"));
    key_press(&mut floating, Key::Escape);
    settle_rt(&mut floating);
    assert!(!floating.state.chat_side && floating.no("chat-side"));
}

#[test]
fn multi_task_thinking_rows_use_unique_keys_show_speakers_and_surface_browser_link() {
    let mut s = state();
    s.bots.push(json!({
        "id": "room-1",
        "name": "Dev Room",
        "members": ["alpha", "beta"],
        "room_mode": "discussion"
    }));
    s.selected = Some("room-1".into());
    crate::view::coordination::open_records(&mut s);
    s.messages = vec![json!({
        "id": 1, "entry": 1, "role": "user", "text": "Coordinate work",
        "created_at": "2026-11-06T12:00:00Z"
    })];
    s.task_clock_ms = 20 * 60_000;
    s.task_heard.insert("t1".into(), 0);
    s.task_heard.insert("t2".into(), 0);
    s.thinking = vec![
        ("t1".into(), "alpha".into(), "web:reading".into()),
        ("t2".into(), "beta".into(), String::new()),
    ];
    s.virtual_browser = Some(json!({
        "active": true,
        "surface_id": "virtual:alpha",
        "url": "https://example.com"
    }));
    let mut rt = runtime(s, (1280.0, 860.0));
    rt.shown(&[
        "thinking-avatar-t1",
        "thinking-avatar-t2",
        "message-working-t1",
        "message-working-t2",
        "thinking-speaker-t1",
        "thinking-speaker-t2",
        "message-quiet-t1",
        "message-quiet-t2",
        "message-quiet-stop-t1",
        "message-quiet-stop-t2",
        "working-open-browser-t1",
    ]);
    assert!(rt.shows("小助手") && rt.shows("翻译"));
    rt.tap_key("message-quiet-stop-t2");
    assert!(rt.state.actions.iter().any(|a| {
        let a = match a {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        };
        matches!(a, Action::Stop(task) if task == "t2")
    }));

    // In a 1-on-1 chat with Bot avatars disabled, still show the Bot name on the thinking row.
    let mut no_avatar = state();
    no_avatar.avatars_bot = false;
    no_avatar.thinking = vec![("t3".into(), "alpha".into(), String::new())];
    let rt_no_avatar = runtime(no_avatar, (1180.0, 800.0));
    assert!(rt_no_avatar.no("thinking-avatar"));
    assert!(rt_no_avatar.has("thinking-speaker-t3") && rt_no_avatar.shows("小助手"));
}

#[test]
fn chat_side_activity_skips_empty_tasks_before_folding_and_renders_no_empty_card() {
    let mut s = state();
    s.developer = false;
    s.chat_side = true;
    // Three empty changes rows (no files, no results -> summary is None) plus two real tasks.
    s.messages = vec![
        json!({"id": 1, "role": "assistant", "text": "a", "task_id": "t-ok-1", "activity": {"elapsed_secs": 3, "finished": true}}),
        json!({"id": 2, "role": "assistant", "text": "b", "task_id": "t-ok-2", "activity": {"elapsed_secs": 4, "finished": true}}),
        json!({"id": 3, "role": "changes", "task_id": "t-empty-1", "files": [], "result": {}}),
        json!({"id": 4, "role": "changes", "task_id": "t-empty-2", "files": [], "result": {}}),
        json!({"id": 5, "role": "changes", "task_id": "t-empty-3", "files": [], "result": {}}),
    ];
    let mut rt = runtime(s, (1280.0, 860.0));
    only_in_chat_side(&rt, "chat-side-task-t-ok-1");
    only_in_chat_side(&rt, "chat-side-task-t-ok-2");
    assert!(
        rt.no("chat-side-history"),
        "only 2 non-empty tasks exist, so no Show All fold or empty card should appear"
    );

    // Add two more real tasks (total 4 non-empty tasks): 3 show above the fold, 1 behind it.
    rt.upd(|s| {
        s.messages.insert(
            0,
            json!({"id": 10, "role": "assistant", "text": "c", "task_id": "t-ok-3", "activity": {"elapsed_secs": 5, "finished": true}}),
        );
        s.messages.insert(
            0,
            json!({"id": 11, "role": "assistant", "text": "d", "task_id": "t-ok-4", "activity": {"elapsed_secs": 6, "finished": true}}),
        );
    });
    only_in_chat_side(&rt, "chat-side-history");
    assert!(rt.has("chat-side-task-t-ok-2"));
    assert!(rt.has("chat-side-task-t-ok-1"));
    assert!(rt.has("chat-side-task-t-ok-3"));
    assert!(rt.no("chat-side-task-t-ok-4"));
    rt.tap_key("chat-side-history");
    only_in_chat_side(&rt, "chat-side-task-t-ok-4");
}

#[test]
fn virtual_list_excludes_hidden_process_rows_and_finished_tool_only_turns_stay_visible() {
    // 1. Leading hidden process rows do not inflate the virtual list or push the first bubble down.
    let mut s = state();
    s.messages = (0..40)
        .map(|n| json!({"id": n + 1, "role": "plan", "task_id": format!("p{n}")}))
        .collect();
    s.messages
        .push(json!({"id": 100, "entry": 100, "role": "user", "text": "Hello visible"}));
    let rt = runtime(s, (1280.0, 860.0));
    assert!(rt.shows("Hello visible"));
    let y = rt.find("message-bubble").expect("first visible bubble").1;
    assert!(
        y < 140.0,
        "40 hidden plan rows must not push the first visible bubble down (got y={y})"
    );

    // 2. Finished tool-only assistant turn without prose text stays visible and opens activity.
    let mut s2 = state();
    s2.messages = vec![
        json!({"id": 1, "entry": 1, "role": "user", "text": "Run check", "task_id": "t-tool"}),
        json!({
            "id": 2, "entry": 2, "role": "assistant", "text": "", "task_id": "t-tool",
            "streaming": false,
            "activity": {"elapsed_secs": 8, "finished": true},
            "run_steps": [{"kind": "command", "text": "cargo check", "status": "done"}]
        }),
    ];
    let mut rt2 = runtime(s2, (1280.0, 860.0));
    rt2.shown(&["bubble-completed-t-tool", "bubble-activity-t-tool"]);
    rt2.tap_key("bubble-activity-t-tool");
    assert!(rt2.state.chat_side);
    only_in_chat_side(&rt2, "plan-done-t-tool-card");

    // 3. Standalone finished changes-only turn (no assistant row) renders a compact result bubble.
    let mut s3 = state();
    s3.developer = true;
    s3.messages = vec![
        json!({"id": 1, "entry": 1, "role": "user", "text": "Fix file", "task_id": "t-chg"}),
        json!({
            "id": 2, "role": "changes", "task_id": "t-chg",
            "files": [{"path": "a.rs", "added": 2, "removed": 1, "diff": "-a\n+b\n+c\n"}]
        }),
    ];
    let mut rt3 = runtime(s3, (1280.0, 860.0));
    rt3.shown(&["bubble-changes-t-chg", "bubble-changes-t-chg-open"]);
    assert!(!rt3.shows("+b"), "inline diffs stay in the side panel");
    rt3.tap_key("bubble-changes-t-chg-open");
    assert!(rt3.state.chat_side);
    assert_eq!(rt3.state.chat_side_tab, crate::model::ChatSideTab::Changes);
}

#[test]
fn bubble_changes_strip_sums_up_the_turn_and_the_code_tab_undoes_it() {
    let mut s = state();
    s.developer = true;
    s.messages = vec![
        json!({"id": 1, "entry": 1, "role": "assistant", "text": "Done", "task_id": "t1"}),
        json!({
            "id": 2, "role": "changes", "task_id": "t1",
            "files": [{"path": "a.rs", "added": 3, "removed": 1, "diff": "-x\n+y\n"}],
            "result": {
                "pulls": [{"url": "https://github.com/acme/client/pull/42", "verified": true}],
                "checks": [{"command": "cargo test", "passed": false, "exit_code": 1}]
            }
        }),
    ];
    let mut rt = runtime(s, (1280.0, 860.0));
    assert!(!rt.state.chat_side);
    rt.shown(&[
        "bubble-changes-t1",
        "bubble-changes-t1-open",
        "bubble-changes-t1-failure",
        "bubble-changes-t1-view-pr-0",
    ]);
    assert!(!rt.shows("+y"), "diff lines must not expand inside chat");
    assert!(!rt.shows("撤回这些改动"));

    // The summary pill opens the Changes tab, where the two-step revert is.
    rt.tap_key("bubble-changes-t1-open");
    assert!(rt.state.chat_side);
    assert_eq!(rt.state.chat_side_tab, crate::model::ChatSideTab::Changes);
    rt.tap_key("side-changes-t1-revert");
    rt.shown(&["side-changes-t1-revert-go", "side-changes-t1-revert-cancel"]);
    rt.tap_key("side-changes-t1-revert-go");
    assert!(rt.state.actions.iter().any(|a| {
        let a = match a {
            Action::Scoped { action, .. } => action.as_ref(),
            other => other,
        };
        matches!(a, Action::RevertTurn(req) if req.task == "t1")
    }));

    // Once undone the reply says so; reapplying stays in the tab.
    rt.upd(|s| s.messages[1]["reverted_files"] = json!(["a.rs"]));
    assert!(has_key_in(&rt, "side-changes-t1-reapply", "chat-side/"));
    let strip = rt.elements();
    assert!(
        strip
            .iter()
            .any(|e| e.path.contains("bubble-changes-t1/") && e.text == Some(tr("已撤回")))
    );
}

/// Overview stands in for a tab the chat does not have yet, and makes way once it does. Asked for
/// by its own key, it stays. Space presses the keys as a click does.
#[test]
fn overview_stays_once_its_own_key_is_pressed() {
    for asked in [false, true] {
        let mut rt = open_rt((1280.0, 860.0), fixtures::chat_dev_corner);
        rt.tap_key(conversation::CONTEXT_MENU);
        let path = dev_context_path(rt.state.selected.as_deref().unwrap(), None);
        let figures = rt.state.panel_cache[&path].clone();
        rt.upd(|s| {
            s.panel_cache.remove(&path);
        });
        settle_rt(&mut rt);
        assert!(rt.has("chat-side-body") && rt.no("chat-side-context"));
        if asked {
            rt.tap_key("chat-side-toggle");
            assert!(!rt.state.chat_side);
            key_press(&mut rt, Key::Text(" ".into()));
            assert!(rt.state.chat_side);
        }
        rt.upd(|s| s.put(path.clone(), figures));
        settle_rt(&mut rt);
        assert_eq!(rt.has("chat-side-body"), asked);
        assert_eq!(rt.has("chat-side-context"), !asked);
    }
}

/// A select's own words and chevron are the same elements open and shut. Were they renumbered by
/// a layer that comes with the open state, they would fade out beside their new selves.
#[test]
fn opening_a_select_leaves_its_words_where_they_are() {
    let mut s = state();
    s.panel = Some("new-bot".into());
    let mut rt = runtime(s, (1180.0, 900.0));
    settle_rt(&mut rt);
    rt.tap_key("new-bot-options");
    for key in [
        "new-bot-template-trigger",
        "new-bot-group-trigger",
        "new-bot-approval-select-trigger",
    ] {
        let inside = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .filter(|e| e.path.contains(key) && (e.text.is_some() || e.exiting))
                .map(|e| (e.path, e.rect, e.exiting))
                .collect::<Vec<_>>()
        };
        let shut = inside(&rt);
        assert!(!shut.is_empty(), "{key}");
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
            assert_eq!(inside(&rt), shut, "{key}");
        }
        assert!(crate::view::select_open(
            &rt.state,
            key.trim_end_matches("-trigger")
        ));
        key_press(&mut rt, Key::Escape);
        settle_rt(&mut rt);
    }
}

/// What a reply remembered and what it changed share one line under it.
#[test]
fn a_reply_s_memory_and_changes_stand_on_one_line() {
    let mut s = state();
    s.developer = true;
    s.messages = vec![
        json!({"id": 1, "entry": 1, "role": "user", "text": "Fix file", "task_id": "t-both"}),
        json!({"id": 2, "entry": 2, "role": "assistant", "text": "Done.", "task_id": "t-both",
            "memory_receipt": {"memory_updated": true}}),
        json!({
            "id": 3, "role": "changes", "task_id": "t-both",
            "files": [{"path": "a.rs", "added": 16, "removed": 0, "diff": "+b\n"}]
        }),
    ];
    let rt = runtime(s, (1280.0, 860.0));
    let (memory, changes) = (
        rect(&rt, "receipt-memory-2"),
        rect(&rt, "bubble-changes-t-both-open"),
    );
    assert_eq!(memory[1], changes[1], "{memory:?} {changes:?}");
    assert!((changes[0] - (memory[0] + memory[2]) - 6.0).abs() < 0.5);
}

#[test]
fn a_job_from_another_bot_is_one_line_in_the_chat_and_opens_what_the_two_said() {
    use crate::view::bot_exchange::{CARD, fixture};
    let mut s = state();
    fixture::chat(&mut s);
    s.ready = true;
    // The job going on needs the owner once: that stays in the chat.
    s.messages.push(
        json!({"id":"q","role":"question","task_id":"next","text":"",
        "exchange":{"bot":"fixture-main","name":"运营主管","job":"next"},"created_at":"2026-11-06T03:31:00Z",
        "action":{"id":"q","task_id":"next","payload_hash":"h","status":"pending","request":{"body":{
            "questions":[{"question":"要包含退款吗？","options":["要","不要"],"multiple":false}]}}}}),
    );
    let mut rt = runtime(s, (1180.0, 800.0));
    let texts = |rt: &Runtime<State>| -> String {
        let shown = rt.elements();
        shown.iter().filter_map(|e| e.text.as_deref()).collect()
    };
    let chat = texts(&rt);
    assert_eq!(chat.matches("派来的活").count(), 2, "{chat}");
    assert!(chat.contains("进行中") && chat.contains("要包含退款吗？"));
    assert!(chat.contains("已发消息给 3 个 Bot") && chat.contains("给搜索广告加预算"));
    for hidden in ["搜索广告的转化最好", "看一下上周的投放", "交回的结果"] {
        assert!(!chat.contains(hidden), "{hidden}: {chat}");
    }
    rt.hidden(&["thinking-next"]);

    rt.update(|_, tx| tx.focus("handed-job", true));
    key_press(&mut rt, Key::Enter);
    assert_eq!(rt.panel(), Some(CARD));
    let path = "/bots/fixture-ads/exchanges/fixture-main?limit=50&job=job";
    assert!(rt.read(path));
    rt.upd(|s| {
        s.panel_cache.insert(
            path.into(),
            json!({"bots":[],"older":false,"messages":[
                {"id":"job","job":"job","bot":"fixture-main","text":"看一下上周的投放。","created_at":"2026-11-05T12:20:00Z"},
                {"id":"job:answer","job":"job","bot":"fixture-ads","status":"completed","text":"搜索广告的转化最好。","created_at":"2026-11-05T12:23:00Z",
                 "files":[{"id":"f","bot_id":"fixture-ads","filename":"ads.csv","size_bytes":4200}]},
            ]}),
        );
    });
    let window = texts(&rt);
    assert!(window.contains("看一下上周的投放") && window.contains("搜索广告的转化最好"));
    // A right-click in it (a link, a file) opens its menu over the window, not instead of it.
    let [x, y, w, h] = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some("ads.csv"))
        .expect("the file it sent")
        .rect;
    right_tap(&mut rt, x + w / 2.0, y + h / 2.0);
    assert_eq!(rt.panel(), Some(crate::view::context_menu::PANEL));
    assert_eq!(rt.state.menu_over.as_deref(), Some(CARD));
    assert!(rt.has("exchange-close"));
    rt.upd(|s| {
        s.context_menu = None;
        s.panel = s.menu_over.take();
    });
    // The chat moves on behind it, or the backend comes back: it is read again, once.
    rt.upd(|s| {
        s.actions.clear();
        s.backend_session = Some(1);
        s.thinking.clear();
        crate::view::sync_side_reads(s);
        crate::view::sync_side_reads(s);
    });
    assert_eq!(rt.state.actions.len(), 1);
    rt.upd(|s| {
        s.actions.clear();
        s.panel_cache.clear();
        crate::view::sync_side_reads(s);
    });
    assert!(rt.read(path));
    rt.tap_key("exchange-close");
    assert_eq!(rt.panel(), None);

    // Several Bots were asked: one window, a tab for each.
    rt.tap_key("asked:own");
    assert!(rt.read("/bots/fixture-ads/exchanges/fixture-data?limit=50&job=for-fixture-data"));
    rt.tap_key("exchange-peers-1");
    assert!(rt.read("/bots/fixture-ads/exchanges/fixture-copy?limit=50&job=for-fixture-copy"));
}

#[test]
fn a_search_hit_inside_a_job_between_bots_lands_on_its_line() {
    let mut s = state();
    crate::view::bot_exchange::fixture::chat(&mut s);
    let at = |s: &State, text: &str| {
        s.messages
            .iter()
            .position(|m| m["text"].as_str().is_some_and(|t| t.contains(text)))
            .unwrap()
    };
    let (asked, said) = (at(&s, "看一下上周的投放"), at(&s, "搜索广告的转化最好"));
    let line = s.message_key_at(asked).into_owned();
    assert_eq!(crate::view::message_search_target(&s, said, 2, None), line);
    let own = at(&s, "哪个渠道该加预算");
    assert_eq!(
        crate::view::message_search_target(&s, own, 3, None),
        s.message_key_at(own)
    );
}

#[test]
fn what_a_job_between_bots_leaves_to_the_owner_stays_in_the_chat() {
    use crate::view::bot_exchange::fixture;
    let shown = |change: &dyn Fn(&mut State)| {
        let mut s = state();
        fixture::chat(&mut s);
        s.ready = true;
        s.thinking.clear();
        change(&mut s);
        let rt = runtime(s, (1180.0, 800.0));
        let all = rt.elements();
        all.iter()
            .filter_map(|e| e.text.as_deref())
            .collect::<String>()
    };
    let last = |s: &mut State, field: &str, note: &str| {
        let said = s
            .messages
            .iter_mut()
            .find(|m| m["task_id"] == "job" && m["role"] == "assistant");
        let said = said.unwrap();
        said[field] = true.into();
        said["end_note"] = note.into();
    };
    assert!(!shown(&|_| {}).contains("已停止"));
    assert!(shown(&|s| last(s, "stopped", "已停止")).contains("派来的活已停止"));
    // What the owner has to do about a failure, and what the Bot was not allowed to do.
    let failed = shown(&|s| last(s, "failed", "没有这个执行节点"));
    assert!(
        failed.contains("没有完成") && failed.contains("权限和连接"),
        "{failed}"
    );
    let refused = shown(&|s| {
        s.messages.push(json!({"id":"n","role":"system","task_id":"job","notice":true,
            "execution_permission":true,"text":"写入被拒绝","exchange":{"bot":"fixture-main","name":"运营主管","job":"job"}}));
    });
    assert!(refused.contains("写入被拒绝"), "{refused}");
    // The owner's answer to a question goes on with the job, and is still the owner's own words.
    let answered = shown(&|s| {
        s.messages.push(
            json!({"id":"a","role":"user","task_id":"answer","text":"要包含退款",
            "exchange":{"bot":"fixture-main","name":"运营主管","job":"job"}}),
        );
    });
    assert!(answered.contains("要包含退款"), "{answered}");
    assert_eq!(answered.matches("派来的活").count(), 2, "{answered}");
    // A job that waits for its turn is not one that is done.
    assert!(!shown(&|_| {}).contains("进行中"));
    let queued = shown(&|s| {
        for m in s.messages.iter_mut().filter(|m| m["task_id"] == "next") {
            m["exchange"]["queued"] = true.into();
        }
    });
    assert!(queued.contains("派来的活进行中"), "{queued}");
}

#[test]
fn a_search_hit_in_a_report_lands_on_what_its_bot_says_about_it() {
    let mut s = state();
    crate::view::bot_exchange::fixture::chat(&mut s);
    let at =
        |s: &State, f: &dyn Fn(&serde_json::Value) -> bool| s.messages.iter().position(f).unwrap();
    let report = at(&s, &|m| m["reported"] == true);
    let said = at(&s, &|m| m["task_id"] == "back" && m["role"] == "assistant");
    let asked = at(&s, &|m| m["origin"] == "asked");
    let target = |s: &State| crate::view::message_search_target(s, report, 5, None);
    assert_eq!(target(&s), s.message_key_at(said));
    // Nothing said about it yet: the line that says whom it asked.
    s.messages.remove(said);
    assert_eq!(target(&s), s.message_key_at(asked));
}
