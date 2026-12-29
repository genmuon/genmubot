//! UI interaction tests: mail, settings pages, attachments, and the bar over other apps.
use super::*;

#[test]
fn minimized_sidebar_keeps_the_composer_clear_of_the_bookmark_rail() {
    // Emptying the dock should release the space beside the rail.
    for width in [820., 900., 960., 1180.] {
        let rt = open_rt((width, 800.), |s| {
            s.island_dock.layout.columns.clear();
            s.messages[0]["text"] = json!("A long reply. ".repeat(120));
        });
        let [left, _, span, _] = rect(&rt, "island-shelf");
        let [x, _, w, _] = rect(&rt, "composer");
        assert!(
            x >= left + span + 10.,
            "{width}: composer overlaps the rail"
        );
        assert!(
            w >= (width - 170.).min(super::timeline::REPLY_WIDTH),
            "{width}: only {w}pt available at x={x}"
        );
        assert!((x - rect(&rt, "message-bubble")[0]).abs() < 1.);
        assert!(rt.has("sidebar-restore"));
    }
}

#[test]
fn hiding_widgets_with_chat_details_open_keeps_the_owner_row_clear() {
    for width in [930., 1020., 1050., 1160., 1350.] {
        let rt = open_rt((width, 840.), |s| {
            super::island_dock::collapse(s);
            s.chat_side = true;
        });
        let [left, top, span, _] = rect(&rt, "owner-bar");
        let [x, y, w, h] = rect(&rt, "composer");
        assert!(
            x >= left + span + 10. || y + h <= top - 4.,
            "{width}: composer at {x},{y} overlaps the row"
        );
        assert!(w >= 420., "{width}: only {w}pt for the composer");
    }
}

#[test]
fn a_moved_market_card_keeps_the_rail_reachable_after_resize() {
    let mut rt = runtime(state(), (1180., 800.));
    rt.tap_key("market-entry");
    let [left, top, _, _] = rect(&rt, "stage");
    let (x, y) = (left + 8., top + 8.);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 12., y + 6.);
    rt.pointer_move(x + 25., y + 10.);
    rt.pointer_up(x + 25., y + 10.);
    rt.frame(0.);
    let placed = rect(&rt, "stage");
    assert!((placed[0] - left - 25.).abs() < 1., "{placed:?} vs {left}");
    for width in [1440., 900., 1050., 1180.] {
        rt.set_viewport((width, 800.), 1.);
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let [rail, _, span, _] = rect(&rt, "island-shelf");
        let [x, _, w, _] = rect(&rt, "stage");
        assert!(
            x >= rail + span && x + w <= width,
            "market at {x} over rail {rail} at {width}"
        );
    }
    assert_eq!(rect(&rt, "stage"), placed);
    rt.tap_key("market-entry");
    assert!(rt.no("stage"));
}

#[test]
fn a_compact_market_leaves_the_hidden_widgets_controls_available() {
    for (width, height, size) in [(894., 540., 100.), (980., 740., 130.), (1100., 760., 100.)] {
        let mut rt = open_rt((width, height), |s| {
            super::island_dock::collapse(s);
            s.ui_size = size;
        });
        rt.tap_key("market-entry");
        let [x, y, w, h] = rect(&rt, "stage");
        for key in ["island-restore-all", "owner-bar"] {
            let [left, top, span, tall] = rect(&rt, key);
            assert!(
                x >= left + span || y >= top + tall || x + w <= left || y + h <= top,
                "{width} at {size}%: {key} at {left},{top} overlaps stage at {x},{y} {w}x{h}"
            );
        }
        rt.tap_key("market-entry");
        assert!(rt.no("stage"));
        rt.tap_key("island-restore-all");
        assert!(rt.has("island-shelf"));
    }
}

#[test]
fn reading_mail_allows_selecting_copying_and_using_the_action_bar() {
    const TEXT: &str = "Selectable mail text";
    let mut s = state();
    fixtures::mail_letter(&mut s);
    s.selection_bar = vec!["copy".into()];
    s.mail
        .boxes
        .get_mut("fixture-mail")
        .unwrap()
        .letter
        .as_mut()
        .unwrap()
        .text = TEXT.into();
    let clipboard = rune::clipboard::memory();
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.use_clipboard(&clipboard);
    let [x, y, w, h] = rt
        .elements()
        .into_iter()
        .find(|element| element.text.as_deref() == Some(TEXT))
        .unwrap()
        .rect;
    let at = y + h * 0.5;
    rt.pointer_move(x + 1.0, at);
    rt.pointer_down(x + 1.0, at);
    rt.pointer_move(x + w - 1.0, at);
    rt.pointer_up(x + w - 1.0, at);
    rt.frame(0.0);
    assert_eq!(rt.selection().unwrap().text(), TEXT);
    assert!(rt.has("selection-copy"));
    rt.tap_key("selection-copy");
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(TEXT));
    assert_eq!(rt.panel(), Some(super::mail::CARD));

    clipboard.set_text("");
    rt.pointer_move(x + w - 1.0, at);
    rt.pointer_down(x + w - 1.0, at);
    rt.pointer_move(x + 1.0, at);
    rt.pointer_up(x + 1.0, at);
    rt.frame(0.0);
    assert_eq!(rt.selection().unwrap().text(), TEXT);
    right_tap(&mut rt, x + 10.0, at);
    rt.tap_key("context-item-0");
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(TEXT));
    assert_eq!(rt.panel(), Some(super::mail::CARD));
}

#[test]
fn a_mail_draft_subject_uses_edit_commands_and_stays_open() {
    let mut s = state();
    fixtures::mail_compose(&mut s);
    let clipboard = rune::clipboard::memory();
    clipboard.set_text("Subject after paste");
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.use_clipboard(&clipboard);
    let original = rt.state.mail.drafts["fixture-mail"].subject.text.clone();
    let (x, y) = rt.find("mail-draft-subject-fixture-mail").unwrap();
    let context = |rt: &mut Runtime<State>| {
        right_tap(rt, x, y);
        assert!(rt.has("standard-text-menu"));
    };
    context(&mut rt);
    if cfg!(target_os = "macos") {
        // macOS field menus omit Select All (matching native NSMenu); dismiss and select via Cmd+A.
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Command('a'),
            mods: Mods {
                cmd: true,
                logo: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
    } else {
        rt.tap_key("context-item-3");
    }
    assert_eq!(
        rt.state.mail.drafts["fixture-mail"].subject.selected(),
        original
    );
    context(&mut rt);
    rt.tap_key("context-item-1");
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some(original.as_str())
    );
    clipboard.set_text("Subject after paste");
    context(&mut rt);
    rt.tap_key("context-item-2");
    // An asynchronous clipboard reply is applied after the menu has already closed.
    rt.frame(0.0);
    rt.frame(0.0);
    assert_eq!(
        rt.state.mail.drafts["fixture-mail"].subject.text,
        "Subject after paste"
    );
    assert_eq!(rt.panel(), Some(super::mail::CARD));
}

#[test]
fn personal_vault_lists_safe_metadata_and_replaces_only_entered_fields() {
    use crate::view::vault;
    let mut rt = open_rt((1360.0, 900.0), fixtures::settings);
    rt.clicks(&[
        "settings-entry",
        "owner-menu-settings",
        "settings-personal-vault",
    ]);
    assert!(rt.read(vault::PERSONAL_PATH));
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    rt.upd(|s| {
        assert!(vault::answered(
            s,
            vault::PERSONAL_PATH,
            Ok(json!({"items":[
                {"id":id,"kind":"login","title":"测试登录","subtitle":"m•••@example.test"},
                {"id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","kind":"card","title":"差旅卡","subtitle":"•••• 4242"}
            ]}))
        ));
    });
    assert_shows(&rt, &["测试登录", "差旅卡"]);
    rt.clicks(&["vault-categories", "vault-category-card"]);
    assert!(!rt.shows("测试登录") && rt.shows("差旅卡"));
    rt.clicks(&["vault-categories", "vault-category-all"]);
    rt.upd(|s| *s.edit_mut("vault-search") = TextEdit::new("4242"));
    assert!(!rt.shows("测试登录") && rt.shows("差旅卡"));
    rt.upd(|s| {
        s.edits.remove("vault-search");
        s.actions.clear();
    });
    rt.tap_key(&format!("vault-item-{id}"));
    assert!(rt.no("vault-copy-value"));
    rt.tap_key("vault-view");
    let Some(Action::ReadVaultItem { path, ticket }) = last_act(&rt) else {
        panic!("viewing must request the exact vault item");
    };
    let (path, ticket) = (path.clone(), ticket.clone());
    assert_eq!(path, format!("/vault/{id}"));
    let detail = || {
        Ok(json!({"item":{
            "id":id,"kind":"login","title":"测试登录","value":"fixture-saved-value"
        }}))
    };
    rt.upd(|s| {
        assert!(!vault::detail_answered(s, &path, "stale-ticket", detail()));
        assert!(!s.edits.contains_key("vault-read-value"));
        assert!(vault::detail_answered(s, &path, &ticket, detail()));
        assert!(s.edits["vault-read-value"].is_secure());
        assert!(
            !s.panel_cache[vault::PERSONAL_PATH]
                .to_string()
                .contains("fixture-saved-value")
        );
    });
    assert!(rt.has("vault-copy-value") && !rt.shows("fixture-saved-value"));
    rt.tap_key("vault-view");
    assert!(!rt.state.edits.contains_key("vault-read-value") && rt.no("vault-copy-value"));
    rt.upd(|s| {
        s.edits.insert(
            "company-vault-value".into(),
            TextEdit::new("fixture-password").secure(),
        );
    });
    assert!(!rt.shows("fixture-password"));
    rt.tap_key("company-vault-save");
    rt.team_put(
        &format!("/vault/{id}"),
        json!({"kind":"login","title":"测试登录","value":"fixture-password"}),
    );
    assert!(rt.state.edits["company-vault-value"].is_secure());
    rt.update(|s, _| {
        assert!(vault::answered(s, "/vault-saved", Ok(json!({"ok":true}))));
        assert!(!s.edits.contains_key("company-vault-value"));
        assert!(matches!(s.actions.last(), Some(Action::ReadPanel(path)) if path == vault::PERSONAL_PATH));
    });
    rt.tap_key("panel-close");
    assert!(!rt.state.panel_cache.contains_key(vault::PERSONAL_PATH));
}

#[test]
fn vault_scopes_keep_their_bounds_on_hover_and_switch() {
    for width in [390., 1120.] {
        let mut rt = open_rt((width, 860.), fixtures::personal_vault);
        let bounds = rect(&rt, "vault-scopes");
        let shared = rect(&rt, "vault-scope-shared");
        for key in ["vault-scope-bots", "vault-scope-shared"] {
            hover(&mut rt, key);
            assert_eq!(rect(&rt, "vault-scopes"), bounds);
            rt.tap_key(key);
            settle_rt(&mut rt);
            assert_eq!(rect(&rt, "vault-scopes"), bounds);
            assert_eq!(rect(&rt, "vault-scope-shared"), shared);
        }
    }
}

#[test]
fn vault_category_has_no_separate_face() {
    for look in ["flow", "solid", "clay"] {
        let mut rt = open_rt((1120., 860.), fixtures::personal_vault);
        rt.upd(move |s| s.glass_mode = look.into());
        settle_rt(&mut rt);
        for hovered in [false, true] {
            if hovered {
                hover(&mut rt, "vault-categories");
            }
            let category = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("vault-categories"))
                .unwrap();
            assert_eq!(category.fill.a, 0., "{look}, hovered={hovered}");
        }
    }
}

#[test]
fn personal_vault_uses_the_selected_bot_scope_for_each_item() {
    use crate::view::vault;
    const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut rt = open_rt((1120.0, 900.0), fixtures::personal_vault);
    assert!(rt.shows("工作邮箱") && !rt.shows("MAIN_WORKSPACE_KEY"));

    let items = rect(&rt, "vault-items");
    rt.tap_key("company-vault-add");
    assert!(rt.has("workbench-menu"));
    assert_eq!(rect(&rt, "vault-items"), items);
    key_press(&mut rt, Key::Escape);
    settle_rt(&mut rt);
    assert_eq!(rt.panel(), Some(vault::PERSONAL_PAGE));
    assert!(rt.no("workbench-menu"));

    rt.tap_key("vault-scope-bots");
    assert!(!rt.shows("工作邮箱") && rt.shows("MAIN_WORKSPACE_KEY"));
    assert!(!rt.shows("WORK_PARTNER_KEY"));
    rt.clicks(&["vault-bot-picker", "company-vault-bot-fixture-work"]);
    assert!(!rt.shows("MAIN_WORKSPACE_KEY") && rt.shows("WORK_PARTNER_KEY"));

    rt.tap_key(&format!("vault-item-{ID}"));
    rt.tap_key("vault-view");
    let item_path = format!("/vault/bots/fixture-work/items/{ID}");
    assert!(matches!(
        last_act(&rt),
        Some(Action::ReadVaultItem { path, .. }) if path == &item_path
    ));
    rt.upd(|s| {
        s.edits.insert(
            "company-vault-value".into(),
            TextEdit::new("fixture-work-partner-key").secure(),
        );
        s.actions.clear();
    });
    rt.tap_key("company-vault-save");
    rt.team_put(
        &item_path,
        json!({"kind":"key","title":"WORK_PARTNER_KEY","value":"fixture-work-partner-key"}),
    );
    rt.tap_key("vault-scope-shared");
    assert!(rt.shows("工作邮箱") && !rt.state.edits.contains_key("company-vault-value"));
}

