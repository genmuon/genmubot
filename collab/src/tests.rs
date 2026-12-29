use super::table::{self, Edit, Field, Row, Table};
use super::*;
use serde_json::json;

fn sync(a: &Doc, b: &Doc) {
    apply(a, &state(b)).unwrap();
    apply(b, &state(a)).unwrap();
}

#[test]
fn undo_takes_back_only_what_was_typed_here() {
    let a = load(Kind::Page, "一\n二\n").unwrap();
    let b = doc();
    apply(&b, &state(&a)).unwrap();
    let mut undo = Undo::new(&a);
    type_into(&a, "一".len(), "一".len(), "！");
    set(&b, Kind::Page, "一\n二？\n").unwrap();
    sync(&a, &b);
    assert_eq!(text(&a, Kind::Page), "一！\n二？\n");
    assert!(undo.undo());
    assert_eq!(text(&a, Kind::Page), "一\n二？\n");
    assert!(undo.redo());
    assert_eq!(text(&a, Kind::Page), "一！\n二？\n");
    assert!(undo.of(&a) && !undo.of(&b));
}

#[test]
fn a_stretch_keeps_its_words_while_others_type_around_and_inside_it() {
    let a = load(Kind::Page, "abcd").unwrap();
    let saved = state(&a);
    // Others type at both ends ("XabcdY"), then right next to "bc" ("XaZbcZdY").
    type_into(&a, 4, 4, "Y");
    type_into(&a, 0, 0, "X");
    assert_eq!(moved(&saved, 2, 2, &a), Some((3, 3)));
    assert_eq!(moved(&saved, 1, 3, &a), Some((2, 4)));
    type_into(&a, 4, 4, "Z");
    type_into(&a, 2, 2, "Z");
    assert_eq!(text(&a, Kind::Page), "XaZbcZdY");
    assert_eq!(moved(&saved, 1, 3, &a), Some((3, 5)));
    // All of it gone: an empty stretch where it was.
    type_into(&a, 3, 5, "");
    let (from, to) = moved(&saved, 1, 3, &a).unwrap();
    assert_eq!(from, to);
}

#[test]
fn two_people_typing_at_once_both_keep_their_words() {
    let a = load(Kind::Page, "# 周报\n\n本周完成。\n").unwrap();
    let b = doc();
    apply(&b, &state(&a)).unwrap();
    let from_a = set(&a, Kind::Page, "# 周报\n\n本周完成登录页。\n").unwrap();
    let from_b = set(&b, Kind::Page, "# 第 47 周周报\n\n本周完成。\n").unwrap();
    apply(&a, &from_b).unwrap();
    apply(&b, &from_a).unwrap();
    // The same update twice changes nothing.
    apply(&b, &from_a).unwrap();
    assert_eq!(text(&a, Kind::Page), "# 第 47 周周报\n\n本周完成登录页。\n");
    assert_eq!(text(&a, Kind::Page), text(&b, Kind::Page));
}

#[test]
fn a_file_changed_underneath_merges_with_what_was_typed_since_the_save() {
    let live = load(Kind::Page, "一\n二\n三\n").unwrap();
    let saved = state(&live);
    set(&live, Kind::Page, "一\n二\n三\n四\n").unwrap();
    let (delta, base) = replay(&saved, Kind::Page, "零\n一\n二\n三\n").unwrap();
    let fresh = doc();
    apply(&fresh, &base).unwrap();
    assert_eq!(text(&fresh, Kind::Page), "零\n一\n二\n三\n");
    apply(&live, &delta).unwrap();
    assert_eq!(text(&live, Kind::Page), "零\n一\n二\n三\n四\n");
}

#[test]
fn a_caret_keeps_its_place_when_someone_types_before_it() {
    let a = load(Kind::Page, "你好世界").unwrap();
    let b = doc();
    apply(&b, &state(&a)).unwrap();
    let caret = anchor(&a, "你好".len()).unwrap();
    apply(&a, &set(&b, Kind::Page, "说：你好世界").unwrap()).unwrap();
    assert_eq!(offset(&a, &caret), Some("说：你好".len()));
    // The end of the text stays the end.
    let end = anchor(&a, 999).unwrap();
    apply(&a, &set(&b, Kind::Page, "说：你好世界！").unwrap()).unwrap();
    assert_eq!(offset(&a, &end), Some("说：你好世界！".len()));
}

