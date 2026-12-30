use super::*;

#[test]
fn filtering_hides_unmatched_repositories_without_hiding_errors_or_changing_coverage() {
    let repos = ["org/a".into(), "org/b".into(), "org/c".into()];
    let mut reply = json!({"projects":[
        {"repo":"org/a","status":"ok","updates":[{"subject":"Release","number":1}]},
        {"repo":"org/b","status":"ok","updates":[]},
        {"repo":"org/c","status":"unauthorized"}
    ]});
    let (received, found) = project_cards(&repos, &reply, PrFilter::All, "release");
    assert_eq!(received, 3);
    assert_eq!(found.len(), 2);
    assert!(found[0]["p"]["fold"].is_null());
    assert_eq!(found[1]["c"][0]["t"], "text");
    reply["projects"].as_array_mut().unwrap().pop();
    assert_eq!(
        project_cards(&repos, &reply, PrFilter::All, "not-found"),
        (2, Vec::new())
    );
    let (_, restored) = project_cards(&repos, &reply, PrFilter::All, "");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0]["p"]["fold"], "org/a");
}

#[test]
fn widget_clear_controls_stay_inside_their_own_search_fields() {
    let mut s = State::default();
    for edit in s
        .connector_widgets
        .pr_query
        .iter_mut()
        .chain(&mut s.connector_widgets.query)
    {
        *edit = rune::TextEdit::new("example");
    }
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .gap(8.)
                .child(pr_search_box(s, &k, "github"))
                .child(pr_search_box(s, &k, "team-github"))
                .children(notion(s, &k, "personal", "notion").0)
                .children(notion(s, &k, "group", "team-notion").0)
        },
        (264., 370.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    for name in ["github-pr-search", "notion-search"] {
        for suffix in ["-team", ""] {
            let key = format!("{name}-clear{suffix}");
            let [x, _, w, _] = rt.presented(&format!("{name}{suffix}")).unwrap().0;
            let [cx, _, cw, _] = rt.presented(&key).unwrap().0;
            assert!(cx >= x && cx + cw <= x + w, "{key} outside search");
            let (mx, my) = rt.find(&key).unwrap();
            rt.pointer_move(mx, my);
            rt.frame(0.);
            assert_eq!(
                rt.elements()
                    .iter()
                    .find(|e| e.key.as_deref() == Some(&key))
                    .unwrap()
                    .fill
                    .a,
                0.
            );
            rt.pointer_down(mx, my);
            rt.pointer_up(mx, my);
            rt.frame(0.);
            assert!(rt.find(&key).is_none());
            if !suffix.is_empty() {
                assert!(rt.find(&format!("{name}-clear")).is_some());
            }
        }
    }
}

#[test]
fn search_stays_visible_on_long_feeds_but_can_scroll_away_in_a_short_pane() {
    for height in [160.0, 380.0] {
        let mut s = State::default();
        crate::fixtures::github_widget(&mut s);
        let mut rt = rune::Runtime::new(
            s,
            |s, cx| {
                let (w, h) = cx.window_size();
                col().w_full().h_full().padding(12.0).child(body(
                    s,
                    &crate::theme::kit(false),
                    "fixture-github",
                    "github",
                    [w, h],
                ))
            },
            (300.0, height),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let top = |rt: &rune::Runtime<State>, key: &str| rt.presented(key).unwrap().0[1];
        let search = top(&rt, "github-pr-search");
        let card = top(&rt, "widget-card-r.0");
        rt.wheel(150.0, height - 32.0, -90.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(top(&rt, "widget-card-r.0") < card);
        assert_eq!(top(&rt, "github-pr-search") == search, height > 200.0);
    }
}

#[test]
fn pr_rows_follow_repository_page_scope_filter_and_feed_updates() {
    let mut s = State::default();
    for (path, subject) in [
        ("page1", "First"),
        ("page2", "Second"),
        (TEAM_FEED, "Shared"),
    ] {
        s.panel_cache.insert(
            path.into(),
            json!({"projects":[{"repo":"org/app","status":"ok",
                "updates":[{"number":7,"subject":subject}]}]}),
        );
    }
    let picked = ["org/app".to_owned()];
    let show = |s: &State, idx, path: &str| {
        let view = project_stack(s, idx, path, &picked, &s.panel_cache[path]);
        // Reading the same rows twice does not replace the borrowed tree.
        let same = project_stack(s, idx, path, &picked, &s.panel_cache[path]);
        assert!(std::ptr::eq(&*view, &*same));
        view.stack["c"][0]["c"][0]["c"][0]["p"]["title"].clone()
    };
    assert_eq!(show(&s, 0, "page1"), "First");
    assert_eq!(show(&s, 0, "page2"), "Second");
    assert_eq!(show(&s, 1, TEAM_FEED), "Shared");
    s.connector_widgets.pr_query[0] = rune::TextEdit::new("unknown");
    assert!(show(&s, 0, "page2").is_null());
    assert_eq!(show(&s, 1, TEAM_FEED), "Shared");
    s.connector_widgets.pr_query[0] = rune::TextEdit::default();
    s.connector_widgets.pr_filter[0] = PrFilter::Merged;
    assert!(show(&s, 0, "page2").is_null());
    s.connector_widgets.pr_filter[0] = PrFilter::All;
    assert_eq!(show(&s, 0, "page2"), "Second");
    s.panel_cache["page2"]["projects"][0]["updates"][0]["subject"] = json!("Revised");
    assert_eq!(show(&s, 0, "page2"), "Revised");
    trim_for_background(&mut s);
    assert!(
        s.connector_widgets
            .pr_cards
            .iter()
            .all(|slot| slot.borrow().is_none())
    );
}

#[test]
fn pr_rows_ignore_other_panels_but_follow_each_feed_write() {
    let mut s = State::default();
    let picked = ["org/app".to_owned()];
    let feed = |subject: &str| {
        json!({"projects":[{"repo":"org/app","status":"ok",
            "updates":[{"number":7,"subject":subject}]}]})
    };
    for (idx, path) in ["personal", TEAM_FEED].into_iter().enumerate() {
        let render = |s: &State, expected: &str| {
            let feed = project_stack(s, idx, path, &picked, &s.panel_cache[path]);
            assert_eq!(feed.stack["c"][0]["c"][0]["c"][0]["p"]["title"], expected);
            s.connector_widgets.pr_cards[idx]
                .borrow()
                .as_ref()
                .unwrap()
                .revision
        };
        s.panel_cache.insert(path.into(), feed("Initial"));
        let first = render(&s, "Initial");
        s.panel_cache.insert(CALENDAR.into(), json!({}));
        s.panel_cache[CALENDAR]["events"] = json!([]);
        s.panel_cache.retain(|key, _| key != CALENDAR);
        assert_eq!(render(&s, "Initial"), first);
        s.panel_cache.insert(path.into(), feed("Updated"));
        assert_ne!(render(&s, "Updated"), first);
        *s.panel_cache.entry(path.into()).or_default() = feed("Edited");
        render(&s, "Edited");
        s.panel_cache.remove(path);
        s.panel_cache.insert(path.into(), feed("Reopened"));
        render(&s, "Reopened");
        for (_, value) in &mut s.panel_cache {
            *value = feed("Bulk edit");
        }
        render(&s, "Bulk edit");
    }
}

#[test]
fn a_new_directory_drops_revoked_feeds_and_their_late_replies() {
    let mut s = State::default();
    s.repositories.chosen = vec!["org/a".into(), "org/b".into()];
    s.panel_cache
        .insert(REPOS.into(), json!([{"name":"org/a"}, {"name":"org/b"}]));
    let old = updates_path(&s, "github").unwrap();
    s.panel_cache.insert(old.clone(), json!({"projects":[]}));
    s.panel_cache
        .insert(TEAM_FEED.into(), json!({"projects":[]}));
    s.connector_widgets
        .reading
        .extend([old.clone(), REPOS.into()]);
    answer(
        &mut s,
        REPOS.into(),
        Ok(json!([{"name":"org/b"}, {"name":"org/c"}])),
    );
    assert_eq!(
        updates_path(&s, "github").as_deref(),
        Some("/project-updates?repos=org%2Fb")
    );
    assert!(!s.panel_cache.contains_key(&old));
    answer(
        &mut s,
        old.clone(),
        Ok(json!({"projects":[{"repo":"org/a"}]})),
    );
    assert!(!s.panel_cache.contains_key(&old));
    assert!(s.panel_cache.contains_key(TEAM_FEED));
    let path = updates_path(&s, "github").unwrap();
    s.panel_cache.insert(path.clone(), json!({"projects":[]}));
    s.connector_widgets.reading.insert(path.clone());
    answer(
        &mut s,
        path.clone(),
        Ok(json!({"_connector_error":true, "error":"Forbidden", "status":403})),
    );
    assert_eq!(s.panel_cache.get(&path).unwrap()["status"], 403);
}

#[test]
fn github_poll_uses_current_grants_in_saved_order_when_due() {
    for (grants, expected) in [
        (json!([]), None),
        (json!([{"name":"x/a"}]), Some("x%2Fa")),
        (json!([{"name":"x/b"}]), Some("x%2Fb")),
        (
            json!([{"name":"x/a"},{"name":"x/b"},{"name":"x/b"}]),
            Some("x%2Fb%2Cx%2Fa"),
        ),
    ] {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        s.repositories.chosen = vec!["x/b".into(), "x/a".into()];
        s.repositories.pr_count = Some(20);
        let now = Instant::now();
        s.connector_widgets.read_at[APP_GITHUB][0] = Some(now);
        s.connector_widgets.in_view[APP_GITHUB][0] = true;
        assert_eq!(poll_one(&mut s, "github", now, true, true), Some(EVERY));
        assert!(s.actions.is_empty());
        s.panel_cache.insert(REPOS.into(), grants);
        let paths: HashSet<_> = expected
            .into_iter()
            .map(|repos| format!("/project-updates?repos={repos}&count=20"))
            .collect();
        poll_one(&mut s, "github", now + EVERY, true, true);
        assert_eq!(s.connector_widgets.reading, paths);
    }
}

#[test]
fn repository_menu_keeps_keyboard_focus_and_updates_disabled_rows_at_the_limit() {
    let mut s = State::default();
    crate::fixtures::github_repositories(&mut s);
    s.panel_cache.insert(
        REPOS.into(),
        (0..1000)
            .map(|i| json!({"name": format!("org/app-{i:04}")}))
            .collect(),
    );
    s.repositories.chosen = (1..LIMIT).map(|i| format!("org/app-{i:04}")).collect();
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .size(320., 480.)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(menu(s, &k).unwrap().build(&k))
        },
        (320., 480.),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.);
    rt.update(|_, tx| tx.focus("repository-org/app-0000", true));
    rt.frame(0.);
    rt.update(|s, _| {
        s.panel_cache.insert(CALENDAR.into(), json!({}));
    });
    rt.frame(0.);
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.);
    assert_eq!(rt.state.repositories.chosen.len(), LIMIT);
    let disabled = |rt: &rune::Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("repository-org/app-0008"))
            .unwrap()
            .disabled
    };
    assert!(disabled(&rt));
    rt.update(|s, _| s.repositories.chosen.clear());
    rt.frame(0.);
    assert!(!disabled(&rt));
}

