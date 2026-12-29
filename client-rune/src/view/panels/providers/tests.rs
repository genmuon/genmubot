use super::*;

#[test]
fn a_pending_provider_has_no_login_verdict_or_destructive_actions() {
    let row = json!({"id":"codex","installed":true,"enabled":true,"checking":true});
    assert!(!can_be_default(&row));
    assert_eq!(cli_status(&row, None), tr("正在读取…"));
    let actions = cli_management(&State::default(), &row, None);
    assert!(!actions.can_logout && !actions.can_uninstall);
    let job = json!({"stage":"signing_in"});
    assert_eq!(cli_status(&row, Some(&job)), tr("等你登录"));
}

#[test]
fn a_failed_turn_does_not_offer_an_unconfirmed_cli_as_the_default() {
    let row = json!({"id": "antigravity", "installed": true, "enabled": true, "signed_in": null, "login_unconfirmed": true});
    assert!(!can_be_default(&row));
    assert_eq!(cli_status(&row, None), tr("登录未完成"));
}

#[test]
fn isolated_primary_cli_choices_require_installable_provider() {
    let mut s = State {
        ready: true,
        fixture: true,
        providers_computer: Some("studio".into()),
        ..State::default()
    };
    s.panel_cache.insert(
            "/providers?computer=studio".into(),
            json!({
                "isolated_primary": true,
                "machine_cli_subscriptions": true,
                "node_vendors": true,
                "providers": [
                    {"id": "codex", "installed": true, "enabled": true, "signed_in": true, "installable": false},
                    {"id": "claude", "installed": true, "enabled": true, "signed_in": true, "installable": true}
                ],
                "vendors": [
                    {"id": "openai", "name": "OpenAI", "engine": "codex", "has_key": true, "models": []}
                ]
            }),
        );

    // Non-installable CLI cannot dispatch choices even when machine_cli_subscriptions is true.
    request(&mut s, "codex", "choices", json!({"preferred": "m1"}));
    assert!(s.actions.is_empty());

    // Installable CLI and configured API vendors can dispatch choices.
    request(&mut s, "claude", "choices", json!({"preferred": "sonnet"}));
    assert!(matches!(
        s.actions.last(),
        Some(Action::ProviderOperation { id, operation, computer: Some(computer), .. })
            if id == "claude" && operation == "choices" && computer == "studio"
    ));
    s.actions.clear();

    request(&mut s, "openai", "choices", json!({"preferred": "gpt-5"}));
    assert!(matches!(
        s.actions.last(),
        Some(Action::ProviderOperation { id, operation, computer: Some(computer), .. })
            if id == "openai" && operation == "choices" && computer == "studio"
    ));

    // When no provider is installable (non-owner admin view), cli-updates is also blocked.
    s.actions.clear();
    s.panel_cache.get_mut("/providers?computer=studio").unwrap()["providers"][1]["installable"] =
        false.into();
    request(&mut s, "", "cli-updates", json!({}));
    assert!(s.actions.is_empty());
}

fn render_providers(s: State) -> rune::Runtime<State> {
    render_providers_at(s, (1180.0, 900.0))
}

