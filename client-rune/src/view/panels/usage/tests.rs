use super::*;
use rune::{Env, Runtime};
use serde_json::json;

#[test]
fn usage_groups_long_calendar_ranges_from_today_and_keeps_provider_order() {
    let today = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
    let (rows, weekly) = columns(
        &json!({"days": 0, "priced": true, "daily": [
            {"day": "2026-08-31", "provider": "codex", "tokens": 12345, "cost": 2.0},
            {"day": "2026-11-03", "provider": "claude", "tokens": 8, "cost": 1.25},
            {"day": "2026-11-06", "provider": "codex", "tokens": 9, "cost": null},
            {"day": "2026-11-06", "provider": "codex", "tokens": 3, "cost": 3.0},
            {"day": "2026-11-07", "provider": "codex", "tokens": 3, "cost": 99.0}
        ]}),
        today,
    );
    assert!(weekly);
    assert_eq!(rows.first().unwrap().values, [2.0, 0.0, 0.0, 0.0, 0.0]);
    assert_eq!(rows.last().unwrap().title, "10/31 – 11/6");
    assert_eq!(rows.last().unwrap().values, [3.0, 1.25, 0.0, 0.0, 0.0]);
    assert_eq!(ceiling(4.25), 6.0);

    let (rows, weekly) = columns(
        &json!({"days": 7, "priced": false, "daily": [
            {"day": "2026-11-06", "provider": "claude", "tokens": 800, "cost": 88.0}
        ]}),
        today,
    );
    assert!(!weekly);
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0].title, "10/31");
    assert_eq!(rows[6].values, [0.0, 800.0, 0.0, 0.0, 0.0]);
}

#[test]
fn the_daily_breakdown_keeps_days_apart_in_long_ranges() {
    let today = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
    let mut report = json!({"days": 0, "daily": [
        {"day": "2025-08-31", "provider": "codex", "tokens": 100, "cost": 2.0},
        {"day": "2026-11-02", "provider": "codex", "tokens": 0, "cost": 0.0},
        {"day": "2026-11-03", "provider": "claude", "tokens": 31, "cost": 1.25},
        {"day": "2026-11-03", "provider": "codex", "tokens": 30, "cost": 0.25},
        {"day": "2026-11-04", "provider": "codex", "tokens": 40, "cost": 0.5},
        {"day": "2026-11-04", "provider": "claude", "tokens": 41, "cost": null},
        {"day": "2026-11-05", "provider": "claude", "tokens": 51, "cost": null},
        {"day": "2026-11-05", "provider": "codex", "tokens": 50, "cost": 0.0},
        {"day": "2026-11-06", "provider": "codex", "tokens": 60, "cost": null},
        {"day": "2026-11-07", "provider": "codex", "tokens": 70, "cost": 99.0}
    ]});
    let days = daily(&report, true, today);
    assert_eq!(
        days,
        [
            (
                "11/6".to_owned(),
                [None, Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                None
            ),
            (
                "11/5".to_owned(),
                [Some(0.0), None, Some(0.0), Some(0.0), Some(0.0)],
                Some(0.0)
            ),
            (
                "11/4".to_owned(),
                [Some(0.5), None, Some(0.0), Some(0.0), Some(0.0)],
                Some(0.5)
            ),
            (
                "11/3".to_owned(),
                [Some(0.25), Some(1.25), Some(0.0), Some(0.0), Some(0.0)],
                Some(1.5)
            ),
            (
                "11/2".to_owned(),
                [Some(0.0), Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                Some(0.0)
            ),
            (
                "2025/8/31".to_owned(),
                [Some(2.0), Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                Some(2.0)
            ),
        ]
    );
    report["days"] = json!(7);
    assert_eq!(daily(&report, true, today), days[..5]);
    assert_eq!(
        daily(&report, false, today),
        [
            (
                "11/6".to_owned(),
                [Some(60.0), Some(0.0), Some(0.0), Some(0.0), Some(0.0)],
                Some(60.0)
            ),
            (
                "11/5".to_owned(),
                [Some(50.0), Some(51.0), Some(0.0), Some(0.0), Some(0.0)],
                Some(101.0)
            ),
            (
                "11/4".to_owned(),
                [Some(40.0), Some(41.0), Some(0.0), Some(0.0), Some(0.0)],
                Some(81.0)
            ),
            (
                "11/3".to_owned(),
                [Some(30.0), Some(31.0), Some(0.0), Some(0.0), Some(0.0)],
                Some(61.0)
            ),
        ]
    );
}

#[test]
fn opencode_joins_the_chart_and_table_once_it_has_records() {
    let today = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
    let report = json!({"days": 7, "priced": true, "daily": [
        {"day": "2026-11-06", "provider": "opencode", "tokens": 9, "cost": null},
        {"day": "2026-11-06", "provider": "codex", "tokens": 3, "cost": 1.0}
    ]});
    assert_eq!(shown(&report), [0, 1, 2]);
    assert_eq!(shown(&json!({"daily": []})), [0, 1]);
    assert_eq!(
        daily(&report, true, today),
        [(
            "11/6".to_owned(),
            [Some(1.0), Some(0.0), None, Some(0.0), Some(0.0)],
            Some(1.0)
        )]
    );
    assert_eq!(
        columns(&report, today).0[6].values,
        [1.0, 0.0, 0.0, 0.0, 0.0]
    );
}

#[test]
fn gemini_priced_usage_stays_in_cost_mode_without_forcing_token_fallback() {
    let today = Local::now().date_naive();
    let day = today.to_string();
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    state.usage.report = json!({
        "days": 7,
        "priced": true,
        "totals": {"requests": 3, "runs": 2, "tokens": 4200, "cost": 1.85},
        "daily": [
            {"day": day, "provider": "gemini", "tokens": 4200, "cost": 1.85}
        ],
        "models": [
            {"provider": "gemini", "model": "gemini-2.5-pro", "requests": 3, "runs": 2, "tokens": 4200, "cost": 1.85}
        ]
    });
    assert!(chart_is_priced(&state.usage.report));
    assert!(effective_priced(UsageUnit::Auto, &state.usage.report));
    assert_eq!(shown(&state.usage.report), [0, 1, 4]);
    assert_eq!(
        columns(&state.usage.report, today).0[6].values,
        [0.0, 0.0, 0.0, 0.0, 1.85]
    );
    assert_eq!(
        daily(&state.usage.report, true, today),
        [(
            format!("{}/{}", today.month(), today.day()),
            [Some(0.0), Some(0.0), Some(0.0), Some(0.0), Some(1.85)],
            Some(1.85)
        )]
    );

    let mut rt = Runtime::new(
        state,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .children(ranges(s, &k, 680.0))
                .child(panel(s, &k, 680.0))
        },
        (720.0, 900.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("usage-provider-gemini").is_some());
    let gemini_texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.contains("/usage-provider-gemini/"))
        .filter_map(|e| e.text)
        .collect();
    assert!(
        gemini_texts.iter().any(|t| t == "Gemini"),
        "{gemini_texts:?}"
    );
    assert!(
        gemini_texts.iter().any(|t| t == "$1.85"),
        "{gemini_texts:?}"
    );
    assert!(
        !gemini_texts.iter().any(|t| t.contains("Token")),
        "{gemini_texts:?}"
    );
}

#[test]
fn provider_overview_distinguishes_unknown_cost_from_zero() {
    let mut state = State::default();
    state.usage.report = json!({
        "priced": true,
        "totals": {"cost": 2.0, "requests": 3, "tokens": 400},
        "models": [
            {"provider": "codex", "model": "priced", "cost": 2.0, "requests": 1, "tokens": 100},
            {"provider": "claude", "model": "unknown", "cost": null, "requests": 2, "tokens": 300}
        ]
    });
    let mut rt = Runtime::new(
        state,
        |state, _| {
            overview(
                state,
                true,
                &Currency::new(state),
                &crate::theme::kit(false),
                400.0,
            )
        },
        (400.0, 300.0),
        Env::new(false, 1.0),
    );
    let provider_text = |rt: &Runtime<State>, provider: &str| {
        let path = format!("/usage-provider-{provider}/");
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.contains(&path))
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
    };
    rt.frame(0.0);
    let codex = provider_text(&rt, "codex");
    assert!(codex.iter().any(|line| line == "$2.00"), "{codex:?}");
    let claude = provider_text(&rt, "claude");
    assert!(claude.iter().any(|line| line == "—"), "{claude:?}");

    rt.update(|state, _| state.usage.report["models"][1]["cost"] = json!(0.0));
    rt.frame(0.0);
    let claude = provider_text(&rt, "claude");
    assert!(claude.iter().any(|line| line == "$0.00"), "{claude:?}");
}

#[test]
fn what_was_paid_by_the_call_stands_apart_from_a_subscriptions_conversion() {
    let mut state = State::default();
    state.usage.report = json!({
        "priced": true,
        "totals": {"cost": 5.0, "requests": 3, "tokens": 400},
        "api": {"cost": 2.0, "requests": 0, "tokens": 0},
        "models": []
    });
    let mut rt = Runtime::new(
        state,
        |state, _| {
            overview(
                state,
                true,
                &Currency::new(state),
                &crate::theme::kit(false),
                400.0,
            )
        },
        (400.0, 300.0),
        Env::new(false, 1.0),
    );
    let texts = |rt: &Runtime<State>, key: &str| {
        let path = format!("/{key}/");
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.contains(&path))
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
    };
    rt.frame(0.0);
    assert!(
        texts(&rt, "usage-api").is_empty(),
        "no Bot on a key: one figure"
    );
    rt.update(|state, _| state.usage.report["api"]["requests"] = json!(1));
    rt.frame(0.0);
    assert!(texts(&rt, "usage-api").iter().any(|t| t == "$2.00"));
    assert!(texts(&rt, "usage-plan").iter().any(|t| t == "$3.00"));
    assert!(rt.find("usage-split").is_some());
    rt.update(|state, _| state.usage.report["api"]["cost"] = Value::Null);
    rt.frame(0.0);
    assert!(texts(&rt, "usage-api").iter().any(|t| t == "—"));
    assert!(texts(&rt, "usage-plan").iter().any(|t| t == "—"));
    assert!(rt.find("usage-split").is_none());
}

