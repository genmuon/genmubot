//! UI interaction tests: providers, CLIs, questions, and the bot list.
use super::*;

#[test]
fn custom_api_asks_for_a_format_only_after_an_unsuccessful_save() {
    for (platform, size) in [
        ("windows", (1180.0, 800.0)),
        ("macos", (390.0, 740.0)),
        ("macos", (320.0, 700.0)),
    ] {
        let mut s = provider_state();
        s.boot["platform"] = json!(platform);
        s.ed("providers-open", "new");
        s.ed("settings-mobile-reading", "on");
        s.ed("vendor-url-new", "https://relay.example/service/v1");
        s.edits.insert(
            "vendor-key-new".into(),
            TextEdit::new("fixture-only").secure(),
        );
        let mut rt = runtime(s, size);
        assert!(rt.no("vendor-engine-group-new") && !rt.shows("fixture-only"));
        rt.tap_key("vendor-save-new");
        assert!(
            matches!(last_act(&rt),Some(Action::SaveVendor{id:None,body,computer:None})
            if body == &json!({"name":"relay.example","base_url":"https://relay.example/service/v1","api_key":"fixture-only"}))
        );
        assert!(rt.no("vendor-engine-group-new"));

        // A rejected mutation keeps the draft; a successful one clears it.
        rt.upd(|s| {
            s.actions.clear();
            s.error = Some("这个地址没有模型列表".into());
        });
        assert!(rt.has("vendor-engine-new-auto") && !rt.shows("fixture-only"));
        assert!(rt.find("vendor-engine-new-claude").unwrap().0 < size.0 - 12.0);
        rt.tap_key("vendor-engine-new-claude");
        set_ed(&mut rt, "vendor-name-new", "My relay");
        rt.tap_key("vendor-save-new");
        assert!(matches!(last_act(&rt),Some(Action::SaveVendor{body,..})
            if body["engine"] == "claude" && body["name"] == "My relay" && body["api_key"] == "fixture-only"));
        rt.upd(|s| s.actions.clear());
        set_ed(&mut rt, "vendor-url-new", "https://next.example/v1");
        assert!(rt.no("vendor-engine-group-new"));
        rt.tap_key("vendor-save-new");
        assert!(matches!(last_act(&rt),Some(Action::SaveVendor{body,..})
            if body.get("engine").is_none() && body["name"] == "My relay"));
    }
}

#[test]
fn long_name_does_not_require_a_local_key() {
    let mut s = provider_state();
    s.ed("providers-open", "new");
    s.ed("vendor-url-new", "http://localhost:58351/v1");
    s.ed("vendor-name-new", &"名".repeat(61));
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has_text("名称不能超过 60 个字符"));
    rt.tap_key("vendor-save-new");
    assert!(rt.state.actions.is_empty());
    assert!(
        rt.state
            .edits
            .get("vendor-key-new")
            .is_none_or(|edit| !edit.focused)
    );

    let name = "名".repeat(60);
    set_ed(&mut rt, "vendor-name-new", &name);
    rt.tap_key("vendor-save-new");
    assert!(
        matches!(last_act(&rt), Some(Action::SaveVendor { body, .. })
        if body["name"] == name && body["api_key"] == "")
    );
}

#[test]
fn a_saved_custom_api_keeps_its_format_until_the_address_or_key_changes() {
    let mut s = provider_state();
    s.panel_cache.get_mut("/providers").unwrap()["vendors"] = json!([{
        "id":"relay","engine":"claude","name":"Relay","has_key":true,"base_url":"https://relay.example/v1"
    }]);
    s.ed("providers-open", "relay");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("vendor-engine-group-relay"));
    rt.tap_key("vendor-save-relay");
    assert!(rt.no("vendor-engine-group-relay"));
    assert!(matches!(last_act(&rt),Some(Action::SaveVendor{body,..})
        if body["engine"] == "claude" && body["api_key"] == ""));
    rt.upd(|s| s.actions.clear());
    set_ed(&mut rt, "vendor-key-relay", "new-credential");
    rt.tap_key("vendor-save-relay");
    assert!(matches!(last_act(&rt),Some(Action::SaveVendor{body,..})
        if body.get("engine").is_none() && body["api_key"] == "new-credential"));
    rt.upd(|s| s.actions.clear());
    rt.tap_key("vendor-engine-relay-codex");
    rt.tap_key("vendor-engine-relay-auto");
    rt.tap_key("vendor-save-relay");
    assert!(
        matches!(last_act(&rt),Some(Action::SaveVendor{body,..}) if body.get("engine").is_none())
    );
}

#[test]
fn a_custom_node_api_defaults_to_discovery_without_changing_its_target() {
    let mut s = provider_state();
    let mut target = s.panel_cache["/providers"].clone();
    target["node_vendors"] = json!(true);
    s.put("/providers?computer=studio", target);
    s.put(
        "/computers",
        json!({"computers":[{"id":"primary"},{"id":"studio","name":"Studio","online":true}]}),
    );
    s.providers_computer = Some("studio".into());
    s.ed("providers-open", "new");
    s.ed("vendor-url-new", "https://node.example/v1/messages");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("vendor-engine-group-new"));
    rt.tap_key("vendor-save-new");
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::SaveVendor { .. }))
    );
    set_ed(&mut rt, "vendor-key-new", "fixture-key");
    rt.tap_key("vendor-save-new");
    assert!(
        matches!(last_act(&rt),Some(Action::SaveVendor{body,computer:Some(id),..})
        if id == "studio" && body["name"] == "node.example" && body.get("engine").is_none())
    );
}

#[test]
fn a_keyless_custom_endpoint_stays_editable_on_its_execution_node() {
    let mut s = provider_state();
    let mut target = s.panel_cache["/providers"].clone();
    target["node_vendors"] = json!(true);
    target["vendors"] = json!([{
        "id":"relay","name":"Local","engine":"codex","base_url":"http://localhost:58351/v1",
        "models":[{"id":"example","name":"Example"}],"has_key":false,"key_optional":true
    }]);
    let groups = crate::composition::models::node_api_groups(
        &json!({}),
        &[],
        target["vendors"].as_array().unwrap(),
    );
    assert_eq!(groups[0]["vendor"], "relay");
    s.put("/providers?computer=studio", target);
    s.providers_computer = Some("studio".into());
    s.ed("providers-open", "relay");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has("vendor-key-relay") && rt.has("vendor-url-relay"));
    rt.tap_key("vendor-save-relay");
    assert!(
        matches!(last_act(&rt),Some(Action::SaveVendor{body,computer:Some(id),..})
        if id == "studio" && body["api_key"] == "" && body["name"] == "Local")
    );
}

#[test]
fn api_key_sync_is_explicit_and_remote_api_edits_stay_on_the_selected_node() {
    let mut s = provider_state();
    let source = s.panel_cache.get_mut("/providers").unwrap();
    source["presets"] = json!([{"id":"openrouter","name":"OpenRouter","engine":"codex","keys_page":"https://openrouter.ai/keys"}]);
    source["vendors"] = json!([{"id":"openrouter","name":"OpenRouter","engine":"codex","has_key":true,"models":[]}]);
    let mut target = source.clone();
    target["node_vendors"] = json!(true);
    s.put("/providers?computer=studio", target);
    s.put("/computers", json!({"computers":[{"id":"primary","name":"Primary"},{"id":"studio","name":"Studio","online":true},{"id":"offline","name":"Offline","online":false}]}));
    s.ed("providers-open", "openrouter");
    let mut rt = runtime(s, (1180.0, 800.0));

    let (page, more) = (
        rt.find("vendor-key-page-openrouter").unwrap(),
        rt.find("provider-more-trigger").unwrap(),
    );
    assert!(more.0 > page.0 && (more.1 - page.1).abs() < 2.0);
    rt.clicks(&["provider-more-trigger", "vendor-sync-openrouter"]);
    assert!(rt.has("vendor-sync-dialog") && rt.no("vendor-sync-computer-offline"));
    rt.tap_key("vendor-sync-computer-studio");
    assert!(rt.state.actions.is_empty());
    rt.tap_key("vendor-sync-confirm");
    assert_eq!(
        last_provider_op(&rt),
        ("openrouter", "sync-key", Some("studio"), &json!({}))
    );

    rt.update(|s, _| {
        s.actions.clear();
        s.edits.insert(
            "vendor-key-openrouter".into(),
            TextEdit::new("fixture-primary").secure(),
        );
    });
    pick_computer(&mut rt, "studio");
    assert_eq!(rt.state.providers_computer.as_deref(), Some("studio"));
    rt.hidden(&["providers-node-api-upgrade", "vendor-sync-openrouter"]);
    assert!(
        rt.state
            .edits
            .get("vendor-key-openrouter")
            .is_none_or(|e| e.text.is_empty())
    );
    rt.upd(|s| {
        s.edits.insert(
            "vendor-key-openrouter".into(),
            TextEdit::new("fixture-node").secure(),
        );
    });
    assert!(!rt.shows("fixture-node"));
    rt.tap_key("vendor-save-openrouter");
    assert!(matches!(last_act(&rt),
        Some(Action::SaveVendor { id: Some(id), computer: Some(c), body })
        if id == "openrouter" && c == "studio" && body == &json!({"api_key":"fixture-node"})));
}

#[test]
fn a_draft_key_cannot_sync_an_older_saved_value() {
    let mut s = provider_state();
    let source = s.panel_cache.get_mut("/providers").unwrap();
    source["presets"] = json!([{"id":"openai","name":"OpenAI","engine":"codex"}]);
    source["vendors"] = json!([{"id":"openai","name":"OpenAI","engine":"codex","has_key":true}]);
    s.put(
        "/computers",
        json!({"computers":[{"id":"primary"},{"id":"desk","name":"Desk","online":true}]}),
    );
    s.ed("providers-open", "openai");
    s.ed("vendor-sync-done-openai", "desk");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has_text("API Key 已同步到 Desk"));
    set_ed(&mut rt, "vendor-key-openai", "fixture-draft");
    assert!(!rt.shows("fixture-draft") && rt.no("vendor-sync-done"));
    rt.tap_key("provider-more-trigger");
    assert_texts(&rt, &["同步到其他电脑", "请先保存更改"]);
    rt.tap_key("vendor-sync-openai");
    assert!(rt.no("vendor-sync-dialog") && rt.state.actions.is_empty());
    set_ed(&mut rt, "vendor-key-openai", "");
    rt.tap_key("vendor-sync-openai");
    assert!(rt.has("vendor-sync-dialog"));
    // The dialog must recheck the source even if it was clean when the picker opened.
    set_ed(&mut rt, "vendor-key-openai", "fixture-newer");
    rt.tap_key("vendor-sync-confirm");
    assert!(rt.state.actions.is_empty());
}

#[test]
fn sync_waits_for_a_custom_vendors_new_endpoint_and_uses_only_the_saved_source() {
    let mut s = provider_state();
    let source = s.panel_cache.get_mut("/providers").unwrap();
    source["vendors"] = json!([{
        "id":"relay","engine":"codex","name":"Relay","has_key":true,"base_url":"https://relay.example/v1"
    }]);
    s.put(
        "/computers",
        json!({"computers":[{"id":"primary"},{"id":"desk","name":"Desk","online":true}]}),
    );
    s.ed("providers-open", "relay");
    s.ed("vendor-url-relay", "https://updated.example/v1");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("provider-more-trigger");
    assert!(rt.has_text("请先保存更改"));
    rt.tap_key("vendor-sync-relay");
    assert!(rt.no("vendor-sync-dialog") && rt.state.actions.is_empty());
    set_ed(&mut rt, "vendor-url-relay", "https://relay.example/v1");
    rt.clicks(&["vendor-sync-relay", "vendor-sync-confirm"]);
    assert_eq!(
        last_provider_op(&rt),
        ("relay", "sync-key", Some("desk"), &json!({}))
    );
}

#[test]
fn an_old_copy_of_the_primarys_vendor_says_so_on_its_computer_and_syncs_again_in_one_press() {
    let mut s = provider_state();
    let source = s.panel_cache.get_mut("/providers").unwrap();
    source["presets"] = json!([{"id":"openrouter","name":"OpenRouter","engine":"codex"},{"id":"deepseek","name":"DeepSeek","engine":"codex"},{"id":"openai","name":"OpenAI","engine":"codex"}]);
    source["vendors"] = json!([{"id":"openrouter","name":"OpenRouter","engine":"codex","has_key":true,"models":[]}]);
    let mut target = source.clone();
    target["node_vendors"] = json!(true);
    // An old copy, a copy that is up to date, and a key saved for that computer alone.
    target["vendors"] = json!([
        {"id":"openrouter","name":"OpenRouter","engine":"codex","has_key":true,"models":[],"stale":true},
        {"id":"deepseek","name":"DeepSeek","engine":"codex","has_key":true,"models":[],"stale":false},
        {"id":"openai","name":"OpenAI","engine":"codex","has_key":true,"models":[]}
    ]);
    s.put("/providers?computer=studio", target);
    s.put("/computers", json!({"computers":[{"id":"primary","name":"Primary"},{"id":"studio","name":"Studio","online":true}]}));
    s.ed("providers-open", "openrouter");
    let mut rt = runtime(s, (1180.0, 800.0));
    // The primary's own vendor is never an old copy of itself.
    rt.hidden(&["vendor-stale", "vendor-resync-openrouter"]);

    pick_computer(&mut rt, "studio");
    assert!(rt.has("vendor-stale"));
    set_ed(&mut rt, "vendor-key-openrouter", "fixture-node");
    rt.tap_key("provider-more-trigger");
    assert!(rt.has_text("请先保存更改"));
    rt.tap_key("vendor-resync-openrouter");
    assert!(!has_action(&rt, |a| matches!(
        a,
        Action::ProviderOperation { .. }
    )));
    set_ed(&mut rt, "vendor-key-openrouter", "");
    rt.tap_key("vendor-resync-openrouter");
    assert_eq!(
        last_provider_op(&rt),
        ("openrouter", "sync-key", Some("studio"), &json!({}))
    );

    rt.clear();
    rt.upd(|s| {
        s.ed("vendor-sync-done-openrouter", "studio");
        s.panel_cache.get_mut("/providers?computer=studio").unwrap()["vendors"][0]["stale"] =
            false.into();
    });
    assert!(rt.has_text("API Key 已同步到 Studio"));
    rt.upd(|s| {
        s.panel_cache.get_mut("/providers?computer=studio").unwrap()["vendors"][0]["stale"] =
            true.into()
    });
    assert!(rt.no("vendor-sync-done"));
    rt.tap_key("providers-back");
    assert!(rt.has("vendor-stale-mark-openrouter"));
    rt.hidden(&["vendor-stale-mark-deepseek", "vendor-stale-mark-openai"]);
    for current in ["deepseek", "openai"] {
        rt.tap_key(&format!("vendor-toggle-{current}"));
        assert!(rt.no("vendor-stale"), "{current}");
        assert!(rt.no(&format!("vendor-resync-{current}")), "{current}");
        rt.tap_key("providers-back");
    }
}

#[test]
fn syncing_a_provider_to_a_members_node_requires_a_fresh_dedicated_key() {
    let mut s = provider_state();
    s.boot["team"] = json!({"admin":true});
    let source = s.panel_cache.get_mut("/providers").unwrap();
    source["presets"] = json!([{"id":"openrouter","name":"OpenRouter","engine":"codex"}]);
    source["vendors"] = json!([{"id":"openrouter","name":"OpenRouter","engine":"codex","has_key":true,"models":[]}]);
    s.put(
        "/computers",
        json!({"computers":[{"id":"primary"},{"id":"studio","name":"Studio","online":true}]}),
    );
    s.put(super::panels::providers::TEAM_SYNC_NODES, json!({"nodes":[{"id":"member-node","name":"Member","personal_provider_sync":true},{"id":"offline-node","name":"Offline","personal_provider_sync":false}]}));
    s.ed("providers-open", "openrouter");
    let mut rt = runtime(s, (1180.0, 800.0));
    let fill_key = |s: &mut State| {
        s.edits.insert(
            "vendor-sync-node-key".into(),
            TextEdit::new("fixture-member-key").secure(),
        );
    };

    rt.clicks(&["provider-more-trigger", "vendor-sync-openrouter"]);
    assert!(rt.no("vendor-sync-computer-offline-node"));
    rt.tap_key("vendor-sync-computer-member-node");
    assert!(rt.has("vendor-sync-node-key"));
    rt.tap_key("vendor-sync-confirm");
    assert!(rt.state.actions.is_empty());
    rt.upd(fill_key);
    assert!(!rt.shows("fixture-member-key"));
    rt.tap_key("vendor-sync-computer-studio");
    assert!(!rt.state.edits.contains_key("vendor-sync-node-key"));
    rt.tap_key("vendor-sync-computer-member-node");
    rt.update(|s, _| fill_key(s));
    rt.tap_key("vendor-sync-cancel");
    assert!(!rt.state.edits.contains_key("vendor-sync-node-key"));

    rt.clicks(&[
        "provider-more-trigger",
        "vendor-sync-openrouter",
        "vendor-sync-computer-member-node",
    ]);
    rt.update(|s, _| fill_key(s));
    rt.tap_key("vendor-sync-confirm");
    assert!(!rt.state.edits.contains_key("vendor-sync-node-key"));
    assert_eq!(
        last_provider_op(&rt),
        (
            "openrouter",
            "sync-key",
            Some("member-node"),
            &json!({"api_key":"fixture-member-key"})
        )
    );
}