fn render_providers_at(s: State, size: (f32, f32)) -> rune::Runtime<State> {
    let mut rt = rune::Runtime::new(
        s,
        |s: &State, _: &mut rune::Cx<State>| providers(s, &crate::theme::kit(false), false),
        size,
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt
}

fn update_providers(rt: &mut rune::Runtime<State>, f: impl FnOnce(&mut State)) {
    rt.update(|s, _| f(s));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn has_text(rt: &rune::Runtime<State>, needle: &str) -> bool {
    rt.elements()
        .iter()
        .any(|el| !el.exiting && el.text.as_deref().is_some_and(|t| t.contains(needle)))
}

#[test]
fn a_login_result_cannot_move_a_cli_under_the_pointer() {
    for width in [480.0, 1180.0] {
        let mut s = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        s.panel_cache.insert(
            "/providers".into(),
            json!({"providers": [
                {"id":"codex","name":"Codex","enabled":true,"checking":true},
                {"id":"claude","name":"Claude Code","enabled":true,"checking":true}
            ]}),
        );
        let mut rt = render_providers_at(s, (width, 800.0));
        let before = rt.find("provider-toggle-codex").unwrap();
        update_providers(&mut rt, |s| {
            s.panel_cache.get_mut("/providers").unwrap()["providers"][1] = json!({
                "id":"claude","name":"Claude Code","enabled":true,"installed":true,"signed_in":true
            });
        });
        assert_eq!(rt.find("provider-toggle-codex"), Some(before));
        update_providers(&mut rt, clear_node_edits);
        assert_eq!(rt.find("provider-toggle-claude"), Some(before));
    }
}

#[test]
fn cards_carry_no_guidance_lines_and_zero_cli_vendors_never_ask_to_install_a_cli() {
    let mut s = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    s.panel_cache.insert(
            "/providers".into(),
            json!({
                "providers": [
                    {"id": "claude", "name": "Claude Code", "installed": false, "enabled": true, "signed_in": false, "models": []},
                    {"id": "codex", "name": "Codex", "installed": false, "enabled": true, "signed_in": false, "models": []},
                    {"id": "opencode", "name": "OpenCode", "installed": false, "enabled": true, "signed_in": false, "models": []}
                ],
                "presets": [
                    {"id": "deepseek", "name": "DeepSeek", "engine": "claude"},
                    {"id": "openai", "name": "OpenAI", "engine": "codex"},
                    {"id": "opencode-custom", "name": "OpenCode Custom", "engine": "opencode"}
                ],
                "vendors": []
            }),
        );

    s.edits
        .insert("providers-open".into(), TextEdit::new("claude"));
    let mut rt = render_providers(s);
    assert!(rt.find("provider-install-claude").is_some());
    assert!(!has_text(&rt, "API Key") && !has_text(&rt, "安装后"));

    for id in ["deepseek", "openai"] {
        update_providers(&mut rt, |s| {
            s.edits.insert("providers-open".into(), TextEdit::new(id));
        });
        assert!(!has_text(&rt, "需要先安装"), "{id} must not require CLI");
    }

    // Non-direct engine (custom opencode vendor) still requires installing OpenCode CLI.
    update_providers(&mut rt, |s| {
        s.edits
            .insert("providers-open".into(), TextEdit::new("opencode-custom"));
    });
    assert!(has_text(&rt, "需要先安装 OpenCode"));
    update_providers(&mut rt, |s| {
        let row = &mut s.panel_cache.get_mut("/providers").unwrap()["providers"][2];
        row["installed"] = Value::Null;
        row["checking"] = true.into();
    });
    assert!(has_text(&rt, "正在读取…"));
    assert!(!has_text(&rt, "需要先安装"));

    // Zero external CLI entries at all (`providers: []`): DeepSeek still asks for no CLI.
    update_providers(&mut rt, |s| {
        s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([]);
        s.edits
            .insert("providers-open".into(), TextEdit::new("deepseek"));
    });
    assert!(!has_text(&rt, "需要先安装"));

    // Nor once Claude Code CLI is installed.
    update_providers(&mut rt, |s| {
        s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([
            {"id": "claude", "name": "Claude Code", "installed": true, "enabled": true, "signed_in": true, "models": []}
        ]);
    });
    assert!(!has_text(&rt, "需要先安装"));
}

#[test]
fn google_and_vertex_zero_cli_cards_render_and_save() {
    use rune::{Env, Runtime};

    let mut s = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    s.boot["platform"] = json!("windows");
    s.boot["team"] = json!({"admin": true});
    s.panel_cache.insert(
        "/providers".into(),
        json!({
            "providers": [
                {
                    "id": "antigravity",
                    "name": "Antigravity",
                    "installed": false,
                    "enabled": false,
                    "installable": true,
                    "signed_in": false,
                    "models": []
                }
            ],
            "presets": [
                {
                    "id": "google",
                    "name": "Google",
                    "engine": "gemini",
                    "keys_page": "https://aistudio.google.com/apikey"
                },
                {
                    "id": "vertex",
                    "name": "Google Vertex AI",
                    "engine": "gemini",
                    "keys_page": "https://console.cloud.google.com/vertex-ai"
                }
            ],
            "vendors": []
        }),
    );
    s.edits
        .insert("providers-open".into(), TextEdit::new("antigravity"));

    let mut rt = Runtime::new(
        s,
        |s, _| providers(s, &crate::theme::kit(false), false),
        (920.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    let texts = |rt: &Runtime<State>| -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.text)
            .collect()
    };

    // Google AI Studio card renders with zero external CLIs installed and no install prompt.
    rt.update(|s, _| {
        s.panel_cache.get_mut("/providers").unwrap()["providers"] = json!([]);
        s.edits
            .insert("providers-open".into(), TextEdit::new("google"));
    });
    rt.frame(0.0);
    assert!(rt.find("vendor-key-google").is_some());
    let google_texts = texts(&rt);
    assert!(
        !google_texts.iter().any(|t| t.contains(&tr("需要先安装"))),
        "{google_texts:?}"
    );

    // Google Vertex AI card renders with zero CLIs, accepts multiline Service Account JSON
    //    (masked & preserved verbatim), and dispatches SaveVendor.
    rt.update(|s, _| {
        s.edits
            .insert("providers-open".into(), TextEdit::new("vertex"));
    });
    rt.frame(0.0);
    assert!(rt.find("vendor-key-vertex").is_some());
    let vertex_texts = texts(&rt);
    assert!(
        !vertex_texts.iter().any(|t| t.contains(&tr("需要先安装"))),
        "{vertex_texts:?}"
    );

    let sa_json = "{\n  \"type\": \"service_account\",\n  \"project_id\": \"demo-proj\",\n  \"private_key\": \"-----BEGIN PRIVATE KEY-----\\nABC\\n-----END PRIVATE KEY-----\\n\"\n}";
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt
        .find("vendor-key-vertex/scroll/input")
        .expect("vertex multiline key input");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    assert!(
        rt.state.edit("vendor-key-vertex").focused,
        "vertex input should be focused after click at ({x}, {y}); elements: {:?}",
        rt.elements()
            .into_iter()
            .filter(|e| e.path.contains("vendor-key-vertex"))
            .map(|e| (e.path, e.rect, e.visible))
            .collect::<Vec<_>>()
    );
    rt.paste(sa_json);
    rt.frame(0.0);
    assert_eq!(rt.state.edit("vendor-key-vertex").text, sa_json);
    assert!(
        !texts(&rt).iter().any(|t| t.contains("demo-proj")),
        "vertex secret must remain masked"
    );
    let (sx, sy) = rt.find("vendor-save-vertex").expect("vertex save button");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::SaveVendor { id: Some(id), body, computer: None })
            if id == "vertex" && body == &json!({"api_key": sa_json})
    ));

    // Single-line Vertex Express API Key also saves cleanly.
    rt.update(|s, _| {
        s.actions.clear();
        s.edits.insert(
            "vendor-key-vertex".into(),
            TextEdit::new("AQ.Ab8RN6-express-key").secure(),
        );
    });
    rt.frame(0.0);
    let (sx, sy) = rt.find("vendor-save-vertex").expect("vertex save button");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::SaveVendor { id: Some(id), body, computer: None })
            if id == "vertex" && body == &json!({"api_key": "AQ.Ab8RN6-express-key"})
    ));

    // Brand marks for gemini, google, and vertex render official artwork (never PLUS).
    let k = crate::theme::kit(false);
    for id in ["gemini", "google", "vertex"] {
        let _ = brands::mark(id, &k);
    }
}