#[test]
fn refreshed_pr_rows_show_the_new_subject_and_open_the_new_pull() {
    let mut s = State::default();
    crate::fixtures::github_widget(&mut s);
    let path = updates_path(&s, "github").unwrap();
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            body(
                s,
                &crate::theme::kit(false),
                "fixture-github",
                "github",
                [360., 480.],
            )
        },
        (360., 480.),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.);
    rt.update(|s, _| {
        let pr = &mut s.panel_cache.get_mut(&path).unwrap()["projects"][0]["updates"][0];
        pr["subject"] = json!("Updated PR");
        pr["number"] = json!(801);
    });
    rt.frame(0.);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Updated PR"))
    );
    crate::view::market::tests::tap(&mut rt, "widget-row-r.0.0.0");
    assert!(pull::path(rt.state.connector_widgets.pull.as_ref().unwrap()).ends_with("&number=801"));
}

#[test]
fn large_connector_lists_mount_on_demand_and_keep_the_full_quote() {
    let mut s = State {
        fixture: true,
        ..State::default()
    };
    crate::fixtures::github_widget(&mut s);
    let feed = updates_path(&s, "github").unwrap();
    let project = &mut s.panel_cache.get_mut(&feed).unwrap()["projects"][0];
    project["updates"] = (1..=100)
        .map(|i| json!({"number": i, "subject": format!("Change {i}")}))
        .collect();
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            col().w_full().h_full().child(body(
                s,
                &crate::theme::kit(false),
                "fixture-github",
                "github",
                [360.0, 480.0],
            ))
        },
        (320.0, 480.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("widget-row-r.0.0.0").is_some());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Change 100"))
    );
    let quote = crate::view::widget::markdown(&cards(&rt.state, "github")[0]);
    assert!(quote.contains("Change 100"));
    rt.update(|_, tx| tx.scroll_into_view("widget-slot-r.0.0.99"));
    crate::view::market::tests::tap(&mut rt, "widget-row-r.0.0.99");
    assert!(pull::path(rt.state.connector_widgets.pull.as_ref().unwrap()).ends_with("&number=100"));
}

#[test]
fn a_pr_row_says_the_one_most_pressing_thing_about_it() {
    let stands = |names: &[&str]| {
        let labels: Vec<Value> = names.iter().map(|name| json!({"label": name})).collect();
        let pr = json!({"number": 7, "subject": "修登录", "labels": labels});
        let row = pull_row("org/app", false, &pr).unwrap();
        assert_eq!(row["p"]["title"], "修登录");
        assert_eq!(row["p"]["notes"][1], json!(["#7", ""]));
        row["p"]["notes"][0].clone()
    };
    // What is wrong comes before what is pending, whatever order GitHub's labels are in.
    assert_eq!(
        stands(&["开放中", "待审阅", "有合并冲突", "检查失败"]),
        json!(["检查失败", "danger"])
    );
    assert_eq!(
        stands(&["开放中", "检查通过", "待审阅"]),
        json!(["待审阅", ""])
    );
    // Good news does not hide that the PR still cannot be merged.
    assert_eq!(
        stands(&["开放中", "检查通过", "审阅通过", "合并受限"]),
        json!(["合并受限", ""])
    );
    // What nobody reported is not worth a word.
    assert_eq!(
        stands(&["开放中", "检查未报告", "审阅未报告"]),
        json!(["开放中", ""])
    );
    assert_eq!(stands(&["草稿", "检查通过"]), json!(["草稿", ""]));
    assert_eq!(stands(&["草稿", "检查失败"]), json!(["检查失败", "danger"]));
    // Once merged, its checks and reviews are history.
    assert_eq!(
        stands(&["已合并", "检查失败", "要求修改"]),
        json!(["已合并", ""])
    );
}

#[test]
fn notion_shows_every_shelf_under_its_name_and_a_search_as_one_list() {
    let page =
        |title: &str| json!({"title": title, "url": "https://www.notion.so/p", "icon": "📊"});
    let shelves = json!({"sections": [
        {"label": "私人", "pages": [page("周报"), page("计划")]},
        {"label": "共享", "pages": []},
    ]});
    let cards = page_cards(&shelves);
    assert_eq!(cards.len(), 1, "an empty shelf has no card");
    assert_eq!(cards[0]["p"]["title"], "私人");
    assert_eq!(cards[0]["c"][0]["c"][0]["p"]["title"], "📊 周报");
    let found = page_cards(&json!({"pages": [{"title": "周报", "icon": "https://x/i.png"}]}));
    assert_eq!(found[0]["p"]["title"], Value::Null);
    assert_eq!(found[0]["c"][0]["c"][0]["p"]["title"], "周报");
}

#[test]
fn a_repository_goes_by_its_own_name_unless_two_chosen_share_it() {
    let picked = ["a/app".to_owned(), "b/app".to_owned(), "a/site".to_owned()];
    assert_eq!(short("a/site", &picked), "site");
    assert_eq!(short("a/app", &picked), "a/app");
}

#[test]
fn pr_filter_keeps_only_prs_in_its_state() {
    let pr = |labels: &[&str]| {
        json!({
            "number": 1,
            "subject": "t",
            "labels": labels.iter().map(|l| json!({"label": l})).collect::<Vec<_>>()
        })
    };
    let merged = pr(&["已合并", "检查失败"]);
    let open = pr(&["开放中", "待审阅"]);
    let draft = pr(&["草稿", "检查未报告"]);
    let closed = pr(&["已关闭"]);
    // Labels arrive in the owner's language.
    let open_en = pr(&[t_server("开放中").as_str()]);
    let all = [&merged, &open, &draft, &closed];
    for item in all {
        assert!(PrFilter::All.matches(item));
    }
    for (filter, only) in [
        (PrFilter::Merged, &merged),
        (PrFilter::Open, &open),
        (PrFilter::Draft, &draft),
        (PrFilter::Closed, &closed),
    ] {
        for item in all {
            assert_eq!(filter.matches(item), std::ptr::eq(item, only), "{filter:?}");
        }
    }
    assert!(PrFilter::Open.matches(&open_en));
}

#[test]
fn pr_row_appends_tracked_bot_note_when_bot_is_on_duty() {
    let following = json!({
        "number": 12,
        "subject": "Fix flaky CI",
        "labels": [{"label": "开放中"}, {"label": "检查失败"}],
        "tracked_by": [
            {"bot_id": "b1", "bot_name": "DevBot", "thread_id": "t1", "following": true, "working": false}
        ]
    });
    let row = pull_row("org/app", false, &following).unwrap();
    assert_eq!(row["p"]["notes"][2], json!(["DevBot 跟进中", ""]));

    let passive = json!({
        "number": 13,
        "subject": "Docs",
        "labels": [{"label": "开放中"}],
        "tracked_by": [
            {"bot_id": "b2", "bot_name": "DocBot", "thread_id": "t2", "following": false, "working": false}
        ]
    });
    let row = pull_row("org/app", false, &passive).unwrap();
    assert_eq!(row["p"]["notes"][2], json!(["DocBot", ""]));
}

