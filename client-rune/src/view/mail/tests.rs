use super::*;
use rune::{Cx, Env, Runtime};
fn fixture() -> State {
    let mut s = State {
        ready: true,
        fixture: true,
        backend_session: Some(7),
        selected: Some("chatbot".into()),
        islands: vec![json!({"id":"mail-1","kind":"mail","name":"owner@example.invalid"})],
        bots: vec![json!({"id":"chatbot","name":"小助手"})],
        ..State::default()
    };
    s.mail.session = Some(7);
    s.mail.current = Some("mail-1".into());
    let b = Mailbox {
        status: Some(MailStatus {
            address: Some("owner@example.invalid".into()),
            protocol: "imap".into(),
            rich_text: true,
            attachments: true,
            ..Default::default()
        }),
        folders: vec![
            Folder {
                name: "INBOX".into(),
                label: "收件箱".into(),
                role: Some("inbox".into()),
            },
            Folder {
                name: "Trash".into(),
                label: "垃圾箱".into(),
                role: Some("trash".into()),
            },
        ],
        letter: Some(Letter {
            id: "1".into(),
            reply_to: "sender@example.invalid".into(),
            from: Some("sender@example.invalid".into()),
            subject: Some("合成邮件".into()),
            text: "你好。".into(),
            ..Default::default()
        }),
        ..Mailbox::default()
    };
    s.mail.boxes.insert("mail-1".into(), b);
    open_card(&mut s);
    s
}
#[test]
fn a_phone_reads_the_laid_out_letter_instead_of_its_plain_part() {
    let letter = Letter {
        text: "092054R29u2804405F".into(),
        html_text: Some("ドメイン名有効期限".into()),
        ..Default::default()
    };
    assert_eq!(letter.shown_text(true), ("ドメイン名有効期限", false));
    assert_eq!(letter.shown_text(false), ("092054R29u2804405F", false));
    let plain = Letter {
        text: "你好。".into(),
        html_text: Some(" ".into()),
        ..Default::default()
    };
    assert_eq!(plain.shown_text(true), ("你好。", false));
    let long = Letter {
        text: "hi".into(),
        html_text: Some("…".into()),
        html_truncated: true,
        ..Default::default()
    };
    assert_eq!(long.shown_text(true), ("…", true));
}

#[test]
fn words_right_after_a_link_stay_readable_and_out_of_its_address() {
    let mut s = fixture();
    s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap().text =
        "确认链接：https://example.com/verify?token=abc，24小时内有效。\n请打开https://example.org/docs查看".into();
    let rt = runtime(s);
    assert_eq!(
        words(&rt, "mail-letter")[0],
        "确认链接：example.com/…，24小时内有效。\n请打开example.org/…查看"
    );
    let mut links = rt.elements();
    links.retain(|e| e.role == "link");
    assert_eq!(
        links
            .iter()
            .filter_map(|e| e.key.as_deref())
            .collect::<Vec<_>>(),
        [
            "https://example.com/verify?token=abc",
            "https://example.org/docs"
        ]
    );
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let k = Kit::neutral(false);
    let main = if s.mail.settings_page {
        settings_panel(s, &k)
    } else {
        // The widget's list, and the card a letter or a draft opens in beside it.
        let id = s.mail.current.clone().unwrap_or_default();
        row()
            .child(widget(s, &k, &id, [560.0, 2000.0]).w(560.0).h(2000.0))
            .children(
                (s.panel.as_deref() == Some(CARD)).then(|| card(s, &k, 600.0).w(600.0).h(2000.0)),
            )
    };
    let menu = (s.panel.as_deref() == Some(FOLDERS_MENU))
        .then(|| folders_menu(s, &k))
        .flatten()
        .or_else(|| crate::view::context_menu::menu(s, &k))
        .map(|menu| menu.build(&k).w(260.0).absolute(800.0, 300.0));
    el().size(1200.0, 2000.0)
        .child(main)
        .children(menu)
        .children(confirm_layer(s, &k, [1200.0, 2000.0], true))
}
fn card_runtime(s: State, size: (f32, f32)) -> Runtime<State> {
    let mut rt = Runtime::new(
        s,
        |s, cx| card(s, &Kit::neutral(false), cx.window_size().0),
        size,
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt
}

fn runtime(s: State) -> Runtime<State> {
    let mut rt = Runtime::new(s, view, (1200.0, 2000.0), Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    rt.settle_all();
    rt.frame(0.0);
    rt
}

fn click(rt: &mut Runtime<State>, key: &str) {
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}
#[test]
fn a_letter_opens_in_a_card_and_the_widget_keeps_the_list() {
    let mut s = fixture();
    s.panel = None;
    let mut rt = runtime(s);
    // Closed, the widget shows no letter of its own.
    assert!(rt.find("mail-letter-reply").is_none());
    open_card(&mut rt.state);
    click(&mut rt, "mail-letter-reply");
    assert!(rt.find("mail-compose-send").is_some());
    click(&mut rt, "mail-card-close");
    assert!(rt.state.panel.is_none());
    assert!(rt.state.mail.mailbox().unwrap().letter.is_none());
    // Nothing left to show, the card is done; a letter on its way keeps it.
    assert!(card_done(&rt.state));
    rt.state.mail.read("2".into());
    open_card(&mut rt.state);
    assert!(!card_done(&rt.state));
}
#[test]
fn another_pane_taking_the_mailbox_leaves_the_card_with_its_own() {
    let mut s = fixture();
    s.islands
        .push(json!({"id":"mail-2","kind":"mail","name":"Second"}));
    s.mail.boxes.insert("mail-2".into(), Mailbox::default());
    let mut rt = runtime(s);
    // A list paging behind the card makes the other mailbox current.
    rt.state.mail.activate(Some("mail-2".into()));
    rt.settle_all();
    rt.frame(0.0);
    assert!(!card_done(&rt.state));
    assert!(rt.find("mail-letter-reply").is_some());
    // The card's own key works on its own mailbox.
    click(&mut rt, "mail-letter-reply");
    assert_eq!(rt.state.mail.current.as_deref(), Some("mail-1"));
    assert!(rt.state.mail.drafts.contains_key("mail-1"));
    rt.state.mail.activate(Some("mail-2".into()));
    click(&mut rt, "mail-card-close");
    assert!(rt.state.mail.boxes["mail-1"].letter.is_none());
    assert!(!rt.state.mail.ui_for("mail-1").unwrap().writing);
}
#[test]
fn mail_filters_animate_smoothly_without_instant_changes_suppression() {
    let mut s = fixture();
    s.panel = None;
    let mut rt = runtime(s);
    let (x, y) = rt
        .find("mail-filter-Unread")
        .expect("mail filter tab rendered");
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.frame(0.08);
    for key in [
        "mail-filter-All",
        "mail-filter-Unread",
        "mail-filter-Unread-glyph",
        "mail-filter-Unread-words",
    ] {
        assert!(
            rt.presented_pose(key).unwrap().moving(),
            "{key} must spring smoothly on hover rather than being suppressed by instant_changes"
        );
    }
}
#[test]
fn the_bar_formats_the_draft_and_it_leaves_as_html() {
    let mut rt = runtime(fixture());
    click(&mut rt, "mail-letter-reply");
    let d = rt.state.mail.compose_mut().unwrap();
    d.text.text = "hello world".into();
    d.text.set_selection(0, 5);
    click(&mut rt, "mail-format-bold");
    click(&mut rt, "mail-format-bullets");
    let nodes = rt.accessibility_tree().nodes;
    for (key, expected) in [
        ("mail-format-bullets", rune::a11y::Toggled::True),
        ("mail-format-numbers", rune::a11y::Toggled::False),
    ] {
        let (_, button) = nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some(key))
            .unwrap();
        assert_eq!(button.toggled(), Some(expected), "{key}");
    }
    let data = rt.state.mail.compose().unwrap().data();
    let html = data.html.clone().unwrap();
    assert!(
        html.contains("<b>hello</b>") || html.contains("<strong>hello</strong>"),
        "{html}"
    );
    assert!(html.contains("<ul>"), "{html}");
    assert_eq!(data.text, "hello world");
    // Saved and restored, the formatting comes back; plain words carry no html.
    assert_eq!(Compose::new(data.clone()).data(), data);
    let plain = DraftData {
        text: "hi".into(),
        ..Default::default()
    };
    assert!(Compose::new(plain).data().html.is_none());
}

#[test]
fn old_server_shows_a_plain_editor_and_keeps_formatted_local_draft() {
    let mut s = fixture();
    let b = s.mail.mailbox_mut().unwrap();
    b.status.as_mut().unwrap().rich_text = false;
    b.folders.push(Folder {
        name: "Drafts".into(),
        label: "草稿".into(),
        role: Some("drafts".into()),
    });
    let mut rt = runtime(s);
    click(&mut rt, "mail-letter-reply");
    assert!(rt.find("mail-format").is_none());
    assert!(!rt.state.mail.compose().unwrap().text.is_rich());

    rt.update(|s, _| {
        let mut data = s.mail.compose().unwrap().data();
        data.text = "hello".into();
        data.html = Some("<p><b>hello</b></p>".into());
        s.mail.drafts.insert("mail-1".into(), Compose::new(data));
    });
    let before = rt.state.mail.compose().unwrap().data();
    rt.frame(0.0);
    assert!(rt.find("mail-draft-format-unavailable").is_some());
    click(&mut rt, "mail-compose-send");
    click(&mut rt, "mail-compose-save");
    assert!(rt.state.mail.actions.is_empty());
    assert_eq!(rt.state.mail.compose().unwrap().data(), before);
    click(&mut rt, "mail-card-close");
    assert_eq!(rt.state.mail.compose().unwrap().data(), before);
}
#[test]
fn a_bots_letter_opens_as_the_owners_draft() {
    let mut s = fixture();
    s.panel = None;
    let request = json!({"method": "POST", "path": "/mail-1/send", "query": {"folder": "Work"},
        "body": {"to": "z@example.invalid", "subject": "Re: 周报", "text": "收到", "reply_to": "7"}});
    let (island, draft) = prepare_take_letter(&mut s, &request).unwrap();
    assert!(s.panel.is_none());
    take_rejected_letter(&mut s, island, draft);
    assert_eq!(s.panel.as_deref(), Some(CARD));
    assert!(s.mail.writing);
    let d = s.mail.compose().unwrap().data();
    assert_eq!(
        (d.to.as_str(), d.text.as_str(), d.folder.as_str()),
        ("z@example.invalid", "收到", "Work")
    );
    assert_eq!(d.reply_to.as_deref(), Some("7"));
    assert_eq!(d.account.as_deref(), Some("owner@example.invalid"));
    let listed = json!({"method": "POST", "path": "/mail-1/send",
        "body": {"to": ["a@example.invalid", "b@example.invalid"], "cc": ["c@example.invalid"], "text": "x"}});
    let mut l = fixture();
    let (island, draft) = prepare_take_letter(&mut l, &listed).unwrap();
    take_rejected_letter(&mut l, island, draft);
    let d = l.mail.compose().unwrap().data();
    assert_eq!(
        (d.to.as_str(), d.cc.as_str()),
        ("a@example.invalid, b@example.invalid", "c@example.invalid")
    );
    // The owner's own writing is never overwritten.
    s.mail.compose_mut().unwrap().text.text = "我自己写的".into();
    assert!(prepare_take_letter(&mut s, &request).is_none());
    assert_eq!(s.mail.compose().unwrap().text.text, "我自己写的");
    assert!(s.mail.error.is_some());
    // A mailbox still being read binds no draft, and the Bot's request keeps waiting.
    let mut s = fixture();
    s.mail.drafts.clear();
    s.mail.boxes.get_mut("mail-1").unwrap().status = None;
    assert!(prepare_take_letter(&mut s, &request).is_none());
    assert!(s.mail.drafts.is_empty());
}
#[test]
fn a_bots_rejected_letter_cannot_replace_new_writing_or_open_for_a_changed_account() {
    let request = json!({"method":"POST","path":"/mail-1/send","body":{"text":"Bot 写的"}});
    let mut s = fixture();
    s.panel = None;
    let (island, draft) = prepare_take_letter(&mut s, &request).unwrap();
    let owner_draft = DraftData {
        text: "我自己写的".into(),
        account: draft.account.clone(),
        ..Default::default()
    };
    s.mail
        .drafts
        .insert(island.clone(), Compose::new(owner_draft.clone()));
    take_rejected_letter(&mut s, island.clone(), draft.clone());
    assert_eq!(s.mail.drafts[&island].data(), owner_draft);
    assert!(s.mail.error.is_some());

    s.panel = None;
    let mailbox = s.mail.boxes.get_mut(&island).unwrap();
    mailbox.status.as_mut().unwrap().address = Some("new@example.invalid".into());
    take_rejected_letter(&mut s, island.clone(), draft);
    assert!(s.panel.is_none());
    assert_eq!(s.mail.drafts[&island].data(), owner_draft);
    assert!(s.error.is_some());
}
#[test]
fn reply_click_cannot_turn_into_send_on_the_same_pointer_release() {
    let mut rt = runtime(fixture());
    click(&mut rt, "mail-letter-reply");
    assert!(rt.state.mail.writing);
    assert!(rt.state.mail.actions.is_empty());
    assert!(rt.find("mail-compose-send").is_some());
    click(&mut rt, "mail-compose-send");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Send { .. })
    ));
    // On its way out it takes no more words.
    let sent = rt.state.mail.compose().unwrap().text.text.clone();
    click(&mut rt, "mail-draft-text-mail-1");
    rt.ime(rune::Ime::Commit("PS".into()));
    assert_eq!(rt.state.mail.compose().unwrap().text.text, sent);
}
/// The words drawn inside the element with this key.
fn words(rt: &Runtime<State>, key: &str) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| e.path.contains(&format!("{key}/")))
        // A closed key keeps its words folded away and clear.
        .filter(|e| e.opacity > 0.0 && e.rect[2] > 0.0)
        .filter_map(|e| e.text)
        .collect()
}
/// Puts the pointer on the key and lets the foot settle.
fn point(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

fn fixture_with_archive_and_junk() -> State {
    let mut s = fixture();
    let b = s.mail.mailbox_mut().unwrap();
    for (name, role) in [("Archive", "archive"), ("Junk", "junk")] {
        b.folders.push(Folder {
            name: name.into(),
            label: name.into(),
            role: Some(role.into()),
        });
    }
    s
}

#[test]
fn the_letters_key_under_the_pointer_says_what_it_does() {
    let mut rt = runtime(fixture_with_archive_and_junk());
    let help = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.help)
    };
    let tools = [
        ("mail-archive", "归档"),
        ("mail-junk", "标为垃圾邮件"),
        ("mail-delete", "删除"),
        ("mail-to-chat", "带到当前聊天"),
    ];
    assert_eq!(words(&rt, "mail-letter-reply"), ["回复"]);
    let reply_before = rt.presented("mail-letter-reply").unwrap().0;
    for (key, tip) in tools {
        assert!(words(&rt, key).is_empty(), "{key}");
        assert_eq!(help(&rt, key).as_deref(), Some(tip), "{key}");
        point(&mut rt, key);
        assert_eq!(words(&rt, "mail-letter-reply"), ["回复"], "{key}");
        assert_eq!(rt.presented("mail-letter-reply").unwrap().0, reply_before);
    }
    point(&mut rt, "mail-delete");
    click(&mut rt, "mail-delete");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Delete(_))
    ));
    // In the junk folder the top-bar icon key restores the letter to the inbox.
    let mut s = fixture();
    let b = s.mail.mailbox_mut().unwrap();
    b.folders.push(Folder {
        name: "Junk".into(),
        label: "Junk".into(),
        role: Some("junk".into()),
    });
    b.folder = "Junk".into();
    let rt = runtime(s);
    assert_eq!(help(&rt, "mail-not-junk").as_deref(), Some("不是垃圾邮件"));
    assert!(rt.find("mail-junk").is_none());
}
#[test]
fn all_mail_actions_fit_when_the_window_is_narrow_and_zoomed() {
    let mut s = fixture_with_archive_and_junk();
    let b = s.mail.mailbox_mut().unwrap();
    b.letter
        .as_mut()
        .unwrap()
        .cc
        .push("other@example.invalid".into());
    let mut rt = card_runtime(s, (320.0 / 1.3, 420.0));
    let [head_left, _, head_width, _] = rt.presented("mail-widget-header").unwrap().0;
    for key in [
        "mail-archive",
        "mail-junk",
        "mail-delete",
        "mail-to-chat",
        "mail-card-close",
    ] {
        point(&mut rt, key);
        let [x, _, w, _] = rt.presented(key).unwrap().0;
        assert!(
            x >= head_left - 0.01 && w >= 24.0 && x + w <= head_left + head_width + 0.01,
            "{key}"
        );
    }
    let [left, _, width, _] = rt.presented("mail-letter-footer").unwrap().0;
    for key in [
        "mail-letter-reply",
        "mail-letter-reply-all",
        "mail-letter-forward",
    ] {
        point(&mut rt, key);
        let [x, _, w, _] = rt.presented(key).unwrap().0;
        assert!(
            x >= left - 0.01 && w >= 24.0 && x + w <= left + width + 0.01,
            "{key}"
        );
    }
}