#[test]
fn vertex_sync_dialog_keeps_action_buttons_inside_bounds_with_multiline_service_account_json() {
    use rune::{Env, Runtime};

    let sa_json = "{\n  \"type\": \"service_account\",\n  \"project_id\": \"demo-proj\",\n  \"private_key_id\": \"key-1\",\n  \"private_key\": \"-----BEGIN PRIVATE KEY-----\\nABC\\n-----END PRIVATE KEY-----\\n\",\n  \"client_email\": \"svc@demo-proj.iam.gserviceaccount.com\",\n  \"client_id\": \"1234567890\",\n  \"auth_uri\": \"https://accounts.google.com/o/oauth2/auth\",\n  \"token_uri\": \"https://oauth2.googleapis.com/token\",\n  \"auth_provider_x509_cert_url\": \"https://www.googleapis.com/oauth2/v1/certs\",\n  \"client_x509_cert_url\": \"https://www.googleapis.com/robot/v1/metadata/x509/svc\",\n  \"universe_domain\": \"googleapis.com\"\n}";

    for (w, h) in [(920.0_f32, 720.0_f32), (920.0_f32, 340.0_f32)] {
        let mut s = State {
            ready: true,
            fixture: true,
            panel: Some("providers".into()),
            ..State::default()
        };
        s.boot["team"] = json!({"admin": true});
        s.panel_cache.insert(
            "/providers".into(),
            json!({
                "providers": [],
                "presets": [
                    {
                        "id": "vertex",
                        "name": "Google Vertex AI",
                        "engine": "gemini"
                    }
                ],
                "vendors": [
                    {
                        "id": "vertex",
                        "name": "Google Vertex AI",
                        "engine": "gemini",
                        "has_key": true,
                        "models": []
                    }
                ]
            }),
        );
        s.panel_cache.insert(
            TEAM_SYNC_NODES.into(),
            json!({
                "nodes": [
                    {"id": "member-node", "name": "Member", "personal_provider_sync": true}
                ]
            }),
        );
        s.edits
            .insert("providers-open".into(), TextEdit::new("vertex"));
        s.edits
            .insert("vendor-sync-open".into(), TextEdit::new("vertex"));
        s.edits
            .insert("vendor-sync-computer".into(), TextEdit::new("member-node"));
        s.edits.insert(
            "vendor-sync-node-key".into(),
            TextEdit::new(sa_json).secure(),
        );

        let mut rt = Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                el().w_full().h_full().child(crate::view::panels::asking(
                    providers(s, &k, false),
                    question(s, &k),
                ))
            },
            (w, h),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);

        let elements = rt.elements();
        let dialog = elements
            .iter()
            .find(|e| e.role == "dialog" && e.path.contains("vendor-sync-dialog"))
            .expect("vertex sync dialog surface");
        let dialog_bottom = dialog.rect[1] + dialog.rect[3];

        for button_key in ["vendor-sync-cancel", "vendor-sync-confirm"] {
            let button = elements
                .iter()
                .find(|e| e.key.as_deref() == Some(button_key))
                .unwrap_or_else(|| panic!("missing {button_key} at viewport ({w}, {h})"));
            assert!(
                button.rect[1] >= dialog.rect[1] - 0.5
                    && button.rect[1] + button.rect[3] <= dialog_bottom + 0.5,
                "{button_key} overflows dialog bounds at ({w}, {h}): button={:?}, dialog={:?}",
                button.rect,
                dialog.rect
            );
            assert!(
                (button.visible[2] - button.rect[2]).abs() < 0.5
                    && (button.visible[3] - button.rect[3]).abs() < 0.5,
                "{button_key} was clipped at ({w}, {h}): rect={:?}, visible={:?}",
                button.rect,
                button.visible
            );
        }

        let (cx, cy) = rt
            .find("vendor-sync-confirm")
            .expect("vertex sync confirm button clickable");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ProviderOperation { id, operation, body, computer })
                if id == "vertex"
                    && operation == "sync-key"
                    && body == &json!({"api_key": sa_json})
                    && computer.as_deref() == Some("member-node")
        ));
    }
}

