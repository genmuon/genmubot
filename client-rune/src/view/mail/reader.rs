//! Message reader layout, text/quote parsing cache, and attachment rendering.
use super::*;

pub(super) fn letter_tools(s: &View<'_>, k: &Kit, width: f32) -> El {
    let b = s.mail.mailbox().unwrap();
    let l = b.letter.as_ref().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let drafts = b.role() == Some("drafts");
    let elsewhere = drafts && (!l.attachments.is_empty() || l.truncated || !l.bcc.is_empty());
    let mut tools: Vec<FootTool> = Vec::new();
    if !elsewhere {
        tools.push(FootTool {
            key: "mail-letter-reply",
            labels: [match (s.mail.compose().is_some(), drafts) {
                (true, _) => "继续草稿",
                (false, true) => "继续写",
                (false, false) => "回复",
            }; 2],
            glyph: if drafts {
                &crate::view::panels::icons::PENCIL
            } else {
                &crate::view::icons::REPLY
            },
            disabled: blocked,
            help: None,
            action: Box::new(|s| {
                let result = s.mail.reply();
                action_result(s, result);
            }),
        });
        if !drafts && s.mail.compose().is_none() {
            if MailState::can_reply_all(l) {
                tools.push(FootTool {
                    key: "mail-letter-reply-all",
                    labels: ["全部回复"; 2],
                    glyph: &crate::view::icons::USERS,
                    disabled: blocked,
                    help: None,
                    action: Box::new(|s| {
                        let result = s.mail.reply_all();
                        action_result(s, result);
                    }),
                });
            }
            tools.push(FootTool {
                key: "mail-letter-forward",
                labels: ["转发"; 2],
                glyph: &crate::view::icons::ARROW_RIGHT,
                disabled: blocked,
                help: None,
                action: Box::new(|s| {
                    let result = s.mail.forward();
                    action_result(s, result);
                }),
            });
        }
    }
    if !b.pop() {
        let role = b.role();
        let to = |to: String| -> Box<dyn Fn(&mut State)> {
            Box::new(move |s| {
                let ids = ids(s);
                let to = to.clone();
                invoke(s, |scope| MailAction::Move { scope, ids, to });
            })
        };
        if let Some(archive) = b.named("archive").filter(|_| role != Some("archive")) {
            tools.push(FootTool {
                key: "mail-archive",
                labels: ["归档"; 2],
                glyph: &crate::view::icons::ARCHIVE,
                disabled: blocked,
                help: None,
                action: to(archive.to_owned()),
            });
        }
        if role == Some("junk") {
            tools.push(FootTool {
                key: "mail-not-junk",
                labels: ["不是垃圾邮件", "收件箱"],
                glyph: &crate::view::icons::INBOX,
                disabled: blocked,
                help: None,
                action: to("INBOX".to_owned()),
            });
        } else if let Some(junk) = b.named("junk") {
            tools.push(FootTool {
                key: "mail-junk",
                labels: ["标为垃圾邮件", "垃圾邮件"],
                glyph: &crate::view::icons::TRIANGLE_ALERT,
                disabled: blocked,
                help: None,
                action: to(junk.to_owned()),
            });
        }
    }
    tools.push(FootTool {
        key: "mail-delete",
        labels: if b.permanent_delete() {
            ["彻底删除", "彻底删除"]
        } else {
            ["删除", "删除"]
        },
        glyph: &crate::view::icons::TRASH_2,
        disabled: blocked,
        help: None,
        action: Box::new(|s| {
            let result = s.mail.request_delete(ids(s));
            action_result(s, result);
        }),
    });
    let reference = MailRef {
        island: s.mail.current.clone().unwrap(),
        folder: b.folder.clone(),
        id: l.id.clone(),
    };
    let to_chat_help = if s.mail.transfer_needs_retry {
        Some(tr("请先处理待重试的同步"))
    } else if s.attachment_scope().is_none() {
        Some(tr("请先在左侧选择一个聊天对话"))
    } else if !s.attachments_ready() {
        Some(tr("当前聊天暂不支持添加附件"))
    } else {
        None
    };
    tools.push(FootTool {
        key: "mail-to-chat",
        labels: ["带到当前聊天", "带到聊天"],
        glyph: &crate::view::icons::PAPERCLIP,
        disabled: blocked
            || s.mail.transfer_needs_retry
            || !s.attachments_ready()
            || s.attachment_scope().is_none(),
        help: to_chat_help,
        action: Box::new(move |s| to_chat(s, reference.clone())),
    });
    let keys = foot_row(
        s,
        k,
        width,
        (!elsewhere).then_some("mail-letter-reply"),
        tools,
    );
    if elsewhere {
        col()
            .gap(6.0)
            .child(note(
                tr("这份草稿带附件、密送或太长，请在原来的邮箱里接着写"),
                k,
            ))
            .child(keys)
    } else {
        keys
    }
}