#[test]
fn syncing_a_provider_respects_an_isolated_primarys_supported_presets() {
    let mut s = provider_state();
    s.boot["team"] = json!({"admin":true});
    let source = s.panel_cache.get_mut("/providers").unwrap();
    source["presets"] = json!([{"id":"deepseek","name":"DeepSeek","engine":"claude"},{"id":"openai","name":"OpenAI","engine":"codex"}]);
    source["vendors"] = json!([
        {"id":"deepseek","name":"DeepSeek","engine":"claude","has_key":true,"models":[]},
        {"id":"openai","name":"OpenAI","engine":"codex","has_key":true,"models":[]}
    ]);
    s.put("/computers", json!({"computers":[{"id":"primary"},{"id":"studio","name":"Studio","work_online":true},{"id":"laptop","name":"Laptop","work_online":true}]}));
    s.ed("providers-open", "deepseek");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&[
        "provider-more-trigger",
        "vendor-sync-deepseek",
        "vendor-sync-computer-studio",
    ]);
    assert!(rt.no("vendor-sync-node-restriction"));
    rt.upd(|s| {
        s.panel_cache.get_mut("/computers").unwrap()["computers"][1]["isolated_primary"] =
            json!(true)
    });
    assert!(rt.has("vendor-sync-node-restriction"));
    rt.tap_key("vendor-sync-confirm");
    assert!(rt.state.actions.is_empty());

    rt.clicks(&["vendor-sync-computer-laptop", "vendor-sync-computer-studio"]);
    rt.tap_key("vendor-sync-confirm");
    assert_provider_op(&rt, "deepseek", "sync-key", Some("laptop"));

    rt.clear();
    rt.clicks(&[
        "providers-back",
        "vendor-toggle-openai",
        "provider-more-trigger",
        "vendor-sync-openai",
    ]);
    assert!(rt.no("vendor-sync-node-restriction"));
    rt.clicks(&["vendor-sync-computer-studio", "vendor-sync-confirm"]);
    assert_provider_op(&rt, "openai", "sync-key", Some("studio"));
}

#[test]
fn switching_computers_keeps_the_way_back_but_not_the_draft_or_retry() {
    for size in [(390., 844.), (1180., 800.)] {
        let mut s = State::default();
        fixtures::repair_return(&mut s);
        s.put("/computers", json!({"computers":[{"id":"primary","name":"Main"},{"id":"studio","name":"Studio","online":true}]}));
        s.ed("vendor-key-test", "fixture");
        let mut rt = runtime(s, size);
        assert!(rt.find("repair-retry").is_some());
        pick_computer(&mut rt, "studio");
        assert!(rt.read("/providers?computer=studio"));
        assert!(!rt.state.edits.contains_key("vendor-key-test"));
        assert!(rt.no("repair-retry"));
        rt.tap_key("repair-return");
        assert!(rt.state.panel.is_none() && rt.state.repair.is_none());
        assert!(!rt.state.actions.iter().any(Action::is_mutation));
    }
}

#[test]
fn the_computer_select_reports_work_connections_even_without_a_computer_helper() {
    let mut s = provider_state();
    s.put("/computers", json!({"computers":[{"id":"mac","name":"Primary"},{"id":"studio","name":"Studio","online":false,"work_online":true},{"id":"laptop","name":"Laptop","online":true,"work_online":false},{"id":"legacy","name":"Legacy","online":true}]}));
    let mut rt = runtime(s, (1180.0, 800.0));
    // The computers stand in one select; its list names each, an offline one saying so.
    rt.tap_key("providers-computer-trigger");
    assert_texts(&rt, &["Studio", "Laptop\u{2003}离线", "Legacy"]);
    rt.upd(|s| {
        s.panel_cache.get_mut("/computers").unwrap()["computers"][2]["work_online"] = json!(true)
    });
    let shown = all_texts(&rt);
    assert!(
        shown.iter().any(|l| l == "Laptop") && !shown.iter().any(|l| l.ends_with("离线")),
        "{shown:?}"
    );
}

#[test]
fn provider_loading_reopens_the_selected_computer_from_settings() {
    let mut s = provider_state();
    s.put("/computers", json!({"computers":[{"id":"primary","name":"Main"},{"id":"studio","name":"Studio","online":true}]}));
    let mut rt = runtime(s, (1180.0, 800.0));
    pick_computer(&mut rt, "studio");
    rt.tap_key("settings-appearance");
    rt.clear();
    rt.tap_key("settings-providers");
    assert_eq!(rt.state.providers_page(), "/providers?computer=studio");
    assert!(rt.read("/providers?computer=studio"));
    assert!(!rt.read("/providers"));
    assert!(rt.no("provider-toggle-codex"));
    rt.upd(|s| s.error = Some("offline".into()));
    assert!(rt.has("providers-retry"));
    rt.clear();
    rt.tap_key("providers-retry");
    assert!(rt.state.error.is_none() && rt.read("/providers?computer=studio"));
}

#[test]
fn a_computer_still_loading_shows_none_of_another_s_providers() {
    let mut s = provider_state();
    s.put("/computers", json!({"computers":[{"id":"mac","name":"这台 Mac"},{"id":"mac-0123456789ab","name":"Studio","online":true}]}));
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has("provider-toggle-codex"));
    pick_computer(&mut rt, "mac-0123456789ab");
    assert!(rt.no("provider-toggle-codex"));
}

#[test]
fn model_switches_identify_blank_and_duplicate_names() {
    let mut s = provider_state();
    let provider = &mut s.panel_cache.get_mut("/providers").unwrap()["providers"][0];
    provider["models"] = json!([
        {"id":"first","name":"Twin"},
        {"id":"second","name":"Twin"},
        {"id":"third","name":"  "}
    ]);
    provider["preferred"] = json!("third");
    s.ed("providers-open", "codex");
    let mut rt = runtime(s, (1180.0, 800.0));
    let elements = rt.elements();
    for (id, label) in [
        ("first", "Twin"),
        ("second", "Twin\u{2003}second"),
        ("third", "third"),
    ] {
        let key = format!("provider-visible-codex-{id}");
        let switch = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .unwrap();
        assert_eq!(switch.label.as_deref(), Some(label));
        assert!(rt.has_text(label));
    }
    assert!(elements.iter().any(|e| {
        e.path.contains("provider-preferred-codex-trigger") && e.text.as_deref() == Some("third")
    }));
    rt.tap_key("provider-visible-codex-second");
    assert_eq!(last_provider_op(&rt).3["hidden"], json!(["second"]));
}

#[test]
fn hiding_the_preferred_model_sends_a_complete_choice_payload_and_clears_preference() {
    let mut rt = runtime(provider_state(), (1180.0, 800.0));
    rt.clicks(&["provider-toggle-codex", "provider-visible-codex-gpt-test"]);
    let (id, op, _, b) = last_provider_op(&rt);
    assert_eq!(
        (id, op, &b["preferred"], &b["hidden"], &b["added"]),
        (
            "codex",
            "choices",
            &Value::Null,
            &json!(["gpt-test"]),
            &json!([])
        )
    );
}

#[test]
fn switching_looks_updates_an_open_menu_and_its_dialog_backdrop() {
    use rune::render::{KIND_BACKDROP_BLUR, KIND_EFFECT};
    let mut s = provider_state();
    s.colour_theme = "#ff0055".into();
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&["provider-toggle-codex", "provider-preferred-codex-trigger"]);
    for look in ["flow", "solid", "clay", "flow"] {
        rt.upd(|s| s.glass_mode = look.into());
        settle_rt(&mut rt);
        let dropdown = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("provider-preferred-codex-content"))
            .unwrap();
        let glass = crate::theme::uses_glass(&rt.state);
        if !glass {
            assert_eq!(dropdown.fill.a, 1.0, "{look}");
        }
        assert_eq!(dropdown.backdrop_blur, 0.0, "{look}");
        let blurs: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.backdrop_blur > 0.0)
            .collect();
        assert_eq!(blurs.len(), usize::from(glass), "{look}");
        if glass {
            assert_eq!(blurs[0].key.as_deref(), Some("modal-shade"));
            assert_eq!(blurs[0].backdrop_blur, 8.0);
        }
        for kind in [KIND_BACKDROP_BLUR, KIND_EFFECT] {
            assert_eq!(
                rt.instances.iter().any(|i| i.params[1] == kind),
                glass,
                "{look}"
            );
        }
    }
    rt.tap_key("option0");
    assert!(rt.no("provider-preferred-codex-content"));
}

#[test]
fn preferred_model_offers_only_models_and_shows_the_cli_default_while_none_is_saved() {
    let mut s = provider_state();
    s.put("/providers", json!({"providers":[{"id":"codex","name":"Codex","installed":true,"enabled":true,"signed_in":true,"preferred":null,"hidden":[],"added":[],"models":[
        {"id":null,"name":"默认","description":"Beta"},
        {"id":"gpt-a","name":"Alpha"},
        {"id":"gpt-b","name":"Beta"}
    ]}],"vendors":[],"presets":[]}));
    let mut rt = runtime(s, (1180.0, 800.0));
    let in_trigger = |rt: &Runtime<State>, word: &str| {
        rt.elements().iter().any(|e| {
            e.text.as_deref() == Some(word) && e.path.contains("provider-preferred-codex-trigger")
        })
    };
    rt.tap_key("provider-toggle-codex");
    assert!(in_trigger(&rt, "Beta") && !in_trigger(&rt, "默认"));
    rt.tap_key("provider-preferred-codex-trigger");
    assert!(rt.has("provider-preferred-codex-content"));
    assert!(rt.has("option1") && rt.no("option2") && !rt.has_text("默认"));
    rt.tap_key("option0");
    let (_, op, _, b) = last_provider_op(&rt);
    assert_eq!(
        (op, &b["preferred"], &b["hidden"]),
        ("choices", &json!("gpt-a"), &json!([]))
    );
}

#[test]
fn antigravity_legacy_grouped_preferred_displays_in_dropdown_and_clears_when_base_is_hidden() {
    let mut s = provider_state();
    s.put("/providers", json!({"providers":[{"id":"antigravity","name":"Antigravity","installed":true,"enabled":true,"signed_in":true,"preferred":"gemini-4-neon-high","hidden":[],"added":[],"models":[
        {"id":null,"name":"默认","efforts":[],"speeds":[]},
        {"id":"gemini-4-neon","name":"Gemini 4 Neon","efforts":["low","high"],"speeds":[]},
        {"id":"gemini-3.8-flash","name":"Gemini 3.8 Flash","efforts":["low","high"],"speeds":[]}
    ]}],"vendors":[],"presets":[]}));
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("provider-toggle-antigravity");
    assert!(rt.has_text("Gemini 4 Neon\u{2003}高"));
    // Hiding an unrelated model preserves the saved legacy preference.
    rt.tap_key("provider-visible-antigravity-gemini-3.8-flash");
    let (id, op, _, b) = last_provider_op(&rt);
    assert_eq!(
        (id, op, &b["preferred"], &b["hidden"]),
        (
            "antigravity",
            "choices",
            &json!("gemini-4-neon-high"),
            &json!(["gemini-3.8-flash"])
        )
    );
    // Hiding the grouped base model clears the legacy `<base>-<effort>` preference.
    rt.clear();
    rt.tap_key("provider-visible-antigravity-gemini-4-neon");
    let (id, op, _, b) = last_provider_op(&rt);
    assert_eq!(
        (id, op, &b["preferred"], &b["hidden"]),
        (
            "antigravity",
            "choices",
            &Value::Null,
            &json!(["gemini-4-neon"])
        )
    );
}

#[test]
fn the_default_provider_offers_signed_in_clis_and_saves_the_pick() {
    let mut s = provider_state();
    let data = s.panel_cache.get_mut("/providers").unwrap();
    data["default_provider"] = json!("codex");
    data["providers"].as_array_mut().unwrap().extend([
        json!({"id":"claude","name":"Claude Code","installed":true,"enabled":true,"signed_in":true,"models":[]}),
        json!({"id":"cursor","name":"Cursor","installed":false,"enabled":true,"models":[]}),
    ]);
    let mut rt = runtime(s, (1180.0, 800.0));
    // The default says so beside its name; only a CLI that is ready to run offers to take over.
    assert!(rt.no("provider-default-codex") && rt.has_text("默认"));
    rt.tap_key("provider-toggle-cursor");
    assert!(rt.no("provider-default-cursor"));
    rt.clicks(&[
        "providers-back",
        "provider-toggle-claude",
        "provider-default-claude",
    ]);
    assert_provider_op(&rt, "claude", "default", None);
}

#[test]
fn a_long_computer_name_is_cut_short_on_the_key_and_stays_on_the_screen() {
    let named = || {
        let mut s = provider_state();
        s.put("/computers", json!({"computers":[{"id":"primary"},{"id":"studio","name":"长".repeat(33),"online":true}]}));
        s
    };
    // A wide window has the room, and the key still keeps to its cap.
    let rt = runtime(named(), (1180.0, 800.0));
    let key = rect(&rt, "providers-computer-trigger");
    assert!(key[2] <= 168.0, "{key:?}");

    let mut s = named();
    s.ed("settings-mobile-reading", "on");
    let mut rt = runtime(s, (390.0, 780.0));
    let key = rect(&rt, "providers-computer-trigger");
    assert!(key[0] >= 0.0 && key[0] + key[2] <= 390.0, "{key:?}");
    rt.tap_key("providers-computer-trigger");
    let list = rect(&rt, "providers-computer-content");
    assert!(list[0] >= 0.0 && list[0] + list[2] <= 390.0, "{list:?}");
}

#[test]
fn the_three_most_used_vendors_stay_in_the_list_and_the_rest_wait_behind_the_plus() {
    let mut s = provider_state();
    s.panel_cache.get_mut("/providers").unwrap()["presets"] = json!([
        {"id":"anthropic","name":"Anthropic","engine":"claude"},
        {"id":"openai","name":"OpenAI","engine":"codex"},
        {"id":"openrouter","name":"OpenRouter","engine":"claude"},
        {"id":"deepseek","name":"DeepSeek","engine":"claude"},
    ]);
    let mut rt = runtime(s, (1180.0, 800.0));
    for id in ["anthropic", "openai", "deepseek"] {
        assert!(rt.has(&format!("vendor-toggle-{id}")), "{id}");
    }
    assert!(rt.no("vendor-toggle-openrouter"));
    rt.tap_key("vendor-add-trigger");
    assert!(rt.has("vendor-add-openrouter") && rt.no("vendor-add-openai"));
}

#[test]
fn a_missing_cli_status_keeps_subscription_login_available() {
    for id in ["codex", "claude", "cursor", "antigravity"] {
        let mut s = provider_state();
        s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([
            {"id":id,"name":id,"installed":true,"enabled":true,"signed_in":null,"models":[]}
        ]);
        s.ed("settings-mobile-reading", "on");
        s.ed("providers-open", id);
        let mut rt = runtime(s, (420.0, 720.0));
        rt.tap_key(&format!("provider-login-{id}"));
        assert_eq!(last_provider_op(&rt).0, id);
        assert_eq!(last_provider_op(&rt).1, "login");
    }
}

#[test]
fn a_cli_with_nothing_to_set_shows_its_button_and_no_words_under_the_title() {
    let mut s = provider_state();
    s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([
        {"id":"cursor","name":"Cursor","installed":false,"enabled":true,"installable":true,"models":[]}
    ]);
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.tap_key("provider-toggle-cursor");
    assert!(rt.has("provider-install-cursor") && rt.no("provider-bare-cursor"));
    assert!(!rt.has_text("安装后可以在这里登录和选择模型。"));
}