#[test]
fn what_was_paid_by_the_call_is_told_apart_by_vendor() {
    let mut state = State::default();
    state.usage.report = json!({
        "priced": true,
        "totals": {"cost": 5.0, "requests": 6, "tokens": 900},
        "api": {"cost": 2.0, "requests": 4, "tokens": 500},
        "vendors": [
            {"vendor": "deepseek", "name": "DeepSeek", "cost": 1.5, "tokens": 200, "unpriced": 0},
            {"vendor": "gone", "cost": 0.5, "tokens": 150, "unpriced": 1200},
            {"vendor": "", "cost": null, "tokens": 150, "unpriced": 150}
        ],
        "models": [
            {"provider": "claude", "model": "deepseek-v4", "api": true, "vendor": "deepseek", "cost": 1.5, "tokens": 200},
            {"provider": "claude", "model": "glm-9", "api": true, "vendor": "gone", "cost": 0.5, "tokens": 150},
            {"provider": "claude", "model": "kimi-k3", "api": true, "vendor": "", "cost": null, "tokens": 150},
            {"provider": "claude", "model": "claude-opus", "api": false, "vendor": null, "cost": 3.0, "tokens": 400}
        ]
    });
    let mut rt = Runtime::new(
        state,
        |state, _| {
            let (currency, k) = (Currency::new(state), crate::theme::kit(false));
            col()
                .child(overview(state, true, &currency, &k, 400.0))
                .child(breakdown(state, true, &currency, &k))
        },
        (600.0, 600.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let texts = |key: &str| {
        let path = format!("/{key}/");
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.contains(&path))
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
    };
    let (deleted, unknown) = (tr("已删除的供应商"), tr("未知供应商"));
    assert_eq!(texts("usage-vendor-0"), ["DeepSeek", "$1.50"]);
    // A vendor since deleted keeps its line, and says what its amount leaves out.
    let unpriced = t("{0} Token 未计价", &[&compact(1200.0)]);
    assert_eq!(
        texts("usage-vendor-1"),
        [deleted.as_str(), "$0.50", unpriced.as_str()]
    );
    // No price at all is a dash, never a free $0.
    assert_eq!(texts("usage-vendor-2")[..2], [unknown.as_str(), "—"]);
    let model = |i: usize| texts(&format!("usage-model-{i}"));
    assert!(model(0).contains(&"deepseek-v4 · DeepSeek".to_owned()));
    assert!(model(1).contains(&format!("glm-9 · {deleted}")));
    assert!(model(2).contains(&format!("kimi-k3 · {unknown}")));
    assert!(model(3).contains(&"claude-opus".to_owned()));
}

#[test]
fn gemini_api_spend_with_runs_and_zero_requests_shows_split_and_vendors() {
    let mut state = State::default();
    state.usage.report = json!({
        "priced": true,
        "totals": {"cost": 3.25, "requests": 0, "runs": 3, "tokens": 6000},
        "api": {"cost": 3.25, "requests": 0, "runs": 3, "tokens": 6000},
        "vendors": [
            {"vendor": "google", "name": "Google", "cost": 2.0, "tokens": 4000, "unpriced": 0},
            {"vendor": "vertex", "name": "Google Vertex AI", "cost": 1.25, "tokens": 2000, "unpriced": 0}
        ],
        "models": [
            {"provider": "gemini", "model": "gemini-2.5-pro", "api": true, "vendor": "google", "runs": 2, "cost": 2.0, "tokens": 4000},
            {"provider": "gemini", "model": "gemini-2.5-flash", "api": true, "vendor": "vertex", "runs": 1, "cost": 1.25, "tokens": 2000}
        ]
    });
    let mut rt = Runtime::new(
        state,
        |state, _| {
            let (currency, k) = (Currency::new(state), crate::theme::kit(false));
            overview(state, true, &currency, &k, 400.0)
        },
        (600.0, 500.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let texts = |key: &str| {
        let path = format!("/{key}/");
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.contains(&path))
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
    };
    assert!(texts("usage-api").iter().any(|t| t == "$3.25"));
    assert!(texts("usage-plan").iter().any(|t| t == "$0.00"));
    assert!(rt.find("usage-split").is_some());
    assert!(rt.find("usage-vendors").is_some());
    assert_eq!(texts("usage-vendor-0"), ["Google", "$2.00"]);
    assert_eq!(texts("usage-vendor-1"), ["Google Vertex AI", "$1.25"]);
}

#[test]
fn api_bridge_runs_only_spend_for_claude_and_codex_shows_split_and_vendors() {
    let mut state = State::default();
    state.usage.report = json!({
        "priced": true,
        "totals": {"cost": 4.5, "requests": 0, "runs": 2, "tokens": 8000},
        "api": {"cost": 4.5, "requests": 0, "runs": 2, "tokens": 8000},
        "vendors": [
            {"vendor": "anthropic", "name": "Anthropic", "cost": 3.0, "tokens": 5000, "unpriced": 0},
            {"vendor": "openai", "name": "OpenAI", "cost": 1.5, "tokens": 3000, "unpriced": 0}
        ],
        "models": [
            {"provider": "claude", "model": "claude-sonnet-4-6", "api": true, "vendor": "anthropic", "requests": 0, "runs": 1, "cost": 3.0, "tokens": 5000},
            {"provider": "codex", "model": "gpt-5.4", "api": true, "vendor": "openai", "requests": 0, "runs": 1, "cost": 1.5, "tokens": 3000}
        ]
    });
    let mut rt = Runtime::new(
        state,
        |state, _| {
            let (currency, k) = (Currency::new(state), crate::theme::kit(false));
            overview(state, true, &currency, &k, 400.0)
        },
        (600.0, 500.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let texts = |key: &str| {
        let path = format!("/{key}/");
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.contains(&path))
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
    };
    assert!(texts("usage-api").iter().any(|t| t == "$4.50"));
    assert!(texts("usage-plan").iter().any(|t| t == "$0.00"));
    assert!(rt.find("usage-split").is_some());
    assert!(rt.find("usage-split-api").is_some());
    assert!(rt.find("usage-vendors").is_some());
    assert_eq!(texts("usage-vendor-0"), ["Anthropic", "$3.00"]);
    assert_eq!(texts("usage-vendor-1"), ["OpenAI", "$1.50"]);
    assert!(rt.find("usage-provider-claude").is_some());
    assert!(rt.find("usage-provider-codex").is_some());
    assert!(texts("usage-provider-claude").iter().any(|t| t == "$3.00"));
    assert!(texts("usage-provider-codex").iter().any(|t| t == "$1.50"));
}

#[test]
fn usage_statement_keeps_unknown_amounts_distinct_from_zero_and_tokens() {
    let mut state = State::default();
    state.usage.report = json!({
        "priced":true, "totals":{"requests":2,"tokens":400,"cost":null},
        "api":{"requests":1,"tokens":150,"cost":null}
    });
    let mut rt = Runtime::new(
        state,
        |s, _| {
            overview(
                s,
                s.usage.unit != UsageUnit::Tokens,
                &Currency::new(s),
                &crate::theme::kit(false),
                320.,
            )
        },
        (320., 300.),
        Env::new(false, 1.),
    );
    let cell = |rt: &Runtime<State>, key: &str| {
        let path = format!("/{key}/");
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.contains(&path))
            .filter_map(|e| e.text)
            .collect::<Vec<_>>()
    };
    rt.frame(0.);
    assert!(cell(&rt, "usage-total").contains(&"—".into()));
    rt.update(|s, _| s.usage.report["api"]["cost"] = json!(0.0));
    rt.frame(0.);
    assert!(cell(&rt, "usage-api").contains(&"$0.00".into()));
    assert!(cell(&rt, "usage-plan").contains(&"—".into()));
    rt.update(|s, _| s.usage.unit = UsageUnit::Tokens);
    rt.frame(0.);
    assert_eq!(cell(&rt, "usage-api"), ["API", "150"]);
    assert_eq!(cell(&rt, "usage-plan"), [tr("订阅"), "250".into()]);
    assert!(cell(&rt, "usage-total").contains(&"400".into()));
}

#[test]
fn usage_statement_aligns_counts_and_amounts_across_widget_and_sheet_widths() {
    for width in [174., 240., 316., 448., 880.] {
        let mut s = State::default();
        crate::fixtures::usage(&mut s);
        let mut rt = Runtime::new(
            s,
            |s, cx| {
                overview(
                    s,
                    true,
                    &Currency::new(s),
                    &crate::theme::kit(false),
                    cx.window_size().0,
                )
            },
            (width, 600.),
            Env::new(false, 1.0),
        );
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let rect = |key: &str| rt.presented(key).unwrap().0;
        let [cx, _, cw, _] = rect("usage-total-count");
        for key in [
            "usage-provider-codex",
            "usage-provider-claude",
            "usage-provider-opencode",
            "usage-total",
        ] {
            let [x, y, w, h] = rect(&format!("{key}-count"));
            let [vx, vy, vw, vh] = rect(&format!("{key}-value"));
            assert!((vx + vw - width).abs() <= 0.5, "{key} at {width}");
            assert!(x + w <= vx + 0.5, "{key} at {width}");
            if width >= 316. {
                assert!((x + w - cx - cw).abs() <= 0.5);
                assert!((y + h / 2. - vy - vh / 2.).abs() <= 0.5);
            }
        }
        let [x, y, w, h] = rect("usage-unpriced-note");
        let [count, top, _, height] = rect("usage-total-count");
        assert!(
            x + w <= width + 0.5 && (x + w <= count || y >= top + height - 0.5),
            "{width} {x} {y} {w} {h}"
        );
        let report = &rt.state.usage.report;
        for field in ["requests", "tokens"] {
            assert_eq!(
                number(&report["totals"], field),
                report
                    .list("models")
                    .iter()
                    .map(|model| number(model, field))
                    .sum::<u64>()
            );
        }
    }
}

#[test]
fn chart_legend_follows_visible_series_without_hiding_unpriced_providers() {
    let mut s = State::default();
    crate::fixtures::usage(&mut s);
    let mut rt = Runtime::new(
        s,
        |s, _| records(s, &crate::theme::kit(false), 480.),
        (480., 1200.),
        Env::new(false, 1.),
    );
    let in_legend = |rt: &Runtime<State>| {
        rt.elements().iter().any(|e| {
            !e.exiting
                && e.path.contains("/usage-chart-legend/")
                && e.text.as_deref() == Some("OpenCode")
        })
    };
    rt.frame(0.);
    assert!(rt.find("usage-provider-opencode").is_some());
    assert!(!in_legend(&rt));
    rt.update(|s, _| s.usage.unit = UsageUnit::Tokens);
    rt.frame(0.);
    assert!(in_legend(&rt));
}

#[test]
fn small_costs_fill_the_usage_split_in_proportion() {
    let mut state = State::default();
    state.usage.report = json!({
        "priced": true,
        "totals": {"cost": 0.0004, "requests": 3},
        "api": {"cost": 0.0001, "requests": 1}
    });
    let mut rt = Runtime::new(
        state,
        |state, _| {
            overview(
                state,
                true,
                &Currency::new(state),
                &crate::theme::kit(false),
                400.0,
            )
        },
        (400.0, 300.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let width = |key| rt.presented(key).unwrap().0[2];
    let available = width("usage-split") - 2.0;
    let paid = width("usage-split-api");
    let plan = width("usage-split-plan");
    assert!(available > 0.0);
    assert!(
        (paid + plan - available).abs() < 0.5,
        "available {available}, parts {paid} and {plan}"
    );
    assert!(
        (paid / (paid + plan) - 0.25).abs() < 0.01,
        "expected one quarter for API cost, parts {paid} and {plan}"
    );
}

#[test]
fn long_words_stay_inside_their_own_column() {
    let lines = vec![Line {
        key: "long".into(),
        rank: Some(1),
        provider: Some("claude".into()),
        cells: vec![
            "claude-opus-5-5-with-a-very-long-name · API".into(),
            "一个很长很长很长很长很长很长很长很长很长很长很长的状态".into(),
            "28".into(),
            "1.1M".into(),
        ],
        bar: Some((0.9, crate::theme::parse("#d97757").unwrap())),
    }];
    let mut rt = Runtime::new(
        lines,
        |lines, _| {
            let lines = lines
                .iter()
                .map(|line| Line {
                    key: line.key.clone(),
                    rank: line.rank,
                    provider: line.provider.clone(),
                    cells: line.cells.clone(),
                    bar: line.bar,
                })
                .collect();
            table(
                &["模型", "状态", "运行", "Token"],
                lines,
                &crate::theme::kit(false),
            )
        },
        (460.0, 300.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let mut words: Vec<[f32; 4]> = rt
        .elements()
        .into_iter()
        .filter(|e| e.path.contains("/long/") && e.text.is_some())
        .map(|e| e.rect)
        .collect();
    words.sort_by(|a, b| a[0].total_cmp(&b[0]));
    assert_eq!(words.len(), 5, "{words:?}");
    for pair in words.windows(2) {
        assert!(pair[0][0] + pair[0][2] <= pair[1][0] + 0.5, "{words:?}");
    }
    assert!(words.iter().all(|w| w[0] + w[2] <= 460.5), "{words:?}");
}

#[test]
fn usage_currency_uses_owner_rates_and_yen_displays_whole_amounts() {
    let mut s = State {
        boot: json!({"currency": "JPY", "rates": {"USD": 1, "CNY": 7.2, "JPY": 155}}),
        ..State::default()
    };
    assert_eq!(Currency::new(&s).amount(12.0, 2), "¥1,860");
    s.boot["currency"] = json!("CNY");
    assert_eq!(Currency::new(&s).amount(12.0, 2), "¥86.40");
    s.boot["currency"] = json!("USD");
    assert_eq!(Currency::new(&s).amount(12.0, 2), "$12.00");
    assert_eq!(compact(1_000_000.0), "1M");
    assert_eq!(count(12_345_678), "12,345,678");
}

#[test]
fn a_members_usage_from_saved_turns_labels_the_count_as_runs() {
    let day = Local::now().date_naive().to_string();
    let mut state = State {
        fixture: true,
        ready: true,
        panel: Some("usage".into()),
        boot: json!({"team":{"user":"tanaka","admin":false}}),
        ..State::default()
    };
    state.usage.report = json!({
        "days":30,"source":"runs","priced":false,
        "totals":{"requests":0,"runs":2,"tokens":1200},
        "daily":[{"day":day,"provider":"codex","tokens":1200}],
        "models":[{"provider":"codex","model":"company-model","requests":0,"runs":2,"tokens":1200}],
    });
    let mut rt = Runtime::new(
        state,
        crate::view::view,
        (1180.0, 800.0),
        Env::new(false, 1.0),
    );
    for _ in 0..4 {
        rt.frame(0.0);
    }
    assert!(rt.find("usage-models").is_some());
    assert!(rt.find("usage-departments").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(t("{0} 次运行", &["2"]).as_str()))
    );
}

#[test]
fn usage_bookmark_uses_the_shared_glance_and_opens_all_limits_in_the_dock() {
    let mut state = State {
        fixture: true,
        ready: true,
        ui_size: 130.0,
        font_size: 18.0,
        ..State::default()
    };
    let groups: Vec<_> = (0..6)
        .map(|i| {
            json!({
                "id": format!("cli{i}"), "name": format!("Codex {i}"),
                "rows": [{"label": "5h", "left": 62}, {"label": "7d", "left": 18}]
            })
        })
        .collect();
    state
        .panel_cache
        .insert(USAGE_LIMITS.into(), json!({"groups": groups}));
    let mut rt = Runtime::new(
        state,
        crate::view::view,
        (1180.0, 520.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt.find("usage-entry").unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.0);
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("usage-peek").is_none());
    assert!(rt.find("widget-glance").is_none());
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
    }
    rt.settle_all();
    rt.frame(0.0);
    let [left, top, width, height] = rt.presented("glance-card-usage").unwrap().0;
    assert!(left >= 0.0 && top >= 0.0 && left + width <= 1180.5 && top + height <= 520.5);
    assert!(rt.find("glance-row-usage-2").is_some());
    assert!(rt.find("glance-row-usage-3").is_none());
    assert!(rt.find("usage-peek").is_none());
    let (x, y) = rt.find("glance-row-usage-0").unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.);
    tap(&mut rt, "glance-row-usage-0");
    rt.settle_all();
    rt.frame(0.);
    assert!(rt.find("island-pane-usage").is_some());
    assert!(rt.state.usage_shown());
    assert!(rt.state.panel.is_none());
    rt.update_if(|_, tx| {
        tx.scroll_into_view("usage-limit-cli5-1");
        false
    });
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let [_, top, _, height] = rt.presented("usage-widget-scroll").unwrap().0;
    let [_, row, _, h] = rt.presented("usage-limit-cli5-1").unwrap().0;
    assert!(row >= top - 0.5 && row + h <= top + height + 0.5);
    tap(&mut rt, "usage-minimize");
    assert!(!rt.state.usage_shown());
}

#[test]
fn enabling_the_edge_strip_replaces_the_in_workbench_usage_pane() {
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    crate::fixtures::shelf(&mut state);
    let mut rt = Runtime::new(state, crate::view::view, (1180., 800.), Env::new(false, 1.));
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    tap(&mut rt, "usage-entry");
    assert!(crate::view::island_dock::usage_present(&rt.state));
    crate::view::island_dock::set_usage_edge(&mut rt.state, true);
    assert!(rt.state.usage_edge);
    assert!(!crate::view::island_dock::usage_present(&rt.state));
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    assert!(rt.find("usage-entry").is_some());
    assert!(rt.find("usage-widget").is_none());
}

#[test]
fn the_narrowest_usage_column_keeps_the_chart_tip_inside_the_plot() {
    let mut s = State {
        fixture: true,
        ..State::default()
    };
    crate::fixtures::usage(&mut s);
    s.panel = None;
    s.usage.active_bar = Some(29);
    let mut rt = Runtime::new(
        s,
        |s, _| widget(s, &crate::theme::kit(false), [230., 320.]),
        (230., 320.),
        Env::new(false, 1.),
    );
    rt.frame(0.);
    rt.update_if(|_, tx| {
        tx.scroll_into_view("usage-plot");
        false
    });
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let plot @ [x, _, width, _] = rt.presented("usage-plot").unwrap().0;
    let tip @ [left, _, w, _] = rt.presented("usage-chart-tip").unwrap().0;
    assert!(
        left >= x - 0.5 && left + w <= x + width + 0.5,
        "plot {plot:?}, tip {tip:?}, right edges {} vs {}",
        x + width,
        left + w
    );
}

#[test]
fn the_glance_distinguishes_each_quota_window_and_its_own_reset() {
    let mut s = State::default();
    s.panel_cache.insert(
        USAGE_LIMITS.into(),
        json!({"groups":[
            {"id":"codex","name":"Codex","rows":[
                {"label":"5h","left":90,"reset":"1h"},
                {"label":"Weekly","left":18,"reset":"3d"}
            ]}
        ]}),
    );
    assert_eq!(
        widget_rows(&s),
        vec![
            ("Codex · Weekly".into(), "3d".into(), t("剩 {0}%", &["18"])),
            ("Codex · 5h".into(), "1h".into(), t("剩 {0}%", &["90"])),
        ]
    );
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn the_usage_widget_shares_device_filters_and_never_mixes_quota_sources() {
    let mut s = State {
        ready: true,
        fixture: true,
        ..State::default()
    };
    s.panel_cache.insert(
        "/computers".into(),
        json!({"computers": [
            {"id":"main"}, {"id":"mac","name":"Studio","online":true}
        ]}),
    );
    s.panel_cache.insert(
        USAGE_LIMITS.into(),
        json!({"groups":[
            {"id":"claude","name":"Claude","rows":[{"label":"5h","left":50}]}
        ]}),
    );
    s.turn_edge_computer(1);
    assert_eq!(widget_rows(&s)[0].0, "Studio");
    s.panel_cache.insert(s.edge_limits(), json!({"groups":[
        {"id":"codex","name":"Codex","rows":[{"label":"5h","left":65},{"label":"7d","left":15,"reset":"3d"}]},
        {"id":"claude","name":"Claude","rows":[{"label":"5h","left":3}]}
    ]}));
    s.usage_edge_hidden.push("claude".into());
    let rows = widget_rows(&s);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0],
        (
            "Codex · 7d".into(),
            "3d · Studio".into(),
            t("剩 {0}%", &["15"])
        )
    );
    assert_eq!(
        rows[1],
        ("Codex · 5h".into(), "Studio".into(), t("剩 {0}%", &["65"]))
    );
    s.usage_edge_hidden.clear();
    s.boot = json!({"team":{"admin":false,"user":"member"}});
    s.actions.clear();
    open_widget(&mut s);
    assert_eq!(s.edge_limits(), USAGE_LIMITS);
    assert_eq!(widget_rows(&s)[0].2, t("剩 {0}%", &["50"]));
    s.turn_edge_computer(1);
    assert!(s.usage_edge_computer.is_none());
    assert!(!s.actions.iter().any(
        |a| matches!(a, Action::ReadPanel(p) if p == "/computers" || p.contains("?computer="))
    ));
}

#[test]
fn antigravity_usage_shows_in_the_sidebar_and_keeps_unknown_bot_usage_unknown() {
    let date = Local::now().date_naive();
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    state.panel_cache.insert(
        USAGE_LIMITS.into(),
        json!({
            "groups":[{"id":"antigravity:0","name":"Antigravity · Gemini",
                "provider":"antigravity","color":"#4285F4",
                "rows":[{"label":"5 小时","left":23,"reset":"10 分钟后重置"}]}],
            "bars":[{"provider":"antigravity","left":23,"color":"#4285F4"}]
        }),
    );
    state.panel_cache.insert(USAGE_TODAY.into(), json!({"bots":[
            {"id":"agy","name":"Measured Bot","provider":"antigravity","tokens":282,"tokens_known":true},
            {"id":"old","name":"Old Bot","provider":"antigravity","tokens":0,"tokens_known":false}
        ]}));
    state.usage.peek = true;
    let mut rt = Runtime::new(
        state,
        crate::view::view,
        (1180.0, 800.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("usage-peek").is_some());
    // The sidebar groups windows under a shared card, unlike the full-width limits table.
    assert!(rt.find("usage-limit-antigravity:0").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some(t("剩 {0}%", &["23"]).as_str()))
    );

    rt.update(|s, _| {
            s.usage.peek = false;
            s.open_usage();
            s.usage.report = json!({"days":30,"priced":true,
                "totals":{"requests":1,"runs":1,"tokens":382,"cost":0.4},
                "daily":[
                    {"day":date.to_string(),"provider":"codex","tokens":100,"cost":0.4},
                    {"day":date.to_string(),"provider":"antigravity","tokens":282,"cost":null}
                ],
                "models":[
                    {"provider":"codex","model":"codex-fixture","requests":1,"tokens":100,"cost":0.4},
                    {"provider":"antigravity","model":"gemini-fixture","runs":1,"tokens":282,"cost":null}
                ]
            });
        });
    rt.frame(0.0);
    assert!(rt.find("usage-provider-antigravity").is_some());
    assert!(rt.find("usage-today-agy").is_some());
    assert!(rt.find("usage-today-old").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("282 Token"))
    );
    assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("—")));
    assert!(!chart_is_priced(&rt.state.usage.report));
    assert_eq!(
        columns(&rt.state.usage.report, date)
            .0
            .last()
            .unwrap()
            .values[3],
        282.0
    );
}

