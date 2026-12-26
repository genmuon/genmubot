use super::*;

#[test]
fn a_machine_subscription_cannot_override_a_bot_block_or_a_failed_login() {
    let mut row = json!({"id":"codex","machine_cli":true,"name":"Test","installed":true,
        "enabled":true,"signed_in":true,"models":[model(Some("one"))]});
    for (key, value) in [
        ("bots_unavailable", json!("blocked")),
        ("login_unconfirmed", json!(true)),
    ] {
        row[key] = value;
        assert!(!crate::model::machine_cli_ready(&row), "{key}");
        assert!(machine_groups(&json!({}), std::slice::from_ref(&row), &[]).is_empty());
        row[key] = Value::Null;
    }
}

#[test]
fn a_machine_requires_explicit_antigravity_support_and_a_ready_cli() {
    for id in ["claude", "codex", "antigravity", "opencode", "cursor"] {
        for offered in [None, Some(false), Some(true)] {
            for ready in [false, true] {
                let mut row = json!({"id":id,"name":"Fixture","installed":true,"enabled":true,"signed_in":ready,"models":[model(Some("one"))]});
                if let Some(flag) = offered {
                    row["machine_cli"] = flag.into();
                }
                let visible = machine_groups(&json!({}), &[row], &[]);
                let supported = matches!(id, "codex" | "claude" | "antigravity")
                    && offered.unwrap_or(matches!(id, "codex" | "claude"));
                assert_eq!(
                    !visible.is_empty(),
                    ready && supported,
                    "{id} {offered:?} {ready}"
                );
            }
        }
    }
}