#[test]
fn usage_the_remote_screen_the_cat_and_the_market_open_from_the_avatar_menu() {
    for (entry, panel) in [
        ("owner-menu-screen", Some(super::panels::screen::PAGE)),
        ("owner-menu-cat", None),
    ] {
        let mut rt = runtime(state(), (1120.0, 780.0));
        // The bar keeps keys for the two pages opened most; the menu has them all.
        rt.shown(&["usage-entry", "market-entry"]);
        rt.hidden(&["screen-entry", "ask-cat", "space-entry"]);
        rt.tap_key("settings-entry");
        rt.tap_key(entry);
        assert_eq!(rt.panel(), panel, "{entry}");
    }
    let mut rt = runtime(state(), (1120.0, 780.0));
    assert!(!super::island_dock::is_shown(
        &rt.state,
        super::island_dock::USAGE
    ));
    rt.clicks(&["settings-entry", "owner-menu-usage"]);
    assert_eq!(rt.state.panel, None);
    assert!(super::island_dock::is_shown(
        &rt.state,
        super::island_dock::USAGE
    ));
    let mut rt = runtime(state(), (1120.0, 780.0));
    assert!(!super::island_dock::is_shown(
        &rt.state,
        super::space::BOOKMARK
    ));
    rt.clicks(&["settings-entry", "owner-menu-space"]);
    assert_eq!(rt.state.panel, None);
    assert!(super::island_dock::is_shown(
        &rt.state,
        super::space::BOOKMARK
    ));
    let mut rt = runtime(state(), (1120.0, 780.0));
    rt.tap_key("usage-entry");
    rt.shown(&["island-pane-usage"]);
    for key in ["market-entry", "owner-menu-market"] {
        let mut rt = runtime(state(), (1120.0, 780.0));
        if key.starts_with("owner-menu") {
            rt.tap_key("settings-entry");
        }
        rt.tap_key(key);
        assert!(super::market::sheet::shown(&rt.state), "{key}");
        assert_eq!(rt.state.panel, None, "{key}");
    }
}

#[test]
fn appearance_picks_which_of_the_menus_pages_are_buttons_on_the_bar() {
    const KEYS: [&str; 6] = [
        "usage-entry",
        "screen-entry",
        "ask-cat",
        "space-entry",
        "market-entry",
        "settings-key",
    ];
    let on_bar =
        |rt: &Runtime<State>| -> Vec<&str> { KEYS.into_iter().filter(|key| rt.has(key)).collect() };
    let tick = |rt: &mut Runtime<State>, id: &str| {
        let key = format!("bar-button-{id}");
        let seen = key.clone();
        rt.update(move |_, tx| tx.scroll_into_view(seen.clone()));
        rt.tap_key(&key);
    };
    let mut rt = open_rt((1120.0, 780.0), |s| s.panel = Some("appearance".into()));
    assert_eq!(on_bar(&rt), ["usage-entry", "market-entry"]);
    // Every page of the menu can be ticked; the bar draws them in the menu's order.
    assert!(rt.no("bar-button-account"));
    for id in ["settings", "cat", "screen", "space"] {
        tick(&mut rt, id);
    }
    assert_eq!(on_bar(&rt), KEYS);
    assert_eq!(
        rt.state.owner_bar,
        ["usage", "market", "settings", "cat", "screen", "space"]
    );
    // Unticked, Usage moves to the bookmark rail and still opens the Usage widget from the menu.
    tick(&mut rt, "usage");
    tick(&mut rt, "market");
    assert!(!on_bar(&rt).contains(&"usage-entry"));
    assert!(rt.has("island-bookmark-usage"));
    rt.update(|s, _| s.panel = None);
    rt.clicks(&["settings-entry", "owner-menu-usage"]);
    assert_eq!(rt.panel(), None);
    assert!(super::island_dock::is_shown(
        &rt.state,
        super::island_dock::USAGE
    ));

    // The choice is kept on this device, not with the primary's shared preferences: an older
    // phone refuses a preference it does not know. Unknown pages are dropped, none is the default.
    rt.update(|s, _| crate::controller::restore_owner_bar(s, &json!(["cat", "signout"])));
    assert_eq!(rt.state.owner_bar, ["cat"]);
    rt.update(|s, _| crate::controller::restore_owner_bar(s, &Value::Null));
    assert_eq!(rt.state.owner_bar, ["usage", "market"]);
    assert!(
        genmubot_client_core::workbench_preferences(&json!({"ownerBar":["cat"]}))
            .as_object()
            .unwrap()
            .is_empty()
    );

    // With the upgrade key beside all of them, the last still ends inside the bar.
    let mut s = state();
    s.fixture = false;
    s.boot["cli_updates"] = json!([{"name":"Codex"}]);
    s.owner_bar = [
        "usage", "screen", "cat", "space", "market", "account", "settings",
    ]
    .map(String::from)
    .to_vec();
    let rt = runtime(s, (1120.0, 780.0));
    assert!(rt.has("cli-upgrade"));
    let bar = rect(&rt, "owner-bar");
    let last = rect(&rt, "settings-key");
    assert!(last[0] + last[2] <= bar[0] + bar[2], "{last:?} in {bar:?}");
    assert_eq!(
        last[1] + last[3],
        bar[1] + bar[3],
        "last shortcut fits vertically"
    );

    // A team has no remote screen and its members no Genmu account, on the bar or in the list.
    let mut s = state();
    s.boot["team"] = json!({"company":"gen12345678","user":"tanaka","admin":false});
    s.owner_bar = vec!["screen".into(), "account".into(), "usage".into()];
    s.panel = Some("appearance".into());
    let rt = runtime(s, (1120.0, 780.0));
    assert_eq!(on_bar(&rt), ["usage-entry"]);
    assert!(rt.has("bar-button-usage"));
    rt.hidden(&["bar-button-screen", "bar-button-account"]);

    // A phone has no bar to choose for.
    let mut s = state();
    s.selected = None;
    s.panel = Some("appearance".into());
    s.ed("settings-mobile-reading", "on");
    let rt = runtime(s, (390.0, 780.0));
    assert!(rt.has("appearance-glass-row") && rt.no("appearance-bar-buttons"));
}

#[test]
fn a_team_has_no_remote_screen_on_a_desktop_or_a_phone() {
    for admin in [true, false] {
        let team = || json!({"company":"gen12345678","user":"tanaka","admin":admin});
        let mut rt = open_rt((1120.0, 780.0), |s| s.boot["team"] = team());
        rt.tap_key("settings-entry");
        assert!(rt.has("owner-menu-usage") && rt.no("owner-menu-screen"));
        let mut rt = open_rt((390.0, 740.0), |s| s.boot["team"] = team());
        rt.clicks(&["back-bots", "tab-me"]);
        assert!(rt.has("settings-usage") && rt.no("settings-screen"));
    }
}

#[test]
fn a_team_phone_has_no_market_bookmark() {
    let mut s = state();
    s.selected = None;
    s.islands = vec![
        json!({"id":"w","name":"天气","version":"v1","bot_id":"alpha"}),
        json!({"id":"n","name":"笔记","version":"v1","bot_id":"alpha"}),
    ];
    s.boot = json!({"team": {"company":"gen12345678","user":"tanaka","admin":false}});
    let mut rt = runtime(s, (390.0, 780.0));
    rt.tap_key("tab-widgets");
    assert!(rt.has("island-bookmark-n") && rt.no("island-bookmark-market"));
}

#[test]
fn a_team_sub_account_s_storage_page_has_no_data_directory() {
    let mut s = state();
    fixtures::settings(&mut s);
    s.panel = Some(super::panels::storage::PAGE.into());
    s.ready = true;
    let mut rt = runtime(s, (1120.0, 900.0));
    rt.frame(0.0);
    assert!(rt.has("storage-data"));
    // The company's machine keeps a sub-account's data in its workbench.
    rt.upd(|s| {
        s.boot["team"] = json!({"company":"gen12345678","user":"tanaka","admin":false,"guest":true})
    });
    assert!(rt.no("storage-data") && rt.has("download-folder"));
}

#[test]
fn the_language_menu_opens_over_settings_and_picks_a_language() {
    let mut rt = open_rt((1120.0, 900.0), |s| s.panel = Some("settings".into()));
    rt.clicks(&["general-language-trigger", "option4"]);
    assert!(matches!(
        last_act(&rt),
        Some(Action::SetLanguage(code)) if code == "fr"
    ));
}

#[test]
fn a_phone_decides_a_waiting_approval_on_the_bot_list() {
    let phone = || {
        let mut s = state();
        s.selected = None;
        s.bots[1]["pending_actions"] = 1.into();
        s.bots[0]["pinned"] = true.into();
        let action = |id: &str, home: &str| {
            json!({"id":id,"payload_hash":format!("hash-{id}"),"bot_id":home,"home":home,"task_id":"t",
                "connector":"notes","status":"pending","standing":true,"expires_at":1_900_000_000_i64,
                "request":{"connector":"notes","method":"TOOL","path":"/write","query":{},"body":{"api_key":"sk-live-1234","note":"sk-live-1234"}}})
        };
        s.waiting = crate::presentation::waiting(&json!([
            action("one", "beta"),
            action("two", "alpha"),
            {"id":"q","payload_hash":"h","connector":"question","home":"beta","request":{"body":{"questions":[]}}},
        ]));
        assert_eq!(s.waiting.len(), 2, "questions stay in their chat");
        assert!(!s.waiting[0].to_string().contains("sk-live-1234"));
        s
    };

    // The desktop keeps the row's count and decides in the chat.
    let wide = runtime(phone(), (1180.0, 800.0));
    assert!(wide.no("waiting-one"));

    let mut rt = runtime(phone(), (390.0, 900.0));
    // The card sits under its Bot's row; a pinned Bot's comes first, under the Bot's name.
    let top = |rt: &Runtime<State>, key: &str| rect(rt, key)[1];
    assert!(top(&rt, "waiting-two") < top(&rt, "bot-beta"));
    assert!(top(&rt, "bot-beta") < top(&rt, "waiting-one"));
    let named = rt.elements();
    let named: Vec<_> = named
        .iter()
        .filter(|e| e.key.as_deref() == Some("waiting-from"))
        .collect();
    assert_eq!(named.len(), 1);
    assert_eq!(named[0].text.as_deref(), Some("小助手"));
    for id in ["one", "two"] {
        assert!(rt.no(&format!("approve-always-{id}")));
    }
    rt.tap_key("approve-one");
    assert!(
        matches!(last_act(&rt), Some(Action::Approve {id,payload_hash,allow:true,..}) if id == "one" && payload_hash == "hash-one")
    );
    rt.tap_key("reject-two");
    assert!(
        matches!(last_act(&rt), Some(Action::Approve {id,payload_hash,allow:false,..}) if id == "two" && payload_hash == "hash-two")
    );
    assert_eq!(rt.state.selected, None, "a decision does not open the chat");

    // Decided on another device, a card passes the focus to no key of the next one.
    for key in ["reject-one", "approve-one"] {
        let mut s = phone();
        s.waiting[0]["home"] = json!("alpha");
        let mut rt = runtime(s, (390.0, 900.0));
        rt.update(|_, tx| tx.focus(key, true));
        rt.frame(0.0);
        rt.upd(|s| s.waiting.retain(|action| action["id"] != "one"));
        key_press(&mut rt, Key::Text(" ".into()));
        assert!(rt.state.actions.is_empty(), "{key}");
    }
}

#[test]
fn approval_decision_is_bound_to_the_payload_actually_shown() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"approval-entry","role":"approval","text":"修改文件", "action":{"id":"approve-1","payload_hash":"displayed-hash","status":"pending", "request":{"method":"POST","path":"/files","body":{"name":"example.txt"}}}}),
    ];
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("approve-approve-1");
    assert!(
        matches!(last_act(&rt), Some(Action::Approve {id,payload_hash,allow:true,..}) if id == "approve-1" && payload_hash == "displayed-hash")
    );
}

