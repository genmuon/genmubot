//! Mail draft composition, formatting toolbar, attachments, and takeover helpers.
use super::*;

pub(crate) fn prepare_take_letter(
    s: &mut State,
    request: &serde_json::Value,
) -> Option<(String, DraftData)> {
    let island = request["path"]
        .as_str()
        .and_then(|path| path.trim_matches('/').split('/').next())
        .filter(|id| {
            s.islands
                .iter()
                .any(|i| i["id"] == *id && i["kind"] == "mail")
        })?
        .to_owned();
    let Some(account) = takeover_account(s, &island).map(str::to_owned) else {
        crate::view::island_dock::open_mail(s, &island);
        s.mail.error = Some("邮箱还在读取，稍后再点修改。".into());
        return None;
    };
    if keep_written_draft(s, &island, "先发出或放弃正在写的草稿，再改 Bot 写的邮件。")
    {
        return None;
    }
    let body = &request["body"];
    let words = |key: &str| body[key].as_str().unwrap_or_default().to_owned();
    let id = |key: &str| body[key].as_str().map(str::to_owned);
    let people = |key: &str| match body[key].as_array() {
        Some(list) => list
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        None => words(key),
    };
    let draft = DraftData {
        to: people("to"),
        cc: people("cc"),
        subject: words("subject"),
        text: words("text"),
        reply_to: id("reply_to"),
        draft: id("draft"),
        in_reply_to: id("in_reply_to"),
        folder: request["query"]["folder"]
            .as_str()
            .unwrap_or("INBOX")
            .to_owned(),
        account: Some(account),
        ..Default::default()
    };
    Some((island, draft))
}

pub(super) fn takeover_account<'a>(s: &'a State, island: &str) -> Option<&'a str> {
    s.mail
        .boxes
        .get(island)
        .filter(|b| !b.relogin && !b.needs_refresh)?
        .status
        .as_ref()?
        .address
        .as_deref()
}

pub(super) fn keep_written_draft(s: &mut State, island: &str, message: &str) -> bool {
    if s.mail.drafts.get(island).is_some_and(|d| !d.untouched()) {
        crate::view::island_dock::open_mail(s, island);
        s.mail.error = Some(message.into());
        s.mail.writing = true;
        open_card(s);
        true
    } else {
        false
    }
}

pub(crate) fn take_rejected_letter(s: &mut State, island: String, draft: DraftData) {
    if !takeover_account(s, &island)
        .is_some_and(|account| draft.account.as_deref() == Some(account))
        || !s
            .islands
            .iter()
            .any(|i| i["id"] == island && i["kind"] == "mail")
    {
        s.error = Some("邮箱账号已变化，请重新读取后操作。".into());
        return;
    }
    if keep_written_draft(s, &island, "Bot 的邮件请求已拒绝，你正在写的草稿已保留。")
    {
        return;
    }
    crate::view::island_dock::open_mail(s, &island);
    s.mail.drafts.insert(island, Compose::new(draft));
    s.mail.writing = true;
    s.mail.confirmation = None;
    open_card(s);
}

/// A drop opens the exact mailbox's draft. Sending and saving stay explicit actions.
pub(in crate::view) fn drop_into_draft(
    s: &mut State,
    id: &str,
    attach: impl FnOnce(&mut MailState),
) {
    if !s.ready
        || s.mail.session.is_none()
        || s.mail.session != s.backend_session
        || s.mail.busy
        || s.mail.busy_for(id)
        || s.mail.confirming()
        || !crate::view::island_dock::is_shown(s, id)
    {
        return;
    }
    let Some(address) = s
        .mail
        .boxes
        .get(id)
        .filter(|b| !b.relogin && !b.needs_refresh)
        .and_then(|b| b.status.as_ref())
        .and_then(|st| st.address.as_ref())
    else {
        return;
    };
    if s.mail
        .drafts
        .get(id)
        .is_some_and(|d| d.account.as_ref() != Some(address))
    {
        s.error = Some(tr("这份草稿属于另一个邮箱账号，请确认发件账号后再继续。"));
        return;
    }
    if s.mail.current.as_deref() != Some(id) {
        s.mail.cancel_assistant();
    }
    s.mail.activate(Some(id.to_owned()));
    s.mail.start_compose();
    attach(&mut s.mail);
    open_card(s);
}