#[test]
fn today_moves_each_face_to_its_own_row_and_keeps_incomplete_totals_open() {
    for width in [320.0, 390.0, 860.0] {
        for reduced in [false, true] {
            let mut state = State {
                fixture: true,
                ready: true,
                ..State::default()
            };
            state.panel_cache.insert(
                USAGE_TODAY.into(),
                json!({"bots":[
                    {"id":"a","name":"Alpha","tokens":1200,"runs":2},
                    {"id":"b","name":"Beta","tokens":300,"runs":1},
                    {"id":"c","name":"Charlie","tokens":0,"runs":0}
                ]}),
            );
            let mut rt = Runtime::new(
                state,
                |s, cx| {
                    s.motion.observe(390.0, false, cx.is_reduced_motion());
                    today::<State>(s, &crate::theme::kit(false)).unwrap()
                },
                (width, 500.0),
                Env::new(false, 1.0),
            );
            rt.set_system_reduced_motion(reduced);
            rt.frame(0.0);
            let start = rt.presented("usage-today-avatar-b").unwrap().0;
            assert!(rt.find("usage-today-b").is_none());
            let toggle = "usage-today-toggle";
            tap(&mut rt, toggle);
            rt.frame(0.06);
            let during = rt.presented("usage-today-avatar-b").unwrap().0;
            rt.settle_all();
            rt.frame(0.0);
            let end = rt.presented("usage-today-avatar-b").unwrap().0;
            assert!(end[1] > start[1]);
            if reduced {
                assert_eq!(during, end);
            } else {
                assert!(
                    start[1] < during[1] && during[1] < end[1],
                    "{start:?} -> {during:?} -> {end:?}"
                );
            }
            for id in ["a", "b", "c"] {
                let [x, y, w, h] = rt.presented(&format!("usage-today-{id}")).unwrap().0;
                let [ax, ay, aw, ah] = rt.presented(&format!("usage-today-avatar-{id}")).unwrap().0;
                assert!(
                    ax >= x && ax + aw <= x + w && ay >= y && ay + ah <= y + h && x + w <= width
                );
            }
            tap(&mut rt, toggle);
            assert!(rt.find("usage-today-b").is_none());
            rt.update(|s, _| {
                s.panel_cache.get_mut(USAGE_TODAY).unwrap()["bots"][1]["tokens"] = Value::Null;
            });
            rt.frame(0.0);
            assert!(rt.find(toggle).is_none());
            assert!(rt.find("usage-today-b").is_some());
        }
    }
}