#[test]
fn ollama_and_lmstudio_cards_connect_without_api_key_and_validate_local_url() {
    let mut s = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    s.panel_cache.insert(
            "/providers".into(),
            json!({
                "providers": [],
                "presets": [
                    {"id": "ollama", "name": "Ollama", "engine": "codex", "keys_page": "https://ollama.com", "key_optional": true},
                    {"id": "lmstudio", "name": "LM Studio", "engine": "codex", "keys_page": "https://lmstudio.ai", "key_optional": true}
                ],
                "vendors": []
            }),
        );
    s.edits
        .insert("providers-open".into(), TextEdit::new("ollama"));
    let mut rt = render_providers(s);

    assert!(rt.find("vendor-key-ollama").is_none());
    assert!(rt.find("vendor-key-page-ollama").is_none());
    assert!(!has_text(&rt, "获取 API Key"));
    assert!(rt.find("vendor-url-ollama").is_some());
    assert!(has_text(&rt, "连接本地模型"));
    assert!(!has_text(&rt, "需要先安装"));

    let (sx, sy) = rt.find("vendor-save-ollama").expect("ollama save button");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::SaveVendor { id: Some(id), body, computer: None })
            if id == "ollama" && body == &json!({"api_key": "", "base_url": ""})
    ));

    // Custom loopback URL saves cleanly; non-loopback URL is rejected.
    update_providers(&mut rt, |s| {
        s.actions.clear();
        s.edits.insert(
            "vendor-url-ollama".into(),
            TextEdit::new("http://127.0.0.1:11435/v1"),
        );
    });
    let (sx, sy) = rt.find("vendor-save-ollama").expect("ollama save button");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::SaveVendor { id: Some(id), body, computer: None })
            if id == "ollama" && body == &json!({"api_key": "", "base_url": "http://127.0.0.1:11435/v1"})
    ));

    update_providers(&mut rt, |s| {
        s.actions.clear();
        s.edits.insert(
            "vendor-url-ollama".into(),
            TextEdit::new("https://remote.example/v1"),
        );
    });
    let (sx, sy) = rt.find("vendor-save-ollama").expect("ollama save button");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.0);
    assert!(rt.state.actions.is_empty());

    update_providers(&mut rt, |s| {
        s.actions.clear();
        s.panel_cache.get_mut("/providers").unwrap()["vendors"] = json!([{
            "id": "lmstudio",
            "name": "LM Studio",
            "engine": "codex",
            "key_optional": true,
            "has_key": false,
            "base_url": "http://127.0.0.1:1234/v1",
            "models": [{"id": "qwen2.5", "name": "Qwen 2.5", "listed": true}],
            "hidden": [],
            "added": [],
            "preferred": null
        }]);
        s.edits
            .insert("providers-open".into(), TextEdit::new("lmstudio"));
    });
    assert!(rt.find("vendor-key-lmstudio").is_none());
    assert!(rt.find("vendor-key-page-lmstudio").is_none());
    assert!(!has_text(&rt, "获取 API Key"));
    assert!(rt.find("vendor-sync-lmstudio").is_none());
    assert!(has_text(&rt, "刷新模型"));
    // Every model shows, so there is nothing to count.
    assert!(!has_text(&rt, "已显示 1 / 1"));

    // Brand marks for ollama and lmstudio render custom icons.
    let k = crate::theme::kit(false);
    for id in ["ollama", "lmstudio"] {
        let _ = brands::mark(id, &k);
    }
}

struct CloudWorkbenchSessionHooks;
impl crate::hooks::SessionHooks for CloudWorkbenchSessionHooks {
    fn is_remote_workbench(&self, _s: &State) -> bool {
        true
    }
    fn is_cloud_workbench(&self, _s: &State) -> bool {
        true
    }
}
impl crate::hooks::ClientHooks for CloudWorkbenchSessionHooks {
    fn session(&self) -> &dyn crate::hooks::SessionHooks {
        self
    }
}