fn sample() -> Table {
    table::parse(
        r#"{"fields":[
            {"id":"f1","name":"名称","type":"text"},
            {"id":"f2","name":"状态","type":"select","options":["待办","完成","待办",""]},
            {"id":"f3","name":"数量","type":"number"},
            {"id":"f4","name":"标签","type":"multi","options":["A","B"]},
            {"id":"f5","name":"完成","type":"check"},
            {"id":"f6","name":"奇怪","type":"formula"}
        ],"rows":[
            {"id":"r1","f1":"苹果","f2":"待办","f3":"1,200","f4":"A","f5":false,"gone":"x"},
            {"id":"r2","f1":"","f3":2.5,"f4":["A","A","B"],"f5":true},
            {"id":"r1","f1":"重复的行"}
        ]}"#,
    )
    .unwrap()
}

#[test]
fn a_table_file_is_cleaned_up_as_it_is_read() {
    let t = sample();
    assert_eq!(t.fields[1].options, ["待办", "完成"]);
    assert_eq!(t.fields[5].kind, "text");
    assert_eq!(t.rows.len(), 2);
    assert_eq!(
        serde_json::to_value(&t.rows[0]).unwrap(),
        json!({"id":"r1","f1":"苹果","f2":"待办","f3":1200,"f4":["A"]})
    );
    assert_eq!(
        serde_json::to_value(&t.rows[1]).unwrap(),
        json!({"id":"r2","f3":2.5,"f4":["A","B"],"f5":true})
    );
    assert_eq!(table::parse("  ").unwrap(), Table::default());
    assert!(table::parse("{").is_err());
}

#[test]
fn a_table_goes_through_the_document_unchanged() {
    let t = sample();
    let d = load(Kind::Table, &table::to_text(&t)).unwrap();
    assert_eq!(table::read(&d), t);
    assert_eq!(text(&d, Kind::Table), table::to_text(&t));
}

#[test]
fn two_people_editing_one_table_keep_both_changes() {
    let a = load(Kind::Table, &table::to_text(&sample())).unwrap();
    let b = doc();
    apply(&b, &state(&a)).unwrap();
    let cell = |row: &str, field: &str, value: serde_json::Value| Edit::Cell {
        row: row.into(),
        field: field.into(),
        value: Some(value),
    };
    let add = |id: &str| Edit::AddRow {
        id: id.into(),
        cells: [("f1".to_owned(), json!(id))].into_iter().collect(),
    };
    let from_a = table::edit(&a, &[cell("r1", "f1", json!("香蕉")), add("ra")]);
    let from_b = table::edit(&b, &[cell("r1", "f3", json!("7")), add("rb")]);
    apply(&a, &from_b).unwrap();
    apply(&b, &from_a).unwrap();
    let t = table::read(&a);
    assert_eq!(t, table::read(&b));
    assert_eq!(t.rows[0].cells["f1"], json!("香蕉"));
    assert_eq!(t.rows[0].cells["f3"], json!(7));
    let ids: Vec<&str> = t.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids.len(), 4);
    assert!(ids.contains(&"ra") && ids.contains(&"rb"));
    assert_eq!(&ids[..2], ["r1", "r2"]);
}

#[test]
fn a_new_row_goes_last_and_fields_change_in_place() {
    let d = load(Kind::Table, &table::to_text(&sample())).unwrap();
    table::edit(
        &d,
        &[
            Edit::AddRow {
                id: "new".into(),
                cells: Default::default(),
            },
            Edit::PutField(Field {
                id: "f3".into(),
                name: "件数".into(),
                kind: "number".into(),
                options: vec!["ignored".into()],
            }),
            Edit::PutField(Field {
                id: "f9".into(),
                name: "备注".into(),
                kind: "text".into(),
                options: vec![],
            }),
            Edit::DeleteField("f6".into()),
            Edit::Cell {
                row: "r2".into(),
                field: "f5".into(),
                value: Some(json!(false)),
            },
            Edit::DeleteRow("nope".into()),
        ],
    );
    let t = table::read(&d);
    let ids: Vec<&str> = t.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["r1", "r2", "new"]);
    let names: Vec<&str> = t.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["名称", "状态", "件数", "标签", "完成", "备注"]);
    assert!(t.fields[2].options.is_empty());
    assert!(!t.rows[1].cells.contains_key("f5"));
}