#[test]
fn mail_change_approval_reads_the_letters_it_names_once() {
    use crate::mail_operations::{MailAction, MailStatus, Mailbox};
    let mut s = state();
    s.backend_session = Some(7);
    s.mail.session = Some(7);
    s.mail.boxes.insert(
        "box".into(),
        Mailbox {
            status: Some(MailStatus {
                address: Some("me@example.com".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    s.messages = vec![
        json!({"id":"approval-entry","role":"approval","text":"修改邮件", "action":{"id":"approve-1","connector":"mail","payload_hash":"h","status":"pending", "request":{"method":"PATCH","path":"/box/messages/7,8","query":{"folder":"INBOX"},"body":{"seen":true}}}}),
    ];
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.frame(0.0);
    let reads = |rt: &Runtime<State>| {
        rt.state
            .mail
            .actions
            .iter()
            .filter_map(|action| match action {
                MailAction::ReadApproval { scope, ids } => scope.approval_path(ids.as_deref()).ok(),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let asked = reads(&rt);
    assert!(asked.contains(&"/mail/box/folders".to_owned()));
    let letters = "/mail/box/messages?folder=INBOX&ids=7%2C8".to_owned();
    assert!(asked.contains(&letters));
    rt.state.mail.actions.clear();
    rt.frame(0.0);
    assert!(reads(&rt).is_empty(), "a read is asked for once");
    rt.upd(|s| {
        s.mail
            .boxes
            .get_mut("box")
            .unwrap()
            .approval_reads
            .get_mut(&letters)
            .unwrap()
            .1 = Some(
            json!({"address":"me@example.com","messages":[{"id":"7","subject":"Hello","from":"a@example.com"}]}),
        );
    });
    let shown = |needle: &str| rt.shows(needle);
    assert!(shown("Hello"));
    assert!(shown("me@example.com"));
}

fn pending_secret_question() -> Runtime<State> {
    let mut s = state();
    s.messages = vec![
        json!({"id":"question-entry","role":"question","text":"安全输入", "action":{"id":"q-1","bot_id":"alpha","payload_hash":"question-hash","status":"pending","request":{"body":{"questions":[{"question":"请输入测试值","secret":true}]}}}}),
    ];
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("secret-q-1-question-hash/scroll/input");
    rt
}

#[test]
fn chat_secret_mask_tracks_typing_deletion_and_paste() {
    let mut rt = pending_secret_question();
    let field = "secret-q-1-question-hash";
    let check = |rt: &Runtime<State>, length: usize| {
        let edit = &rt.state.edits[field];
        assert!(edit.is_masked());
        assert_eq!(edit.text.chars().count(), length);
        assert_eq!(edit.display().0, "•".repeat(length));
    };
    for n in 1..=24 {
        key_press(&mut rt, Key::Text("x".into()));
        check(&rt, n);
    }
    for n in (0..24).rev() {
        key_press(&mut rt, Key::Backspace);
        check(&rt, n);
    }
    rt.paste("a界b");
    rt.frame(0.0);
    check(&rt, 3);
    key_press(&mut rt, Key::Left);
    rt.paste("xy");
    rt.frame(0.0);
    check(&rt, 5);
    assert_eq!(rt.state.edits[field].text, "a界xyb");
    key_mods(
        &mut rt,
        Key::Left,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    rt.paste("z");
    rt.frame(0.0);
    check(&rt, 5);
    assert_eq!(rt.state.edits[field].text, "a界xzb");
    assert!(rt.state.actions.is_empty());
}

#[test]
fn pasted_multiline_secret_answer_keeps_bytes_masked_and_can_retry() {
    let mut rt = pending_secret_question();
    let input = "secret-q-1-question-hash";
    rt.paste("synthetic-first-line\r\nsynthetic-second-line\r\n");
    rt.frame(0.0);
    key_press(&mut rt, Key::End);
    assert_eq!(
        rt.state.edits[input].display().0,
        rune::edit::MULTILINE_SECURE_MASK
    );
    let expected = "synthetic-first-line\r\nsynthetic-second-line\r\n";
    assert_eq!(rt.state.edit(input).text, expected);
    assert!(
        !rt.elements()
            .iter()
            .filter_map(|e| e.text.as_deref())
            .any(|text| text.contains("synthetic-"))
    );
    assert!(rt.shows(&tr("保存到个人保险箱")));
    rt.tap_key("secret-submit-q-1");
    assert_eq!(rt.state.edit(input).text, expected);
    assert!(
        matches!(last_act(&rt), Some(Action::Answer {id,payload_hash,answer,secret:Some(secret),secrets:None,skip:false,bot:Some(bot)}) if id == "q-1" && payload_hash == "question-hash" && answer == "secret" && secret == expected && bot == "alpha")
    );
    rt.update(|s, _| {
        s.actions.clear();
        s.error = Some("fixture save failed".into());
    });
    rt.tap_key("secret-submit-q-1");
    assert!(
        matches!(last_act(&rt), Some(Action::Answer {secret:Some(secret), ..}) if secret == expected)
    );
    rt.update(|s, _| {
        let mut messages = s.messages.clone();
        messages[0]["action"]["status"] = json!("answered");
        s.replace_messages(messages);
    });
    assert!(!rt.state.edits.contains_key(input));
}

#[test]
fn secret_fields_are_masked_required_and_cleared_together() {
    let fields = ["openId", "appKey", "base_url", "productCode"];
    let mut rt = open_rt((390.0, 840.0), |s| {
        s.messages = vec![json!({"id":"entry","role":"question","action":{
            "id":"q","payload_hash":"hash","status":"pending","bot_id":"alpha",
            "request":{"body":{"questions":[{"question":"test","secret":true,"secret_fields":fields}]}}
        }})];
    });
    let mut top = 0.0;
    for name in fields {
        let key = format!("secret-q-hash-{name}");
        assert!(rt.has_text(name));
        let y = rect(&rt, &key)[1];
        assert!(y > top);
        top = y;
        rt.tap_key("secret-submit-q");
        assert!(rt.state.actions.is_empty());
        rt.tap_key(&format!("{key}/scroll/input"));
        rt.paste(format!("synthetic-{name}"));
        rt.frame(0.0);
        assert!(rt.state.edits[&key].is_masked());
    }
    let refresh = |s: &mut State, status: &str| {
        let mut messages = s.messages.clone();
        messages[0]["action"]["status"] = json!(status);
        s.replace_messages(messages);
    };
    rt.upd(|s| refresh(s, "pending"));
    assert!(!rt.shows("synthetic-"));
    assert!(!rt.state.composer.text.contains("synthetic-"));
    assert!(!rt.state.messages[0].to_string().contains("synthetic-"));
    assert!(rt.state.drafts.values().all(|v| !v.contains("synthetic-")));
    rt.tap_key("secret-submit-q");
    let Some(Action::Answer {
        answer,
        secret: Some(secret),
        skip: false,
        ..
    }) = last_act(&rt)
    else {
        panic!("missing secret answer");
    };
    assert_eq!(answer, "secret");
    assert_eq!(
        serde_json::from_str::<Value>(secret).unwrap(),
        json!({"openId":"synthetic-openId","appKey":"synthetic-appKey",
            "base_url":"synthetic-base_url","productCode":"synthetic-productCode"})
    );
    rt.upd(|s| refresh(s, "answered"));
    assert!(!rt.state.edits.keys().any(|k| k.starts_with("secret-q-")));

    rt.upd(|s| {
        s.actions.clear();
        refresh(s, "pending");
        for name in fields {
            s.edits.insert(
                format!("secret-q-hash-{name}"),
                TextEdit::new("synthetic").secure(),
            );
        }
    });
    rt.tap_key("secret-skip-q");
    assert!(matches!(
        last_act(&rt),
        Some(Action::Answer {
            secret: None,
            skip: true,
            ..
        })
    ));
    assert!(!rt.state.edits.keys().any(|k| k.starts_with("secret-q-")));
}

#[test]
fn changed_question_payload_never_reuses_a_previous_secret_input() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"question-entry","role":"question","text":"安全输入", "action":{"id":"q-1","payload_hash":"new-hash","status":"pending","request":{"body":{"questions":[{"question":"输入测试值","secret":true}]}}}}),
    ];
    s.edits.insert(
        "secret-q-1-old-hash".into(),
        TextEdit::new("synthetic-old-value").secure(),
    );
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("secret-submit-q-1");
    assert!(rt.state.actions.is_empty());
    assert!(rt.state.edit("secret-q-1-new-hash").text.is_empty());
}

#[test]
fn skipping_a_secret_question_clears_input_and_sends_only_the_skip_answer() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"question-entry","role":"question","text":"安全输入", "action":{"id":"q-1","payload_hash":"shown","status":"pending","request":{"body":{"questions":[{"question":"输入测试值","secret":true}]}}}}),
    ];
    s.edits.insert(
        "secret-q-1-shown".into(),
        TextEdit::new("synthetic-discarded-value").secure(),
    );
    let mut rt = runtime(s, (1120.0, 780.0));
    let skip = tr("跳过");
    rt.tap_key("secret-skip-q-1");
    assert!(
        rt.state
            .edits
            .get("secret-q-1-shown")
            .is_none_or(|edit| edit.text.is_empty())
    );
    assert!(
        rt.state
            .edits
            .values()
            .all(|edit| !edit.text.contains("synthetic-discarded-value"))
    );
    assert!(
        matches!(rt.state.actions.as_slice(),[Action::Answer {id,payload_hash,answer,secret:None,secrets:None,skip:true,bot:Some(bot)}]
        if id=="q-1" && payload_hash=="shown" && answer==&skip && bot=="alpha")
    );
}

#[test]
fn multi_secret_question_card_masks_all_inputs_preserves_across_refresh_and_submits_together() {
    let mut s = state();
    s.messages = vec![json!({
        "id": "multi-secret-entry",
        "role": "question",
        "text": "Secure input",
        "action": {
            "id": "q-multi",
            "bot_id": "alpha",
            "payload_hash": "multi-hash",
            "status": "pending",
            "request": {
                "body": {
                    "questions": [
                        {"question": "Enter the sample account ID", "secret": true},
                        {"question": "Enter the sample API key", "secret": true}
                    ]
                }
            }
        }
    })];
    let mut rt = runtime(s, (1120.0, 780.0));
    let key0 = "secret-q-multi-multi-hash-0";
    let key1 = "secret-q-multi-multi-hash-1";
    rt.state
        .edits
        .insert(key0.into(), TextEdit::new("synthetic-open-id").secure());
    rt.frame(0.0);
    // Partial input must not submit yet.
    rt.tap_key("secret-submit-q-multi");
    assert!(rt.state.actions.is_empty());

    rt.state
        .edits
        .insert(key1.into(), TextEdit::new("synthetic-open-key").secure());
    // Pending SSE message refresh preserves all multi-secret edit slots.
    rt.update(|s, _| {
        let messages = s.messages.clone();
        s.replace_messages(messages);
    });
    assert_eq!(rt.state.edit(key0).text, "synthetic-open-id");
    assert_eq!(rt.state.edit(key1).text, "synthetic-open-key");

    rt.tap_key("secret-submit-q-multi");
    assert!(matches!(
        last_act(&rt),
        Some(Action::Answer {
            id,
            payload_hash,
            answer,
            secret: None,
            secrets: Some(secrets),
            skip: false,
            bot: Some(bot),
        }) if id == "q-multi"
            && payload_hash == "multi-hash"
            && answer == "secret"
            && secrets == &vec!["synthetic-open-id".to_string(), "synthetic-open-key".to_string()]
            && bot == "alpha"
    ));

    rt.upd(|s| {
        s.actions.clear();
        let mut messages = s.messages.clone();
        messages[0]["action"]["payload_hash"] = json!("combined");
        messages[0]["action"]["request"]["body"]["questions"][1]["secret_fields"] =
            json!(["key", "region"]);
        s.replace_messages(messages);
    });
    assert!(!rt.state.edits.contains_key(key0));
    assert!(!rt.state.edits.contains_key(key1));
    rt.upd(|s| {
        for (field, value) in [("0", "first"), ("1-key", "fixture"), ("1-region", "test")] {
            s.edits.insert(
                format!("secret-q-multi-combined-{field}"),
                TextEdit::new(value).secure(),
            );
        }
    });
    rt.tap_key("secret-submit-q-multi");
    let Some(Action::Answer {
        secret: None,
        secrets: Some(items),
        ..
    }) = last_act(&rt)
    else {
        panic!("missing combined answer");
    };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0], "first");
    assert_eq!(
        serde_json::from_str::<Value>(&items[1]).unwrap(),
        json!({"key":"fixture","region":"test"})
    );
    rt.upd(|s| {
        let mut messages = s.messages.clone();
        messages[0]["action"]["status"] = json!("answered");
        s.replace_messages(messages);
    });
    assert!(
        !rt.state
            .edits
            .keys()
            .any(|key| key.starts_with("secret-q-multi-"))
    );
}

#[test]
fn a_connection_card_opens_the_service_it_names_or_is_skipped() {
    let mut s = state();
    s.boot["connectors"] =
        json!([{"id":"notion","name":"Notion","status":"disconnected","auth":"mcp"}]);
    let raw = json!({"id":"q-connect","bot_id":"alpha","payload_hash":"h","status":"pending",
        "connector":"question","request":{"body":{"questions":[
            {"question":"Notes live in Notion","options":[],"connector":"notion"}]}}});
    let action = crate::presentation::waiting_questions(&json!([raw])).remove(0);
    assert_eq!(
        crate::view::sidebar::tray_action_summary(&s, &action),
        genmubot_client_core::i18n::t("连接 {0}", &["Notion"])
    );
    s.messages
        .push(json!({"id":"entry","role":"question","text":"","action":action}));
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("connect-skip-q-connect");
    assert!(matches!(
        last_act(&rt),
        Some(Action::Answer { id, payload_hash, secret: None, skip: false, .. })
            if id == "q-connect" && payload_hash == "h"
    ));
    rt.state.busy = false;
    rt.frame(0.0);
    rt.tap_key("connect-open-q-connect");
    rt.frame(0.0);
    assert!(rt.has("connection-card") || rt.has("connection-primary"));
}