#[test]
fn a_long_model_list_runs_two_across_on_a_wide_card_and_one_on_a_narrow_card_or_a_phone() {
    let many = || {
        let mut s = provider_state();
        s.panel_cache.get_mut("/providers").unwrap()["providers"][0]["models"] =
            (0..10).map(|i| json!({"id":format!("m{i}")})).collect();
        s.ed("providers-open", "codex");
        s
    };
    let top =
        |rt: &Runtime<State>, id: &str| rt.find(&format!("provider-visible-codex-{id}")).unwrap().1;
    // Full-width drill-down card has plenty of room for two columns on desktop.
    let rt = runtime(many(), (1180.0, 800.0));
    assert_eq!(top(&rt, "m0"), top(&rt, "m1"));
    assert!(top(&rt, "m2") > top(&rt, "m0"));

    // On a phone width it cleanly collapses to one column.
    let mut s = many();
    s.ed("settings-mobile-reading", "on");
    let rt = runtime(s, (390.0, 780.0));
    assert!(top(&rt, "m1") > top(&rt, "m0"));
}

#[test]
fn provider_groups_put_configured_entries_first_and_report_actual_visibility() {
    let mut s = provider_state();
    let data = s.panel_cache.get_mut("/providers").unwrap();
    data["providers"] = json!([
        {"id":"cursor","name":"Cursor","installed":false},
        {"id":"opencode","name":"OpenCode","installed":true,"account":null,"signed_in":true,"free":true},
        {"id":"antigravity","name":"Antigravity","installed":true,"account":null,"signed_in":true}
    ]);
    data["presets"] = json!([
        {"id":"anthropic","name":"Anthropic","engine":"claude"},
        {"id":"openai","name":"OpenAI","engine":"codex"}
    ]);
    data["vendors"] = json!([{
        "id":"openai","name":"OpenAI","engine":"codex","has_key":true,
        "hidden":["one","two","legacy"],
        "models":[{"id":"one"},{"id":"two"},{"id":"legacy","listed":false}]
    }]);
    let mut rt = runtime(s, (1180.0, 800.0));
    for (first, last) in [
        ("provider-toggle-opencode", "provider-toggle-cursor"),
        ("vendor-toggle-openai", "vendor-toggle-anthropic"),
    ] {
        assert!(rect(&rt, first)[1] < rect(&rt, last)[1]);
    }
    assert_texts(&rt, &["免费模型可用", "可用", "已显示 0 / 2"]);
    assert!(!rt.has_text("已登录"));
    rt.tap_key("vendor-toggle-openai");
    assert!(!rt.has_text("已显示 0 / 2"));
    rt.hidden(&[
        "provider-preferred-openai-trigger",
        "provider-count-openai",
        "field-provider-filter-openai",
        "provider-openai-show-all",
        "provider-openai-hide-all",
    ]);
    rt.shown(&["vendor-save-openai", "provider-visible-openai-one"]);
    assert_eq!(
        all_texts(&rt)
            .iter()
            .filter(|name| *name == "OpenAI")
            .count(),
        1
    );
}

#[test]
fn only_the_actual_shared_default_is_marked_and_nodes_keep_their_own_preference() {
    let mut s = provider_state();
    s.boot["team"] = json!({"admin":true});
    let data = s.panel_cache.get_mut("/providers").unwrap();
    data["default_model"] = json!({"vendor":"openai","model":"two"});
    data["presets"] = json!([
        {"id":"openai","name":"OpenAI","engine":"codex"},
        {"id":"anthropic","name":"Anthropic","engine":"claude"}
    ]);
    data["vendors"] = json!([
        {"id":"openai","name":"OpenAI","has_key":true,"team_revision":"fixture","models":[{"id":"one"},{"id":"two"}]},
        {"id":"anthropic","name":"Anthropic","has_key":true,"team_revision":"fixture","models":[{"id":"three"}]}
    ]);
    let mut node = data.clone();
    node["node_vendors"] = json!(true);
    s.put("/providers?computer=desk", node);
    s.put(
        "/computers",
        json!({"computers":[{"id":"primary"},{"id":"desk","name":"Desk","online":true}]}),
    );
    let mut rt = runtime(s, (1180.0, 800.0));
    assert_eq!(
        all_texts(&rt)
            .iter()
            .filter(|name| *name == "团队默认")
            .count(),
        1
    );
    rt.tap_key("vendor-toggle-openai");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("two")
                && e.path.contains("provider-preferred-openai-trigger"))
    );
    rt.clicks(&["providers-back", "vendor-toggle-anthropic"]);
    assert_texts(&rt, &["设为团队默认"]);
    rt.clicks(&["provider-preferred-anthropic-trigger", "option0"]);
    let (id, op, _, body) = last_provider_op(&rt);
    assert_eq!((id, op), ("anthropic", "choices"));
    assert_eq!(body["preferred"], "three");
    assert_eq!(body["team_revision"], "fixture");
    rt.clear();
    pick_computer(&mut rt, "desk");
    // The same detail is still open, but choices now apply to the node.
    assert_texts(&rt, &["首选模型"]);
    assert!(!rt.has_text("团队默认"));
}

#[test]
fn model_search_follows_keystrokes_in_the_open_provider() {
    let mut s = provider_state();
    s.boot["team"] = json!({"admin":true});
    let data = s.panel_cache.get_mut("/providers").unwrap();
    let ids: Vec<_> = (0..57).map(|n| format!("gpt-{n}")).collect();
    let models: Vec<_> = ids.iter().map(|id| json!({"id":id})).collect();
    data["presets"] = json!([{"id":"openai","name":"OpenAI","engine":"codex"}]);
    data["vendors"] = json!([{"id":"openai","name":"OpenAI","has_key":true,
        "team_revision":"fixture","hidden":ids,"models":models}]);
    s.ed("providers-open", "openai");
    s.ed("settings-mobile-reading", "on");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.on_key = Some(window_key);
    rt.shown(&[
        "provider-visible-openai-gpt-0",
        "provider-visible-openai-gpt-1",
    ]);
    let search = "field-provider-filter-openai";
    let field = rect(&rt, search);
    let refresh = rect(&rt, "vendor-save-openai");
    assert!(field[2] <= 220.0 && field[0] + field[2] < refresh[0]);
    assert!((field[1] + field[3] * 0.5 - refresh[1] - refresh[3] * 0.5).abs() < 1.0);
    assert!(rt.has_text("刷新模型") && !rt.has_text("已开放 0 / 57"));
    rt.hidden(&[
        "provider-count-openai",
        "provider-openai-show-all",
        "provider-openai-hide-all",
    ]);
    rt.clear();
    rt.tap_key(search);
    key_press(&mut rt, Key::Text("5".into()));
    assert_eq!(rt.edit("provider-filter-openai"), "5");
    rt.hidden(&["provider-matches-openai"]);
    assert_eq!(rect(&rt, search), field);
    assert_eq!(rect(&rt, "vendor-save-openai"), refresh);
    rt.shown(&[
        "provider-visible-openai-gpt-5",
        "provider-visible-openai-gpt-15",
    ]);
    rt.hidden(&["provider-visible-openai-gpt-0"]);
    key_press(&mut rt, Key::Text("6".into()));
    rt.shown(&["provider-visible-openai-gpt-56"]);
    rt.hidden(&["provider-visible-openai-gpt-5"]);
    key_press(&mut rt, Key::Enter);
    key_press(&mut rt, Key::Text("7".into()));
    assert!(rt.has_text("没有找到匹配的模型"));
    rt.hidden(&["provider-matches-openai", "provider-visible-openai-gpt-56"]);
    rt.hidden(&["provider-openai-show-all", "provider-openai-hide-all"]);
    key_press(&mut rt, Key::Backspace);
    key_press(&mut rt, Key::Backspace);
    rt.shown(&["provider-visible-openai-gpt-5"]);
    key_press(&mut rt, Key::Backspace);
    rt.shown(&["provider-visible-openai-gpt-0"]);
    rt.paste(" GPT-56 ");
    rt.frame(0.0);
    rt.shown(&["provider-visible-openai-gpt-56"]);
    key_press(&mut rt, Key::Escape);
    assert_eq!(rt.edit("provider-filter-openai"), "");
    rt.shown(&["provider-visible-openai-gpt-0"]);
    key_press(&mut rt, Key::Text("56".into()));
    rt.tap_key("field-provider-filter-openai/#0/action");
    assert_eq!(rt.edit("provider-filter-openai"), "");
    rt.shown(&["provider-visible-openai-gpt-0"]);
    key_press(&mut rt, Key::Text("56".into()));
    rt.shown(&["provider-visible-openai-gpt-56"]);
    assert!(!has_action(&rt, |a| matches!(
        a,
        Action::SaveVendor { .. } | Action::ProviderOperation { .. }
    )));
    rt.tap_key("vendor-save-openai");
    assert!(
        matches!(last_act(&rt), Some(Action::SaveVendor { id: Some(id), body, computer: None })
        if id == "openai" && body == &json!({"api_key":""}))
    );
    rt.clear();
    rt.tap_key("provider-visible-openai-gpt-56");
    let (id, op, _, body) = last_provider_op(&rt);
    assert_eq!((id, op), ("openai", "choices"));
    assert_eq!(body["team_revision"], "fixture");
    assert_eq!(body["hidden"], json!(&ids[..56]));
}

#[test]
fn filtered_cli_models_have_only_individual_switches_at_phone_width() {
    let mut s = provider_state();
    let provider = &mut s.panel_cache.get_mut("/providers").unwrap()["providers"][0];
    provider["models"] = (0..14).map(|i| json!({"id":format!("m{i}")})).collect();
    provider["hidden"] = json!(["m1", "m5"]);
    s.ed("settings-mobile-reading", "on");
    s.ed("providers-open", "codex");
    s.ed("provider-filter-codex", "m1");
    let mut rt = runtime(s, (380.0, 780.0));
    rt.hidden(&[
        "provider-count-codex",
        "provider-codex-show-all",
        "provider-codex-hide-all",
        "provider-visible-codex-m5",
    ]);
    let field = rect(&rt, "field-provider-filter-codex");
    let preferred = rect(&rt, "provider-preferred-codex-trigger");
    assert!(field[0] >= 12.0 && field[0] + field[2] <= 368.0);
    assert!(field[1] + field[3] <= preferred[1]);
    rt.tap_key("provider-visible-codex-m1");
    assert_eq!(last_provider_op(&rt).3["hidden"], json!(["m5"]));
    rt.clear();
    rt.tap_key("provider-visible-codex-m10");
    assert_eq!(
        last_provider_op(&rt).3["hidden"],
        json!(["m1", "m5", "m10"])
    );
}

#[test]
#[ignore = "changes the process language; run localization_tests serially"]
fn localization_tests_model_search_stays_beside_refresh() {
    use genmubot_client_core::i18n::{LANGUAGES, set_language};
    let mut clipped = Vec::new();
    let models: Vec<_> = (0..14).map(|n| json!({"id":format!("item-{n}")})).collect();
    for &(lang, _) in &LANGUAGES {
        set_language(lang);
        for (width, zoom) in [
            (320.0, 80.0),
            (320.0, 130.0),
            (480.0, 100.0),
            (762.0, 130.0),
            (1180.0, 80.0),
            (1180.0, 130.0),
        ] {
            let mut s = provider_state();
            s.language = lang.into();
            s.ui_size = zoom;
            s.font_size = 18.0;
            let data = s.panel_cache.get_mut("/providers").unwrap();
            data["presets"] = json!([{"id":"openai","name":"OpenAI","engine":"codex"}]);
            data["vendors"] = json!([{"id":"openai","name":"OpenAI","has_key":true,
                "hidden":["item-1"],"models":models}]);
            s.ed("settings-mobile-reading", "on");
            s.ed("providers-open", "openai");
            s.ed("provider-filter-openai", "item");
            let rt = runtime(s, (width, 850.0));
            let field = rect(&rt, "field-provider-filter-openai");
            let refresh = rect(&rt, "vendor-save-openai");
            let title = crate::theme::tr("模型");
            let elements = rt.elements();
            let input = elements.iter().find(|e| {
                e.path.contains("field-provider-filter-openai/") && e.path.ends_with("/input")
            });
            let aligned = elements.iter().any(|e| {
                e.text.as_deref() == Some(&title)
                    && e.rect[0] + e.rect[2] <= field[0]
                    && (e.rect[1] + e.rect[3] * 0.5 - field[1] - field[3] * 0.5).abs() < 1.0
            });
            if !aligned
                || input.is_none_or(|e| e.rect[2] < 38.0 || e.text.as_deref() != Some("item"))
                || field[0] < 8.0
                || field[2] < 120.0
                || field[0] + field[2] > refresh[0]
                || (field[1] + field[3] * 0.5 - refresh[1] - refresh[3] * 0.5).abs() > 1.0
                || refresh[0] + refresh[2] > width - 8.0
            {
                clipped.push((lang, width, zoom, field, refresh));
            }
        }
    }
    set_language("zh");
    assert!(clipped.is_empty(), "{clipped:?}");
}

#[test]
fn a_team_primary_shows_the_default_provider_and_every_cli_as_it_is() {
    // Whether Bots may run a CLI is the model menu's to say; this page only shows the CLI.
    let mut s = provider_state();
    s.boot["team"] = json!({"admin":true});
    let data = s.panel_cache.get_mut("/providers").unwrap();
    data["default_provider"] = json!("codex");
    data["providers"].as_array_mut().unwrap().extend([
        json!({
            "id":"claude","name":"Claude Code","installed":true,"enabled":true,
            "signed_in":true,"models":[]
        }),
        json!({
            "id":"antigravity","name":"Antigravity","installed":true,"enabled":false,
            "signed_in":null,"bots_unavailable":"这个 Windows 试用版不能在本设备上运行 CLI","models":[]
        }),
        json!({
            "id":"cursor","name":"Cursor","installed":true,"enabled":true,
            "signed_in":true,"bots_unavailable":"该服务商不支持团队 Bot","models":[]
        }),
        json!({
            "id":"opencode","name":"OpenCode","installed":true,"enabled":true,
            "signed_in":true,"team_console":true,"models":[]
        }),
    ]);
    let mut rt = runtime(s, (1180.0, 800.0));
    // Only claude may take over from codex: antigravity and cursor cannot run Bots here, and
    // opencode is the team console's.
    for id in ["antigravity", "cursor", "opencode"] {
        rt.tap_key(&format!("provider-toggle-{id}"));
        assert!(rt.no(&format!("provider-default-{id}")), "{id}");
        rt.tap_key("providers-back");
    }
    rt.clicks(&["provider-toggle-claude", "provider-default-claude"]);
    assert!(
        matches!(last_act(&rt), Some(Action::ProviderOperation { id, operation, computer: None, .. }) if id == "claude" && operation == "default")
    );
    rt.clicks(&["providers-back", "provider-toggle-antigravity"]);
    let texts: Vec<_> = rt
        .elements()
        .iter()
        .filter_map(|e| e.text.clone())
        .collect();
    assert!(texts.iter().any(|t| t == "已安装"), "{texts:?}");
    assert!(
        !texts
            .iter()
            .any(|t| t == "服务没有开放" || t.contains("Windows"))
    );
}