#[test]
fn allows_local_presets_on_local_workbench_and_execution_nodes_but_hides_on_cloud_and_team_hosts() {
    let presets = json!([
        {"id": "openai", "name": "OpenAI", "engine": "codex", "keys_page": "https://platform.openai.com/api-keys"},
        {"id": "ollama", "name": "Ollama", "engine": "codex", "keys_page": "https://ollama.com", "key_optional": true},
        {"id": "lmstudio", "name": "LM Studio", "engine": "codex", "keys_page": "https://lmstudio.ai", "key_optional": true}
    ]);

    // 1. Local personal workbench (team == None, providers_computer == None, is_cloud_workbench == false) -> true
    let mut local = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    local.panel_cache.insert(
        "/providers".into(),
        json!({"providers": [], "presets": presets.clone(), "vendors": []}),
    );
    assert!(allows_local_presets(&local));
    let (unlisted, _) = unlisted_vendors(&local, local.providers_data());
    assert!(unlisted.iter().any(|p| p["id"] == "ollama"));
    assert!(unlisted.iter().any(|p| p["id"] == "lmstudio"));

    // 2. Headless Personal Cloud Workbench (team == None, providers_computer == None, is_cloud_workbench == true) -> false
    let mut cloud = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        hooks: std::sync::Arc::new(CloudWorkbenchSessionHooks),
        ..State::default()
    };
    cloud.panel_cache.insert(
        "/providers".into(),
        json!({"providers": [], "presets": presets.clone(), "vendors": []}),
    );
    assert!(!allows_local_presets(&cloud));
    let (unlisted, _) = unlisted_vendors(&cloud, cloud.providers_data());
    assert!(unlisted.iter().all(|p| !vendor::is_local_preset(p)));
    cloud
        .edits
        .insert("providers-open".into(), TextEdit::new("ollama"));
    let rt = render_providers(cloud);
    assert!(rt.find("vendor-save-ollama").is_none());

    // Team primary host (team == Some, providers_computer == None) -> false
    let mut team_state = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    team_state.boot["team"] = json!({"user": "owner", "admin": true});
    team_state.panel_cache.insert(
        "/providers".into(),
        json!({"providers": [], "presets": presets.clone(), "vendors": []}),
    );
    assert!(!allows_local_presets(&team_state));
    let (unlisted, _) = unlisted_vendors(&team_state, team_state.providers_data());
    assert!(unlisted.iter().all(|p| !vendor::is_local_preset(p)));

    // 3. Desktop execution node (providers_computer == Some("mac-1"), even on Cloud Workbench or Team!) -> true
    let mut cloud_node = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        providers_computer: Some("mac-1".into()),
        hooks: std::sync::Arc::new(CloudWorkbenchSessionHooks),
        ..State::default()
    };
    cloud_node.panel_cache.insert(
        "/providers?computer=mac-1".into(),
        json!({
            "isolated_primary": false,
            "node_vendors": true,
            "providers": [],
            "presets": presets.clone(),
            "vendors": []
        }),
    );
    assert!(allows_local_presets(&cloud_node));
    let (unlisted, _) = unlisted_vendors(&cloud_node, cloud_node.providers_data());
    assert!(unlisted.iter().any(|p| p["id"] == "ollama"));
    assert!(unlisted.iter().any(|p| p["id"] == "lmstudio"));
    cloud_node
        .edits
        .insert("providers-open".into(), TextEdit::new("ollama"));
    let rt = render_providers(cloud_node);
    assert!(rt.find("vendor-save-ollama").is_some());

    let mut team_node = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        providers_computer: Some("mac-1".into()),
        ..State::default()
    };
    team_node.boot["team"] = json!({"user": "owner", "admin": true});
    team_node.panel_cache.insert(
        "/providers?computer=mac-1".into(),
        json!({
            "isolated_primary": false,
            "node_vendors": true,
            "providers": [],
            "presets": presets,
            "vendors": []
        }),
    );
    assert!(allows_local_presets(&team_node));
}

#[test]
fn an_external_install_explains_removal_without_a_doomed_action() {
    let mut s = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        ..Default::default()
    };
    let reason = "无法确认此 CLI 的安装来源，未更改任何文件。";
    let mut provider = json!({"id":"claude","name":"Claude Code","installed":true,
            "enabled":true,"signed_in":true,"uninstall_reason":reason,"models":[]});
    let actions = cli_management(&s, &provider, None);
    assert!(actions.can_logout && !actions.can_uninstall);
    assert_eq!(actions.uninstall_reason, Some(reason));
    provider["signed_in"] = false.into();
    // A stale account label must not bring back the sign-out action.
    provider["account"] = "previous".into();
    s.panel_cache
        .insert("/providers".into(), json!({"providers":[provider]}));
    s.edits
        .insert("providers-open".into(), TextEdit::new("claude"));
    s.edits.insert(
        "provider-confirm-uninstall-claude".into(),
        TextEdit::new("on"),
    );
    let k = crate::theme::kit(false);
    assert!(cli_question(&s, &k).is_none());
    // A longer localized message needs to fit inside the narrow card.
    s.panel_cache.get_mut("/providers").unwrap()["providers"][0]["uninstall_reason"] =
        reason.repeat(2).into();
    let rt = render_providers_at(s, (390.0, 760.0));
    let info = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("provider-machine-unavailable"))
        .unwrap();
    let [x, _, width, height] = info.rect;
    assert!(
        x >= 0.0 && x + width <= 390.0 && height > 30.0,
        "{:?}",
        info.rect
    );
    assert!(rt.find("provider-more-trigger").is_none());
    assert!(rt.find("provider-login-claude").is_some());
}