fn model(id: Option<&str>) -> Value {
    json!({"id":id,"name":id.unwrap_or("CLI default"),"description":"A model","efforts":["low","high"],"speeds":[{"id":"fast","name":"Fast"}]})
}
fn cli(id: &str) -> Value {
    json!({"id":id,"name":id,"installed":true,"enabled":true,"signed_in":true,"models":[model(None),model(Some("a")),model(Some("b"))],"hidden":[],"preferred":null})
}
fn bot() -> Value {
    json!({"provider":"codex","vendor":null,"model":null,"effort":"high","speed":"fast","can_change_provider":true})
}
fn vendor(id: &str, engine: &str) -> Value {
    json!({"id":id,"name":id,"engine":engine,"models":[model(Some("one")),model(Some("two")),model(Some("three"))],"hidden":[],"preferred":null})
}
fn ids(group: &Value) -> Vec<Value> {
    group["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].clone())
        .collect()
}

#[test]
fn a_failed_cli_login_keeps_the_current_choice_but_only_its_api_vendor_can_be_picked() {
    let mut failed = cli("codex");
    failed["signed_in"] = Value::Null;
    failed["login_unconfirmed"] = true.into();
    let rows = groups(&bot(), &[failed.clone()], &[vendor("other", "codex")]);
    assert_eq!(rows[0]["unavailable"], "登录未完成");
    assert!(pick(&bot(), &rows[0], &rows[0]["rows"][0]).is_err());
    assert!(pick(&bot(), &rows[1], &rows[1]["rows"][0]).is_ok());
    assert!(groups(&json!({"provider":"claude"}), &[failed], &[]).is_empty());
}

#[test]
fn cli_availability_matches_installed_enabled_and_explicit_sign_in_false() {
    let mut current = cli("codex");
    current["installed"] = false.into();
    current["enabled"] = false.into();
    current["signed_in"] = false.into();
    let mut unknown = cli("claude");
    unknown["signed_in"] = Value::Null;
    let mut disabled = cli("cursor");
    disabled["enabled"] = false.into();
    let mut missing = cli("antigravity");
    missing["installed"] = false.into();
    let mut signed_out = cli("opencode");
    signed_out["signed_in"] = false.into();
    let groups = groups(
        &bot(),
        &[current, unknown, disabled, missing, signed_out],
        &[],
    );
    assert_eq!(
        groups
            .iter()
            .map(|group| group["key"].clone())
            .collect::<Vec<_>>(),
        vec![json!("codex"), json!("claude")]
    );
    assert_eq!(groups[0]["unavailable"], "未安装");
    assert_eq!(super::current(&bot(), &groups)["unavailable"], true);
    assert!(pick(&bot(), &groups[0], &groups[0]["rows"][0]).is_err());
    assert!(groups[1]["unavailable"].is_null());
}

#[test]
fn a_cli_with_every_model_hidden_leaves_the_menu_even_when_the_bot_runs_on_it() {
    let mut hidden = cli("claude");
    hidden["hidden"] = json!(["a", "b"]);
    let mut unlisted = cli("cursor");
    unlisted["models"] = json!([model(None)]);
    let keys = |bot: &Value| {
        groups(bot, &[cli("codex"), hidden.clone(), unlisted.clone()], &[])
            .iter()
            .map(|group| group["key"].clone())
            .collect::<Vec<_>>()
    };
    // A CLI that lists no models of its own still offers its default.
    assert_eq!(keys(&bot()), vec![json!("codex"), json!("cursor")]);
    let mut on_hidden = bot();
    on_hidden["provider"] = "claude".into();
    assert_eq!(keys(&on_hidden), vec![json!("codex"), json!("cursor")]);
    let mut gone = vendor("acme", "codex");
    gone["hidden"] = json!(["one", "two", "three"]);
    let mut on_vendor = bot();
    on_vendor["vendor"] = "acme".into();
    assert!(
        groups(&on_vendor, &[cli("codex")], &[gone])
            .iter()
            .all(|group| group["key"] != "acme")
    );
}

#[test]
fn preferred_cli_model_becomes_null_default_with_its_capabilities() {
    let mut cli = cli("codex");
    cli["preferred"] = "b".into();
    cli["models"][2]["name"] = "Preferred B".into();
    cli["hidden"] = json!(["a"]);
    let groups = groups(&bot(), &[cli], &[]);
    let group = &groups[0];
    assert_eq!(ids(group), vec![Value::Null]);
    assert_eq!(group["rows"][0]["name"], "Preferred B");
    assert_eq!(group["rows"][0]["efforts"], json!(["low", "high"]));
    assert_eq!(
        current(&bot(), &groups)["speeds"],
        json!([{"id":"fast","name":"Fast"}])
    );
}

#[test]
fn hidden_current_stays_visible_without_duplicating_the_preference() {
    let mut cli = cli("codex");
    cli["preferred"] = "b".into();
    cli["hidden"] = json!(["a", "b"]);
    cli["models"].as_array_mut().unwrap().push(model(Some("c")));
    let mut mine = bot();
    mine["model"] = "a".into();
    assert_eq!(
        ids(&groups(&mine, &[cli.clone()], &[])[0]),
        vec![Value::Null, json!("a"), json!("c")]
    );
    mine["model"] = "b".into();
    assert_eq!(
        ids(&groups(&mine, &[cli], &[])[0]),
        vec![Value::Null, json!("c")]
    );
}

#[test]
fn hidden_current_exception_does_not_apply_to_a_different_source() {
    let mut cli = cli("codex");
    cli["hidden"] = json!(["a"]);
    let mut mine = bot();
    mine["model"] = "a".into();
    mine["vendor"] = "custom".into();
    assert_eq!(
        ids(&groups(&mine, &[cli], &[])[0]),
        vec![Value::Null, json!("b")]
    );
}

#[test]
fn absent_or_stale_preferred_uses_cli_default_then_safe_fallback() {
    let mut cli = cli("codex");
    cli["preferred"] = "gone".into();
    let result = groups(&bot(), &[cli.clone()], &[]);
    assert_eq!(result[0]["rows"][0]["name"], t("默认", &[]));
    assert_eq!(result[0]["rows"][0]["description"], "A model");
    cli["models"] = json!([]);
    assert_eq!(groups(&bot(), &[cli], &[])[0]["rows"], json!([fallback()]));
}

#[test]
fn vendors_replace_sign_in_and_direct_api_engines_do_not_require_installed_cli() {
    let mut cli = cli("codex");
    cli["signed_in"] = false.into();
    let mut hidden = vendor("hidden", "codex");
    hidden["hidden"] = json!(["one", "two", "three"]);
    let result = groups(
        &bot(),
        &[cli],
        &[
            vendor("first", "codex"),
            hidden,
            vendor("missing-cli", "claude"),
            // `opencode-console` remains CLI-gated for setup/catalogue; server `api-bridge` is a
            // runtime fallback only if the `opencode` binary disappears post-setup.
            vendor("opencode-console", "opencode"),
            vendor("second", "codex"),
        ],
    );
    assert_eq!(
        result
            .iter()
            .map(|group| group["key"].clone())
            .collect::<Vec<_>>(),
        vec![
            json!("codex"),
            json!("first"),
            json!("missing-cli"),
            json!("second")
        ]
    );
}

#[test]
fn cli_subscriptions_still_require_installed_and_enabled() {
    let mut uninstalled_claude = cli("claude");
    uninstalled_claude["installed"] = false.into();
    let mut uninstalled_codex = cli("codex");
    uninstalled_codex["installed"] = false.into();
    let mut uninstalled_agy = cli("antigravity");
    uninstalled_agy["installed"] = false.into();
    let mut disabled_cursor = cli("cursor");
    disabled_cursor["enabled"] = false.into();
    let mut uninstalled_opencode = cli("opencode");
    uninstalled_opencode["installed"] = false.into();

    // Bot is on a vendor, so no CLI subscription gets the current-source fallback.
    let mut api_bot = bot();
    api_bot["provider"] = "claude".into();
    api_bot["vendor"] = "deepseek".into();
    api_bot["model"] = "one".into();

    let providers = [
        uninstalled_claude.clone(),
        uninstalled_codex,
        uninstalled_agy,
        disabled_cursor,
        uninstalled_opencode,
    ];
    let vendors = [vendor("deepseek", "claude"), vendor("openai", "codex")];

    let all = groups(&api_bot, &providers, &vendors);
    assert_eq!(
        all.iter()
            .map(|group| group["key"].clone())
            .collect::<Vec<_>>(),
        vec![json!("deepseek"), json!("openai")]
    );
    assert!(all.iter().all(|group| group["vendor"].is_string()));

    let machine = machine_groups(&api_bot, &providers, &vendors);
    assert_eq!(
        machine
            .iter()
            .map(|group| group["key"].clone())
            .collect::<Vec<_>>(),
        vec![json!("deepseek"), json!("openai")]
    );
    assert!(machine.iter().all(|group| group["vendor"].is_string()));

    // When a host explicitly disables an engine (`enabled: false`), its vendors are also withheld.
    let mut disabled_codex = cli("codex");
    disabled_codex["enabled"] = false.into();
    let disabled_all = groups(&api_bot, &[uninstalled_claude, disabled_codex], &vendors);
    assert_eq!(
        disabled_all
            .iter()
            .map(|group| group["key"].clone())
            .collect::<Vec<_>>(),
        vec![json!("deepseek")]
    );
}

#[test]
fn current_vendor_survives_missing_engine_and_hidden_current_model() {
    let mut mine = bot();
    mine["vendor"] = "current-vendor".into();
    mine["model"] = "two".into();
    let mut current = vendor("current-vendor", "codex");
    current["hidden"] = json!(["one", "two"]);
    let result = groups(&mine, &[], &[current]);
    assert_eq!(result.len(), 1);
    assert_eq!(ids(&result[0]), vec![json!("two"), json!("three")]);
}

#[test]
fn vendor_preferred_leads_without_inventing_a_null_default_and_other_order_is_stable() {
    let mut vendor = vendor("custom", "codex");
    vendor["preferred"] = "two".into();
    let result = groups(&bot(), &[cli("codex")], &[vendor.clone()]);
    assert_eq!(
        ids(&result[1]),
        vec![json!("two"), json!("one"), json!("three")]
    );
    vendor["hidden"] = json!(["two"]);
    assert_eq!(
        ids(&groups(&bot(), &[cli("codex")], &[vendor])[1]),
        vec![json!("one"), json!("three")]
    );
}

#[test]
fn company_picker_offers_open_code_console_with_its_own_engine() {
    let groups = company_groups(&[
        vendor("opencode-console", "opencode"),
        vendor("custom", "opencode"),
    ]);
    assert_eq!(groups.len(), 1);
    assert_eq!(
        pick(&bot(), &groups[0], &groups[0]["rows"][0]).unwrap(),
        json!({"provider":"opencode","model":"one","vendor":"opencode-console","effort":null,"speed":"fast"})
    );
}

#[test]
fn google_is_offered_through_open_code_once_open_code_runs() {
    let google = vendor("google", "opencode");
    assert_eq!(
        groups(&bot(), &[cli("codex")], std::slice::from_ref(&google)).len(),
        1
    );
    let result = groups(&bot(), &[cli("opencode")], &[google]);
    assert_eq!(result[1]["provider"], "opencode");
    assert_eq!(result[1]["vendor"], "google");
}

#[test]
fn unknown_model_is_unavailable_only_after_its_source_list_exists() {
    let mut mine = bot();
    mine["model"] = "gone-model".into();
    assert_eq!(
        current(&mine, &[]),
        json!({"id":"gone-model","name":"gone-model","description":"","efforts":[],"speeds":[],"unavailable":false})
    );
    let result = groups(&mine, &[cli("codex")], &[]);
    assert_eq!(current(&mine, &result)["unavailable"], true);
    mine["model"] = "a".into();
    assert_eq!(current(&mine, &result)["unavailable"], false);
}

#[test]
fn pick_only_returns_model_fields_and_resolves_capabilities_from_the_group() {
    let mine = bot();
    let group = groups(&mine, &[cli("codex")], &[]).remove(0);
    let mut selected = group["rows"][1].clone();
    selected["api_key"] = "sensitive".into();
    assert_eq!(
        pick(&mine, &group, &selected).unwrap(),
        json!({"provider":"codex","model":"a","vendor":null,"effort":null,"speed":"fast"})
    );
    let mut group = group;
    group["rows"][1]["efforts"] = json!([]);
    group["rows"][1]["speeds"] = json!([]);
    assert_eq!(
        pick(&mine, &group, &selected).unwrap(),
        json!({"provider":"codex","model":"a","vendor":null,"effort":null,"speed":null})
    );
}

#[test]
fn model_choices_keep_the_target_provider_for_engine_and_vendor_changes() {
    let mine = bot();
    let result = groups(
        &mine,
        &[cli("codex"), cli("claude")],
        &[vendor("custom", "codex")],
    );
    assert_eq!(
        pick(&mine, &result[1], &result[1]["rows"][1]).unwrap(),
        json!({"provider":"claude","model":"a","vendor":null,"effort":null,"speed":"fast"})
    );
    assert_eq!(
        pick(&mine, &result[2], &result[2]["rows"][0]).unwrap(),
        json!({"provider":"codex","model":"one","vendor":"custom","effort":null,"speed":"fast"})
    );
}

#[test]
fn busy_bot_can_change_model_inside_its_source_but_cannot_switch_engine_or_vendor() {
    let mut mine = bot();
    mine["can_change_provider"] = false.into();
    let result = groups(
        &mine,
        &[cli("codex"), cli("claude")],
        &[vendor("custom", "codex")],
    );
    assert!(pick(&mine, &result[0], &result[0]["rows"][1]).is_ok());
    assert!(pick(&mine, &result[1], &result[1]["rows"][1]).is_err());
    assert!(pick(&mine, &result[2], &result[2]["rows"][0]).is_err());
}

#[test]
fn invalid_source_and_row_injection_cannot_become_a_patch() {
    let mine = bot();
    let mut group = groups(&mine, &[cli("codex")], &[]).remove(0);
    assert!(pick(&mine, &group, &model(Some("not-listed"))).is_err());
    assert!(pick(&mine, &group, &json!({"id":7})).is_err());
    group["provider"] = "unknown".into();
    assert!(pick(&mine, &group, &model(None)).is_err());
    group["provider"] = "cursor".into();
    group["vendor"] = "custom".into();
    assert!(pick(&mine, &group, &model(None)).is_err());
    group["provider"] = "codex".into();
    assert!(pick(&mine, &group, &model(None)).is_err());
}

#[test]
fn effort_and_speed_updates_are_separate_capability_checked_bot_fields() {
    let mine = bot();
    let result = groups(&mine, &[cli("codex")], &[]);
    assert_eq!(
        effort(&mine, &result, Some("low")).unwrap(),
        json!({"effort":"low"})
    );
    assert_eq!(
        effort(&mine, &result, None).unwrap(),
        json!({"effort":null})
    );
    assert!(effort(&mine, &result, Some("ultra")).is_err());
    assert_eq!(
        speed(&mine, &result, Some("fast")).unwrap(),
        json!({"speed":"fast"})
    );
    assert_eq!(speed(&mine, &result, None).unwrap(), json!({"speed":null}));
    assert!(speed(&mine, &result, Some("ultrafast")).is_err());
}

#[test]
fn strict_allowlist_omits_vendor_secrets_endpoints_provider_paths_and_unknown_capability_fields() {
    let mut cli = cli("codex");
    cli["binary"] = "/Users/owner/private/model-cli".into();
    cli["account"] = "private@example.invalid".into();
    cli["models"][0]["stored_path"] = "/private/saved".into();
    cli["models"][0]["speeds"][0]["token"] = "secret-speed-token".into();
    let mut vendor = vendor("custom", "codex");
    vendor["api_key"] = "secret-api-key".into();
    vendor["base_url"] = "https://private-endpoint.invalid".into();
    vendor["error"] = "secret-error".into();
    let projection = groups(&bot(), &[cli], &[vendor]);
    let serialized = serde_json::to_string(&projection).unwrap();
    for private in [
        "/Users/",
        "/private/",
        "private@example",
        "secret-api-key",
        "private-endpoint",
        "secret-error",
        "secret-speed-token",
        "api_key",
        "base_url",
        "stored_path",
    ] {
        assert!(!serialized.contains(private), "leaked {private}");
    }
    assert_eq!(projection[0].as_object().unwrap().len(), 5);
    assert_eq!(projection[0]["rows"][0].as_object().unwrap().len(), 5);
    assert_eq!(
        projection[0]["rows"][0]["speeds"][0]
            .as_object()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn model_ids_and_display_labels_are_opaque_and_follow_the_server_choice_syntax() {
    let mut cli = cli("codex");
    cli["models"] = json!([model(Some("/Users/owner/model")),model(Some("C:/private/model")),model(Some("openrouter/claude-sonnet")),model(Some("-flag")),model(Some("spaces are invalid")),{"id":false,"name":"bad"}]);
    cli["models"][0]["name"] = "C:\\authorized\\display-name".into();
    cli["models"][0]["description"] = "An authorized model /catalog/provider/model".into();
    let result = groups(
        &bot(),
        &[cli],
        &[
            vendor("../secret", "codex"),
            vendor("/private/vendor", "codex"),
        ],
    );
    assert_eq!(
        ids(&result[0]),
        vec![
            Value::Null,
            json!("/Users/owner/model"),
            json!("C:/private/model"),
            json!("openrouter/claude-sonnet")
        ]
    );
    assert_eq!(result[0]["rows"][1]["name"], "C:\\authorized\\display-name");
    assert_eq!(
        result[0]["rows"][1]["description"],
        "An authorized model /catalog/provider/model"
    );
    assert_eq!(
        pick(&bot(), &result[0], &result[0]["rows"][1]).unwrap()["model"],
        "/Users/owner/model"
    );
    assert!(result.iter().all(|group| group["key"] != "/private/vendor"));
}

#[test]
fn antigravity_legacy_grouped_preferred_and_saved_model_resolve_without_unavailable() {
    let mut agy = json!({
        "id": "antigravity",
        "name": "Antigravity",
        "installed": true,
        "enabled": true,
        "signed_in": true,
        "hidden": [],
        "preferred": "gemini-4-neon-high",
        "models": [
            {"id": null, "name": "默认", "description": "", "efforts": [], "speeds": []},
            {"id": "gemini-4-neon", "name": "Gemini 4 Neon", "description": "", "efforts": ["low", "high"], "speeds": []},
            {"id": "gemini-3.8-flash", "name": "Gemini 3.8 Flash", "description": "", "efforts": ["low", "high"], "speeds": []}
        ]
    });
    let default_bot = json!({
        "provider": "antigravity",
        "vendor": null,
        "model": null,
        "effort": null,
        "speed": null,
        "can_change_provider": true
    });
    let projected = groups(&default_bot, &[agy.clone()], &[]);
    let lead = &projected[0]["rows"][0];
    assert_eq!(lead["id"], Value::Null);
    assert_eq!(lead["name"], "Gemini 4 Neon");
    assert_eq!(lead["efforts"], json!(["low", "high"]));
    assert_eq!(lead["default_effort"], "high");
    let lead_current = current(&default_bot, &projected);
    assert_eq!(lead_current["unavailable"], false);
    assert_eq!(lead_current["name"], "Gemini 4 Neon");
    assert_eq!(lead_current["efforts"], json!(["low", "high"]));
    assert_eq!(lead_current["default_effort"], "high");

    // A Bot/Thread with saved legacy `<base>-<effort>` model stays available even if base is hidden.
    agy["hidden"] = json!(["gemini-4-neon"]);
    let mut legacy_bot = default_bot.clone();
    legacy_bot["model"] = "gemini-4-neon-high".into();
    let projected_legacy = groups(&legacy_bot, &[agy.clone()], &[]);
    let legacy_current = current(&legacy_bot, &projected_legacy);
    assert_eq!(legacy_current["unavailable"], false);
    assert_eq!(legacy_current["id"], Value::Null);
    assert_eq!(resolved_id(&legacy_current), Some("gemini-4-neon"));
    assert_eq!(legacy_current["name"], "Gemini 4 Neon");
    assert_eq!(legacy_current["efforts"], json!(["low", "high"]));
    assert_eq!(legacy_current["default_effort"], "high");
    assert_eq!(
        effort(&legacy_bot, &projected_legacy, Some("low")).unwrap(),
        json!({"model": null, "effort": "low"})
    );
    assert_eq!(
        effort(&legacy_bot, &projected_legacy, None).unwrap(),
        json!({"model": null, "effort": null})
    );

    // Unsupported effort suffix or other provider still marks unavailable.
    let mut bad_effort = default_bot.clone();
    bad_effort["model"] = "gemini-4-neon-max".into();
    assert_eq!(current(&bad_effort, &projected)["unavailable"], true);

    let mut codex = cli("codex");
    codex["models"] = json!([
        {"id": null, "name": "默认", "description": "", "efforts": [], "speeds": []},
        {"id": "gemini-4-neon", "name": "Gemini 4 Neon", "description": "", "efforts": ["low", "high"], "speeds": []}
    ]);
    let mut codex_bot = bot();
    codex_bot["model"] = "gemini-4-neon-high".into();
    let codex_groups = groups(&codex_bot, &[codex], &[]);
    assert_eq!(current(&codex_bot, &codex_groups)["unavailable"], true);
}

mod direct_api_props {
    use super::*;
    use proptest::prelude::*;

    fn direct_vendor_id() -> impl Strategy<Value = String> {
        let presets = prop_oneof![
            Just("anthropic".to_owned()),
            Just("openai".to_owned()),
            Just("deepseek".to_owned()),
            Just("kimi".to_owned()),
            Just("qwen".to_owned()),
            Just("zai".to_owned()),
            Just("openrouter".to_owned()),
        ];
        let custom = proptest::collection::vec(
            prop_oneof![
                prop::char::range('a', 'z'),
                prop::char::range('0', '9'),
                Just('-'),
                Just('_'),
            ],
            1..16,
        )
        .prop_map(|chars| format!("custom-{}", chars.into_iter().collect::<String>()));
        prop_oneof![presets, custom]
    }

    fn direct_engine() -> impl Strategy<Value = &'static str> {
        prop_oneof![Just("claude"), Just("codex")]
    }

    proptest! {
        #[test]
        fn any_claude_or_codex_vendor_is_selectable_with_zero_clis_installed(
            id in direct_vendor_id(),
            engine in direct_engine(),
        ) {
            let entry = vendor(&id, engine);
            let mut api_bot = bot();
            api_bot["provider"] = engine.into();
            api_bot["vendor"] = Value::Null;
            api_bot["model"] = Value::Null;

            // Zero CLIs installed: `providers` is completely empty.
            let projected = groups(&api_bot, &[], std::slice::from_ref(&entry));
            prop_assert_eq!(projected.len(), 1);
            prop_assert_eq!(projected[0]["key"].as_str(), Some(id.as_str()));
            prop_assert_eq!(projected[0]["vendor"].as_str(), Some(id.as_str()));
            prop_assert_eq!(projected[0]["provider"].as_str(), Some(engine));
            prop_assert!(projected.iter().all(|g| g["vendor"].is_string()));

            let node_projected = node_api_groups(&api_bot, &[], std::slice::from_ref(&entry));
            prop_assert_eq!(node_projected.len(), 1);
            prop_assert_eq!(node_projected[0]["key"].as_str(), Some(id.as_str()));
            prop_assert_eq!(node_projected[0]["vendor"].as_str(), Some(id.as_str()));
            prop_assert_eq!(node_projected[0]["provider"].as_str(), Some(engine));

            // Picking a model from the zero-CLI vendor succeeds.
            let chosen = pick(&api_bot, &projected[0], &projected[0]["rows"][0]);
            prop_assert!(chosen.is_ok());

            // Meanwhile, uninstalled CLI subscription rows remain absent (except if bot is on them).
            let mut unrelated_bot = bot();
            unrelated_bot["provider"] = engine.into();
            unrelated_bot["vendor"] = id.clone().into();
            let uninstalled_clis = [
                json!({"id":"claude","name":"Claude Code","installed":false,"enabled":true,"signed_in":true,"models":[model(None),model(Some("a"))],"hidden":[],"preferred":null}),
                json!({"id":"codex","name":"Codex","installed":false,"enabled":true,"signed_in":true,"models":[model(None),model(Some("a"))],"hidden":[],"preferred":null}),
                json!({"id":"antigravity","name":"Antigravity","installed":false,"enabled":true,"signed_in":true,"models":[model(None),model(Some("a"))],"hidden":[],"preferred":null}),
            ];
            let with_uninstalled = groups(&unrelated_bot, &uninstalled_clis, &[entry]);
            prop_assert_eq!(with_uninstalled.len(), 1);
            prop_assert_eq!(with_uninstalled[0]["vendor"].as_str(), Some(id.as_str()));
        }
    }
}

#[test]
fn google_and_vertex_on_builtin_gemini_are_selectable_with_zero_clis_installed() {
    let gemini_model = |id: &str, name: &str| {
        json!({
            "id": id,
            "name": name,
            "description": "Gemini model",
            "efforts": ["low", "medium", "high"],
            "speeds": []
        })
    };
    let google = json!({
        "id": "google",
        "name": "Google",
        "engine": "gemini",
        "models": [
            gemini_model("gemini-2.5-pro", "Gemini 2.5 Pro"),
            gemini_model("gemini-2.5-flash", "Gemini 2.5 Flash")
        ],
        "hidden": [],
        "preferred": "gemini-2.5-pro"
    });
    let vertex = json!({
        "id": "vertex",
        "name": "Google Vertex AI",
        "engine": "gemini",
        "models": [
            gemini_model("gemini-2.5-pro", "Gemini 2.5 Pro")
        ],
        "hidden": [],
        "preferred": null
    });
    let rogue = vendor("custom", "gemini");

    // Zero external CLIs installed (`providers` is completely empty).
    let mine = json!({
        "provider": "codex",
        "vendor": null,
        "model": null,
        "effort": "medium",
        "speed": null,
        "can_change_provider": true
    });
    for projected in [
        groups(&mine, &[], &[google.clone(), vertex.clone(), rogue.clone()]),
        node_api_groups(&mine, &[], &[google.clone(), vertex.clone(), rogue.clone()]),
        machine_groups(&mine, &[], &[google.clone(), vertex.clone(), rogue.clone()]),
        company_groups(&[google.clone(), vertex.clone(), rogue]),
    ] {
        let keys: Vec<_> = projected.iter().map(|g| g["key"].clone()).collect();
        assert_eq!(keys, vec![json!("google"), json!("vertex")]);
        assert_eq!(projected[0]["provider"], "gemini");
        assert_eq!(projected[0]["vendor"], "google");
        assert_eq!(
            projected[0]["rows"][0]["efforts"],
            json!(["low", "medium", "high"])
        );
        assert_eq!(projected[1]["provider"], "gemini");
        assert_eq!(projected[1]["vendor"], "vertex");
        assert_eq!(
            projected[1]["rows"][0]["efforts"],
            json!(["low", "medium", "high"])
        );
    }

    let projected = groups(&mine, &[], &[google, vertex]);
    let picked_google = pick(&mine, &projected[0], &projected[0]["rows"][0]).unwrap();
    assert_eq!(
        picked_google,
        json!({
            "provider": "gemini",
            "model": "gemini-2.5-pro",
            "vendor": "google",
            "effort": null,
            "speed": null
        })
    );
    let picked_vertex = pick(&mine, &projected[1], &projected[1]["rows"][0]).unwrap();
    assert_eq!(
        picked_vertex,
        json!({
            "provider": "gemini",
            "model": "gemini-2.5-pro",
            "vendor": "vertex",
            "effort": null,
            "speed": null
        })
    );

    let vertex_bot = json!({
        "provider": "gemini",
        "vendor": "vertex",
        "model": "gemini-2.5-pro",
        "effort": "medium",
        "speed": null,
        "can_change_provider": true
    });
    for level in ["low", "medium", "high"] {
        assert_eq!(
            effort(&vertex_bot, &projected, Some(level)).unwrap(),
            json!({"effort": level})
        );
    }
    assert!(effort(&vertex_bot, &projected, Some("max")).is_err());
}

#[test]
fn legacy_opencode_google_bot_and_prefixed_model_ids_normalize_cleanly() {
    let gemini_model = |id: &str, name: &str| {
        json!({
            "id": id,
            "name": name,
            "description": "Gemini model",
            "efforts": ["low", "medium", "high"],
            "speeds": []
        })
    };
    let google = json!({
        "id": "google",
        "name": "Google",
        "engine": "gemini",
        "models": [
            gemini_model("gemini-2.5-flash", "Gemini 2.5 Flash"),
            gemini_model("gemini-2.5-pro", "Gemini 2.5 Pro"),
            gemini_model("gemini-2.0-flash", "Gemini 2.0 Flash")
        ],
        "hidden": ["google/gemini-2.0-flash", "google/gemini-2.5-pro"],
        "preferred": "google/gemini-2.5-flash"
    });
    let legacy_bot = json!({
        "provider": "opencode",
        "vendor": "google",
        "model": "google/gemini-2.5-pro",
        "effort": "medium",
        "speed": null,
        "can_change_provider": false
    });

    // Legacy `google/` hidden hides `gemini-2.0-flash`, keeps the bot's own hidden `gemini-2.5-pro`,
    // and legacy `google/` preferred sorts `gemini-2.5-flash` first.
    let projected = groups(&legacy_bot, &[], std::slice::from_ref(&google));
    assert_eq!(projected.len(), 1);
    assert_eq!(
        ids(&projected[0]),
        vec![json!("gemini-2.5-flash"), json!("gemini-2.5-pro")]
    );
    assert!(same_source(&legacy_bot, &projected[0]));

    // `current()` matches `google/gemini-2.5-pro` without marking it unavailable and keeps efforts.
    let resolved = current(&legacy_bot, &projected);
    assert_eq!(resolved["unavailable"], false);
    assert_eq!(resolved["id"], "gemini-2.5-pro");
    assert_eq!(resolved["name"], "Gemini 2.5 Pro");
    assert_eq!(resolved["efforts"], json!(["low", "medium", "high"]));

    // Changing effort migrates the stale `google/` model ID, and picking within Google works
    // even while `can_change_provider` is false.
    assert_eq!(
        effort(&legacy_bot, &projected, Some("high")).unwrap(),
        json!({"model": "gemini-2.5-pro", "effort": "high"})
    );
    assert_eq!(
        pick(&legacy_bot, &projected[0], &projected[0]["rows"][0]).unwrap(),
        json!({
            "provider": "gemini",
            "model": "gemini-2.5-flash",
            "vendor": "google",
            "effort": null,
            "speed": null
        })
    );

    // All models hidden via legacy `google/` prefixes removes the vendor from unrelated bots.
    let mut all_hidden_google = google;
    all_hidden_google["hidden"] = json!([
        "google/gemini-2.5-flash",
        "google/gemini-2.5-pro",
        "google/gemini-2.0-flash"
    ]);
    assert!(groups(&bot(), &[], &[all_hidden_google]).is_empty());
}

#[test]
fn key_optional_local_vendors_are_selectable_without_api_key_or_external_cli() {
    let ollama = json!({
        "id": "ollama",
        "name": "Ollama",
        "engine": "codex",
        "key_optional": true,
        "has_key": false,
        "error": null,
        "models": [
            model(Some("llama3.2:latest")),
            model(Some("qwen2.5-coder:7b"))
        ],
        "hidden": [],
        "preferred": "qwen2.5-coder:7b"
    });
    let lmstudio_offline = json!({
        "id": "lmstudio",
        "name": "LM Studio",
        "engine": "codex",
        "key_optional": true,
        "has_key": false,
        "error": "连不上本地模型服务，请先启动 Ollama 或 LM Studio",
        "models": [model(Some("local-model"))],
        "hidden": [],
        "preferred": null
    });
    assert!(is_key_optional_vendor(&ollama));
    assert!(vendor_has_credentials(&ollama));
    assert!(is_key_optional_vendor(&json!({"id": "lmstudio"})));
    assert!(!is_key_optional_vendor(
        &json!({"id": "openai", "has_key": false})
    ));
    assert!(!vendor_has_credentials(
        &json!({"id": "openai", "has_key": false})
    ));

    // Zero external CLIs installed: healthy Ollama is selectable, offline LM Studio is skipped.
    let projected = groups(&bot(), &[], &[ollama.clone(), lmstudio_offline.clone()]);
    assert_eq!(projected.len(), 1);
    assert_eq!(projected[0]["key"], "ollama");
    assert_eq!(projected[0]["vendor"], "ollama");
    assert_eq!(projected[0]["provider"], "codex");
    assert_eq!(
        ids(&projected[0]),
        vec![json!("qwen2.5-coder:7b"), json!("llama3.2:latest")]
    );
    let patch = pick(&bot(), &projected[0], &projected[0]["rows"][0]).unwrap();
    assert_eq!(patch["provider"], "codex");
    assert_eq!(patch["vendor"], "ollama");
    assert_eq!(patch["model"], "qwen2.5-coder:7b");

    // If a bot is already actively using an offline local vendor, keep its source visible.
    let mut on_lmstudio = bot();
    on_lmstudio["vendor"] = "lmstudio".into();
    on_lmstudio["model"] = "local-model".into();
    let active_projected = groups(&on_lmstudio, &[], &[ollama, lmstudio_offline]);
    assert_eq!(active_projected.len(), 2);
    assert_eq!(active_projected[1]["key"], "lmstudio");
}

mod proptests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn builtin_gemini_google_and_vertex_never_need_external_clis(
            vendor_id in prop_oneof![Just("google"), Just("vertex")],
            model_id in "[a-z][a-z0-9._-]{1,24}",
            chosen_effort in prop_oneof![Just("low"), Just("medium"), Just("high")],
            other_vendor in "[a-z][a-z0-9_-]{1,12}".prop_filter(
                "not google or vertex",
                |id| id != "google" && id != "vertex"
            ),
        ) {
            let valid_vendor = json!({
                "id": vendor_id,
                "name": vendor_id,
                "engine": "gemini",
                "models": [{
                    "id": model_id,
                    "name": model_id,
                    "description": "",
                    "efforts": ["low", "medium", "high"],
                    "speeds": []
                }],
                "hidden": [],
                "preferred": null
            });
            let rejected_vendor = json!({
                "id": other_vendor,
                "name": other_vendor,
                "engine": "gemini",
                "models": [{
                    "id": "m1",
                    "name": "m1",
                    "description": "",
                    "efforts": ["low", "medium", "high"],
                    "speeds": []
                }],
                "hidden": [],
                "preferred": null
            });
            let mine = json!({
                "provider": "codex",
                "vendor": null,
                "model": null,
                "effort": chosen_effort,
                "speed": null,
                "can_change_provider": true
            });
            let projected = groups(&mine, &[], &[valid_vendor, rejected_vendor]);
            prop_assert_eq!(projected.len(), 1);
            prop_assert_eq!(projected[0]["key"].as_str(), Some(vendor_id));
            prop_assert_eq!(projected[0]["provider"].as_str(), Some("gemini"));
            prop_assert_eq!(projected[0]["vendor"].as_str(), Some(vendor_id));
            let patch = pick(&mine, &projected[0], &projected[0]["rows"][0]).unwrap();
            prop_assert_eq!(patch["provider"].as_str(), Some("gemini"));
            prop_assert_eq!(patch["vendor"].as_str(), Some(vendor_id));
            prop_assert_eq!(patch["model"].as_str(), Some(model_id.as_str()));
            prop_assert_eq!(patch["effort"].as_str(), None);
        }

        /// When every model of a non-current vendor is hidden, ALL four group
        /// projections (`groups`, `machine_groups`, `node_api_groups`, `company_groups`) omit
        /// that vendor; and every successful `pick()` returns the exact 5-key bot patch
        /// `{provider, model, vendor, effort, speed}`.
        #[test]
        fn all_hidden_vendor_is_omitted_everywhere_and_pick_always_returns_five_keys(
            engine in prop_oneof![Just("claude"), Just("codex")],
            vendor_id in "[a-z][a-z0-9_-]{2,10}",
            model_count in 1usize..=4usize,
            hide_all in any::<bool>(),
        ) {
            let model_ids: Vec<String> = (0..model_count).map(|i| format!("m-{i}")).collect();
            let models_json: Vec<Value> = model_ids.iter().map(|m| model(Some(m))).collect();
            let hidden = if hide_all { json!(model_ids) } else { json!([]) };
            let entry = json!({
                "id": vendor_id,
                "name": "Vendor",
                "engine": engine,
                "models": models_json,
                "hidden": hidden,
                "preferred": null
            });
            let mine = bot(); // provider="codex", vendor=null -> unrelated to `vendor_id`

            for projected in [
                groups(&mine, &[], std::slice::from_ref(&entry)),
                machine_groups(&mine, &[], std::slice::from_ref(&entry)),
                node_api_groups(&mine, &[], std::slice::from_ref(&entry)),
                company_groups(std::slice::from_ref(&entry)),
            ] {
                if hide_all {
                    prop_assert!(
                        projected.is_empty(),
                        "all-hidden vendor must be omitted: {:?}",
                        projected
                    );
                } else {
                    prop_assert_eq!(projected.len(), 1);
                    let patch = pick(&mine, &projected[0], &projected[0]["rows"][0]).unwrap();
                    let obj = patch.as_object().expect("patch object");
                    prop_assert_eq!(obj.len(), 5);
                    for key in ["provider", "model", "vendor", "effort", "speed"] {
                        prop_assert!(obj.contains_key(key), "missing key {}", key);
                    }
                }
            }
        }
    }
}