pub(super) fn address_label_width(k: &Kit, labels: [&str; 3]) -> f32 {
    let face = crate::theme::font(k, 12.0, 500.0);
    labels
        .into_iter()
        .map(|label| rune::text::measure(&tr(label), &[], face, None).0)
        .fold(0.0, f32::max)
        .ceil()
}

pub(super) fn compose(s: &View<'_>, k: &Kit, body: El) -> El {
    let d = s.mail.compose().unwrap();
    let id = s.mail.current.clone().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    // The mailbox reads itself again now and then: the letter takes every word meanwhile.
    let leaving = s.mail.draft_leaving;
    let mut body = body.gap(10.0).key(format!("mail-compose-{id}"));
    let account = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .and_then(|st| st.address.as_deref())
        .unwrap_or("");
    if d.account.as_deref() != Some(account) {
        let account = account.to_string();
        body = body.child(
            group(k)
                .child(copy(
                    tr("这份草稿属于另一个邮箱账号。确认后才会使用当前账号发送。"),
                    k,
                ))
                .child(
                    compact_btn(
                        s,
                        "mail-adopt-draft-account",
                        "使用当前发件账号继续",
                        blocked,
                        k,
                        move |s| {
                            if let Some(d) = s.mail.compose_mut() {
                                d.account = Some(account.clone());
                                d.changed();
                            }
                        },
                    )
                    .self_start(),
                ),
        );
    }
    let mut recipients = row().w_full().center_y().gap(8.0).child(
        draft_input(s, k, &id, "to", "收件人", leaving)
            .grow(1.0)
            .min_w(0.0),
    );
    if !d.show_cc {
        let cc = format!("mail-draft-cc-{id}");
        recipients = recipients.child(
            text_link(s, "mail-show-cc", tr("抄送"), leaving, k, move |s, tx| {
                if let Some(d) = s.mail.compose_mut() {
                    d.show_cc = true;
                    tx.focus_when_shown_in(cc.clone(), "input", false);
                }
            })
            .label(tr("添加抄送"))
            .help(tr("添加抄送")),
        );
    }
    // Include Cc while hidden so expanding it never shifts the input column.
    let label_width = address_label_width(k, ["收件人", "抄送", "邮件主题"]);
    let field = |label: &str, input| {
        crate::view::reader::fact_with_width(k, label, input, label_width).py(3.0)
    };
    let mut rows = vec![field("收件人", recipients)];
    if d.show_cc {
        let mut cc = row().w_full().center_y().gap(8.0).child(
            draft_input(s, k, &id, "cc", "抄送", leaving)
                .grow(1.0)
                .min_w(0.0),
        );
        if d.cc.text.is_empty() && d.cc.preedit().is_none() {
            cc = cc.child(tool_corner(
                s,
                "mail-hide-cc",
                "收起",
                &crate::view::icons::X,
                crate::theme::radius::XS,
                leaving,
                k,
                |s| {
                    if let Some(d) = s.mail.compose_mut()
                        && d.cc.text.is_empty()
                    {
                        d.show_cc = false;
                    }
                },
            ));
        }
        rows.push(field("抄送", cc));
    }
    rows.push(field(
        "邮件主题",
        draft_input(s, k, &id, "subject", "邮件主题", leaving),
    ));
    body = body.child(crate::view::grouped(k, rows).key("mail-draft-envelope"));
    let edit_id = id.clone();
    let change_id = id.clone();
    let rich_text = s.mail.mailbox().is_some_and(Mailbox::supports_rich_text);
    let keep_formatting = !rich_text && d.formatted();
    let attachable = s.mail.mailbox().is_some_and(Mailbox::supports_attachments);
    let clip = crate::view::icon_key::icon_key_corner(
        "mail-attach",
        tr("添加附件"),
        &crate::view::icons::PAPERCLIP,
        28.0,
        crate::theme::radius::XS,
        k,
        crate::view::icon_key::Look::default().disabled(blocked || !attachable),
        |_| {},
    );
    let clip = if blocked || !attachable {
        if !attachable {
            clip.help(tr("当前邮箱账号暂不支持添加附件"))
        } else {
            clip
        }
    } else {
        clip.on_press(s.tx(pick_files))
    };
    let tools = if rich_text {
        format_bar(s, k, &d.text, leaving)
    } else {
        row().center_y()
    };
    const FILE_ROW: f32 = 36.0;
    // Keep the toolbar, one line of text and one attachment reachable when notices
    // push the form into its outer scroll view.
    let file_space = if d.files.is_empty() {
        0.0
    } else {
        FILE_ROW + 1.0
    };
    const TOOLBAR_PADDING: f32 = 4.0;
    const BODY_MARGIN: f32 = 7.0;
    const BOTTOM: f32 = 6.0;
    let toolbar = 28.0 + TOOLBAR_PADDING * 2.0 + 1.0;
    let writing = crate::theme::line(k, 13.0) * 1.6 + BODY_MARGIN * 2.0;
    let mut editor = crate::theme::card(k)
        .key("mail-editor")
        .grow(1.0)
        .min_h(toolbar + writing + file_space + BOTTOM)
        .px(10.0)
        .pb(BOTTOM)
        .child(
            tools
                .w_full()
                .py(TOOLBAR_PADDING)
                .child(el().grow(1.0))
                .child(clip.shrink()),
        )
        .child(crate::theme::hairline(k));
    if keep_formatting {
        body = body.child(
            group(k)
                .child(note(tr(RICH_DRAFT_REQUIRES_UPDATE), k))
                .role("status")
                .key("mail-draft-format-unavailable"),
        );
    }
    let mut document = crate::view::parts::Textarea::new(&d.text)
        .label(tr("正文"))
        .placeholder(tr("正文"))
        .disabled(leaving || keep_formatting)
        .on_edit(s.edit(move |s: &mut State| {
            if let Some(d) = s.mail.drafts.get_mut(&edit_id) {
                &mut d.text
            } else {
                &mut s.mail.uis.entry(edit_id.clone()).or_default().scratch
            }
        }))
        .on_change(s.tx(move |s: &mut State, _| {
            if let Some(d) = s.mail.drafts.get_mut(&change_id) {
                d.changed();
            }
        }))
        .document(k)
        .my(BODY_MARGIN)
        .key(format!("mail-draft-text-{id}"));
    if let Some(signature) = s
        .mail
        .mailbox()
        .and_then(|b| b.status.as_ref())
        .map(|st| &st.signature)
        .filter(|st| !st.is_empty())
    {
        document = document
            .child(note(format!("-- \n{signature}"), k).font(crate::theme::font(k, 12.0, 400.0)));
    }
    editor = editor.child(crate::view::parts::scrollbar(k, document));
    if d.text.focused && !leaving && !keep_formatting {
        let line = crate::theme::accent_line(k, k.c.bg_accent.alpha(0.55));
        editor = editor.outline(1.0, 0.0, line);
    }
    if !d.files.is_empty() {
        let rows = d
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                row()
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .min_h(FILE_ROW)
                    .child(file_mark(&file.name, k))
                    .child(
                        row_title(file.name.clone(), k, true)
                            .truncate_middle()
                            .min_w(0.0)
                            .shrink()
                            .help(file.name.clone()),
                    )
                    .child(small(size_label(file.size), k))
                    .child(el().grow(1.0))
                    .child(tool_corner(
                        s,
                        format!("mail-unattach-{index}"),
                        "移除附件",
                        &crate::view::icons::X,
                        crate::theme::radius::XS,
                        blocked,
                        k,
                        move |s| {
                            if let Some(d) = s.mail.compose_mut()
                                && index < d.files.len()
                            {
                                d.files.remove(index);
                                d.changed();
                            }
                        },
                    ))
            })
            .collect();
        editor =
            editor
                .child(crate::theme::hairline(k))
                .child(crate::view::parts::bare_dialog_scroll(
                    k,
                    crate::view::divided(k, rows)
                        .key("mail-draft-files")
                        .shrink()
                        .min_h(FILE_ROW)
                        .max_h(FILE_ROW * 2.0 + 1.0)
                        .scroll(rune::ScrollSpec {
                            stick_bottom: false,
                        }),
                ));
    }
    body = body.child(editor);
    if d.uncertain {
        body = body.child(
            group(k)
                .child(copy(
                    tr("上次发送或保存结果不确定。请先检查已发送和草稿箱，避免重复邮件。"),
                    k,
                ))
                .child(
                    Checkbox::new(d.checked_sent)
                        .label(tr("我已检查邮箱，仍需要手动重试"))
                        .on_toggle(s.action(|s: &mut State| {
                            if let Some(d) = s.mail.compose_mut() {
                                d.checked_sent = !d.checked_sent;
                            }
                        }))
                        .build(k)
                        .key("mail-uncertain-checked"),
                ),
        );
    }
    body
}