#[test]
fn send_with_nobody_to_send_to_goes_to_the_recipient_line() {
    let mut s = fixture();
    s.mail.reply().unwrap();
    s.mail.compose_mut().unwrap().to.text.clear();
    let mut rt = runtime(s);
    click(&mut rt, "mail-compose-send");
    assert!(rt.state.mail.actions.is_empty());
    let key = format!(
        "mail-draft-to-{}",
        rt.state.mail.current.as_deref().unwrap()
    );
    let to = &rt.state.mail.compose().unwrap().to;
    let field = crate::view::field::state(&rt.state, &key, to);
    assert!(field.focused && field.invalid);
}

#[test]
fn draft_actions_keep_their_positions_when_the_pointer_crosses_the_row() {
    let mut s = fixture();
    s.mail.reply().unwrap();
    let mut rt = runtime(s);
    let actions = ["mail-compose-send", "mail-compose-discard"];
    let bounds = |rt: &Runtime<State>| actions.map(|key| rt.presented(key).unwrap().0);
    let before = bounds(&rt);
    for key in ["mail-compose-discard", "mail-compose-send"] {
        point(&mut rt, key);
        assert_eq!(bounds(&rt), before);
        assert_eq!(words(&rt, "mail-compose-send"), ["发送"]);
    }
    click(&mut rt, "mail-compose-discard");
    assert!(matches!(
        rt.state.mail.confirmation,
        Some(Confirmation::DiscardDraft(_))
    ));
}

#[test]
fn composing_lines_up_the_whole_card_and_uses_the_blank_space_for_typing() {
    for (width, height) in [(320.0, 440.0), (640.0, 715.0)] {
        let mut s = fixture();
        s.mail
            .mailbox_mut()
            .unwrap()
            .status
            .as_mut()
            .unwrap()
            .address = Some("a-very-long-mailbox-for-narrow-window-tests@example.invalid".into());
        s.mail.reply().unwrap();
        s.mail
            .attach_space_file("project/summary.pdf".into(), "report.pdf".into(), 4096);
        let mut rt = card_runtime(s, (width, height));
        for show_cc in [false, true] {
            if show_cc {
                click(&mut rt, "mail-show-cc");
            }
            let rect = |key| {
                rt.presented(key)
                    .unwrap_or_else(|| panic!("missing {key}"))
                    .0
            };
            let right = |key| {
                let [x, _, w, _] = rect(key);
                x + w
            };
            let left = rect("mail-card-title")[0];
            let end = right("mail-card-close");
            assert!(
                (left - (width - end)).abs() < 1.0,
                "width {width}: {left}..{end}"
            );
            assert!(right("mail-from-account") <= rect("mail-card-close")[0]);
            for key in ["mail-draft-envelope", "mail-editor"] {
                assert_eq!(rect(key)[0], left, "{key}");
                assert_eq!(right(key), end, "{key}");
            }
            assert_eq!(rect("mail-compose-discard")[0], left);
            assert_eq!(right("mail-compose-send"), end);
            let field_x = rect("mail-draft-to-mail-1")[0];
            assert_eq!(field_x, rect("mail-draft-subject-mail-1")[0]);
            let label_span = field_x - rect("mail-draft-envelope")[0];
            assert!(label_span <= 80.0, "label and gap use {label_span} points");
            if show_cc {
                assert_eq!(field_x, rect("mail-draft-cc-mail-1")[0]);
            }
            assert_eq!(rect("mail-format-bold")[1], rect("mail-attach")[1]);
            assert!(right("mail-format-quote") <= rect("mail-attach")[0]);
            let [_, y, _, h] = rect("mail-draft-files");
            assert!(y + h <= rect("mail-compose-send")[1]);
            let [x, y, w, h] = rect("mail-draft-text-mail-1");
            assert!(h >= 60.0);
            if show_cc {
                rt.pointer_down(x + w / 2.0, y + h - 8.0);
                rt.pointer_up(x + w / 2.0, y + h - 8.0);
                rt.ime(rune::Ime::Commit("正文".into()));
                rt.frame(0.0);
                assert_eq!(rt.state.mail.compose().unwrap().text.text, "正文");
                click(&mut rt, "mail-unattach-0");
                assert!(rt.state.mail.compose().unwrap().files.is_empty());
            }
        }
    }
}

#[test]
fn adding_cc_focuses_the_field_and_only_an_empty_cc_can_be_hidden() {
    let mut s = fixture();
    s.mail.reply().unwrap();
    let mut rt = runtime(s);
    click(&mut rt, "mail-show-cc");
    click(&mut rt, "mail-hide-cc");
    assert!(rt.find("mail-draft-cc-mail-1").is_none());
    click(&mut rt, "mail-show-cc");
    rt.ime(rune::Ime::Commit("cc@example.invalid".into()));
    rt.frame(0.);
    assert_eq!(
        rt.state.mail.compose().unwrap().cc.text,
        "cc@example.invalid"
    );
    assert!(rt.find("mail-hide-cc").is_none());
}

#[test]
fn send_confirmation_remains_reachable_with_a_short_window() {
    let mut s = fixture();
    s.mail.reply().unwrap();
    let draft = s.mail.compose_mut().unwrap();
    draft.show_cc = true;
    draft.uncertain = true;
    s.mail
        .attach_space_file("draft/report.pdf".into(), "report.pdf".into(), 4096);
    let mut rt = card_runtime(s, (290.0, 368.0));
    let send = rt.presented("mail-compose-send").unwrap().0;
    click(&mut rt, "mail-compose-send");
    assert!(rt.state.mail.actions.is_empty());
    rt.wheel(15.0, 140.0, -800.0);
    rt.settle_all();
    rt.frame(0.0);
    let [_, y, _, h] = rt.presented("mail-uncertain-checked").unwrap().0;
    assert!(
        y > 48.0 && y + h < send[1],
        "checkbox {y} + {h}, send {send:?}"
    );
    assert_eq!(rt.presented("mail-compose-send").unwrap().0, send);
    click(&mut rt, "mail-uncertain-checked");
    assert!(rt.state.mail.compose().unwrap().checked_sent);
}