#[test]
fn changing_models_does_not_copy_another_models_effort_even_if_the_name_matches() {
    let mut mine = bot();
    mine["model"] = json!("a");
    let result = groups(&mine, &[cli("codex"), cli("claude")], &[]);
    let chosen = |g: usize, i: usize| pick(&mine, &result[g], &result[g]["rows"][i]).unwrap();
    assert_eq!(chosen(0, 1)["effort"], "high");
    assert_eq!(chosen(0, 2)["effort"], Value::Null);
    assert_eq!(chosen(1, 1)["effort"], Value::Null);
}

#[test]
fn only_declared_levels_and_a_valid_model_default_reach_the_slider() {
    let mut source = cli("codex");
    source["preferred"] = json!("a");
    source["models"][1]["efforts"] = json!(["high", "low", "high", 9, "", "max"]);
    source["models"][1]["default_effort"] = json!("high");
    source["models"][2]["default_effort"] = json!("max");
    let mine = bot();
    let result = groups(&mine, &[source], &[]);
    let lead = current(&mine, &result);
    assert_eq!(lead["efforts"], json!(["low", "high", "max"]));
    assert_eq!(lead["default_effort"], "high");
    assert_eq!(lead["preferred_id"], "a");
    assert_eq!(result[0]["rows"][1]["id"], "b");
    assert_eq!(result[0]["rows"][1]["default_effort"], Value::Null);
}

