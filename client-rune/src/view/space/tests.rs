use super::scenes::fixture;
use super::*;
use crate::view::market::tests::tap;
use rune::{Env, Runtime};
use serde_json::json;

/// A right-click, where a computer opens a row's menu.
fn right_click(rt: &mut Runtime<State>, key: &str) {
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn shelf(size: (f32, f32)) -> Runtime<State> {
    let state = State {
        fixture: true,
        ready: true,
        ..State::default()
    };
    let mut rt = Runtime::new(state, crate::view::view, size, Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    rt
}

fn sent(rt: &Runtime<State>) -> Vec<Op> {
    rt.state
        .actions
        .iter()
        .filter_map(|action| match action {
            Action::Space(request) => Some(request.op.clone()),
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::Space(request) => Some(request.op.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn company_paths_go_to_the_team_entry_without_their_first_part() {
    assert_eq!(route("company"), ("/team/space", ""));
    assert_eq!(route("company/销售/a.md"), ("/team/space", "销售/a.md"));
    assert_eq!(route("mine/company/a.md"), ("/space", "mine/company/a.md"));
    assert_eq!(
        file_route("mine/a b&c.pdf"),
        "/space/file?path=mine%2Fa+b%26c.pdf"
    );
    assert_eq!(parent("mine/项目/a.md"), "mine/项目");
    assert_eq!(parent("shared"), "");
}

#[test]
fn a_comment_sent_clears_the_box_only_if_nothing_was_typed_since() {
    let path = "mine/周报.md";
    let mut s = State::default();
    s.space.begin(Some(1));
    let sent = |s: &mut State, typed: &str| {
        s.pages.entry(path.into()).or_default().notes.edit = TextEdit::new(typed);
        let Some(Action::Space(request)) = s.space.queue(Op::Comment {
            path: path.into(),
            text: "看看".into(),
            quote: String::new(),
            bots: Vec::new(),
        }) else {
            panic!("missing comment");
        };
        receive(s, request, Ok(Reply::Json(json!({"id": "c1"}))));
        s.space.pending.clear();
        s.pages[path].notes.edit.text.clone()
    };
    assert_eq!(sent(&mut s, "看看再说"), "看看再说");
    assert_eq!(sent(&mut s, "看看"), "");
}

#[test]
fn comment_delivery_uses_the_saved_body_and_only_on_personal_pages() {
    let saved = json!({"id": "c1", "text": "@Helper saved", "quote": "fragment"});
    for (path, reply, delivered) in [
        ("mine/page.md", saved.clone(), true),
        ("company/team/page.md", saved.clone(), false),
        ("files/team/page.md", saved, false),
        ("mine/page.md", json!({"id": "c1"}), false),
    ] {
        let mut s = State {
            fixture: true,
            ..State::default()
        };
        s.space.begin(Some(1));
        let Some(Action::Space(request)) = s.space.queue(Op::Comment {
            path: path.into(),
            text: "@Helper submitted".into(),
            quote: "fragment truncated".into(),
            bots: vec!["bot-2".into()],
        }) else {
            panic!("missing comment");
        };
        receive(&mut s, request, Ok(Reply::Json(reply)));
        let messages: Vec<_> = s
            .space
            .pending
            .iter()
            .filter_map(|r| match &r.op {
                Op::Tell { bot, text } => Some((bot.as_str(), text.as_str())),
                _ => None,
            })
            .collect();
        if delivered {
            let expected = page::notes::told(path, "fragment", "@Helper saved");
            assert_eq!(messages, [("bot-2", expected.as_str())]);
            let request = s
                .space
                .pending
                .iter()
                .find(|r| matches!(r.op, Op::Tell { .. }))
                .unwrap()
                .clone();
            let reply = json!({"message":{"bot_id":"bot-2","task_id":"task-2"}});
            assert!(receive(&mut s, request, Ok(Reply::Json(reply))));
            assert!(s.space.handed.is_none());
        } else {
            assert!(messages.is_empty(), "{path}");
        }
    }
}

#[test]
fn the_title_is_the_path_and_its_keys_go_up() {
    let mut rt = shelf((1280.0, 800.0));
    rt.update(|s, _| fixture(s, "deep"));
    rt.frame(0.0);
    let deep = rt.state.space.folder().to_owned();
    // The folders above the one before this are behind the … key, top first.
    tap(&mut rt, CRUMBS);
    assert_eq!(rt.state.panel.as_deref(), Some(CRUMBS));
    tap(&mut rt, "space-crumb-1");
    assert!(rt.state.panel.is_none());
    assert_eq!(rt.state.space.folder(), "mine");
    assert!(
        rt.find(CRUMBS).is_none(),
        "one folder in, nothing is hidden"
    );
    // The one before this is a press away, as the arrow was. Over it the pointer is the
    // arrow, not the header's hand that picks the pane up.
    rt.update(move |s, _| s.space.trail = trail_of(s, &deep));
    rt.frame(0.0);
    for key in [CRUMBS, "space-back"] {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.0);
        assert_eq!(rt.cursor(), rune::Cursor::Default, "{key}");
    }
    tap(&mut rt, "space-back");
    assert_eq!(rt.state.space.folder(), "mine/项目");
    tap(&mut rt, "space-back");
    tap(&mut rt, "space-back");
    assert_eq!(rt.state.space.folder(), "");
    assert!(rt.find("space-back").is_none(), "the top has no way up");
}

#[test]
fn a_long_folder_above_ends_short_of_the_chevron() {
    let mut rt = shelf((1280.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "deep");
        for (_, name) in &mut s.space.trail {
            *name = "05_夏の旅行で撮った写真のまとめ".into();
        }
    });
    rt.frame(0.0);
    let key = rt.presented("space-back").unwrap().0;
    let name = rt.presented("space-back-name").unwrap().0;
    let title = rt.presented("space-title").unwrap().0;
    assert!(
        name[0] + name[2] <= key[0] + key[2] + 0.5,
        "{name:?} {key:?}"
    );
    assert!(key[0] + key[2] < title[0], "{key:?} {title:?}");
    // This folder keeps its share, and stops short of the search key.
    assert!(title[2] >= 72.0, "{title:?}");
    let search = rt.presented("space-search").unwrap().0;
    assert!(title[0] + title[2] <= search[0], "{title:?} {search:?}");

    // Measure the spare room with both names visible. The same names can fit in
    // the default pane on one platform and need truncation on another.
    rt.update(|s, _| {
        let n = s.space.trail.len();
        s.space.trail[n - 2].1 = "资料空间".into();
        s.space.trail[n - 1].1 = "第三季度汇总报告".into();
        s.island_dock.panel.right += 140.0;
    });
    let mut widths = |cut: f32| {
        rt.update(move |s, _| s.island_dock.panel.right -= cut);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let row = rt.presented("space-crumbs-row").unwrap().0;
        let title = rt.presented("space-title").unwrap().0;
        let spare = row[0] + row[2] - title[0] - title[2];
        (rt.presented("space-back").unwrap().0[2], title[2], spare)
    };
    // The folder above gives way before this folder's name loses a character.
    let (back, whole, spare) = widths(0.0);
    let (squeezed, kept, _) = widths(spare + 16.0);
    assert!(squeezed >= 28.0, "{squeezed}");
    assert!(squeezed < back - 1.0, "{squeezed} {back}");
    assert!(kept >= whole - 0.5, "{kept} {whole}");
}

#[test]
fn return_in_the_comment_box_picks_the_highlighted_name_instead_of_sending() {
    let path = "company/team/report.md";
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "");
        page::scene(s, path, "# report", &[]);
        page::notes::scene(s, path, vec![], &["Sam", "Sara"], "", "Thanks @Sa");
    });
    rt.frame(0.0);
    let key = |rt: &mut Runtime<State>, key| {
        rt.key(rune::KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
    };
    key(&mut rt, rune::Key::Down);
    // A screen reader hears which name the arrows moved to.
    fn selected(node: &rune::rune_json::Value, key: &str) -> Option<bool> {
        if node["key"] == key {
            let states = node["states"].as_array();
            return Some(states.is_some_and(|s| s.iter().any(|s| s == "selected")));
        }
        node["children"]
            .as_array()?
            .iter()
            .find_map(|c| selected(c, key))
    }
    let tree = rt.accessibility_json();
    assert_eq!(selected(&tree, "page-notes-name-0"), Some(false));
    assert_eq!(selected(&tree, "page-notes-name-1"), Some(true));
    key(&mut rt, rune::Key::Enter);
    assert_eq!(rt.state.pages[path].notes.edit.text, "Thanks @Sara ");
    assert!(sent(&rt).is_empty());
    // With the list closed, Return sends.
    key(&mut rt, rune::Key::Enter);
    assert!(matches!(sent(&rt)[..], [Op::Comment { .. }]));
}

#[test]
fn replying_to_a_company_member_keeps_the_draft_and_only_posts_the_comment() {
    let path = "company/team/report.md";
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "");
        s.bots = vec![json!({"id": "personal-bot", "name": "Sam"})];
        page::scene(s, path, "# report", &[]);
        page::notes::scene(
            s,
            path,
            vec![json!({"id": "n1", "who": "Sam", "text": "Hi"})],
            &["Sam"],
            "excerpt",
            "Thanks ",
        );
    });
    tap(&mut rt, "page-note-reply-n1");
    assert_eq!(rt.state.pages[path].notes.edit.text, "Thanks @Sam ");
    tap(&mut rt, "page-notes-send");
    assert_eq!(
        sent(&rt),
        [Op::Comment {
            path: path.into(),
            text: "Thanks @Sam".into(),
            quote: "excerpt".into(),
            bots: vec![]
        }]
    );
    answer(
        &mut rt,
        json!({"id": "n2", "text": "Thanks @Sam", "quote": "excerpt"}),
    );
    assert!(sent(&rt).iter().all(|op| !matches!(op, Op::Tell { .. })));
}

#[test]
fn a_saved_message_opens_as_a_page_and_a_cited_folder_opens_the_pane_there() {
    let mut s = State::default();
    s.space.begin(Some(3));
    save(&mut s, "## 周报:本周\n内容");
    let Some(Action::Space(saved)) = s.actions.pop() else {
        panic!("missing save");
    };
    assert_eq!(
        saved.op,
        Op::Save {
            name: "周报本周.md".into(),
            text: "## 周报:本周\n内容".into()
        }
    );
    let page = json!({"path": "mine/周报本周.md", "name": "周报本周.md", "kind": "page"});
    assert!(receive(&mut s, saved, Ok(Reply::Json(page.clone()))));
    assert_eq!(s.space.folder(), "mine");
    // What each item is, its folder's listing says, not its name.
    let folder = json!({"path": "mine/v1.0", "name": "v1.0", "kind": "folder"});
    let list = |s: &mut State| {
        let Some(Action::Space(list)) = s.space.queue(Op::List("mine".into())) else {
            panic!("missing list");
        };
        let items = json!({"items": [page.clone(), folder.clone()], "writable": true});
        assert!(receive(s, list, Ok(Reply::Json(items))));
    };
    list(&mut s);
    assert_eq!(s.space_shown().as_deref(), Some("mine/周报本周.md"));
    go_to(&mut s, "mine/v1.0/");
    assert!(s.space.shown.is_none());
    list(&mut s);
    assert_eq!(s.space.folder(), "mine/v1.0");
    assert!(s.space.shown.is_none());
}

#[test]
fn notes_opens_existing_agents_md_without_creating_a_copy_even_with_empty_cache() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "mine");
        // Stale listing has no AGENTS.md (even though the server may already have one).
        s.space
            .listings
            .insert("mine".into(), Ok((Vec::new(), true)));
    });
    tap(&mut rt, ADD);
    tap(&mut rt, "space-new-notes");
    let Some(Action::Space(request)) = rt.state.actions.pop() else {
        panic!("missing Op::Notes");
    };
    assert_eq!(request.op, Op::Notes("mine".into()));

    // Fresh listing already contains AGENTS.md (even different case): open directly, never POST /new.
    let mut created = false;
    let Reply::Json(existing) = notes_in(
        "mine",
        |url| {
            assert_eq!(url, "/space?path=mine");
            Ok(json!({
                "items": [{"path": "mine/agents.md", "name": "agents.md", "kind": "page"}],
                "writable": true
            }))
        },
        |_, _| {
            created = true;
            unreachable!("must not create AGENTS 2.md")
        },
    )
    .unwrap() else {
        panic!("expected json reply");
    };
    assert!(!created);
    assert_eq!(existing["path"], "mine/agents.md");

    // Company space existing AGENTS.md gets its `company/` prefix without calling POST /new.
    let Reply::Json(company_existing) = notes_in(
        "company/sales",
        |url| {
            assert_eq!(url, "/team/space?path=sales");
            Ok(json!({
                "items": [{"path": "sales/AGENTS.md", "name": "AGENTS.md", "kind": "page"}],
                "writable": true
            }))
        },
        |_, _| unreachable!("must not create duplicate company AGENTS.md"),
    )
    .unwrap() else {
        panic!("expected json reply");
    };
    assert_eq!(company_existing["path"], "company/sales/AGENTS.md");

    // When missing on the server, POST /new creates AGENTS.md.
    let Reply::Json(made) = notes_in(
        "mine",
        |_| Ok(json!({"items": [], "writable": true})),
        |url, body| {
            assert_eq!(url, "/space/new");
            assert_eq!(
                body,
                json!({"folder": "mine", "kind": "page", "name": "AGENTS.md"})
            );
            Ok(json!({"path": "mine/AGENTS.md", "name": "AGENTS.md", "kind": "page"}))
        },
    )
    .unwrap() else {
        panic!("expected json reply");
    };
    assert_eq!(made["path"], "mine/AGENTS.md");

    // Receiving the Op::Notes reply opens it in CARD and invalidates the stale listing.
    rt.update(|s, _| {
        assert!(receive(s, request, Ok(Reply::Json(existing))));
    });
    assert_eq!(rt.state.space_shown().as_deref(), Some("mine/agents.md"));
    assert_eq!(rt.state.panel.as_deref(), Some(CARD));
    assert!(!rt.state.space.listings.contains_key("mine"));
}

#[test]
fn go_to_rejects_invalid_paths_without_changing_state() {
    let mut s = State::default();
    s.space.begin(Some(3));
    s.space.trail = trail_of(&s, "mine/docs");
    let existing = json!({"path": "mine/docs/a.md", "name": "a.md", "kind": "page"});
    s.space.shown = Some(existing.clone());
    s.space
        .listings
        .insert("mine/docs".into(), Ok((vec![], true)));

    for bad in [
        "",
        "/",
        "mine/../etc",
        "mine/.hidden",
        "mine/.",
        "mine//a",
        "bots/foo",
        "bots/b/skills/a.md",
        "files/../secret",
        "other/a.md",
        "mine/a\tb",
        "mine/a\nb",
        "mine/a\0b",
        "mine/a\\b",
        "mine/a:b",
        "company/../secret",
    ] {
        go_to(&mut s, bad);
        assert_eq!(s.space.folder(), "mine/docs", "bad path: {bad:?}");
        assert_eq!(s.space.shown, Some(existing.clone()), "bad path: {bad:?}");
        assert!(s.space.going.is_none(), "bad path: {bad:?}");
        assert!(s.actions.is_empty(), "bad path: {bad:?}");
        assert!(
            s.space.listings.contains_key("mine/docs"),
            "bad path: {bad:?}"
        );
    }
}