#[test]
fn long_drafts_and_attachments_scroll_without_moving_the_send_button() {
    // The smaller case is the layout space left at 130% zoom.
    for size in [(334.0, 470.0), (246.0, 354.0)] {
        check_draft_scrolling(size);
    }
}

fn check_draft_scrolling(size: (f32, f32)) {
    let mut s = fixture();
    s.mail.reply().unwrap();
    let draft = s.mail.compose_mut().unwrap();
    draft.show_cc = true;
    draft.text = rune::TextEdit::new("A long line of mail.\n".repeat(300));
    let count = crate::attachments::MAX_DRAFT_FILES;
    for i in 0..count {
        let file = format!("long-{}-{i}.pdf", "name".repeat(15));
        s.mail.attach_space_file(file.clone(), file, 4096);
    }
    let mut rt = card_runtime(s, size);
    let doc = rt.presented("mail-draft-text-mail-1").unwrap().0;
    let files = rt.presented("mail-draft-files").unwrap().0;
    let send = rt.presented("mail-compose-send").unwrap().0;
    let editor = rt.presented("mail-editor").unwrap().0;
    let bold = rt.presented("mail-format-bold").unwrap().0;
    let clip = rt.presented("mail-attach").unwrap().0;
    assert_eq!(bold[1], clip[1]);
    assert!(clip[0] + clip[2] <= editor[0] + editor[2]);
    assert!(doc[3] >= 20.0 && doc[1] + doc[3] < files[1]);
    assert!(
        files[1] + files[3] <= editor[1] + editor[3],
        "{files:?} outside {editor:?}"
    );
    assert!(editor[1] + editor[3] < send[1]);
    rt.wheel(files[0] + 20.0, files[1] + 16.0, -800.0);
    rt.settle_all();
    rt.frame(0.0);
    let last = format!("mail-unattach-{}", count - 1);
    let (_, y) = rt.find(&last).unwrap();
    assert!(
        (files[1]..files[1] + files[3]).contains(&y),
        "{last} at {y}"
    );
    assert_eq!(rt.presented("mail-compose-send").unwrap().0, send);
    click(&mut rt, &last);
    assert_eq!(rt.state.mail.compose().unwrap().files.len(), count - 1);
}

#[test]
fn a_draft_nobody_wrote_in_is_gone_on_the_way_back() {
    let letter = || fixture().mail.mailbox_mut().unwrap().letter.take();
    let mut rt = runtime(fixture());
    click(&mut rt, "mail-letter-reply");
    assert!(rt.state.mail.compose().is_some_and(Compose::untouched));
    click(&mut rt, "mail-card-close");
    assert!(rt.state.mail.compose().is_none());
    // The settings page's way out is the same leaving.
    let mut s = fixture();
    s.mail.reply().unwrap();
    close_settings_account(&mut s);
    assert!(s.mail.drafts.is_empty());
    // Written in, it waits, and the next letter's key says so.
    rt.state.mail.mailbox_mut().unwrap().letter = letter();
    open_card(&mut rt.state);
    click(&mut rt, "mail-letter-reply");
    let draft = rt.state.mail.compose_mut().unwrap();
    draft.text = rune::TextEdit::new("写了一句");
    draft.changed();
    click(&mut rt, "mail-card-close");
    assert!(rt.state.mail.compose().is_some());
    rt.state.mail.mailbox_mut().unwrap().letter = letter();
    open_card(&mut rt.state);
    rt.settle_all();
    rt.frame(0.0);
    assert_eq!(words(&rt, "mail-letter-reply"), ["继续草稿"]);
    // A new letter is somebody's as soon as it has a subject; one from the drafts folder
    // always is.
    let new = |data: DraftData| Compose::new(data);
    assert!(new(DraftData::default()).untouched());
    let subject = DraftData {
        subject: "周报".into(),
        ..Default::default()
    };
    assert!(!new(subject.clone()).untouched());
    assert!(
        !new(DraftData {
            draft: Some("9".into()),
            ..Default::default()
        })
        .untouched()
    );
    // One that may have gone out waits to be checked, written in or not.
    assert!(
        !new(DraftData {
            reply_to: Some("1".into()),
            uncertain: true,
            ..Default::default()
        })
        .untouched()
    );
    // And only what somebody wrote comes back when the app is opened again.
    let mut untouched = fixture();
    untouched.mail.reply().unwrap();
    let mut next = fixture();
    next.mail.restore_drafts(&json!({
        "mail-1": untouched.mail.compose().unwrap().data(),
        "mail-2": subject,
    }));
    assert_eq!(next.mail.drafts.keys().collect::<Vec<_>>(), ["mail-2"]);
}

#[test]
fn an_unwritten_reply_all_or_forward_is_gone_on_the_way_back() {
    // The last is too long to quote here, so it goes whole.
    let [all, forward, whole] = [
        ("mail-letter-reply-all", false),
        ("mail-letter-forward", false),
        ("mail-letter-forward", true),
    ];
    // What is left of the draft: here, and when the app is opened again.
    let left = |(key, truncated), write: fn(&mut Compose)| {
        let mut s = fixture();
        let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
        l.truncated = truncated;
        l.attachments.push(Part {
            name: "quote.pdf".into(),
            size: 120,
        });
        l.to = vec!["owner@example.invalid".into(), "bob@example.invalid".into()];
        let mut rt = runtime(s);
        click(&mut rt, key);
        let draft = rt.state.mail.compose_mut().unwrap();
        write(draft);
        draft.changed();
        let mut next = fixture();
        next.mail.restore_drafts(&rt.state.mail.export_drafts());
        click(&mut rt, "mail-card-close");
        [rt.state, next].map(|s| s.mail.compose().is_some())
    };
    for key in [all, forward, whole] {
        assert_eq!(left(key, |_| {}), [false; 2], "{key:?}");
        assert_eq!(
            left(key, |d| d.text.insert("看一下")),
            [true; 2],
            "{key:?}, words"
        );
        assert_eq!(
            left(key, |d| d.to = rune::TextEdit::new("c@example.invalid")),
            [true; 2],
            "{key:?}, a name"
        );
    }
    let bold = |d: &mut Compose| {
        d.text.set_selection(0, d.text.text.len());
        d.text.toggle_mark(rune::Mark::Bold);
    };
    assert_eq!(left(all, bold), [true; 2], "the quote in bold");
    let leave_out = |d: &mut Compose| drop(d.files.remove(0));
    assert_eq!(left(forward, leave_out), [true; 2], "a file left out");
}

fn check_reply_header_edit(field: &str) {
    for settings_exit in [false, true] {
        let mut rt = runtime(fixture());
        click(&mut rt, "mail-letter-reply");
        if field == "cc" {
            click(&mut rt, "mail-show-cc");
        }
        let input = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.key.as_deref() == Some("input")
                    && e.path.contains(&format!("mail-draft-{field}-mail-1/"))
            })
            .unwrap();
        let [x, y, w, h] = input.rect;
        rt.pointer_down(x + w * 0.5, y + h * 0.5);
        rt.pointer_up(x + w * 0.5, y + h * 0.5);
        rt.ime(rune::Ime::Commit("edited@example.invalid".into()));
        rt.frame(0.0);
        let edited = rt.state.mail.compose().unwrap().data();
        assert!(rt.state.mail.compose().unwrap().text.text.is_empty());
        assert!(match field {
            "to" => edited.to.contains("edited@example.invalid"),
            "cc" => edited.cc.contains("edited@example.invalid"),
            _ => edited.subject.contains("edited@example.invalid"),
        });
        assert!(!rt.state.mail.compose().unwrap().untouched(), "{field}");
        if settings_exit {
            close_settings_account(&mut rt.state);
        } else {
            click(&mut rt, "mail-card-close");
        }
        assert_eq!(
            rt.state.mail.drafts.get("mail-1").unwrap().data(),
            edited,
            "{field}"
        );
        assert!(!rt.state.mail.writing);
        let saved = serde_json::to_string(&rt.state.mail.export_drafts()).unwrap();
        let mut restored = fixture();
        restored
            .mail
            .restore_drafts(&serde_json::from_str(&saved).unwrap());
        assert_eq!(restored.mail.compose().unwrap().data(), edited, "{field}");
        restored.mail.writing = true;
        restored.mail.leave_draft();
        assert_eq!(restored.mail.compose().unwrap().data(), edited, "{field}");
    }
}

#[test]
fn reply_to_edit_survives_back_and_restore() {
    check_reply_header_edit("to");
}

#[test]
fn reply_cc_edit_survives_back_and_restore() {
    check_reply_header_edit("cc");
}

#[test]
fn reply_subject_edit_survives_back_and_restore() {
    check_reply_header_edit("subject");
}