#[test]
fn one_cli_row_per_resolved_model_across_preferences_and_saved_ids() {
    for via_cli in [false, true] {
        for preferred in ["a", "b"] {
            for saved in [Value::Null, json!("a"), json!("b")] {
                for hidden in [json!([]), json!(["a"]), json!(["b"])] {
                    let mut src = cli("codex");
                    src["hidden"] = hidden;
                    if via_cli {
                        src["models"][0]["resolved_model"] = json!(preferred);
                        src["hidden"] = json!([]);
                    } else {
                        src["preferred"] = json!(preferred);
                    }
                    let mut mine = bot();
                    mine["model"] = saved.clone();
                    let catalog = groups(&mine, &[src], &[]);
                    let rows = catalog[0]["rows"].as_array().unwrap();
                    let matches = rows
                        .iter()
                        .filter(|r| resolved_id(r) == Some(preferred))
                        .count();
                    assert_eq!(matches, 1, "{rows:?}");
                    assert_eq!(
                        pick(&mine, &catalog[0], &rows[0]).unwrap()["model"],
                        Value::Null
                    );
                    let shown = current(&mine, &catalog);
                    assert_eq!(shown["unavailable"], false);
                    assert_eq!(
                        resolved_id(&shown),
                        Some(saved.as_str().unwrap_or(preferred))
                    );
                }
            }
        }
    }
}