#[test]
fn terminal_handoff_card_copies_opens_terminal_attaches_output_and_skips() {
    let cmd = "sudo brew install ripgrep";
    let cwd = "/Users/demo/project";
    let mut s = state();
    s.messages.push(json!({
        "id": "term-entry",
        "role": "question",
        "text": "",
        "action": {
            "id": "q-term",
            "bot_id": "alpha",
            "payload_hash": "term-hash",
            "status": "pending",
            "request": {
                "body": {
                    "questions": [{
                        "question": "请在本机终端执行 sudo 安装 ripgrep",
                        "options": [],
                        "command": cmd,
                        "cwd": cwd
                    }]
                }
            }
        }
    }));
    let clipboard = rune::clipboard::memory();
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.use_clipboard(&clipboard);

    assert!(rt.has("terminal-cwd-q-term"));
    assert!(rt.has("code-terminal-cmd-q-term"));
    assert!(rt.has("terminal-open-q-term"));
    assert!(rt.has("terminal-done-q-term"));
    assert!(rt.has("terminal-skip-q-term"));

    rt.tap_key("terminal-open-q-term");
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(cmd));
    assert!(rt.has("terminal-hint-q-term"));
    assert!(matches!(
        last_act(&rt),
        Some(Action::OpenTerminal { cwd: Some(dir) }) if dir == cwd
    ));

    rt.tap_key("terminal-output-toggle-q-term");
    assert!(rt.has("terminal-output-q-term"));
    rt.state.edits.insert(
        "terminal-out-q-term-term-hash".into(),
        TextEdit::new("ripgrep 14.1.1 installed"),
    );
    rt.frame(0.0);
    rt.tap_key("terminal-done-q-term");
    assert!(matches!(
        last_act(&rt),
        Some(Action::Answer {
            id,
            payload_hash,
            answer,
            secret: None,
            secrets: None,
            skip: false,
            bot: None,
        }) if id == "q-term"
            && payload_hash == "term-hash"
            && answer.contains("ripgrep 14.1.1 installed")
    ));
    // The server may still refuse it, or not be reached.
    assert_eq!(
        rt.state.edit("terminal-out-q-term-term-hash").text,
        "ripgrep 14.1.1 installed"
    );

    rt.tap_key("terminal-skip-q-term");
    assert!(matches!(
        last_act(&rt),
        Some(Action::Answer {
            id,
            payload_hash,
            answer,
            secret: None,
            secrets: None,
            skip: false,
            bot: None,
        }) if id == "q-term"
            && payload_hash == "term-hash"
            && answer == &tr("已跳过该终端命令。")
    ));
}

#[test]
fn unready_state_never_dispatches_a_send() {
    let mut s = state();
    s.ready = false;
    s.composer = TextEdit::new("保留草稿");
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("send");
    assert!(rt.state.actions.is_empty());
    assert_eq!(rt.state.composer.text, "保留草稿");
}

#[test]
fn stop_remains_available_while_another_mutation_is_in_flight() {
    let mut s = state();
    s.running = true;
    s.thinking = vec![("visible".into(), "b".into(), String::new())];
    s.busy = true;
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("stop");
    rt.upd(|s| s.composer = TextEdit::new("待发送"));
    rt.tap_key("send");
    assert!(matches!(rt.state.actions.as_slice(), [Action::Stop(task)] if task == "visible"));
}

#[test]
fn unsent_bookmarks_survive_server_thread_refresh_and_keep_their_own_draft() {
    let mut s = state();
    s.pending.insert("alpha".into(), vec!["unsent".into()]);
    s.drafts.insert("alpha#unsent".into(), "分页草稿".into());
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.clicks(&["chat-side-toggle", conversation::THREAD_MENU]);
    rt.tap_key("thread-unsent");
    assert_eq!(rt.state.thread.as_deref(), Some("unsent"));
    assert_eq!(rt.state.composer.text, "分页草稿");
    assert!(has_action(
        &rt,
        |a| matches!(a,Action::SelectThread(Some(id), _) if id=="unsent")
    ));
}

#[test]
fn a_press_beside_the_remote_screen_leaves_it_open_and_escape_still_closes_it() {
    let mut rt = open_rt((1180.0, 800.0), fixtures::screen);
    tap(&mut rt, 8.0, 400.0);
    assert_eq!(rt.panel(), Some(panels::screen::PAGE));
    key_press(&mut rt, Key::Escape);
    assert!(rt.state.panel.is_none());
}

#[test]
fn return_answers_a_question_that_can_be_undone_and_escape_backs_out_one_step() {
    let key = |rt: &mut Runtime<State>, key: Key| {
        key_press(rt, key);
    };
    let mut s = state();
    s.threads.push(json!({"id":"saved","title":"已保存"}));
    s.thread = Some("saved".into());
    let mut rt = runtime(s, (1120.0, 780.0));
    click_chat_action(&mut rt, "thread-close");
    assert!(rt.has("thread-close-confirm"));
    key(&mut rt, Key::Enter);
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::CloseThread {
            confirmed: true,
            ..
        })
    ));

    rt.upd(|s| {
        s.panel = None;
        s.closing_thread = None;
    });
    rt.clicks(&["settings-entry", "owner-menu-settings"]);
    set_ed(&mut rt, "custom-theme", "#123456");
    key(&mut rt, Key::Escape);
    assert!(rt.state.panel.is_some() && !rt.state.edits.contains_key("custom-theme"));
    key(&mut rt, Key::Escape);
    assert!(rt.state.panel.is_none());
}

#[test]
fn escape_in_the_composer_lets_go_of_the_quoted_message() {
    let mut s = state();
    s.messages = vec![json!({
        "id": 7, "entry": 7, "role": "assistant", "text": "内容",
        "created_at": "2026-11-06T12:00:00Z"
    })];
    let mut rt = runtime(s, (1120.0, 780.0));
    hover(&mut rt, "message-bubble");
    rt.tap_key("message-reply-7");
    assert!(rt.state.selected_references().reply.is_some());
    rt.tap_key("composer-input/scroll/input");
    key_press(&mut rt, Key::Escape);
    assert!(rt.state.selected_references().reply.is_none());
}

#[test]
fn settings_is_a_modal_over_the_existing_conversation() {
    let mut rt = runtime(state(), (1180.0, 800.0));
    rt.clicks(&["settings-entry", "owner-menu-settings"]);
    rt.shown(&["settings-modal", "chat-surface"]);
    let modal = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("settings-modal"))
        .unwrap();
    assert_eq!(modal.rect, [210.0, 120.0, 760.0, 560.0]);
    key_press(&mut rt, Key::Escape);
    assert!(rt.state.panel.is_none());
}

#[test]
fn every_settings_page_can_be_opened_and_closed_on_desktop_and_narrow_windows() {
    // The open build has no Genmu account page; a build that adds one tests it there.
    let pages = ["settings", "appearance", "providers", "mail", "about"];
    for (size, narrow) in [((1180.0, 800.0), false), ((390.0, 740.0), true)] {
        let mut rt = runtime(state(), size);
        if narrow {
            rt.tap_key("back-bots");
        }
        rt.tap_key(if narrow { "tab-me" } else { "settings-entry" });
        if !narrow {
            assert!(rt.no("owner-menu-account"));
            rt.tap_key("owner-menu-settings");
        }
        assert!(rt.no("settings-account"));
        for page in pages {
            rt.tap_key(&format!("settings-{page}"));
            assert_eq!(rt.panel(), Some(page));
            assert!(rt.has("settings-page-scroll"), "{page}");
            assert_eq!(rt.no("settings-appearance"), narrow, "{page}");
            if narrow {
                rt.tap_key("settings-back");
                assert!(rt.has("settings-appearance"), "{page}");
            }
        }
        rt.tap_key("panel-close");
        assert!(rt.state.panel.is_none());
        assert_eq!(rt.state.selected.as_deref(), (!narrow).then_some("alpha"));
    }
}

#[test]
fn default_enter_sends_but_shift_enter_keeps_a_newline() {
    let mut rt = open_rt((1120.0, 780.0), |s| s.composer = TextEdit::new("首行"));
    rt.tap_key("composer-input/scroll/input");
    key_mods(
        &mut rt,
        Key::Enter,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    assert!(rt.state.actions.is_empty());
    assert!(rt.state.composer.text.contains('\n'));
    key_press(&mut rt, Key::Enter);
    assert!(matches!(last_act(&rt), Some(Action::Send { .. })));
}

#[test]
fn modified_send_mode_inserts_plain_enter_before_the_next_chinese_line() {
    let mut rt = open_rt((1120.0, 780.0), |s| s.send_key = "mod".into());
    rt.tap_key("composer-input/scroll/input");
    commit_ime(&mut rt, "第一行中文");
    key_press(&mut rt, Key::Enter);
    commit_ime(&mut rt, "第二行中文");
    assert_eq!(rt.state.composer.text, "第一行中文\n第二行中文");
    assert!(rt.state.actions.is_empty());
    key_mods(
        &mut rt,
        Key::Enter,
        Mods {
            cmd: true,
            ..Mods::default()
        },
    );
    assert!(
        matches!(last_act(&rt), Some(Action::Send { sent, .. }) if sent == "第一行中文\n第二行中文")
    );
}

#[test]
fn composition_enter_does_not_insert_a_newline_or_send_in_modified_send_mode() {
    let mut rt = open_rt((1120.0, 780.0), |s| s.send_key = "mod".into());
    rt.tap_key("composer-input/scroll/input");
    rt.ime(Ime::Preedit("zhongwen".into(), Some((0, 8)), Vec::new()));
    rt.frame(0.0);
    key_press(&mut rt, Key::Enter);
    assert!(rt.state.composer.text.is_empty() && rt.state.actions.is_empty());
    commit_ime(&mut rt, "中文");
    assert_eq!(rt.state.composer.text, "中文");
}

#[test]
fn code_copy_keeps_literal_source_and_pastes_multiline_chinese_without_sending() {
    let mut s = state();
    s.messages =
        vec![json!({"id":"code","role":"assistant","text":"```text\n第一行中文\n第二行中文\n```"})];
    let clipboard = rune::clipboard::memory();
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.use_clipboard(&clipboard);
    rt.tap_key("code-copy-0");
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some("第一行中文\n第二行中文")
    );
    rt.tap_key("composer-input/scroll/input");
    rt.update(|_, tx| tx.request_paste());
    rt.frame(0.0);
    assert_eq!(rt.state.composer.text, "第一行中文\n第二行中文");
    assert!(rt.state.actions.is_empty());
}

#[test]
fn assistant_markdown_omits_raw_html_and_keeps_remote_images_as_alt_text() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"untrusted","role":"assistant","text":"<script>unsafeProbe()</script>\n\n![图片说明](https://example.invalid/secret.png)\n\n**保留正文**"}),
    ];
    let rt = runtime(s, (1120.0, 780.0));
    let visible = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(visible.contains("图片说明"));
    assert!(visible.contains("保留正文"));
    assert!(!visible.contains("unsafeProbe"));
    assert!(!visible.contains("example.invalid"));
    assert!(rt.state.actions.is_empty());
}

#[test]
fn multiple_files_dropped_on_the_composer_keep_their_chat_scope_and_disable_send() {
    let mut rt = open_rt((1120.0, 780.0), |s| {
        s.composer = TextEdit::new("和附件一起发")
    });
    let point = rt.find("composer").unwrap();
    rt.drop_files(
        vec!["/tmp/合成文档.txt".into(), "/tmp/合成表格.csv".into()],
        Some(point),
    );
    rt.frame(0.0);
    rt.frame(0.0);
    assert!(
        matches!(last_act(&rt),Some(Action::UploadFiles{scope,files}) if scope.bot=="alpha" && scope.key=="alpha" && files.len()==2)
    );
    assert_eq!(rt.state.pending_uploads().len(), 2);
    rt.tap_key("send");
    assert!(!has_action(&rt, |a| matches!(a, Action::Send { .. })));
    // Files in the box keep the send key while the Bot works.
    rt.upd(|s| s.running = true);
    assert!(rt.no("stop") && rt.has("send"));
}

#[test]
fn the_attachment_menu_opens_a_picker_and_late_selection_keeps_its_original_bot() {
    let mut rt = runtime(state(), (1120.0, 780.0));
    rt.tap_key("composer-plus");
    assert_eq!(rt.panel(), Some("composer-tools"));
    assert!(rt.has("composer-vault-open"));
    rt.tap_key("attach-file");
    assert!(rt.state.panel.is_none());
    assert!(matches!(
        rt.file_dialog(),
        Some((rune::FileDialogKind::Open, _))
    ));
    rt.tap_key("bot-beta");
    rt.resolve_file_dialog(Some("/tmp/合成选择.txt".into()))
        .unwrap();
    rt.frame(0.0);
    rt.frame(0.0);
    assert_eq!(rt.state.selected.as_deref(), Some("beta"));
    assert!(rt.state.pending_uploads().is_empty());
    assert_eq!(rt.state.uploads.get("alpha").map(Vec::len), Some(1));
    assert!(has_action(
        &rt,
        |a| matches!(a,Action::UploadFiles{scope,files} if scope.bot=="alpha"&&scope.key=="alpha"&&files.len()==1)
    ));
}