#[test]
fn preset_api_key_is_masked_and_submitted_without_fabricating_a_saved_vendor() {
    let mut s = provider_state();
    s.panel_cache.get_mut("/providers").unwrap()["presets"] = json!([{"id":"openrouter","name":"OpenRouter","engine":"codex","keys_page":"https://example.invalid/keys"}]);
    s.ed("providers-open", "openrouter");
    s.edits.insert(
        "vendor-key-openrouter".into(),
        TextEdit::new("synthetic-api-key").secure(),
    );
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(!rt.shows("synthetic-api-key"));
    rt.tap_key("vendor-save-openrouter");
    assert!(
        matches!(last_act(&rt),Some(Action::SaveVendor{id:Some(id),body,computer:None})if id=="openrouter"&&body==&json!({"api_key":"synthetic-api-key"}))
    );
    assert!(
        rt.state.panel_cache["/providers"]["vendors"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_saved_vendor_key_is_an_input_placeholder_and_models_come_from_the_catalogue() {
    let mut s = provider_state();
    let data = s.panel_cache.get_mut("/providers").unwrap();
    data["presets"] = json!([{"id":"openai","name":"OpenAI","engine":"codex"}]);
    data["vendors"] = json!([{
        "id":"openai", "name":"OpenAI", "engine":"codex", "has_key":true,
        "preferred":null, "hidden":[], "added":["legacy","discovered"],
        "models":[
            {"id":"legacy","name":"Legacy model","listed":false},
            {"id":"discovered","name":"Discovered model"}
        ]
    }]);
    s.ed("providers-open", "openai");
    let mut rt = runtime(s, (1180.0, 800.0));
    fn password_placeholder(node: &rune::rune_json::Value) -> Option<&str> {
        if node["role"] == "password-input" && node["name"] == "API Key" {
            return node["placeholder"].as_str();
        }
        node["children"]
            .as_array()?
            .iter()
            .find_map(password_placeholder)
    }
    assert_eq!(
        password_placeholder(&rt.accessibility_json()),
        Some("已保存")
    );
    assert!(!rt.has_text("已保存"));
    rt.hidden(&["provider-add-openai", "provider-add-submit-openai"]);
    assert!(rt.no("provider-visible-openai-legacy"));
    assert!(rt.no("provider-remove-openai-discovered"));
    assert!(rt.has("provider-visible-openai-discovered"));
    rt.tap_key("provider-preferred-openai-trigger");
    assert!(!rt.elements().iter().any(|e| {
        e.text.as_deref() == Some("Legacy model") || e.label.as_deref() == Some("Legacy model")
    }));
    rt.clicks(&[
        "provider-preferred-openai-trigger",
        "vendor-key-openai/value/input",
    ]);
    rt.paste("synthetic-replacement");
    rt.frame(0.0);
    assert!(!rt.shows("synthetic-replacement"));
    assert_texts(&rt, &["保存"]);
    assert_hides(&rt, &["刷新模型"]);
    rt.tap_key("vendor-save-openai");
    assert!(
        matches!(last_act(&rt), Some(Action::SaveVendor { id: Some(id), body, computer: None })
        if id == "openai" && body == &json!({"api_key":"synthetic-replacement"}))
    );
}

#[test]
fn opencode_console_key_is_masked_and_cleared_on_cancel_or_save() {
    let mut s = provider_state();
    s.fixture = false;
    s.backend_session = Some(7);
    s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([{
        "id":"opencode","name":"OpenCode","enabled":true,"installed":true,
        "signed_in":true,"account":null,"free":true,"models":[]
    }]);
    context_already_read(&mut s);
    s.ed("providers-open", "opencode");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert_texts(&rt, &["免费模型可用", "登录 Console"]);
    assert!(!rt.has_text("未登录") && !rt.has_text("已登录"));
    rt.clicks(&[
        "provider-login-opencode",
        "provider-key-opencode/value/input",
    ]);
    rt.paste("synthetic-console-key");
    rt.frame(0.0);
    assert_eq!(
        rt.state.edit("provider-key-opencode").text,
        "synthetic-console-key"
    );
    assert!(!rt.shows("synthetic-console-key") && rt.state.actions.is_empty());
    rt.tap_key("provider-key-cancel-opencode");
    assert!(!rt.state.edits.contains_key("provider-key-opencode"));
    assert!(rt.no("provider-key-opencode") && rt.state.actions.is_empty());

    rt.clicks(&[
        "provider-login-opencode",
        "provider-key-opencode/value/input",
    ]);
    rt.paste("  synthetic-console-key  ");
    rt.frame(0.0);
    rt.tap_key("provider-key-save-opencode");
    assert!(!rt.state.edits.contains_key("provider-key-opencode"));
    assert!(rt.no("provider-key-opencode"));
    assert!(matches!(rt.state.actions.as_slice(),
        [Action::Scoped {session: 7, action}] if matches!(action.as_ref(),
            Action::ProviderOperation { id, operation, body, .. }
                if id == "opencode" && operation == "login-key"
                    && body == &json!({"key":"synthetic-console-key"}))));
}

#[test]
fn opencode_free_model_check_and_console_account_are_separate_on_windows() {
    let mut s = provider_state();
    s.boot = json!({
        "platform":"windows",
        "cli_jobs":[{"provider":"opencode","stage":"failed","error":"合成免费模型检查失败"}]
    });
    s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([{
        "id":"opencode","name":"OpenCode","enabled":true,"installed":true,
        "signed_in":false,"account":"OpenCode Console","free":false,"models":[]
    }]);
    s.ed("providers-open", "opencode");
    let mut rt = runtime(s, (1180.0, 800.0));
    // The account is the header's subtitle; the free-model check failure is its own line.
    assert!(rt.has_text("已安装\u{2003}OpenCode Console") && rt.has_text("合成免费模型检查失败"));
    assert!(rt.no("provider-login-opencode"));
    rt.tap_key("provider-check-opencode");
    assert!(matches!(rt.state.actions.as_slice(),
        [Action::ProviderOperation { id, operation, body, .. }]
            if id == "opencode" && operation == "login" && body == &json!({})));
}

#[test]
fn deleting_a_vendor_requires_its_explicit_confirmation() {
    let mut s = provider_state();
    s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([]);
    s.panel_cache.get_mut("/providers").unwrap()["vendors"] = json!([{"id":"vendor-test","name":"合成供应商","engine":"codex","models":[],"hidden":[],"added":[],"preferred":null,"base_url":"https://example.invalid/v1","has_key":true}]);
    s.ed("providers-open", "vendor-test");
    let mut rt = runtime(s, (1180.0, 800.0));
    rt.clicks(&["provider-more-trigger", "vendor-delete-vendor-test"]);
    assert!(rt.state.actions.is_empty() && rt.has("vendor-confirmation"));
    // Asked in the page's own place: no second dialog over the settings.
    assert!(rt.no("stacked-dialog-layer"));
    rt.tap_key("vendor-delete-confirm");
    assert!(
        matches!(last_act(&rt),Some(Action::DeleteVendor { id, computer: None })if id=="vendor-test")
    );
}

#[test]
fn removing_a_gemini_source_does_not_promise_a_cli_fallback() {
    for id in ["google", "vertex"] {
        let mut s = provider_state();
        let data = s.panel_cache.get_mut("/providers").unwrap();
        data["vendors"] = json!([{"id":id,"name":id,"engine":"gemini","has_key":true,"models":[]}]);
        s.ed("providers-open", id);
        s.ed(format!("vendor-confirm-{id}"), "on");
        s.ed("settings-mobile-reading", "on");
        let rt = runtime(s, (390.0, 740.0));
        assert!(rt.has("vendor-confirmation"));
        assert!(rt.has_text("保存的凭据会被删除。使用它的 Bot 需要重新连接此供应商或切换模型。"));
    }
}

#[test]
fn a_single_question_option_answers_immediately_with_the_displayed_hash() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"q-entry","role":"question","text":"","action":{"id":"q","payload_hash":"shown","status":"pending","request":{"body":{"questions":[{"question":"使用哪种语言？","options":["中文","English"],"multiple":false}]}}}}),
    ];
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("question-option-q-0-0");
    assert!(
        matches!(last_act(&rt),Some(Action::Answer{id,payload_hash,answer,secret:None,skip:false,..}) if id=="q"&&payload_hash=="shown"&&answer=="中文")
    );
}

#[test]
fn an_answer_of_ones_own_is_written_under_the_choices_and_sent_from_its_row() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"q-entry","role":"question","text":"","action":{"id":"q","payload_hash":"shown","status":"pending","request":{"body":{"questions":[{"question":"使用哪种语言？","options":["中文","English"],"multiple":false}]}}}}),
    ];
    let mut rt = runtime(s, (1120.0, 780.0));
    // The row is there without opening anything, as wide and as tall as an answer's; the key
    // that sends waits for words.
    let [x, _, w, h] = rt.presented("question-option-q-0-0").unwrap().0;
    let own = rt.presented("question-answer-q-0").unwrap().0;
    assert_eq!([own[0], own[2], own[3]], [x, w, h]);
    assert!(rt.no("answer-submit-q"));
    // Its pen is part of the field.
    rt.pointer_down(own[0] + 20.0, own[1] + own[3] / 2.0);
    rt.pointer_up(own[0] + 20.0, own[1] + own[3] / 2.0);
    rt.frame(0.0);
    rt.paste("日本語");
    rt.tap_key("answer-submit-q");
    assert!(
        matches!(last_act(&rt), Some(Action::Answer{answer,skip:false,..}) if answer=="日本語")
    );
}

#[test]
fn an_open_question_can_be_answered_in_place_without_an_extra_step() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"q-entry","role":"question","text":"","action":{"id":"q","payload_hash":"shown","status":"pending","request":{"body":{"questions":[{"question":"Who is the brief for?"}]}}}}),
    ];
    let mut rt = runtime(s, (390.0, 800.0));
    assert!(rt.has("question-answer-q-0"));
    let send = rt.presented("answer-submit-q").unwrap().0;
    rt.tap_key("question-answer-q-0");
    key_press(&mut rt, Key::Enter);
    assert!(rt.state.actions.is_empty());
    rt.paste("The design team");
    assert_eq!(rt.presented("answer-submit-q").unwrap().0, send);
    rt.tap_key("answer-submit-q");
    assert!(
        matches!(last_act(&rt), Some(Action::Answer{id,payload_hash,answer,secret:None,skip:false,..})
        if id=="q" && payload_hash=="shown" && answer=="The design team")
    );
}

#[test]
fn multiple_questions_keep_order_and_combine_selections_with_typed_answers() {
    let mut s = state();
    s.messages = vec![
        json!({"id":"q-entry","role":"question","text":"","action":{"id":"q","payload_hash":"shown","status":"pending","request":{"body":{"questions":[{"question":"包含哪些？","options":["聊天","附件"],"multiple":true},{"question":"还有什么？","options":[],"multiple":false}]}}}}),
    ];
    s.ed("answer-q-shown-1", "中文输入");
    let mut rt = runtime(s, (1120.0, 780.0));
    // One question at a time: the second waits until the first is done.
    assert!(rt.no("question-choices-q-1"));
    rt.clicks(&["question-option-q-0-0", "question-option-q-0-1"]);
    assert!(rt.state.actions.is_empty() && rt.no("answer-submit-q"));
    // Enter in a typed answer to an earlier question moves on instead of sending them all.
    rt.tap_key("question-answer-q-0");
    key_press(&mut rt, Key::Enter);
    assert!(rt.state.actions.is_empty() && rt.no("question-choices-q-0"));
    assert!(rt.has("question-back-q"));
    rt.tap_key("question-answer-q-1");
    key_press(&mut rt, Key::Enter);
    assert!(
        matches!(last_act(&rt),Some(Action::Answer{answer,secret:None,..}) if answer=="包含哪些？：聊天、附件\n还有什么？：中文输入")
    );
}

#[test]
fn the_keyboard_moves_on_with_the_question_and_does_not_skip_them_all() {
    let questions = json!([{"question":"Who is it for?"},
        {"question":"Which format?","options":["Slides","Page"]},{"question":"Anything else?"}]);
    for size in [(1120.0, 780.0), (390.0, 800.0)] {
        for mouse in [false, true] {
            let mut s = state();
            s.messages = vec![
                json!({"id":"q-entry","role":"question","text":"","action":{"id":"q","payload_hash":"shown","status":"pending","request":{"body":{"questions":questions}}}}),
            ];
            let mut rt = runtime(s, size);
            let write = |rt: &mut Runtime<State>, words: &str| {
                for c in words.chars() {
                    key_press(rt, Key::Text(c.to_string()));
                }
            };
            rt.tap_key("question-answer-q-0");
            write(&mut rt, "the team");
            if mouse {
                rt.clicks(&["question-next-q", "question-option-q-1-0"]);
            } else {
                key_press(&mut rt, Key::Enter);
                write(&mut rt, " ");
            }
            write(&mut rt, "no rush");
            key_press(&mut rt, Key::Enter);
            let sent = rt.state.actions.iter().filter_map(|action| match action {
                Action::Answer { answer, .. } => Some(answer.as_str()),
                _ => None,
            });
            assert_eq!(
                sent.collect::<Vec<_>>(),
                ["Who is it for?：the team\nWhich format?：Slides\nAnything else?：no rush"],
                "{size:?} mouse: {mouse}"
            );
        }
    }
}

#[test]
fn question_answer_budget_keeps_multibyte_answers_at_the_limit() {
    let first = "汉".repeat(10_663);
    let mut rt = question_answer_budget_runtime(&first, "😊");
    rt.tap_key("answer-submit-q");
    let [Action::Answer { answer, .. }] = rt.state.actions.as_slice() else {
        panic!("expected the complete numbered answer to be sent");
    };
    assert_eq!(answer.len(), 32_000, "submitted UTF-8 byte count");
    assert!(answer == &format!("1. {first}\n2. 😊"));
}

#[test]
fn question_answer_budget_can_omit_unanswered_lines_to_keep_all_input() {
    let second = format!("{}a", "汉".repeat(10_665));
    let mut rt = question_answer_budget_runtime("", &second);
    rt.tap_key("answer-submit-q");
    let [Action::Answer { answer, .. }] = rt.state.actions.as_slice() else {
        panic!("expected the second answer to be sent with its original number");
    };
    assert_eq!(answer.len(), 31_999, "submitted UTF-8 byte count");
    assert!(answer == &format!("2. {second}"));
}

#[test]
fn question_answer_budget_rejects_overflow_and_keeps_both_drafts() {
    let first = "汉".repeat(10_663);
    let second = "😊说明文字";
    let mut rt = question_answer_budget_runtime(&first, second);
    rt.tap_key("answer-submit-q");
    assert!(
        rt.state.actions.is_empty(),
        "submitted an answer over the server's byte limit"
    );
    assert!(rt.has("error-toast"));
    assert!(
        rt.elements().iter().any(
            |element| element.text.as_deref() == Some("答复超过 32,000 字节，请缩短后再发送。")
        )
    );
    assert!(rt.state.edit("answer-q-shown-0").text == first);
    assert_eq!(rt.state.edit("answer-q-shown-1").text, second);
}

#[test]
fn picking_one_option_moves_to_the_next_question_and_answered_questions_stay_readable() {
    let mut s = state();
    s.thinking = vec![
        ("asking".into(), "alpha".into(), String::new()),
        ("other".into(), "alpha".into(), String::new()),
    ];
    let questions = json!([{"question":"想看什么比赛？","options":["足球","篮球"],"multiple":false},{"question":"关注哪些队？","options":["主队","全部"],"multiple":false}]);
    s.messages = vec![
        json!({"id":"q-entry","role":"question","text":"","action":{"id":"q","task_id":"asking","payload_hash":"shown","status":"pending","request":{"body":{"questions":questions}}}}),
    ];
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.shown(&["message-bubble", "thinking-other"]);
    rt.hidden(&["message-bot-avatar", "message-head", "thinking-asking"]);
    assert!(has_key_in(&rt, "thinking-avatar", "thinking-other/"));
    rt.tap_key("question-option-q-0-1");
    assert!(rt.has("question-choices-q-1"));
    rt.clicks(&["question-option-q-1-0", "answer-submit-q"]);
    assert!(
        matches!(last_act(&rt),Some(Action::Answer{answer,..}) if answer=="想看什么比赛？：篮球\n关注哪些队？：主队")
    );
    rt.upd(|s| {
        let mut answered = s.messages[0].clone();
        answered["action"]["status"] = json!("answered");
        s.replace_messages(vec![answered]);
    });
    settle_rt(&mut rt);
    rt.shown(&["thinking-asking", "thinking-other"]);
    assert!(rt.no("asked-q-0"));
    // Folded it is a sentence like any other: its first question, no word that it was answered.
    assert!(rt.shows("想看什么比赛？") && rt.shows("1/2") && !rt.shows("已回答"));
    rt.tap_key("asked-q");
    assert!(rt.has("asked-q-1"));
}

