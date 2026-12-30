//! Source cards in the composer and the sent timeline use the same reading surface.
//! Only an explicit click reads an attachment. It never follows a mailbox UID.
use super::*;
use crate::{
    composition::{MessageReply, WidgetCard},
    desktop::{content::Request, downloads},
    mail_operations::{Letter, snapshot},
};
use std::{sync::mpsc, time::Duration};

pub(crate) struct Preview {
    session: Option<u32>,
    view: u64,
    body: Body,
}

enum Body {
    Loading(mpsc::Receiver<Option<Letter>>),
    Mail { letter: Box<Letter>, expanded: bool },
    Unavailable,
    Quote(Box<MessageReply>),
}

impl Preview {
    pub(super) fn title(&self) -> String {
        match &self.body {
            Body::Quote(quote) => quote
                .name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| tr("挂件")),
            _ => tr("邮件"),
        }
    }

    pub(super) fn toggle_quote(&mut self) {
        if let Body::Mail { expanded, .. } = &mut self.body {
            *expanded = !*expanded;
        }
    }
}

pub(super) fn open_mail(s: &State, request: &Request) -> Option<Preview> {
    let Request::File { bot, id, name } = request else {
        return None;
    };
    if crate::attachments::attachment_kind(name) != Some("mail") {
        return None;
    }
    let (send, receive) = mpsc::sync_channel(1);
    let api = downloads::current_api();
    let session = s.backend_session;
    let id = id.clone();
    let path = downloads::attachment_route(bot, &id);
    let body = std::thread::Builder::new()
        .name("read-chat-mail".into())
        .spawn(move || {
            let letter = api
                .filter(|a| a.is_current() && a.session() == session)
                .and_then(|api| {
                    api.bytes_limited(&path.ok()?, crate::attachments::MAX_FILE_BYTES)
                        .ok()
                })
                .and_then(|bytes| snapshot::read(id, &bytes));
            let _ = send.send(letter);
        })
        .map_or(Body::Unavailable, |_| Body::Loading(receive));
    Some(Preview {
        session,
        view: s.chat_view,
        body,
    })
}

fn current(s: &State, p: &Preview) -> bool {
    s.backend_session == p.session && s.chat_view == p.view
}

pub(super) fn poll(s: &mut State, tx: &mut rune::Tx) -> bool {
    let Some(p) = &s.source_preview else {
        return false;
    };
    if !super::context_menu::shows(s, "content") {
        s.source_preview = None;
        return true;
    }
    if !current(s, p) {
        super::content::close(s);
        return true;
    }
    let Body::Loading(rx) = &p.body else {
        return false;
    };
    match rx.try_recv() {
        Err(mpsc::TryRecvError::Empty) => {
            tx.wake_after(Duration::from_millis(40));
            false
        }
        result => {
            let p = s.source_preview.as_mut().unwrap();
            p.body = result
                .ok()
                .flatten()
                .map_or(Body::Unavailable, |letter| Body::Mail {
                    letter: Box::new(letter),
                    expanded: false,
                });
            true
        }
    }
}

pub(super) fn panel(s: &State, k: &Kit, p: &Preview) -> El {
    if !current(s, p) {
        return super::loading(k);
    }
    let body = match &p.body {
        Body::Loading(_) => return super::loading(k),
        Body::Quote(quote) => read_quote(quote, k),
        Body::Mail { letter, expanded } => mail::chat_letter(letter, &s.language, *expanded, k),
        Body::Unavailable => {
            return col()
                .w_full()
                .grow(1.0)
                .center()
                .gap(8.0)
                .child(
                    text(genmubot_client_core::i18n::t("无法预览此文件", &[]))
                        .font(font(k, 13.0, 400.0))
                        .color(k.c.text_muted),
                )
                .child(button_off(
                    "retry-chat-mail",
                    tr("重试"),
                    k,
                    !s.ready,
                    |s| {
                        if let Some(request) = s.content.as_ref() {
                            s.source_preview = open_mail(s, request);
                        }
                    },
                ));
        }
    };
    parts::dialog_scroll(
        k,
        col()
            .key("chat-mail-preview")
            .grow(1.0)
            .min_h(0.0)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .child(super::reader::column(s, body)),
    )
}