#[test]
fn go_to_clears_stale_search_and_preview_state() {
    let mut s = State::default();
    s.space.begin(Some(3));
    s.space.trail = trail_of(&s, "mine");
    s.space.shown = Some(json!({"path": "mine/old.md", "name": "old.md", "kind": "page"}));
    s.space.search = Some(TextEdit::new("query"));
    s.space.found = Some(("query".into(), Ok(vec![])));
    s.space.asked = Some("query".into());
    s.space.image = Some(("mine/pic.png".into(), Err("old".into())));
    s.space.version = Some(("v1".into(), Ok("old".into())));
    s.space.versions = Some(Ok(vec![]));
    s.space.moving = Some(json!({"path": "mine/old.md"}));
    s.panel = Some(CARD.into());

    go_to(&mut s, "mine/v1.0");
    assert!(s.panel.is_none());
    assert!(s.space.shown.is_none());
    assert!(s.space.search.is_none());
    assert!(s.space.found.is_none());
    assert!(s.space.asked.is_none());
    assert!(s.space.image.is_none());
    assert!(s.space.version.is_none());
    assert!(s.space.versions.is_none());
    assert!(s.space.moving.is_none());
    assert_eq!(s.space.folder(), "mine");
    assert_eq!(s.space.going.as_deref(), Some("mine/v1.0"));

    let Some(Action::Space(list)) = s.space.queue(Op::List("mine".into())) else {
        panic!("missing list");
    };
    let folder = json!({"path": "mine/v1.0", "name": "v1.0", "kind": "folder"});
    assert!(receive(
        &mut s,
        list,
        Ok(Reply::Json(json!({"items": [folder], "writable": true})))
    ));
    assert_eq!(s.space.folder(), "mine/v1.0");
    assert!(s.space.going.is_none());

    go_to(&mut s, "bots/b/outputs/r.md");
    assert_eq!(s.space.folder(), "bots/b/outputs");
    assert_eq!(s.space.going.as_deref(), Some("bots/b/outputs/r.md"));

    // Root links navigate directly to the top-level folder.
    go_to(&mut s, "company/");
    assert_eq!(s.space.folder(), "company");
    assert!(s.space.going.is_none());

    // Company Space ("files/...") links navigate into the company files tree.
    go_to(&mut s, "files/HR/handbook.md");
    assert_eq!(s.space.folder(), "files/HR");
    assert_eq!(s.space.going.as_deref(), Some("files/HR/handbook.md"));
    go_to(&mut s, "files/");
    assert_eq!(s.space.folder(), "files");
    assert!(s.space.going.is_none());
}

#[test]
fn save_sanitizes_control_chars_and_spaced_dots_into_valid_segments() {
    let valid_segment = |name: &str| {
        !name.is_empty()
            && name.len() <= 255
            && !name.starts_with('.')
            && name.trim() == name
            && !name.contains(['/', '\\', '\0', ':'])
            && !name.chars().any(char::is_control)
    };
    for (input, expected) in [
        ("foo\tbar\x07\nbaz", "foobar.md"),
        (". .\n正文", "未命名.md"),
        (".. .. 摘要\n正文", "摘要.md"),
        ("# \x1b标题\0\t/a\\b:c\n正文", "标题abc.md"),
        ("   . . .   \n正文", "未命名.md"),
    ] {
        let mut s = State::default();
        s.space.begin(Some(3));
        save(&mut s, input);
        let Some(Action::Space(Request {
            op: Op::Save { name, .. },
            ..
        })) = s.actions.pop()
        else {
            panic!("missing Op::Save for {input:?}");
        };
        assert!(
            valid_segment(&name),
            "invalid segment {name:?} for {input:?}"
        );
        assert_eq!(name, expected, "input: {input:?}");
    }
}

#[test]
fn a_file_from_a_message_is_copied_to_my_files_and_the_copy_is_edited() {
    let mut s = State::default();
    s.space.begin(Some(3));
    for (name, kind, shown) in [
        ("报价.xlsx", "file", "file"),
        ("说明.md", "page", "page"),
        ("config.json", "file", "text"),
    ] {
        assert!(keeps(name));
        s.panel = Some("content".into());
        keep_copy(&mut s, "/files/1".into(), name.into());
        let Some(Action::Space(asked)) = s.actions.pop() else {
            panic!("nothing asked");
        };
        // Said where it was pressed, and pressed again.
        assert!(receive(&mut s, asked, Err("没能保存".into())));
        assert!(s.content_status.is_some() && s.space.error.is_none());
        keep_copy(&mut s, "/files/1".into(), name.into());
        let Some(Action::Space(asked)) = s.actions.pop() else {
            panic!("nothing asked");
        };
        let path = format!("mine/{name}");
        let item = json!({"path": path, "name": name, "kind": kind});
        assert!(receive(&mut s, asked, Ok(Reply::Json(item))));
        assert_eq!(s.panel.as_deref(), Some(CARD), "{name}");
        let now = s.space.shown.as_ref().unwrap();
        assert_eq!((&now["path"], &now["kind"]), (&json!(path), &json!(shown)));
        assert_eq!(s.space.folder(), "mine");
    }
    assert!(!keeps("a.pdf") && !keeps("a.docx"));
}

#[test]
fn replies_follow_the_generation_and_company_items_get_their_prefix_back() {
    let mut s = State::default();
    s.space.begin(Some(3));
    let Some(Action::Space(company)) = s.space.queue(Op::List("company".into())) else {
        panic!("missing company read");
    };
    assert!(s.space.queue(Op::List("company".into())).is_none());
    let Some(Action::Space(old)) = s.space.queue(Op::List("mine".into())) else {
        panic!("missing read");
    };
    let listed =
        json!({"items": [{"path": "销售", "name": "销售", "kind": "folder"}], "writable": true});
    assert!(receive(&mut s, company, Ok(Reply::Json(listed))));
    assert_eq!(s.space.company, Some(true));
    let Some(Ok((items, true))) = s.space.listings.get("company") else {
        panic!("company listing not kept");
    };
    assert_eq!(items[0]["path"], "company/销售");
    // A restarted backend: what the old one answers is dropped.
    s.space.begin(Some(4));
    assert!(!receive(&mut s, old, Ok(Reply::Json(json!({"items": []})))));
    assert!(s.space.listings.is_empty());
    let Some(Action::Space(made)) = s.space.queue(Op::New {
        folder: "mine".into(),
        kind: "page",
        name: None,
    }) else {
        panic!("missing new page");
    };
    s.space
        .listings
        .insert("mine".into(), Ok((Vec::new(), true)));
    let page = json!({"path": "mine/未命名.md", "name": "未命名.md", "kind": "page"});
    assert!(receive(&mut s, made, Ok(Reply::Json(page))));
    assert_eq!(s.space_shown().as_deref(), Some("mine/未命名.md"));
    assert!(
        !s.space.listings.contains_key("mine"),
        "the folder is read again"
    );
    let Some(Action::Space(gone)) = s.space.queue(Op::Delete("mine/未命名.md".into())) else {
        panic!("missing delete");
    };
    assert!(s.space.busy());
    assert!(receive(&mut s, gone, Ok(Reply::Json(json!({"ok": true})))));
    assert!(s.space.shown.is_none() && !s.space.busy());
    // A table imported into the company opens as the company's.
    let Some(Action::Space(imported)) = s.space.queue(Op::Import {
        folder: "company/销售".into(),
        name: "客户.csv".into(),
        file: PathBuf::new(),
    }) else {
        panic!("missing import");
    };
    let table = json!({"path": "销售/客户.table", "name": "客户.table", "kind": "table"});
    assert!(receive(
        &mut s,
        imported,
        Ok(answered("/team/space", table))
    ));
    assert_eq!(s.space_shown().as_deref(), Some("company/销售/客户.table"));
}

#[test]
fn dragging_a_space_file_to_a_mailbox_stages_a_reference_without_sending() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        crate::fixtures::mail_inbox(s);
        fixture(s, "mine");
        s.mail.session = s.backend_session;
        s.island_dock.layout.columns = vec![vec![BOOKMARK.into()], vec!["fixture-mail".into()]];
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let from = rt.find("space-item-mine/合同.docx").unwrap();
    let to = rt.find("mail-message-0").unwrap();
    rt.pointer_down(from.0, from.1);
    rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
    rt.frame(0.0);
    rt.pointer_move(to.0, to.1);
    rt.frame(0.0);
    rt.pointer_up(to.0, to.1);
    rt.frame(0.0);
    assert_eq!(rt.state.mail.card.as_deref(), Some("fixture-mail"));
    let draft = rt.state.mail.compose().unwrap();
    assert_eq!(draft.files.len(), 1);
    assert_eq!(draft.files[0].name, "合同.docx");
    assert!(rt.state.mail.actions.is_empty());
    assert!(!rt.state.attachment_busy());
}

#[test]
fn a_file_dragged_onto_the_chat_is_added_to_it_as_a_letter_is() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "mine");
        s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
        s.selected = Some("b1".into());
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let from = rt.find("space-item-mine/合同.docx").unwrap();
    let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
    let to = (left + width * 0.5, top + height * 0.4);
    rt.pointer_down(from.0, from.1);
    rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
    rt.frame(0.0);
    // The same chip a letter rides on follows the pointer, and the chat shows its veil.
    assert!(rt.find("mail-drag-chip").is_some());
    rt.pointer_move(to.0, to.1);
    rt.frame(0.0);
    assert!(rt.find("drop-veil").is_some());
    rt.pointer_up(to.0, to.1);
    rt.frame(0.0);
    assert!(rt.find("mail-drag-chip").is_none() && rt.find("drop-veil").is_none());
    assert_eq!(rt.state.space_shown(), None, "a drag is not a click");
    let request = rt.state.space.pending.last().cloned().unwrap();
    assert!(matches!(&request.op, Op::ToChat { path, name, scope, .. }
        if path == "mine/合同.docx" && name == "合同.docx" && scope.bot == "b1"));
    // Send waits from the drop on, while the file is still being read.
    assert!(rt.state.attachment_busy());
    rt.update(|s, _| {
        receive(s, request.clone(), Ok(Reply::Bytes(b"docx".to_vec())));
    });
    assert!(matches!(rt.state.actions.last(),
        Some(Action::UploadBytes { name, bytes, .. }) if name == "合同.docx" && bytes == b"docx"));
    assert!(rt.state.attachment_busy(), "until the upload is in");
    // A file that cannot be read gives its place back.
    rt.update(|s, _| {
        s.uploads.clear();
        let Op::ToChat { scope, .. } = &request.op else {
            unreachable!()
        };
        let key = s.hold_attachment(scope, "合同.docx".into(), None).unwrap();
        let mut failed = request.clone();
        if let Op::ToChat { key: held, .. } = &mut failed.op {
            *held = key;
        }
        s.space.pending.push(failed.clone());
        receive(s, failed, Err("打不开".into()));
    });
    assert!(!rt.state.attachment_busy());
    assert!(rt.state.error.is_some());
}

fn drag_to_chat(rt: &mut Runtime<State>, key: &str) {
    let from = rt.find(key).unwrap();
    let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
    let to = (left + width * 0.5, top + height * 0.4);
    rt.pointer_down(from.0, from.1);
    rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
    rt.frame(0.0);
    rt.pointer_move(to.0, to.1);
    rt.frame(0.0);
    rt.pointer_up(to.0, to.1);
    rt.frame(0.0);
}

fn chat_on(s: &mut State) {
    fixture(s, "mine");
    s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
    s.selected = Some("b1".into());
}

#[test]
fn a_folder_dragged_onto_the_chat_goes_as_one_zip() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| chat_on(s));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    drag_to_chat(&mut rt, "space-item-mine/项目");
    let request = rt.state.space.pending.last().cloned().unwrap();
    assert!(
        matches!(&request.op, Op::ToChat { path, name, folder: true, .. }
        if path == "mine/项目" && name == "项目.zip")
    );
    assert!(rt.state.attachment_busy());
    assert_eq!(rt.state.composer.text, "", "no link is written for it");
}

#[test]
fn a_folder_is_packed_with_everything_under_it() {
    let list = |folder: &str| {
        Ok(match folder {
            "company/销售" => json!({"items": [
                {"path": "销售/报价.md", "name": "报价.md", "kind": "page", "size": 2},
                {"path": "销售/图", "name": "图", "kind": "folder"},
            ]}),
            "company/销售/图" => json!({"items": [
                {"path": "销售/图/店.png", "name": "店.png", "kind": "image", "size": 3},
            ]}),
            _ => json!({"items": []}),
        })
    };
    let read = |path: &str, _room: usize| Ok(path.as_bytes().to_vec());
    let zip = pack("company/销售", "销售", list, read).unwrap();
    assert_eq!(&zip[..4], b"PK\x03\x04");
    // The end record counts both files; each is named under the folder.
    let end = &zip[zip.len() - 22..];
    assert_eq!(&end[..4], b"PK\x05\x06");
    assert_eq!(u16::from_le_bytes([end[10], end[11]]), 2);
    let text = String::from_utf8_lossy(&zip);
    assert!(text.contains("销售/报价.md") && text.contains("销售/图/店.png"));
    assert!(
        text.contains("company/销售/图/店.png"),
        "read from the company's own path"
    );
    assert_eq!(pack("mine/空", "空", list, read), Err(tr("空文件夹")));
    let big = |_: &str| {
        Ok(
            json!({"items": [{"path": "mine/大/a.bin", "name": "a.bin", "kind": "file",
            "size": UPLOAD_LIMIT + 1}]}),
        )
    };
    assert_eq!(
        pack("mine/大", "大", big, read),
        Err(tr("文件太大，单个不能超过 25 MB。"))
    );
}

#[test]
fn at_walks_the_space_and_adds_a_file_or_a_whole_folder() {
    let mut rt = shelf((1180.0, 800.0));
    let ask = |s: &mut State, words: &str| {
        s.uploads.clear();
        s.space.pending.clear();
        s.composer = TextEdit::new(words);
        s.composer.set_selection(words.len(), words.len());
        s.composer.focused = true;
        crate::view::conversation::mentions::sync(s);
    };
    rt.update(|s, _| {
        chat_on(s);
        ask(s, "看看 @");
    });
    tap(&mut rt, "mention-option-space");
    tap(&mut rt, "mention-option-space:mine");
    assert!(rt.find("mention-option-space-whole").is_none());
    tap(&mut rt, "mention-option-space:mine/合同.docx");
    assert_eq!(rt.state.composer.text, "看看 ");
    assert!(matches!(&rt.state.space.pending.last().unwrap().op,
        Op::ToChat { path, name, folder: false, .. }
            if path == "mine/合同.docx" && name == "合同.docx"));
    // A folder made in it is looked into, then added whole.
    rt.update(|s, _| ask(s, "@"));
    tap(&mut rt, "mention-option-space");
    tap(&mut rt, "mention-option-space:mine");
    tap(&mut rt, "mention-option-space:mine/项目");
    assert!(matches!(&rt.state.space.pending.last().unwrap().op,
        Op::List(path) if path == "mine/项目"));
    // A folder that could not be read is asked for again when walked into again.
    rt.update(|s, _| {
        let list = s.space.pending.last().cloned().unwrap();
        receive(s, list, Err("断了".into()));
    });
    tap(&mut rt, "mention-option-space-parent");
    tap(&mut rt, "mention-option-space:mine/项目");
    assert!(matches!(&rt.state.space.pending.last().unwrap().op,
        Op::List(path) if path == "mine/项目"));
    rt.update(|s, _| {
        s.space.pending.clear();
        super::scenes::folder(
            s,
            "mine/项目",
            json!([
                {"path": "mine/项目/计划.md", "name": "计划.md", "kind": "page", "size": 10},
            ]),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("mention-option-space:mine/项目/计划.md").is_some());
    tap(&mut rt, "mention-option-space-whole");
    assert_eq!(rt.state.composer.text, "");
    assert!(matches!(&rt.state.space.pending.last().unwrap().op,
        Op::ToChat { path, name, folder: true, .. }
            if path == "mine/项目" && name == "项目.zip"));
}

#[test]
fn dragging_a_file_onto_chat_while_disconnected_does_not_leak_attachment_hold() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "mine");
        s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
        s.selected = Some("b1".into());
        s.space.session = None;
    });
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let from = rt.find("space-item-mine/合同.docx").unwrap();
    let ([left, top, width, height], _) = rt.presented("chat-surface").unwrap();
    let to = (left + width * 0.5, top + height * 0.4);
    rt.pointer_down(from.0, from.1);
    rt.pointer_move(from.0 + 40.0, from.1 + 20.0);
    rt.frame(0.0);
    rt.pointer_move(to.0, to.1);
    rt.frame(0.0);
    rt.pointer_up(to.0, to.1);
    rt.frame(0.0);
    assert!(!rt.state.attachment_busy());
    assert!(rt.state.space.pending.is_empty());
    assert!(
        !rt.state
            .actions
            .iter()
            .any(|action| matches!(action, Action::Space(_)))
    );
}