#[test]
fn words_on_the_way_wear_no_keys_and_an_answered_question_is_a_sentence_again() {
    let said = |id: i64, task: &str, text: &str| {
        json!({"id":id,"entry":id,"role":"assistant","task_id":task,"text":text,
            "created_at":"2026-11-06T12:00:00Z"})
    };
    let asked = |status: &str| {
        json!({"id":"q-entry","role":"question","task_id":"one","text":"","action":{"id":"q",
            "payload_hash":"shown","status":status,"request":{"body":{"questions":[
                {"question":"加到多少？","options":["$100","$150"],"multiple":false}]}}}})
    };
    for size in [(1120.0, 780.0), (390.0, 844.0)] {
        let mut s = state();
        s.thinking = vec![("two".into(), "alpha".into(), String::new())];
        s.messages = vec![
            said(2, "one", "我先看一眼现在的消耗。"),
            asked("answered"),
            json!({"id":4,"entry":4,"role":"user","task_id":"two","text":"加到 $150"}),
            said(5, "two", "好，我去改预算。"),
        ];
        let mut rt = runtime(s, size);
        // A word before a question, and the last word while the turn still runs.
        rt.hidden(&["reply-actions", "message-reply-2", "message-reply-5"]);
        assert!(rt.shows("加到多少？") && !rt.shows("已回答") && rt.no("asked-q"));
        let tall: Vec<f32> = rt
            .elements()
            .iter()
            .filter(|e| e.key.as_deref() == Some("message-bubble"))
            .map(|e| e.rect[3])
            .collect();
        assert!((tall[0] - tall[1]).abs() < 1.0, "{tall:?}");
        // Its menu still answers and copies it.
        let (x, y) = rt.find("message-bubble").unwrap();
        right_tap(&mut rt, x, y);
        assert!(rt.has("message-reply") && rt.has("message-copy"));
        rt.upd(|s| {
            s.panel = None;
            s.thinking.clear();
        });
        settle_rt(&mut rt);
        rt.shown(&["message-reply-5"]);
        assert!(rt.no("message-reply-2"));
    }
    // A long answer keeps its keys when a question follows, and another ending is named.
    let mut s = state();
    s.messages = vec![
        said(2, "one", &"这是完整的分析。".repeat(40)),
        asked("expired"),
    ];
    let rt = runtime(s, (1120.0, 780.0));
    assert!(rt.has("message-reply-2") && rt.shows("已过期"));
}

#[test]
fn a_turn_is_dated_above_its_question_and_stands_apart_from_the_last() {
    let said = |id: i64, role: &str, task: &str, at: &str| {
        json!({"id":id,"entry":id,"role":role,"task_id":task,"text":format!("{role} {id}"),
            "created_at":at})
    };
    let mut s = state();
    s.messages = vec![
        said(1, "user", "a", "2026-11-06T10:00:00Z"),
        said(2, "assistant", "a", "2026-11-06T10:00:20Z"),
        said(3, "user", "b", "2026-11-06T10:10:00Z"),
        said(4, "assistant", "b", "2026-11-06T10:10:20Z"),
        said(5, "user", "c", "2026-11-06T12:30:00Z"),
        said(6, "assistant", "c", "2026-11-06T12:30:20Z"),
    ];
    s.messages[5]["text"] = json!("一句很长的回答。".repeat(30));
    let rt = runtime(s, (1280.0, 900.0));
    let all = rt.elements();
    let of = |key: &str| -> Vec<[f32; 4]> {
        let found = all.iter().filter(|e| e.key.as_deref() == Some(key));
        found.map(|e| e.rect).collect()
    };
    let (days, said, keys) = (of("message-day"), of("message-bubble"), of("reply-actions"));
    let under = |r: [f32; 4]| r[1] + r[3];
    // The date over the first question, and a time over the one asked hours later: never
    // between a question and its answer.
    assert_eq!(days.len(), 2);
    assert!(days[0][1] < said[0][1]);
    assert!(days[1][1] > under(keys[1]) && days[1][1] < said[4][1]);
    // 16 inside a turn, 24 between two.
    assert!((said[1][1] - under(said[0]) - 16.0).abs() < 0.6, "{said:?}");
    assert!(
        (said[2][1] - under(keys[0]) - 24.0).abs() < 0.6,
        "{said:?} {keys:?}"
    );
    // A reply's lines stay short enough to read.
    let wide = said[5][2];
    assert!(
        wide > 600.0 && wide <= crate::view::timeline::REPLY_WIDTH + 0.5,
        "{wide}"
    );
}

#[test]
fn a_long_answer_stops_following_once_its_question_reaches_the_top() {
    let mut s = state();
    s.thinking = vec![("now".into(), "alpha".into(), String::new())];
    s.messages = (0..12)
        .map(|i| json!({"id":i,"entry":i,"role":"assistant","text":format!("earlier {i}")}))
        .chain([
            json!({"id":40,"entry":40,"role":"user","task_id":"now","text":"问一个问题"}),
            json!({"id":41,"entry":41,"role":"assistant","task_id":"now","text":"先说一句。",
                "streaming":true}),
        ])
        .collect();
    let mut rt = runtime(s, (1120.0, 620.0));
    let grow = |rt: &mut Runtime<State>, lines: usize| {
        rt.upd(|s| {
            let mut messages = s.messages.clone();
            messages[13]["text"] = json!("又写了一段。\n\n".repeat(lines));
            s.replace_messages(messages);
        });
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
    };
    let asked = |rt: &Runtime<State>| {
        let all = rt.elements();
        let found = all
            .iter()
            .find(|e| e.key.as_deref() == Some("message-bubble") && e.path.contains("message-40/"));
        found.map(|e| e.rect[1])
    };
    grow(&mut rt, 3);
    // Still room: the view follows the newest words.
    assert!(!rt.state.chat_away && rt.no("chat-latest"));
    // Words arrive a little at a time.
    for lines in (8..=60).step_by(4) {
        grow(&mut rt, lines);
    }
    let top = rect(&rt, "chat-scroll")[1];
    let at = asked(&rt).expect("the question is still in view");
    assert!(rt.state.chat_away && rt.has("chat-latest"));
    assert!(at >= top && at < top + 40.0, "{at} {top}");
    // Going back to the newest words follows them again, and is not pulled back.
    rt.update(|_, tx| tx.scroll_to_bottom("chat-scroll"));
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
    }
    for lines in (64..=80).step_by(4) {
        grow(&mut rt, lines);
    }
    assert!(!rt.state.chat_away && asked(&rt).is_none_or(|at| at < top));
}

#[test]
fn question_prompt_links_are_clickable_right_clickable_and_copyable() {
    const URL: &str = "https://example.com/assets/release-notes-20261210.js";
    let mut s = state();
    s.messages = vec![json!({
        "id": "q-entry",
        "role": "question",
        "text": "",
        "action": {
            "id": "q-url",
            "payload_hash": "shown",
            "status": "pending",
            "request": {
                "body": {
                    "questions": [{
                        "question": format!("打开 {URL} （刚上传的新文件）是什么结果？"),
                        "options": ["能看到 JS 代码文本", "403", "404/其他"],
                        "multiple": false
                    }]
                }
            }
        }
    })];
    let clipboard = rune::clipboard::memory();
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.use_clipboard(&clipboard);

    assert!(rt.has("question-prompt-q-url-0"));
    assert!(rt.has("question-q-url-0-copy-link-0"));

    // One-click Copy Link button copies the exact URL and shows copied feedback.
    rt.tap_key("question-q-url-0-copy-link-0");
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(URL));
    assert!(rt.state.copied("prompt-link:question-q-url-0:0"));

    // Clicking the URL span opens it directly.
    let (lx, ly) = rt
        .find(URL)
        .expect("question URL span must be hit-testable");
    tap(&mut rt, lx, ly);
    assert!(
        matches!(last_act(&rt), Some(Action::OpenUrl(u)) if u == URL),
        "clicking question link must dispatch Action::OpenUrl"
    );

    // Right-clicking the URL span opens the Link context menu (Open Link / Copy Link).
    right_tap(&mut rt, lx, ly);
    assert_eq!(
        rt.state.context_menu,
        Some(crate::view::context_menu::Target::Link(URL.into(), None))
    );
    key_press(&mut rt, Key::Escape);

    // After answering, its words keep links clickable and copyable.
    rt.state.messages[0]["action"]["status"] = json!("answered");
    settle_rt(&mut rt);
    assert!(rt.has("asked-q-url-0"));
    assert!(rt.has("asked-q-url-0-copy-link-0"));
    clipboard.set_text("");
    rt.tap_key("asked-q-url-0-copy-link-0");
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(URL));
}

#[test]
fn question_prompt_without_links_omits_copy_link_button() {
    let mut s = state();
    s.messages = vec![json!({
        "id": "q-entry",
        "role": "question",
        "text": "",
        "action": {
            "id": "q-plain",
            "payload_hash": "shown",
            "status": "pending",
            "request": {
                "body": {
                    "questions": [{
                        "question": "使用哪种语言？",
                        "options": ["中文", "English"],
                        "multiple": false
                    }]
                }
            }
        }
    })];
    let rt = runtime(s, (1120.0, 780.0));
    assert!(rt.has("question-prompt-q-plain-0"));
    assert!(rt.no("question-q-plain-0-copy-link-0"));
}

#[test]
fn switcher_confirms_the_named_tab_without_leaving_the_open_draft() {
    let mut s = state();
    s.thread = Some("draft".into());
    s.pending.insert("alpha".into(), vec!["draft".into()]);
    s.threads = vec![
        json!({"id":"saved","title":"Weekly report"}),
        json!({"id":"archive","archived":true}),
    ];
    let mut rt = runtime(s, (1120.0, 780.0));
    rt.tap_key("chat-side-toggle");
    rt.clear();
    rt.tap_key("chat-thread-picker");
    assert!(rt.no("thread-close-archive") && rt.no("thread-close-draft"));
    assert!(rt.no("thread-close-saved"));
    rt.tap_key("thread-actions-saved");
    rt.tap_key("thread-close-saved");
    assert_eq!(rt.state.thread.as_deref(), Some("draft"));
    assert!(rt.has("thread-close-confirm") && rt.state.actions.is_empty());
    assert!(rt.elements().iter().any(|e| {
        e.text
            .as_deref()
            .is_some_and(|t| t.contains("Weekly report"))
    }));
    rt.tap_key("thread-close-cancel");
    assert!(rt.state.closing_thread.is_none());
    assert_eq!(rt.state.thread.as_deref(), Some("draft"));

    rt.tap_key("chat-thread-picker");
    assert!(rt.no("thread-close-saved"));
    rt.tap_key("thread-actions-saved");
    rt.tap_key("thread-close-saved");
    rt.upd(|s| s.threads[0]["archived"] = true.into());
    rt.tap_key("thread-close-confirm");
    assert!(rt.state.actions.is_empty());
    rt.upd(|s| s.threads[0]["archived"] = false.into());
    rt.tap_key("thread-close-confirm");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::CloseThread { target, confirmed: true })
            if target.bot == "alpha" && target.thread == "saved"
    ));
    assert_eq!(rt.state.thread.as_deref(), Some("draft"));
}

#[test]
fn saved_bookmarks_require_confirmation_and_unsent_bookmarks_close_directly() {
    let mut s = state();
    s.threads.push(json!({"id":"saved","title":"已保存"}));
    s.pending.insert("alpha".into(), vec!["unsent".into()]);
    s.thread = Some("saved".into());
    let mut rt = runtime(s, (1120.0, 780.0));
    click_chat_action(&mut rt, "thread-close");
    assert!(rt.has("thread-close-confirm") && rt.state.actions.is_empty());
    key_press(&mut rt, Key::Escape);
    assert!(rt.state.panel.is_none() && rt.state.closing_thread.is_none());
    assert!(rt.state.actions.is_empty());

    click_chat_action(&mut rt, "thread-close");
    rt.tap_key("thread-close-confirm");
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::CloseThread { target, confirmed: true })
            if target.bot == "alpha" && target.thread == "saved"
    ));

    rt.upd(|s| {
        s.panel = None;
        s.closing_thread = None;
        s.thread = Some("unsent".into());
    });
    click_chat_action(&mut rt, "thread-close");
    assert!(rt.state.panel.is_none());
    assert!(matches!(
        rt.state.actions.pop(),
        Some(Action::CloseThread { target, confirmed: false })
            if target.bot == "alpha" && target.thread == "unsent"
    ));
}

#[test]
fn leaving_mail_for_settings_search_or_another_chat_cancels_assistant_navigation() {
    use crate::mail_operations::{MailAction, Mailbox};
    for destination in ["settings", "search", "chat", "thread", "deselect", "usage"] {
        let mut s = state();
        s.backend_session = Some(7);
        s.mail.session = Some(7);
        s.mail.current = Some("mail-1".into());
        s.mail.boxes.insert("mail-1".into(), Mailbox::default());
        s.panel = Some("mail-card".into());
        let scope = s.mail.scope().unwrap();
        s.mail.enqueue(MailAction::ReadAssistant(scope));
        s.mail.open_assistant = Some(1);
        match destination {
            "settings" => open_panel(&mut s, "settings", None),
            "search" => s.open_search(),
            "chat" => s.select_bot("beta".into()),
            "thread" => s.select_thread(Some("other-thread".into())),
            "usage" => s.open_usage(),
            "deselect" => s.deselect_bot(),
            _ => unreachable!(),
        }
        assert!(s.mail.open_assistant.is_none(), "{destination}");
        assert!(s.mail.actions.is_empty(), "{destination}");
        assert!(!s.mail.busy, "{destination}");
    }
}

#[test]
fn a_turn_waiting_for_a_sandbox_says_how_many_are_ahead() {
    let mut s = state();
    s.thinking = vec![("task-1".into(), "alpha".into(), "queued:2".into())];
    let rt = runtime(s, (1180.0, 800.0));
    assert!(has_key_in(&rt, "message-working", "thinking-task-1/"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some("排队中（前面 2 个）"))
    );
}

#[test]
fn live_developer_steps_follow_the_latest_line_until_expanded_and_fold_when_done() {
    for size in [(1180.0, 800.0), (375.0, 812.0)] {
        let mut s = state();
        s.developer = true;
        s.task_clock_ms = 73_000;
        s.thinking = vec![("task-1".into(), "alpha".into(), String::new())];
        s.messages = vec![json!({
            "id":"reply","role":"assistant","task_id":"task-1","streaming":true,
            "activity":{"started_ms":1000},
            "run_steps":[
                {"kind":"read","text":"src/main.rs","status":"done"},
                {"kind":"command","text":"cargo test","status":"failed","error":"1 failed"},
                {"kind":"connector","text":"github GET /repos/a/b","status":"running"}
            ]
        })];
        let mut rt = runtime(s, size);
        let step = |rt: &Runtime<State>, i: usize| rt.find(&format!("run-steps-task-1-{i}"));
        rt.hidden(&[
            "message-bubble",
            "message-head",
            "plan-task-1",
            "run-steps-task-1-2",
        ]);
        assert!(has_key_in(&rt, "message-working", "thinking-task-1/"));
        assert!(has_key_in(&rt, "thinking-avatar", "thinking-task-1/"));
        assert!(has_key_text(&rt, "thinking-speaker-task-1", "小助手"));
        let (face_x, face_y) = rt.find("thinking-avatar").unwrap();
        // The progress text can wrap below the identity on a narrow screen.
        let (name_x, name_y) = rt.find("thinking-speaker-task-1").unwrap();
        assert!(name_x > face_x && (name_y - face_y).abs() < 1.0);
        let [model_x, model_y, w, h] = rect(&rt, "thinking-model-task-1");
        let [dots_x, dots_y, dots_w, _] = rect(&rt, "thinking-dots");
        assert!(dots_x >= model_x + w || dots_y >= model_y + h);
        assert!(rect(&rt, "shimmer")[0] >= dots_x + dots_w);
        assert!(!rt.shows("github GET /repos/a/b"));
        rt.tap_key("chat-side-toggle");
        assert!(has_key_in(&rt, "plan-task-1", "chat-side/"));
        assert!(has_key_in(&rt, "run-steps-task-1-2", "chat-side/"));
        assert!(rt.shows("正在处理\u{2003}用时 1 分 12 秒\u{2003}3 步\u{2003}1 步失败"));
        assert_eq!((0..3).filter(|&i| step(&rt, i).is_some()).count(), 1);
        assert!(step(&rt, 2).is_some() && rt.shows("调用 github GET /repos/a/b"));
        assert!(!rt.shows("cargo test") && !rt.shows("1 failed"));

        rt.tap_key("plan-task-1");
        let rows: Vec<f32> = (0..3).map(|i| step(&rt, i).expect("a step").1).collect();
        assert!(rows[0] < rows[1] && rows[1] < rows[2]);
        assert!(rt.shows("1 failed"));
        rt.upd(|s| {
            s.messages[0]["run_steps"].as_array_mut().unwrap().push(
                json!({"kind":"command","text":"cargo check","status":"running","id":"check"}),
            );
        });
        assert!(step(&rt, 0).is_some() && step(&rt, 3).is_some());
        rt.tap_key("plan-task-1");
        assert!(step(&rt, 0).is_none() && step(&rt, 2).is_none());
        assert!(step(&rt, 3).is_some() && rt.shows("运行 cargo check"));
        let height = rect(&rt, "run-steps-task-1-3")[3];
        rt.upd(|s| {
            s.messages[0]["run_steps"].as_array_mut().unwrap().push(json!({
                "kind":"command","text":format!("first line\nlast line {}\n", "long ".repeat(90)),
                "status":"failed","error":"multi\nline error"
            }));
        });
        // An earlier tool may still be running. Follow the newest entry, even on failure.
        assert!(step(&rt, 3).is_none() && step(&rt, 4).is_some());
        assert!(rt.shows("运行 last line") && !rt.shows("first line") && !rt.shows("line error"));
        assert_eq!(rect(&rt, "run-steps-task-1-4")[3], height);
        rt.upd(|s| s.messages[0]["activity"]["bots"] = json!([{"status":"waiting"}]));
        assert!(rt.shows("等待用户处理\u{2003}用时 1 分 12 秒\u{2003}5 步\u{2003}2 步失败"));
        rt.tap_key("plan-task-1");
        assert!(step(&rt, 0).is_some() && rt.shows("first line") && rt.shows("line error"));
        // Completion folds even an explicitly expanded list. History remains available.
        rt.upd(|s| {
            s.thinking.clear();
            s.messages[0]["streaming"] = false.into();
            s.messages[0]["activity"] = json!({"elapsed_secs":72,"finished":true});
            s.messages[0]["text"] = "Checks complete.".into();
        });
        settle_rt(&mut rt);
        rt.hidden(&["thinking-task-1", "plan-task-1"]);
        assert!(has_key_in(&rt, "plan-done-task-1", "chat-side/"));
        assert!(rt.shows("用时 1 分 12 秒\u{2003}5 步\u{2003}2 步失败"));
        assert!(step(&rt, 0).is_none() && step(&rt, 4).is_none());
        rt.tap_key("plan-done-task-1");
        assert!((0..5).all(|i| step(&rt, i).is_some()));
        assert!(rt.has("plan-done-task-1-card"));
        rt.tap_key("plan-done-task-1");
        assert!(step(&rt, 0).is_none() && step(&rt, 4).is_none());
        rt.tap_key(if rt.state.chat_side {
            "chat-side-toggle"
        } else {
            "chat-side-close"
        });
        assert!(rt.shows("Checks complete.") && !rt.shows("用时 1 分 12 秒"));
        rt.hidden(&["plan-done-task-1", "message-working"]);
    }
}