fn compact(
    k: &Kit,
    mark: El,
    title: &str,
    detail: &str,
    width: f32,
    button: El,
    trailing: Option<El>,
) -> El {
    let enabled = button.handlers.get().is_some_and(|h| h.on_press.is_some());
    let button = super::icon_key::keeps_typing(button, super::quota::PHONE)
        .role("button")
        .label(if detail.is_empty() {
            title.to_owned()
        } else {
            format!("{title}, {detail}")
        })
        .focusable(enabled)
        .disabled(!enabled)
        .min_w(0.0)
        .grow(1.0)
        .center_y()
        .gap(9.0)
        .px(10.0)
        .py(7.0)
        .radius(crate::theme::radius::MD)
        .child(mark)
        .child(super::titled(
            k,
            text(title)
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base)
                .group_color(k.c.text_accent)
                .max_lines(1)
                .truncate(),
            detail,
            k.c.text_muted,
        ));
    let button = if enabled {
        super::list_row::states(k, button, false)
    } else {
        button
    };
    if let Some(key) = trailing {
        crate::theme::raise_on(k, row(), crate::theme::face_fill(k))
            .min_w(0.0)
            .w_full()
            .max_w(width)
            .shrink()
            .center_y()
            .radius(crate::theme::radius::MD)
            .child(button.corners([crate::theme::radius::MD, 0.0, 0.0, crate::theme::radius::MD]))
            .child(key.mr(4.0))
    } else {
        crate::theme::inset(k)
            .min_w(0.0)
            .max_w(width)
            .shrink()
            .child(row().w_full().min_w(0.0).center_y().child(button))
    }
}

pub(super) fn mail_title(file: &Value) -> String {
    let name = file["filename"].as_str().unwrap_or("");
    let subject = file["mail"]["subject"]
        .as_str()
        .unwrap_or_else(|| name.rsplit_once('.').map_or(name, |(title, _)| title))
        .trim();
    if subject.is_empty() {
        tr("（无主题）")
    } else {
        subject.to_owned()
    }
}

pub(super) fn mail_card(s: &State, file: &Value, k: &Kit, width: f32, trailing: Option<El>) -> El {
    let name = file["filename"].as_str().unwrap_or("").to_owned();
    let id = file["id"].as_str().unwrap_or("").to_owned();
    let bot = file["bot_id"]
        .as_str()
        .or(s.selected.as_deref())
        .unwrap_or("")
        .to_owned();
    let title = mail_title(file);
    let meta = &file["mail"];
    let mut sender = mail::display_name(meta["from"].as_str().unwrap_or(""));
    if sender.is_empty() {
        sender = tr("邮件");
    }
    let date = mail::when(meta["date"].as_str(), &s.language, false);
    // Two side by side on a phone have room for their titles only.
    let detail = if trailing.is_some() && width < 300.0 {
        String::new()
    } else if date.is_empty() {
        sender
    } else {
        format!("{sender}\u{2003}{date}")
    };
    let mark = rune::icon(&panels::icons::MAIL, 20.0).color(k.c.icon_base);
    let mut button = row().key(if trailing.is_some() {
        format!("attachment-open-{id}")
    } else {
        format!("file-open-{id}")
    });
    if s.ready && !id.is_empty() && !bot.is_empty() {
        if trailing.is_none() {
            let target = super::context_menu::Target::File {
                bot: bot.clone(),
                id: id.clone(),
                name: name.clone(),
                open: true,
            };
            button = button.on_secondary_press(move |s: &mut State, at, _| {
                super::context_menu::open(s, target.clone(), at)
            });
        }
        button = button.on_press(move |s: &mut State| {
            super::content::open_file(s, bot.clone(), id.clone(), name.clone())
        });
    }
    compact(k, mark, &title, &detail, width, button, trailing)
}

fn line_label(s: &str) -> String {
    // The wide space between two facts stays.
    s.split(|c: char| c.is_whitespace() && c != '\u{2003}')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(256)
        .collect()
}