#[test]
fn stale_to_chat_reply_after_session_switch_releases_hold_without_uploading_or_erroring() {
    let mut s = State {
        ready: true,
        fixture: true,
        bots: vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})],
        selected: Some("b1".into()),
        backend_session: Some(7),
        ..State::default()
    };
    s.space.begin(Some(7));
    let scope = s.attachment_scope().unwrap();

    // Stale Ok(Reply::Bytes) after switching to session 8 releases any leftover hold,
    // does not dispatch UploadBytes, and leaves space.error untouched.
    let key_ok = s.hold_attachment(&scope, "合同.docx".into(), None).unwrap();
    let Some(Action::Space(req_ok)) = s.space.queue(Op::ToChat {
        path: "mine/合同.docx".into(),
        name: "合同.docx".into(),
        scope: scope.clone(),
        key: key_ok,
        folder: false,
    }) else {
        panic!("missing ToChat request");
    };
    assert!(s.attachment_busy());
    s.space.begin(Some(8));
    s.actions.clear();
    assert!(receive(&mut s, req_ok, Ok(Reply::Bytes(b"docx".to_vec()))));
    assert!(!s.attachment_busy());
    assert!(s.space.error.is_none());
    assert!(
        !s.actions
            .iter()
            .any(|action| matches!(action, Action::UploadBytes { .. }))
    );

    // Stale Err(...) from session 7 while on session 8 releases any leftover hold,
    // does not dispatch UploadBytes, and does not write the old error into the new session.
    s.space.begin(Some(7));
    let key_err = s
        .hold_attachment(&scope, "报价单.pdf".into(), None)
        .unwrap();
    let Some(Action::Space(req_err)) = s.space.queue(Op::ToChat {
        path: "mine/报价单.pdf".into(),
        name: "报价单.pdf".into(),
        scope,
        key: key_err,
        folder: false,
    }) else {
        panic!("missing ToChat request");
    };
    assert!(s.attachment_busy());
    s.space.begin(Some(8));
    s.actions.clear();
    assert!(receive(&mut s, req_err, Err("打不开".into())));
    assert!(!s.attachment_busy());
    assert!(s.space.error.is_none());
    assert!(s.error.is_none());
    assert!(
        !s.actions
            .iter()
            .any(|action| matches!(action, Action::UploadBytes { .. }))
    );
}

#[test]
fn detached_space_menus_use_window_local_coordinates() {
    let size = (1180.0, 800.0);
    let mut rt = rune::App::new(rune::AppSpec::new(
        "Workbench",
        size,
        || State {
            ready: true,
            fixture: true,
            ..State::default()
        },
        crate::view::view,
    ))
    .turn_scope_with_key(crate::view::popout::enter, crate::view::popout::leave)
    .headless_runtime(size, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.update(|s, tx| {
        fixture(s, "mine");
        assert_eq!(menu_anchor(s, ADD).as_deref(), Some(ADD));
        crate::view::island_dock::fixture_detach(s, BOOKMARK, tx);
    });
    rt.frame(0.0);
    let key = rt.shared_window_keys()[0].to_owned();
    rt.with_window(&key, |w| right_click(w, "space-item-mine/周报.md"))
        .unwrap();
    rt.frame(0.0);
    assert_eq!(rt.state.panel.as_deref(), Some(MENU));
    assert!(rt.state.menu_at.is_some());
    assert!(rt.find("menu-layer").is_none());
    rt.with_window(&key, |w| {
        w.frame(0.0);
        assert!(w.find("menu-layer").is_some());
    })
    .unwrap();
    assert_eq!(menu_anchor(&rt.state, ADD).as_deref(), Some(ADD));
    assert_eq!(menu_anchor(&rt.state, CRUMBS).as_deref(), Some(CRUMBS));
}

#[test]
fn the_phone_recent_menu_stays_anchored_when_the_root_arrives() {
    let mut rt = shelf((390.0, 844.0));
    rt.update(|s, _| {
        fixture(s, "");
        s.space.listings.remove("");
    });
    rt.frame(0.0);
    assert!(rt.find("island-more-space").is_none());
    assert!(rt.find("space-recent").is_some());
    tap(&mut rt, "space-recent");
    assert_eq!(rt.state.space_shown().as_deref(), Some("recent"));
    tap(&mut rt, "space-back");
    assert!(rt.find("space-recent").is_some());
    rt.update(|s, _| {
        s.space.listings.insert(
            String::new(),
            Ok((
                vec![json!({"path":"mine","kind":"folder","name":"Mine"})],
                false,
            )),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("space-recent").is_none());
    assert!(rt.find("space-item-recent").is_some());
    assert!(rt.find("island-more-space").is_none());
}

#[test]
fn the_bookmark_walks_into_folders_opens_a_page_with_the_server_and_leaves_it() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, ""));
    rt.frame(0.0);
    assert!(rt.find("space-pane").is_some());
    // The top is the server's categories: nothing to add, rename or delete there.
    assert!(rt.find("island-more-space").is_none());
    assert!(rt.find(ADD).is_none());
    assert!(rt.find("space-recent").is_none());
    right_click(&mut rt, "space-item-mine");
    assert_ne!(rt.state.panel.as_deref(), Some(MENU));
    tap(&mut rt, "space-item-mine");
    assert_eq!(rt.state.space.folder(), "mine");
    let bookmark = rt.presented("space-bookmark-folder").unwrap().0;
    let parent = rt.presented("space-back").unwrap().0;
    assert!(bookmark[0] + bookmark[2] <= parent[0]);
    assert!(rt.find("island-more-space").is_none());
    assert!(rt.find(ADD).is_some());
    tap(&mut rt, "space-item-mine/周报.md");
    assert_eq!(rt.state.space_shown().as_deref(), Some("mine/周报.md"));
    // The page opens in a card over the window; the pane stays on its folder.
    assert_eq!(rt.state.panel.as_deref(), Some(CARD));
    assert!(rt.find("space-card-title").is_some());
    assert!(rt.find("space-item-mine/周报.md").is_some());
    // The controller's poll keeps the shown page open with the server.
    rt.update(|s, _| {
        poll(s, &mut Tx::default());
    });
    assert!(rt.state.opening.contains("mine/周报.md"));
    assert!(
        rt.state
            .actions
            .iter()
            .any(|action| matches!(action, Action::OpenDocument(path) if path == "mine/周报.md"))
    );
    tap(&mut rt, "space-card-close");
    rt.update(|s, _| {
        poll(s, &mut Tx::default());
    });
    assert!(rt.state.space.shown.is_none());
    assert!(rt.state.panel.is_none());
    assert!(
        !rt.state.opening.contains("mine/周报.md"),
        "closing it closes it"
    );
    tap(&mut rt, "space-back");
    assert_eq!(rt.state.space.folder(), "");
    tap(&mut rt, "space-minimize");
    assert!(rt.find("space-pane").is_none());
    assert!(sent(&rt).is_empty(), "a scene reads nothing");
}

#[test]
fn new_rename_and_delete_go_to_the_server_and_delete_asks_first() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, "mine"));
    rt.frame(0.0);
    tap(&mut rt, ADD);
    tap(&mut rt, "space-new-table");
    assert_eq!(
        sent(&rt),
        [Op::New {
            folder: "mine".into(),
            kind: "table",
            name: None,
        }]
    );
    rt.update(|s, _| {
        s.actions.clear();
        s.space.pending.clear();
    });
    right_click(&mut rt, "space-item-mine/报价单.pdf");
    tap(&mut rt, "space-rename");
    assert!(rt.find("space-rename-input").is_some());
    rt.update(|s, _| s.space.name = TextEdit::new("报价单 v2.pdf"));
    tap(&mut rt, "space-rename-save");
    assert_eq!(
        sent(&rt),
        [Op::Rename {
            path: "mine/报价单.pdf".into(),
            name: "报价单 v2.pdf".into()
        }]
    );
    rt.update(|s, _| {
        s.actions.clear();
        s.space.pending.clear();
        s.space.renaming = None;
    });
    right_click(&mut rt, "space-item-mine/项目");
    tap(&mut rt, "space-delete");
    assert!(
        sent(&rt).is_empty(),
        "nothing is deleted before the confirmation"
    );
    tap(&mut rt, "space-delete-confirm");
    assert_eq!(sent(&rt), [Op::Delete("mine/项目".into())]);
}

/// Answers what the pane sent last with `reply`.
fn answer(rt: &mut Runtime<State>, reply: Value) {
    let request = rt
        .state
        .space
        .pending
        .last()
        .cloned()
        .expect("nothing sent");
    rt.update(|s, _| {
        receive(s, request, Ok(Reply::Json(reply)));
    });
    rt.frame(0.0);
}

#[test]
fn search_goes_where_a_result_is() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, ""));
    tap(&mut rt, "space-search");
    rt.update(|s, _| {
        if let Some(edit) = &mut s.space.search {
            *edit = TextEdit::new("合同");
        }
        find(s);
    });
    assert_eq!(
        sent(&rt),
        [Op::Search {
            words: "合同".into(),
            company: false
        }]
    );
    answer(
        &mut rt,
        json!({"items": [{"path": "mine/项目/合同.md", "name": "合同.md", "kind": "page", "snippet": "签了合同"}]}),
    );
    assert!(rt.find("space-found-mine/项目/合同.md").is_some());
    tap(&mut rt, "space-found-mine/项目/合同.md");
    assert_eq!(rt.state.space_shown().as_deref(), Some("mine/项目/合同.md"));
    assert_eq!(rt.state.space.folder(), "mine/项目");
    assert!(rt.state.space.search.is_none());
}

#[test]
fn only_the_search_asked_last_is_answered() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, ""));
    tap(&mut rt, "space-search");
    let ask = |rt: &mut Runtime<State>, words: &'static str| {
        rt.update(move |s, _| {
            s.space.search = Some(TextEdit::new(words));
            find(s);
        });
    };
    ask(&mut rt, "甲");
    let first = rt.state.space.pending.last().cloned().unwrap();
    ask(&mut rt, "乙");
    rt.update(|s, _| {
        receive(s, first, Ok(Reply::Json(json!({"items": []}))));
    });
    assert!(rt.state.space.found.is_none());
    answer(&mut rt, json!({"items": []}));
    assert_eq!(rt.state.space.found.as_ref().unwrap().0, "乙");
}

#[test]
fn the_trash_puts_back_and_deletes_for_good_after_asking() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, ""));
    tap(&mut rt, "space-item-trash");
    rt.update(|s, _| {
        s.space.trash = Some(Ok(vec![
            json!({"id": "a1", "path": "mine/旧.md", "name": "旧.md", "kind": "page", "deleted": 1}),
        ]));
    });
    tap(&mut rt, "space-restore-a1");
    assert_eq!(
        sent(&rt),
        [Op::Restore {
            path: "mine/旧.md".into(),
            id: "a1".into()
        }]
    );
    answer(&mut rt, json!({"path": "mine/旧.md"}));
    assert!(rt.state.space.trash.is_none(), "read again");
    rt.update(|s, _| {
        s.actions.clear();
        s.space.trash = Some(Ok(vec![
            json!({"id": "a1", "path": "mine/旧.md", "name": "旧.md", "kind": "page", "deleted": 1}),
        ]));
    });
    tap(&mut rt, "space-trash-more-a1");
    tap(&mut rt, "space-purge-a1");
    assert!(sent(&rt).is_empty(), "nothing goes before the confirmation");
    tap(&mut rt, "space-delete-confirm");
    assert_eq!(
        sent(&rt),
        [Op::Purge {
            path: "mine/旧.md".into(),
            id: "a1".into()
        }]
    );
}

#[test]
fn a_file_is_moved_to_the_folder_walked_to() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, "mine"));
    rt.update(|s, _| {
        s.space
            .listings
            .insert("mine/项目".into(), Ok((Vec::new(), true)));
    });
    right_click(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-move");
    assert!(rt.find("space-moving").is_some());
    tap(&mut rt, "space-item-mine/项目");
    tap(&mut rt, "space-move-here");
    assert_eq!(
        sent(&rt),
        [Op::Move {
            path: "mine/周报.md".into(),
            to: "mine/项目".into()
        }]
    );
    answer(
        &mut rt,
        json!({"path": "mine/项目/周报.md", "name": "周报.md", "kind": "page"}),
    );
    assert!(rt.state.space.moving.is_none());
}

#[test]
fn an_earlier_version_is_looked_at_and_brought_back() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, "mine"));
    tap(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-history");
    assert_eq!(rt.state.space_shown().as_deref(), Some("mine/周报.md"));
    rt.update(|s, _| {
        s.space.versions = Some(Ok(vec![
            json!({"id": "9", "at": 1789000000, "who": ["小助手"]}),
            json!({"id": "8", "at": 1788990000, "who": []}),
        ]));
    });
    tap(&mut rt, "space-version-9");
    assert_eq!(
        sent(&rt),
        [Op::HistoryVersion {
            path: "mine/周报.md".into(),
            id: "9".into()
        }]
    );
    answer(
        &mut rt,
        json!({"text": "# 上周\n小结", "owners": ["", "小助手"]}),
    );
    assert!(rt.find("space-version-who-1").is_some());
    rt.update(|s, _| s.actions.clear());
    tap(&mut rt, "space-version-undo");
    assert_eq!(
        sent(&rt),
        [Op::VersionBack {
            path: "mine/周报.md".into(),
            id: "9".into(),
            undo: true,
        }]
    );
    rt.update(|s, _| {
        s.space.pending.clear();
        s.actions.clear();
    });
    tap(&mut rt, "space-version-back");
    assert_eq!(
        sent(&rt),
        [Op::VersionBack {
            path: "mine/周报.md".into(),
            id: "9".into(),
            undo: false,
        }]
    );
    answer(&mut rt, json!({"ok": true}));
    assert_eq!(rt.state.space.shown.as_ref().unwrap()["kind"], "page");
    assert_eq!(
        table_lines(r#"{"fields":[{"id":"f","name":"名称"}],"rows":[{"id":"r","f":"甲"}]}"#),
        "名称: 甲"
    );
}

fn writing(text: &str) -> Runtime<State> {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "mine");
        s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
        s.selected = Some("b1".into());
        page::scene(s, "mine/周报.md", text, &[]);
    });
    rt.frame(0.0);
    rt
}

fn page_text(rt: &Runtime<State>) -> (String, String) {
    let replica = rt.state.documents["mine/周报.md"].shared.lock().unwrap();
    let replica = replica.replica.as_ref().unwrap().text();
    (rt.state.pages["mine/周报.md"].edit.text.clone(), replica)
}

#[test]
fn only_a_claude_bot_can_offer_a_rewrite() {
    let mut rt = writing("选区");
    rt.update(|s, _| {
        s.bots = vec![json!({"id":"other", "provider":"opencode"})];
        s.selected = Some("other".into());
        assert_eq!(page::rewriter(s), None);
        // A Team Bot's chat is not only yours.
        s.bots.push(
            json!({"id":"team", "name":"团队的", "provider":"claude", "team":{"role":"member"}}),
        );
        assert_eq!(page::rewriter(s), None);
        s.selected = Some("team".into());
        assert_eq!(page::rewriter(s), None);
        s.bots
            .push(json!({"id":"own", "name":"自己的", "provider":"claude"}));
        assert_eq!(page::rewriter(s), Some(("own".into(), "自己的".into())));
    });
}