#[test]
fn pull_files_routes_are_read_by_connector_widget_without_triggering_no_card() {
    for path in [
        "/project-updates/pull/files?repo=org%2Fdemo&number=7&page=1",
        "/team/project-updates/pull/files?repo=org%2Fdemo&number=7&page=2",
    ] {
        assert!(reads(path), "{path}");
        assert!(pull::files_reads(path), "{path}");
        assert!(
            !pull::reads(path),
            "404 on /files must never match pull::reads or set no_card: {path}"
        );
    }
}

#[test]
fn dev_overview_strip_renders_and_jumps_to_bot_or_opens_pr() {
    assert!(reads(DEV_OVERVIEW));
    assert!(reads("/team/dev-overview"));
    let mut s = State {
        developer: true,
        ready: true,
        backend_session: Some(1),
        bots: vec![
            json!({"id": "b1", "name": "Alpha"}),
            json!({"id": "b2", "name": "Beta"}),
        ],
        selected: Some("b1".into()),
        ..State::default()
    };
    assert!(sync_dev_overview(&mut s, "github"));
    assert!(s.dev_overview[0].loading);
    assert!(!s.dev_overview[1].loading);
    assert!(s.actions.iter().any(|a| match a {
        Action::Scoped { action, .. } => {
            matches!(action.as_ref(), Action::ReadPanel(p) if p == DEV_OVERVIEW)
        }
        Action::ReadPanel(p) => p == DEV_OVERVIEW,
        _ => false,
    }));
    // Second sync while loading is a no-op.
    assert!(!sync_dev_overview(&mut s, "github"));

    answer(
        &mut s,
        DEV_OVERVIEW.into(),
        Ok(json!({
            "bots": [
                {
                    "bot_id": "b2",
                    "name": "Beta",
                    "status": "running",
                    "thread_id": "t-beta",
                    "repo": "acme/app",
                    "branch": "feat/overview",
                    "pr": {
                        "repo": "acme/app",
                        "number": 99,
                        "url": "https://github.com/acme/app/pull/99",
                        "following": true
                    }
                }
            ],
            "summary": {"running": 1, "waiting_approval": 0, "failed": 0, "idle": 1, "tracked_prs": 1}
        })),
    );
    assert!(!s.dev_overview[0].loading);
    assert!(
        !sync_dev_overview(&mut s, "github"),
        "15s TTL prevents immediate refetch"
    );

    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            dev_overview_strip(s, &k, "fixture-github", "github").unwrap_or_else(col)
        },
        (400.0, 260.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("dev-overview-strip").is_some());

    // Clicking bot row switches to b2 and thread t-beta.
    let (bx, by) = rt.find("dev-overview-bot-b2").unwrap();
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.0);
    assert_eq!(rt.state.selected.as_deref(), Some("b2"));
    assert_eq!(rt.state.thread.as_deref(), Some("t-beta"));

    // Clicking #99 PR badge opens PR card (or falls back to OpenUrl when no_card is set).
    let (px, py) = rt.find("dev-overview-pr-b2-99").unwrap();
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    rt.frame(0.0);
    assert!(rt.state.connector_widgets.pull.is_some());
}

/// The Bot Status card: its title folds it, a working Bot spins where an idle one shows a dot,
/// and the PRs a working Bot is on take turns at the row's right end.
#[test]
fn bot_status_folds_spins_while_working_and_takes_turns_through_its_prs() {
    let mut s = State {
        developer: true,
        ..State::default()
    };
    let pr = |n: u64| json!({"repo": "acme/app", "number": n});
    s.dev_overview[0].data = Some(json!({
        "bots": [
            {"bot_id": "b1", "name": "Alpha", "status": "running", "pr": pr(7),
             "prs": [pr(7), pr(8)]},
            {"bot_id": "b2", "name": "Beta", "status": "idle", "pr": pr(5)}
        ],
        "summary": {"running": 1, "idle": 1}
    }));
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            dev_overview_strip(s, &k, "fixture-github", "github").unwrap_or_else(col)
        },
        (400.0, 260.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("dev-overview-working-b1").is_some());
    assert!(
        rt.find("dev-overview-working-b2").is_none(),
        "idle keeps its dot"
    );
    // Beta's one PR stands still; Alpha's two take turns in one clipped slot.
    assert!(rt.find("dev-overview-pr-b2-5").is_some());
    assert!(rt.find("dev-overview-prs-b2").is_none());
    let slot = rt.find("dev-overview-prs-b1").expect("turns");
    assert!(rt.find("dev-overview-pr-b1-8").is_some());
    assert!(rt.find("dev-overview-pr-b1-7-again").is_some());
    // First #7 is in the slot, a turn later #8 slid into its place.
    let press = |rt: &mut rune::Runtime<State>, at: f64| {
        rt.frame(at);
        rt.state.connector_widgets.pull = None;
        rt.pointer_down(slot.0, slot.1);
        rt.pointer_up(slot.0, slot.1);
        rt.frame(at);
        rt.state.connector_widgets.pull.as_ref().map(pull::path)
    };
    let opened = |n: u64| Some(format!("/project-updates/pull?repo=acme%2Fapp&number={n}"));
    assert_eq!(press(&mut rt, 0.5), opened(7));
    assert_eq!(
        press(&mut rt, f64::from(PR_HOLD + PR_SLIDE) + 1.0),
        opened(8)
    );

    // The title folds the rows away and opens them again.
    let fold = rt.find("dev-overview-fold").unwrap();
    rt.pointer_down(fold.0, fold.1);
    rt.pointer_up(fold.0, fold.1);
    rt.frame(10.0);
    assert!(rt.find("dev-overview-bot-b1").is_none());
    assert!(rt.find("dev-overview-fold").is_some());
    rt.pointer_down(fold.0, fold.1);
    rt.pointer_up(fold.0, fold.1);
    rt.frame(10.0);
    assert!(rt.find("dev-overview-bot-b1").is_some());
}

#[test]
fn a_turn_holds_each_pr_then_slides_to_the_next() {
    let stops = pr_turns(2);
    assert_eq!(stops.first(), Some(&[0.0, 0.0]));
    assert_eq!(stops.last(), Some(&[1.0, 1.0]));
    assert!(
        stops
            .windows(2)
            .all(|w| w[0][0] <= w[1][0] && w[0][1] <= w[1][1])
    );
    // Held on the second PR (half the slide) most of the second half.
    assert!(stops.contains(&[0.5, 0.5]));
    assert_eq!(
        bot_prs(&json!({"pr": {"repo": "a/b", "number": 3}})).len(),
        1
    );
    assert!(bot_prs(&json!({"pr": null, "prs": []})).is_empty());
}

#[test]
fn team_github_routes_dev_overview_to_team_endpoint_and_separate_cache() {
    let team_path = at("team-github", DEV_OVERVIEW);
    assert_eq!(team_path, "/team/dev-overview");
    assert!(reads(&team_path));

    let mut s = State {
        developer: true,
        ready: true,
        backend_session: Some(1),
        bots: vec![
            json!({"id": "personal-bot", "name": "PersonalBot"}),
            json!({"id": "team-bot", "name": "TeamBot"}),
        ],
        ..State::default()
    };

    assert!(sync_dev_overview(&mut s, "github"));
    assert!(sync_dev_overview(&mut s, "team-github"));
    assert!(s.dev_overview[0].loading);
    assert!(s.dev_overview[1].loading);
    let has_read = |actions: &[Action], target: &str| {
        actions.iter().any(|a| match a {
            Action::Scoped { action, .. } => {
                matches!(action.as_ref(), Action::ReadPanel(p) if p == target)
            }
            Action::ReadPanel(p) => p == target,
            _ => false,
        })
    };
    assert!(has_read(&s.actions, "/dev-overview"));
    assert!(has_read(&s.actions, "/team/dev-overview"));

    answer(
        &mut s,
        "/dev-overview".into(),
        Ok(json!({
            "bots": [{"bot_id": "personal-bot", "name": "PersonalBot", "status": "running"}],
            "summary": {"running": 1, "waiting_approval": 0, "failed": 0}
        })),
    );
    answer(
        &mut s,
        "/team/dev-overview".into(),
        Ok(json!({
            "bots": [{"bot_id": "team-bot", "name": "TeamBot", "status": "waiting_approval"}],
            "summary": {"running": 0, "waiting_approval": 1, "failed": 0}
        })),
    );
    assert!(!s.dev_overview[0].loading);
    assert!(!s.dev_overview[1].loading);

    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .gap(8.0)
                .children(dev_overview_strip(s, &k, "fixture-github", "github"))
                .children(dev_overview_strip(s, &k, "fixture-team", "team-github"))
        },
        (400.0, 320.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("dev-overview-bot-personal-bot").is_some());
    assert!(rt.find("dev-overview-bot-personal-bot-team").is_none());
    assert!(rt.find("dev-overview-bot-team-bot-team").is_some());
    assert!(rt.find("dev-overview-bot-team-bot").is_none());
}