pub(super) fn summary(kind: &str, title: &str, meta: &str) -> WidgetCard {
    WidgetCard {
        kind: kind.into(),
        title: line_label(title),
        meta: line_label(meta),
        target: String::new(),
    }
}

pub(super) fn describe(kind: &str, node: &Value, name: &str) -> WidgetCard {
    let p = &node["p"];
    let part = &node["c"][0];
    let row = &part["p"];
    let root = p["source"].as_str().or_else(|| p["title"].as_str());
    let single = part["t"] == "row" && node["c"].as_array().is_some_and(|parts| parts.len() == 1);
    let title = row["title"]
        .as_str()
        .filter(|_| single)
        .or_else(|| p["title"].as_str())
        .or_else(|| p["hero"].as_str())
        .or(root)
        .unwrap_or(name);
    let mut card = summary(kind, title, root.filter(|&v| v != title).unwrap_or(name));
    if !single {
        return card;
    }
    let target = row["open"]
        .as_str()
        .filter(|url| {
            url.len() <= 4096 && url.starts_with("https://") && !url.contains(char::is_control)
        })
        .unwrap_or("");
    match connector_widget::app(kind) {
        "github" => {
            let (Some(repo), Some(number)) =
                (row["pull"]["repo"].as_str(), row["pull"]["number"].as_u64())
            else {
                return card;
            };
            let state = row["notes"][0][0].as_str().unwrap_or("");
            card.meta = line_label(&format!(
                "{repo} #{number}{}{}",
                if state.is_empty() { "" } else { "\u{2003}" },
                state
            ));
            card.target = target.into();
        }
        "notion" if row["notion"] == target => card.target = target.into(),
        "calendar" => {
            let meta = [root, row["meta"].as_str()]
                .into_iter()
                .flatten()
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>();
            card.meta = line_label(&meta.join("\u{2003}"));
            if target != "https://calendar.google.com" {
                card.target = target.into();
            }
        }
        _ => {}
    }
    card
}

/// `brief` leaves the title alone on the card, where two of them share a phone's row.
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn widget_card_in(
    s: &State,
    quote: &MessageReply,
    card: &WidgetCard,
    draft: bool,
    brief: bool,
    index: usize,
    conv: Option<crate::composition::Conversation>,
    k: &Kit,
) -> El {
    let extra = index.checked_sub(1).and_then(|i| quote.sources.get(i));
    let name = extra
        .map(|source| source.name.as_str())
        .or(quote.name.as_deref())
        .unwrap_or("");
    let mark = match connector_widget::app(&card.kind) {
        "mail" => rune::icon(&panels::icons::MAIL, 20.0).color(k.c.icon_base),
        "widget" => rune::icon(&icons::LAYOUT_DASHBOARD, 20.0)
            .color(k.c.icon_base)
            .group_color(k.c.text_accent),
        app => panels::connections::brand_mark_sized(app, 20.0, k),
    };
    let mark = match connector_widget::team_icon(&card.kind, k) {
        Some(team) => row().center_y().gap(3.0).child(mark).child(team),
        None => mark,
    };
    let detail = if card.meta.is_empty() || card.meta == card.title {
        name
    } else {
        &card.meta
    };
    let key = if draft {
        "composer-reply"
    } else {
        "message-quote"
    };
    let key = if index == 0 {
        key.to_owned()
    } else {
        format!("{key}-{index}")
    };
    let saved = MessageReply::widget(crate::composition::WidgetSource {
        name: name.to_owned(),
        card: card.clone(),
        text: extra.map_or(&quote.text, |source| &source.text).clone(),
    });
    let view = s.chat_view;
    let session = s.backend_session;
    let button = row()
        .key(format!("{key}-open"))
        .on_press(move |s: &mut State| {
            if view == s.chat_view && session == s.backend_session {
                open_quote(s, &saved);
            }
        });
    let remove = draft.then(|| {
        super::icon_button_corner(
            if index == 0 {
                "composer-cancel-reply".into()
            } else {
                format!("composer-cancel-reply-{index}")
            },
            format!("{} {}", tr("移除"), card.title),
            &icons::X,
            24.0,
            crate::theme::radius::XS,
            k,
            move |s| {
                if let Some(conv) = &conv {
                    if s.backend_session == session {
                        s.remove_source_for(conv.clone(), index);
                    }
                } else if s.chat_view == view && s.backend_session == session {
                    s.remove_source(index);
                }
            },
        )
    });
    let shown = compact(
        k,
        mark,
        &card.title,
        if brief { "" } else { detail },
        if draft { 300.0 } else { 320.0 },
        button,
        remove,
    );
    if draft {
        row().key(key).min_w(0.0).w_full().max_w(300.0).child(shown)
    } else {
        shown.key(key)
    }
}