#[test]
fn up_and_down_leave_a_block_only_from_its_edge() {
    let path = "mine/周报.md";
    let mut rt = writing("甲\n乙\n\n丙");
    tap(&mut rt, "page-block-0");
    let key = |rt: &mut Runtime<State>, key| {
        rt.key(rune::KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        let mut redraw = false;
        rt.update(|s, _| {
            redraw = page::poll(s);
        });
        rt.frame(0.0);
        (rt.state.pages[path].block.text.clone(), redraw)
    };
    assert_eq!(key(&mut rt, rune::Key::Up), ("甲\n乙".into(), false));
    assert_eq!(key(&mut rt, rune::Key::Down), ("甲\n乙".into(), false));
    assert_eq!(key(&mut rt, rune::Key::Down), ("丙".into(), true));
    assert_eq!(key(&mut rt, rune::Key::Up), ("甲\n乙".into(), true));
}

#[test]
fn a_press_after_return_types_in_the_block_that_was_pressed() {
    let mut rt = writing("A\n\nB\n\nC\n\nD");
    tap(&mut rt, "page-block-0");
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert_eq!(rt.state.pages["mine/周报.md"].block.text, "");
    // The empty block just started is drawn between A and B.
    tap(&mut rt, "page-block-2");
    assert_eq!(rt.state.pages["mine/周报.md"].block.text, "B");
}

#[test]
fn selecting_in_the_block_shows_its_bar_with_ask_and_a_quoting_comment_before_poll() {
    let path = "mine/周报.md";
    let mut rt = writing("甲\n乙\n\n丙");
    tap(&mut rt, "page-block-0");
    rt.update(|s, _| {
        let block = &mut s.pages.get_mut(path).unwrap().block;
        let at = "甲\n".len();
        block.set_selection(at, at + "乙".len());
    });
    rt.frame(0.0);
    let edit = &rt.state.pages[path].edit;
    assert_eq!(edit.anchor, edit.focus, "poll has not mirrored yet");
    assert!(rt.find("page-ask").is_some(), "ask appears immediately");
    tap(&mut rt, "page-ask");
    assert!(
        rt.state.pages[path].ask.is_some(),
        "clicking ask mirrors the block selection"
    );
    tap(&mut rt, "page-ask-drop");

    tap(&mut rt, "page-block-0");
    rt.update(|s, _| {
        let block = &mut s.pages.get_mut(path).unwrap().block;
        block.set_selection(0, "甲".len());
    });
    rt.frame(0.0);
    let edit = &rt.state.pages[path].edit;
    assert_eq!(edit.anchor, edit.focus, "poll has not mirrored yet");
    tap(&mut rt, "page-comment");
    assert!(rt.state.pages[path].notes.open);
    assert_eq!(rt.state.pages[path].notes.quote.as_deref(), Some("甲"));
}

#[test]
fn a_read_only_page_keeps_its_comment_button_for_readers() {
    let path = "mine/周报.md";
    let mut rt = writing("甲");
    assert!(
        rt.find("page-notes").is_none(),
        "writers start from the 功能条"
    );
    rt.update(|s, _| {
        let mut shared = s.documents[path].shared.lock().unwrap();
        shared.replica.as_mut().unwrap().writable = false;
    });
    rt.frame(0.0);
    tap(&mut rt, "page-notes");
    assert!(rt.state.pages[path].notes.open);
}

#[test]
fn an_empty_page_says_start_writing_on_its_paper_and_a_press_there_starts() {
    let path = "mine/周报.md";
    let mut rt = writing("");
    rt.settle_all();
    rt.frame(0.0);
    let paper = rt.presented("page-text").unwrap().0;
    let hint = rt.presented("page-start").unwrap().0;
    assert!(
        paper[1] < hint[1] && hint[1] + hint[3] < paper[1] + paper[3],
        "{hint:?} {paper:?}"
    );
    tap(&mut rt, "page-start");
    assert!(rt.state.pages[path].block.focused);
}

#[test]
fn pressing_a_block_or_page_end_after_a_concurrent_shrink_does_not_panic() {
    let path = "mine/周报.md";
    let mut rt = writing("甲\n\n乙丙");
    rt.settle_all();
    rt.frame(0.0);
    let (end_x, end_y) = rt.find("page-end").unwrap();
    rt.state
        .pages
        .get_mut(path)
        .unwrap()
        .edit
        .replace_text("甲");
    rt.pointer_down(end_x, end_y);
    rt.pointer_up(end_x, end_y);
    rt.frame(0.0);
    assert_eq!(rt.state.pages[path].block.text, "甲");

    let mut rt = writing("甲\n\n乙丙");
    rt.settle_all();
    rt.frame(0.0);
    let (blk_x, blk_y) = rt.find("page-block-1").unwrap();
    rt.state
        .pages
        .get_mut(path)
        .unwrap()
        .edit
        .replace_text("甲");
    rt.pointer_down(blk_x, blk_y);
    rt.pointer_up(blk_x, blk_y);
    rt.frame(0.0);
    assert_eq!(rt.state.pages[path].block.text, "甲");

    // Rendering while a focused block's span is stale or mid-UTF-8 must not panic.
    let mut rt = writing("甲\n\n乙丙");
    tap(&mut rt, "page-block-1");
    rt.update(|s, _| {
        s.pages.get_mut(path).unwrap().edit.replace_text("你好");
    });
    rt.frame(0.0);
}

#[test]
fn a_bot_rewrites_the_selection_and_it_goes_in_only_when_accepted() {
    let path = "mine/周报.md";
    let mut rt = writing("一\n二三\n");
    assert!(rt.find("page-ask").is_none(), "nothing selected");
    rt.update(|s, _| {
        let at = "一\n".len();
        page::select(s.pages.get_mut(path).unwrap(), at, at + "二三".len());
    });
    let block = &rt.state.pages[path].block;
    assert_eq!(
        &block.text[block.anchor..block.focus],
        "二三",
        "the block has the selection"
    );
    tap(&mut rt, "page-ask");
    rt.update(|s, _| {
        s.pages.get_mut(path).unwrap().ask.as_mut().unwrap().edit = TextEdit::new("短一点");
    });
    tap(&mut rt, "page-ask-go");
    assert_eq!(
        sent(&rt),
        [Op::Rewrite {
            request_id: rt.state.pages[path]
                .ask
                .as_ref()
                .unwrap()
                .request_id
                .clone()
                .unwrap(),
            path: path.into(),
            bot: "b1".into(),
            text: "二三".into(),
            ask: "短一点".into()
        }]
    );
    answer(&mut rt, json!({"text": "二"}));
    assert_eq!(page_text(&rt).0, "一\n二三\n", "only shown so far");
    // Someone typed before it meanwhile: it still replaces those words.
    rt.update(|s, _| {
        let ed = s.pages.get_mut(path).unwrap();
        ed.edit.set_caret(0);
        ed.edit.insert("零");
    });
    tap(&mut rt, "page-ask-accept");
    assert_eq!(
        page_text(&rt),
        ("零一\n二\n".to_owned(), "零一\n二\n".to_owned())
    );
    assert!(rt.state.pages[path].ask.is_none());
}

#[test]
fn reopening_an_identical_rewrite_waits_for_its_own_reply() {
    let path = "mine/周报.md";
    for second_bot in ["b1", "b2"] {
        let mut rt = writing("二三");
        rt.update(|s, _| {
            s.bots
                .push(json!({"id": "b2", "name": "另一个", "provider": "claude"}));
        });
        let submit = |rt: &mut Runtime<State>| {
            rt.update(|s, _| {
                page::select(s.pages.get_mut(path).unwrap(), 0, "二三".len());
            });
            tap(rt, "page-ask");
            rt.update(|s, _| {
                s.pages.get_mut(path).unwrap().ask.as_mut().unwrap().edit = TextEdit::new("短一点");
            });
            tap(rt, "page-ask-go");
            assert!(rt.find("page-ask-go").is_none());
            rt.state.space.pending.last().cloned().unwrap()
        };
        let old = submit(&mut rt);
        tap(&mut rt, "page-ask-drop");
        rt.update(|s, _| s.selected = Some(second_bot.into()));
        let current = submit(&mut rt);
        assert_eq!(sent(&rt).len(), 2);
        rt.update(|s, _| {
            let mut foreign = current.clone();
            foreign.session += 1;
            assert!(!receive(s, foreign.clone(), Err("other session".into())));
            s.backend_session = Some(foreign.session);
            assert!(!receive(s, current.clone(), Err("previous session".into())));
            s.backend_session = Some(current.session);
            receive(s, old, Ok(Reply::Json(json!({"text": "旧答复"}))));
        });
        assert!(rt.state.pages[path].ask.as_ref().unwrap().said.is_none());
        rt.update(|s, _| {
            assert!(receive(
                s,
                current.clone(),
                Ok(Reply::Json(json!({"text": "新答复"})))
            ));
            assert!(!receive(s, current, Err("duplicate".into())));
        });
        assert_eq!(page_text(&rt).0, "二三");
        tap(&mut rt, "page-ask-accept");
        assert_eq!(page_text(&rt).0, "新答复");
    }
}

#[test]
fn a_rewrite_lands_only_on_the_words_selected_and_only_from_its_own_ask() {
    let path = "mine/周报.md";
    let mut rt = writing("二三\n二三\n");
    let ask = |rt: &mut Runtime<State>, words: &str| {
        rt.update(|s, _| {
            let at = "二三\n".len();
            page::select(s.pages.get_mut(path).unwrap(), at, at + "二三".len());
        });
        tap(rt, "page-ask");
        let words = words.to_owned();
        rt.update(move |s, _| {
            s.pages.get_mut(path).unwrap().ask.as_mut().unwrap().edit = TextEdit::new(&words);
        });
        tap(rt, "page-ask-go");
    };
    ask(&mut rt, "短一点");
    let first = rt.state.space.pending.last().cloned().unwrap();
    tap(&mut rt, "page-ask-drop");
    ask(&mut rt, "长一点");
    rt.update(|s, _| {
        receive(s, first, Ok(Reply::Json(json!({"text": "二"}))));
    });
    assert!(
        rt.state.pages[path].ask.as_ref().unwrap().said.is_none(),
        "the card let go of gets no answer here"
    );
    answer(&mut rt, json!({"text": "二三四"}));
    rt.update(|s, _| {
        let ed = s.pages.get_mut(path).unwrap();
        ed.edit.set_caret("二三\n二".len());
        ed.edit.insert("五");
    });
    tap(&mut rt, "page-ask-accept");
    let changed = "二三\n二五三\n".to_owned();
    assert_eq!(page_text(&rt), (changed.clone(), changed));
    assert!(rt.state.space.error.is_some());
}

#[test]
fn a_page_says_who_changed_it_since_last_time_and_shows_what() {
    let path = "mine/周报.md";
    let mut rt = writing("一\n二\n");
    read_marker(&mut rt, "5");
    tap(&mut rt, "space-changed-look");
    assert!(
        matches!(sent(&rt).as_slice(), [Op::ReadBaseline {path: asked, baseline}]
        if asked == path && baseline.id == "5")
    );
    answer(&mut rt, json!({"text": "一\n"}));
    assert!(rt.state.space.version.is_none());
    assert!(rt.find("space-changed-lines").is_some());
    // A different marker on this document only shows its own comparison.
    for then in ["7", "5"] {
        read_marker(&mut rt, then);
        rt.frame(0.0);
        assert_eq!(rt.find("space-changed-lines").is_some(), then == "5");
        assert_eq!(rt.find("space-changed-look").is_some(), then == "7");
    }
    tap(&mut rt, "space-changed-close");
    assert!(rt.find("space-changed").is_none());
    assert!(rt.state.pages[path].earlier.is_none());
}

fn read_marker(rt: &mut Runtime<State>, then: &str) {
    rt.update(|s, _| {
        let mut shared = s.documents["mine/周报.md"].shared.lock().unwrap();
        shared.replica.as_mut().unwrap().changed = Some(json!({"who": ["小助手"], "then": then}));
    });
}

fn request_by_tapping(rt: &mut Runtime<State>, key: &str) -> Request {
    let before = sent(rt).len();
    tap(rt, key);
    assert_eq!(
        sent(rt).len(),
        before + 1,
        "{key} must send its own request"
    );
    rt.state.space.pending.last().unwrap().clone()
}

#[test]
fn history_and_read_baseline_replies_can_arrive_in_either_order() {
    for (id, history_first) in [("9", false), ("9", true), ("5", false), ("5", true)] {
        let mut rt = writing("一\n二\n");
        tap(&mut rt, "space-history");
        rt.update(|s, _| {
            s.space.versions = Some(Ok(vec![json!({"id": id, "at": 1789000000})]));
        });
        let history = request_by_tapping(&mut rt, &format!("space-version-{id}"));
        tap(&mut rt, "space-card-back");
        read_marker(&mut rt, "5");
        let baseline = request_by_tapping(&mut rt, "space-changed-look");

        let history_reply = if id == "5" {
            Err("历史版本读取失败".into())
        } else {
            Ok(Reply::Json(json!({"text": "历史版本九"})))
        };
        let mut replies = [
            (baseline, Ok(Reply::Json(json!({"text": "一\n"})))),
            (history, history_reply),
        ];
        if history_first {
            replies.reverse();
        }
        for (i, (request, reply)) in replies.into_iter().enumerate() {
            rt.update(|s, _| {
                receive(s, request, reply);
            });
            rt.frame(0.0);
            let has_baseline = i == 1 || !history_first;
            assert_eq!(rt.find("space-changed-lines").is_some(), has_baseline);
            assert_eq!(rt.find("space-changed-look").is_some(), !has_baseline);
            assert_eq!(
                rt.state.pages["mine/周报.md"].earlier.is_some(),
                has_baseline
            );
            assert!(rt.state.space.error.is_none());
            assert!(rt.state.space.version.is_none());
        }
    }
}

#[test]
fn a_read_baseline_reply_requires_the_open_notice_and_its_original_document() {
    let path = "mine/周报.md";
    let mut rt = writing("一\n二\n");
    read_marker(&mut rt, "5");
    let closed = request_by_tapping(&mut rt, "space-changed-look");
    tap(&mut rt, "space-changed-close");
    rt.update(|s, _| {
        receive(s, closed, Err("提示已关闭".into()));
    });
    assert!(rt.state.pages[path].earlier.is_none());
    assert!(rt.state.space.error.is_none());

    read_marker(&mut rt, "5");
    let superseded = request_by_tapping(&mut rt, "space-changed-look");
    read_marker(&mut rt, "7");
    rt.update(|s, _| {
        receive(s, superseded, Ok(Reply::Json(json!({"text": "旧基准"}))));
    });
    assert!(rt.state.pages[path].earlier.is_none());
    let left = request_by_tapping(&mut rt, "space-changed-look");
    tap(&mut rt, "space-history");
    rt.update(|s, _| {
        receive(s, left, Err("已经离开页面".into()));
    });
    assert!(rt.state.space.version.is_none());
    assert!(rt.state.space.error.is_none());
    assert!(rt.state.pages[path].earlier.is_none());
    tap(&mut rt, "space-card-back");
    let previous_visit = request_by_tapping(&mut rt, "space-changed-look");

    tap(&mut rt, "space-card-close");
    tap(&mut rt, "space-item-mine/周报.md");
    rt.update(|s, _| {
        page::scene(s, path, "一\n二\n", &[]);
    });
    read_marker(&mut rt, "7");
    let current = request_by_tapping(&mut rt, "space-changed-look");
    rt.update(|s, _| {
        receive(s, previous_visit, Err("上次打开时的错误".into()));
    });
    rt.frame(0.0);
    assert!(rt.find("space-changed-look").is_some());
    assert!(rt.state.pages[path].earlier.is_none());
    assert!(rt.state.space.error.is_none());
    rt.update(|s, _| {
        receive(s, current, Ok(Reply::Json(json!({"text": "一\n"}))));
    });
    rt.frame(0.0);
    assert!(rt.find("space-changed-lines").is_some());
}

#[test]
fn chatting_about_a_file_names_it_in_the_bots_chat() {
    let mut rt = writing("一\n");
    // The open chat's Bot is a shared Team Bot: it may not read personal space, the next one may.
    rt.update(|s, _| {
        close_card(s);
        s.bots.insert(
            0,
            json!({"id": "b0", "name": "团队助手", "provider": "claude", "team": {"role": "member"}}),
        );
        s.selected = Some("b0".into());
    });
    right_click(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-chat");
    assert_eq!(rt.state.selected.as_deref(), Some("b1"));
    assert_eq!(rt.state.composer.text, "资料空间里的「周报.md」 ");
    assert!(rt.state.composer.focused);
}

#[test]
fn a_history_card_is_titled_with_its_file() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, "mine"));
    tap(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-history");
    let title = rt
        .elements()
        .iter()
        .find(|e| e.key.as_deref() == Some("space-card-title"))
        .and_then(|e| e.text.clone());
    assert_eq!(title.as_deref(), Some("历史\u{2003}周报.md"));
}

#[test]
fn a_version_asked_for_by_a_history_since_closed_goes_nowhere() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, "mine"));
    tap(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-history");
    rt.update(|s, _| {
        s.space.versions = Some(Ok(vec![json!({"id": "9", "at": 1789000000})]));
    });
    tap(&mut rt, "space-version-9");
    rt.update(|s, _| {
        s.space.versions = None;
        s.space.shown = Some(json!({"path": "mine/别的.md", "name": "历史", "kind": "history"}));
    });
    answer(&mut rt, json!({"text": "# 上周\n"}));
    assert!(rt.state.space.version.is_none());
}