#[test]
fn live_developer_steps_hide_the_preview_as_soon_as_activity_finishes() {
    let mut s = state();
    s.developer = true;
    s.chat_side = true;
    s.thinking = vec![("t".into(), "alpha".into(), String::new())];
    s.messages = vec![json!({
        "id":"reply","role":"assistant","task_id":"t","streaming":true,
        "text":"The reply remains visible.","activity":{"started_ms":1000},"run_steps":[]
    })];
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("plan-t-card"));
    assert!(rt.has("thinking-t"));
    rt.upd(|s| {
        s.messages[0]["run_steps"] =
            json!([{"kind":"read","text":"src/lib.rs","status":"running"}]);
    });
    assert!(rt.shows("读取 src/lib.rs"));
    assert!(has_key_in(&rt, "run-steps-t-0", "chat-side/"));
    rt.upd(|s| s.messages[0]["activity"]["finished"] = true.into());
    settle_rt(&mut rt);
    assert!(
        rt.no("thinking-t"),
        "the live task list can lag behind the reply"
    );
    assert!(!rt.shows("读取 src/lib.rs"));
    assert!(rt.shows("The reply remains visible."));
    rt.tap_key("plan-done-t");
    assert!(rt.shows("读取 src/lib.rs"));
    rt.upd(|s| s.messages[0]["streaming"] = false.into());
    assert!(rt.shows("读取 src/lib.rs"));
}

#[test]
fn live_developer_steps_keep_one_row_for_long_runs_with_reduced_motion() {
    let mut s = state();
    crate::fixtures::chat_gallery_page(&mut s, Some("12"));
    let mut rt = runtime(s, (375.0, 812.0));
    rt.set_system_reduced_motion(true);
    rt.tap_key("chat-side-toggle");
    assert!(has_key_in(&rt, "plan-t2-card", "chat-side/"));
    let height = rect(&rt, "plan-t2-card")[3];
    rt.upd(|s| {
        let steps = s.messages[1]["run_steps"].as_array_mut().unwrap();
        steps.resize(
            511,
            json!({"kind":"read","text":"previous.rs","status":"done"}),
        );
        steps.push(json!({"kind":"command","text":"cargo check","status":"running"}));
    });
    let visible = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .filter(|key| key.starts_with("run-steps-t2-"))
        .collect::<Vec<_>>();
    assert_eq!(visible, ["run-steps-t2-511"]);
    rt.frame(0.016);
    let (position, opacity) = rt.presented("run-steps-t2-511").unwrap();
    assert_eq!(
        opacity, 1.0,
        "reduced motion must not fade in the next step"
    );
    assert_eq!(position[1], rect(&rt, "plan-t2-card")[1]);
    assert_eq!(rect(&rt, "plan-t2-card")[3], height);
    assert!(rt.shows("运行 cargo check") && !rt.shows("previous.rs"));
}

#[test]
fn live_developer_steps_keep_the_arrow_in_reach_when_opening_a_long_list() {
    for (size, reduced) in [
        ((1180.0, 800.0), false),
        ((375.0, 812.0), false),
        ((375.0, 812.0), true),
    ] {
        let mut s = state();
        crate::fixtures::chat_gallery_page(&mut s, Some("12"));
        s.messages[1]["run_steps"].as_array_mut().unwrap().resize(
            48,
            json!({"kind":"read","text":"src/lib.rs","status":"done"}),
        );
        let mut rt = runtime(s, size);
        rt.set_system_reduced_motion(reduced);
        rt.tap_key("chat-side-toggle");
        assert!(has_key_in(&rt, "plan-t2", "chat-side/"));
        let (x, y) = rt.find("plan-t2").unwrap();
        // tap_key calls settle_all, which forces the chat back to its end.
        // Advance ordinary frames to exercise the reader's actual scroll position.
        let advance = |rt: &mut Runtime<State>| {
            for _ in 0..60 {
                rt.frame(1.0 / 60.0);
            }
        };
        let tap = |rt: &mut Runtime<State>, (x, y): (f32, f32)| {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            advance(rt);
        };
        let toggle = |rt: &mut Runtime<State>| tap(rt, (x, y));
        toggle(&mut rt);
        assert!(rt.has("run-steps-t2-0"));
        assert!((rt.find("plan-t2").unwrap().1 - y).abs() < 1.0);
        rt.upd(|s| {
            s.messages[1]["run_steps"]
                .as_array_mut()
                .unwrap()
                .push(json!({"kind":"command","text":"cargo test","status":"running"}));
        });
        advance(&mut rt);
        assert!(rt.has("run-steps-t2-0") && rt.has("run-steps-t2-48"));
        assert!((rt.find("plan-t2").unwrap().1 - y).abs() < 1.0);
        toggle(&mut rt);
        assert!(rt.no("run-steps-t2-0") && rt.has("run-steps-t2-48"));
        rt.upd(|s| s.messages[1]["text"] = "More output.\n\n".repeat(50).into());
        advance(&mut rt);
        assert!(
            !rt.state.chat_away,
            "the collapsed chat should follow new output"
        );

        // The phone drawer covers the chat. Close it to scroll the conversation.
        let drawer = rt.has("chat-side-close");
        if drawer {
            let close = rt.find("chat-side-close").unwrap();
            tap(&mut rt, close);
        }
        // The growing reply needs to exceed the viewport before the wheel can move it.
        // Advance real frames without forcing a scroll to the bottom.
        let exceeds =
            |rt: &Runtime<State>| rect(rt, "message-bubble")[3] > rect(rt, "chat-scroll")[3] + 40.0;
        for _ in 0..120 {
            if exceeds(&rt) {
                break;
            }
            rt.frame(1.0 / 60.0);
        }
        assert!(exceeds(&rt));
        let (cx, cy) = rt.find("chat-scroll").unwrap();
        rt.wheel(cx, cy, 100_000.0);
        advance(&mut rt);
        assert!(rt.state.chat_away);
        if drawer {
            let open = rt.find("chat-side-toggle").unwrap();
            tap(&mut rt, open);
        }
        // Reading and folding steps must leave the scroll position of the chat alone.
        let reply_y = rect(&rt, "message-bubble")[1];
        toggle(&mut rt);
        assert!(rt.has("run-steps-t2-0"));
        toggle(&mut rt);
        assert!(rt.no("run-steps-t2-0") && rt.state.chat_away);
        assert!((rect(&rt, "message-bubble")[1] - reply_y).abs() < 1.0);
        assert!((rt.find("plan-t2").unwrap().1 - y).abs() < 1.0);
    }
}

#[test]
fn non_developer_mode_folds_live_steps_and_humanizes_progress_with_dev_nudge() {
    let mut s = state();
    s.developer = false;
    s.chat_side = true;
    s.task_clock_ms = 73_000;
    s.thinking = vec![("task-1".into(), "alpha".into(), String::new())];
    s.messages = vec![json!({
        "id":"reply","role":"assistant","task_id":"task-1","streaming":true,
        "activity":{"started_ms":1000},
        "run_steps":[
            {"kind":"read","text":"src/main.rs","status":"done"},
            {"kind":"command","text":"cargo test --all","status":"failed","error":"stderr stack trace"},
            {"kind":"connector","text":"github GET /repos/a/b","status":"running"}
        ]
    })];
    let mut rt = runtime(s, (1180.0, 800.0));
    // Live steps stay folded by default in non-developer mode and show a friendly activity summary.
    assert!(has_key_in(&rt, "plan-task-1", "chat-side/"));
    assert!(rt.find("run-steps-task-1-0").is_none());
    assert!(
        rt.shows("正在处理\u{2003}调用 github\u{2003}用时 1 分 12 秒\u{2003}3 步\u{2003}1 步失败")
    );
    assert!(!rt.shows("cargo test --all"));
    assert!(!rt.shows("stderr stack trace"));

    // Expanding shows humanized labels + a one-click Developer Mode nudge instead of raw commands.
    rt.tap_key("plan-task-1");
    assert!(rt.find("run-steps-task-1-0").is_some());
    assert!(rt.shows("查看 main.rs"));
    assert!(rt.shows("运行脚本或命令"));
    assert!(rt.shows("这一步执行未成功"));
    assert!(!rt.shows("cargo test --all"));
    assert!(rt.find("run-steps-enable-dev-task-1").is_some());

    // Clicking the nudge enables Developer Mode and immediately reveals raw commands/errors.
    rt.tap_key("run-steps-enable-dev-task-1");
    assert!(rt.state.developer);
    assert!(rt.shows("运行 cargo test --all"));
    assert!(rt.shows("stderr stack trace"));
}

#[test]
fn a_step_on_two_lines_stays_inside_its_card_in_the_sidebar() {
    for long in [
        "补齐更新速报并在 Mac 验收发布",
        "把上个月所有的账单按类别汇总进 Notion，再和十月、九月逐项对比，写清楚每一项多了还是少了",
    ] {
        let mut s = state();
        s.developer = true;
        s.chat_side = true;
        s.messages = vec![json!({
            "id":9,"role":"assistant","task_id":"t9","text":"已经完成",
            "activity":{"elapsed_secs":60,"finished":true},
            "run_steps":[
                {"kind":"read","text":"核对仓库和待审分支","status":"done"},
                {"kind":"command","text":long,"status":"done"}
            ]
        })];
        s.edits
            .insert("plan-done-t9".into(), rune::TextEdit::default());
        let rt = runtime(s, (1180.0, 800.0));
        let bottom = |key: &str| {
            let [_, y, _, h] = rt.presented(key).unwrap_or_else(|| panic!("{key}")).0;
            y + h
        };
        assert!(
            bottom("run-steps-t9-1") <= bottom("plan-done-t9-card") + 0.5,
            "{long}: the step leaves its card"
        );
        assert!(
            bottom("plan-done-t9-card") <= bottom("chat-side-body") + 0.5,
            "{long}: the card leaves the sidebar"
        );
        assert!(has_key_in(&rt, "plan-done-t9-card", "chat-side-body/"));
        assert!(!has_key_in(&rt, "plan-done-t9-card", "message-bubble/"));
    }
}

#[test]
fn a_task_summary_fits_the_sidebar_and_the_live_status_follows_the_reply() {
    let mut s = state();
    s.running = true;
    s.chat_side = true;
    s.bots[0]["provider"] = json!("codex");
    // Give the reply enough text to produce a wide bubble across font configurations.
    let reply = concat!(
        "I finished reviewing the repository and confirmed the test environment is ready. ",
        "I will now check the remaining changes, run the focused tests, and record the results ",
        "before handing the branch back for review."
    );
    s.messages = vec![
        json!({"id":"r","entry":1,"role":"assistant","streaming":true,"task_id":"task-1",
        "text":reply}),
    ];
    s.thinking = vec![("task-1".into(), "alpha".into(), String::new())];
    s.messages[0]["run_steps"] = json!([
        {"kind":"read","text":"核对仓库权限","status":"done"},
        {"kind":"command","text":"确认发版环境","status":"running"}
    ]);
    let rt = runtime(s, (1280.0, 860.0));
    let [_, top, _, height] = rect(&rt, "message-bubble");
    let [left, _, width, _] = rect(&rt, "chat-side-body");
    let [x, _, plan, _] = rect(&rt, "plan-task-1");
    assert!(x >= left - 0.5 && x + plan <= left + width + 0.5);
    assert!(has_key_in(&rt, "plan-task-1", "chat-side-body/"));
    assert!(!has_key_in(&rt, "plan-task-1", "chat-scroll/"));
    assert!(rect(&rt, "thinking-task-1")[1] >= top + height - 0.5);
    rt.hidden(&["message-bot-avatar", "message-head", "message-model"]);
    for key in [
        "message-working",
        "thinking-avatar",
        "thinking-speaker-task-1",
        "thinking-model-task-1",
    ] {
        assert!(has_key_in(&rt, key, "thinking-task-1/"), "{key}");
    }
    assert!(has_key_text(&rt, "thinking-model-task-1", "Codex"));
}

#[test]
fn live_status_follows_growing_messages_without_covering_the_reply() {
    let mut s = state();
    s.messages = vec![json!({"role":"user","id":1,"text":"Weekly plan"})];
    s.thinking = vec![
        ("first".into(), "alpha".into(), String::new()),
        ("second".into(), "alpha".into(), String::new()),
    ];
    let mut rt = runtime(s, (390.0, 760.0));
    assert!(rt.has("thinking-first") && rt.has("thinking-second"));
    let before = rect(&rt, "thinking-second")[1];
    rt.upd(|s| {
        s.replace_messages(vec![
            s.messages[0].clone(),
            json!({"role":"assistant","id":2, "task_id":"first","streaming":true,
                   "text":"Review this week’s plan. ".repeat(8)}),
        ]);
    });
    settle_rt(&mut rt);
    rt.shown(&["thinking-first", "thinking-second"]);
    let status = rect(&rt, "thinking-first");
    let second = rect(&rt, "thinking-second");
    assert!(second[1] > before && status[1] + status[3] <= second[1] + 0.5);
    assert!(rt.has("message-bubble"));
    assert!(
        rt.elements()
            .iter()
            .filter(|e| e.key.as_deref() == Some("message-bubble"))
            .all(|e| e.rect[1] + e.rect[3] <= status[1] + 0.5)
    );
    rt.upd(|s| {
        s.thinking.clear();
        s.messages[1]["streaming"] = false.into();
        s.replace_messages(vec![
            s.messages[0].clone(),
            s.messages[1].clone(),
            json!({"role":"assistant","id":3,"task_id":"second","text":"Done"}),
        ]);
    });
    settle_rt(&mut rt);
    rt.hidden(&["thinking-first", "thinking-second"]);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Done"))
    );
}

#[test]
fn a_replying_task_shows_a_thinking_row_and_a_file_right_click_opens_its_menu() {
    let mut s = state();
    s.messages.push(json!({"id":"f","role":"file","file":{"id":"doc-1","bot_id":"alpha","filename":"计划.txt"}}));
    s.thinking = vec![("task-1".into(), "alpha".into(), String::new())];
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(
        rt.has("thinking-task-1"),
        "one thinking row per replying task"
    );

    let (x, y) = rt.find("file-card-doc-1").expect("the file card");
    right_tap(&mut rt, x, y);
    settle_rt(&mut rt);
    assert_eq!(rt.panel(), Some(super::context_menu::PANEL));
    rt.tap_key("context-item-1");
    assert!(
        matches!(last_act(&rt), Some(Action::Download(crate::model::DownloadTarget::File { id, .. })) if id == "doc-1")
    );
    assert!(rt.state.context_menu.is_none() && rt.state.panel.is_none());
}