pub(super) const LETTER_CACHE_CAP: usize = 32;

pub(super) struct ParsedLetterText {
    content: String,
    links: Vec<(std::ops::Range<usize>, String)>,
}

pub(super) struct CachedLetterBody {
    body: std::sync::Arc<str>,
    plain: ParsedLetterText,
    has_quote: bool,
    quoted: Option<ParsedLetterText>,
}

pub(super) type LetterCacheKey = (String, bool, u64, usize);

pub(super) fn cached_letter_text(
    letter_id: &str,
    show_quote: bool,
    shown: &str,
) -> std::sync::Arc<CachedLetterBody> {
    let (h, len) = crate::view::str_cache_key(shown);
    let key = (letter_id.to_owned(), show_quote, h, len);
    LETTER_TEXT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(cached) = cache.get(&key)
            && cached.body.as_ref() == shown
        {
            return std::sync::Arc::clone(cached);
        }
        let (plain_raw, quoted_raw) = split_quote(shown);
        let has_quote = !quoted_raw.is_empty();
        let parsed = std::sync::Arc::new(CachedLetterBody {
            body: std::sync::Arc::from(shown),
            plain: parse_letter_text(plain_raw.trim_end_matches(['\r', '\n'])),
            has_quote,
            quoted: (show_quote && has_quote).then(|| parse_letter_text(&quoted_raw)),
        });
        cache.insert(key, std::sync::Arc::clone(&parsed), 0);
        parsed
    })
}

thread_local! {
    static LETTER_TEXT_CACHE: std::cell::RefCell<
        crate::view::BoundedCache<LetterCacheKey, std::sync::Arc<CachedLetterBody>>,
    > = std::cell::RefCell::new(crate::view::BoundedCache::with_cap(LETTER_CACHE_CAP));
}

pub(in crate::view) fn clear_cache() {
    LETTER_TEXT_CACHE.with(|cache| cache.borrow_mut().clear());
}

pub(super) fn parse_letter_text(text: &str) -> ParsedLetterText {
    static URLS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let urls = URLS.get_or_init(|| regex::Regex::new(r#"https?://[^\s<>"]+"#).unwrap());
    let mut content = String::new();
    let mut links = Vec::new();
    let mut previous = 0;
    for found in urls.find_iter(text) {
        let raw = found
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
        let Ok(url) = url::Url::parse(raw) else {
            continue;
        };
        if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
            continue;
        }
        content.push_str(&text[previous..found.start()]);
        let start = content.len();
        content.push_str(&url[url::Position::BeforeHost..url::Position::AfterPort]);
        if url.path().len() > 1 || url.query().is_some() {
            content.push_str("/…");
        }
        let end = content.len();
        links.push((start..end, raw.to_owned()));
        previous = found.start() + raw.len();
    }
    content.push_str(&text[previous..]);
    ParsedLetterText { content, links }
}

pub(super) fn render_parsed_letter_text(
    parsed: &ParsedLetterText,
    k: &Kit,
    color: rune::Color,
) -> El {
    let spans: Vec<rune::Span> = parsed
        .links
        .iter()
        .map(|(range, _)| {
            rune::Span::new(range.start, range.end)
                .color(k.c.text_accent)
                .underline(k.c.text_accent)
        })
        .collect();
    let body = rune::rich(parsed.content.clone(), spans)
        .font(crate::theme::font(k, 13.0, 400.0))
        .color(color)
        .wrap_anywhere()
        .selectable(true)
        .on_link(|s: &mut State, url, _| s.dispatch(Action::OpenUrl(url.to_owned())));
    parsed.links.iter().fold(body, |body, (range, raw)| {
        body.link(rune::Link::new(range.clone(), raw.clone()).help(raw.clone()))
    })
}

/// Mail dates arrive in UTC; the list shows today's time or the day, the letter both.
pub(in crate::view) fn when(raw: Option<&str>, language: &str, full: bool) -> String {
    let raw = raw.unwrap_or("");
    let Ok(at) = chrono::DateTime::parse_from_rfc3339(raw) else {
        return raw.to_owned();
    };
    let at = at.with_timezone(&chrono::Local);
    let today = at.date_naive() == chrono::Local::now().date_naive();
    if full {
        format!(
            "{} {}",
            crate::view::written_day(at.date_naive(), language, true),
            at.format("%H:%M")
        )
    } else if today {
        at.format("%H:%M").to_string()
    } else {
        crate::view::written_day(at.date_naive(), language, false)
    }
}

// A native HTML view scrolls independently. Bound its siblings so a long recipient
// or attachment list cannot push the entire message out of the window.
pub(super) fn letter_section(k: &Kit, group: El, inline_html: bool, limit: f32) -> El {
    if inline_html {
        crate::view::parts::bare_dialog_scroll(
            k,
            group
                .max_h(limit)
                .min_h(44.0)
                .shrink()
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                }),
        )
    } else {
        group
    }
}