#[test]
fn opening_today_at_the_bottom_reveals_the_rows_without_another_swipe() {
    for size in [(320.0, 640.0), (390.0, 844.0), (1180.0, 800.0)] {
        let mut state = State::default();
        crate::fixtures::usage(&mut state);
        let mut rt = Runtime::new(state, crate::view::view, size, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.update(|_, tx| tx.scroll_into_view("usage-today"));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("usage-today-meter").is_some());
        tap(&mut rt, "usage-today-toggle");
        rt.settle_all();
        rt.frame(0.0);
        for key in [
            "usage-today-toggle",
            "usage-today-review",
            "usage-today-idle",
        ] {
            let [x, y, w, h] = rt.presented(key).unwrap().0;
            assert!(
                x >= 0.0 && y > 0.0 && x + w <= size.0 + 0.5 && y + h <= size.1 + 0.5,
                "{size:?} {key} at {x},{y} {w}x{h}"
            );
        }
        tap(&mut rt, "usage-today-toggle");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("usage-today-review").is_none());
        assert!(rt.find("usage-today-meter").is_some());
    }
}

#[test]
fn the_usage_rail_opens_a_live_widget_with_ranges_today_limits_and_chart() {
    let day = Local::now().date_naive().to_string();
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    state.panel_cache.insert(USAGE_TODAY.into(), json!({"bots": [{"id": "alpha", "name": "合成助手", "waiting": 1, "runs": 2, "tokens": 12000}]}));
    state.panel_cache.insert(USAGE_LIMITS.into(), json!({"groups": [{"id": "codex", "name": "Codex", "provider": "codex", "color": "#10A37F", "rows": [{"label": "5 小时", "left": 15, "reset": "10 分钟后重置"}]}]}));
    let mut rt = Runtime::new(
        state,
        crate::view::view,
        (1180.0, 800.0),
        Env::new(false, 1.0),
    );
    for _ in 0..4 {
        rt.frame(0.0);
    }
    tap(&mut rt, "usage-entry");
    rt.settle_all();
    rt.frame(0.);
    assert!(rt.find("island-pane-usage").is_some());
    assert!(rt.state.usage_shown());
    assert!(rt.state.panel.is_none());
    assert!(rt.find("usage-loading").is_some());
    for expected in ["/usage?days=30", USAGE_LIMITS, USAGE_TODAY] {
        assert!(
            rt.state
                .actions
                .iter()
                .any(|action| { matches!(action, Action::ReadPanel(path) if path == expected) })
        );
    }
    rt.update(move |state, _| {
            state.usage.report = json!({"days": 30, "priced": false,
                "totals": {"requests": 1, "tokens": 2500, "input": 1000, "cached": 500},
                "daily": [{"day": day, "provider": "codex", "tokens": 2500}],
                "models": [{"provider": "codex", "model": "fixture-model", "requests": 1, "tokens": 2500, "cost": null}],
                "computers": [{"id": null, "totals": {"tokens": 2000}},
                    {"id": "mac-1", "name": "Studio", "at": 0, "totals": {"tokens": 500}}]});
            state.usage.pending = false;
        });
    rt.frame(0.0);
    assert!(rt.find("usage-today-alpha").is_some());
    assert!(rt.find("usage-computer-0").is_some());
    assert!(rt.find("usage-computer-1").is_some());
    assert!(rt.find("usage-limit-codex-0").is_some());
    assert!(rt.find("usage-models").is_some());
    assert!(rt.find("usage-provider-codex").is_some());
    assert!(rt.find("usage-provider-claude").is_none());
    // The breakdown ranks the models, and by day lists each day that recorded something.
    assert!(rt.find("usage-model-0").is_some());
    rt.update_if(|_, tx| {
        tx.scroll_into_view("usage-by-day");
        false
    });
    rt.frame(0.0);
    tap(&mut rt, "usage-by-day");
    assert_eq!(rt.state.usage.breakdown, UsageBreakdown::Daily);
    assert!(rt.find("usage-model-0").is_none());
    let today = Local::now().date_naive();
    assert!(
        rt.find(&format!("usage-date-{}/{}", today.month(), today.day()))
            .is_some()
    );
    rt.update_if(|_, tx| {
        tx.scroll_into_view("usage-bar-29");
        false
    });
    rt.frame(0.0);
    tap(&mut rt, "usage-bar-29");
    assert_eq!(rt.state.usage.active_bar, Some(29));
    assert!(rt.find("usage-chart-tip").is_some());

    rt.update(|state, _| state.usage.report["scanning"] = json!(true));
    rt.frame(0.0);
    assert!(rt.find("usage-scanning").is_some());
    rt.update(|state, tx| {
        state.usage.error = Some("请求超时".into());
        tx.scroll_into_view("usage-error-retry");
    });
    rt.frame(0.0);
    assert!(rt.find("usage-scanning").is_none());
    assert!(rt.find("usage-models").is_some());
    tap(&mut rt, "usage-error-retry");
    assert!(rt.state.usage.error.is_none());
    assert!(
        matches!(rt.state.actions.last(), Some(Action::ReadPanel(path)) if path == "/usage?days=30")
    );

    rt.update_if(|_, tx| {
        tx.scroll_into_view("usage-range-7");
        false
    });
    rt.frame(0.);
    tap(&mut rt, "usage-range-7");
    assert_eq!(rt.state.usage.days, 7);
    assert!(
        matches!(rt.state.actions.last(), Some(Action::ReadPanel(path)) if path == "/usage?days=7")
    );
    assert!(rt.find("island-more-usage").is_none());
    assert!(rt.find("usage-page-usage").is_some() && rt.find("usage-page-storage").is_some());
    let (x, y) = rt.find("usage-widget-header").unwrap();
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    assert_eq!(
        rt.state.panel.as_deref(),
        Some(crate::view::island_dock::MENU)
    );
    assert!(rt.find("island-popout").is_some());
}