#[test]
fn structured_errors_offer_retry_and_reconnect_only_when_auth_failed() {
    assert!(!needs_reauth(&json!({"error":"连接失败，请稍后重试"})));
    assert!(!needs_reauth(
        &json!({"status":403,"error":"Access denied"})
    ));
    assert!(needs_reauth(
        &json!({"status":403,"error":"应用权限不足，请重新连接并授予所需权限。"})
    ));
    let mut s = State {
        ready: true,
        ..State::default()
    };
    let cal_path = CALENDAR.to_owned();
    s.connector_widgets.reading.insert(cal_path.clone());
    answer(
        &mut s,
        cal_path.clone(),
        Ok(json!({
            "_connector_error": true,
            "error": "Token expired",
            "status": 401
        })),
    );
    assert_eq!(s.panel_cache[&cal_path]["status"], 401);

    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            match reply(s, &k, CALENDAR, "calendar") {
                Ok(_) => col(),
                Err(el) => *el,
            }
        },
        (400.0, 200.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("connector-retry-calendar").is_some());
    assert!(rt.find("connector-reconnect-calendar").is_some());

    // Clicking Reconnect opens Market -> Apps and selects "calendar".
    let (rx, ry) = rt.find("connector-reconnect-calendar").unwrap();
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.0);
    assert!(crate::view::stage::shows(
        &rt.state,
        crate::view::stage::MARKET
    ));
    assert_eq!(rt.state.stage.market, crate::view::market::sheet::APPS);

    // 502 error without auth keywords shows Retry only.
    rt.update(|s, _| {
        s.panel_cache.insert(
            cal_path.clone(),
            json!({"error": "Upstream timeout", "status": 502}),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("connector-retry-calendar").is_some());
    assert!(rt.find("connector-reconnect-calendar").is_none());
}

#[test]
fn background_poll_failure_keeps_cached_data_and_shows_stale_banner() {
    let mut s = State {
        ready: true,
        ..State::default()
    };
    let cal_path = CALENDAR.to_owned();
    s.connector_widgets.reading.insert(cal_path.clone());
    answer(&mut s, cal_path.clone(), Ok(json!({"events": []})));
    assert!(s.connector_widgets.synced_at[APP_CALENDAR][0].is_some());
    assert!(s.connector_widgets.stale_error[APP_CALENDAR][0].is_none());

    // Background poll fails -> cached data stays, stale_error is recorded.
    s.connector_widgets.reading.insert(cal_path.clone());
    answer(&mut s, cal_path.clone(), Err("network down".into()));
    assert!(s.panel_cache[&cal_path]["error"].is_null());
    assert_eq!(
        s.connector_widgets.stale_error[APP_CALENDAR][0]
            .as_ref()
            .and_then(|value| value["error"].as_str()),
        Some("network down")
    );

    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            body(s, &k, "cal-1", "calendar", [380.0, 280.0])
        },
        (380.0, 280.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("connector-stale-calendar").is_some());
    assert!(rt.find("connector-stale-retry-calendar").is_some());
    assert!(rt.find("connector-reconnect-calendar").is_none());
    rt.update(|s, _| {
        s.connector_widgets.reading.insert(cal_path.clone());
        answer(
            s,
            cal_path.clone(),
            Ok(json!({"_connector_error":true, "status":401, "error":"Expired"})),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("connector-reconnect-calendar").is_some());
    assert!(rt.find("connector-synced-calendar").is_none());
}

#[test]
fn a_stale_banner_keeps_room_for_its_words_beside_two_keys() {
    let mut s = State {
        ready: true,
        ..State::default()
    };
    for reply in [
        Ok(json!({"events": []})),
        Err("连接授权已过期，请重新连接这个应用。".into()),
    ] {
        s.connector_widgets.reading.insert(CALENDAR.into());
        answer(&mut s, CALENDAR.into(), reply);
    }
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            body(s, &k, "cal-1", "calendar", [240.0, 280.0])
        },
        (240.0, 280.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("connector-reconnect-calendar").is_some());
    let words = tr("更新失败，显示缓存数据");
    let elements = rt.elements();
    let said = elements
        .iter()
        .find(|e| e.text.as_deref() == Some(words.as_str()))
        .unwrap();
    assert!(said.rect[2] >= 139.5, "{:?}", said.rect);
}

fn shared_calendars() -> State {
    let mut s = State {
        ready: true,
        fixture: true,
        islands: vec![
            json!({"id":"first","kind":"calendar"}),
            json!({"id":"second","kind":"calendar"}),
            json!({"id":"team","kind":"team-calendar"}),
        ],
        ..State::default()
    };
    s.island_dock.layout.columns = vec![vec!["first".into(), "second".into()], vec!["team".into()]];
    s
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[test]
fn a_live_island_keeps_the_current_week_only_for_its_own_calendar() {
    let mut s = shared_calendars();
    s.bots_loaded = true;
    s.connector_widgets.calendar_week = [2, 2];
    s.connector_widgets.calendar_id[0] = Some("work".into());
    assert_eq!(paths(&s, "calendar").len(), 1);
    s.island_dock
        .restore_windows(&json!({"first":{"mode":"island"}}));
    let mut rt = rune::Runtime::new(
        s,
        crate::view::view,
        (1180., 780.),
        rune::Env::new(false, 1.),
    );
    rt.update(|s, tx| {
        super::island_dock::poll_windows(s, tx);
    });
    rt.frame(0.);
    let s = &rt.state;
    assert_eq!(
        paths(s, "calendar"),
        [
            calendar_week_path(s, "calendar", 2),
            calendar_week_path(s, "calendar", 0)
        ]
    );
    assert_eq!(
        paths(s, "team-calendar"),
        [calendar_week_path(s, "team-calendar", 2)]
    );
}

#[test]
fn collapsed_connectors_pause_and_shared_feeds_poll_once_per_scope() {
    let mut s = shared_calendars();
    assert_eq!(shown_kinds(&s, true), vec!["calendar", "team-calendar"]);
    let start = Instant::now();
    s.connector_widgets.read_at[APP_CALENDAR] = [Some(start); 2];
    s.connector_widgets.reading.clear();
    s.actions.clear();
    super::island_dock::collapse(&mut s);
    let now = start + Duration::from_secs(600);
    assert!(poll(&mut s, now, true).is_none());
    assert!(s.actions.is_empty());
    super::island_dock::fixture_show(&mut s, "first");
    s.connector_widgets.reading.clear();
    s.actions.clear();
    assert_eq!(poll(&mut s, now, true), Some(Duration::ZERO));
    assert_eq!(
        s.connector_widgets.reading,
        HashSet::from([CALENDAR.to_owned(), at("team-calendar", CALENDAR)])
    );
    assert!(poll(&mut s, now, false).is_none());
    assert_eq!(s.connector_widgets.in_view[APP_CALENDAR], [false, false]);
}

#[test]
fn detached_connectors_share_a_feed_while_docked_feeds_sleep() {
    let size = (1180.0, 800.0);
    let mut rt = rune::App::new(rune::AppSpec::new(
        "Workbench",
        size,
        shared_calendars,
        crate::view::view,
    ))
    .headless_runtime(size, rune::Env::new(false, 1.0));
    rt.frame(0.0);
    rt.update(|s, tx| {
        super::island_dock::fixture_detach(s, "first", tx);
        super::island_dock::fixture_detach(s, "second", tx);
    });
    rt.frame(0.0);
    let s = &mut rt.state;
    assert_eq!(shown_kinds(s, false), ["calendar"]);
    let team = at("team-calendar", CALENDAR);
    s.panel_cache.insert(CALENDAR.into(), json!({"events":[]}));
    s.panel_cache.insert(team.clone(), json!({"events":[]}));
    s.panel_cache
        .insert("/project-updates?repos=a%2Fb".into(), json!({}));
    trim_for_background(s);
    // An open pane keeps its rows for when the workbench is back; nothing else is kept.
    assert!(s.panel_cache.contains_key(CALENDAR));
    assert!(s.panel_cache.contains_key(&team));
    assert_eq!(s.panel_cache.len(), 2);
    let start = Instant::now();
    s.connector_widgets.read_at[APP_CALENDAR] = [Some(start); 2];
    s.connector_widgets.reading.clear();
    s.actions.clear();
    let now = start + CALENDAR_EVERY;
    assert_eq!(poll(s, now, false), Some(Duration::ZERO));
    assert_eq!(poll(s, now, false), Some(CALENDAR_EVERY));
    assert_eq!(s.actions.len(), 1);
    assert_eq!(
        s.connector_widgets.reading,
        HashSet::from([CALENDAR.to_owned()])
    );
    assert_eq!(poll(s, now, true), Some(Duration::ZERO));
    assert_eq!(s.actions.len(), 2);
    assert!(s.connector_widgets.reading.contains(&team));
}

#[test]
fn poll_refreshes_calendar_on_day_rollover_and_notion_only_when_not_searching() {
    let mut s = State {
        ready: true,
        islands: vec![
            json!({"id": "cal", "kind": "calendar"}),
            json!({"id": "no", "kind": "notion"}),
        ],
        ..State::default()
    };
    super::island_dock::fixture_show(&mut s, "cal");
    super::island_dock::fixture_show(&mut s, "no");
    let start = Instant::now();
    s.connector_widgets.read_at[APP_CALENDAR][0] = Some(start);
    s.connector_widgets.read_at[APP_NOTION][0] = Some(start);
    s.connector_widgets.calendar_date[0] =
        Some(chrono::Local::now().date_naive() - chrono::Duration::days(1));
    s.connector_widgets.searched[0] = Some("roadmap".into());
    s.connector_widgets.reading.clear();
    s.actions.clear();

    // Day rollover refreshes Calendar immediately; active search suppresses Notion poll.
    poll(&mut s, start + Duration::from_secs(5), true);
    assert!(
        s.actions
            .iter()
            .any(|a| matches!(a, Action::ReadPanel(p) if p == CALENDAR))
    );
    assert!(
        !s.actions
            .iter()
            .any(|a| matches!(a, Action::ReadPanel(p) if p.starts_with(NOTION)))
    );

    // Clearing search and advancing > 5 minutes triggers Notion poll.
    s.actions.clear();
    s.connector_widgets.searched[0] = None;
    s.connector_widgets.reading.clear();
    s.connector_widgets.calendar_date[0] = Some(chrono::Local::now().date_naive());
    poll(&mut s, start + Duration::from_secs(305), true);
    assert!(
        s.actions
            .iter()
            .any(|a| matches!(a, Action::ReadPanel(p) if p == "/connector-widgets/notion?q="))
    );
}

#[test]
fn retry_keeps_stale_notice() {
    let mut s = shared_calendars();
    for reply in [Ok(json!({"events": []})), Err("network down".into())] {
        s.connector_widgets.reading.insert(CALENDAR.into());
        answer(&mut s, CALENDAR.into(), reply);
    }
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            body(
                s,
                &crate::theme::kit(false),
                "first",
                "calendar",
                [380., 280.],
            )
        },
        (380., 280.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.);
    let key = "connector-stale-retry-calendar";
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
    assert!(rt.state.connector_widgets.reading.contains(CALENDAR));
    assert!(rt.find("connector-stale-calendar").is_some());
    assert!(rt.find("connector-synced-calendar").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(key) && e.disabled)
    );
    rt.update(|s, _| answer(s, past_memory(CALENDAR), Ok(json!({"events": []}))));
    rt.frame(0.);
    assert!(rt.find("connector-stale-calendar").is_none());
    assert!(rt.find("connector-synced-calendar").is_some());
}