pub(super) fn letter_heading(
    l: &Letter,
    language: &str,
    star: Option<El>,
    inline_html: bool,
    k: &Kit,
) -> El {
    use crate::view::reader;
    let subject = l
        .subject
        .clone()
        .filter(|subject| !subject.trim().is_empty())
        .unwrap_or_else(|| tr("（无主题）"));
    let date = when(l.date.as_deref(), language, true);
    let mut rows = vec![
        row()
            .key("mail-head")
            .w_full()
            .center_y()
            .min_h(36.0)
            .py(4.0)
            .gap(8.0)
            .flex_wrap()
            .child(
                text(subject)
                    .font(crate::theme::font(k, 15.0, 600.0))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(164.0)
                    .wrap_anywhere()
                    .selectable(true),
            )
            .child(
                row()
                    .center_y()
                    .gap(6.0)
                    .children((!date.is_empty()).then(|| small(date, k).shrink()))
                    .children(star),
            ),
    ];
    let label_width = address_label_width(k, ["发件人", "收件人", "抄送"]);
    for (key, label, address) in [
        ("mail-from", "发件人", l.from.clone().unwrap_or_default()),
        ("mail-to", "收件人", l.to.join(", ")),
        ("mail-cc", "抄送", l.cc.join(", ")),
    ] {
        if !address.trim().is_empty() {
            rows.push(
                reader::fact_with_width(k, label, reader::value(k, address), label_width).key(key),
            );
        }
    }
    let fields =
        letter_section(k, crate::view::grouped(k, rows), inline_html, 184.0).key("mail-envelope");
    col()
        .w_full()
        .gap(12.0)
        .key(format!("mail-letter-{}", l.id))
        .child(fields)
}

pub(super) fn message_card(
    k: &Kit,
    body: Option<El>,
    files: Vec<El>,
    inline_html: bool,
) -> Option<El> {
    if body.is_none() && files.is_empty() {
        return None;
    }
    let mut card = crate::theme::card(k).key("mail-reading-card").px(10.0);
    if inline_html {
        card = card.grow(1.0);
    }
    if let Some(body) = body {
        card = card.child(body);
        if !files.is_empty() {
            card = card.child(crate::theme::hairline(k).key("mail-attachment-divider"));
        }
    }
    if !files.is_empty() {
        let list = crate::view::divided(k, files).py(4.0);
        card = card.child(letter_section(k, list, inline_html, 96.0).key("mail-attachments"));
    }
    Some(card)
}

pub(super) fn letter_body(k: &Kit, mut content: El, truncated: bool) -> El {
    if truncated {
        content = content.child(note(tr("邮件正文过长，当前只显示部分内容。"), k));
    }
    // Keep text selection and the moving quote above the attachment rows.
    content
        .key("mail-letter")
        .w_full()
        .py(10.0)
        .gap(8.0)
        .clip_rounded(0.0)
}

pub(super) fn letter_text(
    l: &Letter,
    (shown, truncated): (&str, bool),
    expanded: bool,
    toggle: impl Fn(&mut State) + 'static,
    k: &Kit,
) -> Option<El> {
    if shown.trim().is_empty() && !truncated {
        return None;
    }
    let parsed = cached_letter_text(&l.id, expanded, shown);
    let mut letter = col();
    let has_plain = !parsed.plain.content.trim().is_empty();
    if has_plain {
        letter = letter.child(render_parsed_letter_text(&parsed.plain, k, k.c.text_base));
    }
    if parsed.has_quote {
        if has_plain {
            letter = letter.child(crate::theme::hairline(k));
        }
        letter = letter.child(
            crate::view::quiet_disclosure(k, "mail-toggle-quote", tr("引用的原文"), expanded)
                .px(4.0)
                .mx(-4.0)
                .radius(crate::theme::radius::XS)
                .focus_halo(k, crate::theme::radius::XS)
                .on_press(toggle),
        );
        if let Some(quoted) = &parsed.quoted {
            letter = letter.child(render_parsed_letter_text(quoted, k, k.c.text_muted));
        }
    }
    Some(letter_body(k, letter, truncated))
}