#[test]
fn an_open_page_moved_by_someone_else_is_followed_with_its_comment_draft() {
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    use genmubot_client_core::collab::{self, Kind, live::Replica};
    let doc = collab::load(Kind::Page, "一\n").unwrap();
    let reply = json!({"generation": "g", "kind": "page", "writable": true, "peers": [],
        "state": B64.encode(collab::state(&doc)), "seq": 0});
    let link = Link::detached("mine/计划.md", Replica::join(&reply).unwrap());
    link.shared.lock().unwrap().path = "mine/归档/计划.md".into();
    let mut s = State::default();
    s.documents.insert("mine/计划.md".into(), Arc::new(link));
    let mut page = page::Editor::default();
    page.notes.edit = TextEdit::new("还没发的");
    s.pages.insert("mine/计划.md".into(), page);
    s.space.live = Some("mine/计划.md".into());
    s.space.shown = Some(json!({"path": "mine/计划.md", "name": "计划.md", "kind": "page"}));
    follow(&mut s);
    let shown = s.space.shown.as_ref().unwrap();
    assert_eq!(shown["path"], "mine/归档/计划.md");
    assert!(s.documents.contains_key("mine/归档/计划.md"));
    assert_eq!(s.pages["mine/归档/计划.md"].notes.edit.text, "还没发的");
    assert_eq!(s.space.live.as_deref(), Some("mine/归档/计划.md"));
}

/// A frame's work with a backend to ask, unlike a scene's.
fn tick(rt: &mut Runtime<State>, ready: bool) {
    rt.update(|s, _| {
        (s.fixture, s.ready) = (false, ready);
        poll(s, &mut Tx::default());
        page::poll(s);
        s.fixture = true;
    });
    rt.frame(0.0);
}

#[test]
fn a_dropped_connection_leaves_the_open_page_and_what_is_written_beside_it() {
    let path = "mine/周报.md";
    let mut rt = writing("正文");
    tick(&mut rt, true);
    let link = Arc::clone(&rt.state.documents[path]);
    rt.update(|s, _| {
        page::scene_ask(s, path, "正文", "");
        let ed = s.pages.get_mut(path).unwrap();
        ed.notes.edit = TextEdit::new("还没发的");
        let ask = ed.ask.as_mut().unwrap();
        ask.edit = TextEdit::new("短一点");
        (ask.said, ask.request_id) = (None, Some("gone with the connection".into()));
    });
    for ready in [false, true] {
        tick(&mut rt, ready);
        let s = &rt.state;
        assert!(
            s.documents
                .get(path)
                .is_some_and(|open| Arc::ptr_eq(open, &link)),
            "ready: {ready}"
        );
        assert_eq!(s.pages[path].notes.edit.text, "还没发的");
        let ask = s.pages[path].ask.as_ref().expect("the request is kept");
        assert_eq!(ask.edit.text, "短一点");
        assert!(ask.request_id.is_none(), "it can be sent again");
    }
}

#[test]
fn a_half_written_comment_waits_for_its_own_page() {
    let (path, other) = ("mine/周报.md", "mine/计划.md");
    let mut rt = writing("正文");
    tick(&mut rt, true);
    rt.update(|s, _| {
        let notes = &mut s.pages.get_mut(path).unwrap().notes;
        notes.open = true;
        notes.quote = Some("正文".into());
        notes.edit = TextEdit::new("还没发的");
        page::scene(s, other, "计划", &[]);
    });
    tick(&mut rt, true);
    assert!(!rt.state.documents.contains_key(path));
    assert_eq!(rt.state.pages[other].notes.edit.text, "");
    rt.update(|s, _| close_card(s));
    tick(&mut rt, true);
    assert!(rt.state.documents.is_empty());
    // The page is moved, and a new one gets its old name.
    let moved = "mine/归档/周报.md";
    let done = |rt: &mut Runtime<State>, op, item| {
        rt.update(|s, _| {
            s.space.session = Some(1);
            let request = move_request(s, op);
            assert!(receive(s, request, Ok(Reply::Json(item))));
        });
        tick(rt, true);
    };
    let op = Op::Batch {
        action: "move",
        paths: vec![path.into()],
        to: Some("mine/归档".into()),
    };
    done(&mut rt, op, json!({"succeeded": [path], "failed": []}));
    rt.update(|s, _| page::scene(s, path, "新的", &[]));
    tick(&mut rt, true);
    assert_eq!(rt.state.pages[path].notes.edit.text, "");
    // Changed by someone else meanwhile: the page is read again, the comment is as it was left.
    rt.update(|s, _| page::scene(s, moved, "正文改了", &[]));
    tick(&mut rt, true);
    let ed = &rt.state.pages[moved];
    assert_eq!(ed.edit.text, "正文改了");
    assert_eq!(ed.notes.edit.text, "还没发的");
    assert_eq!(ed.notes.quote.as_deref(), Some("正文"));
    assert!(ed.notes.open);
    assert_eq!(rt.state.pages.len(), 1, "nothing was left elsewhere");
    // It goes with its page.
    done(&mut rt, Op::Delete(moved.into()), json!({}));
    assert!(rt.state.pages.is_empty());
}

#[test]
fn a_page_moved_under_another_name_takes_its_comment_and_its_card_there() {
    let (path, taken, moved) = ("mine/周报.md", "mine/归档/周报.md", "mine/归档/周报 2.md");
    let mut rt = writing("正文");
    // Both have a comment that waits, the page of that name in the folder too.
    for (page, words) in [(path, "给这一份的"), (taken, "给另一份的")] {
        rt.update(|s, _| page::scene(s, page, "正文", &[]));
        tick(&mut rt, true);
        rt.update(|s, _| {
            s.pages.get_mut(page).unwrap().notes.edit = TextEdit::new(words);
            close_card(s);
        });
        tick(&mut rt, true);
    }
    assert!(rt.state.documents.is_empty());
    rt.update(|s, _| {
        s.space.shown = Some(json!({"path": path, "name": "周报.md", "kind": "page"}));
        s.space.session = Some(1);
        let op = Op::Batch {
            action: "move",
            paths: vec![path.into()],
            to: Some("mine/归档".into()),
        };
        let request = move_request(s, op);
        let item = json!({"path": moved, "name": "周报 2.md", "kind": "page"});
        let reply = json!({"succeeded": [path], "failed": [], "moved": [item]});
        assert!(receive(s, request, Ok(Reply::Json(reply))));
    });
    let s = &rt.state;
    assert_eq!(s.pages[taken].notes.edit.text, "给另一份的");
    assert_eq!(s.pages[moved].notes.edit.text, "给这一份的");
    let shown = s.space.shown.as_ref().unwrap();
    assert_eq!(
        (&shown["path"], &shown["name"]),
        (&json!(moved), &json!("周报 2.md"))
    );
}

#[test]
fn a_page_turned_read_only_while_a_word_is_composed_goes_on_showing_what_others_write() {
    let path = "mine/周报.md";
    let mut rt = writing("正文");
    tap(&mut rt, "page-block-0");
    rt.ime(rune::Ime::Preedit("ni".into(), Some((0, 2)), Vec::new()));
    tick(&mut rt, true);
    rt.update(|s, _| {
        let mut shared = s.documents[path].shared.lock().unwrap();
        let replica = shared.replica.as_mut().unwrap();
        replica.set("别人写的").unwrap();
        replica.writable = false;
    });
    tick(&mut rt, true);
    tick(&mut rt, true);
    let page = "别人写的".to_owned();
    assert_eq!(page_text(&rt), (page.clone(), page));
}

fn says_on_screen(rt: &Runtime<State>, words: &str) -> bool {
    rt.elements()
        .iter()
        .any(|el| !el.exiting && el.text.as_deref() == Some(words))
}

#[test]
fn a_notices_keys_keep_their_width_at_its_end_in_the_narrow_pane() {
    for words in [
        "a.md",
        "Weekly report of the sales team, week 47 (final).md",
    ] {
        let state = State {
            status: words.into(),
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            |s, _| {
                let k = crate::theme::kit(false);
                let open = crate::view::compact_off("open", "Öffnen", &k, false, |_| {});
                col().w(240.0).child(crate::view::parts::toast_toned(
                    &k,
                    "n",
                    &s.status,
                    true,
                    Some(open),
                    |_| {},
                ))
            },
            (240.0, 400.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let rect = |key: &str| rt.presented(key).unwrap().0;
        let (notice, open, close) = (rect("n"), rect("open"), rect("n-close"));
        assert!(open[3] < 30.0, "{words}: Öffnen is {} tall", open[3]);
        let end = notice[0] + notice[2] - close[0] - close[2];
        assert!((end - 6.0).abs() < 1.0, "{words}: {end} after the X");
    }
}

#[test]
fn what_was_typed_in_a_page_deleted_or_locked_meanwhile_can_still_be_read_and_copied() {
    let path = "mine/周报.md";
    let notice = "space-unsent-mine/周报.md";
    for (deleted, says) in [(true, "这份资料已被删除"), (false, "只读")] {
        let mut rt = writing("正文");
        tap(&mut rt, "page-block-0");
        rt.ime(rune::Ime::Commit("还没发的".into()));
        tick(&mut rt, true);
        rt.update(|s, _| {
            let mut shared = s.documents[path].shared.lock().unwrap();
            shared.gone = deleted;
            shared.replica.as_mut().unwrap().writable = deleted;
        });
        tick(&mut rt, true);
        let words = || ("正文还没发的".to_owned(), "正文还没发的".to_owned());
        assert_eq!(page_text(&rt), words());
        assert!(says_on_screen(&rt, &tr(says)), "{says}");
        assert!(rt.find("page-copy").is_some());
        assert!(rt.find(notice).is_none(), "it is on screen");

        // Closed, the pane says so until it is looked at again or let go of.
        tap(&mut rt, "space-card-close");
        tick(&mut rt, true);
        assert!(rt.state.panel.is_none());
        let link = Arc::clone(&rt.state.documents[path]);
        assert!(link.closed());
        rt.update(|s, _| s.actions.clear());
        tap(&mut rt, &format!("{notice}-open"));
        assert_eq!(rt.state.space_shown().as_deref(), Some(path));
        tick(&mut rt, true);
        assert_eq!(page_text(&rt), words());
        assert!(rt.find(notice).is_none());
        tap(&mut rt, "space-card-close");
        tick(&mut rt, true);
        tap(&mut rt, &format!("{notice}-close"));
        tick(&mut rt, true);
        assert!(rt.find(notice).is_none());
        assert!(rt.state.documents.is_empty() && rt.state.space.leaving.is_empty());
    }
}

#[test]
fn a_page_closed_before_its_words_are_sent_stays_until_they_are() {
    let path = "mine/周报.md";
    let mut rt = writing("正文");
    tap(&mut rt, "page-block-0");
    // Composed as the card closes: it goes in as it stands.
    rt.ime(rune::Ime::Preedit("你好".into(), Some((0, 6)), Vec::new()));
    tick(&mut rt, true);
    tap(&mut rt, "space-card-close");
    tick(&mut rt, true);
    let link = Arc::clone(&rt.state.documents[path]);
    let sends = |link: &Link| {
        let mut shared = link.shared.lock().unwrap();
        let replica = shared.replica.as_mut().unwrap();
        let sent = replica.outgoing(None).is_some();
        replica.posted();
        (sent, replica.text())
    };
    assert!(link.closed() && link.unsent());
    assert!(rt.find("space-unsent-mine/周报.md").is_none(), "on its way");

    // Someone else renamed it, and another page may be at its old name by the next look.
    let now = "mine/改名.md";
    link.shared.lock().unwrap().path = now.into();
    tick(&mut rt, true);
    assert!(rt.state.documents.keys().eq([now]));
    assert_eq!(sends(&link), (true, "正文你好".to_owned()));
    tick(&mut rt, true);
    assert!(rt.state.documents.is_empty());
}

/// The app starts again with what this device kept of `s`.
fn started_again(s: &State) -> Runtime<State> {
    let kept = unsent(s).expect("something is kept").to_string();
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "mine");
        s.backend_session = Some(1);
        restore(s, &serde_json::from_str(&kept).unwrap());
    });
    rt
}

#[test]
fn what_is_typed_in_a_page_as_the_app_quits_is_there_when_it_starts_again() {
    let path = "mine/周报.md";
    let mut rt = writing("正文");
    assert!(unsent(&rt.state).is_none() && unsent_mark(&rt.state) == 0);
    tap(&mut rt, "page-block-0");
    rt.ime(rune::Ime::Commit("一".into()));
    tick(&mut rt, true);
    let typed = unsent_mark(&rt.state);
    assert_ne!(typed, 0);
    rt.ime(rune::Ime::Preedit("er".into(), Some((0, 2)), Vec::new()));
    rt.frame(0.0);
    assert_ne!(unsent_mark(&rt.state), typed, "kept too");
    rt.update(|s, _| {
        let notes = &mut s.pages.get_mut(path).unwrap().notes;
        notes.edit = TextEdit::new("问 ");
        notes.edit.insert_pill("b1", "@小助手");
        notes.quote = Some("正文".into());
    });
    let before = page_text(&rt);

    // Closed as the app quit: it is opened once more, which sends it.
    let mut again = started_again(&rt.state);
    assert_eq!(page_text(&rt), before, "a phone goes on composing");
    let link = Arc::clone(&again.state.documents[path]);
    assert!(!link.is_current() && link.unsent());
    tick(&mut again, true);
    assert!(again.state.opening.contains(path));
    assert!(again.state.space.leaving.contains(path));

    // Opened, it shows them, and the comment with whom it asks.
    again.update(|s, _| show_unsent(s, path));
    tick(&mut again, true);
    assert_eq!(page_text(&again), ("正文一er".into(), "正文一er".into()));
    let notes = &again.state.pages[path].notes;
    assert!(notes.open);
    assert_eq!(notes.edit.text, "问 @小助手");
    assert_eq!(notes.selected_bots(path), ["b1"]);
    assert_eq!(notes.quote.as_deref(), Some("正文"));
}

#[test]
fn cells_typed_as_the_app_quits_are_saved_when_it_starts_again_or_can_still_be_read() {
    let (path, notice) = ("mine/预算.csv", "space-unsent-mine/预算.csv");
    let mut s = State::default();
    sheet::typing_for_test(&mut s, 1, path);
    assert_ne!(unsent_mark(&s), 0);
    let mut rt = started_again(&s);
    tick(&mut rt, true);
    let saves: Vec<_> = sent(&rt)
        .into_iter()
        .filter_map(|op| match op {
            Op::SheetSave {
                path, edits, base, ..
            } => Some(json!([path, base, edits])),
            _ => None,
        })
        .collect();
    let cell = |row: u32, col: u32, value: &str| json!({"sheet": "", "row": row, "col": col, "value": value});
    let cells = [
        cell(0, 0, "on its way"),
        cell(0, 1, "set"),
        cell(1, 0, "typed"),
    ];
    assert_eq!(saves, [json!([path, "v1", cells])]);
    assert!(rt.find(notice).is_none(), "on its way");

    // The file is gone: the pane says so until it is looked at or let go of.
    rt.update(|s, _| sheet::saved(s, path, Err("gone".into())));
    tick(&mut rt, true);
    tap(&mut rt, &format!("{notice}-open"));
    tick(&mut rt, true);
    let url = file_route(path);
    rt.update(|s, _| sheet::loaded(&mut s.space, path, &url, Err("gone".into())));
    tick(&mut rt, true);
    let words = "gone\nA1  on its way\nB1  set\nA2  typed";
    assert!(says_on_screen(&rt, words));
    assert!(rt.find(notice).is_none(), "it is on screen");
    tap(&mut rt, "space-card-close");
    tick(&mut rt, true);
    tap(&mut rt, &format!("{notice}-close"));
    tick(&mut rt, true);
    assert!(rt.find(notice).is_none());
    assert!(rt.state.space.sheets.is_empty() && unsent(&rt.state).is_none());
}

