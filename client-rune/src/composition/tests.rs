use super::*;
fn scope() -> Scope {
    Scope::new(4, "alpha", None)
}
fn widget() -> WidgetMention {
    WidgetMention {
        id: "widget".into(),
        name: "日历".into(),
    }
}
fn mentioned() -> Mentions {
    Mentions {
        model: Some(ModelMention {
            provider: "codex".into(),
            vendor: None,
            model: "gpt-current".into(),
        }),
        plugins: Some(vec!["github".into()]),
        widgets: Some(vec![widget()]),
    }
}
fn reply() -> MessageReply {
    MessageReply::quote(12, ReplyFrom::Bot, "**已完成**\n 下一步", Some("甲".into())).unwrap()
}
fn refs() -> References {
    References {
        mentions: Some(mentioned()),
        reply: Some(reply()),
    }
}
fn snapshot() -> SendSnapshot {
    SendSnapshot::capture(
        scope(),
        "  中文消息 \n",
        &["file-a".into()],
        refs(),
        ReferenceVersion::default(),
    )
    .unwrap()
}

struct Catalog {
    scope: Scope,
    bot: Value,
    providers: Vec<Value>,
    vendors: Vec<Value>,
    connectors: Vec<Value>,
    islands: Vec<Value>,
    people: Vec<Value>,
}
impl Catalog {
    fn new() -> Self {
        Self {
            scope: scope(),
            bot: json!({"id":"alpha","provider":"codex","vendor":null,"model":"hidden-current","project":"/isolated/workspace","connectors":["github"]}),
            providers: vec![
                json!({"id":"codex","models":[{"id":null,"name":"默认"},{"id":"gpt-current","name":"GPT"},{"id":"hidden-current","name":"Current"},{"id":"hidden-other","name":"Other"}],"hidden":["hidden-current","hidden-other"]}),
                json!({"id":"claude","models":[{"id":"other-cli","name":"Other CLI"}]}),
            ],
            vendors: vec![
                json!({"id":"vendor-a","engine":"codex","models":[{"id":"vendor-model","name":"Vendor model"}],"hidden":[]}),
            ],
            connectors: vec![
                json!({"id":"github","name":"GitHub","status":"connected","secret":"never-copy"}),
                json!({"id":"slack","name":"Slack","status":"connected"}),
                json!({"id":"mail","name":"Email","status":"configured_unverified"}),
            ],
            islands: vec![json!({"id":"widget","name":"日历","data":{"secret":"never-copy"}})],
            people: vec![
                json!({"id":"member-a","name":"甲"}),
                json!({"id":"member-b","name":"乙"}),
            ],
        }
    }
    fn context<'a>(&'a self, mentions: Option<&'a Mentions>, room: bool) -> MentionContext<'a> {
        MentionContext {
            scope: &self.scope,
            bot: &self.bot,
            people: room.then_some(self.people.as_slice()),
            providers: &self.providers,
            vendors: &self.vendors,
            company_models: false,
            connectors: &self.connectors,
            islands: &self.islands,
            mentions,
            files_enabled: true,
        }
    }
}