#[test]
fn a_held_unit_keeps_its_label_and_never_lands_in_the_adjacent_range() {
    for reduced in [false, true] {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.usage.report = json!({"priced": true});
        state.usage.unit = UsageUnit::Tokens;
        state.usage.days = 30;
        let mut rt = Runtime::new(
            state,
            |s, cx| {
                crate::view::lens::begin(s, cx.window_key());
                let k = crate::theme::kit(false);
                col()
                    .w_full()
                    .h_full()
                    .children(ranges(s, &k, 680.0))
                    .children(crate::view::lens::glass(s, &k, [0.; 2], 1.))
            },
            (920., 90.),
            Env::new(false, 1.),
        );
        rt.set_system_reduced_motion(reduced);
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let (x, y) = rt.find("usage-unit-tokens").unwrap();
        let (end, other_y) = rt.find("usage-range-7").unwrap();
        assert!((other_y - y).abs() < 2.);
        rt.pointer_down(x, y);
        rt.frame(0.);
        rt.frame(0.05);
        assert_eq!(rt.presented("tab-lens").unwrap().1, 1.);
        assert!(rt.find("selection-usage-ranges").is_some());
        rt.pointer_move(end, y);
        rt.frame(0.);
        assert_eq!(rt.state.usage.unit, UsageUnit::Tokens);
        rt.pointer_up(end, y);
        rt.frame(0.);
        assert_eq!(rt.state.usage.days, 30);
        assert_eq!(rt.state.usage.unit, UsageUnit::Cost);
    }
}