#[test]
fn a_table_file_changed_underneath_merges_by_cell() {
    let live = load(Kind::Table, &table::to_text(&sample())).unwrap();
    let saved = state(&live);
    table::edit(
        &live,
        &[Edit::Cell {
            row: "r2".into(),
            field: "f1".into(),
            value: Some(json!("梨")),
        }],
    );
    let mut outside = sample();
    outside.rows[0]
        .cells
        .insert("f1".into(), json!("苹果（青）"));
    outside.rows.push(Row {
        id: "r3".into(),
        cells: [("f1".to_owned(), json!("桃"))].into_iter().collect(),
    });
    apply(
        &live,
        &replay(&saved, Kind::Table, &table::to_text(&outside))
            .unwrap()
            .0,
    )
    .unwrap();
    let t = table::read(&live);
    let names: Vec<_> = t.rows.iter().map(|r| r.cells["f1"].clone()).collect();
    assert_eq!(names, [json!("苹果（青）"), json!("梨"), json!("桃")]);
}

#[test]
fn file_kinds_are_known_by_their_names() {
    assert_eq!(Kind::of("周报.md"), Some(Kind::Page));
    assert_eq!(Kind::of("README.MARKDOWN"), Some(Kind::Page));
    assert_eq!(Kind::of("客户.table"), Some(Kind::Table));
    assert_eq!(Kind::of("报价.pdf"), None);
    assert_eq!(Kind::of("a.JSON"), None);
    assert_eq!(Kind::editable("a.JSON"), Some(Kind::Page));
    assert_eq!(Kind::editable("客户.table"), Some(Kind::Table));
    assert_eq!(Kind::editable("json"), None);
    assert_eq!(Kind::editable("报价.xlsx"), None);
    let id = table::new_id('r');
    assert_eq!(id.len(), 11);
    assert_ne!(id, table::new_id('r'));
    let _ = sync;
}

#[test]
fn a_rewrite_that_changes_two_places_leaves_typing_between_them_where_it_was() {
    let live = load(Kind::Page, "一\n二\n三\n四\n五\n").unwrap();
    let saved = state(&live);
    // Someone types in the middle line while a Bot rewrites the first and the last.
    let typing = doc();
    apply(&typing, &saved).unwrap();
    let typed = set(&typing, Kind::Page, "一\n二\n三！\n四\n五\n").unwrap();
    let (bot, _) = replay(&saved, Kind::Page, "壹\n二\n三\n四\n伍\n").unwrap();
    apply(&live, &bot).unwrap();
    apply(&live, &typed).unwrap();
    assert_eq!(text(&live, Kind::Page), "壹\n二\n三！\n四\n伍\n");
}

#[test]
fn typing_kept_through_a_server_restart_goes_on_top_of_what_others_wrote() {
    let theirs = load(Kind::Page, "甲\n乙\n丙\n").unwrap();
    let before = text(&theirs, Kind::Page);
    set(&theirs, Kind::Page, "甲\n乙乙\n丙\n").unwrap();
    rebase(Kind::Page, &before, "甲甲\n乙\n丙\n", &theirs).unwrap();
    assert_eq!(text(&theirs, Kind::Page), "甲甲\n乙乙\n丙\n");
}

mod replicas {
    use super::super::live::Replica;
    use super::*;
    use base64::{engine::general_purpose::STANDARD as B64, Engine};

    /// What the server does with a join and a post, enough to pass updates between replicas.
    struct Server {
        doc: Doc,
        generation: String,
        lines: Vec<(String, serde_json::Value)>,
    }

    impl Server {
        fn joined(&self) -> serde_json::Value {
            json!({"generation": self.generation, "kind": "page", "writable": true,
                   "state": B64.encode(state(&self.doc)), "peers": [], "seq": self.lines.len()})
        }

        fn post(&mut self, from: &str, body: serde_json::Value) -> serde_json::Value {
            if body["generation"] != json!(self.generation) {
                return json!({"reset": true});
            }
            if let Some(update) = body["update"].as_str() {
                apply(&self.doc, &B64.decode(update).unwrap()).unwrap();
                self.lines.push((from.into(), json!({"update": update})));
            }
            if !body["cursor"].is_null() {
                let peer =
                    json!({"peer": {"client": from, "name": from, "cursor": body["cursor"]}});
                self.lines.push((from.into(), peer));
            }
            json!({"ok": true})
        }