#[test]
fn cells_still_to_save_go_with_a_spreadsheet_that_is_renamed_or_moved() {
    let old = "mine/数据/预算.csv";
    let rename = Op::Rename {
        path: old.into(),
        name: "定稿.csv".into(),
    };
    let shift = Op::Move {
        path: "mine/数据".into(),
        to: "mine/归档".into(),
    };
    for (op, now, new) in [
        (rename, "mine/数据/定稿.csv", "mine/数据/定稿.csv"),
        (shift, "mine/归档/数据", "mine/归档/数据/预算.csv"),
    ] {
        // The save on its way came before the rename, or found no file by the old name.
        for landed in [true, false] {
            let mut s = State::default();
            sheet::typing_for_test(&mut s, 1, old);
            s.panel = Some(CARD.into());
            s.space.shown = Some(json!({"kind": "file", "name": "预算.csv", "path": old}));
            let on_its_way = s.space.pending[0].clone();
            let request = move_request(&mut s, op.clone());
            assert!(receive(
                &mut s,
                request,
                Ok(Reply::Json(json!({"path": now})))
            ));
            assert_eq!(s.space.sheets.keys().collect::<Vec<_>>(), [new]);
            sheet::commit(&mut s, new);
            let reply = match landed {
                true => Ok(Reply::Json(json!({"version": "v2"}))),
                false => Err("gone".into()),
            };
            assert!(receive(&mut s, on_its_way, reply));
            let saves = s
                .space
                .pending
                .iter()
                .filter_map(|request| match &request.op {
                    Op::SheetSave {
                        path, edits, base, ..
                    } => Some(json!([path, base, edits])),
                    _ => None,
                });
            let cell = |row: u32, col: u32, value: &str| json!({"sheet": "", "row": row, "col": col, "value": value});
            let (set, typed) = (cell(0, 1, "set"), cell(1, 0, "typed"));
            let expected = match landed {
                true => json!([new, "v2", [set, typed]]),
                false => json!([new, "v1", [cell(0, 0, "on its way"), set, typed]]),
            };
            assert_eq!(saves.collect::<Vec<_>>(), [expected]);
        }
    }
    // Deleted by this person, the file takes them along.
    let mut s = State::default();
    sheet::typing_for_test(&mut s, 1, old);
    let request = move_request(&mut s, Op::Delete(old.into()));
    assert!(receive(
        &mut s,
        request,
        Ok(Reply::Json(json!({"ok": true})))
    ));
    assert!(s.space.sheets.is_empty());
}

#[test]
fn an_open_card_is_read_while_the_pane_is_hidden() {
    let path = "mine/周报.md";
    let mut rt = writing("正文");
    tick(&mut rt, true);
    rt.update(|s, _| {
        crate::view::island_dock::minimize(s, BOOKMARK);
        assert!(!shown(s) && card_open(s));
        s.space.pending.clear();
        s.actions.clear();
        s.pages.get_mut(path).unwrap().notes.list = None;
    });
    tick(&mut rt, true);
    assert_eq!(sent(&rt), [Op::Comments(path.into())]);
    rt.update(|s, _| {
        s.actions.clear();
        open_history(s);
    });
    tick(&mut rt, true);
    assert_eq!(sent(&rt), [Op::History(path.into())]);
}

#[test]
fn a_company_space_that_did_not_answer_is_asked_for_again() {
    let mut s = State {
        boot: json!({"team": {}}),
        ..State::default()
    };
    s.space.begin(Some(1));
    // Answers everything asked, the company's part only when it is `there`: was it asked?
    let answer = |s: &mut State, there: bool| {
        let mut asked = false;
        for request in s.space.pending.clone() {
            let company = request.op == Op::List("company".into());
            asked |= company;
            let reply = match company && !there {
                true => Err("502".into()),
                false => Ok(Reply::Json(json!({"items": []}))),
            };
            assert!(receive(s, request, reply));
        }
        asked
    };
    for_mention(&mut s, "", false);
    assert!(answer(&mut s, false));
    // Typing on asks for nothing more; walking into the space again does.
    for_mention(&mut s, "", false);
    assert!(!answer(&mut s, true));
    for_mention(&mut s, "", true);
    assert!(answer(&mut s, true));
    assert_eq!(s.space.company, Some(true));
    // Once it has answered, a later failure does not take it away.
    assert!(s.space.queue(Op::List("company".into())).is_some());
    assert!(answer(&mut s, false));
    assert_eq!(s.space.company, Some(true));
}

#[test]
fn coming_back_to_the_top_asks_again_for_a_company_space_that_did_not_answer() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "mine");
        s.boot = json!({"team": {}});
        s.space.trail.clear();
    });
    // Once on arriving there, not every frame.
    for asked in [true, false] {
        rt.update(|s, _| {
            s.space.company = Some(false);
            s.space.pending.clear();
            s.actions.clear();
        });
        tick(&mut rt, true);
        assert_eq!(sent(&rt).contains(&Op::List("company".into())), asked);
    }
}

fn move_request(s: &mut State, op: Op) -> Request {
    keep_live(s);
    let Some(Action::Space(request)) = s.space.queue(op) else {
        panic!("missing move request");
    };
    request
}

#[test]
fn a_move_reply_and_live_notice_keep_the_open_page_in_either_order() {
    let old = "mine/周报.md";
    for (op, new) in [
        (
            Op::Rename {
                path: old.into(),
                name: "定稿.md".into(),
            },
            "mine/定稿.md",
        ),
        (
            Op::Move {
                path: old.into(),
                to: "mine/归档".into(),
            },
            "mine/归档/周报.md",
        ),
    ] {
        for (notice_first, poll_between) in
            [(true, true), (true, false), (false, false), (false, true)]
        {
            let mut rt = writing("正文");
            let s = &mut rt.state;
            let request = move_request(s, op.clone());
            let link = Arc::clone(&s.documents[old]);
            s.pages.get_mut(old).unwrap().notes.edit = TextEdit::new("还没发的");
            let notice = || link.shared.lock().unwrap().path = new.into();
            let tick = |s: &mut State| {
                poll(s, &mut Tx::default());
                page::poll(s);
            };
            if notice_first {
                notice();
                if poll_between {
                    tick(s);
                }
            }
            let item =
                json!({"path": new, "kind": "page", "name": new.rsplit('/').next().unwrap()});
            assert!(receive(s, request, Ok(Reply::Json(item))));
            if !notice_first {
                if poll_between {
                    tick(s);
                    assert!(
                        s.documents
                            .get(old)
                            .is_some_and(|open| Arc::ptr_eq(open, &link))
                    );
                    assert_eq!(s.pages[old].notes.edit.text, "还没发的");
                }
                notice();
            }
            tick(s);
            assert_eq!(shown_document(s), Some(new));
            assert_eq!(s.space.live.as_deref(), Some(new));
            assert!(
                s.documents
                    .get(new)
                    .is_some_and(|open| Arc::ptr_eq(open, &link))
            );
            assert_eq!(s.pages[new].notes.edit.text, "还没发的");
            assert!(!s.documents.contains_key(old));
            assert!(!s.opening.contains(new));
        }
    }
}

#[test]
fn switching_pages_during_a_move_keeps_the_page_the_user_selected() {
    let old = "mine/周报.md";
    let new = "mine/改名.md";
    for (other, leave_before_reply) in [
        ("mine/其他.md", true),
        ("mine/其他.md", false),
        (new, false),
    ] {
        let mut rt = writing("原文");
        let s = &mut rt.state;
        let request = move_request(
            s,
            Op::Rename {
                path: old.into(),
                name: "改名.md".into(),
            },
        );
        let link = Arc::clone(&s.documents[old]);
        let select = |s: &mut State| {
            page::scene(s, other, "另一份正文", &[]);
            press(
                s,
                &json!({"path": other, "kind": "page", "name": "其他.md"}),
            );
        };
        if leave_before_reply {
            select(s);
        }
        let moved = json!({"path": new, "kind": "page", "name": "改名.md"});
        assert!(receive(s, request, Ok(Reply::Json(moved))));
        if !leave_before_reply {
            poll(s, &mut Tx::default());
            select(s);
        }
        link.shared.lock().unwrap().path = new.into();
        poll(s, &mut Tx::default());
        page::poll(s);
        assert_eq!(shown_document(s), Some(other));
        assert_eq!(s.space.live.as_deref(), Some(other));
        assert_eq!(s.pages[other].edit.text, "另一份正文");
        assert!(!Arc::ptr_eq(&link, &s.documents[other]));
        assert!(!s.documents.contains_key(old));
    }
}

#[test]
fn a_renamed_table_keeps_its_open_replica_and_linked_table() {
    let mut s = State::default();
    crate::fixtures::space_table(&mut s);
    let old = "mine/进货.table";
    let new = "mine/本周进货.table";
    let link = Arc::clone(&s.documents[old]);
    link.shared.lock().unwrap().path = new.into();
    s.space.live = Some(old.into());
    s.space.shown = Some(json!({"path": old, "kind": "table"}));
    follow(&mut s);
    assert_eq!(s.space.live.as_deref(), Some(new));
    assert_eq!(s.space.shown.as_ref().unwrap()["path"], new);
    assert!(Arc::ptr_eq(&s.documents[new], &link));
    assert!(s.documents.contains_key("mine/供应商.table"));
}

fn pasting_image() -> Runtime<State> {
    let mut rt = writing("草稿");
    tap(&mut rt, "page-block-0");
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let image = rune::ClipboardImage::from_png(png.into_inner()).unwrap();
    rt.paste_content(rune::ClipboardContent::new("").with_image(image));
    rt.frame(0.0);
    assert!(matches!(sent(&rt).as_slice(), [Op::Paste { folder, .. }] if folder == "mine"));
    rt
}

#[test]
fn words_copied_with_a_picture_of_them_are_pasted_into_a_page_as_words() {
    let mut rt = writing("草稿");
    tap(&mut rt, "page-block-0");
    let png = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
    ];
    let image = rune::ClipboardImage::from_png(png).unwrap();
    rt.paste_content(rune::ClipboardContent::new("苹果 3").with_image(image));
    rt.frame(0.0);
    assert!(sent(&rt).iter().all(|op| !matches!(op, Op::Paste { .. })));
    assert!(page_text(&rt).0.contains("苹果 3"));
}

#[test]
fn pasted_image_follows_the_same_replica_after_a_rename_in_its_folder() {
    let mut rt = pasting_image();
    let old = "mine/周报.md";
    let new = "mine/改名.md";
    rt.update(|s, _| {
        {
            let mut shared = s.documents[old].shared.lock().unwrap();
            shared.path = new.into();
            shared.error = Some("previous transient error".into());
        }
        s.space.live = Some(old.into());
        follow(s);
    });
    answer(
        &mut rt,
        json!({"path": "mine/图 (2).png", "name": "图 (2).png"}),
    );
    let text = "草稿\n![](<图 (2).png>)\n";
    let live_text = rt.state.documents[new]
        .shared
        .lock()
        .unwrap()
        .replica
        .as_ref()
        .unwrap()
        .text();
    assert_eq!(live_text, text);
    assert_eq!(rt.state.pages[new].edit.text, text);
    assert!(rt.state.space.unlinked_images.is_empty());
}

#[test]
fn a_picture_saved_while_a_word_is_composed_goes_in_after_the_word() {
    let path = "mine/周报.md";
    let mut rt = pasting_image();
    rt.update(|s, _| {
        let block = &mut s.pages.get_mut(path).unwrap().block;
        block.set_caret("草".len());
    });
    rt.ime(rune::Ime::Preedit("ni".into(), Some((0, 2)), Vec::new()));
    rt.frame(0.0);
    answer(&mut rt, json!({"path": "mine/图.png", "name": "图.png"}));
    rt.frame(0.0);
    let page = |text: &str| (text.to_owned(), text.to_owned());
    assert_eq!(page_text(&rt), page("草稿"));
    assert!(rt.state.pages[path].block.preedit().is_some());
    rt.ime(rune::Ime::Commit("你".into()));
    rt.frame(0.0);
    assert_eq!(page_text(&rt), page("草你\n![](图.png)\n稿"));
    assert!(rt.state.space.unlinked_images.is_empty());
}

#[test]
fn pasted_image_reports_its_saved_path_when_the_original_page_cannot_take_it() {
    let path = "mine/周报.md";
    for case in [
        "left",
        "other",
        "moved",
        "replaced",
        "read-only",
        "deleted",
        "closed",
    ] {
        let mut rt = pasting_image();
        rt.update(|s, _| match case {
            "left" => close_card(s),
            "other" => {
                let other = "mine/计划.md";
                page::scene(s, other, "计划", &[]);
                press(
                    s,
                    &json!({"kind": "page", "path": other, "name": "计划.md"}),
                );
            }
            "moved" => s.documents[path].shared.lock().unwrap().path = "mine/归档/周报.md".into(),
            "replaced" => page::scene(s, path, "新页面", &[]),
            "read-only" => {
                s.documents[path]
                    .shared
                    .lock()
                    .unwrap()
                    .replica
                    .as_mut()
                    .unwrap()
                    .writable = false;
            }
            "deleted" => s.documents[path].shared.lock().unwrap().gone = true,
            "closed" => close(s, path),
            _ => unreachable!(),
        });
        let saved = "mine/图 (2).png";
        answer(&mut rt, json!({"path": saved, "name": "图 (2).png"}));
        assert_eq!(rt.state.space.unlinked_images, [saved], "{case}");
        if case == "other" {
            assert!(
                rt.find("space-unlinked-images-close").is_some(),
                "{case}: notice is visible"
            );
        }
        if case == "other" {
            assert_eq!(rt.state.pages["mine/计划.md"].edit.text, "计划");
        }
        if case == "closed" {
            assert_eq!(rt.state.pages[path].edit.text, "草稿", "{case}");
        } else {
            let expected = if case == "replaced" {
                "新页面"
            } else {
                "草稿"
            };
            let (edit, replica) = page_text(&rt);
            assert_eq!(edit, expected, "{case}");
            assert_eq!(replica, expected, "{case}");
        }
    }
}

#[test]
fn the_version_clicked_last_is_the_one_shown_and_company_answers_get_their_prefix() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, "mine"));
    tap(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-history");
    rt.update(|s, _| {
        s.space.versions = Some(Ok(vec![
            json!({"id": "9", "at": 1789000000}),
            json!({"id": "8", "at": 1788000000}),
        ]));
    });
    tap(&mut rt, "space-version-9");
    let first = rt.state.space.pending.last().cloned().unwrap();
    tap(&mut rt, "space-version-8");
    answer(&mut rt, json!({"text": "八\n"}));
    rt.update(|s, _| {
        receive(s, first, Ok(Reply::Json(json!({"text": "九\n"}))));
    });
    assert_eq!(rt.state.space.version.as_ref().unwrap().0, "8");
    let Reply::Json(item) = answered("/team/space", json!({"path": "销售/a.md"})) else {
        panic!("an item");
    };
    assert_eq!(item["path"], "company/销售/a.md");
}

#[test]
fn a_version_brought_back_after_leaving_its_history_leaves_the_view_alone() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| fixture(s, "mine"));
    tap(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-history");
    rt.update(|s, _| {
        s.space.versions = Some(Ok(vec![json!({"id": "9", "at": 1789000000})]));
    });
    tap(&mut rt, "space-version-9");
    answer(&mut rt, json!({"text": "# 上周\n"}));
    tap(&mut rt, "space-version-back");
    let other = json!({"path": "mine/别的.md", "name": "历史", "kind": "history"});
    let shown = other.clone();
    rt.update(move |s, _| s.space.shown = Some(shown));
    answer(&mut rt, json!({"ok": true}));
    assert_eq!(rt.state.space.shown, Some(other));
}