#[test]
fn unit_toggle_switches_cost_and_tokens_consistently_and_discloses_unpriced_tokens() {
    let day = Local::now().date_naive().to_string();
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    state.usage.report = json!({
        "days": 30,
        "priced": true,
        "totals": {"requests": 2, "runs": 1, "tokens": 3500, "cost": 2.5, "unpriced_tokens": 2500},
        "daily": [
            {"day": day, "provider": "codex", "tokens": 1000, "cost": 2.5},
            {"day": day, "provider": "antigravity", "tokens": 2500, "cost": null}
        ],
        "models": [
            {"provider": "codex", "model": "gpt-5", "requests": 2, "tokens": 1000, "cost": 2.5},
            {"provider": "antigravity", "model": "gemini-3", "runs": 1, "tokens": 2500, "cost": null}
        ]
    });
    assert!(!effective_priced(UsageUnit::Auto, &state.usage.report));
    assert!(effective_priced(UsageUnit::Cost, &state.usage.report));
    assert!(!effective_priced(UsageUnit::Tokens, &state.usage.report));

    let mut rt = Runtime::new(
        state,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .children(ranges(s, &k, 680.0))
                .child(panel(s, &k, 680.0))
        },
        (720.0, 900.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    // Auto with antigravity defaults to Token mode, hiding the priced unpriced-token note.
    assert!(rt.find("usage-unit").is_some());
    assert!(rt.find("usage-unpriced-note").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("3.5K"))
    );

    // Switching to Cost updates headline, chart, and discloses unpriced tokens.
    tap(&mut rt, "usage-unit-cost");
    assert_eq!(rt.state.usage.unit, UsageUnit::Cost);
    assert!(rt.find("usage-unpriced-note").is_some());
    let expected_note = t("另含 {0} 未计价 Token", &["2.5K"]);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("$2.50"))
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(expected_note.as_str()))
    );

    // Switching explicitly to Tokens flips headline & chart back and hides the cost note.
    tap(&mut rt, "usage-unit-tokens");
    assert_eq!(rt.state.usage.unit, UsageUnit::Tokens);
    assert!(rt.find("usage-unpriced-note").is_none());

    // When the report is unpriced, the Cost/Token toggle is hidden.
    rt.update(|s, _| s.usage.report["priced"] = json!(false));
    rt.frame(0.0);
    assert!(rt.find("usage-unit").is_none());
    assert!(!effective_priced(UsageUnit::Cost, &rt.state.usage.report));
}