#[test]
fn legacy_reply_drafts_without_original_headers_are_kept() {
    for field in ["", "to", "cc", "subject"] {
        let mut s = fixture();
        s.mail.reply().unwrap();
        let mut saved = json!({"mail-1": s.mail.compose().unwrap().data()});
        // Old clients did not persist the original prefilled values, so even values that
        // look like an untouched reply cannot prove that it is safe to discard.
        saved["mail-1"]
            .as_object_mut()
            .unwrap()
            .remove("reply_headers");
        if !field.is_empty() {
            saved["mail-1"][field] = "legacy edit".into();
        }
        let encoded = serde_json::to_string(&saved).unwrap();
        let mut restored = fixture();
        restored
            .mail
            .restore_drafts(&serde_json::from_str(&encoded).unwrap());
        assert_eq!(restored.mail.export_drafts(), saved, "{field}");
        restored.mail.writing = true;
        restored.mail.leave_draft();
        assert_eq!(restored.mail.export_drafts(), saved, "{field}");
    }
}
#[test]
fn permanent_delete_waits_for_a_separate_bound_confirmation_click() {
    let mut s = fixture();
    let b = s.mail.mailbox_mut().unwrap();
    b.folder = "Trash".into();
    let mut rt = runtime(s);
    click(&mut rt, "mail-delete");
    assert!(rt.state.mail.actions.is_empty());
    assert!(matches!(
        rt.state.mail.confirmation,
        Some(Confirmation::Delete(_))
    ));
    click(&mut rt, "mail-confirm-accept");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Delete(_))
    ));
}
#[test]
fn the_question_before_a_mailbox_goes_names_it_and_all_that_goes_with_it() {
    let unsent = "尚未发送的内容会丢失。取消后可以继续编辑。";
    let said = |rt: &mut Runtime<State>| {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        words(rt, "mail-confirmation").join("\n")
    };
    let mut s = fixture();
    s.panel = None;
    s.islands[0]["name"] = "工作邮箱".into();
    s.mail.error = Some("旧错误".into());
    s.mail.activate(None);
    delete_mailbox(&mut s, "mail-1");
    assert!(s.mail.actions.is_empty());
    let mut rt = runtime(s);
    let asked = said(&mut rt);
    assert!(asked.contains("工作邮箱") && asked.contains("owner@example.invalid"));
    assert!(!asked.contains(unsent) && !asked.contains("旧错误"));
    rt.update(|s, _| s.mail.reply().unwrap());
    assert!(
        !said(&mut rt).contains(unsent),
        "nobody wrote in this draft"
    );
    rt.update(|s, _| s.mail.compose_mut().unwrap().text = rune::TextEdit::new("未发"));
    assert!(said(&mut rt).contains(unsent));

    // It stays while the mailbox goes, and tells what stopped it.
    click(&mut rt, "mail-confirm-accept");
    let sent = rt.state.mail.actions.pop_front();
    assert!(matches!(sent, Some(MailAction::DeleteMailbox(_))));
    rt.update(|s, _| s.mail.error = Some("删不掉".into()));
    let failed = said(&mut rt);
    assert!(failed.contains("删不掉") && failed.contains("owner@example.invalid"));

    // One nothing is known about yet is read before it can go.
    let mut s = fixture();
    s.mail.boxes.clear();
    delete_mailbox(&mut s, "mail-1");
    assert!(s.mail.confirming() && s.mail.busy_for("mail-1"));
    let read = s.mail.actions.pop_front();
    assert!(matches!(read, Some(MailAction::ReadStatus(_))));
}
#[test]
fn the_question_before_a_mailbox_goes_can_be_left_until_it_is_answered() {
    let cancel = "mail-confirm-cancel";
    for (answered, key) in [
        (false, Some(cancel)),
        (false, None),
        (true, Some(cancel)),
        (true, None),
    ] {
        let mut s = fixture();
        s.panel = None;
        if !answered {
            // Its account is read first, which takes long behind a server that does not answer.
            s.mail.boxes.clear();
        }
        delete_mailbox(&mut s, "mail-1");
        if answered {
            s.mail.confirm().unwrap();
        }
        let mut rt = runtime(s);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.mail.busy);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("mail-confirm-accept") && e.disabled)
        );
        match key {
            Some(key) => click(&mut rt, key),
            None => {
                rt.key(rune::KeyEvent {
                    key: rune::Key::Escape,
                    mods: rune::Mods::default(),
                });
                rt.frame(0.0);
            }
        }
        assert_eq!(rt.state.mail.confirming(), answered, "{key:?}");
    }
}
#[test]
fn relogin_picks_the_form_by_domain() {
    for (address, pop, form) in [
        ("a@Gmail.com", false, "gmail"),
        ("a@vip.qq.com", false, "qq"),
        ("a@ymail.ne.jp", false, "yahoojp"),
        ("a@yahoo.ne.jp", false, "imap"),
        ("a@yahoo.co.uk", false, "yahoo"),
        ("a@yeah.net", false, "imap"),
        ("a@example.invalid", true, "pop"),
    ] {
        assert_eq!(provider_of(address, pop), form, "{address}");
    }
}
#[test]
fn relogin_serializes_the_mail_servers_for_each_yahoo_domain() {
    for (address, pop, incoming, outgoing) in [
        (
            "owner@yahoo.ne.jp",
            false,
            "ymobileimap.mail.yahoo.ne.jp",
            "ymobilesmtp.mail.yahoo.ne.jp",
        ),
        (
            "owner@YAHOO.NE.JP",
            true,
            "ymobileimap.mail.yahoo.ne.jp",
            "ymobilesmtp.mail.yahoo.ne.jp",
        ),
        (
            "owner@yahoo.co.jp",
            false,
            "imap.mail.yahoo.co.jp",
            "smtp.mail.yahoo.co.jp",
        ),
        (
            "owner@ymail.ne.jp",
            false,
            "imap.mail.yahoo.co.jp",
            "smtp.mail.yahoo.co.jp",
        ),
    ] {
        let mut s = fixture();
        s.mail.mailbox_mut().unwrap().status = Some(MailStatus {
            address: Some(address.into()),
            protocol: if pop { "pop" } else { "imap" }.into(),
            ..Default::default()
        });
        begin_relogin(&mut s);
        assert!(s.mail.mailbox().unwrap().relogin);
        s.mail.login.password = rune::TextEdit::new("synthetic-login-only").secure();
        let body = s.mail.login.build_attempt().unwrap().body();
        assert_eq!(body["protocol"], "imap", "{address}");
        assert_eq!(body["address"], address);
        assert_eq!(body["user"], address);
        assert_eq!(body["in_host"], incoming, "{address}");
        assert_eq!(body["in_port"], "993", "{address}");
        assert_eq!(body["out_host"], outgoing, "{address}");
        assert_eq!(body["out_port"], "465", "{address}");
        if incoming == "imap.mail.yahoo.co.jp" {
            let selected = provider(&s.mail.login.provider).unwrap();
            assert_eq!(selected.secret, "Yahoo! JAPAN ID 密码");
            assert_eq!(selected.help_label, "先开启 IMAP 访问");
            assert_eq!(
                selected.help,
                "https://support.yahoo-net.jp/PccMail/s/article/H000007321"
            );
        }
    }
}
#[test]
fn preset_uses_visible_address() {
    let mut s = fixture();
    s.mail.mailbox_mut().unwrap().status = Some(MailStatus::default());
    let f = &mut s.mail.login;
    f.provider = "imap".into();
    f.address = rune::TextEdit::new("owner@example.invalid");
    f.user = rune::TextEdit::new("custom-user");
    f.incoming = rune::TextEdit::new("imap.example.invalid");
    f.outgoing = rune::TextEdit::new("smtp.example.invalid");
    f.password = rune::TextEdit::new("synthetic-login-only").secure();
    assert_eq!(f.build_attempt().unwrap().user, "custom-user");

    let mut rt = runtime(s);
    assert!(rt.find("mail-login-user").is_some());
    click(&mut rt, "mail-provider-change");
    click(&mut rt, "mail-provider-gmail");
    assert!(rt.find("mail-login-user").is_none());
    rt.state.mail.login.password = rune::TextEdit::new("new-synthetic-login").secure();
    click(&mut rt, "mail-login-submit");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Login { attempt, .. }) if attempt.user == "owner@example.invalid"
    ));
}
#[test]
fn login_click_keeps_password_until_success_and_never_exports_it() {
    let mut s = fixture();
    s.mail.mailbox_mut().unwrap().status = Some(MailStatus::default());
    s.mail.login.provider = "gmail".into();
    s.mail.login.address = rune::TextEdit::new("owner@example.invalid");
    s.mail.login.password = rune::TextEdit::new("synthetic-login-only").secure();
    let mut rt = runtime(s);
    click(&mut rt, "mail-login-submit");
    assert_eq!(rt.state.mail.login.password.text, "synthetic-login-only");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Login { .. })
    ));
    assert!(
        !rt.state
            .mail
            .export_drafts()
            .to_string()
            .contains("synthetic-login-only")
    );
}
#[test]
fn outlook_asks_for_no_password_and_its_wait_can_be_left() {
    let mut s = fixture();
    s.mail.mailbox_mut().unwrap().status = Some(MailStatus::default());
    let mut rt = runtime(s);
    click(&mut rt, "mail-provider-outlook");
    assert!(rt.find("mail-login-password").is_none());
    // Without an address there is nothing to sign in as.
    click(&mut rt, "mail-microsoft");
    assert!(rt.state.mail.actions.is_empty());
    rt.state.mail.login.address = rune::TextEdit::new(" owner@outlook.example ");
    rt.frame(0.0);
    click(&mut rt, "mail-microsoft");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Microsoft { address, .. }) if address == "owner@outlook.example"
    ));

    rt.state.mail.actions.clear();
    rt.state.mail.busy = false;
    rt.state.mail.microsoft = Some(MicrosoftWait {
        scope: rt.state.mail.scope().unwrap(),
        url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
            .parse()
            .unwrap(),
        state: "attempt".into(),
        address: "owner@outlook.example".into(),
        next: std::time::Instant::now() + std::time::Duration::from_secs(60),
    });
    for _ in 0..2 {
        rt.frame(0.0);
        rt.settle_all();
    }
    assert!(rt.find("mail-microsoft").is_none());
    assert!(rt.find("mail-microsoft-open").is_some());
    click(&mut rt, "mail-microsoft-cancel");
    assert!(rt.state.mail.microsoft.is_none());
    assert!(rt.find("mail-microsoft").is_some());

    // A mailbox signed in at Microsoft signs in again there, whatever its domain.
    let mut s = fixture();
    s.mail.mailbox_mut().unwrap().status = Some(MailStatus {
        address: Some("owner@company.example".into()),
        protocol: "imap".into(),
        microsoft: true,
        ..Default::default()
    });
    begin_relogin(&mut s);
    assert_eq!(s.mail.login.provider, "outlook");
    assert_eq!(s.mail.login.address.text, "owner@company.example");
}
#[test]
fn carry_to_chat_only_queues_attachment_conversion_not_a_message() {
    let mut rt = runtime(fixture());
    click(&mut rt, "mail-to-chat");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::ToChat { .. })
    ));
    assert!(rt.state.actions.is_empty());
}
#[test]
fn bot_mailbox_switch_uses_grant_action_without_an_approval_override() {
    let mut s = fixture();
    s.mail.mailbox_mut().unwrap().status = Some(
        serde_json::from_value(json!({"address":"owner@example.invalid", "bots":[]})).unwrap(),
    );
    s.mail.settings_page = true;
    let mut rt = runtime(s);
    // Folded until asked for; open, every Bot has a row with its own switch.
    assert!(rt.find("mail-grant-chatbot").is_none());
    click(&mut rt, "mail-grants");
    click(&mut rt, "mail-grant-chatbot");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Grant { on: true, bot, .. }) if bot == "chatbot"
    ));
    assert!(rt.state.actions.is_empty());
    // Once the mailbox's own list names the Bot, its switch is on and takes it back.
    rt.state.mail.actions.clear();
    rt.state.mail.busy = false;
    let b = rt.state.mail.mailbox_mut().unwrap();
    b.status = Some(
        serde_json::from_value(json!({"address":"owner@example.invalid", "bots":["chatbot"]}))
            .unwrap(),
    );
    rt.frame(0.0);
    click(&mut rt, "mail-grant-chatbot");
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Grant { on: false, .. })
    ));
}
#[test]
fn empty_mail_grants() {
    let mut s = fixture();
    s.mail.settings_page = true;
    s.mail.mailbox_mut().unwrap().status.as_mut().unwrap().bots = Some(Vec::new());
    s.bots.clear();
    let mut rt = runtime(s);
    click(&mut rt, "mail-grants");
    let empty = tr("没有可用的 Bot");
    let shown = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(empty.as_str()))
    };
    assert!(shown(&rt));
    rt.update(|s, _| s.bots.push(json!({"id":"chatbot","name":"小助手"})));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("mail-grant-chatbot").is_some());
    assert!(!shown(&rt));
}
#[test]
fn missing_mailbox_grants_never_look_like_an_off_switch() {
    let mut s = fixture();
    s.mail.settings_page = true;
    s.mail.mailbox_mut().unwrap().status =
        Some(serde_json::from_value(json!({"address":"owner@example.invalid"})).unwrap());
    let mut rt = runtime(s);
    click(&mut rt, "mail-grants");
    assert!(rt.find("mail-grant-chatbot").is_none());
    assert!(rt.elements().iter().any(|e| {
        e.text.as_deref() == Some("请更新主服务器后查看和修改邮箱的 Bot 授权。")
    }));
    assert!(rt.state.mail.actions.is_empty());
    assert!(rt.state.actions.is_empty());
}
#[test]
fn every_folder_is_a_tab_or_waits_under_other_folders() {
    let folder = |name: &str, role: Option<&str>| Folder {
        name: name.into(),
        label: name.into(),
        role: role.map(str::to_owned),
    };
    let mut s = fixture();
    let b = s.mail.mailbox_mut().unwrap();
    b.folders = vec![
        folder("INBOX", Some("inbox")),
        folder("INBOX.Notes", None),
        folder("INBOX.sent-box", None),
        folder("INBOX.Junk", Some("junk")),
        folder("INBOX.Trash", Some("trash")),
    ];
    b.folder = "INBOX".into();
    b.letter = None;
    s.hooks = std::sync::Arc::new(crate::view::tests::SafeArea([62.0, 24.0]));
    let mut rt = runtime(s);
    // Junk and the two with names of their own are not tabs, so the menu holds them.
    assert!(rt.find("mail-folder-INBOX.Trash").is_some());
    assert!(rt.find("mail-folder-INBOX.sent-box").is_none());
    click(&mut rt, "mail-folders-more-mail-1");
    assert_eq!(rt.state.panel.as_deref(), Some(FOLDERS_MENU));
    for name in ["INBOX.Notes", "INBOX.sent-box", "INBOX.Junk"] {
        assert!(rt.find(&format!("mail-other-{name}")).is_some(), "{name}");
    }
    assert!(rt.find("mail-other-INBOX.Trash").is_none());
    // Pressed, one opens and the menu goes.
    click(&mut rt, "mail-other-INBOX.sent-box");
    assert_eq!(rt.state.panel, None);
    assert_eq!(rt.state.mail.mailbox().unwrap().folder, "INBOX.sent-box");
    // Carried from the menu up into the row of tabs, it is pinned there.
    rt.state.mail.actions.clear();
    rt.state.mail.busy = false;
    click(&mut rt, "mail-folders-more-mail-1");
    rt.frame(0.0);
    let (x, y) = rt.find("mail-other-INBOX.sent-box").unwrap();
    let (to_x, to_y) = rt.find("mail-folder-INBOX").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x - 40.0, y - 40.0);
    rt.frame(0.0);
    // Its chip is placed in the workbench, which starts inside the system bars.
    let (at, name) = rt.state.mail.folder_drag.clone().unwrap();
    assert_eq!(name, "sent-box");
    assert_eq!(
        at.map(f32::round),
        [x - 40.0 - 62.0, y - 40.0 - 24.0].map(f32::round)
    );
    rt.pointer_move(to_x + 30.0, to_y);
    rt.pointer_up(to_x + 30.0, to_y);
    rt.frame(0.0);
    assert_eq!(rt.state.mail.folder_drag, None);
    assert_eq!(rt.state.panel, None);
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Settings { settings, .. })
            if settings == &json!({"pins": ["INBOX.sent-box"]})
    ));
    let b = rt.state.mail.mailbox_mut().unwrap();
    b.status.as_mut().unwrap().pins = vec!["INBOX.sent-box".into()];
    let b = rt.state.mail.mailbox().unwrap();
    let tabs = tab_folders(b);
    assert_eq!(
        tabs.iter().map(|f| folder_title(f)).collect::<Vec<_>>(),
        ["收件箱", "回收站", "sent-box"]
    );
    assert_eq!(other_folders(b, &tabs).len(), 2);
}