#[test]
fn mention_boundaries_follow_web_for_chinese_fullwidth_and_real_caret() {
    let s = scope();
    for text in [
        "@",
        "＠",
        "请@模型",
        "中文＠GPT",
        "𠀀@model",
        "，@a",
        "（＠a",
        "a @x",
        "a:\u{feff}@z",
    ] {
        assert!(trigger(text, None, &s).is_some(), "{text}");
    }
    for text in [
        "mail@example.com",
        "x@",
        "1＠x",
        "🙂@x",
        ")@x",
        "[x]@x",
        "\"@x",
        "@@x",
        "＠＠x",
        "@two words",
    ] {
        assert!(trigger(text, None, &s).is_none(), "{text}");
    }
    let text = "甲 ＠GPT 后面的文字";
    let end = "甲 ＠GPT".len();
    let called = trigger(text, Some(Selection { start: end, end }), &s).unwrap();
    assert_eq!(called.marker, '＠');
    assert_eq!(called.query, "gpt");
    assert_eq!(&text[called.start..called.end], "＠GPT");
    assert!(trigger(text, Some(Selection { start: 0, end }), &s).is_none());
    assert!(trigger("中@", Some(Selection { start: 1, end: 1 }), &s).is_none());
}
#[test]
fn dismissed_picker_is_per_exact_trigger_and_scope_and_resets_after_plain_text() {
    let s = scope();
    let mut picker = Picker::default();
    let called = picker.observe("@x", None, &s, true).unwrap();
    picker.active = 5;
    picker.dismiss(&called);
    assert!(picker.observe("@x", None, &s, true).is_none());
    assert!(picker.observe("@xy", None, &s, true).is_some());
    assert_eq!(picker.active, 0);
    picker.move_active(false, 3);
    assert_eq!(picker.active, 2);
    picker.move_active(true, 3);
    assert_eq!(picker.active, 0);
    picker.open_folder("folder".into());
    assert!(picker.observe("plain", None, &s, true).is_none());
    assert!(picker.folder.is_none());
    assert!(picker.observe("@x", None, &s, true).is_some());
    picker.dismiss(&called);
    assert!(
        picker
            .observe("@x", None, &Scope::new(4, "alpha", Some("other")), true)
            .is_some()
    );
    assert!(picker.observe("@x", None, &s, false).is_none());
}
#[test]
fn direct_candidates_are_ordered_and_confined_to_current_source_and_permissions() {
    let mut c = Catalog::new();
    c.islands.push(
        json!({"id":"team-github-shared","kind":"team-github","name":"GitHub","read_only":true}),
    );
    let called = trigger("@", None, &c.scope).unwrap();
    let rows = choices(&called, &c.context(None, false), None, None);
    let ids = rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>();
    assert_eq!(
        ids,
        vec![
            "files",
            "model:gpt-current",
            "model:hidden-current",
            "plugin:github",
            "widget:widget"
        ]
    );
    let data = format!("{rows:?}");
    assert!(!data.contains("never-copy"));
    assert!(!data.contains("other-cli"));
    c.bot["vendor"] = "vendor-a".into();
    let rows = choices(&called, &c.context(None, false), None, None);
    assert!(rows.iter().any(|row| row.id == "model:vendor-model"));
    assert!(!rows.iter().any(|row| row.id == "model:gpt-current"));
    assert!(
        matches!(&rows.iter().find(|row|row.id=="model:vendor-model").unwrap().kind,ChoiceKind::Model(ModelMention{vendor:Some(id),..})if id=="vendor-a")
    );
}
#[test]
fn mention_model_availability() {
    let mut c = Catalog::new();
    let called = trigger("@models", None, &c.scope).unwrap();
    let options = |c: &Catalog| {
        choices(&called, &c.context(None, false), None, None)
            .into_iter()
            .map(|row| (row.id, row.title))
            .collect::<Vec<_>>()
    };
    c.bot["vendor"] = json!("local");
    c.vendors = vec![json!({
        "id":"local","engine":"codex","key_optional":true,"has_key":false,
        "models":[{"id":"local-a","name":" "},{"id":"bad id"}],"error":"offline"
    })];
    assert!(options(&c).is_empty());
    c.vendors[0]["error"] = Value::Null;
    assert_eq!(
        options(&c),
        vec![("model:local-a".to_owned(), "local-a".to_owned())]
    );

    c.bot["vendor"] = json!("google");
    c.bot["provider"] = json!("gemini");
    c.bot["model"] = json!("google/current");
    c.vendors = vec![json!({
        "id":"google","engine":"gemini","hidden":["current","google/other"],
        "models":[{"id":"current"},{"id":"other"},{"id":"visible","name":"Visible"}]
    })];
    assert_eq!(
        options(&c),
        vec![
            ("model:current".to_owned(), "current".to_owned()),
            ("model:visible".to_owned(), "Visible".to_owned())
        ]
    );
}