#[test]
fn calendar_week_header() {
    // A 230pt panel leaves 206pt between the content insets.
    let mut rt = rune::Runtime::new(
        shared_calendars(),
        |s, _| {
            body(
                s,
                &crate::theme::kit(false),
                "first",
                "calendar",
                [206., 280.],
            )
        },
        (206., 280.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.);
    for week in [0, 1] {
        let range = week_range_label(week);
        let next = rt.presented("calendar-next").unwrap().0;
        let elements = rt.elements();
        let date = elements
            .iter()
            .find(|e| e.text.as_deref().is_some_and(|text| text.contains(&range)))
            .expect("week range");
        assert!(!date.text_cut && date.rect[0] + date.rect[2] <= next[0] + 0.1);
        if week == 1 {
            let action = tr("回到今天");
            assert!(elements.iter().any(|e| {
                e.key.as_deref() == Some("calendar-today")
                    && e.label
                        .as_deref()
                        .is_some_and(|name| name.contains(&action))
            }));
        }
        let key = if week == 0 {
            "calendar-next"
        } else {
            "calendar-today"
        };
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
    }
    assert_eq!(rt.state.connector_widgets.calendar_week[0], 0);
}

#[test]
fn manual_calendar_refresh_keeps_the_visible_week_and_expires_other_weeks_in_scope() {
    let mut s = shared_calendars();
    let path = calendar_path(&s, "calendar");
    let other = calendar_week_path(&s, "calendar", 1);
    let team = calendar_path(&s, "team-calendar");
    let previous = json!({"events":[{"title":"Planning"}]});
    for key in [&path, &other, &team] {
        s.panel_cache.insert(key.clone(), previous.clone());
    }
    manual_refresh(&mut s, "calendar");
    manual_refresh(&mut s, "calendar");
    assert_eq!(s.panel_cache.get(&path), Some(&previous));
    assert_eq!(s.panel_cache.get(&team), Some(&previous));
    assert!(!s.panel_cache.contains_key(&other));
    assert_eq!(
        s.actions
            .iter()
            .filter(|a| matches!(a, Action::ReadPanel(p) if p == &past_memory(&path)))
            .count(),
        1
    );
}

#[test]
fn opening_notion_shows_the_last_list_at_once_and_reads_again_over_it() {
    let mut s = State {
        ready: true,
        islands: vec![json!({"id": "no", "kind": "notion"})],
        ..State::default()
    };
    super::island_dock::fixture_show(&mut s, "no");
    let path = NOTION_LIST;
    let asked = |s: &mut State| -> Vec<String> {
        let sent = std::mem::take(&mut s.actions);
        sent.into_iter()
            .filter_map(|a| match a {
                Action::ReadPanel(p) if p.starts_with(path) => Some(p),
                _ => None,
            })
            .collect()
    };
    s.connector_widgets.reading.clear();
    s.actions.clear();
    read_missing(&mut s, vec![path.into()]);
    assert_eq!(asked(&mut s), [path]);
    let rows = |title: &str| json!([{"label": "Private", "pages": [{"title": title}]}]);
    answer(
        &mut s,
        path.into(),
        Ok(json!({"sections": rows("Old"), "stale": true})),
    );
    assert_eq!(s.panel_cache[path]["sections"], rows("Old"));
    assert!(s.connector_widgets.synced_at[APP_NOTION][0].is_none());
    let fresh = past_memory(path);
    assert_eq!(asked(&mut s), [fresh.as_str()]);
    answer(&mut s, fresh.clone(), Ok(json!({"sections": rows("New")})));
    assert_eq!(s.panel_cache[path]["sections"], rows("New"));
    assert!(s.connector_widgets.synced_at[APP_NOTION][0].is_some());
    assert!(asked(&mut s).is_empty());
    // A later read answered from the server's memory does not put older rows back.
    s.connector_widgets.reading.insert(path.into());
    answer(
        &mut s,
        path.into(),
        Ok(json!({"sections": rows("Old"), "stale": true})),
    );
    assert_eq!(s.panel_cache[path]["sections"], rows("New"));
    assert_eq!(asked(&mut s), [fresh]);
}

#[test]
fn manual_notion_refresh_appends_fresh_once_and_caches_under_canonical_path() {
    for (kind, canonical, search) in [
        ("notion", "/connector-widgets/notion?q=", None),
        (
            "team-notion",
            "/team/connector-widgets/notion?q=a%26b",
            Some("a&b"),
        ),
    ] {
        let mut s = State {
            ready: true,
            islands: vec![json!({"id": "no", "kind": kind})],
            ..State::default()
        };
        super::island_dock::fixture_show(&mut s, "no");
        let idx = slot(kind);
        s.connector_widgets.searched[idx] = search.map(str::to_owned);
        s.panel_cache
            .insert(canonical.into(), json!({"sections": []}));
        s.connector_widgets.reading.clear();
        s.actions.clear();

        let now = Instant::now();
        s.connector_widgets.read_at[APP_NOTION][idx] = Some(now);
        manual_refresh(&mut s, kind);
        manual_refresh(&mut s, kind);
        poll_one(&mut s, kind, now + NOTION_EVERY, true, true);
        read(&mut s);
        let fresh = format!("{canonical}&fresh=true");
        assert_eq!(
            s.actions
                .iter()
                .filter_map(|a| match a {
                    Action::ReadPanel(p) if p.contains("/connector-widgets/notion") => Some(p),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [&fresh]
        );
        assert!(s.connector_widgets.reading.contains(canonical));
        assert_eq!(s.panel_cache.get(canonical), Some(&json!({"sections": []})));
        let pages = json!({"sections": [{"label": "Private", "pages": [{"title": "New"}]}]});
        answer(&mut s, fresh.clone(), Ok(pages.clone()));
        assert!(!s.connector_widgets.reading.contains(canonical));
        assert_eq!(s.panel_cache.get(canonical), Some(&pages));
        assert!(!s.panel_cache.contains_key(&fresh));
        manual_refresh(&mut s, kind);
        answer(
            &mut s,
            fresh,
            Ok(json!({"_connector_error": true, "status":403, "error":"Denied"})),
        );
        assert_eq!(s.panel_cache.get(canonical).unwrap()["status"], 403);
    }
}

#[test]
fn a_calendar_refresh_asks_past_the_servers_cache() {
    for (kind, week, canonical, fresh) in [
        (
            "calendar",
            0,
            "/connector-widgets/calendar",
            "/connector-widgets/calendar?fresh=true",
        ),
        (
            "team-calendar",
            1,
            "/team/connector-widgets/calendar?week_offset=1",
            "/team/connector-widgets/calendar?week_offset=1&fresh=true",
        ),
    ] {
        let mut s = State {
            ready: true,
            islands: vec![json!({"id": "cal", "kind": kind})],
            ..State::default()
        };
        super::island_dock::fixture_show(&mut s, "cal");
        s.connector_widgets.calendar_week[slot(kind)] = week;
        assert_eq!(calendar_path(&s, kind), canonical);
        s.panel_cache
            .insert(canonical.into(), json!({"events": []}));
        s.connector_widgets.reading.clear();
        s.actions.clear();
        manual_refresh(&mut s, kind);
        assert!(
            s.actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == fresh))
        );
        let reply = json!({"events": [{"id": "new"}], "calendars": []});
        answer(&mut s, fresh.into(), Ok(reply.clone()));
        assert!(!s.connector_widgets.reading.contains(canonical));
        assert_eq!(s.panel_cache.get(canonical), Some(&reply));
        assert!(!s.panel_cache.contains_key(fresh));
    }
}

#[test]
fn pr_search_filters_by_subject_number_and_author() {
    let pr1 = json!({"number": 42, "subject": "Fix OAuth", "author": "alice", "labels": [{"label": "开放中"}]});
    let pr2 = json!({"number": 108, "subject": "Add calendar", "author": "bob", "labels": [{"label": "开放中"}]});
    assert!(pr_matches_query(&pr1, "oauth"));
    assert!(pr_matches_query(&pr1, "#42"));
    assert!(pr_matches_query(&pr1, "42"));
    assert!(pr_matches_query(&pr1, "ALICE"));
    assert!(!pr_matches_query(&pr1, "bob"));
    assert!(pr_matches_query(&pr2, "bob"));
    assert!(!pr_matches_query(&pr2, "#42"));
}

#[test]
fn calendar_path_day_cards_and_open_wire_week_calendar_and_detail_card() {
    let mut s = State {
        ready: true,
        islands: vec![json!({"id": "cal", "kind": "calendar"})],
        ..State::default()
    };
    assert_eq!(calendar_path(&s, "calendar"), "/connector-widgets/calendar");
    s.connector_widgets.calendar_week[0] = 2;
    s.connector_widgets.calendar_id[0] = Some("team@example.com".into());
    assert_eq!(
        calendar_path(&s, "calendar"),
        "/connector-widgets/calendar?week_offset=2&calendar_id=team%40example.com"
    );

    let reply = json!({
        "events": [{
            "id": "e1",
            "title": "Design Sync",
            "start": "2099-01-01T10:00:00Z",
            "end": "2099-01-01T11:00:00Z",
            "all_day": false,
            "place": "",
            "url": "https://calendar.google.com/event?eid=e1",
            "meeting_url": "https://meet.google.com/xyz"
        }]
    });
    let cards = day_cards(&reply, "calendar");
    assert_eq!(cards.len(), 1);
    assert!(cards[0]["p"]["fold"].is_string());
    let row = &cards[0]["c"][0]["c"][0]["p"];
    assert_eq!(cards[0]["c"][0]["p"]["lined"], true);
    assert!(row["meta"].as_str().unwrap().ends_with(&tr("视频会议")));
    assert!(row["notes"].is_null());
    assert!(row["calendar_event"].is_object());
    assert!(open(&mut s, "cal", row));
    assert_eq!(s.panel.as_deref(), Some(calendar::CARD));
}

#[test]
fn notion_sections_are_foldable_and_read_only_team_github_can_quote() {
    let shelves = json!({"sections": [{"label": "工作区", "pages": [{"title": "文档"}]}]});
    let cards = page_cards(&shelves);
    assert_eq!(cards[0]["p"]["fold"], "工作区");
    let search_res = page_cards(&json!({"pages": [{"title": "结果"}]}));
    assert!(search_res[0]["p"].get("fold").is_none());

    let mut s = State {
        bots: vec![json!({"id": "b1", "name": "MyBot"})],
        selected: Some("b1".into()),
        islands: vec![
            json!({"id": "tgh", "kind": "team-github", "name": "GitHub", "read_only": true}),
        ],
        ..State::default()
    };
    s.panel_cache.insert(
            TEAM_FEED.into(),
            json!({"projects": [{"repo": "co/app", "status": "ok", "updates": [{"number": 3, "subject": "Shared PR", "labels": [{"label": "开放中"}]}]}]}),
        );
    quote(&mut s, "tgh");
    // Verify quote did not bail out on read_only team-github (stage_quote ran).
    assert!(!cards_for_test(&s, "team-github").is_empty());
}

fn cards_for_test(s: &State, kind: &str) -> Vec<Value> {
    cards(s, kind)
}

#[test]
fn calendar_day_rollover_failure_backs_off_and_prunes_other_cached_weeks() {
    let mut s = State {
        ready: true,
        islands: vec![json!({"id": "cal", "kind": "calendar"})],
        ..State::default()
    };
    super::island_dock::fixture_show(&mut s, "cal");
    let start = Instant::now();
    let today = chrono::Local::now().date_naive();
    let other_week = "/connector-widgets/calendar?week_offset=1";
    s.panel_cache.insert(CALENDAR.into(), json!({"events": []}));
    s.panel_cache
        .insert(other_week.into(), json!({"events": []}));
    s.connector_widgets.read_at[APP_CALENDAR][0] = Some(start);
    s.connector_widgets.calendar_date[0] = Some(today - chrono::Duration::days(1));
    s.connector_widgets.reading.clear();
    s.actions.clear();

    let wait = poll(&mut s, start + Duration::from_secs(5), true);
    assert_eq!(wait, Some(Duration::ZERO));
    assert_eq!(s.connector_widgets.calendar_date[0], Some(today));
    assert!(s.panel_cache.contains_key(CALENDAR));
    assert!(!s.panel_cache.contains_key(other_week));
    assert!(
        s.actions
            .iter()
            .any(|a| matches!(a, Action::ReadPanel(p) if p == CALENDAR))
    );

    // Failing the rollover fetch (stale-cache path) must NOT re-trigger a 0ms poll storm.
    answer(&mut s, CALENDAR.into(), Err("429 Too Many Requests".into()));
    s.actions.clear();
    let after_err =
        s.connector_widgets.read_at[APP_CALENDAR][0].unwrap() + Duration::from_millis(50);
    let next = poll(&mut s, after_err, true);
    assert!(next.is_some_and(|d| d > Duration::from_secs(200)));
    assert!(s.actions.is_empty());

    // Same when no cached calendar existed (hard error path).
    s.panel_cache.remove(CALENDAR);
    s.connector_widgets.calendar_date[0] = Some(today - chrono::Duration::days(1));
    s.connector_widgets.reading.clear();
    let wait = poll(&mut s, after_err + Duration::from_secs(1), true);
    assert_eq!(wait, Some(Duration::ZERO));
    answer(
        &mut s,
        CALENDAR.into(),
        Ok(json!({"_connector_error": true, "error": "Upstream 502", "status": 502})),
    );
    s.actions.clear();
    let after_hard_err =
        s.connector_widgets.read_at[APP_CALENDAR][0].unwrap() + Duration::from_millis(50);
    let next = poll(&mut s, after_hard_err, true);
    assert!(next.is_some_and(|d| d > Duration::from_secs(200)));
    assert!(s.actions.is_empty());
}

#[test]
fn preferred_bot_scopes_personal_and_team_bots_strictly() {
    let mut s = State {
        bots: vec![
            json!({"id": "personal-main", "name": "Mine", "main": true}),
            json!({"id": "personal-alt", "name": "Alt"}),
            json!({"id": "team-bot", "name": "Team", "team": {"role": "admin"}}),
            json!({"id": "room", "name": "Room", "members": ["a", "b"]}),
            json!({"id": "team-room", "name": "TeamRoom", "team": {"role": "admin"}, "members": ["a"]}),
        ],
        selected: Some("team-bot".into()),
        thread: Some("t-team".into()),
        ..State::default()
    };

    // Personal Calendar/Notion must NEVER route to the selected Team Bot.
    assert_eq!(
        preferred_bot(&s, "calendar"),
        Some(("personal-main".into(), None))
    );
    assert_eq!(
        preferred_bot(&s, "notion"),
        Some(("personal-main".into(), None))
    );
    // Team Calendar/Notion keeps the selected Team Bot + thread.
    assert_eq!(
        preferred_bot(&s, "team-calendar"),
        Some(("team-bot".into(), Some("t-team".into())))
    );
    assert_eq!(
        preferred_bot(&s, "team-notion"),
        Some(("team-bot".into(), Some("t-team".into())))
    );

    // Personal selection routes both personal and team widgets to the selected personal Bot.
    s.selected = Some("personal-alt".into());
    s.thread = Some("t-own".into());
    assert_eq!(
        preferred_bot(&s, "calendar"),
        Some(("personal-alt".into(), Some("t-own".into())))
    );
    for kind in ["team-calendar", "team-notion", "team-reports"] {
        assert_eq!(
            preferred_bot(&s, kind),
            Some(("personal-alt".into(), Some("t-own".into()))),
            "{kind}"
        );
    }

    // When a room is selected, team widgets prefer a writable Team Bot before Personal Bots.
    s.selected = Some("room".into());
    assert_eq!(
        preferred_bot(&s, "team-calendar"),
        Some(("team-bot".into(), None))
    );

    // When an employee has no 1-on-1 writable Team Bot, team-* widgets fall back to Personal Bots.
    let member = State {
        bots: vec![
            json!({"id": "help", "special": "cat"}),
            json!({"id": "team-room", "name": "TeamRoom", "team": {"role": "member"}, "members": ["a"]}),
            json!({"id": "personal-alt", "name": "Alt"}),
            json!({"id": "personal-main", "name": "Mine", "main": true}),
        ],
        selected: Some("team-room".into()),
        ..State::default()
    };
    for kind in [
        "team-github",
        "team-calendar",
        "team-notion",
        "team-reports",
    ] {
        assert_eq!(
            preferred_bot(&member, kind),
            Some(("personal-main".into(), None)),
            "{kind}"
        );
    }

    // When only Team Bots and rooms exist, personal widgets return None while team widgets still work.
    s.bots
        .retain(|b| b["team"].is_object() || b["members"].is_array());
    s.selected = Some("team-bot".into());
    assert_eq!(preferred_bot(&s, "calendar"), None);
    assert_eq!(preferred_bot(&s, "notion"), None);
}

#[test]
fn broken_secondary_calendar_keeps_switcher_to_return_to_primary() {
    let mut s = State {
        ready: true,
        islands: vec![json!({"id": "cal-1", "kind": "calendar"})],
        ..State::default()
    };
    let primary_path = CALENDAR.to_owned();
    s.connector_widgets.reading.insert(primary_path.clone());
    answer(
        &mut s,
        primary_path,
        Ok(json!({
            "calendar_id": "primary",
            "calendars": [
                {"id": "primary", "name": "主日历", "primary": true},
                {"id": "broken@example.com", "name": "工作", "primary": false}
            ],
            "events": []
        })),
    );

    // Switch to secondary calendar and fail its fetch with 403.
    s.connector_widgets.calendar_id[0] = Some("broken@example.com".into());
    let secondary_path = calendar_path(&s, "calendar");
    s.connector_widgets.reading.insert(secondary_path.clone());
    answer(
        &mut s,
        secondary_path,
        Ok(json!({"_connector_error": true, "error": "Access denied", "status": 403})),
    );

    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            body(
                s,
                &crate::theme::kit(false),
                "cal-1",
                "calendar",
                [380.0, 280.0],
            )
        },
        (380.0, 320.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("connector-retry-calendar").is_some());
    assert!(rt.find("calendar-select-0").is_some());
    assert!(rt.find("calendar-select-1").is_some());

    // Clicking Primary in the switcher recovers cleanly back to primary.
    let (px, py) = rt.find("calendar-select-0").unwrap();
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    rt.frame(0.0);
    assert_eq!(rt.state.connector_widgets.calendar_id[0], None);
}