#[test]
fn a_bot_row_updates_its_subtitle_while_working() {
    let mut s = state();
    s.bots.truncate(1);
    let mut rt = runtime(s, (1180.0, 800.0));
    let empty = tr("还没有消息");
    assert!(rt.shows(&empty));
    rt.upd(|s| s.bots[0]["can_change_provider"] = false.into());
    assert!(rt.shows(&tr("工作中")) && !rt.shows(&empty));

    for words in ["正在检查工作台", "找到两条需要更新的记录"] {
        rt.upd(|s| s.bots[0]["work_preview"] = words.into());
        assert!(rt.shows(words));
    }
    assert!(!rt.shows("正在检查工作台"));
    rt.upd(|s| {
        s.bots[0]["can_change_provider"] = true.into();
        s.bots[0].as_object_mut().unwrap().remove("work_preview");
        s.bots[0]["last_preview"] = "两条记录已更新".into();
    });
    assert!(rt.shows("两条记录已更新") && !rt.shows("找到两条需要更新的记录"));
}

#[test]
fn bot_subtitles_prioritize_actions_and_scoped_progress_then_restore_messages() {
    let mut s = state();
    s.bots.truncate(1);
    s.bots[0]["last_message_preview"] = "最近发出的消息".into();
    s.bots[0]["work_preview"] = "后台状态文字".into();
    s.bots[0]["working"] = true.into();
    s.bots[0]["last_failed"] = true.into();
    let mut rt = runtime(s, (1180.0, 800.0));
    let shows = |rt: &Runtime<State>, content: &str| {
        rt.elements()
            .iter()
            .any(|e| e.path.contains("/bot-alpha/") && e.text.as_deref() == Some(content))
    };
    assert!(shows(&rt, "后台状态文字") && !shows(&rt, "最近发出的消息"));
    rt.upd(|s| s.bots[0]["pending_actions"] = 1.into());
    assert!(shows(
        &rt,
        &genmubot_client_core::i18n::t("{0} 项等你处理", &["1"])
    ));
    rt.upd(|s| {
        s.bots[0]["pending_actions"] = 0.into();
        s.bots[0]["team"] = json!({"role":"member"});
    });
    assert!(shows(&rt, &tr("工作中")) && !shows(&rt, "后台状态文字"));
    rt.upd(|s| s.bots[0]["working"] = false.into());
    assert!(shows(&rt, "最近发出的消息") && !shows(&rt, "后台状态文字"));
    rt.upd(|s| s.bots[0]["last_message_preview"] = "".into());
    assert!(shows(&rt, &tr("还没有消息")));
}

#[test]
fn only_main_and_team_bots_show_corner_badges_and_help_is_not_listed() {
    for pinned in [false, true] {
        let mut s = state();
        s.bots[0]["main"] = true.into();
        s.bots[1]["special"] = "cat".into();
        s.bots
            .push(json!({"id":"team","name":"团队助手","team":{"department":"","role":"member"}}));
        for bot in &mut s.bots {
            bot["pinned"] = pinned.into();
        }
        let rt = runtime(s, (1180.0, 800.0));
        rt.hidden(&["bot-beta", "cat-avatar-mark"]);
        for key in ["contact-main-mark", "contact-team-mark"] {
            let [_, _, w, h] = rt
                .presented(key)
                .unwrap_or_else(|| panic!("missing {key}"))
                .0;
            assert_eq!([w, h], [20.0, 20.0], "{key}, pinned={pinned}");
        }
    }
}

#[test]
fn a_bot_on_another_computer_wears_a_screen_beside_its_team_mark_and_names_the_computer() {
    for pinned in [false, true] {
        let mut s = state();
        s.bots.truncate(1);
        s.bots[0]["team"] = json!({"department":"","role":"member"});
        s.bots[0]["computer"] = json!("mac-studio");
        s.bots[0]["pinned"] = pinned.into();
        let mut rt = runtime(s, (1180.0, 800.0));
        let face = rect(&rt, "contact-team-mark");
        let [x, y, w, h] = rt
            .presented("contact-node-mark")
            .unwrap_or_else(|| panic!("pinned={pinned}"))
            .0;
        assert_eq!([w, h], [20.0, 20.0]);
        // Top-left, while the team mark keeps the bottom-right.
        assert!(x < face[0] && y < face[1], "{:?} {face:?}", [x, y]);
        let label = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("contact-node-mark"))
                .and_then(|e| e.label)
        };
        assert_eq!(label(&rt).as_deref(), Some("运行在别的电脑上"));
        rt.upd(|s| {
            s.put(
                crate::model::computers_for(&s.bots[0]),
                json!({"computers":[{"id":"main"},{"id":"mac-studio","name":"Mac Studio"}]}),
            );
        });
        assert_eq!(label(&rt).as_deref(), Some("运行在 Mac Studio"));
        // Back on the main server: no screen.
        rt.upd(|s| s.bots[0]["computer"] = Value::Null);
        assert!(rt.no("contact-node-mark"));
    }
}

#[test]
fn a_group_folds_down_to_its_heading_and_says_so_when_it_hides_news() {
    let mut s = state();
    s.groups = vec![json!({"id":"work","name":"工作"})];
    s.bots[1]["group_id"] = json!("work");
    s.bots[1]["unread"] = json!(true);
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has("bot-beta"));
    rt.tap_key("group-work");
    assert!(rt.no("bot-beta"));
    rt.shown(&["bot-alpha", "group-news-work"]);
    // The chevron stops short of the edge the scrollbar's thumb runs down.
    let (end, list) = (rect(&rt, "group-end-work"), rect(&rt, "bot-scroll"));
    assert!(end[0] + end[2] <= list[0] + list[2] - 8.0);
    rt.tap_key("group-work");
    assert!(rt.has("bot-beta"));
    // With every Bot ungrouped there is no heading, so nothing stays folded out of reach.
    rt.upd(|s| {
        s.groups.clear();
        s.bots[1]["group_id"] = json!(null);
        s.folded_groups.insert("none".into());
    });
    assert!(rt.has("bot-alpha") && rt.has("bot-beta"));
}

#[test]
fn a_dot_a_count_and_a_chevron_end_their_rows_on_one_line() {
    let mut s = state();
    s.groups = vec![json!({"id":"work","name":"工作"})];
    // A Bot with something to decide stands under its own heading, above the groups.
    s.bots[0]["pending_actions"] = json!(3);
    s.bots[1]["group_id"] = json!("work");
    s.bots[1]["unread"] = json!(true);
    let rt = runtime(s, (1180.0, 800.0));
    let middle = |found: Option<rune::ElementInfo>, what: &str| {
        let [x, _, w, _] = found.unwrap_or_else(|| panic!("{what}")).rect;
        x + w / 2.0
    };
    let said = |label: &str| {
        let mut all = rt.elements().into_iter();
        middle(all.find(|e| e.label.as_deref() == Some(label)), label)
    };
    let mut all = rt.elements().into_iter();
    let chevron = middle(
        all.find(|e| e.key.as_deref() == Some("group-end-work")),
        "chevron",
    );
    for mark in ["未读", "3 项等你处理"] {
        assert!(
            (said(mark) - chevron).abs() < 0.5,
            "{mark}: {} {chevron}",
            said(mark)
        );
    }
}

#[test]
fn a_bot_dragged_onto_a_group_heading_moves_there_and_empty_groups_open_to_take_it() {
    use crate::bot_operations::BotAction;
    let mut s = state();
    s.groups = vec![
        json!({"id":"work","name":"工作"}),
        json!({"id":"home","name":"生活"}),
    ];
    s.bots[1]["group_id"] = json!("work");
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(rt.no("group-home"));
    let drag = |rt: &mut Runtime<State>, bot: &str, onto: &str| {
        settle_rt(rt);
        let (x, y) = rt.find(bot).unwrap_or_else(|| panic!("missing {bot}"));
        rt.pointer_down(x, y);
        rt.pointer_move(x + 4.0, y + 8.0);
        rt.pointer_move(x + 4.0, y + 12.0);
        rt.frame(0.0);
        rt.frame(0.0);
        let (tx, ty) = rt.find(onto).unwrap_or_else(|| panic!("missing {onto}"));
        rt.pointer_move(tx, ty);
        rt.frame(0.0);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        rt.state.actions.drain(..).find_map(|action| match action {
            Action::BotOperation(BotAction::MoveToGroup { bot, group }) => Some((bot, group)),
            _ => None,
        })
    };
    assert_eq!(
        drag(&mut rt, "bot-alpha", "group-home"),
        Some(("alpha".into(), Some("home".into())))
    );
    assert!(rt.state.bot_carried.is_none() && rt.no("group-home"));
    assert_eq!(
        drag(&mut rt, "bot-beta", "group-none"),
        Some(("beta".into(), None))
    );
    // Back onto its own group: nothing to move.
    assert_eq!(drag(&mut rt, "bot-beta", "group-work"), None);
    // A press without a drag still opens the Bot.
    rt.tap_key("bot-alpha");
    assert_eq!(rt.state.selected.as_deref(), Some("alpha"));
}

#[test]
fn a_heading_scrolled_out_of_the_bot_list_takes_no_drop_where_it_last_stood() {
    let mut s = state();
    s.groups = vec![json!({"id":"home","name":"生活"})];
    s.bots[1]["group_id"] = json!("home");
    s.bots
        .extend((0..20).map(|n| json!({"id":format!("extra-{n}"),"name":format!("助手{n}")})));
    let mut rt = runtime(s, (1180.0, 500.0));
    settle_rt(&mut rt);
    let (x, y) = rt.find("bot-alpha").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x + 4.0, y + 12.0);
    rt.frame(0.0);
    rt.frame(0.0);
    assert!(!rt.state.bot_groups_shown.contains(&"home".to_owned()));
    let row = rt.state.motion.anchor("bot-extra-3").unwrap();
    rt.state.motion.record_anchor("group-home", row);
    let (tx, ty) = rt.find("bot-extra-3").unwrap();
    rt.pointer_move(tx, ty);
    rt.frame(0.0);
    rt.pointer_up(tx, ty);
    rt.frame(0.0);
    assert!(!has_action(&rt, |action| matches!(
        action,
        Action::BotOperation(crate::bot_operations::BotAction::MoveToGroup { .. })
    )));
}

#[test]
fn hidden_bots_do_not_count_toward_the_ungrouped_heading() {
    let mut s = state();
    let gone = ["gone-1", "gone-2", "gone-3"];
    s.bots.extend(gone.map(|id| json!({"id":id,"hidden":true})));
    let rt = runtime(s, (1180.0, 800.0));
    assert!(rt.has("bot-alpha"));
    rt.hidden(&["group-none"]);
}

#[test]
fn an_open_menu_takes_focus_and_arrow_keys_move_and_wrap_through_its_rows() {
    let mut rt = runtime(state(), (1120.0, 780.0));
    let (x, y) = rt.find("bot-alpha").expect("bot row");
    right_tap(&mut rt, x, y);
    settle_rt(&mut rt);
    assert_eq!(rt.panel(), Some("bot-menu"));
    let focused = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key)
    };
    let first = focused(&rt).expect("the menu focuses its first row");
    assert!(first.starts_with("bot-menu-"), "{first}");
    key_press(&mut rt, Key::Down);
    let second = focused(&rt).expect("a row stays focused");
    assert!(
        second.starts_with("bot-menu-") && second != first,
        "{second}"
    );
    key_press(&mut rt, Key::Up);
    assert_eq!(focused(&rt).as_deref(), Some(first.as_str()));
    key_press(&mut rt, Key::Up);
    let last = focused(&rt).expect("Up from the first row wraps to the last");
    assert!(last.starts_with("bot-menu-") && last != first, "{last}");
    key_press(&mut rt, Key::Escape);
    assert!(rt.state.panel.is_none());
    assert_eq!(focused(&rt).as_deref(), Some("bot-alpha"));
}

fn rest_on_avatar(rt: &mut Runtime<State>) {
    for _ in 0..32 {
        rt.frame(1.0 / 60.0);
    }
    settle_rt(rt);
}

#[test]
fn avatar_intros_follow_completed_work_without_fetching_pulls() {
    for developer in [false, true] {
        let mut s = state();
        s.developer = developer;
        let mut rt = runtime(s, (1180.0, 800.0));
        hover(&mut rt, "bot-avatar-beta");
        assert!(rt.no("bot-intro-peek"));
        assert!(!super::bot_intro::poll(&mut rt.state));
        rest_on_avatar(&mut rt);
        let Some(Action::ReadBotIntro(read)) = last_act(&rt).cloned() else {
            panic!("expected a profile read");
        };
        assert!(rt.has("bot-intro-peek") && !rt.shows("PR"));
        assert!(!super::bot_intro::poll(&mut rt.state));
        rt.upd(|s| {
            assert!(super::bot_intro::apply(
                s,
                read,
                Ok(json!({"intro":"翻译游戏文案。"}))
            ));
        });
        assert!(rt.shows("翻译游戏文案。") && rt.has("bot-intro-text"));
        assert!(rt.has("bot-intro-summary") && rt.no("bot-intro-recent"));
        settle_rt(&mut rt);
        let line_height = rect(&rt, "bot-intro-text")[3];
        rt.upd(|s| {
            super::bot_intro::preload(
                s,
                "beta",
                "负责检查广告投放效果，比较各平台的推广成本和投放趋势，最近在核对各渠道的转化数据。",
            );
        });
        settle_rt(&mut rt);
        let wrapped = rect(&rt, "bot-intro-text");
        assert!(rt.shows("最近在核对各渠道的转化数据。"));
        assert!(wrapped[3] > line_height, "{wrapped:?} vs {line_height}");
        rt.upd(|s| super::bot_intro::preload(s, "beta", "翻译游戏文案。"));
        hover(&mut rt, "bot-alpha");
        rest_on_avatar(&mut rt);
        assert!(rt.no("bot-intro-peek"));
        hover(&mut rt, "bot-avatar-beta");
        rest_on_avatar(&mut rt);
        assert!(!super::bot_intro::poll(&mut rt.state));
        rt.upd(|s| {
            s.bots[1]["working"] = json!(true);
            s.bots[1]["last_message_preview"] = json!("翻译中");
            super::bot_intro::poll(s);
        });
        assert!(rt.shows("翻译游戏文案。"));
        rt.upd(|s| {
            s.bots[1]["working"] = json!(false);
            s.bots[1]["last_message_preview"] = json!("术语表已更新");
            assert!(super::bot_intro::poll(s));
        });
        let Some(Action::ReadBotIntro(read)) = last_act(&rt).cloned() else {
            panic!("expected a new profile after a reply");
        };
        rt.upd(|s| {
            assert!(super::bot_intro::apply(
                s,
                read,
                Ok(json!({"intro":"维护游戏翻译和术语表。", "recent":[
                    "校对游戏术语", "翻译活动文案", "整理角色台词", "过期记录"
                ]}))
            ));
        });
        assert!(rt.shows("维护游戏翻译和术语表。") && !rt.shows("翻译游戏文案。"));
        settle_rt(&mut rt);
        assert!(rt.has("bot-intro-recent") && !rt.shows("过期记录"));
        let [left, top, width, height] = rect(&rt, "bot-intro-summary");
        let [x, y, w, h] = rect(&rt, "bot-intro-text");
        assert!(x > left && y > top && x + w < left + width && y + h < top + height);
        let [list_x, list_y, list_w, list_h] = rect(&rt, "bot-intro-recent");
        assert_eq!((list_x, list_w), (left, width));
        assert!(list_y > top + height);
        let mut bottom = list_y;
        for (i, title) in ["校对游戏术语", "翻译活动文案", "整理角色台词"]
            .iter()
            .enumerate()
        {
            assert!(rt.shows(title));
            let [x, y, w, h] = rect(&rt, &format!("bot-intro-work-{i}"));
            assert!(x > list_x && x + w < list_x + list_w);
            assert!(y > bottom && h > 0. && y + h < list_y + list_h);
            bottom = y + h;
        }
        let (x, y) = rt.find("bot-intro-header-beta").unwrap();
        rt.pointer_move(x, y);
        rest_on_avatar(&mut rt);
        assert!(rt.shows("维护游戏翻译和术语表。"));
        let (x, y) = rt.find("bot-avatar-beta").unwrap();
        rt.pointer_move(x, y);
        for _ in 0..16 {
            rt.frame(1.0 / 60.0);
            assert!(rt.has("bot-intro-peek"));
        }
        rt.tap_key("bot-intro-header-beta");
        assert_eq!(rt.state.selected.as_deref(), Some("beta"));
        assert!(rt.no("bot-intro-peek"));
    }
}