#[test]
fn room_members_everyone_and_widgets_do_not_enable_models_plugins_or_files() {
    let c = Catalog::new();
    let called = trigger("@", None, &c.scope).unwrap();
    let rows = choices(&called, &c.context(None, true), None, None);
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        vec![
            "bot:member-a",
            "bot:member-b",
            "bot:everyone",
            "widget:widget"
        ]
    );
    let picked = pick(&c.scope, &called, &rows[0], "@", None).unwrap();
    assert_eq!(picked.draft, "@甲 ");
    assert_eq!(picked.effect, PickEffect::Text);
    let mut c = c;
    c.bot["room_mode"] = json!("commander");
    let rows = choices(&called, &c.context(None, true), None, None);
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        ["widget:widget"]
    );
}
#[test]
fn selected_items_and_ten_item_limit_are_not_offered_again() {
    let c = Catalog::new();
    let called = trigger("@plugins", None, &c.scope).unwrap();
    let selected = mentioned();
    assert!(choices(&called, &c.context(Some(&selected), false), None, None).is_empty());
    let full = Mentions {
        plugins: Some((0..10).map(|i| format!("plugin-{i}")).collect()),
        widgets: Some(
            (0..10)
                .map(|i| WidgetMention {
                    id: format!("w-{i}"),
                    name: "挂件".into(),
                })
                .collect(),
        ),
        ..Mentions::default()
    };
    let called = trigger("@", None, &c.scope).unwrap();
    assert!(
        !choices(&called, &c.context(Some(&full), false), None, None)
            .iter()
            .any(|row| matches!(row.kind, ChoiceKind::Plugin { .. } | ChoiceKind::Widget(_)))
    );
}
#[test]
fn file_listing_requires_exact_session_bot_thread_folder_and_respects_size_limit() {
    let c = Catalog::new();
    let called = trigger("@read", None, &c.scope).unwrap();
    let listing = WorkspaceListing {
        scope: c.scope.clone(),
        path: "".into(),
        entries: vec![
            json!({"name":"readme.md","path":"readme.md","directory":false,"size_bytes":MAX_FILE_BYTES}),
            json!({"name":"read-huge.bin","path":"read-huge.bin","size_bytes":MAX_FILE_BYTES+1}),
            json!({"name":"read-folder","path":"read-folder","directory":true}),
            json!({"name":"read-outside","path":"../read-secret"}),
        ],
        error: None,
    };
    let rows = choices(&called, &c.context(None, false), None, Some(&listing));
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        vec!["file:readme.md", "file:read-folder"]
    );
    let mut stale = listing;
    stale.scope = Scope::new(4, "alpha", Some("other"));
    assert!(choices(&called, &c.context(None, false), None, Some(&stale)).is_empty());
    stale.scope = c.scope.clone();
    stale.path = "other".into();
    assert!(choices(&called, &c.context(None, false), None, Some(&stale)).is_empty());
    stale.path = "".into();
    stale.scope.session += 1;
    assert!(choices(&called, &c.context(None, false), None, Some(&stale)).is_empty());
    let called = trigger("@", None, &c.scope).unwrap();
    let listing = WorkspaceListing {
        scope: c.scope.clone(),
        path: "a/b".into(),
        entries: vec![],
        error: None,
    };
    let rows = choices(
        &called,
        &c.context(None, false),
        Some("a/b"),
        Some(&listing),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, ChoiceKind::ParentFolder { path: "a".into() });
}
#[test]
fn special_bots_and_room_or_disabled_file_inputs_never_offer_workspace_reads() {
    let mut c = Catalog::new();
    c.bot["special"] = "cat".into();
    let called = trigger("@", None, &c.scope).unwrap();
    assert!(
        !choices(&called, &c.context(None, false), None, None)
            .iter()
            .any(|row| row.id == "files")
    );
    c.bot["special"] = Value::Null;
    for (role, offered) in [("admin", true), ("head", false), ("member", false)] {
        c.bot["team"] = json!({ "role": role });
        assert_eq!(files_available(&c.context(None, false)), offered, "{role}");
    }
    c.bot["team"] = Value::Null;
    let mut context = c.context(None, false);
    assert!(files_available(&context));
    context.files_enabled = false;
    assert!(!files_available(&context));
    assert!(listing_request(&c.scope, "../outside").is_err());
    assert!(attach_workspace(&c.scope, "/private/file", 1).is_err());
    assert!(attach_workspace(&c.scope, "C:\\secret", 1).is_err());
}
#[test]
fn choosing_model_updates_typed_metadata_and_preserves_text_after_caret() {
    let c = Catalog::new();
    let text = "请 @GPT 后文";
    let end = "请 @GPT".len();
    let called = trigger(text, Some(Selection { start: end, end }), &c.scope).unwrap();
    let rows = choices(&called, &c.context(None, false), None, None);
    let picked = pick(&c.scope, &called, &rows[0], text, None).unwrap();
    assert_eq!(picked.draft, "请  后文");
    assert_eq!(picked.caret, "请 ".len());
    assert!(
        matches!(picked.effect,PickEffect::Mentions(Mentions{model:Some(ModelMention{model,..}),..})if model=="gpt-current")
    );
    assert!(pick(&Scope::new(5, "alpha", None), &called, &rows[0], text, None).is_err());
    assert!(pick(&c.scope, &called, &rows[0], "请 @BAD 后文", None).is_err());
}