fn docked_inbox() -> State {
    let mut s = fixture();
    s.panel = None;
    s.mail.card = None;
    s.bots = vec![json!({"id": "main", "main": true, "name": "Bot"})];
    s.selected = Some("main".into());
    s.backend_session = Some(1);
    let b = s.mail.mailbox_mut().unwrap();
    b.letter = None;
    b.folders.push(Folder {
        name: "Archive".into(),
        label: "Archive".into(),
        role: Some("archive".into()),
    });
    b.pages.insert(
        b.key(),
        Page {
            list: vec![
                Summary {
                    id: "1".into(),
                    from: Some("Alice <alice@example.com>".into()),
                    to: Some("me@example.com".into()),
                    subject: Some("Invoice #42".into()),
                    date: Some("2026-04-01T10:00:00Z".into()),
                    seen: Some(false),
                    flagged: Some(false),
                },
                Summary {
                    id: "2".into(),
                    from: Some("Bob <bob@example.com>".into()),
                    to: Some("me@example.com".into()),
                    subject: Some("Starred note".into()),
                    date: Some("2026-04-02T11:00:00Z".into()),
                    seen: Some(true),
                    flagged: Some(true),
                },
            ],
            more: false,
        },
    );
    s
}

fn detached_inbox() -> rune::Runtime<State> {
    let size = (1180.0, 800.0);
    let mut rt = rune::App::new(rune::AppSpec::new(
        "Workbench",
        size,
        docked_inbox,
        crate::view::view,
    ))
    .headless_runtime(size, Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(folders_anchor(&rt.state).is_some());
    rt.update(|s, tx| crate::view::island_dock::fixture_detach(s, "mail-1", tx));
    rt.frame(0.0);
    assert!(folders_anchor(&rt.state).is_some());
    rt
}

#[test]
fn detached_mail_html_follows_the_open_card() {
    let mut rt = detached_inbox();
    rt.state.mail.mailbox_mut().unwrap().letter = Some(Letter {
        id: "1".into(),
        html: true,
        ..Default::default()
    });
    open_card(&mut rt.state);
    let pages = crate::view::island_dock::requests(&rt.state);
    assert_eq!(pages.len(), usize::from(PAGES));
    if PAGES {
        assert_eq!(pages[0].0, "mail-1");
    }
    rt.state.panel = None;
    assert!(crate::view::island_dock::requests(&rt.state).is_empty());
}

#[test]
fn detached_mail_opens_a_separate_card() {
    let mut rt = detached_inbox();
    let key = rt.shared_window_keys()[0].to_owned();
    rt.with_window(&key, |w| click(w, "mail-write")).unwrap();
    rt.frame(0.0);
    assert_eq!(rt.state.mail.card.as_deref(), Some("mail-1"));
    assert!(rt.find("mail-card").is_none());
    assert!(rt.find("mail-widget-mail-1").is_none());
    let card = rt.state.popouts.panel().unwrap().key().to_owned();
    assert_ne!(key, card);
    rt.with_window(&card, |w| {
        w.frame(0.0);
        assert!(w.find("mail-card").is_some());
    })
    .unwrap();
}

#[test]
fn search_bar_submits_query_and_escape_or_clear_restores_folder() {
    let _guard = crate::desktop::TEXT_OVERLAY_TEST_LOCK.lock().unwrap();
    let mut rt = runtime(docked_inbox());
    rt.frame(0.0);
    assert!(rt.find("mail-search").is_some());
    assert!(rt.find("mail-search-clear").is_none());

    click(&mut rt, "mail-search/value/input");
    rt.ime(rune::Ime::Commit("invoice".into()));
    rt.frame(0.0);
    let [x, _, w, _] = rt.presented("mail-search").unwrap().0;
    let [cx, _, cw, _] = rt.presented("mail-search-clear").unwrap().0;
    assert!(
        cx >= x && cx + cw <= x + w,
        "clear stays in the search field"
    );

    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert_eq!(rt.state.mail.mailbox().unwrap().query, "invoice");
    assert!(matches!(
        rt.state.mail.actions.pop_front(),
        Some(MailAction::Refresh { q, loaded: 0, .. }) if q == "invoice"
    ));
    rt.state.mail.busy = false;

    // Empty search results render a dedicated empty state.
    let b = rt.state.mail.mailbox_mut().unwrap();
    let key = b.key();
    b.pages.insert(key, Page::default());
    rt.settle_all();
    rt.frame(0.0);
    let expected_empty = tr("没有找到匹配的邮件");
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref() == Some(expected_empty.as_str()))
    );

    // Escape clears the active search and refreshes back to the full folder.
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    assert_eq!(rt.state.mail.mailbox().unwrap().query, "");
    assert_eq!(rt.state.mail.mailbox().unwrap().search.text, "");
    assert!(matches!(
        rt.state.mail.actions.pop_front(),
        Some(MailAction::Refresh { q, loaded: 0, .. }) if q.is_empty()
    ));
    rt.state.mail.busy = false;
    rt.frame(0.0);

    // Clear button also clears active search and refreshes.
    click(&mut rt, "mail-search/value/input");
    rt.ime(rune::Ime::Commit("bob".into()));
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    rt.state.mail.actions.clear();
    rt.state.mail.busy = false;
    rt.frame(0.0);
    click(&mut rt, "mail-search-clear");
    assert_eq!(rt.state.mail.mailbox().unwrap().query, "");
    assert!(matches!(
        rt.state.mail.actions.pop_front(),
        Some(MailAction::Refresh { q, loaded: 0, .. }) if q.is_empty()
    ));
}

#[test]
fn letter_actions_ignore_the_list_selection() {
    let mut rt = runtime(docked_inbox());
    click(&mut rt, "mail-message-1");
    assert!(matches!(
        rt.state.mail.actions.pop_front(),
        Some(MailAction::Letter { id, .. }) if id == "1"
    ));
    rt.update(|s, _| {
        s.mail.busy = false;
        s.mail.mailbox_mut().unwrap().letter = Some(Letter {
            id: "1".into(),
            ..Default::default()
        });
    });
    click(&mut rt, "mail-select");
    click(&mut rt, "mail-message-2");
    assert!(rt.state.mail.mailbox().unwrap().selected.contains("2"));
    assert!(rt.find("mail-letter-1").is_some());

    // Both windows have a Delete key. Press the one in the reader.
    let [x, y, w, h] = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("mail-delete") && e.path.contains("mail-card/"))
        .unwrap()
        .rect;
    rt.pointer_down(x + w * 0.5, y + h * 0.5);
    rt.pointer_up(x + w * 0.5, y + h * 0.5);
    rt.frame(0.0);
    assert!(matches!(
        rt.state.mail.actions.pop_front(),
        Some(MailAction::Delete(intent)) if intent.ids == ["1"]
    ));

    for (key, expected) in [("mail-archive", "1"), ("mail-select-archive", "2")] {
        rt.update(|s, _| s.mail.busy = false);
        click(&mut rt, key);
        assert!(matches!(
            rt.state.mail.actions.pop_front(),
            Some(MailAction::Move { ids, to, .. }) if ids == [expected] && to == "Archive"
        ));
    }
}

#[test]
fn inbox_rows_follow_flag_changes_readiness_and_selection() {
    let mut rt = runtime(docked_inbox());
    rt.update(|s, _| s.ready = false);
    rt.frame(0.);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("mail-star-1") && e.disabled)
    );
    rt.update(|s, _| {
        s.ready = true;
        let b = s.mail.mailbox_mut().unwrap();
        let key = b.key();
        b.pages.get_mut(&key).unwrap().list[0].flagged = Some(true);
        b.list_revision += 1;
    });
    rt.frame(0.);
    click(&mut rt, "mail-star-1");
    assert!(matches!(rt.state.mail.actions.pop_front(),
        Some(MailAction::Mark { ids, flagged: Some(false), .. }) if ids == ["1"]));
    rt.update(|s, _| {
        s.mail.busy = false;
        s.mail.mailbox_mut().unwrap().selecting = true;
    });
    rt.frame(0.);
    assert!(rt.find("mail-star-1").is_none());
    click(&mut rt, "mail-message-1");
    assert!(rt.state.mail.mailbox().unwrap().selected.contains("1"));
}