#[test]
fn cancelling_the_attachment_picker_keeps_the_draft_and_adds_nothing() {
    let mut s = state();
    s.boot["team"] = json!({"user":"tanaka","admin":false});
    s.bots[0]["team"] = json!({"role":"member"});
    s.composer = TextEdit::new("选择前的草稿");
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("composer-plus");
    assert!(rt.state.panel.is_none(), "no menu for one choice");
    rt.resolve_file_dialog(None).unwrap();
    rt.frame(0.0);
    assert_eq!(rt.state.composer.text, "选择前的草稿");
    assert!(rt.state.pending_uploads().is_empty());
    assert!(!has_action(&rt, |a| matches!(
        a,
        Action::UploadFiles { .. }
    )));
}

#[test]
fn pasting_a_private_key_saves_its_original_bytes_in_the_selected_personal_bot() {
    use crate::view::vault;

    let mut s = state();
    s.boot["team"] = json!({"user":"member","me":"member","admin":false});
    s.composer = TextEdit::new("保留聊天草稿");
    let mut rt = runtime(s, (1120.0, 880.0));
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\r\nZml4dHVyZQ==\r\n-----END OPENSSH PRIVATE KEY-----\r\n";
    rt.tap_key("composer-input/scroll/input");
    rt.paste(key);
    rt.frame(0.0);
    assert_eq!(rt.state.composer.text, "保留聊天草稿");
    assert_eq!(rt.panel(), Some(vault::PERSONAL_PAGE));
    assert_eq!(rt.edit("company-vault-bot"), "alpha");
    let existing = json!({"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","kind":"key","title":"API_KEY"});
    let mut list = json!({"items":[existing],"bots":[
        {"id":"alpha","name":"Alpha","items":[]},
        {"id":"beta","name":"Beta","items":[existing]}
    ]});
    rt.upd(|s| {
        assert!(vault::answered(s, vault::PERSONAL_PATH, Ok(list.clone())));
        s.ed("company-vault-name", "API_KEY");
        s.actions.clear();
    });
    let input = &rt.state.edits["company-vault-value"];
    assert!(input.is_secure());
    assert_eq!(input.text.as_bytes(), key.as_bytes());
    assert!(!rt.shows("Zml4dHVyZQ=="));
    rt.press("company-vault-save");
    assert!(matches!(rt.state.actions.as_slice(), [Action::Team {
        path, change: TeamChange::Put(body), ..
    }] if path.starts_with("/vault/bots/alpha/items/")
        && body == &json!({"kind":"key","title":"API_KEY","value":key})));

    list["bots"][0]["items"] = json!([existing]);
    rt.upd(|s| {
        assert!(vault::answered(s, vault::PERSONAL_PATH, Ok(list)));
        s.actions.clear();
    });
    assert!(rt.shows(&tr("已经有同名的了")));
    rt.press("company-vault-save");
    assert!(rt.state.actions.is_empty());
}

#[test]
fn pasted_png_goes_to_attachments_without_putting_bytes_or_a_path_in_the_composer() {
    let mut rt = runtime(state(), (1120.0, 780.0));
    rt.tap_key("composer-input/scroll/input");
    // The clipboard router needs only this synthetic 1×1 PNG header; no decoder or file is used.
    let png = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
    ];
    let image = rune::ClipboardImage::from_png(png.clone()).unwrap();
    rt.paste_content(rune::ClipboardContent::new("").with_image(image));
    rt.frame(0.0);
    rt.frame(0.0);
    assert!(rt.state.composer.text.is_empty());
    assert!(
        matches!(last_act(&rt),Some(Action::UploadBytes{scope,bytes,..}) if scope.key=="alpha"&&bytes==&png)
    );
    assert_eq!(rt.state.pending_uploads().len(), 1);
}

#[test]
fn copied_words_are_pasted_as_words_even_with_a_picture_beside_them() {
    let png = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
    ];
    for (words, picture) in [
        // Spreadsheet cells, one of them, and a picture a browser copied with its address.
        ("苹果\t3\n梨\t5", false),
        ("total:5", false),
        ("https://example.com/a.png", true),
    ] {
        let mut rt = runtime(state(), (1120.0, 780.0));
        rt.tap_key("composer-input/scroll/input");
        let image = rune::ClipboardImage::from_png(png.clone()).unwrap();
        rt.paste_content(rune::ClipboardContent::new(words).with_image(image));
        rt.frame(0.0);
        rt.frame(0.0);
        assert_eq!(
            rt.state.composer.text,
            if picture { "" } else { words },
            "{words}"
        );
        assert_eq!(
            rt.state.pending_uploads().len(),
            usize::from(picture),
            "{words}"
        );
    }
}

#[test]
fn an_attachment_only_message_sends_the_displayed_file_ids() {
    let mut s = state();
    s.draft_attachments.insert(
        "alpha".into(),
        vec![json!({"id":"file-1","filename":"合成文档.txt","size_bytes":32})],
    );
    let mut rt = runtime(s, (1120.0, 780.0));
    assert!(rt.has("attachment-file-1"));
    rt.tap_key("send");
    assert!(
        matches!(last_act(&rt),Some(Action::Send{bot,key,sent,attachment_ids,..}) if bot=="alpha"&&key=="alpha"&&sent.is_empty()&&attachment_ids==&["file-1"])
    );
}

#[test]
fn removing_an_attachment_is_a_scoped_request_and_keeps_the_chip_until_confirmed() {
    let mut s = state();
    s.draft_attachments.insert(
        "alpha".into(),
        vec![json!({"id":"file-1","filename":"合成文档.txt","size_bytes":32})],
    );
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("attachment-remove-file-1");
    assert!(
        matches!(last_act(&rt),Some(Action::RemoveAttachment{scope,id}) if scope.key=="alpha"&&id=="file-1")
    );
    assert!(rt.has("attachment-file-1"));
    assert!(rt.state.attachment_busy());
    rt.tap_key("send");
    assert!(!has_action(&rt, |a| matches!(a, Action::Send { .. })));
}

#[test]
fn failed_attachment_recovery_has_a_real_retry_and_does_not_send() {
    let mut s = state();
    s.fixture = false;
    s.backend_session = Some(0);
    s.attachment_ready.clear();
    s.attachment_errors
        .insert("alpha".into(), "合成恢复错误".into());
    s.composer = TextEdit::new("恢复前保留草稿");
    context_already_read(&mut s);
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("send");
    // Only the conversation's context read (its context ring), nothing sent.
    assert!(rt.state.actions.is_empty());
    rt.tap_key("attachment-reload");
    assert!(
        matches!(rt.state.actions.as_slice(),[Action::Scoped {session:0,action}]
            if matches!(action.as_ref(),Action::LoadDrafts {scope,revision:0,read:1}
                if scope.session==0 && scope.bot=="alpha" && scope.key=="alpha" && scope.thread.is_none()))
    );
    assert_eq!(rt.state.composer.text, "恢复前保留草稿");
}

#[test]
fn attachment_error_and_background_run_leave_compact_pill_and_avoid_duplicate_toast() {
    let mut s = state();
    let msg = "消息或附件中含有密钥，请通过保险箱保存。";
    s.attachment_errors.insert("alpha".into(), msg.into());
    s.error = Some(msg.into());
    let mut rt = runtime(s, (1120.0, 780.0));
    assert!(
        rt.has("composer-height-grip"),
        "composer must exit compact pill radius when attachment-error is shown"
    );
    assert!(rt.has("attachment-error"));
    assert!(rt.has("attachment-error-close"));
    assert!(rt.no("attachment-reload"));
    assert!(
        rt.no("error-toast"),
        "duplicate error-toast must not stack above identical attachment-error banner"
    );

    rt.tap_key("attachment-error-close");
    assert!(rt.no("attachment-error"));
    assert!(rt.state.error.is_none());
    assert!(
        rt.no("composer-height-grip"),
        "dismissing the attachment error returns the empty composer to compact pill mode"
    );

    rt.update(|s, _| {
        s.background.push(crate::model::BackgroundRun {
            task_id: "bg-1".into(),
            title: "整理文件".into(),
        });
    });
    rt.frame(0.0);
    assert!(
        rt.has("composer-height-grip"),
        "composer must exit compact pill radius when background runs are shown"
    );
}

#[test]
fn clicking_a_file_opens_the_restricted_preview_only_after_the_click() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"file-entry","role":"file","file":{"id":"file-1","bot_id":"alpha","filename":"合成文档.txt","size_bytes":32}}),
    ];
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.state.content.is_none());
    rt.tap_key("file-open-file-1");
    assert!(
        matches!(rt.state.content.as_ref(),Some(crate::desktop::content::Request::File{bot,id,name})if bot=="alpha"&&id=="file-1"&&name=="合成文档.txt")
    );
    let modal = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("settings-modal"))
        .unwrap();
    assert_eq!(modal.rect, [100.0, 20.0, 980.0, 760.0]);
    let slot = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("content-slot"))
        .unwrap();
    assert!(slot.rect[2] > 900.0 && slot.rect[3] > 600.0);
    rt.tap_key("content-close");
    assert!(rt.state.content.is_none() && rt.state.panel.is_none());
}

#[test]
fn preview_links_require_an_explicit_native_confirmation() {
    let mut s = state();
    content::open_file(
        &mut s,
        "alpha".into(),
        "file-1".into(),
        "合成文档.txt".into(),
    );
    let link = format!("https://example.invalid/article?token={}", "k".repeat(600));
    s.content_link = Some(link.clone());
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.state.actions.is_empty());
    // A card over the window that names the site and never the address itself.
    let sheet = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("content-link-confirmation"))
        .unwrap();
    assert_eq!(sheet.rect[0], 390.0);
    assert_eq!(sheet.rect[2], 400.0);
    let words: Vec<String> = all_texts(&rt);
    assert!(words.iter().any(|w| w == "example.invalid"));
    assert!(!words.iter().any(|w| w.contains("token")));
    assert!(super::island_dock::covers_content(&rt.state));
    rt.tap_key("content-link-open");
    assert!(matches!(last_act(&rt),Some(Action::OpenUrl(url))if *url==link));
    assert!(rt.state.content_link.is_none());
    assert!(!super::island_dock::covers_content(&rt.state));
}

#[test]
fn a_docked_letter_asks_about_its_link_in_the_same_card() {
    let mut s = state();
    fixtures::mail_letter(&mut s);
    let ask = |s: &mut State, link: &str| {
        s.island_dock.feedback.insert(
            "fixture-mail".into(),
            super::island_dock::Feedback {
                status: None,
                link: Some(link.into()),
                ..Default::default()
            },
        );
    };
    ask(&mut s, "https://example.invalid/a/long/way?token=secret");
    let mut rt = runtime(s, (1180.0, 800.0));
    let words: Vec<String> = all_texts(&rt);
    assert!(words.iter().any(|w| w == "example.invalid"));
    assert!(!words.iter().any(|w| w.contains("token")));
    rt.tap_key("content-link-cancel");
    assert!(rt.state.actions.is_empty());
    assert!(rt.state.island_dock.feedback["fixture-mail"].link.is_none());
    assert!(rt.no("content-link-confirmation"));
    // A widget put away asks nothing, and hides nothing.
    super::island_dock::minimize(&mut rt.state, "fixture-mail");
    ask(&mut rt.state, "https://example.invalid/");
    assert!(!super::island_dock::covers_content(&rt.state));
}

#[test]
fn svg_attachment_opens_only_in_the_isolated_page() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"file-entry","role":"file","file":{"id":"svg-1","bot_id":"alpha","filename":"untrusted.svg"}}),
    ];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("file-download-svg-1");
    assert!(matches!(
        last_act(&rt),
        Some(Action::Download(crate::model::DownloadTarget::File { bot, id, name }))
            if bot == "alpha" && id == "svg-1" && name == "untrusted.svg"
    ));
    rt.tap_key("file-open-svg-1");
    assert!(matches!(
        &rt.state.content,
        Some(crate::content_host::Request::File { id, .. }) if id == "svg-1"
    ));
    assert!(rt.state.image_region.is_none());
}

#[test]
fn a_long_file_name_stays_inside_its_message() {
    let mut s = state();
    // A long, ordinary Markdown filename still gets the file controls.
    let name = "关于第三季度销售汇总以及明年预算调整的几点说明和后续安排".repeat(4) + ".md";
    s.messages = vec![
        json!({"id":"sent-file","entry":8,"role":"user","text":"","attachments":[
            {"id":"sent-1","filename":name,"size_bytes":12}]}),
    ];
    let rt = runtime(s, (1180.0, 800.0));
    // The download button is the card's last thing: with it inside, so is the name before it.
    let (download, bubble) = (
        rect(&rt, "file-download-sent-1"),
        rect(&rt, "message-bubble"),
    );
    assert!(download[0] + download[2] <= bubble[0] + bubble[2]);
    let line = rect(&rt, "message-line");
    assert!(bubble[0] >= line[0] && bubble[0] + bubble[2] <= line[0] + line[2]);
}