#[test]
fn only_a_members_personal_bot_can_mention_a_company_model_for_this_message() {
    let mut c = Catalog::new();
    c.bot["team"] = json!({"role":"member"});
    c.bot["computer"] = json!("admins-computer");
    c.vendors.push(json!({
        "id":"vendor-b","engine":"claude","name":"Company Claude",
        "models":[{"id":"vendor-model","name":"Claude model"},{"id":"hidden","name":"Hidden"}],
        "hidden":["hidden"]
    }));
    let called = trigger("@模型", None, &c.scope).unwrap();
    let mut context = c.context(None, false);
    assert!(choices(&called, &context, None, None).is_empty());
    context.company_models = true;
    assert!(choices(&called, &context, None, None).is_empty());
    c.bot["team"] = Value::Null;
    let mut context = c.context(None, false);
    context.company_models = true;
    let rows = choices(&called, &context, None, None);
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0].id, rows[1].id);
    let picked = pick(&c.scope, &called, &rows[1], "@模型", None).unwrap();
    assert_eq!(
        picked.effect,
        PickEffect::Mentions(Mentions {
            model: Some(ModelMention {
                provider: "claude".into(),
                vendor: Some("vendor-b".into()),
                model: "vendor-model".into(),
            }),
            ..Mentions::default()
        })
    );
}