/// The paperclip: the system's file picker, or Rune's own in fixtures.
pub(super) fn pick_files(s: &mut State, tx: &mut rune::Tx) {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = tx;
        let owner = s.mail.current.clone();
        return crate::view::composer_attachments::choose(s, move |s, files| {
            s.mail.activate(owner.clone());
            s.mail.attach(files);
        });
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if !s.fixture {
        if s.file_picker.is_some() {
            return;
        }
        // rfd starts its sheet when the future is made: make it here, on the UI thread.
        let future = crate::view::file_dialog(s, tx, |picker| {
            picker.set_title(tr("添加附件")).pick_files()
        });
        let owner = s.mail.current.clone();
        crate::view::composer_attachments::native_picker(
            s,
            tx,
            async move {
                future
                    .await
                    .map(|files| files.iter().map(|f| f.path().to_path_buf()).collect())
            },
            move |s, files| {
                s.mail.activate(owner.clone());
                s.mail.attach(files);
            },
        );
        return;
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let owner = s.mail.current.clone();
        tx.open_file(
            rune::FileDialogOptions {
                title: tr("添加附件"),
                ..Default::default()
            },
            move |s: &mut State, result, _| match result {
                Ok(Some(path)) => {
                    s.mail.activate(owner.clone());
                    s.mail.attach(vec![path]);
                }
                Ok(None) => {}
                Err(_) => s.mail.error = Some("无法打开文件选择器，请重试。".into()),
            },
        );
    }
}