        fn poll(&self, client: &str, after: u64) -> serde_json::Value {
            let lines: Vec<_> = self.lines[after as usize..]
                .iter()
                .filter(|(from, _)| from != client)
                .map(|(_, line)| line.clone())
                .collect();
            json!({"lines": lines, "seq": self.lines.len()})
        }
    }

    #[test]
    fn an_unreadable_update_does_not_acknowledge_the_poll() {
        let host = Server {
            doc: load(Kind::Page, "first").unwrap(),
            generation: "one".into(),
            lines: vec![],
        };
        let mut replica = Replica::join(&host.joined()).unwrap();
        for invalid in ["not-base64", "/w=="] {
            let reply = json!({"lines": [{"update": invalid}], "seq": 1});
            assert!(replica.polled(&reply).reset);
            assert_eq!(replica.cursor(), ("one", 0));
        }
        assert!(replica.polled(&json!({"seq": 1})).reset);
        assert_eq!(replica.cursor(), ("one", 0));
    }

    fn after(r: &Replica) -> u64 {
        r.poll_query()[1].1.parse().unwrap()
    }

    #[test]
    fn two_clients_type_at_once_and_see_each_others_words_and_carets() {
        let mut server = Server {
            doc: load(Kind::Page, "你好\n").unwrap(),
            generation: "g1".into(),
            lines: vec![],
        };
        let mut a = Replica::join(&server.joined()).unwrap();
        let mut b = Replica::join(&server.joined()).unwrap();
        a.set("你好，世界\n").unwrap();
        b.set("早，你好\n").unwrap();
        let caret = b.caret("早".len(), "早".len());
        let from_a = a.outgoing(None).unwrap();
        // Nothing more goes out while a post is on its way.
        assert!(a.outgoing(None).is_none());
        server.post("a", from_a);
        a.posted();
        server.post("b", b.outgoing(Some(caret)).unwrap());
        b.posted();
        assert!(a.outgoing(None).is_none() && b.outgoing(None).is_none());
        let news = a.polled(&server.poll("a", after(&a)));
        assert!(news.changed && news.peers);
        b.polled(&server.poll("b", after(&b)));
        assert_eq!(a.text(), "早，你好，世界\n");
        assert_eq!(a.text(), b.text());
        assert_eq!(a.text(), text(&server.doc, Kind::Page));
        let at = a.place(&a.peers["b"].cursor).unwrap();
        assert_eq!(at, ("早".len(), "早".len()));
        // Once something was deleted, a caret alone still sends no change.
        a.set("早，世界\n").unwrap();
        server.post("a", a.outgoing(None).unwrap());
        a.posted();
        b.polled(&server.poll("b", after(&b)));
        assert!(a.outgoing(None).is_none() && b.outgoing(None).is_none());
        assert!(a
            .outgoing(Some(json!({"anchor": null, "head": null})))
            .unwrap()["update"]
            .is_null());
    }

    #[test]
    fn a_post_whose_reply_was_lost_goes_in_once_after_a_restart() {
        let mut server = Server {
            doc: load(Kind::Page, "一\n二\n").unwrap(),
            generation: "g1".into(),
            lines: vec![],
        };
        let mut a = Replica::join(&server.joined()).unwrap();
        a.set("一！\n二\n").unwrap();
        // The server takes it in and saves it, but the reply never comes.
        server.post("a", a.outgoing(None).unwrap());
        a.unposted();
        a.set("一！\n二\n三\n").unwrap();
        let saved = text(&server.doc, Kind::Page);
        server = Server {
            doc: load(Kind::Page, &saved).unwrap(),
            generation: "g2".into(),
            lines: vec![],
        };
        a.rejoin(&server.joined()).unwrap();
        server.post("a", a.outgoing(None).unwrap());
        a.posted();
        assert_eq!(text(&server.doc, Kind::Page), "一！\n二\n三\n");
        assert_eq!(a.text(), "一！\n二\n三\n");
    }