#[test]
fn star_toggle_on_row_and_letter_and_starred_filter() {
    let mut rt = runtime(docked_inbox());
    rt.frame(0.0);

    // Starring row 1 preserves read state (`seen: None`).
    click(&mut rt, "mail-star-1");
    assert!(matches!(
        rt.state.mail.actions.pop_front(),
        Some(MailAction::Mark { ids, seen: None, flagged: Some(true), .. }) if ids == ["1"]
    ));
    rt.state.mail.busy = false;
    rt.frame(0.0);

    // Switching to the Starred filter shows only flagged rows from the folder.
    click(&mut rt, "mail-filter-Starred");
    assert_eq!(rt.state.mail.mailbox().unwrap().filter, Filter::Starred);
    assert!(rt.find("mail-message-1").is_none());
    assert!(rt.find("mail-message-2").is_some());

    // Switching back to All shows both rows again.
    click(&mut rt, "mail-filter-All");
    assert!(rt.find("mail-message-1").is_some());
    assert!(rt.find("mail-message-2").is_some());

    // Starred filter with 0 starred rows on page 1 still renders mail-older when page.more is true.
    let mut s_more = docked_inbox();
    {
        let b = s_more.mail.mailbox_mut().unwrap();
        let key = b.key();
        let page = b.pages.get_mut(&key).unwrap();
        for row in &mut page.list {
            row.flagged = Some(false);
        }
        page.more = true;
        b.filter = Filter::Starred;
    }
    let mut more_rt = runtime(s_more);
    more_rt.frame(0.0);
    assert!(more_rt.find("mail-older").is_some());
    let empty = tr("没有星标邮件");
    assert!(!words(&more_rt, "mail-workbench").contains(&empty));
    more_rt.frame(0.0);
    assert!(matches!(
        more_rt.state.mail.actions.pop_front(),
        Some(MailAction::List {
            skip: 2,
            filter: Filter::Starred,
            ..
        })
    ));
    more_rt.update(|s, _| {
        s.mail.busy = false;
        s.mail.error = Some("timeout".into());
    });
    more_rt.frame(0.0);
    assert!(more_rt.find("mail-older-retry").is_some());
    assert!(!words(&more_rt, "mail-workbench").contains(&empty));
    click(&mut more_rt, "mail-older-retry");
    assert!(matches!(
        more_rt.state.mail.actions.pop_front(),
        Some(MailAction::List { skip: 2, .. })
    ));
    more_rt.update(|s, _| {
        s.mail.busy = false;
        let b = s.mail.mailbox_mut().unwrap();
        let key = b.key();
        b.pages.get_mut(&key).unwrap().more = false;
    });
    more_rt.frame(0.0);
    assert!(words(&more_rt, "mail-workbench").contains(&empty));
    assert!(more_rt.find("mail-older").is_none());

    // Letter header also has a Star toggle that leaves `seen` untouched.
    let mut s = fixture();
    s.mail
        .mailbox_mut()
        .unwrap()
        .letter
        .as_mut()
        .unwrap()
        .flagged = Some(true);
    let mut card_rt = runtime(s);
    click(&mut card_rt, "mail-letter-star");
    assert!(matches!(
        card_rt.state.mail.actions.pop_front(),
        Some(MailAction::Mark { ids, seen: None, flagged: Some(false), .. }) if ids == ["1"]
    ));
}

#[test]
fn reply_all_and_forward_initialize_drafts_cleanly() {
    let mut s = fixture();
    let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    l.from = Some("Alice <alice@example.com>".into());
    l.reply_to = "Alice <alice@example.com>".into();
    l.to = vec![
        "owner@example.invalid".into(),
        "Bob <bob@example.com>".into(),
    ];
    l.cc = vec![
        "Carol <carol@example.com>".into(),
        "OWNER@EXAMPLE.INVALID".into(),
    ];
    l.subject = Some("Launch Plan".into());
    l.text = "See details.".into();
    l.message_id = Some("<msg-1@example.com>".into());
    let mut rt = runtime(s);
    assert!(rt.find("mail-letter-reply-all").is_some());
    assert!(rt.find("mail-letter-forward").is_some());

    // Reply-All populates sender + other To, excludes own mailbox address, and sets CC + quote.
    click(&mut rt, "mail-letter-reply-all");
    let draft = rt.state.mail.compose().expect("reply-all draft");
    assert_eq!(
        draft.to.text,
        "Alice <alice@example.com>, Bob <bob@example.com>"
    );
    assert_eq!(draft.cc.text, "Carol <carol@example.com>");
    assert_eq!(draft.subject.text, "Re: Launch Plan");
    assert_eq!(draft.reply_to.as_deref(), Some("1"));
    assert_eq!(draft.in_reply_to.as_deref(), Some("<msg-1@example.com>"));
    assert!(draft.text.text.contains("> See details."));

    // Forward opens with empty To, a `Fwd: ` subject and the letter's words to edit.
    rt.state.mail.drafts.clear();
    rt.state.mail.writing = false;
    rt.frame(0.0);
    click(&mut rt, "mail-letter-forward");
    let draft = rt.state.mail.compose().expect("forward draft");
    assert!(draft.to.text.is_empty());
    assert_eq!(draft.subject.text, "Fwd: Launch Plan");
    assert_eq!(
        draft.text.text,
        "\n\n---------- Forwarded message ---------\n\
         From: Alice <alice@example.com>\n\
         Subject: Launch Plan\n\
         To: owner@example.invalid, Bob <bob@example.com>\n\
         Cc: Carol <carol@example.com>, OWNER@EXAMPLE.INVALID\n\n\
         See details."
    );
    assert!(draft.forward.is_none());

    // Forward avoids duplicate `Fwd:` prefix, and single-recipient mail hides Reply-All.
    let mut s = fixture();
    let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    l.to = vec!["me@example.com".into()];
    l.cc.clear();
    l.subject = Some("Fwd: Already Forwarded".into());
    let mut single_rt = runtime(s);
    assert!(single_rt.find("mail-letter-reply-all").is_none());
    click(&mut single_rt, "mail-letter-forward");
    assert_eq!(
        single_rt.state.mail.compose().unwrap().subject.text,
        "Fwd: Already Forwarded"
    );
}

fn sign_in_elsewhere(s: &mut State) {
    let status = s.mail.mailbox_mut().unwrap().status.as_mut().unwrap();
    status.address = Some("other@example.invalid".into());
}

#[test]
fn a_forward_can_be_cut_down_until_only_words_are_left_for_another_account() {
    let mut s = fixture();
    let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    l.attachments = ["quote.pdf", "costs.pdf"]
        .map(|name| Part {
            name: name.into(),
            size: 120,
        })
        .into();
    let mut rt = runtime(s);
    click(&mut rt, "mail-letter-forward");
    assert!(
        words(&rt, "mail-editor")
            .iter()
            .any(|w| w.ends_with("你好。"))
    );
    assert!(!words(&rt, "mail-editor").contains(&tr("原来那封邮件和它的附件会附在后面")));
    let nodes = rt.accessibility_tree().nodes;
    for (key, name) in [
        ("mail-unattach-0", "quote.pdf"),
        ("mail-unattach-1", "costs.pdf"),
    ] {
        let (_, button) = nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some(key))
            .unwrap();
        let label = format!("{}, {name}", tr("移除附件"));
        assert_eq!(button.label(), Some(label.as_str()));
    }
    click(&mut rt, "mail-unattach-1");
    let files = words(&rt, "mail-draft-files");
    assert!(files.contains(&"quote.pdf".into()) && !files.contains(&"costs.pdf".into()));

    // In another account the same number is another letter.
    rt.update(|s, _| sign_in_elsewhere(s));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("mail-adopt-draft-account").is_none());
    let shown = words(&rt, "mail-compose-mail-1");
    assert!(
        shown.contains(&tr("邮件附件来自另一个邮箱账号，请重新打开原邮件。")),
        "{shown:?}"
    );
    click(&mut rt, "mail-unattach-0");
    click(&mut rt, "mail-adopt-draft-account");
    assert_eq!(
        rt.state.mail.compose().unwrap().account.as_deref(),
        Some("other@example.invalid")
    );
}

#[test]
fn a_forward_shows_what_goes_along_and_stays_with_its_account() {
    let mut s = fixture();
    let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    // Too long to quote here, so it goes whole.
    l.truncated = true;
    l.attachments.push(Part {
        name: "quote.pdf".into(),
        size: 120,
    });
    let mut rt = runtime(s);
    click(&mut rt, "mail-letter-forward");
    rt.update(|s, _| {
        s.mail
            .attach_space_file("guide.txt".into(), "guide.txt".into(), 1)
    });
    rt.settle_all();
    rt.frame(0.0);
    let shown = words(&rt, "mail-editor");
    assert!(
        shown.contains(&tr("原来那封邮件和它的附件会附在后面")),
        "{shown:?}"
    );
    let mut files = words(&rt, "mail-draft-files");
    files.retain(|word| word.contains('.'));
    assert_eq!(files, ["quote.pdf", "guide.txt"]);
    // Only what was added here can be taken out again.
    assert!(rt.find("mail-unattach-1").is_none());
    click(&mut rt, "mail-unattach-0");
    assert_eq!(rt.state.mail.compose().unwrap().files.len(), 0);
    assert!(words(&rt, "mail-draft-files").contains(&"quote.pdf".into()));

    // In another account the same number is another letter.
    rt.update(|s, _| sign_in_elsewhere(s));
    rt.settle_all();
    rt.frame(0.0);
    assert!(rt.find("mail-adopt-draft-account").is_none());
    let shown = words(&rt, "mail-compose-mail-1");
    assert!(
        shown.contains(&tr("邮件附件来自另一个邮箱账号，请重新打开原邮件。")),
        "{shown:?}"
    );
    // A reply or a saved draft can go from there, as a letter of its own.
    let mut s = fixture();
    s.mail.reply().unwrap();
    let draft = s.mail.compose_mut().unwrap();
    draft.draft = Some("9".into());
    draft.in_reply_to = Some("<one@example.invalid>".into());
    sign_in_elsewhere(&mut s);
    let mut rt = runtime(s);
    click(&mut rt, "mail-adopt-draft-account");
    let draft = rt.state.mail.compose().unwrap().data();
    assert_eq!(draft.account.as_deref(), Some("other@example.invalid"));
    assert_eq!((draft.reply_to, draft.draft), (None, None));
    assert_eq!(draft.in_reply_to.as_deref(), Some("<one@example.invalid>"));
}

#[test]
fn mail_menu_keeps_its_folder() {
    for changed in [false, true] {
        let mut rt = runtime(docked_inbox());
        let (x, y) = rt.find("mail-message-1").unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.);
        assert!(rt.find("context-item-0").is_some());
        if changed {
            rt.update(|s, _| {
                s.mail.folder("Trash".into());
                s.mail.actions.clear();
                s.mail.busy = false;
                let b = s.mail.mailbox_mut().unwrap();
                b.pages.insert(
                    b.key(),
                    Page {
                        list: vec![Summary {
                            id: "1".into(),
                            subject: Some("Different letter".into()),
                            seen: Some(false),
                            ..Default::default()
                        }],
                        more: false,
                    },
                );
            });
        }
        click(&mut rt, "context-item-0");
        if changed {
            assert!(rt.state.mail.actions.is_empty());
        } else {
            assert!(matches!(
                rt.state.mail.actions.front(),
                Some(MailAction::Mark { scope, ids, .. })
                    if scope.folder == "INBOX" && ids.as_slice() == ["1"]
            ));
        }
    }
}