fn open_quote(s: &mut State, quote: &MessageReply) {
    if let Some(card) = &quote.card
        && s.ready
        && !card.target.is_empty()
        && connector_widget::open_reference(s, card)
    {
        return;
    }
    super::bot_details::take_library_preview(s);
    s.image_region = None;
    s.content = None;
    s.content_link = None;
    s.content_status = None;
    s.source_preview = Some(Preview {
        session: s.backend_session,
        view: s.chat_view,
        body: Body::Quote(Box::new(quote.clone())),
    });
    super::popout::show(s, "content");
}

/// A saved list is a copy of that moment, without the widget's live controls.
fn read_quote(quote: &MessageReply, k: &Kit) -> El {
    let mut body = col().w_full().gap(10.0).key("widget-snapshot");
    let mut rows = Vec::new();
    let mut first = true;
    let mut lines = quote
        .text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .peekable();
    while let Some(line) = lines.next() {
        let label = line.trim_start_matches("# ").trim_matches('*');
        if first && quote.name.as_deref() == Some(label) && lines.peek().is_some() {
            continue;
        }
        if let Some(item) = line.strip_prefix("- ") {
            let (title, meta) = item
                .strip_prefix('[')
                .and_then(|part| part.rsplit_once("]("))
                .and_then(|(title, link)| {
                    link.split_once(") · ")
                        .map(|(_, meta)| (title, meta))
                        .or_else(|| link.ends_with(')').then_some((title, "")))
                })
                .unwrap_or_else(|| item.split_once(" · ").unwrap_or((item, "")));
            let meta = quote
                .card
                .as_deref()
                .filter(|c| !c.target.is_empty() && !c.meta.is_empty() && c.title == title)
                .map_or(meta, |c| c.meta.as_str());
            let title = text(title)
                .font(font(k, 14.0, 500.0))
                .color(k.c.text_base)
                .wrap_anywhere()
                .selectable(true);
            let row = if meta.is_empty() {
                title
            } else {
                let meta_words = text(meta)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere();
                super::titled_with(k, title, meta, meta_words)
            };
            let row = col().min_w(0.0).w_full().py(7.0).child(row);
            rows.push(row);
        } else {
            if !rows.is_empty() {
                body = body.child(super::grouped(k, std::mem::take(&mut rows)));
            }
            let heading = first || label != line;
            // Widget buttons and image captions stay inert in a saved copy.
            let label = label
                .trim_start_matches('!')
                .strip_prefix('[')
                .and_then(|v| v.rsplit_once("]("))
                .filter(|(_, target)| target.ends_with(')'))
                .map_or(label, |(caption, _)| caption);
            if label.is_empty() {
                continue;
            }
            body = body.child(
                crate::theme::card(k).px(12.0).py(8.0).child(
                    text(label)
                        .font(font(
                            k,
                            if heading { 15.0 } else { 14.0 },
                            if heading { 600.0 } else { 400.0 },
                        ))
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .selectable(true),
                ),
            );
        }
        first = false;
    }
    if !rows.is_empty() {
        body = body.child(super::grouped(k, rows));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preview_tracks_width() {
        for (width, side) in [(640.0, 31.0), (390.0, 12.0), (640.0, 31.0)] {
            let s = State::default();
            s.popouts.width.set(Some(width));
            let mut rt = rune::Runtime::new(
                s,
                |s, _| {
                    let preview = Preview {
                        session: s.backend_session,
                        view: s.chat_view,
                        body: Body::Quote(Box::new(MessageReply::widget(
                            crate::composition::WidgetSource {
                                name: "Report".into(),
                                card: summary("widget", "Report", ""),
                                text: "Summary".into(),
                            },
                        ))),
                    };
                    panel(s, &crate::theme::kit(false), &preview)
                },
                (width, 300.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let elements = rt.elements();
            let left = |key: &str| {
                elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .expect(key)
                    .rect[0]
            };
            assert_eq!(left("widget-snapshot") - left("chat-mail-preview"), side);
        }
    }

    #[test]
    fn mail_open_state() {
        for (ready, id, bot, enabled) in [
            (true, "letter", "alpha", true),
            (false, "letter", "alpha", false),
            (true, "", "alpha", false),
            (true, "letter", "", false),
        ] {
            let mut rt = rune::Runtime::new(
                State {
                    ready,
                    messages: vec![json!({"id":id,"bot_id":bot,"filename":"report.eml"})],
                    ..State::default()
                },
                |s, _| mail_card(s, &s.messages[0], &crate::theme::kit(false), 320.0, None),
                (360.0, 120.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let open = rt
                .elements()
                .into_iter()
                .find(|e| e.role == "button")
                .unwrap();
            assert_eq!(open.disabled, !enabled);
            assert_eq!(open.focusable, enabled);
        }
    }

    #[test]
    fn a_closed_or_switched_preview_discards_late_mail() {
        for switch in ["bot", "account", "close"] {
            let (send, receive) = mpsc::channel();
            let mut s = State {
                backend_session: Some(5),
                chat_view: 7,
                panel: Some("content".into()),
                source_preview: Some(Preview {
                    session: Some(5),
                    view: 7,
                    body: Body::Loading(receive),
                }),
                ..State::default()
            };
            match switch {
                "bot" => s.chat_view += 1,
                "account" => s.backend_session = Some(6),
                _ => s.panel = Some("settings".into()),
            }
            send.send(Some(Letter::default())).unwrap();
            assert!(poll(&mut s, &mut rune::Tx::default()));
            assert!(s.source_preview.is_none());
            if switch == "close" {
                assert_eq!(s.panel.as_deref(), Some("settings"));
            }
        }
    }

    #[test]
    fn only_the_visible_event_summary_survives_the_drag() {
        let node = json!({"t":"card","p":{"title":"Monday"},"c":[{"t":"row","p":{
            "title":"Weekly meeting","meta":"09:00","open":"https://calendar.google.com",
            "calendar_event":{"attendees":["hidden@example.test"],"id":"internal","meeting_url":"private"}
        }}]});
        let card = describe("team-calendar", &node, "Calendar");
        assert_eq!(card.title, "Weekly meeting");
        assert_eq!(card.meta, "Monday\u{2003}09:00");
        assert_eq!(card.kind, "team-calendar");
        assert!(card.target.is_empty());
        let wire = serde_json::to_string(&card).unwrap();
        for hidden in ["hidden@example", "internal", "private"] {
            assert!(!wire.contains(hidden));
        }
    }

    #[test]
    fn bubble_source_cards_use_inset_and_snapshot_prose_stands_on_cards() {
        let k = crate::theme::kit(false);
        let in_bubble = compact(&k, el(), "Report.pdf", "12 KB", 320.0, row(), None);
        assert_eq!(in_bubble.vis.fill, crate::theme::inset(&k).vis.fill);
        let in_draft = compact(&k, el(), "Report.pdf", "12 KB", 300.0, row(), Some(el()));
        assert_eq!(
            in_draft.vis.fill,
            crate::theme::raise_on(&k, row(), crate::theme::face_fill(&k))
                .vis
                .fill
        );

        let quote = MessageReply {
            entry: 0,
            from: crate::composition::ReplyFrom::Bot,
            name: Some("Sprint".into()),
            text: "# Sprint\nSummary note\n- Task A · Open".into(),
            card: None,
            sources: Vec::new(),
        };
        let snap = read_quote(&quote, &k);
        assert_eq!(snap.children.len(), 2);
        for child in &snap.children {
            assert!(
                child.vis.fill.a > 0.0,
                "every section in read_quote must sit on a card ground"
            );
        }
    }
}