#[test]
fn a_bot_s_space_page_lists_its_folder_there_and_the_documents_the_chat_cites() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        s.space.begin(Some(1));
        s.bots = vec![json!({"id": "b1", "name": "小助手", "project": "/x/Bot/小助手"})];
        s.selected = Some("b1".into());
        s.messages =
            vec![json!({"role": "assistant", "text": "见 [周报](<genmubot-space:mine/周报.md>)"})];
        s.chat_side = true;
    });
    rt.frame(0.0);
    assert!(rt.find("chat-side-doc-mine/周报.md").is_some());
    tap(&mut rt, "bot-side-settings");
    tap(&mut rt, "bot-tab-library");
    assert!(sent(&rt).contains(&Op::List("bots/b1".into())));
    answer(
        &mut rt,
        json!({"items": [{"path": "bots/b1/outputs", "name": "成果物", "kind": "folder", "fixed": true}]}),
    );
    // Its folder there stands for its working folder, and the cited document is beside the files.
    assert!(rt.find("bot-library-toggle").is_none());
    assert!(rt.find("bot-library-doc-mine/周报.md").is_some());
    assert!(rt.find("chat-side-doc-mine/周报.md").is_some());
    tap(&mut rt, "bot-library-space-bots/b1/outputs");
    assert!(rt.find("space-pane").is_some());
    // A Bot working in a folder of the owner's has none there, and that folder instead.
    rt.update(|s, _| {
        s.space
            .listings
            .insert("bots/b1".into(), Err("没有".into()));
        s.chat_side = true;
        s.panel = Some("bot-settings".into());
        s.bot_details.tab = Some(crate::view::bot_details::Tab::Library);
    });
    rt.frame(0.0);
    assert!(rt.find("bot-library-toggle").is_some());
    assert!(rt.find("bot-library-space-bots/b1/outputs").is_none());
}

#[test]
fn persona_memory_and_shared_memory_open_here_and_the_phone_shows_it() {
    let mut rt = shelf((390.0, 844.0));
    rt.update(|s, _| {
        s.bots = vec![json!({"id": "b1", "name": "小助手"})];
        reveal(s, "bots/b1/persona");
    });
    rt.frame(0.0);
    assert!(rt.find("space-pane").is_some());
    assert_eq!(rt.state.space_shown().as_deref(), Some("bots/b1/persona"));
    assert_eq!(rt.state.space.folder(), "bots/b1");
    tap(&mut rt, "space-back");
    assert_eq!(
        rt.state.space.trail.last().map(|(_, name)| name.as_str()),
        Some("小助手")
    );
    rt.update(|s, _| reveal(s, "shared"));
    assert_eq!(rt.state.space.folder(), "");
    assert_eq!(rt.state.space_shown().as_deref(), Some("shared"));
}

#[test]
fn space_caches_cap_pictures_and_listings_and_clear_pictures_on_close() {
    let mut s = State::default();
    let images = rune::ImageCache::new(Arc::new(|| {}));
    let pixel = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==",
    )
    .unwrap();

    for i in 0..(MAX_SPACE_PICTURES + 6) {
        s.space
            .insert_picture(format!("mine/pic-{i}.png"), Ok(images.load(pixel.clone())));
    }
    assert_eq!(s.space.pictures.len(), MAX_SPACE_PICTURES);
    assert!(!s.space.pictures.contains_key("mine/pic-0.png"));
    assert!(!s.space.pictures.contains_key("mine/pic-5.png"));
    assert!(s.space.pictures.contains_key("mine/pic-6.png"));

    close_card(&mut s);
    assert!(s.space.pictures.is_empty());
    assert!(s.space.picture_order.is_empty());

    for i in 0..(MAX_SPACE_LISTINGS + 10) {
        s.space
            .insert_listing(format!("mine/dir-{i}"), Ok((Vec::new(), true)));
    }
    assert_eq!(s.space.listings.len(), MAX_SPACE_LISTINGS);
    assert!(!s.space.listings.contains_key("mine/dir-0"));
    assert!(!s.space.listings.contains_key("mine/dir-9"));
    assert!(s.space.listings.contains_key("mine/dir-10"));
}

#[test]
fn space_pictures_never_evict_currently_visible_page_images_above_cap() {
    let mut s = State::default();
    let images = rune::ImageCache::new(Arc::new(|| {}));
    let pixel = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==",
    )
    .unwrap();

    let visible: Vec<String> = (0..(MAX_SPACE_PICTURES + 6))
        .map(|i| format!("mine/visible-{i}.png"))
        .collect();
    s.space.set_active_pictures(&visible);
    for path in &visible {
        s.space
            .insert_picture(path.clone(), Ok(images.load(pixel.clone())));
    }
    // All 22 visible images remain cached so repeated polls never re-queue Op::Image.
    assert_eq!(s.space.pictures.len(), MAX_SPACE_PICTURES + 6);
    assert!(visible.iter().all(|p| s.space.pictures.contains_key(p)));

    // Switching to a page with 2 active pictures evicts stale ones down to MAX_SPACE_PICTURES
    // while keeping the active ones pinned.
    let keep = vec![
        "mine/visible-0.png".to_owned(),
        "mine/visible-1.png".to_owned(),
    ];
    s.space.set_active_pictures(&keep);
    assert_eq!(s.space.pictures.len(), MAX_SPACE_PICTURES);
    assert!(s.space.pictures.contains_key("mine/visible-0.png"));
    assert!(s.space.pictures.contains_key("mine/visible-1.png"));
}

#[test]
fn company_space_and_outputs_files_support_bot_chat_handoff_from_menu_and_card() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "");
        s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
        s.selected = Some("b1".into());
        s.space.trail = trail_of(s, "company/市场");
        s.space.insert_listing(
            "company/市场".into(),
            Ok((
                vec![json!({
                    "path": "company/市场/方案.md",
                    "name": "方案.md",
                    "kind": "page",
                    "size": 1200,
                })],
                false,
            )),
        );
    });
    rt.frame(0.0);
    right_click(&mut rt, "space-item-company/市场/方案.md");
    tap(&mut rt, "space-chat");
    assert_eq!(rt.state.selected.as_deref(), Some("b1"));
    assert_eq!(
        rt.state.composer.text,
        "公司空间里的「市场/方案.md」 (scope: company) "
    );
    assert!(rt.state.composer.focused);

    rt.update(|s, _| {
        s.composer = TextEdit::default();
        crate::view::island_dock::fixture_show(s, BOOKMARK);
        page::scene(s, "company/市场/方案.md", "# 方案", &[]);
        s.space.shown = Some(json!({
            "path": "company/市场/方案.md",
            "name": "方案.md",
            "kind": "page",
        }));
        s.panel = Some(CARD.into());
    });
    rt.frame(0.0);
    assert!(rt.find("space-card-chat").is_some());
    tap(&mut rt, "space-card-chat");
    assert_eq!(
        rt.state.composer.text,
        "公司空间里的「市场/方案.md」 (scope: company) "
    );

    // Bot outputs file preserves verbatim bots/<id>/outputs/... path for Bot space tools.
    rt.update(|s, _| {
        s.composer = TextEdit::default();
        crate::view::island_dock::fixture_show(s, BOOKMARK);
        s.space.trail = trail_of(s, "bots/b1/outputs");
        s.space.insert_listing(
            "bots/b1/outputs".into(),
            Ok((
                vec![json!({
                    "path": "bots/b1/outputs/周报汇总.md",
                    "name": "周报汇总.md",
                    "kind": "page",
                    "size": 900,
                })],
                true,
            )),
        );
    });
    rt.frame(0.0);
    right_click(&mut rt, "space-item-bots/b1/outputs/周报汇总.md");
    tap(&mut rt, "space-chat");
    assert_eq!(
        rt.state.composer.text,
        "成果物里的「bots/b1/outputs/周报汇总.md」 "
    );
}

#[test]
fn talk_about_excludes_team_special_and_room_bots_and_prefers_outputs_owner() {
    let mut s = State {
        bots: vec![
            json!({"id": "team1", "name": "团队助手", "provider": "claude", "team": {"role": "member"}}),
            json!({"id": "spec1", "name": "引导助手", "provider": "claude", "special": "guide"}),
            json!({"id": "room1", "name": "讨论群", "provider": "claude", "members": ["b1"]}),
        ],
        selected: Some("team1".into()),
        ..State::default()
    };
    assert_eq!(page::reader(&s), None);
    assert_eq!(page::reader_for(&s, "bots/team1/outputs/report.md"), None);

    // Eligible personal bots are chosen instead of the currently selected Team Bot.
    s.bots
        .push(json!({"id": "b1", "name": "小一", "provider": "claude"}));
    s.bots
        .push(json!({"id": "b2", "name": "小二", "provider": "claude"}));
    assert_eq!(page::reader(&s), Some(("b1".into(), "小一".into())));
    assert_eq!(
        page::reader_for(&s, "bots/b2/outputs/周报.md"),
        Some(("b2".into(), "小二".into()))
    );
    // Non-eligible outputs owner falls back to an eligible personal bot.
    assert_eq!(
        page::reader_for(&s, "bots/team1/outputs/共享.md"),
        Some(("b1".into(), "小一".into()))
    );

    // talk_about prefers eligible outputs owner and preserves full verbatim outputs path.
    s.selected = Some("b1".into());
    talk_about(&mut s, "b1", "bots/b2/outputs/周报.md");
    assert_eq!(s.selected.as_deref(), Some("b2"));
    assert_eq!(s.composer.text, "成果物里的「bots/b2/outputs/周报.md」 ");

    // Fallback bot keeps verbatim path for another bot's outputs.
    s.composer = TextEdit::default();
    s.selected = Some("b1".into());
    talk_about(&mut s, "b1", "bots/team1/outputs/共享.md");
    assert_eq!(s.selected.as_deref(), Some("b1"));
    assert_eq!(s.composer.text, "成果物里的「bots/team1/outputs/共享.md」 ");
}

#[test]
fn recent_view_loads_renders_sources_opens_items_and_exposes_menu() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "");
        s.bots = vec![json!({"id": "b1", "name": "小助手", "provider": "claude"})];
        s.selected = Some("b1".into());
        s.space.company = Some(true);
    });
    rt.frame(0.0);
    assert!(rt.find("space-recent").is_none());
    assert!(rt.find("space-item-recent").is_some());

    // Open the Recent row and verify Op::Recent is queued when not in fixture mode.
    tap(&mut rt, "space-item-recent");
    assert_eq!(rt.state.space_shown().as_deref(), Some("recent"));
    rt.update(|s, tx| {
        s.fixture = false;
        poll(s, tx);
        s.fixture = true;
    });
    assert!(sent(&rt).contains(&Op::Recent { company: true }));

    let now = chrono::Utc::now().timestamp();
    answer(
        &mut rt,
        json!({
            "items": [
                {
                    "path": "mine/周报.md",
                    "name": "周报.md",
                    "kind": "page",
                    "modified": now - 120,
                    "size": 4210,
                    "source": "mine"
                },
                {
                    "path": "bots/b1/outputs/调研.md",
                    "name": "调研.md",
                    "kind": "page",
                    "modified": now - 3600,
                    "size": 2048,
                    "source": "outputs",
                    "bot": "b1",
                    "bot_name": "小助手"
                },
                {
                    "path": "company/市场/方案.md",
                    "name": "方案.md",
                    "kind": "page",
                    "modified": now - 90000,
                    "size": 1024,
                    "source": "company"
                }
            ]
        }),
    );
    rt.frame(0.0);
    assert!(rt.find("space-recent-item-mine/周报.md").is_some());
    assert!(rt.find("space-recent-source-mine/周报.md").is_some());
    assert!(
        rt.find("space-recent-item-bots/b1/outputs/调研.md")
            .is_some()
    );
    assert!(
        rt.find("space-recent-source-bots/b1/outputs/调研.md")
            .is_some()
    );
    assert!(rt.find("space-recent-item-company/市场/方案.md").is_some());
    assert!(
        rt.find("space-recent-source-company/市场/方案.md")
            .is_some()
    );

    // Right-click menu offers Download and Chat, not inline folder edit actions.
    right_click(&mut rt, "space-recent-item-company/市场/方案.md");
    assert!(rt.find("space-download").is_some());
    assert!(rt.find("space-chat").is_some());
    assert!(rt.find("space-rename").is_none());
    assert!(rt.find("space-delete").is_none());

    // Clicking a recent item opens it directly in the Space card viewer.
    rt.update(|s, _| super::super::panels::close(s));
    rt.frame(0.0);
    tap(&mut rt, "space-recent-item-mine/周报.md");
    assert_eq!(rt.state.space_shown().as_deref(), Some("mine/周报.md"));
    assert!(rt.find("space-card-title").is_some());
}

#[test]
fn large_folders_mount_visible_rows_and_select_by_path_after_reordering() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "mine");
        let files = (0..500)
            .map(|i| json!({"path": format!("mine/{i}.md"), "name": format!("{i}.md"), "kind": "page"}))
            .collect();
        s.space.insert_listing("mine".into(), Ok((files, true)));
    });
    rt.frame(0.0);
    assert!(rt.find("space-folder-toolbar").is_none());
    right_click(&mut rt, "space-item-mine/0.md");
    tap(&mut rt, "space-select-toggle");
    assert_eq!(selected_for_batch(&rt.state), ["mine/0.md"]);
    tap(&mut rt, "space-item-mine/0.md");
    assert!(selected_for_batch(&rt.state).is_empty());
    assert!(rt.find("space-item-mine/0.md").is_some());
    assert!(rt.find("space-item-mine/499.md").is_none());
    rt.update(|_, tx| tx.scroll_into_view("space-item-mine/499.md"));
    tap(&mut rt, "space-item-mine/499.md");
    assert_eq!(selected_for_batch(&rt.state), ["mine/499.md"]);
    rt.update(|s, tx| {
        let (items, _) = s.space.listings.get_mut("mine").unwrap().as_mut().unwrap();
        items.reverse();
        tx.scroll_into_view("space-item-mine/0.md");
    });
    tap(&mut rt, "space-item-mine/0.md");
    assert_eq!(selected_for_batch(&rt.state), ["mine/0.md", "mine/499.md"]);
}