#[test]
fn intro_wraps_full_work_titles_and_summary() {
    let mut s = state();
    s.font_size = 21.;
    super::bot_intro::preload(&mut s, "beta", "核对数据");
    let mut rt = runtime(s, (1180., 800.));
    hover(&mut rt, "bot-avatar-beta");
    rest_on_avatar(&mut rt);
    let line = rect(&rt, "bot-intro-text")[3];
    let words = "核对各渠道的转化数据";
    rt.upd(|s| {
        super::bot_intro::preload_profile(
            s,
            "beta",
            &json!({"intro":words.repeat(12), "recent":[words.repeat(4), "核对数据"]}),
        );
    });
    settle_rt(&mut rt);
    assert!(rect(&rt, "bot-intro-text")[3] > 6. * line + 1.);
    let [_, top, _, height] = rect(&rt, "bot-intro-work-0");
    let [_, next, _, short] = rect(&rt, "bot-intro-work-1");
    assert!(height > short && next >= top + height - 0.5);
}

#[test]
fn an_intro_can_refresh_in_place_but_cannot_follow_a_team_scope_change() {
    let mut s = state();
    s.bots[1]["team"] = json!({"role":"member","main_thread":"main-1"});
    s.bots[1]["last_message_at"] = json!("2026-11-06T12:00:00Z");
    super::bot_intro::preload_profile(
        &mut s,
        "beta",
        &json!({
            "intro":"整理多语言术语。", "recent":["核对术语表"]
        }),
    );
    let mut rt = runtime(s, (1180.0, 800.0));
    hover(&mut rt, "bot-avatar-beta");
    rest_on_avatar(&mut rt);
    assert!(rt.shows("整理多语言术语。"));
    assert!(rt.shows("核对术语表") && rt.no("bot-intro-work-1"));
    rt.upd(|s| {
        s.bots[1]["last_message_at"] = json!("2026-11-06T12:04:00Z");
        super::bot_intro::poll(s);
    });
    assert!(rt.shows("整理多语言术语。"));
    let Some(Action::ReadBotIntro(read)) = last_act(&rt).cloned() else {
        panic!("expected a refresh")
    };
    rt.upd(|s| {
        s.bots[1]["team"]["main_thread"] = json!("main-2");
        assert!(!super::bot_intro::apply(
            s,
            read,
            Ok(json!({"intro":"来自旧主对话"}))
        ));
    });
    assert!(super::bot_intro::peek(&rt.state, &crate::theme::kit(false), 800.).is_none());
    settle_rt(&mut rt);
    assert!(!rt.shows("整理多语言术语。") && !rt.shows("来自旧主对话"));
    assert!(!rt.shows("核对术语表") && rt.no("bot-intro-recent"));
}

#[test]
fn avatar_intros_ignore_departed_or_changed_bots_and_old_sessions() {
    let mut rt = runtime(state(), (1180.0, 800.0));
    hover(&mut rt, "bot-avatar-beta");
    hover(&mut rt, "bot-alpha");
    rest_on_avatar(&mut rt);
    assert!(!matches!(last_act(&rt), Some(Action::ReadBotIntro(_))));
    for change in 0..3 {
        let mut rt = runtime(state(), (1180.0, 800.0));
        hover(&mut rt, "bot-avatar-beta");
        rest_on_avatar(&mut rt);
        let Some(Action::ReadBotIntro(read)) = last_act(&rt).cloned() else {
            panic!("expected a profile read");
        };
        rt.upd(|s| {
            match change {
                0 => s.bots[1]["last_message_preview"] = json!("新消息"),
                1 => s.backend_session = Some(5),
                _ => s.bots.truncate(1),
            }
            assert!(!super::bot_intro::apply(
                s,
                read,
                Ok(json!({"intro":"过期简介"}))
            ));
        });
        assert!(!rt.shows("过期简介"));
    }
}

fn intro_read(rt: &Runtime<State>) -> super::bot_intro::Read {
    match last_act(rt) {
        Some(Action::ReadBotIntro(read)) => read.clone(),
        _ => panic!("expected a profile read"),
    }
}

#[test]
fn an_open_intro_card_stays_while_reads_fail_or_the_bot_goes_on() {
    for reply in [
        Err("offline".to_owned()),
        Ok(json!({"intro":"", "recent":[]})),
    ] {
        let mut s = state();
        s.bots[1]["last_message_preview"] = json!("报价单已发");
        let mut rt = runtime(s, (1180.0, 800.0));
        hover(&mut rt, "bot-avatar-beta");
        rest_on_avatar(&mut rt);
        assert!(rt.has("bot-intro-peek") && rt.has("reading"));

        // A line that arrives during the read neither hides the card nor asks twice.
        let read = intro_read(&rt);
        rt.upd(|s| {
            s.actions.clear();
            s.bots[1]["last_message_preview"] = json!("报价单已改");
            assert!(!super::bot_intro::poll(s));
        });
        assert!(rt.has("bot-intro-peek") && rt.has("reading"));
        rt.upd(|s| {
            assert!(!super::bot_intro::apply(
                s,
                read,
                Ok(json!({"intro":"过期简介"}))
            ));
            assert!(super::bot_intro::poll(s));
        });
        assert!(rt.has("reading") && !rt.shows("过期简介"));

        // With nothing to introduce, the card says what the Bot last did.
        let read = intro_read(&rt);
        rt.upd(|s| assert!(super::bot_intro::apply(s, read, reply)));
        settle_rt(&mut rt);
        assert!(rt.has("bot-intro-text") && rt.no("reading") && rt.no("bot-intro-recent"));
        let line = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("bot-intro-text"));
        assert_eq!(line.unwrap().text.as_deref(), Some("报价单已改"));
        rt.pointer_move(1100.0, 700.0);
        rest_on_avatar(&mut rt);
        assert!(rt.no("bot-intro-peek"));
    }
}

#[test]
fn a_failed_refresh_keeps_the_known_intro() {
    let mut s = state();
    s.bots[1]["last_message_at"] = json!("2026-11-06T12:00:00Z");
    super::bot_intro::preload(&mut s, "beta", "整理多语言术语。");
    let mut rt = runtime(s, (1180.0, 800.0));
    hover(&mut rt, "bot-avatar-beta");
    rest_on_avatar(&mut rt);
    rt.upd(|s| {
        s.bots[1]["last_message_at"] = json!("2026-11-06T12:04:00Z");
        assert!(super::bot_intro::poll(s));
    });
    let read = intro_read(&rt);
    rt.upd(|s| {
        assert!(super::bot_intro::apply(s, read, Err("offline".into())));
        assert!(
            !super::bot_intro::poll(s),
            "a failure is not retried at once"
        );
    });
    settle_rt(&mut rt);
    assert!(rt.has("bot-intro-peek") && rt.shows("整理多语言术语。"));
}

#[test]
fn a_working_bot_shows_its_intro_though_its_preview_moved_on() {
    let mut s = state();
    s.bots[1]["working"] = json!(true);
    let mut rt = runtime(s, (1180.0, 800.0));
    hover(&mut rt, "bot-avatar-beta");
    rest_on_avatar(&mut rt);
    let read = intro_read(&rt);
    rt.upd(|s| {
        s.bots[1]["last_message_preview"] = json!("正在翻译第三章");
        assert!(super::bot_intro::apply(
            s,
            read,
            Ok(json!({"intro":"翻译游戏文案。"}))
        ));
        assert!(!super::bot_intro::poll(s));
    });
    settle_rt(&mut rt);
    assert!(rt.has("bot-intro-peek") && rt.shows("翻译游戏文案。"));
    // Once done, it is read again.
    rt.upd(|s| {
        s.bots[1]["working"] = json!(false);
        assert!(super::bot_intro::poll(s));
    });
}

#[test]
fn pressing_or_carrying_a_bot_puts_its_intro_away() {
    for (open, carried) in [(false, false), (true, false), (true, true)] {
        let mut s = state();
        s.hooks = std::sync::Arc::new(SafeArea([62.0, 24.0]));
        s.groups = vec![json!({"id":"work","name":"工作"})];
        super::bot_intro::preload(&mut s, "beta", "整理多语言术语。");
        let mut rt = runtime(s, (1180.0, 800.0));
        hover(&mut rt, "bot-avatar-beta");
        if open {
            rest_on_avatar(&mut rt);
        }
        assert_eq!(rt.has("bot-intro-peek"), open);
        let (x, y) = rt.find("bot-avatar-beta").unwrap();
        rt.pointer_down(x, y);
        if carried {
            rt.pointer_move(x + 4.0, y + 12.0);
            rt.pointer_move(x + 30.0, y + 20.0);
            rt.frame(0.0);
            // Its chip is placed in the workbench, which starts inside the system bars.
            let (at, ..) = rt.state.bot_carried.as_ref().unwrap();
            assert_eq!(
                at.map(f32::round),
                [x + 30.0 - 62.0, y + 20.0 - 24.0].map(f32::round)
            );
        } else {
            rt.frame(1.0 / 60.0);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.selected.as_deref(), Some("beta"));
        }
        rest_on_avatar(&mut rt);
        assert!(rt.no("bot-intro-peek"), "open={open} carried={carried}");
        if carried {
            rt.pointer_up(x + 30.0, y + 20.0);
        }
    }
}

#[test]
fn a_single_shared_thread_shows_members_the_process_without_bot_settings() {
    // A computer has the whole panel, whose key closes it again. A phone has the drawer.
    for (size, close) in [
        ((1120.0, 780.0), "chat-side-toggle"),
        ((390.0, 844.0), "chat-side-close"),
    ] {
        let mut s = state();
        s.developer = false;
        s.bots[0]["team"] = json!({"role":"member","private":false});
        s.messages = vec![
            json!({"id":"reply-old","role":"assistant","task_id":"old","text":"Done.",
            "activity":{"elapsed_secs":4,"finished":true},
            "run_steps":[{"kind":"command","text":"cargo test --all","status":"done"}]}),
            json!({"id":"reply-now","role":"assistant","task_id":"now","streaming":true,
            "activity":{"started_ms":1000},
            "run_steps":[{"kind":"read","text":"src/main.rs","status":"running"}]}),
        ];
        s.thinking = vec![("now".into(), "alpha".into(), String::new())];
        let mut rt = runtime(s, size);
        rt.hidden(&["plan-now", "plan-done-old"]);
        rt.tap_key("chat-side-toggle");
        rt.hidden(&[
            "thread-main",
            "thread-private",
            "thread-menu-new",
            "bot-side-home",
        ]);
        for key in ["plan-now", "plan-done-old"] {
            assert!(has_key_in(&rt, key, "chat-side/"));
        }
        assert!(rt.find("plan-now").unwrap().1 < rt.find("plan-done-old").unwrap().1);
        rt.tap_key("plan-done-old");
        assert!(has_key_in(&rt, "run-steps-old-0", "chat-side/"));
        assert!(!rt.shows("cargo test --all"));
        rt.tap_key(close);
        rt.hidden(&["run-steps-old-0", "plan-now", "plan-done-old"]);
        assert!(rt.shows("Done.") && rt.has("thinking-now"));
    }
}

#[test]
fn live_and_completed_thoughts_expand_only_in_the_sidebar() {
    let mut s = state();
    s.developer = false;
    s.task_clock_ms = 12_000;
    s.thinking = vec![("task-think".into(), "alpha".into(), String::new())];
    s.messages = vec![json!({
        "id": "reply-think",
        "role": "assistant",
        "task_id": "task-think",
        "streaming": true,
        "text": "",
        "thinking": "First inspect auth middleware\nSecond verify token expiry window",
        "activity": {"started_ms": 2_000}
    })];
    let mut rt = runtime(s, (1180.0, 800.0));
    assert!(has_key_in(&rt, "message-working", "thinking-task-think/"));
    rt.hidden(&[
        "working-thinking-preview-task-think",
        "thinking-toggle-task-think",
        "message-bubble",
    ]);
    assert!(!rt.shows("Second verify token expiry window"));
    rt.tap_key("chat-side-toggle");
    assert!(has_key_in(
        &rt,
        "thinking-toggle-task-think",
        "chat-side-body/"
    ));
    assert!(!rt.shows("Second verify token expiry window"));
    rt.tap_key("thinking-toggle-task-think");
    assert!(has_key_in(
        &rt,
        "thinking-card-task-think",
        "chat-side-body/"
    ));
    assert!(rt.shows("Second verify token expiry window"));
    rt.clicks(&["thinking-toggle-task-think", "chat-side-toggle"]);

    // After completion, only the reply is visible until the sidebar is opened.
    rt.upd(|s| {
        s.thinking.clear();
        s.messages = vec![json!({
            "id": "reply-think",
            "role": "assistant",
            "task_id": "task-think",
            "streaming": false,
            "text": "Token validation is fixed.",
            "thinking": "First inspect auth middleware\nSecond verify token expiry window",
            "activity": {"elapsed_secs": 10, "finished": true}
        })];
    });
    settle_rt(&mut rt);
    assert!(rt.shows("Token validation is fixed."));
    rt.hidden(&[
        "thinking-task-think",
        "thinking-toggle-task-think",
        "plan-done-task-think",
    ]);
    assert!(!rt.shows("First inspect auth middleware"));
    rt.tap_key("chat-side-toggle");
    assert!(has_key_in(
        &rt,
        "thinking-toggle-task-think",
        "chat-side-body/"
    ));
    assert!(rt.no("thinking-card-task-think"));
    assert!(!rt.shows("First inspect auth middleware"));

    rt.tap_key("thinking-toggle-task-think");
    assert!(has_key_in(
        &rt,
        "thinking-card-task-think",
        "chat-side-body/"
    ));
    assert!(!has_key_in(
        &rt,
        "thinking-card-task-think",
        "message-bubble/"
    ));
    assert!(rt.shows("First inspect auth middleware"));
    assert!(rt.shows("Second verify token expiry window"));

    rt.tap_key("thinking-toggle-task-think");
    assert!(rt.no("thinking-card-task-think"));
}

#[test]
fn primary_computer_filters_container_names_and_scopes_aliases_by_team() {
    let mut s = state();
    let path = "/computers";
    for name in ["abc123def456", &"ABCDef09".repeat(8)] {
        s.panel_cache.insert(
            path.into(),
            json!({"computers":[{"name":name},{"id":"pc","name":"Studio-PC","online":true}]}),
        );
        assert_eq!(primary_computer(&s, path), tr("主服务器"));
        assert_eq!(s.work_computers(path).next().unwrap().1, "Studio-PC");
    }
    s.boot = json!({"team":{"company":"a","server_host_id":"first","server_name":"Office NAS"}});
    assert_eq!(primary_computer(&s, path), "Office NAS");
    s.panel_cache.insert(
        panels::OWNED_TEAMS.into(),
        json!({"teams":[
            {"id":"b","host":{"name":"Branch"}},
            {"id":"a","host":{"id":"first","name":"  Shared NAS  "}}
        ]}),
    );
    assert_eq!(primary_computer(&s, path), "Shared NAS");
    s.boot["team"] = json!({"company":"a","server_host_id":"second","server_name":"New NAS"});
    assert_eq!(primary_computer(&s, path), "New NAS");
    s.boot["team"] = json!({"company":"b"});
    assert_eq!(primary_computer(&s, path), "Branch");
    s.boot["team"] = json!({"company":"c"});
    assert_eq!(primary_computer(&s, path), tr("主服务器"));
    s.boot = Value::Null;
    for name in ["Mac Studio", "DESKTOP-123", "abcdef01234g", "abcdef0123456"] {
        s.panel_cache
            .insert(path.into(), json!({"computers":[{"name":name}]}));
        assert_eq!(primary_computer(&s, path), name);
    }
    assert_eq!(primary_computer(&s, "/unknown"), tr("当前工作台"));
}

#[test]
fn provider_picker_hides_container_ids_in_the_trigger_and_menu() {
    for width in [390., 1180.] {
        let mut s = provider_state();
        s.ed("settings-mobile-reading", "on");
        s.put("/computers", json!({"computers":[{"name":"abcdef123456"},{"id":"desktop","name":"Mac Studio","work_online":true}]}));
        let mut rt = runtime(s, (width, 800.0));
        assert_texts(&rt, &[&tr("主服务器")]);
        rt.upd(|s| {
            s.panel_cache.get_mut("/computers").unwrap()["computers"][0]["name"] =
                json!("Office NAS")
        });
        rt.tap_key("providers-computer-trigger");
        assert_texts(&rt, &["Office NAS", "Mac Studio"]);
        assert!(
            !all_texts(&rt)
                .iter()
                .any(|line| line.contains("abcdef123456"))
        );
    }
}