/// The draft's formatting: bold, italic, underline, strikethrough, then the three kinds of
/// paragraph. A key stands raised while the caret's text has it.
pub(super) fn format_bar(s: &View<'_>, k: &Kit, text: &rune::TextEdit, blocked: bool) -> El {
    use rune::{Block, Mark};
    let block = text.current_block();
    let marks: [(&'static str, &str, &'static rune::Icon, Mark); 4] = [
        ("bold", "粗体", &crate::view::icons::BOLD_TEXT, Mark::Bold),
        (
            "italic",
            "斜体",
            &crate::view::icons::ITALIC_TEXT,
            Mark::Italic,
        ),
        (
            "underline",
            "下划线",
            &crate::view::icons::UNDERLINE_TEXT,
            Mark::Underline,
        ),
        (
            "strike",
            "删除线",
            &crate::view::icons::STRIKE_TEXT,
            Mark::Strike,
        ),
    ];
    let blocks: [(&'static str, &str, &'static rune::Icon, Block); 3] = [
        (
            "bullets",
            "项目符号",
            &crate::view::icons::BULLET_LIST,
            Block::Bullet(0),
        ),
        (
            "numbers",
            "编号",
            &crate::view::icons::NUMBER_LIST,
            Block::Numbered(0),
        ),
        (
            "quote",
            "引用",
            &crate::view::icons::QUOTE_TEXT,
            Block::Quote,
        ),
    ];
    let key =
        |name: &str, label: &str, glyph, on: bool, action: Box<dyn Fn(&mut rune::TextEdit)>| {
            let button = crate::view::icon_key::icon_key_corner(
                format!("mail-format-{name}"),
                tr(label),
                glyph,
                28.0,
                crate::theme::radius::XS,
                k,
                if on {
                    crate::view::icon_key::Look::secondary()
                } else {
                    crate::view::icon_key::Look::default()
                }
                .disabled(blocked),
                s.action(move |s: &mut State| {
                    if let Some(d) = s.mail.compose_mut() {
                        action(&mut d.text);
                        d.changed();
                    }
                }),
            )
            .shrink();
            if on {
                button
            } else {
                button.fill(rune::Color::TRANSPARENT)
            }
        };
    let mut bar = row().key("mail-format").gap(1.0).center_y();
    for (name, label, glyph, mark) in marks {
        let on = text.has_mark(&mark);
        bar = bar.child(key(
            name,
            label,
            glyph,
            on,
            Box::new(move |t| t.toggle_mark(mark.clone())),
        ));
    }
    bar = bar.child(
        el().w(1.0)
            .h(15.0)
            .mx(4.0)
            .fill(crate::theme::separator(k))
            .a11y_hidden(),
    );
    for (name, label, glyph, kind) in blocks {
        let on = std::mem::discriminant(&block) == std::mem::discriminant(&kind);
        bar = bar.child(key(
            name,
            label,
            glyph,
            on,
            Box::new(move |t| t.toggle_block(kind)),
        ));
    }
    bar
}