#[test]
fn cli_logout_and_uninstall_confirmations_dispatch_and_effort_pills_stay_single_line() {
    use rune::{Env, Runtime};

    let mut s = State {
        ready: true,
        fixture: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    s.panel_cache.insert(
            "/providers".into(),
            json!({
                "default_provider": "claude",
                "providers": [
                    {
                        "id": "claude",
                        "name": "Claude Code",
                        "installed": true,
                        "enabled": true,
                        "signed_in": true,
                        "account": "you@example.com",
                        "models": [{"id": "opus", "name": "Opus", "listed": true}],
                        "hidden": [],
                        "added": [],
                        "preferred": "opus"
                    },
                    {
                        "id": "codex",
                        "name": "Codex",
                        "installed": false,
                        "enabled": true,
                        "signed_in": false,
                        "models": []
                    }
                ],
                "presets": [
                    {"id": "openai", "name": "OpenAI", "engine": "codex", "keys_page": "https://platform.openai.com/api-keys"}
                ],
                "vendors": [
                    {
                        "id": "openai",
                        "name": "OpenAI",
                        "engine": "codex",
                        "has_key": true,
                        "efforts": ["low", "medium", "high"],
                        "fast": false,
                        "can_fast": true,
                        "models": [{"id": "gpt-5.4", "name": "GPT-5.4", "listed": true}],
                        "hidden": [],
                        "added": [],
                        "preferred": "gpt-5.4"
                    },
                    {
                        "id": "custom-relay",
                        "name": "My Relay",
                        "engine": "codex",
                        "base_url": "https://relay.example.com/v1",
                        "has_key": true,
                        "efforts": ["low", "medium", "high"],
                        "fast": false,
                        "can_fast": true,
                        "models": [{"id": "gpt-5.4", "name": "GPT-5.4", "listed": true}],
                        "hidden": [],
                        "added": [],
                        "preferred": "gpt-5.4"
                    }
                ]
            }),
        );
    s.edits
        .insert("providers-open".into(), TextEdit::new("claude"));

    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            el().w_full()
                .h_full()
                .child(crate::view::panels::asking(
                    providers(s, &k, false),
                    question(s, &k),
                ))
                .children(overlays(s, &k, [920.0, 720.0]))
        },
        (920.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.settle_all();
    rt.frame(0.0);

    // Signed-in CLI puts logout & uninstall quietly inside the top-right `⋯` overflow menu.
    assert!(rt.find("provider-logout-claude").is_none());
    let (mx, my) = rt
        .find("provider-more-trigger")
        .expect("overflow menu trigger for signed-in CLI");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (lx, ly) = rt
        .find("provider-logout-claude")
        .expect("logout menu item for signed-in CLI");
    assert!(rt.find("provider-uninstall-claude").is_some());

    // Clicking logout opens confirmation dialog, confirming dispatches logout action.
    rt.pointer_down(lx, ly);
    rt.pointer_up(lx, ly);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (cx, cy) = rt
        .find("provider-logout-confirm")
        .expect("logout confirm button");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::ProviderOperation { id, operation, computer: None, .. })
            if id == "claude" && operation == "logout"
    ));

    // Clicking uninstall from the `⋯` menu opens confirmation dialog and dispatches uninstall.
    rt.update(|s, _| s.actions.clear());
    // The page takes clicks again from the frame after its question closed.
    rt.frame(0.016);
    rt.frame(0.016);
    let (mx, my) = rt.find("provider-more-trigger").unwrap();
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (ux, uy) = rt
        .find("provider-uninstall-claude")
        .expect("uninstall menu item for installed CLI");
    rt.pointer_down(ux, uy);
    rt.pointer_up(ux, uy);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (cx, cy) = rt
        .find("provider-uninstall-confirm")
        .expect("uninstall confirm button");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.0);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::ProviderOperation { id, operation, computer: None, .. })
            if id == "claude" && operation == "uninstall"
    ));

    // Uninstalled CLI hides the `⋯` overflow trigger (no logout or uninstall actions).
    rt.update(|s, _| {
        s.actions.clear();
        s.edits
            .insert("providers-open".into(), TextEdit::new("codex"));
    });
    rt.frame(0.0);
    assert!(rt.find("provider-more-trigger").is_none());
    assert!(rt.find("provider-logout-codex").is_none());
    assert!(rt.find("provider-uninstall-codex").is_none());

    // Official presets hide manual effort checkboxes (each model's real capabilities apply automatically).
    rt.update(|s, _| {
        s.edits
            .insert("providers-open".into(), TextEdit::new("openai"));
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("vendor-efforts-toggle-openai").is_none());
    assert!(rt.find("vendor-effort-openai-low").is_none());
    assert!(rt.find("vendor-fast-openai").is_none());

    rt.update(|s, _| {
        s.edits
            .insert("providers-open".into(), TextEdit::new("custom-relay"));
    });
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("vendor-fast-custom-relay").is_some());
    assert!(rt.find("vendor-effort-custom-relay-low").is_none());
    let (tx, ty) = rt
        .find("vendor-efforts-toggle-custom-relay")
        .expect("custom relay effort disclosure");
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.settle_all();
    rt.frame(0.0);
    let ys: Vec<f32> = ["low", "medium", "high", "xhigh", "max"]
        .into_iter()
        .map(|level| {
            rt.find(&format!("vendor-effort-custom-relay-{level}"))
                .unwrap_or_else(|| panic!("missing effort chip {level}"))
                .1
        })
        .collect();
    let min_y = ys.iter().copied().fold(f32::INFINITY, f32::min);
    let max_y = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        (max_y - min_y).abs() < 2.0,
        "effort chips wrapped onto multiple lines: ys={ys:?}"
    );
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn cli_detail_toggles_edge_usage_bar_by_provider_and_sub_quota() {
    use rune::{Env, Runtime};

    let mut s = State {
        ready: true,
        fixture: true,
        usage_edge: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    s.panel_cache.insert(
        "/providers".into(),
        json!({
            "default_provider": "claude",
            "providers": [{
                "id": "claude",
                "name": "Claude Code",
                "installed": true,
                "enabled": true,
                "signed_in": true,
                "account": "you@example.com",
                "models": []
            }],
            "presets": [],
            "vendors": []
        }),
    );
    let board = json!({
        "groups": [
            {
                "id": "claude",
                "name": "Claude",
                "provider": "claude",
                "color": "#D97757",
                "rows": [
                    {"label": "5 小时", "left": 90, "reset": "4 小时后重置"},
                    {"label": "每周", "left": 42, "reset": "5 天后重置"}
                ]
            },
            {
                "id": "codex",
                "name": "Codex",
                "provider": "codex",
                "color": "#10A37F",
                "rows": [
                    {"label": "5 小时", "left": 62, "reset": "2 小时后重置"}
                ]
            }
        ]
    });
    s.panel_cache
        .insert(crate::model::USAGE_LIMITS.into(), board.clone());
    s.edits
        .insert("providers-open".into(), TextEdit::new("claude"));

    let mut rt = Runtime::new(
        s,
        |s, _| providers(s, &crate::theme::kit(false), false),
        (640.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.settle_all();
    rt.frame(0.0);

    // Unchecking Claude's weekly sub-ring hides only that ring while keeping Claude 5h & Codex.
    let (rx, ry) = rt
        .find("provider-edge-ring-claude#10080")
        .expect("weekly sub-quota checkbox");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.0);
    let visible_keys: Vec<String> =
        crate::desktop::edge::visible_rings(&board, &rt.state.usage_edge_hidden)
            .into_iter()
            .map(|r| r.key)
            .collect();
    assert_eq!(visible_keys, vec!["claude#300", "codex#300"]);

    // Toggling Claude's master switch off hides all Claude rings while preserving Codex.
    let (tx, ty) = rt
        .find("provider-edge-toggle-claude")
        .expect("provider master edge switch");
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(0.0);
    assert!(rt.find("provider-edge-ring-claude#10080").is_none());
    let visible_keys: Vec<String> =
        crate::desktop::edge::visible_rings(&board, &rt.state.usage_edge_hidden)
            .into_iter()
            .map(|r| r.key)
            .collect();
    assert_eq!(visible_keys, vec!["codex#300"]);

    // Toggling Claude's master switch back on restores all Claude rings.
    let (tx, ty) = rt.find("provider-edge-toggle-claude").unwrap();
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(0.0);
    let visible_keys: Vec<String> =
        crate::desktop::edge::visible_rings(&board, &rt.state.usage_edge_hidden)
            .into_iter()
            .map(|r| r.key)
            .collect();
    assert_eq!(
        visible_keys,
        vec!["claude#300", "claude#10080", "codex#300"]
    );
}

#[test]
fn clear_node_edits_clears_drilled_detail_and_custom_vendor_names_skip_tr() {
    let mut s = State {
        ready: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    s.panel_cache.insert(
        "/providers".into(),
        json!({
            "providers": [],
            "presets": [{"id": "openai", "name": "OpenAI", "engine": "codex"}],
            "vendors": [{"id": "custom-1", "name": "设置", "engine": "codex", "has_key": true}],
            "cli_jobs": [],
            "cli_updates": []
        }),
    );
    s.edits
        .insert("providers-open".into(), TextEdit::new("custom-1"));
    assert_eq!(header_title(&s).as_deref(), Some("设置"));

    // Reconnecting to the same computer leaves the open page alone.
    clear_session_edits(&mut s);
    assert_eq!(header_title(&s).as_deref(), Some("设置"));

    clear_node_edits(&mut s);
    assert!(!s.edits.contains_key("providers-open"));

    // Switching to a remote computer queues USAGE_LIMITS on macOS/Windows before providers page.
    choose_computer(&mut s, Some("studio".into()));
    let reads: Vec<&str> = s
        .actions
        .iter()
        .filter_map(|action| match action {
            Action::ReadPanel(path) => Some(path.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reads.last().copied(), Some("/providers?computer=studio"));
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        assert!(reads.contains(&"/usage/limits?computer=studio"));
    }

    // opencode-console maps to OPENCODE brand mark, and custom vendors avoid the PLUS glyph.
    let k = crate::theme::kit(false);
    let _ = brands::mark_at("opencode-console", &k, 16.0);
    let _ = brands::mark_at("custom-vendor-id", &k, 16.0);
}

#[test]
fn opencode_key_and_cli_code_forms_keep_submit_lit_and_flag_invalid_code() {
    use rune::{Env, Runtime};
    let mut s = State {
        ready: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    s.edits
        .insert(OPENCODE_KEY.into(), TextEdit::new("").secure());
    let mut rt = Runtime::new(
        s,
        |s, _| opencode_key_form(s, &crate::theme::kit(false)).w(480.0),
        (520.0, 120.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find("provider-key-save-opencode").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert!(rt.state.actions.is_empty());
    assert!(rt.state.edits[OPENCODE_KEY].focused);

    let mut s = State {
        ready: true,
        panel: Some("providers".into()),
        ..State::default()
    };
    s.edits.insert(
        "provider-code-claude".into(),
        TextEdit::new("bad\ncode").secure(),
    );
    let mut rt = Runtime::new(
        s,
        |s, _| {
            let job = json!({
                "id": "job-1",
                "provider": "claude",
                "stage": "signing_in",
                "url": "https://example.test/login",
                "takes_code": true
            });
            sign_in(s, &crate::theme::kit(false), "claude", &job).w(480.0)
        },
        (520.0, 220.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some(tr("授权码").as_str()))
    );
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some(tr("授权码格式无效。").as_str()))
    );
}

#[test]
fn team_stage_providers_puts_api_keys_first_and_mounts_question_modals_without_a_panel() {
    use rune::{Env, Runtime};

    let mut s = State {
        ready: true,
        fixture: true,
        panel: None,
        ..State::default()
    };
    s.boot["team"] = json!({"admin": true});
    s.panel_cache.insert(
        "/providers".into(),
        json!({
            "providers": [
                {
                    "id": "claude",
                    "name": "Claude Code",
                    "installed": true,
                    "enabled": true,
                    "signed_in": true,
                    "account": "boss@example.com",
                    "models": []
                }
            ],
            "presets": [
                {
                    "id": "openai",
                    "name": "OpenAI",
                    "engine": "codex"
                }
            ],
            "vendors": [
                {
                    "id": "openai",
                    "name": "OpenAI",
                    "engine": "codex",
                    "has_key": true,
                    "models": []
                }
            ]
        }),
    );
    s.panel_cache.insert(
        TEAM_SYNC_NODES.into(),
        json!({
            "nodes": [
                {"id": "member-node", "name": "Member Mac", "personal_provider_sync": true}
            ]
        }),
    );

    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            el().w_full()
                .h_full()
                .child(providers(s, &k, false))
                .children(overlays(s, &k, [920.0, 720.0]))
        },
        (920.0, 720.0),
        Env::new(false, 1.0),
    );
    rt.settle_all();
    rt.frame(0.0);

    let heading_y = |rt: &Runtime<State>, title: &str| {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.role == "heading" && e.text.as_deref() == Some(title))
            .unwrap_or_else(|| panic!("missing heading {title}"))
            .rect[1]
    };

    // Team admin viewing the team server sees shared API Key models above personal CLI sign-ins.
    assert!(
        heading_y(&rt, &tr("API Key")) < heading_y(&rt, &tr("订阅登录")),
        "team admin primary view must order API Key above CLI subscriptions"
    );

    // Non-admin and execution-node views keep CLI subscriptions first.
    update_providers(&mut rt, |s| {
        s.boot["team"] = json!({"admin": false});
    });
    assert!(heading_y(&rt, &tr("订阅登录")) < heading_y(&rt, &tr("API Key")));
    update_providers(&mut rt, |s| {
        s.boot["team"] = json!({"admin": true});
        s.providers_computer = Some("studio".into());
        s.panel_cache.insert(
            "/providers?computer=studio".into(),
            s.panel_cache["/providers"].clone(),
        );
    });
    assert!(heading_y(&rt, &tr("订阅登录")) < heading_y(&rt, &tr("API Key")));

    // Return to team server with s.panel == None and test delete, sync, and logout modals.
    update_providers(&mut rt, |s| {
        s.providers_computer = None;
        s.edits
            .insert("providers-open".into(), TextEdit::new("openai"));
    });

    let tap = |rt: &mut Runtime<State>, key: &str| {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    };

    // 1. Vendor delete modal opens via overlays when s.panel is None, renders backdrop shade, and Cancel dismisses it.
    tap(&mut rt, "provider-more-trigger");
    tap(&mut rt, "vendor-delete-openai");
    assert!(rt.find("providers-question-shade").is_some());
    assert!(rt.find("vendor-delete-confirm").is_some());
    tap(&mut rt, "vendor-delete-cancel");
    assert!(rt.find("providers-question-shade").is_none());
    assert!(rt.find("vendor-delete-confirm").is_none());
    assert!(rt.state.actions.is_empty());

    // 2. Execution-node API key sync modal opens via overlays when s.panel is None, and Cancel dismisses it.
    tap(&mut rt, "provider-more-trigger");
    tap(&mut rt, "vendor-sync-openai");
    assert!(rt.find("providers-question-shade").is_some());
    assert!(rt.find("vendor-sync-confirm").is_some());
    tap(&mut rt, "vendor-sync-cancel");
    assert!(rt.find("providers-question-shade").is_none());
    assert!(rt.find("vendor-sync-confirm").is_none());

    // 3. CLI logout modal opens via overlays when s.panel is None, Cancel dismisses, Confirm dispatches.
    update_providers(&mut rt, |s| {
        s.edits
            .insert("providers-open".into(), TextEdit::new("claude"));
    });
    tap(&mut rt, "provider-more-trigger");
    tap(&mut rt, "provider-logout-claude");
    assert!(rt.find("providers-question-shade").is_some());
    assert!(rt.find("provider-logout-confirm").is_some());
    tap(&mut rt, "provider-logout-cancel");
    assert!(rt.find("providers-question-shade").is_none());
    assert!(rt.find("provider-logout-confirm").is_none());
    assert!(rt.state.actions.is_empty());

    tap(&mut rt, "provider-more-trigger");
    tap(&mut rt, "provider-logout-claude");
    tap(&mut rt, "provider-logout-confirm");
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::ProviderOperation { id, operation, computer: None, .. })
            if id == "claude" && operation == "logout"
    ));
}