fn chat_mail(id: &str) -> Value {
    json!({"id":id,"bot_id":"alpha","filename":"meeting.eml","size_bytes":516,
        "mail":{"subject":"Re: 週報 / 项目评审","from":"Mika <mika@example.test>","date":"2026-12-15T01:30:00Z"}})
}

#[test]
fn a_mail_drop_opens_as_mail_in_the_composer_and_in_the_sent_bubble() {
    for size in [(1180.0, 800.0), (390.0, 810.0), (320.0, 710.0)] {
        for draft in [true, false] {
            let mut s = state();
            if draft {
                s.draft_attachments
                    .insert(s.draft_key(), vec![chat_mail("letter")]);
            } else {
                s.messages = vec![
                    json!({"id":"source","entry":8,"role":"user","text":"","attachments":[chat_mail("letter")]}),
                ];
            }
            let mut rt = runtime(s, size);
            let key = if draft {
                "attachment-open-letter"
            } else {
                "file-open-letter"
            };
            assert!(!has_text(&rt, "meeting.eml"));
            assert!(has_text(&rt, "Re: 週報 / 项目评审"));
            let [x, _, w, _] = rect(&rt, key);
            let outer = rect(
                &rt,
                if draft {
                    "composer-attachments"
                } else {
                    "message-bubble"
                },
            );
            assert!(
                x >= outer[0] - 0.5 && x + w <= outer[0] + outer[2] + 0.5,
                "{size:?} {key}: {x} {w} in {outer:?}"
            );
            click(&mut rt, key);
            assert_eq!(rt.state.panel.as_deref(), Some("content"));
            assert!(rt.state.source_preview.is_some());
            assert_eq!(rt.state.selected_attachments().len(), usize::from(draft));
            assert!(rt.state.actions.is_empty());
        }
    }
}

#[test]
fn removing_a_mail_card_does_not_open_it_or_send_its_draft() {
    let mut s = state();
    s.composer = TextEdit::new("My notes");
    s.draft_attachments
        .insert(s.draft_key(), vec![chat_mail("letter")]);
    let mut rt = runtime(s, (390.0, 810.0));
    click(&mut rt, "attachment-remove-letter");
    assert!(rt.state.source_preview.is_none());
    assert_eq!(rt.state.composer.text, "My notes");
    assert!(matches!(
        last_act(&rt),
        Some(Action::RemoveAttachment { .. })
    ));
}

#[test]
fn an_attachment_only_owner_message_opens_and_downloads_its_original_file() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"sent-file","entry":8,"role":"user","text":"","attachments":[
            {"id":"sent-1","bot_id":"alpha","filename":"中文.txt","size_bytes":41}
        ]}),
    ];
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("file-download-sent-1");
    assert!(
        matches!(last_act(&rt), Some(Action::Download(crate::model::DownloadTarget::File { bot, id, name }))
        if bot == "alpha" && id == "sent-1" && name == "中文.txt")
    );
    rt.tap_key("file-open-sent-1");
    assert!(
        matches!(rt.state.content.as_ref(), Some(crate::content_host::Request::File {bot,id,name})
        if bot == "alpha" && id == "sent-1" && name == "中文.txt")
    );
}

#[test]
fn the_opacity_row_stays_inside_its_card_on_a_phone() {
    let mut s = state();
    s.panel = Some("appearance".into());
    s.glass_mode = "flow".into();
    s.ed("settings-mobile-reading", "on");
    let rt = runtime(s, (390.0, 844.0));
    let right = |found: &dyn Fn(&rune::ElementInfo) -> bool| {
        rt.elements()
            .iter()
            .filter(|e| found(e))
            .map(|e| e.rect[0] + e.rect[2])
            .fold(0.0, f32::max)
    };
    let end = crate::theme::tr("不透明");
    let words = right(&|e| e.text.as_deref() == Some(end.as_str()));
    let cards = right(&|e| {
        e.key
            .as_deref()
            .is_some_and(|k| k.starts_with("colour-theme-"))
    });
    assert!(
        cards > 0.0 && (words - cards).abs() < 1.0,
        "{words} {cards}"
    );
}

#[test]
fn ask_bot_shows_its_picker_once_ticked_and_the_bar_asks_only_the_bot_picked() {
    let mut s = state();
    s.panel = Some("appearance".into());
    s.selection_bar = vec!["translate".into()];
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("general-selection-ask-trigger") && rt.has("selection-preview-translate"));
    rt.press("selection-pick-ask");
    assert_eq!(rt.state.selection_bar, ["translate", "ask"]);
    rt.frame(0.0);
    assert!(rt.has("selection-preview-ask"));
    rt.press("general-selection-ask-trigger");
    rt.tap_key("option2");
    assert_eq!(rt.state.selection_bar, ["translate", "bot:beta"]);

    rt.upd(|s| s.panel = None);
    // Long enough after the last press not to count as its second click.
    rt.frame(1.0);
    // A double-click takes one Chinese character, too few for the bar: a drag takes the line.
    let [x, y, w, h] = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some("你好。今天想聊些什么？"))
        .unwrap()
        .rect;
    rt.pointer_move(x + 1.0, y + h * 0.5);
    rt.pointer_down(x + 1.0, y + h * 0.5);
    rt.pointer_move(x + w - 1.0, y + h * 0.5);
    rt.pointer_up(x + w - 1.0, y + h * 0.5);
    rt.frame(0.0);
    assert!(rt.has("selection-bot:beta"));
    rt.hidden(&["selection-ask", "selection-bot:alpha"]);
    rt.tap_key("selection-bot:beta");
    assert_eq!(rt.state.selected.as_deref(), Some("beta"));

    // Unticked, the picker goes with it.
    rt.upd(|s| s.panel = Some("appearance".into()));
    rt.press("selection-pick-ask");
    assert_eq!(rt.state.selection_bar, ["translate"]);
    assert!(rt.no("general-selection-ask-trigger"));
}

#[test]
fn the_selection_bar_opens_only_over_chat_words_let_go_of_and_leaves_with_esc_or_the_window() {
    for ui_size in [100.0, 125.0] {
        let mut s = state();
        s.ui_size = ui_size;
        s.messages = vec![
            json!({"id": "m1", "role": "assistant", "text": "Selectable"}),
            json!({"id": "m2", "role": "assistant", "text": "x"}),
            json!({"id": "m3", "role": "assistant", "text": "Another"}),
        ];
        let mut rt = runtime(s, (1000.0, 700.0));
        rt.on_key = Some(super::window_key);
        // One letter is not worth a bar.
        double_click_text(&mut rt, "x");
        assert!(selection_bar_at(&rt).is_none());
        let words = double_click_text(&mut rt, "Selectable");
        assert_eq!(rt.state.selection.as_deref(), Some("Selectable"));
        let bar = selection_bar_at(&rt).expect("the bar over the words");
        // Just above the words and across them.
        let gap = 6.0 * ui_size / 100.0;
        assert_eq!(bar[1] + bar[3], words[1] - gap, "{bar:?} {words:?}");
        assert!(bar[0] <= words[0] && bar[0] + bar[2] >= words[0] + words[2]);
        // Where the pointer goes after doesn't move it.
        rt.pointer_move(words[0], words[1] + 200.0);
        rt.frame(0.0);
        assert_eq!(selection_bar_at(&rt), Some(bar));
        // Esc puts it away; a selection made with keys brings none back.
        let key = |key| rune::KeyEvent {
            key,
            mods: Default::default(),
        };
        rt.key(key(rune::Key::Escape));
        rt.frame(0.0);
        assert!(selection_bar_at(&rt).is_none());
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('a'),
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.frame(0.0);
        assert!(rt.selection().is_some_and(|sel| !sel.text().is_empty()));
        assert!(selection_bar_at(&rt).is_none());
        // Another window coming forward puts it away.
        double_click_text(&mut rt, "Another");
        assert_eq!(rt.state.selection.as_deref(), Some("Another"));
        rt.window_focus(false);
        rt.frame(0.0);
        settle_rt(&mut rt);
        assert!(selection_bar_at(&rt).is_none());
    }
}

#[test]
fn ask_bot_picks_the_bot_chosen_when_two_share_a_name() {
    let mut s = state();
    s.panel = Some("appearance".into());
    s.selection_bar = vec!["ask".into()];
    let name = s.bots[0]["name"].clone();
    s.bots[1]["name"] = name;
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.press("general-selection-ask-trigger");
    rt.tap_key("option2");
    assert_eq!(rt.state.selection_bar, ["bot:beta"]);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn the_bar_over_other_apps_has_its_switch_and_asks_for_the_permission_it_lacks() {
    let mut s = state();
    s.panel = Some("appearance".into());
    s.selection_trusted = false;
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("general-selection-permission"));
    rt.press("general-selection-anywhere");
    assert!(rt.state.selection_anywhere);
    assert!(rt.has("general-selection-permission"));
}

#[test]
fn notification_preferences_and_autostart_use_the_native_controls() {
    let mut s = state();
    s.panel = Some("settings".into());
    s.autostart_available = true;
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("general-notifications");
    assert!(rt.state.notify);
    rt.tap_key("general-notification-preview");
    assert!(rt.state.notification_preview);
    // This computer's rows are at the page's foot.
    let (x, y) = rt.find("general-settings").expect("the settings page");
    rt.wheel(x, y, -2000.0);
    rt.frame(0.0);
    rt.tap_key("general-autostart");
    assert!(matches!(last_act(&rt), Some(Action::SetAutostart(true))));
    assert!(
        !rt.state.autostart,
        "OS confirmation owns the persisted autostart state"
    );
}

#[test]
fn unconfirmed_cli_login_stays_retryable_and_shows_the_confirmation_phase() {
    for id in ["claude", "cursor", "antigravity"] {
        let mut s = provider_state();
        s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([
            {"id":id,"installed":true,"enabled":true,"signed_in":null,"models":[]}
        ]);
        s.ed("providers-open", id);
        let mut rt = runtime(s, (1180.0, 800.0));
        let login = format!("provider-login-{id}");
        assert!(rt.has(&login) && !rt.has_text("已登录"));

        rt.upd(|s| {
            s.boot["cli_jobs"] = json!([
                {"id":"pending","provider":id,"stage":"signing_in","confirming":true,
                    "url":"https://example.invalid/login","takes_code":false}
            ]);
        });
        assert!(rt.has_text("已提交，等 CLI 确认…"));
        rt.hidden(&[&login, &format!("provider-login-url-{id}")]);
    }
}

#[test]
fn antigravity_models_are_available_without_claiming_oauth_success() {
    let mut s = provider_state();
    s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([
        {"id":"antigravity","name":"Antigravity","installed":true,"enabled":true,"signed_in":true,
            "models":[{"id":"fixture-model","name":"Fixture model"}]}
    ]);
    s.ed("providers-open", "antigravity");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.frame(0.0);
    let shows = |word: &str| -> Vec<[f32; 4]> {
        let all = rt.elements();
        let found = all.iter().filter(|e| e.text.as_deref() == Some(word));
        found.map(|e| e.rect).collect()
    };
    // The navigation title is the only name. The card aligns status with its actions.
    let names = shows("Antigravity");
    assert_eq!(names.len(), 1);
    let status = shows("可用")[0];
    let more = rect(&rt, "provider-more-trigger");
    assert!(status[1] >= names[0][1] + names[0][3] - 0.5);
    assert!((status[1] + status[3] * 0.5 - more[1] - more[3] * 0.5).abs() < 0.5);
    assert!(shows("已登录").is_empty());
    assert!(rt.no("provider-login-antigravity"));

    rt.upd(|s| {
        s.boot["cli_jobs"] = json!([
            {"id":"agy-exit","provider":"antigravity","stage":"failed","sign_in_failed":true,
                "error":"请填写授权码。","output":"fixture diagnostic"}
        ]);
    });
    rt.shown(&["provider-login-antigravity"]);
    assert!(more_menu_has(&mut rt, "provider-output-toggle-antigravity"));
}

#[test]
fn cli_confirmation_replaces_only_an_earlier_sign_in_failure() {
    let mut s = provider_state();
    s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([
        {"id":"cursor","installed":true,"enabled":true,"signed_in":false,"models":[]}
    ]);
    s.boot["cli_jobs"] = json!([
        {"id":"sign-in","provider":"cursor","stage":"failed","sign_in_failed":true,
            "error":"fixture failure","output":"fixture diagnostic"}
    ]);
    s.ed("providers-open", "cursor");
    let mut rt = runtime(s, (1180.0, 800.0));
    // The failure's output is offered from the provider's `⋯` menu.
    let warning = "provider-output-toggle-cursor";
    rt.shown(&["provider-login-cursor"]);
    assert!(more_menu_has(&mut rt, warning));

    rt.upd(|s| {
        s.panel_cache.get_mut("/providers").unwrap()["providers"][0]["signed_in"] = true.into()
    });
    assert!(!more_menu_has(&mut rt, warning) && rt.has_text("已登录"));

    rt.upd(|s| s.boot["cli_jobs"][0]["sign_in_failed"] = false.into());
    assert!(more_menu_has(&mut rt, warning));
}