pub(super) fn part_row(part: &Part, k: &Kit) -> El {
    list_line_static(
        32.0,
        Some(file_mark(&part.name, k)),
        row_title(part.name.clone(), k, false).truncate_middle(),
        Some(row_subtitle(size_label(part.size), k, false)),
    )
}

/// A saved letter can be read without binding a view to the currently active mailbox.
pub(in crate::view) fn chat_letter(l: &Letter, language: &str, expanded: bool, k: &Kit) -> El {
    let content = letter_text(
        l,
        (&l.text, l.truncated),
        expanded,
        |s| {
            if let Some(p) = &mut s.source_preview {
                p.toggle_quote();
            }
        },
        k,
    );
    let rows = l.attachments.iter().map(|p| part_row(p, k)).collect();
    letter_heading(l, language, None, false, k).children(message_card(k, content, rows, false))
}

pub(super) fn letter(s: &View<'_>, k: &Kit) -> El {
    let b = s.mail.mailbox().unwrap();
    let l = b.letter.as_ref().unwrap();
    let blocked = s.mail.busy || !s.ready || s.mail.session.is_none();
    let star = (!b.pop()).then(|| {
        star_button(
            s,
            k,
            "mail-letter-star".into(),
            l.id.clone(),
            b.is_flagged(&l.id),
            blocked,
        )
    });
    let inline_html = l.html && PAGES;
    let mut body = letter_heading(l, &s.language, star, inline_html, k);
    let content = if inline_html {
        body = body.grow(1.0).min_h(0.0);
        let page = col().child(crate::view::content::mail(
            s,
            k,
            s.mail.current.as_deref().unwrap(),
        ));
        // Leave room for the native page, its optional selection row and the card insets.
        let min_height = 100.0
            + if s.selection_bar.is_empty() {
                0.0
            } else {
                36.0
            };
        Some(
            letter_body(k, page, l.truncated)
                .grow(1.0)
                .min_h(min_height),
        )
    } else {
        letter_text(
            l,
            l.shown_text(!PAGES),
            b.show_quote,
            s.action(|s: &mut State| {
                if let Some(b) = s.mail.mailbox_mut() {
                    b.show_quote = !b.show_quote;
                }
            }),
            k,
        )
    };
    let rows = l
        .attachments
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let id = l.id.clone();
            let mut line = part_row(part, k);
            {
                let id = id.clone();
                let name = part.name.clone();
                let key = crate::view::icon_key::icon_key_corner(
                    format!("mail-download-part-{index}"),
                    tr("下载到这台设备"),
                    &crate::view::icons::DOWNLOAD,
                    28.0,
                    crate::theme::radius::XS,
                    k,
                    crate::view::icon_key::Look::default().disabled(blocked),
                    |_| {},
                )
                .help(tr("下载"));
                line = line.child(if blocked {
                    key
                } else {
                    key.on_press(s.tx(move |s: &mut State, tx| {
                        if let Some(scope) = s.mail.scope().filter(|scope| scope.address.is_some())
                        {
                            crate::desktop::downloads::request_mail(
                                s,
                                scope,
                                id.clone(),
                                index,
                                &name,
                                tx,
                            );
                        }
                    }))
                });
            }
            line.child(tool_corner(
                s,
                format!("mail-save-part-{index}"),
                "存到主服务器",
                &crate::view::panels::icons::SERVER,
                crate::theme::radius::XS,
                blocked,
                k,
                move |s| {
                    let id = id.clone();
                    invoke(s, |scope| MailAction::SaveAttachment { scope, id, index });
                },
            ))
        })
        .collect();
    body.children(message_card(k, content, rows, inline_html))
        .children(s.hooks.decorators().mail_client_letter_strip(s, k))
}

pub(in crate::view) fn split_quote(text: &str) -> (String, String) {
    let lines = text.lines().collect::<Vec<_>>();
    let quoted = lines.iter().position(|line| {
        let l = line.trim().to_ascii_lowercase();
        line.starts_with('>')
            || (l.starts_with("--")
                && (l.contains("original message")
                    || l.contains("原始邮件")
                    || l.contains("回复的原邮件")))
            || (l.starts_with("on ") && l.ends_with(" wrote:"))
            || l.ends_with("写道：")
            || l.ends_with("写道:")
    });
    let Some(at) = quoted else {
        return (text.to_owned(), String::new());
    };
    (lines[..at].join("\n"), lines[at..].join("\n"))
}