#[test]
fn a_failed_calendar_add_cannot_open_a_later_unrelated_widget() {
    let mut s = State {
        ready: true,
        boot: json!({"connectors":[{"id":"calendar","status":"connected"}]}),
        ..State::default()
    };
    // The backend disconnected between rendering the add button and dispatching the command.
    add(&mut s, "calendar");
    assert!(s.error.is_some());
    assert!(s.connector_widgets.adding.is_none());
}

#[test]
fn an_account_change_removes_only_its_own_connector_drafts() {
    let mut s = State::default();
    let catalog =
        |account| json!({"connectors":[{"id":"notion","account":account,"status":"connected"}]});
    s.boot = catalog("first");
    notion::create(&mut s, "notion");
    s.connector_widgets.notion.title = Some(rune::TextEdit::new("own"));
    notion::create(&mut s, "team-notion");
    s.connector_widgets.notion.title = Some(rune::TextEdit::new("team"));
    changed_accounts(&mut s, &catalog("next"), false);
    assert!(s.connector_widgets.notion_drafts.is_empty());
    assert_eq!(
        s.connector_widgets.notion.title.as_ref().unwrap().text,
        "team"
    );
    changed_accounts(&mut s, &catalog("first"), true);
    assert!(s.connector_widgets.notion.title.is_none());
    assert!(s.panel.is_none());
}