#[test]
fn providers_list_beside_the_chosen_ones_settings_and_a_phone_goes_back_to_the_list() {
    let with_preset = || {
        let mut s = provider_state();
        s.panel_cache.get_mut("/providers").unwrap()["presets"] =
            json!([{"id":"openrouter","name":"OpenRouter","engine":"codex"}]);
        s
    };
    let mut rt = runtime(with_preset(), (1180.0, 800.0));
    // Desktop opens on the full-width grouped provider list; clicking a provider drills into it.
    assert!(rt.has("provider-toggle-codex") && rt.no("provider-visible-codex-gpt-test"));
    rt.tap_key("provider-toggle-codex");
    assert!(rt.has("provider-visible-codex-gpt-test") && rt.has("provider-codex-hide-all"));
    assert!(rt.no("provider-codex-show-all"));
    set_ed(&mut rt, "provider-filter-codex", "no match");
    rt.hidden(&["provider-codex-hide-all", "provider-codex-show-all"]);
    rt.upd(|s| {
        s.edits.remove("provider-filter-codex");
    });
    // Back returns cleanly to the provider list; unlisted vendors wait behind the `+` button.
    rt.tap_key("providers-back");
    assert!(rt.no("vendor-toggle-openrouter"));
    add_vendor(&mut rt, "openrouter");
    assert!(rt.has("vendor-save-openrouter") && rt.no("provider-visible-codex-gpt-test"));
    rt.tap_key("providers-back");
    assert!(rt.has("provider-toggle-codex"));

    let mut s = with_preset();
    s.ed("settings-mobile-reading", "on");
    let mut rt = runtime(s, (390.0, 780.0));
    assert!(rt.no("provider-visible-codex-gpt-test"));
    rt.tap_key("provider-toggle-codex");
    assert!(rt.has("provider-visible-codex-gpt-test") && rt.no("vendor-add-trigger"));
    rt.tap_key("providers-back");
    assert!(rt.has("vendor-add-trigger"));
    assert_eq!(rt.panel(), Some("providers"));
}

#[test]
fn each_computer_has_a_providers_tab_whose_cli_is_set_up_there() {
    let mut s = provider_state();
    s.put("/computers", json!({"computers":[{"id":"mac","name":"这台 Mac"},{"id":"mac-0123456789ab","name":"Studio","online":true}]}));
    let studio = "/providers?computer=mac-0123456789ab";
    s.put(studio, json!({"providers":[{"id":"codex","name":"Codex","installed":false,"enabled":true,"signed_in":null,"preferred":null,"hidden":[],"added":[],"models":[]}],"vendors":[],"presets":[],"cli_jobs":[],"cli_updates":[]}));
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("provider-install-codex") && rt.no("providers-node-api-upgrade"));
    pick_computer(&mut rt, "mac-0123456789ab");
    assert!(rt.has("providers-node-api-upgrade"));
    assert_eq!(last_read(&rt), Some(studio));
    // Drill into Codex on that desktop and install it there.
    rt.clicks(&["provider-toggle-codex", "provider-install-codex"]);
    assert!(matches!(
        last_act(&rt),
        Some(Action::ProviderOperation { operation, computer: Some(computer), .. })
            if operation == "install" && computer == "mac-0123456789ab"
    ));
    // A Bot set to run there reads its models from there.
    rt.update(|s, _| s.bots[0]["computer"] = json!("mac-0123456789ab"));
    let bot = rt.state.bots[0]["id"].as_str().map(str::to_owned);
    assert_eq!(rt.state.providers_path(bot.as_deref()), studio);
}

#[test]
fn the_primary_and_a_team_node_list_all_providers_with_node_specific_controls() {
    let mut s = provider_state();
    s.boot["team"] = json!({"admin":true});
    let providers = json!([
        {"id":"codex","name":"Codex","installed":false,"enabled":true,"signed_in":false},
        {"id":"claude","name":"Claude Code","installed":false,"enabled":true},
        {"id":"cursor","name":"Cursor","installed":false,"enabled":false},
        {"id":"antigravity","name":"Antigravity","installed":false,"enabled":false},
        {"id":"opencode","name":"OpenCode","installed":false,"enabled":false}
    ]);
    let presets = json!([
        {"id":"openai","name":"OpenAI","engine":"codex"},
        {"id":"anthropic","name":"Anthropic","engine":"claude"}
    ]);
    let primary = s.panel_cache.get_mut("/providers").unwrap();
    primary["providers"] = providers.clone();
    primary["providers"][0]["installed"] = true.into();
    primary["presets"] = presets.clone();
    s.put(
        "/computers",
        json!({"computers":[{"id":"primary"},{"id":"studio","name":"Studio","online":true}]}),
    );
    s.put(
        "/providers?computer=studio",
        json!({
            "isolated_primary":true,
            "node_vendors":true,
            "providers":providers,
            "presets":presets,
            "vendors":[],
            "cli_updates":[{"name":"Codex"}]
        }),
    );
    let mut rt = runtime(s, (1180.0, 800.0));
    let catalogue = [
        "provider-toggle-codex",
        "provider-toggle-claude",
        "provider-toggle-cursor",
        "provider-toggle-antigravity",
        "provider-toggle-opencode",
        "vendor-toggle-openai",
        "vendor-toggle-anthropic",
    ];
    for row in catalogue {
        assert!(rt.has(row), "{row}");
    }
    rt.tap_key("provider-toggle-codex");
    assert!(rt.has("provider-login-codex"));
    rt.tap_key("providers-back");

    pick_computer(&mut rt, "studio");
    assert!(rt.has("providers-isolated-primary"));
    for row in catalogue {
        assert!(rt.has(row), "{row}");
    }
    assert!(rt.no("providers-computer-upgrade"));
    // Its vendors are the presets: no custom one, in the list or behind the plus.
    assert!(rt.no("vendor-toggle-new"));
    if rt.has("vendor-add-trigger") {
        rt.tap_key("vendor-add-trigger");
        assert!(rt.no("vendor-add-new"));
        rt.upd(|s| super::toggle_select(s, "vendor-add"));
    }
    rt.tap_key("provider-toggle-codex");
    rt.hidden(&["provider-login-codex", "provider-install-codex"]);
    rt.tap_key("providers-back");
    rt.tap_key("vendor-toggle-anthropic");
    assert!(
        rt.no("vendor-save-anthropic")
            && rt.has_text("个人主服务器上的团队 Bot 只支持 Codex 预设供应商")
    );
    rt.tap_key("providers-back");
    rt.tap_key("vendor-toggle-openai");
    assert!(rt.has("vendor-save-openai"));
    assert!(!rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("需要先安装"))
    }));

    rt.upd(|s| {
        s.edits.insert(
            "vendor-key-openai".into(),
            TextEdit::new("fixture-node-api-key").secure(),
        );
    });
    rt.tap_key("vendor-save-openai");
    assert!(matches!(last_act(&rt),
        Some(Action::SaveVendor { id: Some(id), computer: Some(computer), body })
        if id == "openai" && computer == "studio" && body == &json!({"api_key":"fixture-node-api-key"})));

    rt.upd(|s| {
        s.actions.clear();
        let catalogue = s.panel_cache.get_mut("/providers?computer=studio").unwrap();
        catalogue["providers"][0]["installed"] = true.into();
        catalogue["vendors"] = json!([{"id":"openai","engine":"codex","has_key":true,
            "models":[{"id":"fixture-model"}],"hidden":[],"added":[]}]);
    });
    rt.tap_key("provider-visible-openai-fixture-model");
    let (id, op, pc, b) = last_provider_op(&rt);
    assert_eq!(
        (id, op, pc, &b["hidden"]),
        (
            "openai",
            "choices",
            Some("studio"),
            &json!(["fixture-model"])
        )
    );

    pick_computer(&mut rt, "primary");
    assert!(rt.no("providers-isolated-primary"));
    rt.clicks(&["providers-back", "provider-toggle-codex"]);
    assert!(rt.has("provider-login-codex"));
}

#[test]
fn team_opencode_installs_and_connects_in_the_same_primary_provider_row() {
    let mut s = provider_state();
    s.boot["team"] = json!({"admin":true});
    let data = s.panel_cache.get_mut("/providers").unwrap();
    data["providers"] = json!([{"id":"opencode","name":"OpenCode","enabled":true,"installed":false,"installable":true,"signed_in":false,"team_console":true,"models":[]}]);
    data["presets"] = json!([{"id":"opencode-console","name":"OpenCode Console","engine":"opencode","keys_page":"https://opencode.ai/console"}]);
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has("provider-toggle-opencode"));
    assert!(rt.no("vendor-toggle-opencode-console") && rt.no("vendor-save-opencode-console"));
    rt.clicks(&["provider-toggle-opencode", "provider-install-opencode"]);
    assert_provider_op(&rt, "opencode", "install", None);

    rt.upd(|s| {
        s.actions.clear();
        s.boot["cli_jobs"] = json!([{"provider":"opencode","stage":"installing"}]);
    });
    assert!(rt.no("provider-install-opencode"));
    rt.tap_key("provider-cancel-opencode");
    assert_provider_op(&rt, "opencode", "cancel", None);

    rt.upd(|s| {
        s.actions.clear();
        s.boot["cli_jobs"] = json!([]);
    });
    rt.tap_key("provider-install-opencode");
    rt.upd(|s| {
        s.actions.clear();
        s.boot["cli_jobs"] = json!([{"provider":"opencode","stage":"done"}]);
        s.panel_cache.get_mut("/providers").unwrap()["providers"][0]["installed"] = true.into();
        s.edits.insert(
            "vendor-key-opencode-console".into(),
            TextEdit::new("fixture-api-key").secure(),
        );
    });
    assert!(rt.no("provider-install-opencode") && rt.no("provider-login-opencode"));
    rt.tap_key("vendor-save-opencode-console");
    assert!(matches!(last_act(&rt),
        Some(Action::SaveVendor { id: Some(id), computer: None, body })
        if id == "opencode-console" && body == &json!({"api_key":"fixture-api-key"})));
}

#[test]
fn an_isolated_mac_shows_machine_sign_in_status_and_refreshes_only_that_node() {
    // Its owner signs in and upgrades every CLI here, as on the primary's own page.
    const STUDIO: &str = "/providers?computer=studio";
    let mut s = provider_state();
    s.boot["team"] = json!({"admin":true});
    s.panel_cache.get_mut("/providers").unwrap()["providers"][0]["signed_in"] = false.into();
    s.put(
        "/computers",
        json!({"computers":[{"id":"primary"},{"id":"studio","name":"Studio","online":true}]}),
    );
    s.put(STUDIO,
        json!({
            "isolated_primary":true, "machine_cli_subscriptions":true, "node_vendors":true,
            "providers":[
                {"id":"codex","name":"Codex","installed":true,"enabled":true,"signed_in":true,
                    "installable":true,"models":[{"id":"studio-model","name":"Studio model"}]},
                {"id":"claude","name":"Claude Code","installed":true,"enabled":false,"signed_in":false,
                    "unavailable_reason":"更新本机 Claude Code","installable":false},
                {"id":"cursor","name":"Cursor","installed":true,"enabled":true,"signed_in":null,"installable":true},
                {"id":"opencode","name":"OpenCode","installed":false,"enabled":false,"installable":true}
            ],
            "cli_updates":[{"id":"codex","name":"Codex","current":"1.0.0","latest":"1.0.1"}],
            "vendors":[], "presets":[{"id":"openai","name":"OpenAI","engine":"codex"}]
        }),
    );
    let mut rt = runtime(s, (1180.0, 800.0));
    let set_jobs = |rt: &mut Runtime<State>, jobs: Value| {
        rt.upd(|s| {
            s.actions.clear();
            s.panel_cache.get_mut(STUDIO).unwrap()["cli_jobs"] = jobs;
        });
    };
    rt.tap_key("provider-toggle-codex");
    assert!(rt.has("provider-login-codex"));
    rt.tap_key("providers-back");
    pick_computer(&mut rt, "studio");
    // Its refresh sits on the CLI heading, not on a row of its own.
    rt.hidden(&["providers-isolated-primary", "provider-login-codex"]);
    assert!(rt.has("providers-refresh-machine-cli") && rt.has("provider-toggle-codex"));
    rt.shown(&["provider-toggle-claude", "vendor-toggle-openai"]);
    assert!(rt.has_text("已登录"));
    // Its owner chooses which of its CLI's models show, as on any computer.
    rt.clicks(&[
        "provider-toggle-codex",
        "provider-visible-codex-studio-model",
    ]);
    assert_provider_op(&rt, "codex", "choices", Some("studio"));
    rt.clear();
    rt.clicks(&["providers-back", "provider-toggle-claude"]);
    assert!(rt.has_text("未登录") && rt.has("provider-machine-unavailable"));
    rt.hidden(&["provider-login-claude", "provider-install-claude"]);
    assert!(rt.no("provider-preferred-claude") && rt.no("provider-add-model-claude"));
    rt.clicks(&["providers-back", "providers-refresh-machine-cli"]);
    assert_eq!(last_read(&rt), Some(STUDIO));
    assert!(!has_action(&rt, |a| matches!(
        a,
        Action::ProviderOperation { .. }
    )));
    assert!(!rt.shows("终端"));
    rt.clicks(&["provider-toggle-cursor", "provider-login-cursor"]);
    assert_provider_op(&rt, "cursor", "login", Some("studio"));
    set_jobs(
        &mut rt,
        json!([{"provider":"cursor","id":"node-login","stage":"signing_in","url":"https://cursor.example/login","takes_code":false}]),
    );
    assert!(rt.has("provider-login-url-cursor"));
    rt.tap_key("provider-cancel-cursor");
    assert_provider_op(&rt, "cursor", "cancel", Some("studio"));
    rt.upd(|s| {
        s.actions.clear();
        s.fixture = false;
        s.backend_session = Some(7);
        s.panel_cache.get_mut(STUDIO).unwrap()["cli_jobs"] = json!([]);
    });
    rt.tap_key("providers-computer-upgrade");
    assert!(has_action(&rt, |a| matches!(a,
        Action::Scoped { action, .. } if matches!(action.as_ref(),
            Action::ProviderOperation { id, operation, computer: Some(c), .. }
                if id.is_empty() && operation == "cli-updates" && c == "studio"))));
    rt.upd(|s| {
        s.actions.clear();
        s.fixture = true;
    });
    rt.clicks(&["providers-back", "provider-toggle-opencode"]);
    assert!(rt.no("provider-login-opencode"));
    rt.tap_key("provider-install-opencode");
    assert_provider_op(&rt, "opencode", "install", Some("studio"));
    set_jobs(
        &mut rt,
        json!([{"provider":"opencode","id":"node-install","stage":"installing"}]),
    );
    assert!(rt.no("provider-install-opencode") && rt.has_text("正在安装…"));
    rt.tap_key("provider-cancel-opencode");
    assert_provider_op(&rt, "opencode", "cancel", Some("studio"));
    pick_computer(&mut rt, "primary");
    rt.tap_key("provider-toggle-codex");
    assert!(rt.has("provider-login-codex"));
}