    #[test]
    fn a_failed_post_goes_again_and_a_restart_keeps_what_was_not_sent() {
        let mut server = Server {
            doc: load(Kind::Page, "一\n二\n").unwrap(),
            generation: "g1".into(),
            lines: vec![],
        };
        let mut a = Replica::join(&server.joined()).unwrap();
        a.set("一！\n二\n").unwrap();
        let first = a.outgoing(None).unwrap();
        a.unposted();
        assert_eq!(a.outgoing(None).unwrap(), first);
        a.unposted();
        // The server starts again, from the file, and someone else changes the second line.
        server = Server {
            doc: load(Kind::Page, "一\n二\n").unwrap(),
            generation: "g2".into(),
            lines: vec![],
        };
        let mut b = Replica::join(&server.joined()).unwrap();
        b.set("一\n二！\n").unwrap();
        server.post("b", b.outgoing(None).unwrap());
        assert_eq!(
            server.post("a", a.outgoing(None).unwrap()),
            json!({"reset": true})
        );
        a.unposted();
        a.rejoin(&server.joined()).unwrap();
        server.post("a", a.outgoing(None).unwrap());
        a.posted();
        assert_eq!(text(&server.doc, Kind::Page), "一！\n二！\n");
        assert_eq!(a.text(), "一！\n二！\n");
    }

    #[test]
    fn rejoining_while_a_post_is_in_flight_keeps_unsaved_words_without_duplicating_saved_ones() {
        // Case 1: the in-flight post was already saved before the server restarted.
        let mut server = Server {
            doc: load(Kind::Page, "一\n二\n").unwrap(),
            generation: "g1".into(),
            lines: vec![],
        };
        let mut a = Replica::join(&server.joined()).unwrap();
        a.set("一！\n二\n").unwrap();
        let in_flight = a.outgoing(None).unwrap();
        server.post("a", in_flight);
        // The client types more before the post's reply comes back, and the poller rejoins first.
        a.set("一！\n二\n三\n").unwrap();
        let saved = text(&server.doc, Kind::Page);
        server = Server {
            doc: load(Kind::Page, &saved).unwrap(),
            generation: "g2".into(),
            lines: vec![],
        };
        a.rejoin(&server.joined()).unwrap();
        // The stale post finishes after rejoin: posted() must not corrupt or drop the new edit.
        a.posted();
        server.post("a", a.outgoing(None).unwrap());
        a.posted();
        assert_eq!(text(&server.doc, Kind::Page), "一！\n二\n三\n");
        assert_eq!(a.text(), "一！\n二\n三\n");

        // Case 2: the in-flight post did not reach the server before restart.
        let mut server = Server {
            doc: load(Kind::Page, "一\n二\n").unwrap(),
            generation: "g1".into(),
            lines: vec![],
        };
        let mut a = Replica::join(&server.joined()).unwrap();
        a.set("一！\n二\n").unwrap();
        let _in_flight = a.outgoing(None).unwrap();
        server = Server {
            doc: load(Kind::Page, "一\n二！\n").unwrap(),
            generation: "g2".into(),
            lines: vec![],
        };
        a.rejoin(&server.joined()).unwrap();
        // The stale post later fails/resets: unposted() must be a harmless no-op.
        a.unposted();
        server.post("a", a.outgoing(None).unwrap());
        a.posted();
        assert_eq!(text(&server.doc, Kind::Page), "一！\n二！\n");
        assert_eq!(a.text(), "一！\n二！\n");
    }

    #[test]
    fn a_page_made_read_only_meanwhile_keeps_what_was_typed_until_it_may_be_sent() {
        let mut server = Server {
            doc: load(Kind::Page, "一\n二\n").unwrap(),
            generation: "g1".into(),
            lines: vec![],
        };
        let mut a = Replica::join(&server.joined()).unwrap();
        assert!(!a.unsent());
        a.set("一\n二\n三\n").unwrap();
        assert!(a.unsent());
        let joined = |server: &Server, writable: bool| {
            let mut reply = server.joined();
            reply["writable"] = writable.into();
            reply
        };
        for generation in ["g2", "g3"] {
            server.doc = load(Kind::Page, "一！\n二\n").unwrap();
            server.generation = generation.into();
            a.rejoin(&joined(&server, false)).unwrap();
            assert_eq!(a.text(), "一！\n二\n三\n");
            assert_eq!(a.outgoing(None), None);
            assert!(a.unsent());
        }
        a.rejoin(&joined(&server, true)).unwrap();
        server.post("a", a.outgoing(None).unwrap());
        a.posted();
        assert_eq!(text(&server.doc, Kind::Page), "一！\n二\n三\n");
        assert!(!a.unsent());
    }

    /// The app starts again with what this device kept.
    fn started_again(kept: Option<serde_json::Value>) -> Replica {
        let file = kept.unwrap().to_string();
        Replica::restore(&serde_json::from_str(&file).unwrap()).unwrap()
    }