#[test]
fn another_account_starts_without_what_the_last_one_read() {
    for (id, path, write) in [
        ("calendar", CALENDAR, "/connector-widgets/calendar/events"),
        ("github", REPOS, "/project-updates/pull/merge"),
    ] {
        let catalog =
            |account| json!({"connectors":[{"id":id,"account":account,"status":"connected"}]});
        let mut s = State {
            ready: true,
            boot: catalog("first"),
            ..State::default()
        };
        s.connector_widgets.calendar_id[0] = Some("work@first".into());
        s.connector_widgets.calendar_list[0] = vec![json!({"id":"work@first"})];
        let late = format!("{path}?late");
        let team = at(&format!("team-{id}"), path);
        for path in [path, team.as_str()] {
            s.panel_cache.insert(path.into(), json!([]));
        }
        for path in [late.as_str(), write] {
            s.connector_widgets.reading.insert(path.into());
        }
        changed_accounts(&mut s, &catalog("next"), false);
        assert!(!s.panel_cache.contains_key(path), "{id}");
        assert!(s.panel_cache.contains_key(&team), "{id}");
        answer(&mut s, late.clone(), Ok(json!([])));
        assert!(!s.panel_cache.contains_key(&late), "{id}");
        // A change that was on its way is no read: what came of it is still said.
        answer(&mut s, write.into(), Err("refused".into()));
        assert_eq!(s.error.as_deref(), Some("refused"), "{id}");
        if id == "calendar" {
            assert_eq!(calendar_path(&s, id), CALENDAR);
            assert!(s.connector_widgets.calendar_list[0].is_empty());
        }
    }
}

#[test]
fn notion_drafts_and_late_reads_stay_with_their_grant() {
    let catalog = |grant: Option<&str>, verified, account| {
        json!({"connectors":[{"id":"notion","account":account,"status":"connected",
            "grant_id":grant, "verified_at":verified}]})
    };
    for original in [None, Some("first")] {
        let mut s = State {
            boot: catalog(original, "earlier", "2 tools"),
            ..State::default()
        };
        notion::create(&mut s, "notion");
        s.connector_widgets.notion.title = Some(rune::TextEdit::new("mine"));
        notion::close(&mut s);
        let path = notion_path(&s, "notion");
        s.connector_widgets.reading.insert(path.clone());
        s.panel_cache.insert(path.clone(), json!({"old":true}));
        let count = if original.is_some() {
            "3 tools"
        } else {
            "2 tools"
        };
        changed_accounts(&mut s, &catalog(original, "later", count), false);
        notion::create(&mut s, "notion");
        assert_eq!(
            s.connector_widgets.notion.title.as_ref().unwrap().text,
            "mine"
        );
        changed_accounts(&mut s, &catalog(Some("second"), "later", "2 tools"), false);
        notion::create(&mut s, "notion");
        assert_eq!(s.connector_widgets.notion.title.as_ref().unwrap().text, "");
        answer(&mut s, path.clone(), Ok(json!({"old":true})));
        assert!(!s.panel_cache.contains_key(&path));
    }
}

#[test]
fn the_only_visible_report_needs_no_picker_or_back_button() {
    let kind = "team-reports";
    let mut s = State {
        ready: true,
        ..State::default()
    };
    let home = report_path(&s);
    assert_eq!(home, format!("{REPORTS}?single=true"));
    s.connector_widgets.reading.insert(home.clone());
    answer(
        &mut s,
        home.clone(),
        Ok(
            json!({"id":"a1","report":{"name":"Studio","cost":"12","currency":"JPY","status":"available"}}),
        ),
    );
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            body(
                s,
                &crate::theme::kit(false),
                "shared",
                "team-reports",
                [320., 500.],
            )
        },
        (320., 500.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.);
    assert!(rt.find("report-back").is_none() && rt.find("report-a1").is_none());
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("12 JPY"))
    );
    assert_eq!(paths(&rt.state, kind), [home.as_str()]);
    rt.update(|s, _| {
        s.connector_widgets.reading.insert(home.clone());
        answer(
            s,
            home.clone(),
            Ok(json!({"reports":[{"name":"Studio","id":"a1"},{"name":"Launch","id":"b2"}]})),
        );
    });
    rt.frame(0.);
    assert!(rt.find("report-a1").is_some() && rt.find("report-b2").is_some());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some("12 JPY"))
    );
    rt.update(|s, _| {
        s.connector_widgets.reading.insert(home.clone());
        answer(s, home.clone(), Err("Offline".into()));
    });
    rt.frame(0.);
    assert!(rt.find("connector-retry-team-reports").is_some());
    assert!(rt.state.panel_cache[&home].get("report").is_none());
}