#[test]
fn a_team_bot_on_an_isolated_mac_can_choose_its_signed_in_cli_subscriptions() {
    let mut s = state();
    s.boot["team"] = json!({"admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    s.bots[0]["computer"] = "studio".into();
    s.bots[0]["provider"] = "codex".into();
    s.bots[0]["model"] = "fixture-codex".into();
    s.composer = TextEdit::new("draft with a signed-in subscription");
    let path = "/providers?bot=alpha&computer=studio";
    s.put(path, json!({
            "isolated_primary":true, "machine_cli_subscriptions":true, "node_vendors":true,
            "providers":[
                {"id":"codex","name":"Codex","installed":true,"enabled":true,"signed_in":true,
                    "models":[{"id":"fixture-codex","name":"Fixture Codex"}]},
                {"id":"claude","name":"Claude Code","installed":true,"enabled":true,"signed_in":true,
                    "models":[{"id":"fixture-claude","name":"Fixture Claude"}]}
            ],
            "vendors":[{"id":"openai","name":"OpenAI","engine":"codex","has_key":true,
                "models":[{"id":"api-model","name":"API model"}]}]
        }),
    );
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(!rt.state.node_model_unavailable("alpha"));
    rt.tap_key("composer-model");
    rt.shown(&[
        "model-codex-fixture-codex",
        "model-group-claude",
        "model-group-vendor-openai",
    ]);
    rt.clicks(&[
        "model-group-claude",
        "model-claude-fixture-claude",
        "model-team-confirm",
    ]);
    assert!(
        matches!(last_act(&rt), Some(Action::ChooseModel { id, body })
        if id == "alpha" && body["provider"] == "claude" && body["vendor"].is_null()
            && body["model"] == "fixture-claude")
    );

    // An account can sign out, or an installed provider can no longer support the node.
    for (enabled, signed_in) in [(true, false), (false, true)] {
        rt.update(|s, _| {
            s.actions.clear();
            let providers = &mut s.panel_cache.get_mut(path).unwrap()["providers"];
            providers[0]["enabled"] = enabled.into();
            providers[0]["signed_in"] = signed_in.into();
            s.queue_send();
        });
        assert!(rt.state.node_model_unavailable("alpha"));
        assert_eq!(
            rt.state.composer.text,
            "draft with a signed-in subscription"
        );
        assert!(!has_action(&rt, |action| matches!(
            action,
            Action::Send { .. }
        )));
        rt.update(|s, _| super::panels::close(s));
        rt.tap_key("composer-model");
        assert!(rt.no("model-codex-fixture-codex") && rt.has("model-claude-fixture-claude"));
        assert_eq!(rt.has("model-group-vendor-openai"), enabled);
    }
}

#[test]
fn an_isolated_mac_keeps_a_draft_when_the_bots_native_cli_model_cannot_run() {
    let mut s = state();
    s.boot["team"] = json!({"admin":true});
    s.bots[0]["team"] = json!({"role":"admin"});
    s.bots[0]["computer"] = "studio".into();
    s.bots[0]["provider"] = "codex".into();
    s.bots[0]["model"] = "old-model".into();
    s.composer = TextEdit::new("draft for the team");
    s.put(
        "/providers?bot=alpha&computer=studio",
        json!({
            "isolated_primary":true, "node_vendors":true,
            "providers":[{"id":"codex","name":"Codex","installed":true,"enabled":true}],
            "vendors":[{"id":"openai","name":"OpenAI","engine":"codex","has_key":true,
                "models":[{"id":"api-model","name":"API model"}]}]
        }),
    );
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.state.node_model_unavailable("alpha"));
    assert!(rt.has_text("old-model（不可用）"));
    rt.update(|s, _| s.queue_send());
    assert_eq!(rt.state.composer.text, "draft for the team");
    assert!(!has_action(&rt, |action| matches!(
        action,
        Action::Send { .. }
    )));

    rt.tap_key("composer-model");
    assert!(rt.no("model-codex-default") && rt.has("model-vendor-openai-api-model"));
    rt.clicks(&["model-vendor-openai-api-model", "model-team-confirm"]);
    assert!(matches!(last_act(&rt),
        Some(Action::ChooseModel { id, body }) if id == "alpha" && body["vendor"] == "openai"
            && body["model"] == "api-model"));
    assert_eq!(rt.state.composer.text, "draft for the team");

    rt.update(|s, _| {
        s.bots[0]["team"]["role"] = "member".into();
        s.boot["team"]["admin"] = false.into();
    });
    assert!(!rt.state.node_model_unavailable("alpha"));
}

#[test]
fn vault_mail_uses_one_responsive_editor_for_both_servers() {
    for width in [390.0, 1280.0] {
        let mut rt = open_rt((width, 844.), fixtures::personal_vault);
        rt.tap_key("company-vault-add");
        assert!(rt.has("vault-new-imap") && rt.no("vault-new-pop3") && rt.no("vault-new-smtp"));
        assert!(rt.no("vault-new-token") && rt.no("vault-new-service"));
        rt.tap_key("vault-new-imap");
        assert_eq!(rt.edit("vault-private-in_port"), "993");
        assert_eq!(rt.edit("vault-private-out_port"), "465");
        // One field to a row, all of them in one column.
        let column = rect(&rt, "vault-private-in_host");
        for (host, port) in [("in_host", "in_port"), ("out_host", "out_port")] {
            let [x, y, w, h] = rect(&rt, &format!("vault-private-{host}"));
            let [px, py, pw, _] = rect(&rt, &format!("vault-private-{port}"));
            assert_eq!([x, w, px, pw], [column[0], column[2], column[0], column[2]]);
            assert!(x >= 0. && x + w <= width && py >= y + h);
        }
        // Switching protocol tabs inside the form updates default incoming port and preserves typed fields.
        set_ed(&mut rt, "vault-private-address", "mail@example.invalid");
        rt.tap_key("vault-protocol-pop3");
        assert_eq!(rt.edit("vault-private-address"), "mail@example.invalid");
        assert_eq!(rt.edit("vault-private-in_port"), "995");
        rt.tap_key("vault-protocol-smtp");
        assert!(rt.no("vault-private-in_host") && rt.has("vault-private-out_host"));
        assert_eq!(rt.edit("vault-private-address"), "mail@example.invalid");
        assert!(rt.state.edits["vault-private-password"].is_secure());
        rt.tap_key("company-vault-cancel");
        assert!(
            rt.state
                .edits
                .keys()
                .all(|key| !key.starts_with("vault-private-"))
        );
    }

    // Bot vault menu only offers Bot-usable credentials (no personal login/card/contact items)
    // and enforces valid identifier names across every key/template form.
    let mut rt = open_rt((1120., 844.), fixtures::personal_vault);
    rt.tap_key("vault-scope-bots");
    rt.tap_key("company-vault-add");
    assert!(
        rt.has("vault-new-key")
            && rt.has("vault-new-imap")
            && rt.no("vault-new-login")
            && rt.no("vault-new-card")
            && rt.no("vault-new-contact")
            && rt.no("vault-new-apple")
    );
    rt.tap_key("vault-new-key");
    set_ed(&mut rt, "company-vault-name", "中文密钥名");
    set_ed(&mut rt, "company-vault-value", "synthetic-secret");
    assert!(rt.shows(&tr(
        "密钥名须以字母或下划线开头，最多 64 个字母、数字、下划线、点或连字符"
    )));
    rt.upd(|s| s.actions.clear());
    rt.tap_key("company-vault-save");
    assert!(rt.state.actions.is_empty());
}

#[test]
fn vault_template_edits_send_only_changed_fields_and_discard_revealed_values() {
    use crate::view::vault;
    let mut rt = open_rt((1120., 900.), fixtures::personal_vault);
    let id = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    rt.upd(|s| {
        vault::answered(
            s,
            vault::PERSONAL_PATH,
            Ok(json!({"items":[
                {"kind":"key","template":"imap","id":id,"title":"MAIL"}
            ]})),
        );
    });
    rt.clicks(&["vault-categories", "vault-category-imap"]);
    rt.tap_key(&format!("vault-item-{id}"));
    // Opening a template item automatically requests non-sensitive prefill without revealing secrets.
    let Some(Action::ReadVaultItem { path, ticket }) = last_act(&rt) else {
        panic!("prefill detail request")
    };
    let (path, prefill_ticket) = (path.clone(), ticket.clone());
    assert_eq!(rt.edit("vault-private-out_port"), "");
    rt.upd(|s| {
        assert!(vault::detail_answered(
            s,
            &path,
            &prefill_ticket,
            Ok(json!({"item":{
                "id":id,"kind":"key","template":"imap","fields":{
                    "address":"ops@example.invalid","user":"ops@example.invalid",
                    "password":"fixture-only","in_host":"old.example.invalid","in_port":"993",
                    "out_host":"smtp.example.invalid","out_port":"587"
                }
            }})),
        ));
        assert!(!s.edits.contains_key("vault-read-password"));
        assert_eq!(s.edit("vault-private-password").text, "");
    });
    assert_eq!(rt.edit("vault-private-address"), "ops@example.invalid");
    assert_eq!(rt.edit("vault-private-in_host"), "old.example.invalid");
    assert_eq!(rt.edit("vault-private-out_host"), "smtp.example.invalid");
    assert_eq!(rt.edit("vault-private-out_port"), "587");

    rt.tap_key("vault-view");
    let Some(Action::ReadVaultItem { path, ticket }) = last_act(&rt) else {
        panic!("detail request")
    };
    let (path, ticket) = (path.clone(), ticket.clone());
    rt.upd(|s| {
        assert!(vault::detail_answered(
            s,
            &path,
            &ticket,
            Ok(json!({"item":{
                "id":id,"kind":"key","template":"imap","fields":{
                    "address":"ops@example.invalid","user":"ops@example.invalid",
                    "password":"fixture-only","in_host":"old.example.invalid","in_port":"993",
                    "out_host":"smtp.example.invalid","out_port":"587"
                }
            }})),
        ));
        assert!(s.edits["vault-read-password"].is_secure());
        assert!(
            !s.panel_cache[vault::PERSONAL_PATH]
                .to_string()
                .contains("fixture-only")
        );
    });
    assert!(
        rt.has("vault-copy-password")
            && rt.has("vault-copy-out_port")
            && rt.no("company-vault-save")
    );
    rt.tap_key("vault-view");
    assert!(!rt.state.edits.contains_key("vault-read-password") && rt.has("company-vault-save"));

    // Clearing a prefilled optional field (`out_host`) removes it, and unchanged prefilled fields are omitted.
    set_ed(&mut rt, "vault-private-out_host", "");
    set_ed(&mut rt, "vault-private-in_host", "mail.example.invalid");
    rt.tap_key("company-vault-save");
    rt.team_put(
        &path,
        json!({"kind":"key","title":"MAIL","template":"imap","fields":{"in_host":"mail.example.invalid","out_host":""}}),
    );
}