    /// `a` joins again and sends what it has.
    fn deliver(server: &mut Server, a: &mut Replica) {
        a.rejoin(&server.joined()).unwrap();
        if let Some(post) = a.outgoing(None) {
            server.post("a", post);
            a.posted();
        }
        assert_eq!(a.text(), text(&server.doc, Kind::Page));
        assert!(a.keep(None).is_none() && a.unsent_mark() == 0);
    }

    #[test]
    fn what_was_typed_before_the_app_quit_goes_in_once_when_it_starts_again() {
        // The last post before: never sent, or taken in with its answer still on the way.
        for landed in [false, true] {
            // The server goes on, or starts again too.
            for restarted in [false, true] {
                let mut server = Server {
                    doc: load(Kind::Page, "one\ntwo\n").unwrap(),
                    generation: "g1".into(),
                    lines: vec![],
                };
                let mut a = Replica::join(&server.joined()).unwrap();
                assert!(a.keep(None).is_none() && a.unsent_mark() == 0);
                a.set("one\ntwo\nthree\n").unwrap();
                let post = a.outgoing(None).unwrap();
                if landed {
                    server.post("a", post);
                }
                let mark = a.unsent_mark();
                a.set("one!\ntwo\nthree\n").unwrap();
                assert!(a.unsent_mark() != mark && mark != 0);
                let mut a = started_again(a.keep(None));
                // Someone else goes on meanwhile.
                let mut b = Replica::join(&server.joined()).unwrap();
                b.set(&b.text().replace("two", "2")).unwrap();
                server.post("b", b.outgoing(None).unwrap());
                if restarted {
                    let saved = text(&server.doc, Kind::Page);
                    server = Server {
                        doc: load(Kind::Page, &saved).unwrap(),
                        generation: "g2".into(),
                        lines: vec![],
                    };
                }
                deliver(&mut server, &mut a);
                let case = format!("landed: {landed}, restarted: {restarted}");
                assert_eq!(a.text(), "one!\n2\nthree\n", "{case}");
            }
        }
    }

    #[test]
    fn a_word_composed_as_the_app_quit_goes_in_once() {
        let mut server = Server {
            doc: load(Kind::Page, "你好\n").unwrap(),
            generation: "g1".into(),
            lines: vec![],
        };
        let mut a = Replica::join(&server.joined()).unwrap();
        // What others write waits for the composition to end, out of the page's field.
        let mut b = Replica::join(&server.joined()).unwrap();
        b.set("你好\n再见\n").unwrap();
        server.post("b", b.outgoing(None).unwrap());
        a.polled(&server.poll("a", after(&a)));
        let kept = a.keep(Some(("你好\n", "你好shijie\n")));
        assert_eq!(
            a.text(),
            "你好\n再见\n",
            "composed on, should the app go on"
        );
        // The second time as when the app ends before it knew that they arrived.
        for _ in 0..2 {
            deliver(&mut server, &mut started_again(kept.clone()));
            assert_eq!(text(&server.doc, Kind::Page), "你好shijie\n再见\n");
        }
    }

    #[test]
    fn words_that_never_arrived_are_not_taken_for_ones_that_did() {
        let mut server = Server {
            doc: load(Kind::Page, "one\ntwo\nthree\n").unwrap(),
            generation: "g1".into(),
            lines: vec![],
        };
        let mut a = Replica::join(&server.joined()).unwrap();
        a.set("one\nfour\n").unwrap();
        let mut a = started_again(a.keep(None));
        // Someone else takes the same lines out: now the page is nearer to what was typed here.
        server.doc = load(Kind::Page, "one\n").unwrap();
        server.generation = "g2".into();
        deliver(&mut server, &mut a);
        assert_eq!(a.text().trim_end(), "one\nfour");
    }