#[test]
fn shared_reports_never_reuse_the_creator_or_a_stale_read() {
    let kind = "team-reports";
    let mut s = State {
        ready: true,
        developer: false,
        ..State::default()
    };
    let item = json!({"id":"shared","name":"团队报表","kind":kind,"read_only":true});
    replace_islands(&mut s, vec![item.clone()]);
    assert!(visible(&s, &item) && read_only(&item) && !addable(&s, kind));
    let home = format!("{REPORTS}?single=true");
    assert_eq!(paths(&s, kind), [home.as_str()]);
    s.connector_widgets.reading.insert(home.clone());
    answer(
        &mut s,
        home.clone(),
        Ok(
            json!({"reports":[{"id":"abcd-01","name":"A very long account name with a full-width label　テスト用アカウント","days":7}]}),
        ),
    );
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            body(
                s,
                &crate::theme::kit(false),
                "shared",
                "team-reports",
                [228., 318.],
            )
        },
        (228., 318.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let key = "report-abcd-01";
    let [x, _, w, h] = rt.presented(key).expect("visible report row").0;
    assert!(x >= 0. && x + w <= 228.01 && h >= 44.);
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.);
    let s = &mut rt.state;
    let path = format!("{REPORTS}?id=abcd-01");
    assert_eq!(paths(s, kind), [path.as_str()]);
    assert!(!s.panel_cache.contains_key(&home));
    let data = json!({"id":"abcd-01","report":{"name":"Sales","status":"available","cost":"63.94","currency":"EUR"}});
    answer(s, path.clone(), Ok(data.clone()));
    assert_eq!(s.panel_cache.get(&path).unwrap()["report"]["cost"], "63.94");
    let now = Instant::now();
    poll_one(s, kind, now, true, true);
    poll(s, now, false);
    assert!(!s.panel_cache.contains_key(&path));
    poll_one(s, kind, now, true, true);
    assert!(s.connector_widgets.reading.contains(&path));
    answer(s, path.clone(), Err("Not available".into()));
    assert!(s.panel_cache.get(&path).unwrap().get("report").is_none());
    reload(s, path.clone());
    replace_islands(s, vec![]);
    answer(s, path.clone(), Ok(data));
    assert!(!s.panel_cache.contains_key(&path));
    assert_eq!(report_path(s), home);
    assert!(s.connector_widgets.synced_at[APP_REPORTS][1].is_none());
}

#[test]
fn shared_reports_work_by_touch_and_keyboard_in_a_narrow_pane() {
    use rune::{Env, Key, KeyEvent, Runtime, TouchPhase};
    for reduced in [false, true] {
        let mut s = State {
            ready: true,
            developer: false,
            ..Default::default()
        };
        let home = format!("{REPORTS}?single=true");
        s.panel_cache.insert(home.clone(),json!({"reports":[
                {"id":"a1","bot_name":"North Studio","name":"Google Ads","customer_id":"1000012345"},
                {"id":"b2","bot_name":"South Studio","name":"Launch","days":7}]}));
        let mut rt = Runtime::new(
            s,
            |s, _| {
                body(
                    s,
                    &crate::theme::kit(false),
                    "shared",
                    "team-reports",
                    [216., 390.],
                )
            },
            (216., 390.),
            Env::new(false, 1.),
        );
        rt.set_system_reduced_motion(reduced);
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let second = rt.presented("report-b2").unwrap().0;
        rt.update(|_, tx| tx.focus("report-a1", true));
        rt.frame(0.);
        assert_eq!(rt.presented("report-b2").unwrap().0, second);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("report-a1") && e.focused && e.focus_visible)
        );
        rt.key(KeyEvent {
            key: if reduced {
                Key::Text(" ".into())
            } else {
                Key::Enter
            },
            mods: Default::default(),
        });
        rt.frame(0.);
        let path = format!("{REPORTS}?id=a1");
        assert_eq!(report_path(&rt.state), path);
        assert!(rt.find("connector-reading").is_some());
        rt.update(|s,_|answer(s,path.clone(),Ok(json!({"id":"a1","report":{"name":"Google Ads","bot_name":"North Studio",
            "date":"2026-12-03","time_zone":"America/Argentina/Buenos_Aires","status":"available","customer_id":"1000012345",
            "cost":"123456789123456.123456","currency":"JPY","clicks":12,
            "days":7,"as_of_exclusive":"2026-12-10"}}))));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        for word in [
            "1000012345",
            "2026-12-03",
            "123456789123456.123456 JPY",
            "America/Argentina/Buenos_Aires",
        ] {
            let item = rt
                .elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some(word))
                .expect(word);
            let [x, _, w, _] = item.rect;
            assert!(
                !item.text_cut && x >= 0. && x + w <= 216.1,
                "{word}: x={x}, width={w}"
            );
        }
        rt.set_viewport((154., 540.), 1.);
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        for value in ["D7", "2026-12-10", "1000012345"] {
            let item = rt
                .elements()
                .into_iter()
                .find(|e| e.text.as_deref() == Some(value))
                .expect(value);
            let [x, _, w, h] = item.rect;
            assert!(
                !item.text_cut && x + w <= 154.1 && h < 26.,
                "{value}: {:?}",
                item.rect
            );
        }
        let (x, y) = rt.find("report-back").expect("back");
        rt.touch(1, TouchPhase::Started, x, y, 0.1);
        rt.touch(1, TouchPhase::Ended, x, y, 0.2);
        rt.frame(0.);
        assert_eq!(report_path(&rt.state), home);
        assert!(!rt.state.panel_cache.contains_key(&path));
        assert!(
            rt.find("report-back").is_none(),
            "back button remains in loading view"
        );
        rt.update(|s, _| answer(s, home.clone(), Err("Offline".into())));
        rt.frame(0.);
        assert!(rt.find("connector-retry-team-reports").is_some());
        // Rune includes outgoing layers in the inspection tree. A failed read
        // must contain no live report text, even before the transition settles.
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("1000012345"))
        );
        rt.settle_all();
        rt.frame(0.);
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("1000012345"))
        );
    }
}

#[test]
fn team_reports_header_quotes_concise_summary_into_personal_or_team_bot_composer() {
    let mut s = State {
        ready: true,
        fixture: true,
        bots: vec![
            json!({"id": "personal-bot", "name": "My Assistant", "main": true}),
            json!({"id": "room", "name": "All Hands", "members": ["a", "b"]}),
        ],
        selected: Some("room".into()),
        ..State::default()
    };
    let home = report_path(&s);
    s.connector_widgets.reading.insert(home.clone());
    answer(
        &mut s,
        home,
        Ok(json!({
            "id": "rep-1",
            "report": {
                "name": "Google Ads",
                "bot_name": "North Studio",
                "customer_id": "1000012345",
                "date": "2026-12-03",
                "cost": "63.94",
                "currency": "EUR",
                "clicks": 12,
                "status": "available"
            }
        })),
    );

    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            body(
                s,
                &crate::theme::kit(false),
                "shared",
                "team-reports",
                [320.0, 480.0],
            )
        },
        (320.0, 480.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);

    let (qx, qy) = rt
        .find("report-handoff-bot")
        .expect("1-click quote button on open report header");
    rt.pointer_down(qx, qy);
    rt.pointer_up(qx, qy);
    rt.frame(0.0);

    // Switches from non-writable room to the employee's Personal Bot and stages the report quote.
    assert_eq!(rt.state.selected.as_deref(), Some("personal-bot"));
    assert!(rt.state.composer.focused);
    let reply = rt
        .state
        .selected_references()
        .reply
        .expect("staged report quote in composer");
    assert_eq!(reply.name.as_deref(), Some("Google Ads"));
    assert!(reply.text.contains("Google Ads, North Studio, 1000012345"));
    assert!(reply.text.contains("2026-12-03"));
    assert!(reply.text.contains("63.94 EUR"));
    assert!(reply.text.contains("12"));

    // When a writable Team Bot is currently selected, quoting routes into that Team Bot + thread.
    rt.update(|s, _| {
        s.bots
            .push(json!({"id": "team-ops", "name": "Ops Bot", "team": {"role": "member"}}));
        s.selected = Some("team-ops".into());
        s.thread = Some("t-ops".into());
    });
    rt.frame(0.0);
    let (qx, qy) = rt.find("report-handoff-bot").unwrap();
    rt.pointer_down(qx, qy);
    rt.pointer_up(qx, qy);
    rt.frame(0.0);
    assert_eq!(rt.state.selected.as_deref(), Some("team-ops"));
    assert_eq!(rt.state.thread.as_deref(), Some("t-ops"));
    let team_reply = rt
        .state
        .selected_references()
        .reply
        .expect("staged report quote in team bot composer");
    assert_eq!(team_reply.name.as_deref(), Some("Google Ads"));
    assert!(team_reply.text.contains("63.94 EUR"));
}