#[test]
fn multi_select_mode_batches_move_and_delete_and_clears_on_folder_switch() {
    let mut rt = shelf((1180.0, 800.0));
    // No folder ever shows a floating multi-select bar above the list.
    rt.update(|s, _| fixture(s, ""));
    rt.frame(0.0);
    assert!(rt.find("space-select-toggle").is_none());
    assert!(rt.find("space-folder-toolbar").is_none());

    // Read-only Bot fixed folder does not expose multi-select.
    rt.update(|s, _| fixture(s, "bot"));
    rt.frame(0.0);
    assert!(rt.find("space-select-toggle").is_none());

    // Single-item editable folder hides multi-select in the item context menu.
    rt.update(|s, _| {
        fixture(s, "mine");
        s.space.insert_listing(
            "mine".into(),
            Ok((
                vec![json!({"path": "mine/唯一.xlsx", "name": "唯一.xlsx", "kind": "file"})],
                true,
            )),
        );
    });
    rt.frame(0.0);
    assert!(rt.find("space-folder-toolbar").is_none());
    right_click(&mut rt, "space-item-mine/唯一.xlsx");
    assert!(rt.find("space-select-toggle").is_none());
    rt.update(|s, _| super::super::panels::close(s));

    // Editable folder with 2+ items exposes multi-select in the item menu and pre-selects the row,
    // transforming the header in place with zero vertical shift of the file list.
    rt.update(|s, _| {
        fixture(s, "mine");
        s.space.recent = Some(Ok(Vec::new()));
        s.space
            .insert_listing("mine/项目".into(), Ok((Vec::new(), true)));
    });
    rt.frame(0.0);
    assert!(rt.find("space-folder-toolbar").is_none());
    let before_top = rt.presented("space-item-mine/项目").unwrap().0[1];
    right_click(&mut rt, "space-item-mine/周报.md");
    assert!(rt.find("space-select-toggle").is_some());

    tap(&mut rt, "space-select-toggle");
    assert!(rt.state.space.selecting);
    assert!(rt.find("space-selection-bar").is_some());
    let after_top = rt.presented("space-item-mine/项目").unwrap().0[1];
    assert!(
        (after_top - before_top).abs() < 0.5,
        "entering selection must not shift rows vertically ({before_top} -> {after_top})"
    );
    assert_eq!(selected_for_batch(&rt.state), ["mine/周报.md"]);
    tap(&mut rt, "space-item-mine/报价单.pdf");
    assert_eq!(rt.state.space.selected_paths.len(), 2);

    tap(&mut rt, "space-select-all");
    assert!(rt.state.space.selected_paths.len() > 2);
    tap(&mut rt, "space-select-all");
    assert!(rt.state.space.selected_paths.is_empty());

    // Cmd-click enters selection directly and Shift-click extends a contiguous range.
    tap(&mut rt, "space-select-done");
    assert!(!rt.state.space.selecting);
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::CMD));
    tap(&mut rt, "space-item-mine/周报.md");
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::NONE));
    assert!(rt.state.space.selecting);
    assert_eq!(selected_for_batch(&rt.state), ["mine/周报.md"]);
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::SHIFT));
    tap(&mut rt, "space-item-mine/报价单.pdf");
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::NONE));
    assert_eq!(
        selected_for_batch(&rt.state),
        ["mine/周报.md", "mine/客户名单.table", "mine/报价单.pdf"]
    );
    // Uncheck the middle item so the move batch assertion sends the original 2 paths.
    tap(&mut rt, "space-item-mine/客户名单.table");
    assert_eq!(
        selected_for_batch(&rt.state),
        ["mine/周报.md", "mine/报价单.pdf"]
    );

    tap(&mut rt, "space-batch-move");
    assert_eq!(rt.state.panel.as_deref(), Some(BATCH_MOVE));
    assert!(rt.find("space-batch-move-to-mine/项目").is_some());
    tap(&mut rt, "space-batch-move-to-mine/项目");
    assert_eq!(
        sent(&rt).last(),
        Some(&Op::Batch {
            action: "move",
            paths: vec!["mine/周报.md".into(), "mine/报价单.pdf".into()],
            to: Some("mine/项目".into()),
        })
    );

    // Partial failure surfaces error summary, invalidates listings & recent, and exits selection.
    answer(
        &mut rt,
        json!({
            "succeeded": ["mine/周报.md"],
            "failed": [{"path": "mine/报价单.pdf", "error": "同名文件已存在"}]
        }),
    );
    assert!(!rt.state.space.selecting);
    assert!(rt.state.space.selected_paths.is_empty());
    assert!(!rt.state.space.listings.contains_key("mine"));
    assert!(!rt.state.space.listings.contains_key("mine/项目"));
    assert!(rt.state.space.recent.is_none());
    assert!(
        rt.state
            .space
            .error
            .as_deref()
            .is_some_and(|e| e.contains("报价单.pdf"))
    );

    // Re-populate listing, select an item via right-click -> Select, confirm batch delete dialog.
    rt.update(|s, _| {
        fixture(s, "mine");
        s.space.error = None;
    });
    rt.frame(0.0);
    right_click(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-select-toggle");
    tap(&mut rt, "space-batch-delete");
    assert!(rt.state.space.batch_confirm_delete);
    assert!(rt.find("space-batch-delete-confirm").is_some());
    tap(&mut rt, "space-batch-delete-confirm");
    assert_eq!(
        sent(&rt).last(),
        Some(&Op::Batch {
            action: "delete",
            paths: vec!["mine/周报.md".into()],
            to: None,
        })
    );
    answer(
        &mut rt,
        json!({"succeeded": ["mine/周报.md"], "failed": []}),
    );
    assert!(!rt.state.space.selecting);
    assert!(rt.state.space.error.is_none());

    // Escape exits active selection, and switching folder clears selection + closes move menu.
    rt.update(|s, _| fixture(s, "mine"));
    rt.frame(0.0);
    right_click(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-select-toggle");
    assert!(rt.state.space.selecting);
    rt.update(|s, tx| {
        let _ = crate::view::window_key(
            s,
            &rune::KeyEvent {
                key: rune::Key::Escape,
                mods: rune::Mods::default(),
            },
            tx,
        );
    });
    assert!(!rt.state.space.selecting);

    right_click(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-select-toggle");
    tap(&mut rt, "space-batch-move");
    assert!(rt.state.space.selecting);
    assert!(!rt.state.space.selected_paths.is_empty());
    assert_eq!(rt.state.panel.as_deref(), Some(BATCH_MOVE));
    rt.update(|s, _| back(s));
    assert!(!rt.state.space.selecting);
    assert!(rt.state.space.selected_paths.is_empty());
    assert!(rt.state.panel.is_none());
    assert!(!rt.state.space.batch_confirm_delete);

    // A backend that restarts under the open menu takes the menu with it.
    rt.update(|s, _| fixture(s, "mine"));
    rt.frame(0.0);
    right_click(&mut rt, "space-item-mine/周报.md");
    tap(&mut rt, "space-select-toggle");
    tap(&mut rt, "space-batch-move");
    assert_eq!(rt.state.panel.as_deref(), Some(BATCH_MOVE));
    rt.update(|s, tx| {
        (s.fixture, s.ready) = (false, true);
        s.backend_session = Some(s.space.session.unwrap_or_default() + 1);
        read(s, tx);
    });
    assert!(!rt.state.space.selecting);
    assert!(rt.state.panel.is_none());
}

#[test]
fn space_poll_schedules_no_periodic_wake_when_idle_and_wakes_on_live_news() {
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    use genmubot_client_core::collab::{self, Kind, live::Replica};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut rt = shelf((1180.0, 800.0));
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let path = "mine/计划.md";
    let doc = collab::load(Kind::Page, "一\n").unwrap();
    let reply = json!({
        "generation": "g",
        "kind": "page",
        "writable": true,
        "peers": [],
        "state": B64.encode(collab::state(&doc)),
        "seq": 0,
    });
    let link = Arc::new(Link::detached_with_wake(
        path,
        Replica::join(&reply).unwrap(),
        Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        }),
    ));
    let link_for_state = Arc::clone(&link);
    rt.update(|s, _| {
        fixture(s, "mine");
        s.documents.insert(path.into(), link_for_state);
        s.space.live = Some(path.into());
        s.space.shown = Some(json!({"path": path, "name": "计划.md", "kind": "page"}));
        s.panel = Some(CARD.into());
    });
    rt.settle_all();
    rt.frame(0.0);

    // Idle open document: poll returns false and schedules NO periodic wake timer.
    let mut changed = true;
    rt.update(|s, tx| {
        changed = poll(s, tx);
    });
    assert!(!changed);
    rt.frame(0.0);
    assert_eq!(rt.wake_deadline(), None);
    assert_eq!(wakes.load(Ordering::Relaxed), 0);

    // Live news fires the wake callback immediately, and poll drains it cleanly without polling.
    link.notify_news();
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    rt.update(|s, tx| {
        changed = poll(s, tx);
    });
    assert!(changed);
    rt.frame(0.0);
    assert_eq!(rt.wake_deadline(), None);

    // Subsequent idle poll stays quiet with zero timer scheduled.
    rt.update(|s, tx| {
        changed = poll(s, tx);
    });
    assert!(!changed);
    rt.frame(0.0);
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn batch_filters_stale_selection_enforces_limit_hides_company_move_and_evicts_subtrees() {
    let mut rt = shelf((1180.0, 800.0));
    rt.update(|s, _| {
        fixture(s, "mine");
        s.space.selecting = true;
        s.space.selected_paths.insert("mine/周报.md".into());
        s.space.selected_paths.insert("mine/已删.md".into());
    });
    rt.frame(0.0);
    tap(&mut rt, "space-batch-delete");
    tap(&mut rt, "space-batch-delete-confirm");
    assert_eq!(
        sent(&rt).last(),
        Some(&Op::Batch {
            action: "delete",
            paths: vec!["mine/周报.md".into()],
            to: None,
        })
    );
    answer(
        &mut rt,
        json!({"succeeded": ["mine/周报.md"], "failed": []}),
    );

    // Op::List refresh retains only editable items still present in the current folder.
    rt.update(|s, _| {
        s.space.selecting = true;
        s.space.selected_paths.clear();
        s.space.selected_paths.insert("mine/周报.md".into());
        s.space.selected_paths.insert("mine/已删.md".into());
        let Some(Action::Space(list_req)) = s.space.queue(Op::List("mine".into())) else {
            panic!("missing list");
        };
        assert!(receive(
            s,
            list_req,
            Ok(Reply::Json(json!({
                "items": [{"path": "mine/周报.md", "name": "周报.md", "kind": "page"}],
                "writable": true,
            }))),
        ));
    });
    assert_eq!(rt.state.space.selected_paths.len(), 1);
    assert!(rt.state.space.selected_paths.contains("mine/周报.md"));

    // Company root hides batch move and exposes no batch destinations.
    rt.update(|s, _| {
        s.space.exit_selection();
        s.space.trail = trail_of(s, "company");
        s.space.insert_listing(
            "company".into(),
            Ok((
                vec![json!({
                    "path": "company/市场",
                    "name": "市场",
                    "kind": "folder",
                    "manage": true,
                })],
                false,
            )),
        );
        s.space.selecting = true;
        s.space.selected_paths.insert("company/市场".into());
    });
    rt.frame(0.0);
    assert!(rt.find("space-batch-move").is_none());
    assert!(rt.find("space-batch-delete").is_some());
    assert!(batch_destinations(&rt.state).is_empty());

    // Known read-only listings are excluded from batch_destinations.
    rt.update(|s, _| {
        s.space.exit_selection();
        s.space.trail = trail_of(s, "company/市场");
        s.space.insert_listing(
            "company/市场".into(),
            Ok((
                vec![
                    json!({"path": "company/市场/公告.md", "name": "公告.md", "kind": "page"}),
                    json!({"path": "company/市场/公开", "name": "公开", "kind": "folder"}),
                    json!({"path": "company/市场/草稿", "name": "草稿", "kind": "folder"}),
                ],
                true,
            )),
        );
        s.space
            .insert_listing("company/市场/公开".into(), Ok((Vec::new(), false)));
        s.space
            .insert_listing("company/市场/草稿".into(), Ok((Vec::new(), true)));
        s.space.selecting = true;
        s.space.selected_paths.insert("company/市场/公告.md".into());
    });
    let dests: Vec<String> = batch_destinations(&rt.state)
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert!(!dests.contains(&"company/市场/公开".to_owned()));
    assert!(dests.contains(&"company/市场/草稿".to_owned()));

    // Select-all caps at BATCH_LIMIT (50) and surfaces a clean localized error.
    rt.update(|s, _| {
        s.space.exit_selection();
        s.space.error = None;
        s.space.trail = trail_of(s, "mine");
        let many: Vec<Value> = (0..55)
            .map(|i| {
                json!({
                    "path": format!("mine/file-{i:02}.md"),
                    "name": format!("file-{i:02}.md"),
                    "kind": "page",
                })
            })
            .collect();
        s.space.insert_listing("mine".into(), Ok((many, true)));
        s.space.selecting = true;
    });
    rt.frame(0.0);
    tap(&mut rt, "space-select-all");
    assert_eq!(rt.state.space.selected_paths.len(), BATCH_LIMIT);
    assert_eq!(rt.state.space.error.as_deref(), Some(BATCH_LIMIT_ERROR));

    // Op::Batch delete evicts subtree listings and clears space.shown for descendants.
    let mut s = State::default();
    s.space.begin(Some(1));
    s.space
        .insert_listing("mine".into(), Ok((Vec::new(), true)));
    s.space
        .insert_listing("mine/目录".into(), Ok((Vec::new(), true)));
    s.space
        .insert_listing("mine/目录/子".into(), Ok((Vec::new(), true)));
    s.space.shown = Some(json!({
        "path": "mine/目录/子/文档.md",
        "name": "文档.md",
        "kind": "page",
    }));
    let Some(Action::Space(del_req)) = s.space.queue(Op::Batch {
        action: "delete",
        paths: vec!["mine/目录".into()],
        to: None,
    }) else {
        panic!("missing batch delete");
    };
    assert!(receive(
        &mut s,
        del_req,
        Ok(Reply::Json(
            json!({"succeeded": ["mine/目录"], "failed": []})
        )),
    ));
    assert!(!s.space.listings.contains_key("mine/目录"));
    assert!(!s.space.listings.contains_key("mine/目录/子"));
    assert!(s.space.shown.is_none());

    // Op::Batch move evicts subtree listings and updates space.shown for descendants.
    s.space
        .insert_listing("mine/目录".into(), Ok((Vec::new(), true)));
    s.space
        .insert_listing("mine/目录/子".into(), Ok((Vec::new(), true)));
    s.space.shown = Some(json!({
        "path": "mine/目录/子/文档.md",
        "name": "文档.md",
        "kind": "page",
    }));
    let Some(Action::Space(move_req)) = s.space.queue(Op::Batch {
        action: "move",
        paths: vec!["mine/目录".into()],
        to: Some("mine/归档".into()),
    }) else {
        panic!("missing batch move");
    };
    assert!(receive(
        &mut s,
        move_req,
        Ok(Reply::Json(
            json!({"succeeded": ["mine/目录"], "failed": []})
        )),
    ));
    assert!(!s.space.listings.contains_key("mine/目录"));
    assert!(!s.space.listings.contains_key("mine/目录/子"));
    assert_eq!(
        s.space_shown().as_deref(),
        Some("mine/归档/目录/子/文档.md")
    );
}

#[test]
fn recent_invalidates_and_ignores_stale_reply_when_company_resolves() {
    let mut s = State::default();
    s.space.begin(Some(1));
    let Some(Action::Space(early_recent)) = s.space.queue(Op::Recent { company: false }) else {
        panic!("missing early recent");
    };
    let Some(Action::Space(company_list)) = s.space.queue(Op::List("company".into())) else {
        panic!("missing company list");
    };
    assert!(receive(
        &mut s,
        early_recent,
        Ok(Reply::Json(
            json!({"items": [{"path": "mine/a.md", "kind": "page"}]})
        )),
    ));
    assert!(s.space.recent.is_some());

    // Company listing resolves -> space.company becomes Some(true) and invalidates space.recent.
    assert!(receive(
        &mut s,
        company_list,
        Ok(Reply::Json(json!({"items": [], "writable": false}))),
    ));
    assert_eq!(s.space.company, Some(true));
    assert!(s.space.recent.is_none());

    // A stale company:false Recent reply arriving after company=Some(true) is ignored.
    let Some(Action::Space(stale_recent)) = s.space.queue(Op::Recent { company: false }) else {
        panic!("missing stale recent");
    };
    assert!(receive(
        &mut s,
        stale_recent,
        Ok(Reply::Json(
            json!({"items": [{"path": "mine/a.md", "kind": "page"}]})
        )),
    ));
    assert!(s.space.recent.is_none());

    // A matching company:true Recent reply populates space.recent.
    let Some(Action::Space(fresh_recent)) = s.space.queue(Op::Recent { company: true }) else {
        panic!("missing fresh recent");
    };
    assert!(receive(
        &mut s,
        fresh_recent,
        Ok(Reply::Json(
            json!({"items": [{"path": "company/市场/方案.md", "kind": "page"}]})
        )),
    ));
    assert!(matches!(s.space.recent, Some(Ok(ref items)) if items.len() == 1));
}

#[test]
fn space_pane_scroll_clips_rows_strictly_inside_pane_bounds() {
    let mut s = State {
        ready: true,
        ..State::default()
    };
    let items: Vec<Value> = [
        ("mine", "我的资料", "folder"),
        ("bots", "Bot", "folder"),
        ("shared", "共享记忆", "page"),
        ("company", "公司资料", "folder"),
        ("company_space", "公司空间", "folder"),
        ("archive", "归档", "folder"),
    ]
    .into_iter()
    .map(|(path, name, kind)| json!({"path": path, "name": name, "kind": kind}))
    .collect();
    s.space.listings.insert(String::new(), Ok((items, false)));
    let mut rt = Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::for_state(s);
            col().w(240.0).h(220.0).child(pane(s, &k))
        },
        (280.0, 260.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let elements = rt.elements();
    let pane_rect = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("space-pane"))
        .expect("space-pane")
        .rect;
    let scroll_rect = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("space-scroll"))
        .expect("space-scroll")
        .rect;
    assert!(
        scroll_rect[0] >= pane_rect[0] - 0.01
            && scroll_rect[1] >= pane_rect[1] - 0.01
            && scroll_rect[0] + scroll_rect[2] <= pane_rect[0] + pane_rect[2] + 0.01
            && scroll_rect[1] + scroll_rect[3] <= pane_rect[1] + pane_rect[3] + 0.01,
        "space-scroll {scroll_rect:?} must stay strictly inside space-pane {pane_rect:?}"
    );
    let pane_bottom = pane_rect[1] + pane_rect[3];
    for e in &elements {
        if e.key
            .as_deref()
            .is_some_and(|k| k.starts_with("space-item-"))
            && e.visible[3] > 0.0
        {
            assert!(
                e.visible[1] + e.visible[3] <= pane_bottom + 0.01,
                "row {:?} visible rect {:?} overflowed space-pane bottom {pane_bottom}",
                e.key,
                e.visible
            );
        }
    }
}