    #[test]
    fn an_undo_typed_here_reaches_the_server_and_keeps_the_others_words() {
        let mut server = Server {
            doc: load(Kind::Page, "一\n").unwrap(),
            generation: "g".into(),
            lines: vec![],
        };
        let (mut a, mut b) = (
            Replica::join(&server.joined()).unwrap(),
            Replica::join(&server.joined()).unwrap(),
        );
        let mut undo = Undo::new(&a.doc);
        type_into(&a.doc, "一".len(), "一".len(), "！");
        server.post("a", a.outgoing(None).unwrap());
        a.posted();
        b.set("一\n二\n").unwrap();
        server.post("b", b.outgoing(None).unwrap());
        b.posted();
        a.polled(&server.poll("a", after(&a)));
        assert!(undo.undo());
        // Only a deletion: the state vector stays, the snapshot does not.
        server.post("a", a.outgoing(None).expect("the undo goes out"));
        a.posted();
        assert_eq!(text(&server.doc, Kind::Page), "一\n二\n");
        assert_eq!(a.outgoing(None), None);
    }
}

#[test]
fn people_files_and_links_are_lists_and_a_link_names_one_table_beside_it() {
    let t = table::parse(
        r#"{"fields":[
            {"id":"f1","name":"负责人","type":"person","options":["x"]},
            {"id":"f2","name":"附件","type":"file"},
            {"id":"f3","name":"客户","type":"link","options":["客户.table","别的.table"]},
            {"id":"f4","name":"坏链接","type":"link","options":["../客户.table"]}
        ],"rows":[{"id":"r1","f1":"小林","f2":["报价.pdf","报价.pdf"],"f3":["r9"]}],
        "view":{"sort":{"field":"gone"},"filters":[{"field":"f1","value":"小林"},{"field":"f1","value":" "}],
            "group":"f1","board":true}}"#,
    )
    .unwrap();
    assert!(t.fields[0].options.is_empty());
    assert_eq!(t.fields[2].options, ["客户.table"]);
    assert!(t.fields[3].options.is_empty());
    assert_eq!(
        serde_json::to_value(&t.rows[0]).unwrap(),
        json!({"id":"r1","f1":["小林"],"f2":["报价.pdf"],"f3":["r9"]})
    );
    // The sort names a field that is gone, the board a field that is not a choice.
    assert_eq!(
        t.view,
        table::View {
            filters: vec![table::Filter {
                field: "f1".into(),
                value: "小林".into()
            }],
            group: Some("f1".into()),
            ..Default::default()
        }
    );
    // A file without a view reads and writes as it did.
    assert!(!table::to_text(&sample()).contains("view"));
}

#[test]
fn two_people_changing_the_view_and_the_rows_keep_both() {
    let a = load(Kind::Table, &table::to_text(&sample())).unwrap();
    let b = doc();
    apply(&b, &state(&a)).unwrap();
    let view = table::View {
        sort: Some(table::Sort {
            field: "f3".into(),
            desc: true,
        }),
        group: Some("f2".into()),
        board: true,
        ..Default::default()
    };
    let from_a = table::edit(&a, &[Edit::View(view.clone())]);
    let from_b = table::edit(&b, &[Edit::DeleteRow("r2".into())]);
    apply(&a, &from_b).unwrap();
    apply(&b, &from_a).unwrap();
    assert_eq!(table::read(&a), table::read(&b));
    assert_eq!(table::read(&b).view, view);
    assert_eq!(table::read(&b).rows.len(), 1);
    // Through the file and back.
    let d = load(Kind::Table, &text(&b, Kind::Table)).unwrap();
    assert_eq!(table::read(&d).view, view);
    // Taking the field away takes the parts of the view that named it.
    table::edit(&d, &[Edit::DeleteField("f2".into())]);
    assert_eq!(
        table::read(&d).view,
        table::View {
            sort: view.sort.clone(),
            ..Default::default()
        }
    );
}