/// A key of a foot: its key, what it is called aloud and the shorter words it opens out to,
/// its glyph, whether it is off, what it does.
pub(super) struct FootTool {
    pub(super) key: &'static str,
    pub(super) labels: [&'static str; 2],
    pub(super) glyph: &'static rune::Icon,
    pub(super) disabled: bool,
    pub(super) help: Option<String>,
    pub(super) action: Box<dyn Fn(&mut State)>,
}

/// A foot's keys in a row. The one under the pointer opens out into a primary with its words
/// and the rest close to glyphs; with none under it, `rest` is the open one.
pub(super) fn foot_row(
    s: &View<'_>,
    k: &Kit,
    width: f32,
    rest: Option<&'static str>,
    tools: Vec<FootTool>,
) -> El {
    let open = s
        .mail
        .foot_hover
        .filter(|key| tools.iter().any(|t| t.key == *key && !t.disabled))
        .or(rest);
    // Reserve the other icons before expanding the active label in this language.
    let gap = if tools.len() > 3 { 4.0 } else { 8.0 };
    let count = tools.len() as f32;
    let icon_width = ((width + gap) / count - gap).min(32.0);
    let available = (width - (count - 1.0) * (icon_width + gap)).min(190.0);
    // Clear `foot_hover` only when the pointer leaves the row so crossing the gap between
    // adjacent keys never snaps the default key back open and oscillates under the pointer.
    let mut row = row()
        .key("mail-letter-footer")
        .w_full()
        .gap(gap)
        .center_y()
        .justify_end()
        .on_hover_change(s.hover(|s: &mut State, inside| {
            if !inside {
                s.mail.foot_hover = None;
            }
        }));
    for FootTool {
        key,
        labels: [aloud, words],
        glyph,
        disabled,
        help,
        action,
    } in tools
    {
        let active = open == Some(key);
        // One button open or closed: the glyph slides and the words fade inside it, rather
        // than a glyph key and a primary cross-fading their two glyphs over each other.
        let motion = rune::Spring::from_motion(0.42, 0.0);
        let words = tr(words);
        let open = active && {
            let font = crate::theme::font(k, 13.0, 600.0);
            let label = rune::text::measure(&words, &[], font, None).0;
            label + 16.0 + 6.0 + 2.0 * 12.0 <= available
        };
        let button = crate::theme::Button::new(tr(aloud))
            .variant(if active {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Ghost
            })
            .disabled(disabled)
            .on_press(s.action(action))
            .label_with(move |style, color| {
                // Closed, the words fold to nothing beside the glyph and fade, so the glyph
                // stays centred and no word trails a closing key.
                let words = text(words)
                    .font(style)
                    .color(color)
                    .max_lines(1)
                    .key(format!("{key}-words"))
                    .motion(motion)
                    .opacity(if open { 1.0 } else { 0.0 })
                    .opacity_motion(if open {
                        rune::Spring::from_motion(0.3, 0.0)
                    } else {
                        rune::Spring::NONE
                    });
                let words = if open { words.pl(6.0) } else { words.w(0.0) };
                rune::row()
                    .key(format!("{key}-label"))
                    .center_y()
                    .child(
                        rune::icon(glyph, 16.0)
                            .color(color)
                            .key(format!("{key}-glyph"))
                            .motion(motion)
                            .a11y_hidden(),
                    )
                    .child(words.a11y_hidden())
            })
            .build_beside_chat(s, k)
            .key(key)
            .motion(motion)
            .clip_rounded(crate::theme::radius::PILL);
        let button = if open {
            button.grow(1.0).max_w(190.0)
        } else {
            button.px(0.0).w(icon_width)
        };
        let button = if let Some(tip) = help {
            button.help(tip)
        } else if !open {
            button.help(tr(aloud))
        } else {
            button
        };
        let button = if disabled {
            button
        } else {
            button.on_hover_change(s.hover(move |s: &mut State, inside| {
                if inside {
                    s.mail.foot_hover = Some(key);
                }
            }))
        };
        row = row.child(button);
    }
    row
}

pub(super) fn compose_tools(s: &View<'_>, k: &Kit) -> El {
    let d = s.mail.compose().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let unsure = d.uncertain && !d.checked_sent;
    let keep_formatting =
        d.formatted() && !s.mail.mailbox().is_some_and(Mailbox::supports_rich_text);
    let mut tools = row()
        .key("mail-compose-footer")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(tool(
            s,
            "mail-compose-discard",
            "放弃草稿",
            &crate::view::icons::TRASH_2,
            blocked,
            k,
            |s| {
                if let Some(id) = s.mail.current.clone() {
                    s.mail.confirmation = Some(Confirmation::DiscardDraft(id));
                }
            },
        ));
    if s.mail
        .mailbox()
        .is_some_and(|b| !b.pop() && b.named("drafts").is_some())
    {
        tools = tools.child(tool(
            s,
            "mail-compose-save",
            "存草稿",
            &crate::view::panels::icons::FILE_TEXT,
            blocked || unsure || keep_formatting,
            k,
            |s| {
                let result = s.mail.submit(true);
                action_result(s, result);
            },
        ));
    }
    let to = format!(
        "mail-draft-to-{}",
        s.mail.current.as_deref().unwrap_or_default()
    );
    tools.child(el().grow(1.0)).child(
        primary(
            s,
            "mail-compose-send",
            "发送",
            Some(&crate::view::icons::SEND),
            blocked || unsure || keep_formatting,
            k,
            move |s| {
                // Nobody to send it to yet: the press goes to that line.
                if s.mail
                    .compose()
                    .is_some_and(|d| d.to.text.trim().is_empty())
                {
                    crate::view::field::ask_for(s, &to, |s| &mut s.mail.compose_mut().unwrap().to);
                    return;
                }
                let result = s.mail.submit(false);
                action_result(s, result);
            },
        )
        .max_w(124.0),
    )
}

pub(super) fn draft_input(
    s: &View<'_>,
    k: &Kit,
    id: &str,
    field: &'static str,
    label: &str,
    blocked: bool,
) -> El {
    let d = s.mail.drafts.get(id).unwrap();
    let edit = match field {
        "to" => &d.to,
        "cc" => &d.cc,
        _ => &d.subject,
    };
    let key = format!("mail-draft-{field}-{id}");
    let edit_id = id.to_string();
    let change_id = id.to_string();
    let input = TextInput::new(edit)
        .label(tr(label))
        .width(None)
        .disabled(blocked)
        .on_edit(s.edit(move |s: &mut State| {
            if let Some(d) = s.mail.drafts.get_mut(&edit_id) {
                match field {
                    "to" => &mut d.to,
                    "cc" => &mut d.cc,
                    _ => &mut d.subject,
                }
            } else {
                &mut s.mail.uis.entry(edit_id.clone()).or_default().scratch
            }
        }))
        .on_change(s.tx(move |s: &mut State, _| {
            if let Some(d) = s.mail.drafts.get_mut(&change_id) {
                d.changed();
            }
        }))
        .plain()
        .build(k);
    let input = if field == "subject" {
        input
    } else {
        input.help(tr("多个地址用逗号隔开…"))
    };
    if edit.focused && !blocked {
        crate::theme::well_state(k, input, crate::view::field::state(s, &key, edit))
    } else {
        input
    }
    .key(key)
}