#[test]
fn row_context_menu_and_multiselect_actions() {
    let mut s = docked_inbox();
    let unread_labels: Vec<&str> = menu_items(&s, "mail-1", "1")
        .into_iter()
        .map(|(label, _, _)| label)
        .collect();
    assert_eq!(
        unread_labels,
        ["标为已读", "标星", "归档", "引用到对话", "删除"]
    );

    let read_starred_labels: Vec<&str> = menu_items(&s, "mail-1", "2")
        .into_iter()
        .map(|(label, _, _)| label)
        .collect();
    assert_eq!(
        read_starred_labels,
        ["标为未读", "取消标星", "归档", "引用到对话", "删除"]
    );

    // POP3 mailboxes omit read/unread, star, and archive actions.
    let mut pop_state = docked_inbox();
    pop_state
        .mail
        .mailbox_mut()
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .protocol = "pop".into();
    let pop_labels: Vec<&str> = menu_items(&pop_state, "mail-1", "1")
        .into_iter()
        .map(|(label, _, _)| label)
        .collect();
    assert_eq!(pop_labels, ["引用到对话", "彻底删除"]);

    // quote_mails_to_chat must not match a same-UID summary from another folder.
    let mut cross_folder = docked_inbox();
    {
        let b = cross_folder.mail.mailbox_mut().unwrap();
        b.pages.insert(
            "Sent\0All\0".into(),
            Page {
                list: vec![Summary {
                    id: "99".into(),
                    from: Some("Other <other@example.com>".into()),
                    subject: Some("Secret Sent Subject".into()),
                    ..Default::default()
                }],
                more: false,
            },
        );
    }
    quote_mails_to_chat(&mut cross_folder, "mail-1", &["99".into()]);
    let cf_scope = cross_folder.composition_scope().unwrap();
    let cf_reply = cross_folder
        .composition
        .references(&cf_scope.conversation)
        .reply
        .expect("staged fallback quote");
    assert!(!cf_reply.text.contains("Secret Sent Subject"));

    let (_, enabled, quote_pick) = menu_items(&s, "mail-1", "1")
        .into_iter()
        .find(|(label, _, _)| *label == "引用到对话")
        .unwrap();
    assert!(enabled);
    let mut tx = rune::Tx::default();
    quote_pick(&mut s, &mut tx);
    let scope = s.composition_scope().unwrap();
    let reply = s
        .composition
        .references(&scope.conversation)
        .reply
        .expect("staged quote");
    assert!(reply.text.contains("Invoice #42"));
    assert!(reply.text.contains("Alice"));

    // Multi-select header exposes cancel, select-all, read/unread, star, archive, delete, and quote to chat.
    let b = s.mail.mailbox_mut().unwrap();
    b.selecting = true;
    b.selected.insert("1".into());
    let mut rt = runtime(s);
    rt.frame(0.0);
    for key in [
        "mail-select-cancel",
        "mail-select-all",
        "mail-mark-true",
        "mail-mark-false",
        "mail-mark-star",
        "mail-select-archive",
        "mail-delete",
        "mail-select-to-chat",
        "mail-minimize",
    ] {
        assert!(rt.find(key).is_some(), "missing {key}");
    }
    click(&mut rt, "mail-mark-false");
    assert!(matches!(
        rt.state.mail.actions.pop_front(),
        Some(MailAction::Mark { ids, seen: Some(false), flagged: None, .. }) if ids == ["1"]
    ));
    rt.state.mail.busy = false;
    rt.frame(0.0);
    click(&mut rt, "mail-select-archive");
    assert!(matches!(
        rt.state.mail.actions.pop_front(),
        Some(MailAction::Move { ids, to, .. }) if ids == ["1"] && to == "Archive"
    ));
}

#[test]
fn letter_fields_share_one_card_and_end_before_the_message() {
    let mut s = fixture();
    let letter = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    letter.to = vec!["team@example.invalid".into()];
    letter.cc = vec!["support@example.invalid".into()];
    let rt = runtime(s);
    let [left, top, width, height] = rt.presented("mail-envelope").unwrap().0;
    let mut last = top;
    for key in ["mail-head", "mail-from", "mail-to", "mail-cc"] {
        let [x, y, w, h] = rt.presented(key).unwrap().0;
        assert!(
            x > left && x + w < left + width && y >= last && y + h <= top + height,
            "{key}"
        );
        last = y + h;
    }
    assert!(rt.presented("mail-letter").unwrap().0[1] >= top + height);
}

#[test]
fn the_message_and_quoted_original_share_one_aligned_reading_card() {
    for width in [320.0, 640.0] {
        let mut s = fixture();
        let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
        l.text = "New message\n\n> Original message".into();
        l.attachments.push(Part {
            name: "report.pdf".into(),
            size: 120,
        });
        let mut rt = card_runtime(s, (width, 600.0));
        for step in 0..=2 {
            if step != 0 {
                click(&mut rt, "mail-toggle-quote");
            }
            let elements = rt.elements();
            let get = |key| {
                elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap()
            };
            let body = get("mail-reading-card");
            assert_eq!(body.radius, crate::theme::radius::MD);
            assert_eq!(body.fill, get("mail-envelope").fill);
            let [left, top, w, h] = body.rect;
            let end = left + w;
            for key in ["mail-envelope", "mail-letter-footer"] {
                let [x, _, width, _] = get(key).rect;
                assert_eq!((x, width), (left, w), "{key}");
            }
            assert_eq!(get("mail-card-title").rect[0], left);
            let [x, _, w, _] = get("mail-card-close").rect;
            assert_eq!(x + w, end);
            let [x, y, w, height] = get("mail-toggle-quote").rect;
            assert!(x > left && x + w < end && y > top && y + height < top + h);
            for line in elements
                .iter()
                .filter(|e| e.path.starts_with(&body.path) && e.text.is_some() && e.opacity > 0.0)
            {
                let [x, y, w, height] = line.rect;
                assert!(
                    x > left && x + w < end && y > top && y + height < top + h,
                    "outside reading card: {:?}",
                    line.text
                );
            }
            let files = get("mail-attachments");
            assert!(files.path.starts_with(&body.path));
            assert_eq!(files.radius, 0.0);
            let [fx, fy, fw, fh] = files.rect;
            let [tx, ty, tw, th] = get("mail-letter").rect;
            assert_eq!((fx, fw), (tx, tw));
            let [sx, sy, sw, sh] = get("mail-attachment-divider").rect;
            assert_eq!((sx, sw), (tx, tw));
            assert!(ty + th <= sy + 0.01 && sy + sh <= fy + 0.01 && fy + fh <= top + h + 0.01);
            assert!(get("mail-download-part-0").path.starts_with(&files.path));
            assert!(get("mail-save-part-0").path.starts_with(&files.path));
            let content = words(&rt, "mail-letter").join(" ");
            assert!(content.contains("New message"));
            assert_eq!(content.contains("Original message"), step == 1);
        }
    }
}

#[test]
fn long_mail_scrolls_to_the_last_attachment_with_the_footer_fixed() {
    let mut s = fixture();
    let l = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    l.text = format!("{}\n> Previous reply", "A line of text.\n".repeat(48));
    l.attachments.push(Part {
        name: "report.pdf".into(),
        size: 120,
    });
    let mut rt = card_runtime(s, (320.0, 440.0));
    let footer = rt.presented("mail-letter-footer").unwrap().0;
    assert!(rt.presented("mail-attachments").unwrap().0[1] > footer[1]);
    rt.wheel(100.0, 200.0, -2000.0);
    rt.settle_all();
    rt.frame(0.0);
    click(&mut rt, "mail-toggle-quote");
    rt.wheel(100.0, 200.0, -2000.0);
    rt.settle_all();
    rt.frame(0.0);
    let [_, top, _, height] = rt.presented("mail-letter").unwrap().0;
    let [_, files, _, h] = rt.presented("mail-attachments").unwrap().0;
    assert!(
        words(&rt, "mail-letter")
            .join(" ")
            .contains("Previous reply")
    );
    assert!(
        top < 0.0 && top + height < files && files + h < footer[1],
        "body {top}+{height}, files {files}+{h}, footer {footer:?}"
    );
    assert_eq!(rt.presented("mail-letter-footer").unwrap().0, footer);
}

#[test]
fn attachment_only_mail_has_no_empty_body_card() {
    let mut s = fixture();
    let letter = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    letter.text = "  \n".into();
    letter.attachments.push(Part {
        name: "report.pdf".into(),
        size: 120,
    });
    let rt = runtime(s);
    assert!(rt.find("mail-reading-card").is_some());
    assert!(rt.find("mail-letter").is_none());
    assert!(rt.find("mail-attachment-divider").is_none());
    assert!(rt.find("mail-attachments").is_some());
}

#[test]
fn reading_card_only_divides_present_sections_and_preserves_attachment_order() {
    for text in ["", "A message", "> Quoted message"] {
        for count in [0, 1, 3] {
            let mut s = fixture();
            let letter = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
            letter.text = text.into();
            letter.attachments = (0..count)
                .map(|i| Part {
                    name: format!("report-{i}.pdf"),
                    size: 120,
                })
                .collect();
            let mut rt = card_runtime(s, (320.0, 600.0));
            let has_body = !text.is_empty();
            assert_eq!(
                rt.find("mail-reading-card").is_some(),
                has_body || count != 0
            );
            assert_eq!(rt.find("mail-letter").is_some(), has_body);
            assert_eq!(rt.find("mail-attachments").is_some(), count != 0);
            assert_eq!(
                rt.find("mail-attachment-divider").is_some(),
                has_body && count != 0
            );
            if count == 3 {
                let [_, y, _, h] = rt.presented("mail-attachments").unwrap().0;
                let mut last = y;
                for i in 0..count {
                    let [_, top, _, height] =
                        rt.presented(&format!("mail-save-part-{i}")).unwrap().0;
                    assert!(top >= last && top + height <= y + h);
                    last = top + height;
                }
                click(&mut rt, "mail-save-part-2");
                assert!(matches!(
                    rt.state.mail.actions.front(),
                    Some(MailAction::SaveAttachment { id, index: 2, .. }) if id == "1"
                ));
            }
        }
    }
}

#[test]
fn attachment_actions_name_the_file() {
    let mut s = fixture();
    let letter = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    let names = ["report.pdf", "notes.txt"];
    letter.attachments = names
        .map(|name| Part {
            name: name.into(),
            size: 120,
        })
        .into();
    let rt = card_runtime(s, (320.0, 600.0));
    let nodes = rt.accessibility_tree().nodes;
    for (index, name) in names.iter().enumerate() {
        for (action, label) in [("download", "下载到这台设备"), ("save", "存到主服务器")]
        {
            let key = format!("mail-{action}-part-{index}");
            let (_, button) = nodes
                .iter()
                .find(|(_, node)| node.author_id() == Some(key.as_str()))
                .unwrap();
            let expected = format!("{}, {name}", tr(label));
            assert_eq!(button.label(), Some(expected.as_str()), "{key}");
        }
    }
}

#[test]
fn saved_letters_share_the_envelope_without_live_mail_controls() {
    let mut s = fixture();
    let letter = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
    letter.attachments.push(Part {
        name: "report.pdf".into(),
        size: 120,
    });
    let mut rt = Runtime::new(
        s,
        |s: &State, _| {
            let letter = s.mail.mailbox().unwrap().letter.as_ref().unwrap();
            chat_letter(letter, &s.language, false, &Kit::neutral(false))
        },
        (374.0, 530.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("mail-envelope").is_some());
    assert!(rt.find("mail-from").is_some());
    assert!(rt.find("mail-cc").is_none());
    assert!(rt.find("mail-letter-star").is_none());
    let body = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("mail-reading-card"))
        .unwrap();
    assert_eq!(body.radius, crate::theme::radius::MD);
    assert!(
        words(&rt, "mail-reading-card")
            .join(" ")
            .contains("report.pdf")
    );
    assert!(rt.find("mail-attachment-divider").is_some());
    assert!(rt.find("mail-download-part-0").is_none());
    assert!(rt.find("mail-save-part-0").is_none());
}