#[test]
fn the_view_filters_sorts_and_groups_rows() {
    let mut t = table::parse(
        r#"{"fields":[
            {"id":"f1","name":"名称","type":"text"},
            {"id":"f2","name":"状态","type":"select","options":["待办","完成"]},
            {"id":"f3","name":"数量","type":"number"},
            {"id":"f4","name":"标签","type":"multi","options":["A","B"]},
            {"id":"f5","name":"好了","type":"check"}
        ],"rows":[
            {"id":"r1","f1":"Apple","f2":"完成","f3":3,"f4":["A"],"f5":true},
            {"id":"r2","f1":"banana","f2":"待办","f3":10,"f4":["A","B"]},
            {"id":"r3","f1":"cherry","f3":1},
            {"id":"r4","f1":"pineapple","f2":"待办"}
        ]}"#,
    )
    .unwrap();
    assert_eq!(table::shown(&t), [0, 1, 2, 3]);
    let sort = |field: &str, desc| {
        Some(table::Sort {
            field: field.into(),
            desc,
        })
    };
    t.view.sort = sort("f3", false);
    assert_eq!(table::shown(&t), [2, 0, 1, 3]);
    // Empty cells stay last either way.
    t.view.sort = sort("f3", true);
    assert_eq!(table::shown(&t), [1, 0, 2, 3]);
    t.view.sort = sort("f2", false);
    assert_eq!(table::shown(&t), [1, 3, 0, 2]);
    t.view.sort = sort("f1", false);
    assert_eq!(table::shown(&t), [0, 1, 2, 3]);
    let filter = |field: &str, value: &str| table::Filter {
        field: field.into(),
        value: value.into(),
    };
    t.view.filters = vec![filter("f1", "APPLE")];
    assert_eq!(table::shown(&t), [0, 3]);
    t.view.filters = vec![filter("f4", "B")];
    assert_eq!(table::shown(&t), [1]);
    t.view.filters = vec![filter("f5", "false"), filter("f2", "待办")];
    assert_eq!(table::shown(&t), [1, 3]);
    t.view.filters.clear();
    t.view.group = Some("f2".into());
    let rows = table::shown(&t);
    assert_eq!(
        table::groups(&t, &rows),
        [
            ("待办".to_owned(), vec![1, 3]),
            ("完成".to_owned(), vec![0]),
            (String::new(), vec![2])
        ]
    );
    t.view.group = Some("f4".into());
    assert_eq!(table::groups(&t, &rows)[0], ("A".to_owned(), vec![0]));
    t.view.group = None;
    assert_eq!(table::groups(&t, &rows), [(String::new(), rows.clone())]);
}

#[test]
fn a_table_goes_out_and_comes_back_as_csv() {
    let rows = vec![
        vec![
            "名称".to_owned(),
            "数量".into(),
            "说明".into(),
            "到货".into(),
            "好了".into(),
        ],
        vec![
            "苹果".into(),
            "1,200".into(),
            "红的, \"甜\"\n很好".into(),
            "2026-11-21".into(),
            "✓".into(),
        ],
        vec!["香蕉".into(), "".into(), "".into(), "".into(), "".into()],
    ];
    let file = table::csv(&rows);
    assert!(file.starts_with('\u{feff}'));
    assert_eq!(table::read_csv(&file), rows);
    let t = table::from_csv(&file).unwrap();
    let kinds: Vec<&str> = t.fields.iter().map(|f| f.kind.as_str()).collect();
    assert_eq!(kinds, ["text", "number", "text", "date", "check"]);
    assert_eq!(t.rows.len(), 2);
    assert_eq!(t.rows[0].cells["f2"], json!(1200));
    assert_eq!(t.rows[0].cells["f3"], json!("红的, \"甜\"\n很好"));
    assert_eq!(t.rows[0].cells["f5"], json!(true));
    assert_eq!(
        serde_json::to_value(&t.rows[1]).unwrap(),
        json!({"id":"r2","f1":"香蕉"})
    );
    // A column with a code in it stays text, and no digit is lost.
    let t = table::from_csv(
        "phone,zip,mark,id,sum\r\n09012345678,0100001,+81,1234567890123456,0\r\n\
         13800000000,100-0001,7,1,-0.5\r\n1,2,3,4,\"1,200\"\r\n5,6,7,8,0.30000000000000004\r\n",
    )
    .unwrap();
    let kinds: Vec<&str> = t.fields.iter().map(|f| f.kind.as_str()).collect();
    assert_eq!(kinds, ["text", "text", "text", "text", "number"]);
    assert_eq!(t.rows[0].cells["f1"], json!("09012345678"));
    assert_eq!(t.rows[0].cells["f4"], json!("1234567890123456"));
    assert_eq!(t.rows[1].cells["f5"], json!(-0.5));
    // Ragged lines, blank lines and a missing name.
    let t = table::from_csv("a,\r\n1,2,3\r\n\r\n").unwrap();
    let names: Vec<&str> = t.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["a", "2", "3"]);
    assert!(table::from_csv("\u{feff}").is_err());
    // A header of unnamed fields is still the header.
    let t = table::from_csv(",\r\nAlice,10\r\n").unwrap();
    assert_eq!(t.rows.len(), 1);
    assert_eq!(
        table::read_csv(&table::csv(&[vec![String::new()]])),
        [vec![""]]
    );
}