#[test]
fn per_bot_breakdown_tab_renders_bot_rows_and_empty_state() {
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    state.usage.report = json!({
        "days": 30,
        "priced": true,
        "totals": {"requests": 7, "runs": 7, "tokens": 5200, "cost": 1.5},
        "per_bot": [
            {"bot_id": "b1", "bot_name": "研究员", "runs": 5, "tokens": 4000, "cost": 1.5, "unpriced_tokens": 0},
            {"bot_id": "b2", "bot_name": "免费助手", "runs": 2, "tokens": 1200, "cost": null, "unpriced_tokens": 1200}
        ]
    });
    let mut rt = Runtime::new(
        state,
        |s, _| {
            let k = crate::theme::kit(false);
            breakdown(s, true, &Currency::new(s), &k)
        },
        (600.0, 500.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    tap(&mut rt, "usage-by-bot");
    assert_eq!(rt.state.usage.breakdown, UsageBreakdown::Bots);
    assert!(rt.find("usage-bot-0").is_some());
    assert!(rt.find("usage-bot-1").is_some());
    let expected_runs = t("{0} 次", &["5"]);
    let expected_unpriced = t("{0} Token 未计价", &["1.2K"]);
    let all_text: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(all_text.contains(&"研究员".to_owned()), "{all_text:?}");
    assert!(all_text.contains(&expected_runs), "{all_text:?}");
    assert!(all_text.contains(&"$1.50".to_owned()), "{all_text:?}");
    assert!(all_text.contains(&expected_unpriced), "{all_text:?}");

    rt.update(|s, _| s.usage.report["per_bot"] = json!([]));
    rt.frame(0.0);
    assert!(rt.find("usage-bots-empty").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(tr("这段时间还没有 Bot 运行记录。").as_str()))
    );
}

#[test]
fn budget_card_renders_alerts_progress_and_inline_editor() {
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    state.usage.report = json!({
        "days": 30,
        "priced": true,
        "totals": {"requests": 1, "runs": 1, "tokens": 100, "cost": 8.5},
        "budget": {
            "daily_usd": 10.0,
            "monthly_usd": 150.0,
            "warn_percent": 80,
            "daily_spent_usd": 8.5,
            "monthly_spent_usd": 82.1,
            "daily_percent": 85,
            "monthly_percent": 55,
            "alert": "warning"
        }
    });
    let mut rt = Runtime::new(
        state,
        |s, _| budget_card(s, &crate::theme::kit(false), 600.0),
        (600.0, 500.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("usage-budget-alert").is_some());
    assert!(rt.find("usage-budget-daily").is_some());
    assert!(rt.find("usage-budget-monthly").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(tr("已接近设定的花费预算").as_str()))
    );

    rt.update(|s, _| s.usage.report["budget"]["alert"] = json!("exceeded"));
    rt.frame(0.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(tr("已超出设定的花费预算").as_str()))
    );

    tap(&mut rt, "usage-budget-edit");
    assert!(rt.state.usage.budget_editing);
    assert!(rt.find("usage-budget-form").is_some());
    assert!(
        rt.find("usage-budget-edit").is_none(),
        "header edit button should hide while editing to avoid duplicate Cancel"
    );
    assert!(rt.find("usage-budget-cancel").is_some());
    tap(&mut rt, "usage-budget-cancel");
    assert!(!rt.state.usage.budget_editing);
    assert!(rt.find("usage-budget-edit").is_some());

    tap(&mut rt, "usage-budget-edit");
    assert!(rt.state.usage.budget_editing);
    assert!(rt.find("usage-budget-form").is_some());
    let expected_daily_title = format!("{} (USD)", tr("每日预算"));
    let expected_monthly_title = format!("{} (USD)", tr("每月预算"));
    let editor_text: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        editor_text.contains(&expected_daily_title),
        "expected USD unit in daily budget label: {editor_text:?}"
    );
    assert!(
        editor_text.contains(&expected_monthly_title),
        "expected USD unit in monthly budget label: {editor_text:?}"
    );

    // Validation error on invalid amount.
    rt.update(|s, _| {
        s.edits.insert(BUDGET_DAILY_KEY.into(), TextEdit::new("-5"));
    });
    rt.frame(0.0);
    tap(&mut rt, "usage-budget-save");
    assert!(rt.state.usage.budget_error.is_some());
    assert!(rt.find("usage-budget-error").is_some());

    // Valid save dispatches Action::SaveUsageBudget.
    rt.update(|s, _| {
        s.edits.insert(BUDGET_DAILY_KEY.into(), TextEdit::new("15"));
        s.edits
            .insert(BUDGET_MONTHLY_KEY.into(), TextEdit::new("200"));
        s.edits.insert(BUDGET_WARN_KEY.into(), TextEdit::new("85"));
    });
    rt.frame(0.0);
    tap(&mut rt, "usage-budget-save");
    assert!(rt.state.usage.budget_busy);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::SaveUsageBudget {
            daily_usd: Some(d),
            monthly_usd: Some(m),
            warn_percent: 85
        }) if (*d - 15.0).abs() < 1e-6 && (*m - 200.0).abs() < 1e-6
    ));
}

#[test]
fn csv_export_button_dispatches_export_action() {
    let mut state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    state.usage.days = 30;
    state.usage.report = json!({
        "days": 30,
        "priced": true,
        "totals": {"requests": 1, "runs": 0, "tokens": 100, "cost": 0.1}
    });
    let mut rt = Runtime::new(
        state,
        |s, _| ranges(s, &crate::theme::kit(false), 760.0).unwrap(),
        (800.0, 120.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("usage-export-csv").is_some());
    tap(&mut rt, "usage-export-csv");
    assert!(rt.state.usage.export_busy);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::ExportUsageCsv { days: 30 })
    ));
}

#[test]
fn format_budget_input_preserves_small_positive_values_without_rounding_to_zero() {
    for small in [0.004, 0.005, 0.0005, 0.0099] {
        let formatted = format_budget_input(Some(small), "USD");
        assert_ne!(formatted, "0");
        assert!(!formatted.is_empty());
        let parsed = parse_optional_budget(&formatted)
            .expect("formatted small budget must parse back cleanly")
            .expect("small budget must remain Some");
        assert!((parsed - small).abs() < 1e-12, "{small} -> {formatted}");
    }
    assert_eq!(format_budget_input(Some(0.01), "USD"), "0.01");
    assert_eq!(format_budget_input(Some(0.5), "USD"), "0.5");
    assert_eq!(format_budget_input(Some(10.0), "USD"), "10");
    assert_eq!(format_budget_input(Some(10.25), "CNY"), "10.25");
    assert_eq!(format_budget_input(Some(1553.4), "JPY"), "1553");
    assert_eq!(format_budget_input(Some(1553.6), "JPY"), "1554");
    assert_eq!(format_budget_input(Some(0.25), "JPY"), "0.25");
    assert_eq!(format_budget_input(Some(0.0), "USD"), "");
    assert_eq!(format_budget_input(Some(-1.0), "USD"), "");
    assert_eq!(format_budget_input(None, "JPY"), "");
}