#[test]
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn long_lists_leave_the_native_message_visible_in_a_narrow_card() {
    for size in [(380.0, 594.0), (320.0, 440.0)] {
        let mut s = fixture();
        let letter = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
        letter.html = true;
        letter.subject = Some("Account changes on the current device".into());
        letter.to = (0..26)
            .map(|i| format!("recipient-{i}@example.invalid"))
            .collect();
        letter.cc = vec!["cc@example.invalid".into()];
        letter.attachments = (0..16)
            .map(|i| Part {
                name: format!("report-{i}.pdf"),
                size: 100,
            })
            .collect();
        let rt = card_runtime(s, size);
        let [_, y, _, h] = rt.presented("mail-envelope").unwrap().0;
        let [left, top, width, height] = rt.presented("content-slot").unwrap().0;
        let [_, bottom, _, ah] = rt.presented("mail-attachments").unwrap().0;
        let [x, y0, w, h0] = rt.presented("mail-reading-card").unwrap().0;
        assert!(
            left > x && left + width < x + w && top > y0 && bottom + ah <= y0 + h0 + 0.01,
            "{size:?} card ({x},{y0}) {w}x{h0}, body ({left},{top}) {width}x{height}, files {bottom} + {ah}, header {y} + {h}"
        );
        assert!(
            y + h <= top
                && top + height <= bottom
                && height >= 80.0
                && bottom + ah <= rt.presented("mail-letter-footer").unwrap().0[1],
            "header {y} + {h}, body {top} + {height}, files {bottom} + {ah}"
        );
    }
}

#[test]
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn a_letter_laid_out_whole_does_not_say_it_was_cut() {
    let cut = tr("邮件正文过长，当前只显示部分内容。");
    for html in [true, false] {
        let mut s = fixture();
        let letter = s.mail.mailbox_mut().unwrap().letter.as_mut().unwrap();
        // Only the plain words were cut. The page has them all.
        letter.truncated = true;
        letter.html = html;
        let rt = runtime(s);
        assert_eq!(rt.find("content-slot").is_some(), html);
        assert_eq!(words(&rt, "mail-letter").contains(&cut), !html);
    }
}

#[test]
fn static_mail_head_renders_no_hover_fill() {
    let mut rt = runtime(fixture());
    let rect = rt.presented("mail-head").expect("mail-head").0;
    let head_fills = |rt: &Runtime<State>| {
        rt.instances
            .iter()
            .filter(|inst| {
                let [x, y, w, h] = inst.rect;
                inst.params[1] == 0.0
                    && inst.fill[3] > 0.01
                    && (x - rect[0]).abs() < 1.0
                    && (y - rect[1]).abs() < 1.0
                    && (w - rect[2]).abs() < 1.0
                    && (h - rect[3]).abs() < 1.0
            })
            .count()
    };
    let before = head_fills(&rt);
    rt.pointer_move(rect[0] + 16.0, rect[1] + rect[3] * 0.5);
    for _ in 0..8 {
        rt.frame(0.05);
    }
    assert_eq!(
        head_fills(&rt),
        before,
        "static mail-head must not gain a hover fill under the pointer"
    );
}

#[test]
fn settings_offer_only_folders_that_can_become_tabs() {
    let mut s = fixture();
    s.mail.settings_page = true;
    let rt = runtime(s);
    for role in ["sent", "trash", "archive"] {
        assert!(rt.find(&format!("mail-role-{role}")).is_some(), "{role}");
    }
    // Drafts and junk never become tabs, so a box for them would change nothing.
    for role in ["drafts", "junk"] {
        assert!(rt.find(&format!("mail-role-{role}")).is_none(), "{role}");
    }
    // Save sits under the name and signature it saves, above the boxes that save themselves.
    let save = rt.presented("mail-save-settings").unwrap().0;
    let sent = rt.presented("mail-role-sent").unwrap().0;
    assert!(
        save[1] < sent[1],
        "save {save:?} below the folder boxes {sent:?}"
    );
}

#[test]
fn bulk_actions_wrap_inside_a_narrow_widget() {
    const WIDE: f32 = 244.0;
    fn narrow(s: &State, _: &mut Cx<State>) -> El {
        let k = Kit::neutral(false);
        let id = s.mail.current.clone().unwrap_or_default();
        el().size(1200.0, 2000.0)
            .child(widget(s, &k, &id, [WIDE, 2000.0]).w(WIDE).h(2000.0))
    }
    let mut s = docked_inbox();
    let b = s.mail.mailbox_mut().unwrap();
    b.selecting = true;
    b.selected.insert("1".into());
    let mut rt = Runtime::new(s, narrow, (1200.0, 2000.0), Env::new(false, 1.0));
    for _ in 0..4 {
        rt.frame(0.0);
    }
    rt.settle_all();
    rt.frame(0.0);
    for key in ["mail-delete", "mail-select-to-chat"] {
        let rect = rt
            .presented(key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .0;
        assert!(
            rect[0] + rect[2] <= WIDE + 0.5,
            "{key} runs past the widget: {rect:?}"
        );
    }
}

#[test]
fn a_letter_date_is_written_in_the_owner_language() {
    let full = |language| when(Some("2026-11-09T12:00:00Z"), language, true);
    assert!(full("zh").starts_with("2026年11月"), "{}", full("zh"));
    assert!(full("en").starts_with("November "), "{}", full("en"));
}

#[test]
fn refreshing_the_inbox_keeps_the_draft_keyboard() {
    let mut s = fixture();
    s.mail.reply().unwrap();
    let mut rt = runtime(s);
    click(&mut rt, "mail-show-cc");
    rt.ime(rune::Ime::Commit("start".into()));
    rt.frame(0.);
    rt.update(|s, _| {
        s.mail.refocused();
        s.mail.refresh_changed("mail-1");
    });
    rt.frame(0.);
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Refresh { .. })
    ));
    rt.ime(rune::Ime::Commit(" end".into()));
    rt.frame(0.);
    assert_eq!(rt.state.mail.compose().unwrap().cc.text, "start end");
}

#[test]
fn a_removed_mailbox_dismisses_its_open_letter() {
    let mut s = fixture();
    assert!(!card_done(&s));
    crate::view::connector_widget::replace_islands(&mut s, vec![]);
    assert!(card_done(&s));
}

#[test]
fn mail_selection_has_one_checkbox_per_row() {
    use rune::a11y::{Role, Toggled};

    let mut rt = runtime(docked_inbox());
    rt.set_full_keyboard_access(true);
    click(&mut rt, "mail-select");
    rt.update(|_, tx| tx.focus("mail-message-1", true));
    rt.frame(0.);
    let checked = |rt: &Runtime<State>| {
        let nodes = rt.accessibility_tree().nodes;
        let (_, row) = nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some("mail-message-1"))
            .unwrap();
        assert_eq!(row.role(), Role::CheckBox);
        row.toggled()
    };
    assert_eq!(checked(&rt), Some(Toggled::False));
    rt.key(rune::KeyEvent {
        key: rune::Key::Text(" ".into()),
        mods: rune::Mods::default(),
    });
    rt.frame(0.);
    assert!(rt.state.mail.mailbox().unwrap().selected.contains("1"));
    assert_eq!(checked(&rt), Some(Toggled::True));
    rt.key(rune::KeyEvent {
        key: rune::Key::Tab,
        mods: rune::Mods::default(),
    });
    rt.frame(0.);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("mail-message-2") && e.focused)
    );
}

#[test]
fn a_keyboard_star_keeps_its_place_while_marking() {
    let mut rt = runtime(docked_inbox());
    rt.set_full_keyboard_access(true);
    rt.update(|_, tx| tx.focus("mail-star-1", true));
    rt.frame(0.);
    let focused = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .any(|el| el.key.as_deref() == Some("mail-star-1") && el.focused)
    };
    let space = |rt: &mut Runtime<State>| {
        rt.key(rune::KeyEvent {
            key: rune::Key::Text(" ".into()),
            mods: rune::Mods::default(),
        });
        rt.frame(0.);
    };
    assert!(focused(&rt), "before marking");
    space(&mut rt);
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::Mark { .. })
    ));
    assert!(focused(&rt), "during marking");
    space(&mut rt);
    assert!(rt.state.mail.card.is_none());
    assert_eq!(rt.state.mail.actions.len(), 1);
}

#[test]
fn settings_toggles_send_targeted_patches_and_trim_sender_name() {
    let mut s = fixture();
    s.mail.settings_page = true;
    {
        let b = s.mail.mailbox_mut().unwrap();
        b.name = rune::TextEdit::new("  Unsaved Sender  ");
        b.signature = rune::TextEdit::new("Unsaved Sig");
    }
    let mut rt = runtime(s);
    click(&mut rt, "mail-unread-only");
    match rt.state.mail.actions.pop_front() {
        Some(MailAction::Settings { settings, .. }) => {
            assert_eq!(settings, json!({"unread_only": true}));
        }
        _ => panic!("expected targeted unread_only patch"),
    }
    rt.state.mail.busy = false;
    rt.frame(0.0);
    click(&mut rt, "mail-role-sent");
    match rt.state.mail.actions.pop_front() {
        Some(MailAction::Settings { settings, .. }) => {
            assert!(settings.get("folders").is_some());
            assert!(settings.get("name").is_none());
            assert!(settings.get("signature").is_none());
        }
        _ => panic!("expected targeted folders patch"),
    }
    rt.state.mail.busy = false;
    rt.frame(0.0);
    // Saving profile trims sender name and keeps only profile fields.
    click(&mut rt, "mail-save-settings");
    match rt.state.mail.actions.pop_front() {
        Some(MailAction::Settings { settings, .. }) => {
            assert_eq!(
                settings,
                json!({"name": "Unsaved Sender", "signature": "Unsaved Sig"})
            );
        }
        _ => panic!("expected trimmed profile patch"),
    }
}

#[test]
fn settings_add_clears_stale_relogin_and_gmail_offers_app_password_fallback() {
    let mut s = fixture();
    s.mail.settings_page = true;
    {
        let b = s.mail.mailbox_mut().unwrap();
        b.relogin = true;
        b.status.as_mut().unwrap().google = true;
    }
    let mut rt = runtime(s);
    click(&mut rt, "mail-settings-add");
    assert!(!rt.state.mail.boxes["mail-1"].relogin);
    assert!(matches!(
        rt.state.mail.actions.front(),
        Some(MailAction::CreateMailbox { settings: true })
    ));

    // Gmail with a linked Google account still lets the owner switch to an app password.
    let mut s = fixture();
    s.mail.mailbox_mut().unwrap().status = Some(MailStatus {
        google: true,
        ..Default::default()
    });
    s.mail.login.provider = "gmail".into();
    let mut rt = runtime(s);
    assert!(rt.find("mail-google").is_some());
    assert!(rt.find("mail-login-password").is_none());
    click(&mut rt, "mail-gmail-app-password");
    assert!(rt.state.mail.login.gmail_password);
    assert!(rt.find("mail-login-password").is_some());
    assert!(rt.find("mail-gmail-use-google").is_some());
    click(&mut rt, "mail-gmail-use-google");
    assert!(!rt.state.mail.login.gmail_password);
    assert!(rt.find("mail-google").is_some());
}
