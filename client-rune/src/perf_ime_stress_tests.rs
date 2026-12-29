//! Track 1 end-to-end stress, performance, IME preedit, HiDPI, and resize regression tests.
use super::*;
use crate::model::State;
use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use serde_json::json;

fn large_chat_state(count: usize) -> State {
    let mut messages = Vec::with_capacity(count);
    for i in 0..count {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        let text = if i % 10 == 1 {
            format!(
                "第 {i} 条带代码回复：\n\n```rust\n{}\n```",
                (0..30)
                    .map(|l| format!("let v_{l} = {i} + {l};"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        } else {
            format!("第 {i} 条对话消息：验证 500 条消息虚拟滚动与缓存稳定性。")
        };
        messages.push(json!({
            "entry": (i + 1) as i64,
            "role": role,
            "task_id": format!("t-{}", i / 2),
            "text": text,
        }));
    }
    State {
        fixture: true,
        ready: true,
        backend_session: Some(1),
        bots: vec![json!({"id": "b1", "name": "助手", "main": true})],
        selected: Some("b1".into()),
        messages,
        message_keys_revision: 1,
        ..State::default()
    }
}

#[test]
fn live_replies_reveal_only_the_new_text_and_never_replay_history() {
    // Inspect the actual ink, not just the string already available to layout and copy.
    fn ink(rt: &mut Runtime<State>, dt: f64) -> Vec<(String, f32)> {
        rt.frame_snapshot(dt)
            .snapshot
            .commands
            .into_iter()
            .filter_map(|cmd| match cmd {
                rune::PaintCommand::Text(t) if t.display.starts_with("前文") => {
                    Some((t.display[t.bytes].to_string(), t.color.a))
                }
                _ => None,
            })
            .collect()
    }

    for (width, parts) in [(390.0, true), (1180.0, false)] {
        for reduced in [false, true] {
            let mut s = large_chat_state(2);
            let update = |s: &mut State, text: &str| {
                let m = &mut s.messages[1];
                m["streaming"] = json!(true);
                m["text"] = json!(text);
                if parts {
                    m["parts"] = json!([{"id": 42, "text": text, "streaming": true}]);
                }
            };
            update(&mut s, "前文");
            let mut rt = Runtime::new(s, view, (width, 820.0), Env::new(false, 1.0));
            rt.set_system_reduced_motion(reduced);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let full = "前文接下来继续回答";
            rt.update(|s, _| update(s, full));
            rt.frame(0.0);
            let early = ink(&mut rt, 0.03);
            let solid = |runs: &[(String, f32)]| {
                assert_eq!(
                    runs.iter().map(|(t, _)| t.as_str()).collect::<String>(),
                    full
                );
                assert!(runs.iter().all(|(_, a)| *a > 0.99), "{runs:?}");
            };
            if reduced {
                solid(&early);
            } else {
                assert_eq!(early[0], ("前文".to_string(), 1.0));
                assert!(early.iter().any(|(_, a)| *a > 0.0 && *a < 1.0), "{early:?}");
                assert!(!early.iter().any(|(t, _)| t.contains('答')), "{early:?}");
            }
            for _ in 0..36 {
                rt.frame(1.0 / 60.0);
            }
            solid(&ink(&mut rt, 0.0));
            rt.update(|s, _| {
                s.select_thread(Some("other".into()));
                s.chat_loading = true;
            });
            rt.frame(0.0);
            rt.update(|s, _| {
                s.chat_loading = false;
                s.replace_messages(vec![json!({"role":"assistant", "id": 7, "text": full})]);
            });
            solid(&ink(&mut rt, 0.0));
            assert_eq!(rt.presented("message-7").unwrap().1, 1.0);
        }
    }
}

#[test]
fn long_conversation_typing_reuses_cached_timeline_index_and_streaming_preserves_segment_cache() {
    timeline::reset_timeline_index_cache_for_test();
    let mut rt = Runtime::new(
        large_chat_state(500),
        view,
        (1280.0, 820.0),
        Env::new(false, 2.0),
    );
    rt.frame(0.0);
    let builds_after_first = timeline::timeline_index_build_count();
    assert_eq!(
        builds_after_first, 1,
        "initial render should build TimelineIndex exactly once"
    );

    // 40 composer keystrokes must NOT rebuild the 500-message TimelineIndex.
    for step in 0..40 {
        rt.update(|s, _| {
            s.composer.text.push(if step % 2 == 0 { 'a' } else { '字' });
        });
        rt.frame(0.0);
    }
    assert_eq!(
        timeline::timeline_index_build_count(),
        1,
        "composer edits must reuse cached TimelineIndex instead of O(N) rebuilds per frame"
    );

    // Seed a settled message into the Markdown segments cache, then stream 300 chunks.
    let settled = "这是一条已经完成的旧消息，包含 `inline` 和段落。";
    let k = crate::theme::kit(false);
    let _ = markdown::document(&rt.state, settled, &k);
    assert!(markdown::segments_cache_contains(settled));

    let mut streaming_text = String::from("正在流式输出：");
    for chunk in 0..300 {
        streaming_text.push_str(&format!(" token-{chunk}"));
        rt.update(|s, _| {
            if let Some(last) = s.messages.last_mut() {
                last["streaming"] = json!(true);
                last["text"] = json!(streaming_text.clone());
            }
        });
        rt.frame(0.0);
    }
    assert!(
        markdown::segments_cache_contains(settled),
        "streaming token chunks must not evict settled messages from SEGMENTS_CACHE"
    );

    // 500-bot team roster typing reuses cached sidebar partition_bots and invalidates on change.
    sidebar::reset_sidebar_cache_for_test();
    let mut team_state = large_chat_state(10);
    team_state.bots.extend((0..500).map(|i| {
        json!({
            "id": format!("team-{i}"),
            "name": format!("Team Bot {i}"),
            "team": {"department": format!("dept-{}", i / 20)},
            "last_preview": "Ready",
            "avatar_emoji": "🤖",
        })
    }));
    let mut team_rt = Runtime::new(team_state, view, (1280.0, 820.0), Env::new(false, 2.0));
    team_rt.frame(0.0);
    assert_eq!(
        sidebar::sidebar_partition_builds(),
        1,
        "initial render should partition 500 bots exactly once"
    );
    for step in 0..40 {
        team_rt.update(|s, _| {
            if step % 2 == 0 {
                s.composer.text.push('k');
            } else {
                s.composer.text.pop();
            }
        });
        team_rt.frame(0.0);
    }
    assert_eq!(
        sidebar::sidebar_partition_builds(),
        1,
        "composer typing must reuse cached 500-bot partition_bots"
    );
    team_rt.update(|s, _| {
        s.bots[5]["unread"] = json!(true);
    });
    team_rt.frame(0.0);
    assert_eq!(
        sidebar::sidebar_partition_builds(),
        2,
        "bot unread state change must immediately invalidate cached sidebar contacts"
    );
}

#[test]
fn ime_preedit_blocks_escape_clear_and_global_shortcuts() {
    // 1. theme::escape_clears must never wipe text while IME preedit is active.
    let mut edit = TextEdit::new("搜索关键词");
    edit.focused = true;
    edit.ime(&rune::Ime::Preedit(
        "sousuo".into(),
        Some((0, 6)),
        Vec::new(),
    ));
    let esc = KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    };
    assert!(
        crate::theme::escape_clears(&mut edit, &esc),
        "escape_clears must consume Escape while preedit is active without clearing text"
    );
    assert_eq!(edit.text, "搜索关键词");
    assert!(edit.preedit().is_some());

    // Once preedit finishes, Escape clears normally.
    edit.cancel_composition();
    assert!(crate::theme::escape_clears(&mut edit, &esc));
    assert!(edit.text.is_empty());

    // 2. Global Cmd+K search shortcut must not trigger while active IME preedit is present.
    let mut s = State {
        fixture: true,
        ready: true,
        bots: vec![json!({"id": "b1", "name": "助手", "main": true})],
        selected: Some("b1".into()),
        ..State::default()
    };
    s.composer.ime(&rune::Ime::Preedit(
        "nihao".into(),
        Some((0, 5)),
        Vec::new(),
    ));
    let mut rt = Runtime::new(s, view, (1180.0, 800.0), Env::new(false, 1.0));
    rt.frame(0.0);
    rt.key(KeyEvent {
        key: Key::Command('k'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(0.0);
    assert_ne!(
        rt.state.panel.as_deref(),
        Some("search"),
        "global search shortcut must stay suppressed during active IME preedit"
    );
}

#[test]
fn space_page_parse_cache_respects_byte_budget() {
    // Repeatedly parse distinct ~300 KB Markdown docs; TLS cache must stay bounded <= 4 MB.
    let k = crate::theme::kit(false);
    let s = State::default();
    let filler = "这是一段用于测试内存上限的长文档正文内容。\n\n".repeat(4500);
    for rev in 0..25 {
        let doc = format!("# 文档修订 {rev}\n\n{filler}\n\n[ref]: https://example.com/{rev}\n");
        assert!(space::page::cached_spans_len_for_test(&doc) > 100);
        let sample = &doc[..doc.floor_char_boundary(128)];
        let _ = markdown::document(&s, sample, &k);
    }
    let bytes = space::page::page_parse_cache_bytes();
    assert!(bytes > 0, "PageParseCache should be populated");
    assert!(
        bytes <= 4 * 1024 * 1024,
        "PageParseCache exceeded 4 MB byte budget: {bytes}"
    );
}

#[test]
fn viewport_resize_zoom_font_size_and_hidpi_matrix_settles_cleanly() {
    let matrix = [
        ((390.0, 844.0), 2.0, 100.0, 14.0),
        ((780.0, 700.0), 1.0, 130.0, 18.0),
        ((1440.0, 900.0), 2.0, 100.0, 20.0),
        ((2560.0, 1440.0), 2.0, 80.0, 12.0),
    ];
    for ((w, h), scale, ui_size, font_size) in matrix {
        let mut s = large_chat_state(24);
        s.composer = TextEdit::new("一行用于验证缩放与字号的输入文本");
        s.ui_size = ui_size;
        s.font_size = font_size;
        let mut rt = Runtime::new(s, view, (w, h), Env::new(false, scale));
        rt.frame(0.0);
        rt.frame(0.0);
        assert!(
            rt.find("composer-input").is_some(),
            "composer missing at {w}x{h} @{scale}x ui={ui_size}% font={font_size}pt"
        );
    }

    // At 20pt font size, code block pills must expand to fit 17pt glyphs without clipping at 20pt height.
    let mut code_rt = Runtime::new(
        State {
            font_size: 20.0,
            ..State::default()
        },
        |s, _| {
            let k = crate::theme::with_system(s, false);
            code_block::CodeBlock::new("0", "fn main() {}\n".repeat(25))
                .language("rust")
                .collapsible(true, true)
                .build(&k)
        },
        (600.0, 400.0),
        Env::new(false, 2.0),
    );
    code_rt.frame(0.0);
    let k = crate::theme::with_system(&code_rt.state, false);
    let copy_rect = code_rt.presented("code-copy-0").expect("code-copy-0").0;
    assert!(
        copy_rect[3] >= crate::theme::font(&k, 12.0, 600.0).size,
        "code-copy pill height ({}) must accommodate 20pt scaled text",
        copy_rect[3]
    );
}

fn click_key(rt: &mut Runtime<State>, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
}

#[test]
fn space_page_clicking_another_block_during_ime_preedit_preserves_block_spans() {
    let mut s = State {
        fixture: true,
        ready: true,
        bots: vec![json!({"id": "b1", "name": "助手", "main": true})],
        selected: Some("b1".into()),
        ..State::default()
    };
    let path = "notes.md";
    space::page::scene(&mut s, path, "第一段\n\n第二段", &[]);
    space::page::scene_typing(&mut s, path, "第一段");
    {
        let ed = s.pages.get_mut(path).expect("page editor");
        ed.block.insert("新增");
    }
    space::page::poll(&mut s);
    {
        let ed = s.pages.get_mut(path).expect("page editor");
        ed.block.ime(&rune::Ime::Preedit(
            "pinyin".into(),
            Some((0, 6)),
            Vec::new(),
        ));
    }

    let mut rt = Runtime::new(s, view, (1280.0, 820.0), Env::new(false, 2.0));
    rt.frame(0.0);
    assert!(
        rt.find("page-block-1").is_some(),
        "second block should be mounted"
    );

    // 1. Clicking block 2 while block 1 has active IME preedit confirms the composition into
    //    block 1 (matching AppKit/Chrome click-away semantics), clears preedit cleanly, and
    //    enters block 2 on its clean span without slicing across `\n\n`.
    click_key(&mut rt, "page-block-1");
    {
        let ed = rt.state.pages.get(path).expect("page editor");
        assert!(
            ed.block.preedit().is_none(),
            "clicking another block during active preedit must blur and clear preedit cleanly"
        );
        assert_eq!(
            ed.edit.text, "第一段新增pinyin\n\n第二段",
            "confirmed composition must stay inside block 1's span"
        );
        assert_eq!(
            ed.block.text, "第二段",
            "target block text must not be corrupted across `\\n\\n`"
        );
    }

    // 2. Even if block 1 has an unsynced length-changing edit when clicking block 2
    //    (so the closure's captured `(from, to)` is stale), `on_press` syncs to CRDT
    //    and recomputes block 2's span after mirroring.
    rt.update(|s, _| {
        space::page::scene_typing(s, path, "第一段新增pinyin");
    });
    rt.frame(0.0);
    rt.update(|s, _| {
        let ed = s.pages.get_mut(path).expect("page editor");
        ed.block.insert("追加内容");
    });
    // Click block 2 without re-rendering first so `page-block-1` still holds pre-insert `(from, to)`.
    let (x, y) = rt.find("page-block-1").expect("page-block-1");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    let ed = rt.state.pages.get(path).expect("page editor");
    assert_eq!(ed.edit.text, "第一段新增pinyin追加内容\n\n第二段");
    assert_eq!(ed.block.text, "第二段");
    assert_eq!(
        space::page::spans(&ed.edit.text),
        vec![
            (0, "第一段新增pinyin追加内容".len()),
            (
                "第一段新增pinyin追加内容\n\n".len(),
                "第一段新增pinyin追加内容\n\n第二段".len()
            ),
        ]
    );
    let replica_text = rt
        .state
        .documents
        .get(path)
        .expect("document link")
        .shared
        .lock()
        .unwrap()
        .replica
        .as_ref()
        .expect("replica")
        .text();
    assert_eq!(
        replica_text, "第一段新增pinyin追加内容\n\n第二段",
        "on_press must sync unsynced block edits to the CRDT replica"
    );
}

#[test]
fn timeline_index_cache_invalidates_on_non_last_message_and_reaction_mutations() {
    timeline::reset_timeline_index_cache_for_test();
    let mut s = State {
        fixture: true,
        ready: true,
        bots: vec![json!({
            "id": "b1",
            "name": "助手",
            "main": true,
            "team": {"me": "u1"},
        })],
        selected: Some("b1".into()),
        messages: vec![
            json!({"entry": 1, "role": "user", "task_id": "t1", "text": "q1"}),
            json!({"entry": 2, "role": "assistant", "task_id": "t1", "text": "a1-first"}),
            json!({"entry": 3, "role": "assistant", "task_id": "t1", "text": "a1-second"}),
            json!({
                "entry": 4,
                "role": "user",
                "task_id": "t2",
                "text": "q2",
                "author": {"user": "u1", "name": "Me"},
            }),
            json!({"entry": 5, "role": "assistant", "task_id": "t2", "text": "a2"}),
        ],
        reactions: vec![
            json!({"entry": 2, "emoji": "👍", "count": 1}),
            json!({"entry": 5, "emoji": "🎉", "count": 1}),
        ],
        message_keys_revision: 1,
        ..State::default()
    };
    let snapshot = crate::composition::SendSnapshot::capture(
        crate::composition::Scope::new(1, "b1", None),
        "q2",
        &[],
        crate::composition::References::default(),
        crate::composition::ReferenceVersion::default(),
    )
    .expect("valid send snapshot");
    s.retry_sources.insert("t2".into(), snapshot);

    let idx1 = timeline::TimelineIndex::cached(&s);
    assert_eq!(timeline::timeline_index_build_count(), 1);
    assert_eq!(
        idx1.host(&s, &json!("t1"))
            .and_then(|m| m["entry"].as_i64()),
        Some(3),
        "when neither assistant message is rich, the later one hosts t1"
    );

    // 1. Mutate a non-last message's `activity` -> must invalidate cache and switch host to entry 2.
    s.messages[1]["activity"] = json!({"steps": []});
    let idx2 = timeline::TimelineIndex::cached(&s);
    assert_eq!(timeline::timeline_index_build_count(), 2);
    assert_eq!(
        idx2.host(&s, &json!("t1"))
            .and_then(|m| m["entry"].as_i64()),
        Some(2),
        "non-last activity mutation must invalidate cached TimelineIndex"
    );

    // 2. Mutate a non-last message's `notice` -> must invalidate cache and drop entry 2 as host.
    s.messages[1]["notice"] = json!(true);
    let idx3 = timeline::TimelineIndex::cached(&s);
    assert_eq!(timeline::timeline_index_build_count(), 3);
    assert_eq!(
        idx3.host(&s, &json!("t1"))
            .and_then(|m| m["entry"].as_i64()),
        Some(3),
        "non-last notice mutation must invalidate cached TimelineIndex"
    );

    // 3. Mutate a non-last user message's `author` -> must invalidate cache.
    s.messages[3]["author"] = json!({"user": "u2", "name": "Other"});
    let _idx4 = timeline::TimelineIndex::cached(&s);
    assert_eq!(
        timeline::timeline_index_build_count(),
        4,
        "non-last author mutation must invalidate cached TimelineIndex"
    );

    // 4. Mutate a non-last reaction's `entry` -> must invalidate cache.
    s.reactions[0]["entry"] = json!(99);
    let _idx5 = timeline::TimelineIndex::cached(&s);
    assert_eq!(
        timeline::timeline_index_build_count(),
        5,
        "non-last reaction mutation must invalidate cached TimelineIndex"
    );

    // 5. clear_render_caches() must also clear TimelineIndex TLS cache.
    crate::view::clear_render_caches();
    let _idx6 = timeline::TimelineIndex::cached(&s);
    assert_eq!(
        timeline::timeline_index_build_count(),
        6,
        "clear_render_caches() must clear TimelineIndex TLS cache"
    );
}

#[test]
fn escape_during_ime_preedit_keeps_enclosing_modal_open() {
    let esc = KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    };

    // 1. Search modal sheet: Escape while search input has preedit must not clear or close modal.
    let mut s = State {
        fixture: true,
        ready: true,
        bots: vec![json!({"id": "b1", "name": "助手", "main": true})],
        selected: Some("b1".into()),
        panel: Some("search".into()),
        ..State::default()
    };
    s.search.input = TextEdit::new("历史消息");
    s.search.input.focused = true;
    s.search.input.ime(&rune::Ime::Preedit(
        "lishi".into(),
        Some((0, 5)),
        Vec::new(),
    ));
    let mut rt = Runtime::new(s, view, (1280.0, 820.0), Env::new(false, 2.0));
    rt.frame(0.0);
    rt.key(esc.clone());
    rt.frame(0.0);
    assert_eq!(
        rt.state.panel.as_deref(),
        Some("search"),
        "Escape during IME preedit must keep search modal open"
    );
    assert_eq!(rt.state.search.input.text, "历史消息");
    assert!(rt.state.search.input.preedit().is_some());

    // After preedit finishes, Escape clears the search query or closes the modal cleanly.
    rt.update(|s, _| {
        s.search.input.cancel_composition();
    });
    rt.frame(0.0);
    rt.key(esc.clone());
    rt.frame(0.0);
    assert!(
        rt.state.search.input.text.is_empty() || rt.state.panel.is_none(),
        "Escape after preedit finishes should clear query or dismiss modal"
    );

    // 2. Menu-layer modal (`bot-menu` with active group_name preedit): Escape during IME preedit
    //    must keep the menu-layer modal open without dismissing it.
    let mut s2 = State {
        fixture: true,
        ready: true,
        bots: vec![json!({"id": "b1", "name": "助手", "main": true})],
        selected: Some("b1".into()),
        panel: Some("bot-menu".into()),
        ..State::default()
    };
    s2.bot_menu.bot = Some("b1".into());
    s2.bot_menu.group_name = TextEdit::new("分组");
    s2.bot_menu.group_name.focused = true;
    s2.bot_menu.group_name.ime(&rune::Ime::Preedit(
        "fenzu".into(),
        Some((0, 5)),
        Vec::new(),
    ));
    let mut rt2 = Runtime::new(s2, view, (1280.0, 820.0), Env::new(false, 2.0));
    rt2.frame(0.0);
    rt2.key(esc.clone());
    rt2.frame(0.0);
    assert_eq!(
        rt2.state.panel.as_deref(),
        Some("bot-menu"),
        "Escape during IME preedit must keep menu-layer modal open"
    );
    assert_eq!(rt2.state.bot_menu.group_name.text, "分组");
    assert!(rt2.state.bot_menu.group_name.preedit().is_some());

    // Once preedit finishes, Escape dismisses the menu cleanly.
    rt2.update(|s, _| {
        s.bot_menu.group_name.cancel_composition();
    });
    rt2.frame(0.0);
    rt2.key(esc);
    rt2.frame(0.0);
    assert!(
        rt2.state.panel.is_none(),
        "Escape after preedit finishes should dismiss menu-layer modal"
    );
}

// Run in release mode, with one test thread. This measures a dirty frame up to
// GPU submission preparation, not presentation or the refresh rate of a display.
#[test]
#[ignore = "manual frame budget comparison across the registered desktop scenes"]
fn desktop_frame_budget() {
    use crate::fixtures;
    use std::time::Instant;

    let spec = crate::app_spec::workbench(|_, _, _| false);
    type Scene = (&'static str, fn(&mut State));
    let extra: &[Scene] = &[
        ("team-roster", |s| {
            fixtures::chat(s);
            s.bots.extend((0..500).map(|i| json!({
                "id":format!("team-{i}"), "name":format!("Team {i}"), "team":{"department":format!("d-{}", i/20)},
                "last_preview":"Ready", "avatar_emoji":"🤖"
            })));
        }),
        ("folder-500", |s| {
            fixtures::space(s, "mine");
            let files = (0..500).map(|i| json!({"path":format!("mine/doc-{i}.pdf"),"name":format!("doc-{i}.pdf"),"kind":"pdf","size":12345,"modified":1789000000})).collect();
            space::scenes::folder(s, "mine", serde_json::Value::Array(files));
        }),
        ("repositories-1000", |s| {
            fixtures::github_repositories(s);
            let repos = s
                .panel_cache
                .get_mut("/project-updates/repositories")
                .unwrap()
                .as_array_mut()
                .unwrap();
            repos.extend(
                (repos.len()..1000)
                    .rev()
                    .map(|i| json!({"name":format!("org/app-{i:04}")})),
            );
        }),
        ("pulls-200", |s| {
            fixtures::github_widget(s);
            let feed = s
                .panel_cache
                .get_mut("/project-updates?repos=genmuon%2Fgenmubot%2Cexample%2Fwidgets")
                .unwrap();
            for project in feed["projects"].as_array_mut().unwrap() {
                project["updates"] = (1..=100).map(|i| json!({
                    "number":i, "subject":format!("Pull request {i}"), "labels":[{"label":"Merged"}],
                    "updated_at":"2026-11-24T10:00:00+09:00"
                })).collect();
            }
        }),
        ("code-chat", |s| {
            fixtures::chat(s);
            let code = "let number = 123;\n".repeat(10_000);
            s.messages =
                vec![json!({"role":"assistant", "text":format!("```rust\n{code}```"), "entry":1})];
        }),
        ("dated-chat", |s| {
            fixtures::long_chat(s);
            s.chat_ui_fingerprint = Some((1, 1));
            for (i, message) in s.messages.iter_mut().enumerate() {
                let t = i / 2;
                message["created_at"] = format!(
                    "2026-01-{:02}T{:02}:{:02}:00Z",
                    1 + t / 1440,
                    t / 60 % 24,
                    t % 60
                )
                .into();
            }
        }),
        ("loaded-chat", |s| {
            fixtures::long_chat(s);
            s.chat_ui_fingerprint = Some((1, 1));
        }),
    ];
    let filter = std::env::var("GENMUBOT_BENCH_SCENES").ok();
    let mut measured = 0;
    for &(name, setup) in extra.iter().chain(spec.scenes) {
        if filter
            .as_deref()
            .is_some_and(|list| !list.split(',').any(|key| key == name))
        {
            continue;
        }
        measured += 1;
        clear_render_caches();
        let mut state = State {
            fixture: true,
            ..State::default()
        };
        setup(&mut state);
        crate::app_spec::register_title_font(&state.language);
        let mut rt = Runtime::new(state, fixtures::window, (1920., 1080.), Env::new(false, 2.));
        for &font in spec.fonts {
            rt.add_static_font(font);
        }
        rt.set_font_families(spec.families.0, spec.families.1);
        rt.track_marks = true;
        rt.frame(0.);
        rt.settle_all();
        let mut samples = Vec::with_capacity(120);
        for step in 0..132 {
            let start = Instant::now();
            rt.update(|s, _| {
                if step % 2 == 0 {
                    s.composer.text.push('a');
                } else {
                    s.composer.text.pop();
                }
            });
            rt.frame(1. / 120.);
            if step >= 12 {
                samples.push(start.elapsed().as_secs_f64() * 1000.);
            }
        }
        samples.sort_by(f64::total_cmp);
        let missed = samples.iter().filter(|&&ms| ms > 1000. / 120.).count();
        let nodes = rt.elements().len();
        assert!(nodes > 0, "{name}");
        println!(
            "frame,{name},{nodes},{:.4},{:.4},{:.4},{:.4},{missed}",
            samples[59], samples[113], samples[118], samples[119]
        );
    }
    assert!(measured > 0, "no matching desktop scenes");
}

#[test]
fn perf_caches_for_tr_theme_and_markdown_avoid_redundant_recomputation() {
    use std::time::Instant;

    // 1. Theme memoization: repeated with_system calls for unchanged settings rebuild once.
    crate::theme::reset_theme_cache_for_test();
    let s = State {
        glass_mode: "flow".into(),
        colour_theme: "indigo".into(),
        ..State::default()
    };
    let t_cold_start = Instant::now();
    let k0 = crate::theme::with_system(&s, false);
    let theme_cold_ns = t_cold_start.elapsed().as_nanos();
    assert_eq!(crate::theme::theme_build_count(), 1);

    let iters = 5_000usize;
    let t_hot_start = Instant::now();
    for _ in 0..iters {
        let k = crate::theme::with_system(&s, false);
        std::hint::black_box(k.c.bg_accent);
    }
    let theme_hot_ns = t_hot_start.elapsed().as_nanos() / iters as u128;
    assert_eq!(
        crate::theme::theme_build_count(),
        1,
        "unchanged theme state must hit memoized Kit cache"
    );

    // Mutating any theme input invalidates cleanly.
    let s_dark = State {
        theme_mode: "dark".into(),
        glass_mode: "flow".into(),
        colour_theme: "indigo".into(),
        ..State::default()
    };
    let k_dark = crate::theme::with_system(&s_dark, false);
    assert_ne!(k0.dark, k_dark.dark);
    assert_eq!(crate::theme::theme_build_count(), 2);

    // 2. Rendered Markdown cache: repeated draws of a complex message hit the cache once their
    // words and their quote are built.
    markdown::reset_render_cache_stats_for_test();
    let sample_md = "## 性能优化总结\n\n这是一段包含 **加粗**、_斜体_、`inline_code` 与 [链接](https://example.com) 的复杂消息。\n\n- 列表项 1：验证 Markdown `El` 缓存命中\n- 列表项 2：避免每帧重复解析 `pulldown-cmark`\n\n> 引用块与多段落内容保持完全一致。\n";
    let md_cold_start = Instant::now();
    let _ = markdown::reply(&s, sample_md, false, &k0, Some("b1"), false, Some("m1"));
    let md_cold_us = md_cold_start.elapsed().as_micros();
    assert_eq!(markdown::markdown_render_misses(), 2);

    let md_iters = 500usize;
    let md_hot_start = Instant::now();
    for _ in 0..md_iters {
        let el = markdown::reply(&s, sample_md, false, &k0, Some("b1"), false, Some("m1"));
        std::hint::black_box(el);
    }
    let md_hot_us = md_hot_start.elapsed().as_micros() / md_iters as u128;
    assert_eq!(
        markdown::markdown_render_misses(),
        2,
        "unchanged Markdown reply must hit rendered El cache"
    );

    // clear_render_caches() clears both theme and markdown rendered caches.
    clear_render_caches();
    let _ = markdown::reply(&s, sample_md, false, &k0, Some("b1"), false, Some("m1"));
    assert_eq!(markdown::markdown_render_misses(), 4);

    // 3. Lock-free i18n tr() lookup throughput.
    genmubot_client_core::i18n::set_language("zh");
    let tr_iters = 50_000usize;
    let tr_start = Instant::now();
    for _ in 0..tr_iters {
        let label = crate::theme::tr("需要你");
        std::hint::black_box(label);
    }
    let tr_ns = tr_start.elapsed().as_nanos() / tr_iters as u128;

    println!(
        "perf_micro: theme_cold={theme_cold_ns}ns theme_hot={theme_hot_ns}ns md_cold={md_cold_us}us md_hot={md_hot_us}us tr={tr_ns}ns"
    );
}