#[test]
fn file_choice_becomes_scoped_attachment_action_and_folder_retains_fullwidth_marker() {
    let s = Scope::new(4, "alpha", Some("draft-tab"));
    let called = trigger("＠f", None, &s).unwrap();
    let folder = Choice {
        id: "folder".into(),
        title: "folder".into(),
        source: "文件夹".into(),
        kind: ChoiceKind::Folder {
            path: "子目录".into(),
        },
    };
    let picked = pick(&s, &called, &folder, "＠f", None).unwrap();
    assert_eq!(picked.draft, "＠");
    assert_eq!(picked.effect, PickEffect::Browse("子目录".into()));
    let file = Choice {
        id: "file".into(),
        title: "中文 +%.txt".into(),
        source: "文件".into(),
        kind: ChoiceKind::File {
            path: "子目录/中文 +%.txt".into(),
            size: 12,
        },
    };
    let picked = pick(&s, &called, &file, "＠f", None).unwrap();
    assert!(picked.draft.is_empty());
    let action = attach_workspace(&s, "子目录/中文 +%.txt", 12).unwrap();
    assert_eq!(
        action.path,
        "/bots/alpha/files/attach?path=%E5%AD%90%E7%9B%AE%E5%BD%95%2F%E4%B8%AD%E6%96%87%20%2B%25.txt&thread=draft-tab"
    );
    assert_eq!(action.body, Some(json!({})));
    assert_eq!(action.method, Method::Post);
}
#[test]
fn mention_schema_has_no_place_for_secrets_effort_speed_or_arbitrary_fields() {
    assert!(
        Mentions::from_value(
            &json!({"model":{"provider":"codex","vendor":null,"model":"gpt","api_key":"secret"}})
        )
        .is_err()
    );
    assert!(
        Mentions::from_value(
            &json!({"model":{"provider":"codex","vendor":null,"model":"gpt"},"effort":"high"})
        )
        .is_err()
    );
    assert!(Mentions::from_value(&json!({"plugins":["github","github"]})).is_err());
    assert!(
        Mentions::from_value(
            &json!({"model":{"provider":"codex","vendor":null,"model":"--execute"}})
        )
        .is_err()
    );
    assert!(
        Mentions::from_value(
            &json!({"widgets":[{"id":"x","name":"x","data":{"secret":"secret"}}]})
        )
        .is_err()
    );
    assert_eq!(
        mentioned().value(),
        json!({"model":{"provider":"codex","vendor":null,"model":"gpt-current"},"plugins":["github"],"widgets":[{"id":"widget","name":"日历"}]})
    );
}
#[test]
fn fresh_payload_quotes_visible_excerpt_omits_default_thread_and_keeps_attachment_order() {
    let snapshot = snapshot();
    let body = snapshot.payload();
    assert_eq!(body["content"], "中文消息");
    assert_eq!(body["attachment_ids"], json!(["file-a"]));
    assert!(body.get("thread").is_none());
    assert_eq!(
        body["reply"],
        json!({"entry":12,"from":"bot","text":"已完成 下一步","name":"甲"})
    );
    assert!(body.get("request_id").is_none());
    assert_eq!(
        snapshot.request("stable", &scope()).unwrap().body.unwrap()["request_id"],
        "stable"
    );
    assert!(
        snapshot
            .request("stable", &Scope::new(5, "alpha", None))
            .is_err()
    );
    assert!(
        snapshot
            .request("stable", &Scope::new(4, "beta", None))
            .is_err()
    );
    assert!(
        snapshot
            .request("stable", &Scope::new(4, "alpha", Some("other")))
            .is_err()
    );
}
#[test]
fn references_alone_are_not_sendable_but_attachment_only_with_references_is() {
    assert!(
        SendSnapshot::capture(scope(), " \n", &[], refs(), ReferenceVersion::default()).is_err()
    );
    let result = SendSnapshot::capture(
        scope(),
        " \n",
        &["file".into()],
        refs(),
        ReferenceVersion::default(),
    )
    .unwrap();
    assert_eq!(result.payload()["content"], "");
    assert!(result.payload().get("reply").is_some());
    assert!(result.payload().get("mentions").is_some());
    assert!(
        SendSnapshot::capture(
            scope(),
            "x",
            &["same".into(), "same".into()],
            refs(),
            ReferenceVersion::default()
        )
        .is_err()
    );
    assert!(
        SendSnapshot::capture(
            scope(),
            &"中".repeat(10667),
            &[],
            References::default(),
            ReferenceVersion::default()
        )
        .is_err()
    );
}
#[test]
fn reply_excerpt_preserves_words_normalizes_marks_and_has_unicode_bounds() {
    assert_eq!(
        excerpt(" **标题** \n > 文字\t\u{feff} next "),
        "标题 文字 next"
    );
    assert_eq!(excerpt("\x60#**>~|"), "附件");
    assert_eq!(excerpt(&"中".repeat(230)).chars().count(), 200);
    assert_eq!(excerpt(&"🙂".repeat(130)).chars().count(), 100);
    assert!(MessageReply::quote(0, ReplyFrom::Bot, "x", None).is_err());
}
#[test]
fn drafts_are_isolated_and_success_clears_only_unchanged_reference_components() {
    let mut book = DraftBook::default();
    let s = scope();
    let other = Conversation::new("alpha", Some("other"));
    book.set_mentions(s.conversation.clone(), Some(mentioned()))
        .unwrap();
    book.set_reply(s.conversation.clone(), Some(reply()))
        .unwrap();
    book.set_reply(
        other.clone(),
        Some(MessageReply::quote(9, ReplyFrom::User, "另一条", None).unwrap()),
    )
    .unwrap();
    let sent = book.capture(s.clone(), "消息", &[]).unwrap();
    book.set_mentions(s.conversation.clone(), Some(mentioned()))
        .unwrap();
    book.sent(&sent);
    let remaining = book.references(&s.conversation);
    assert_eq!(remaining.mentions, Some(mentioned()));
    assert!(remaining.reply.is_none());
    assert!(book.references(&other).reply.is_some());
    book.close(&s.conversation);
    assert_eq!(book.references(&s.conversation), References::default());
    assert!(book.references(&other).reply.is_some());
}
#[test]
fn widget_sources_are_ordered_scoped_removable_and_round_trip_with_files() {
    let mut book = DraftBook::default();
    let c = scope().conversation;
    let source = |id| WidgetSource {
        card: WidgetCard {
            title: format!("Review {id}"),
            meta: "Status".into(),
            kind: "github".into(),
            target: format!("https://github.com/example/project/pull/{id}"),
        },
        name: "GitHub".into(),
        text: format!("- [Review {id}](https://github.com/example/project/pull/{id})"),
    };
    for id in [1, 2, 2, 3] {
        book.append_source(c.clone(), source(id)).unwrap();
    }
    assert!(
        book.references(&Conversation::new("alpha", Some("other")))
            .reply
            .is_none()
    );
    assert!(
        book.references(&Conversation::new("beta", None))
            .reply
            .is_none()
    );
    let sent = book
        .capture(scope(), "Compare", &["mail".into(), "notes".into()])
        .unwrap();
    let reply = sent.payload()["reply"].clone();
    assert_eq!(reply["card"]["title"], "Review 1");
    assert_eq!(reply["sources"].as_array().unwrap().len(), 2);
    let entry = json!({"id":33,"kind":"user_message","content":"Compare","reply":reply,"attachments":[{"id":"mail"},{"id":"notes"}]});
    let retry = SendSnapshot::retry(scope(), &entry).unwrap();
    assert_eq!(retry.payload()["reply"], reply);
    assert_eq!(retry.attachment_ids, sent.attachment_ids);
    let mut forged = reply.clone();
    forged["sources"][1]["card"]["target"] = json!("https://github.com/example/project/pull/7");
    assert!(MessageReply::from_value(&forged).is_err());
    forged = reply;
    forged["sources"][1]["name"] = json!("-----BEGIN OPENSSH PRIVATE KEY-----");
    assert!(MessageReply::from_value(&forged).is_err());
    book.remove_source(c.clone(), 1);
    book.remove_source(c.clone(), 0);
    book.sent(&sent);
    assert_eq!(
        book.references(&c).reply,
        Some(MessageReply::widget(source(3)))
    );
    book.remove_source(c.clone(), 0);
    assert!(book.references(&c).reply.is_none());
}