#[test]
fn budget_card_localizes_cny_and_jpy_prefill_validates_usd_bounds_and_dispatches_usd() {
    let mut cny_state = State {
        fixture: true,
        ready: true,
        boot: json!({
            "currency": "CNY",
            "rates": {"USD": 1.0, "JPY": 155.34, "CNY": 7.25}
        }),
        ..State::default()
    };
    cny_state.usage.report = json!({
        "days": 30,
        "priced": true,
        "totals": {"requests": 1, "runs": 1, "tokens": 100, "cost": 5.0},
        "budget": {
            "daily_usd": 10.0,
            "monthly_usd": 100.0,
            "warn_percent": 80,
            "daily_spent_usd": 5.0,
            "monthly_spent_usd": 20.0,
            "daily_percent": 50,
            "monthly_percent": 20,
            "alert": "none"
        }
    });
    let mut rt = Runtime::new(
        cny_state,
        |s, _| budget_card(s, &crate::theme::kit(false), 600.0),
        (600.0, 500.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    tap(&mut rt, "usage-budget-edit");
    assert_eq!(rt.state.edit(BUDGET_DAILY_KEY).text, "72.5");
    assert_eq!(rt.state.edit(BUDGET_MONTHLY_KEY).text, "725");
    let editor_text: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(editor_text.contains(&format!("{} (CNY)", tr("每日预算"))));
    assert!(editor_text.contains(&format!("{} (CNY)", tr("每月预算"))));

    // Reject values exceeding $1,000,000 USD equivalent client-side.
    rt.update(|s, _| {
        s.edits
            .insert(BUDGET_DAILY_KEY.into(), TextEdit::new("8000000"));
    });
    rt.frame(0.0);
    tap(&mut rt, "usage-budget-save");
    assert!(rt.state.usage.budget_error.is_some());
    assert!(!rt.state.usage.budget_busy);
    assert!(rt.state.actions.is_empty());

    // Reject tiny local values that underflow local_to_usd to 0.0.
    rt.update(|s, _| {
        s.edits
            .insert(BUDGET_DAILY_KEY.into(), TextEdit::new("1e-324"));
    });
    rt.frame(0.0);
    tap(&mut rt, "usage-budget-save");
    assert!(rt.state.usage.budget_error.is_some());
    assert!(rt.state.actions.is_empty());

    // Valid CNY amounts convert back to USD before dispatching SaveUsageBudget.
    rt.update(|s, _| {
        s.edits
            .insert(BUDGET_DAILY_KEY.into(), TextEdit::new("145"));
        s.edits
            .insert(BUDGET_MONTHLY_KEY.into(), TextEdit::new("725"));
        s.edits.insert(BUDGET_WARN_KEY.into(), TextEdit::new("75"));
    });
    rt.frame(0.0);
    tap(&mut rt, "usage-budget-save");
    assert!(rt.state.usage.budget_busy);
    assert!(matches!(
        rt.state.actions.last(),
        Some(Action::SaveUsageBudget {
            daily_usd: Some(d),
            monthly_usd: Some(m),
            warn_percent: 75
        }) if (*d - 20.0).abs() < 1e-6 && (*m - 100.0).abs() < 1e-6
    ));

    // JPY pre-fill rounds to 0 decimals matching Currency::format_amount without drift.
    let mut jpy_state = State {
        fixture: true,
        ready: true,
        boot: json!({
            "currency": "JPY",
            "rates": {"USD": 1.0, "JPY": 155.34, "CNY": 7.25}
        }),
        ..State::default()
    };
    jpy_state.usage.report = json!({
        "days": 30,
        "priced": true,
        "totals": {"requests": 1, "runs": 1, "tokens": 100, "cost": 5.0},
        "budget": {
            "daily_usd": 10.0,
            "monthly_usd": 100.0,
            "warn_percent": 80,
            "daily_spent_usd": 5.0,
            "monthly_spent_usd": 20.0,
            "daily_percent": 50,
            "monthly_percent": 20,
            "alert": "none"
        }
    });
    let mut jpy_rt = Runtime::new(
        jpy_state,
        |s, _| budget_card(s, &crate::theme::kit(false), 600.0),
        (600.0, 500.0),
        Env::new(false, 1.0),
    );
    jpy_rt.frame(0.0);
    tap(&mut jpy_rt, "usage-budget-edit");
    assert_eq!(jpy_rt.state.edit(BUDGET_DAILY_KEY).text, "1553");
    assert_eq!(jpy_rt.state.edit(BUDGET_MONTHLY_KEY).text, "15534");
    let jpy_text: Vec<String> = jpy_rt
        .elements()
        .into_iter()
        .filter_map(|e| e.text)
        .collect();
    assert!(jpy_text.contains(&format!("{} (JPY)", tr("每日预算"))));
    assert!(jpy_text.contains(&format!("{} (JPY)", tr("每月预算"))));
}

#[test]
fn storage_backup_renders_link_on_desktop_without_space_folder_read_and_inline_on_mobile() {
    // Desktop renders storage_backup_link and opens storage::PAGE with path: None. What the
    // page reads when it opens is the build's hooks' to say.
    let desktop = State {
        fixture: true,
        ready: true,
        panel: Some("usage".into()),
        ..State::default()
    };
    let mut desktop_rt = Runtime::new(
        desktop,
        |s, _| storage_backup_for(s, &crate::theme::kit(false), false),
        (360.0, 240.0),
        Env::new(false, 1.0),
    );
    desktop_rt.frame(0.0);
    assert!(desktop_rt.find("usage-storage-backup-link").is_some());
    assert!(desktop_rt.find("backup-section").is_none());
    tap(&mut desktop_rt, "usage-open-storage");
    assert_eq!(
        desktop_rt.state.panel.as_deref(),
        Some(super::super::storage::PAGE)
    );

    // Mobile keeps rendering backup_section_in inline.
    let mobile = State {
        fixture: true,
        ready: true,
        panel: Some("usage".into()),
        ..State::default()
    };
    let mut mobile_rt = Runtime::new(
        mobile,
        |s, _| storage_backup_for(s, &crate::theme::kit(false), true),
        (360.0, 400.0),
        Env::new(false, 1.0),
    );
    mobile_rt.frame(0.0);
    assert!(mobile_rt.find("backup-section").is_some());
    assert!(mobile_rt.find("usage-storage-backup-link").is_none());
}

#[test]
fn limit_list_fits_long_russian_remaining_percentage_without_clipping() {
    fn ru_remaining_template() -> String {
        let ru_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../shared/locales/ru.json");
        let ru: Value = serde_json::from_slice(&std::fs::read(&ru_path).unwrap()).unwrap();
        ru["ui"]["剩 {0}%"]
            .as_str()
            .expect("missing Russian translation for remaining percentage")
            .to_owned()
    }

    let expected = ru_remaining_template().replace("{0}", "100");
    let k = crate::theme::kit(false);
    let figure_font = tnum(font(&k, 13.0, 500.0));
    let (measured_w, measured_h) = rune::text::measure(&expected, &[], figure_font, None);

    let mut rt = Runtime::new(
        State::default(),
        |_, _| {
            let groups = vec![json!({
                "id": "codex",
                "name": "Codex",
                "provider": "codex",
                "rows": [
                    {"label": "5h", "used": 0, "left": 100}
                ]
            })];
            let k = crate::theme::kit(false);
            let template = ru_remaining_template();
            limit_list_with(&groups, &k, 520.0, |pct| template.replace("{0}", pct))
        },
        (520.0, 200.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    let label_el = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(expected.as_str()))
        .unwrap_or_else(|| panic!("missing Russian remaining label {expected:?}"));
    assert!(
        label_el.rect[2] + 0.5 >= measured_w,
        "remaining label {expected:?} clipped: rect_w={} < measured_w={measured_w}",
        label_el.rect[2]
    );
    assert!(
        label_el.rect[3] <= measured_h * 1.5,
        "remaining label {expected:?} wrapped onto multiple lines: rect_h={} vs measured_h={measured_h}",
        label_el.rect[3]
    );
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
}

/// A team whose departments used tokens, through the edition's usage hook.
struct Departments;
impl crate::hooks::SessionHooks for Departments {}
impl crate::hooks::NavigationHooks for Departments {}
impl crate::hooks::RuntimeHooks for Departments {}
impl crate::hooks::DecoratorHooks for Departments {
    fn department_usage(&self, _s: &State) -> Option<crate::hooks::DepartmentUsage> {
        Some((vec![(0, "Sales".into(), 3_700_000)], 0, false))
    }
}
impl crate::hooks::ClientHooks for Departments {
    fn session(&self) -> &dyn crate::hooks::SessionHooks {
        self
    }
    fn navigation(&self) -> &dyn crate::hooks::NavigationHooks {
        self
    }
    fn decorators(&self) -> &dyn crate::hooks::DecoratorHooks {
        self
    }
    fn runtime(&self) -> &dyn crate::hooks::RuntimeHooks {
        self
    }
}

#[test]
fn an_empty_own_report_says_nothing_above_the_departments_that_used_tokens() {
    let render = |hooks: Option<std::sync::Arc<dyn crate::hooks::ClientHooks>>| {
        let mut state = State::default();
        if let Some(hooks) = hooks {
            state.hooks = hooks;
        }
        state.usage.report = json!({"totals": {"requests": 0, "runs": 0}});
        let mut rt = Runtime::new(
            state,
            |s, _| panel(s, &crate::theme::kit(false), 480.0),
            (520.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        (
            rt.find("usage-empty").is_some(),
            rt.find("usage-departments").is_some(),
        )
    };
    assert_eq!(render(None), (true, false));
    assert_eq!(
        render(Some(std::sync::Arc::new(Departments))),
        (false, true)
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(96))]

    /// Chart axis `ceiling(peak)` is always finite, strictly positive, and `>= peak`,
    /// and `format_budget_input` never collapses any positive budget down to `"0"` and
    /// round-trips through `parse_optional_budget`.
    #[test]
    fn usage_chart_ceiling_bounds_peak_and_budget_formatting_round_trips(
        peak in 0.0f64..1e9,
        budget in 0.0001f64..100_000.0,
    ) {
        let top = ceiling(peak);
        proptest::prop_assert!(top.is_finite() && top > 0.0);
        proptest::prop_assert!(top >= peak);

        let formatted = format_budget_input(Some(budget), "USD");
        proptest::prop_assert!(!formatted.is_empty() && formatted != "0");
        let parsed = parse_optional_budget(&formatted)
            .expect("formatted budget parses")
            .expect("positive budget stays Some");
        proptest::prop_assert!((parsed - budget).abs() <= 0.01);
    }
}