#[test]
fn retries_preserve_original_user_content_reply_files_and_widget_recovery_source() {
    let entry = json!({"id":31,"kind":"user_message","task_id":"old-task","content":" 原文 \n","attachments":[{"id":"a","stored_path":"/private/ignored"},{"id":"b"}],"mentions":mentioned().value(),"reply":reply().value(),"secret":"never-copy"});
    let retry = SendSnapshot::retry(Scope::new(4, "alpha", Some("thread")), &entry).unwrap();
    let body = retry.payload();
    assert_eq!(body["content"], " 原文 \n");
    assert_eq!(body["attachment_ids"], json!(["a", "b"]));
    assert_eq!(body["retry_of"], "old-task");
    assert_eq!(body["thread"], "thread");
    assert!(!body.to_string().contains("/private"));
    assert!(!body.to_string().contains("never-copy"));
    let mut no_widgets = entry.clone();
    no_widgets["mentions"] = json!({"plugins":["github"]});
    assert!(
        SendSnapshot::retry(scope(), &no_widgets)
            .unwrap()
            .payload()
            .get("retry_of")
            .is_none()
    );
    no_widgets["kind"] = "task_event".into();
    assert!(SendSnapshot::retry(scope(), &no_widgets).is_err());
}
#[test]
fn retry_existing_api_message_does_not_apply_the_editor_character_limit() {
    let entry = json!({"id":1,"kind":"user_message","task_id":"task","content":"x".repeat(31000)});
    assert_eq!(
        SendSnapshot::retry(scope(), &entry).unwrap().payload()["content"]
            .as_str()
            .unwrap()
            .len(),
        31000
    );
}
#[test]
fn unavailable_references_are_never_silently_removed_from_payload() {
    let mut c = Catalog::new();
    c.bot["provider"] = "claude".into();
    c.connectors.clear();
    c.islands.clear();
    let refs = refs();
    let snapshot = SendSnapshot::capture(
        c.scope.clone(),
        "保留明确选择",
        &[],
        refs.clone(),
        ReferenceVersion::default(),
    )
    .unwrap();
    assert_eq!(
        snapshot.payload()["mentions"],
        refs.mentions.unwrap().value()
    );
    assert_eq!(snapshot.payload()["reply"], reply().value());
    assert!(snapshot.payload().get("retry_of").is_none());
}
#[test]
fn reactions_toggle_only_the_owner_mark_and_keep_the_displayed_stream_snapshot() {
    let marks = vec![
        json!({"entry":12,"who":"bot","emoji":"👍"}),
        json!({"entry":12,"who":"user","emoji":"❤️"}),
    ];
    let same = ReactionAction::toggle(scope(), 12, "❤️", &marks, "当前流式文字").unwrap();
    assert_eq!(same.emoji, None);
    let other = ReactionAction::toggle(scope(), 12, "👍", &marks, "当前流式文字").unwrap();
    assert_eq!(other.emoji.as_deref(), Some("👍"));
    assert_eq!(
        other.request(&scope()).unwrap().body,
        Some(json!({"entry":12,"emoji":"👍","text":"当前流式文字"}))
    );
    assert_eq!(
        other.request(&scope()).unwrap().path,
        "/bots/alpha/reactions"
    );
    assert!(other.request(&Scope::new(5, "alpha", None)).is_err());
    assert_eq!(QUICK_REACTIONS, ["👍", "❤️", "👎"]);
}
#[test]
fn deleting_a_turn_waits_for_confirmation_completion_and_matching_reply() {
    assert!(ForgetTurn::confirmed(scope(), "task", Some("running")).is_err());
    assert!(ForgetTurn::confirmed(scope(), "task", Some("queued")).is_err());
    let action = ForgetTurn::confirmed(scope(), "task", Some("completed")).unwrap();
    let request = action.request(&scope()).unwrap();
    assert_eq!(request.method, Method::Delete);
    assert_eq!(request.path, "/bots/alpha/turns/task");
    assert!(request.body.is_none());
    assert!(action.accepted(&json!({"task_id":"other"})).is_err());
    assert!(action.accepted(&json!({"task_id":"task"})).is_ok());
    assert!(
        action
            .request(&Scope::new(4, "alpha", Some("other")))
            .is_err()
    );
}
#[test]
fn revert_and_reapply_actions_encode_selective_cumulative_and_dry_run_options() {
    let s = scope();
    // Backward-compatible default RevertTurn sends an empty object body.
    let basic = RevertTurn::new(s.clone(), "task-1").unwrap();
    let req = basic.request(&s).unwrap();
    assert_eq!(req.method, Method::Post);
    assert_eq!(req.path, "/bots/alpha/turns/task-1/revert");
    assert_eq!(req.body, Some(json!({})));

    // Selective files + cumulative + dry_run options.
    let selective = RevertTurn::new(s.clone(), "task-1")
        .unwrap()
        .with_files(vec!["src/a.rs".into(), "src/b.rs".into()]);
    assert_eq!(
        selective.request(&s).unwrap().body,
        Some(json!({"files": ["src/a.rs", "src/b.rs"]}))
    );

    let preview = RevertTurn::new(s.clone(), "task-1")
        .unwrap()
        .with_cumulative(true)
        .with_dry_run(true);
    assert_eq!(
        preview.request(&s).unwrap().body,
        Some(json!({"cumulative": true, "dry_run": true}))
    );

    // Scope mismatch is rejected.
    assert!(preview.request(&Scope::new(5, "alpha", None)).is_err());
    assert!(RevertTurn::new(s.clone(), "").is_err());

    // ReapplyTurn posts to /reapply with optional file list.
    let reapply_all = ReapplyTurn::new(s.clone(), "task-1").unwrap();
    let req_all = reapply_all.request(&s).unwrap();
    assert_eq!(req_all.method, Method::Post);
    assert_eq!(req_all.path, "/bots/alpha/turns/task-1/reapply");
    assert_eq!(req_all.body, Some(json!({})));

    let reapply_some = reapply_all.with_files(vec!["src/a.rs".into()]);
    assert_eq!(
        reapply_some.request(&s).unwrap().body,
        Some(json!({"files": ["src/a.rs"]}))
    );
    assert!(ReapplyTurn::new(s, "").is_err());
}
