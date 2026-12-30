//! Native conversation title, bookmarks and composer.
use super::*;
use crate::model::ThreadTools;

#[path = "composer_mentions.rs"]
pub(crate) mod mentions;

pub(crate) const CLOSE_THREAD_PANEL: &str = "close-thread";
pub(super) const CLOSE_THREAD_TITLE: &str = "关闭对话？";
const CLOSE_THREAD_DETAILS: &str = "这段对话会从聊天里消失，Bot 的记忆还在。";
pub(super) const SEND_MODE: &str = "composer-queue-send";
pub(super) const SEND_MENU: &str = "composer-send-options";
pub(crate) const THREAD_MENU: &str = "chat-thread-picker";
pub(crate) const MORE_MENU: &str = "chat-more";
/// The context ring in the toolbar.
pub(crate) const CONTEXT_MENU: &str = "dev-capsule-context";
pub(super) const READINESS_PANEL: &str = "chat-development-readiness";
pub(super) const COMPUTER_GRANTS_PANEL: &str = "chat-computer-grants";
pub(super) const COMPUTER_GRANTS_TITLE: &str = "我的电脑授权";

mod composer;
mod dev_context;
pub(super) mod find;
mod thread_menus;

pub(crate) use composer::{can_start_thread, close_queue_editor, goes_on_typing, typing};
pub(super) use composer::{
    chat_text_input, close_over_chat, send_key, submits_on_enter, type_next,
};
pub(super) use composer::{cycle_thread, send_menu, start_new_thread_shortcut, switch_visible_bot};
pub(super) use dev_context::{
    ContextCategoryKey, ContextTone, DevContextMeter, context_eligible, context_meter,
    format_context_tokens,
};
pub(crate) use dev_context::{dev_context_path, sync_dev_context};
pub(super) use thread_menus::{
    archived, choice_title, close_thread_details, close_thread_panel, conversation_choices,
    more_menu, thread_menu, thread_picker,
};

use composer::*;
use dev_context::*;
use thread_menus::*;

pub(in crate::view) fn is_legacy_room(bot: &Value) -> bool {
    bot["members"].is_array() && bot["room_mode"] != super::room::COMMANDER
}

pub(in crate::view) fn bot_accepts_attachments(s: &State, id: &str) -> bool {
    s.bots
        .iter()
        .find(|b| b["id"].as_str() == Some(id))
        .is_some_and(|b| !is_legacy_room(b))
        && (s.selected.as_deref() != Some(id) || (!archived(s) && !s.editing_current_turn()))
}

pub(in crate::view) fn accepts_attachments(s: &State) -> bool {
    !archived(s)
        && s.selected.as_deref().is_some_and(|id| {
            !s.bots
                .iter()
                .find(|b| b["id"].as_str() == Some(id))
                .is_some_and(is_legacy_room)
        })
}

/// The window toolbar: two strips on one quiet ground. `links` lead out of the conversation;
/// `keys` are the side panel's tabs, each opening its own and closing it again, and More.
/// Opening the panel changes neither, so a second press at the same spot closes it.
fn toolbar(links: Vec<El>, keys: Vec<El>, inset: f32, k: &Kit) -> Option<El> {
    if links.is_empty() && keys.is_empty() {
        return None;
    }
    // Clay's sunken fill is the page's own colour.
    let ground = if crate::theme::is_clay(k) {
        crate::theme::clay_tint(k)
    } else {
        crate::theme::well_fill(k)
    };
    let strip = |key: &str, tools: Vec<El>| {
        (!tools.is_empty()).then(|| {
            row()
                .key(key)
                .min_w(0.0)
                .padding(inset)
                .gap(2.0)
                .center_y()
                .radius(crate::theme::radius::PILL)
                .fill(ground)
                .children(tools)
        })
    };
    Some(
        row()
            .key("chat-tools")
            .min_w(0.0)
            .min_h(32.0)
            .gap(STRIP_GAP)
            .center_y()
            .children(strip("chat-links", links))
            .children(strip("chat-keys", keys)),
    )
}

/// The room between the toolbar's two strips.
const STRIP_GAP: f32 = 8.0;
/// The ground a strip shows around its 28-point tools.
const STRIP_INSET: f32 = 2.0;

/// The width these take in the toolbar, each with the gap beside it.
fn span(tools: &[El]) -> f32 {
    let natural = |tool| {
        rune::el::layout::intrinsic_width_with(tool, &mut |words, spans, face| {
            rune::text::measure(words, spans, face, None).0
        })
    };
    tools.iter().map(|tool| natural(tool) + 2.0).sum()
}

/// Takes chips away, the repository first, until the rest fit into `left`.
fn fit(chips: &mut Vec<El>, left: f32) {
    while !chips.is_empty() && left < span(chips) {
        chips.remove(0);
    }
}

/// A phone's way to the virtual browser; a wide window has it among the toolbar's keys.
fn virtual_browser_pill(s: &State, k: &Kit, bot_id: &str) -> Option<El> {
    if !s.virtual_browser_active() {
        return None;
    }
    let (at, held) = browser_page(s);
    let caption = at.unwrap_or_else(|| tr("虚拟浏览器"));
    let dot_color = crate::theme::status(
        k.dark,
        if held {
            crate::theme::Kind::Warning
        } else {
            crate::theme::Kind::Success
        },
    )
    .fill;
    let bot_id = bot_id.to_owned();
    let mut pill = super::icon_key::keeps_typing(row(), super::quota::PHONE)
        .key("chat-virtual-browser-pill")
        .role("button")
        .label(format!("{}, {caption}", tr("虚拟浏览器")))
        .focusable(true)
        .focus_halo(k, crate::theme::radius::PILL)
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(crate::theme::radius::PILL)
        .hover(crate::theme::hover_fill(k))
        .press(k.c.pressed)
        .child(
            rune::icon(&icons::GLOBE, 14.0)
                .color(if held { k.c.text_accent } else { k.c.icon_base })
                .a11y_hidden(),
        )
        .child(
            el().size(6.0, 6.0)
                .radius(crate::theme::radius::PILL)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(caption)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                .max_w(180.0)
                .truncate(),
        );
    if held {
        pill = pill.child(super::badge::badge(
            tr("已接管"),
            super::badge::Tone::Warning,
            k,
        ));
    }
    let pill = pill.on_press(move |s: &mut State| {
        let target = super::chat_side::virtual_browser_bot_id(s).unwrap_or_else(|| bot_id.clone());
        super::panels::screen::open_virtual_browser_page(s, &target);
    });
    Some(crate::theme::surface(pill, s, k, 3))
}

/// The phone title is informational. Only the right panel opens the list. A wide chat only
/// reserves content height for the browser when there is one.
fn navigation_header(
    s: &State,
    k: &Kit,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
    settings_width: f32,
) -> El {
    let mut header = col()
        .key("chat-header")
        .w_full()
        .items_center()
        .gap(6.0)
        .pb(8.0);
    if narrow {
        // Keep a readable title beside Back. A wider phone or narrow desktop
        // can still fit the room's speaking mode instead of its icon.
        let spare = (settings_width / crate::theme::zoom(s) - 200.0).max(0.0);
        header = header.children(chat_tools(s, k, bot_id, bot, narrow, settings_width, spare));
    }
    header
        .children(narrow.then(|| virtual_browser_pill(s, k, bot_id)).flatten())
        .on_drawn_layout_tx(|s: &mut State, _, tx| {
            if !sync_side_reads(s) {
                tx.live_only();
            }
        })
}

/// Asks for what stands beside the messages and is out of date: the context figures, the saved
/// messages and, where they are in sight, the recent cards.
pub(crate) fn sync_side_reads(s: &mut State) -> bool {
    let cards = s.panel.as_deref() == Some(THREAD_MENU)
        || if super::island_dock::narrow(s) {
            // A member with only the shared chat has no selector until a card exists.
            s.chat_only()
                && s.private_thread.is_none()
                && s.threads.is_empty()
                && !s.messages.is_empty()
        } else {
            super::chat_side::on_overview(s)
        };
    sync_dev_context(s)
        | super::chat_side::sync_bookmarks(s)
        | (cards && super::chat_side::recent::sync(s))
        | (super::context_menu::shows(s, super::bot_exchange::CARD) && super::bot_exchange::sync(s))
}

fn chat_tools(
    s: &State,
    k: &Kit,
    bot_id: &str,
    bot: Option<&Value>,
    narrow: bool,
    settings_width: f32,
    spare: f32,
) -> Option<El> {
    let room = bot.is_some_and(|b| b["members"].is_array());
    let help = bot.is_some_and(|b| b["special"] == "cat");
    let key_size = if narrow { 32.0 } else { 28.0 };
    let mut keys = Vec::new();
    if help && !narrow {
        keys.push(help_back(k, key_size));
    }
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let (title, context, can_switch, pending) = heading(s, bot_id, bot, name);
    let collaborating = bot.is_some_and(|b| b["room_mode"] == super::room::COMMANDER);
    let mut links = Vec::new();
    if narrow {
        let drawer_content = !can_switch && super::chat_side::has_activity_or_bookmarks(s, bot_id);
        let show_side = (!room || super::coordination::viewing_history(s))
            && (can_switch
                || drawer_content
                || (!room && super::chat_side::recent::has_cards(s, bot_id)));
        let open = s.panel.as_deref() == Some(THREAD_MENU);
        // The drawer shows it itself.
        if show_side && !open {
            keys.extend(
                super::sidebar::approval_badge(pending, k)
                    .map(|badge| badge.key("thread-pending-badge")),
            );
        }
        if !room && let Some(bot) = bot {
            keys.push(phone_face(s, k, bot, bot_id, name, settings_width));
        }
        if show_side {
            s.motion.mark_mounted_anchor("chat-side-toggle");
            let label = tr(if drawer_content {
                "这段对话"
            } else if can_switch {
                "切换对话"
            } else {
                "近期交互"
            });
            let glyph = strip_glyph(k, &icons::PANEL_RIGHT, open);
            keys.push(
                strip_key(k, "chat-side-toggle", label, key_size, open, glyph)
                    .preserve_focus_on_press(!super::quota::PHONE)
                    .a11y_value(format!("{context}, {title}"))
                    .on_press(|s: &mut State| {
                        s.replies.recent_read = None;
                        open_panel(s, THREAD_MENU, None);
                        sync_side_reads(s);
                    }),
            );
        }
    } else {
        // Beside the keys: More, the strips' insets and the gap between them.
        let beside = key_size + 2.0 + 4.0 * STRIP_INSET + STRIP_GAP;
        let left = spare - beside - span(&keys);
        let whole = !room || super::coordination::viewing_history(s);
        let (tabs, out) = side_keys(s, k, (bot_id, bot), (room, whole), left, settings_width);
        keys.extend(tabs);
        links = out;
    }
    if room
        && !narrow
        && let Some(room_bot) = bot
    {
        let room_id = bot_id.to_owned();
        let show_title = collaborating || spare >= 460.0;
        let mut chip = capsule_chip(
            k,
            "room-members-btn",
            Some(format!("{name}, {}", tr("成员和名称"))),
        )
        .gap(5.0)
        .help(format!("{name}, {}", tr("成员和名称")))
        .disabled(s.busy || !s.ready);
        if s.busy || !s.ready {
            chip = chip
                .focusable(false)
                .hover(Color::TRANSPARENT)
                .press(Color::TRANSPARENT);
        } else {
            chip = chip.on_press(move |s: &mut State| super::room::open(s, Some(&room_id)));
        }
        chip = chip.children(room_bot.list("members").iter().filter_map(|id| {
            let member = s.bots.iter().find(|b| b["id"] == *id)?;
            Some(crate::art::avatar(s, member, 20., k.dark))
        }));
        if show_title {
            chip = chip.child(
                text(name)
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_base)
                    .max_lines(1)
                    .max_w(140.0)
                    .truncate(),
            );
        }
        keys.push(chip);
    }
    if more_menu_flags(s, bot, narrow).any() {
        s.motion.mark_mounted_anchor(MORE_MENU);
        let open = s.panel.as_deref() == Some(MORE_MENU);
        keys.push(
            super::icon_key::keeps_typing(
                strip_key(
                    k,
                    MORE_MENU,
                    tr("更多操作"),
                    key_size,
                    false,
                    strip_glyph(k, &icons::DOTS, false),
                ),
                super::quota::PHONE,
            )
            .expanded(open)
            .fill(if open {
                crate::theme::hover_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .on_press(|s: &mut State| open_panel(s, MORE_MENU, None)),
        );
    }
    let tools = toolbar(links, keys, if narrow { 0.0 } else { STRIP_INSET }, k);
    if !narrow {
        return tools;
    }
    let caption = if help {
        tr("问小猫")
    } else if room || title == name {
        name.to_owned()
    } else {
        format!("{name}\u{2003}{title}")
    };
    let heading_el = if room {
        let room_id = bot_id.to_owned();
        row()
            .key("chat-heading-btn")
            .role("button")
            .label(format!("{caption}, {}", tr("成员和名称")))
            .help(format!("{caption}, {}", tr("成员和名称")))
            .focusable(s.ready && !s.busy)
            .disabled(!s.ready || s.busy)
            .focus_halo(k, crate::theme::radius::SM)
            .radius(crate::theme::radius::SM)
            .px(4.0)
            .min_h(28.0)
            .center_y()
            .min_w(0.0)
            .grow(1.0)
            .hover(if s.ready && !s.busy {
                crate::theme::hover_fill(k)
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |s: &mut State| {
                if s.ready && !s.busy {
                    super::room::open(s, Some(&room_id));
                }
            })
            .child(
                text(caption)
                    .key("chat-heading")
                    .font(font(k, 14.0, 600.0))
                    .color(k.c.text_base)
                    .min_w(0.0)
                    .truncate(),
            )
    } else {
        text(caption)
            .key("chat-heading")
            .role("heading")
            .help(format!("{title}, {context}"))
            .font(font(k, 14.0, 600.0))
            .color(k.c.text_base)
            .min_w(0.0)
            .grow(1.0)
            .truncate()
    };
    let controls = row()
        .key("chat-navigation")
        .w_full()
        .min_h(36.0)
        .gap(4.0)
        .center_y()
        .px(0.)
        .child(if help {
            help_back(k, 32.0)
        } else {
            round_icon_button(
                "back-bots",
                tr(if room {
                    "返回协作列表"
                } else {
                    "返回 Bot 列表"
                }),
                &icons::ARROW_LEFT,
                32.0,
                k,
                move |s| {
                    s.deselect_bot();
                    if room {
                        island_dock::show(s, island_dock::COLLAB);
                    }
                },
            )
            .focus_return(format!("bot-{bot_id}"))
        })
        .child(heading_el)
        .children(tools);
    Some(controls)
}

fn help_back(k: &Kit, size: f32) -> El {
    round_icon_button(
        "help-back",
        tr("返回"),
        &icons::ARROW_LEFT,
        size,
        k,
        |s| {
            let typing = typing(s, super::quota::PHONE);
            s.leave_help();
            s.composer.focused |= typing;
        },
    )
}

/// The right-hand toolbar is independent of the Bot list and its placement.
pub(super) fn corner_tools(s: &State, k: &Kit, settings_width: f32, room: f32) -> Option<El> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id);
    chat_tools(s, k, id, bot, false, settings_width, room)
}

/// The face on a phone, which has no Overview to show the Bot in: it opens the Bot's settings.
fn phone_face(
    s: &State,
    k: &Kit,
    bot: &Value,
    bot_id: &str,
    name: &str,
    settings_width: f32,
) -> El {
    let glyph = crate::art::avatar(s, bot, FACE, k.dark);
    let editable = super::bot_details::has_side_settings(bot);
    if !editable {
        let face = capsule_chip(k, "chat-bot-avatar", None)
            .px((32.0 - FACE) / 2.0)
            .h(32.0)
            .role("img")
            .label(name)
            .help(name)
            .child(glyph.a11y_hidden());
        return super::icon_key::say_name(face, name.to_owned());
    }
    let id = bot_id.to_owned();
    let label = format!("{name}, {}", tr("Bot 设置"));
    strip_key(k, "chat-bot-avatar", label, 32.0, false, (glyph, FACE)).on_press(
        move |s: &mut State| {
            if s.selected.as_deref() == Some(id.as_str()) {
                super::bot_details::open(s, &id, settings_width);
            }
        },
    )
}

/// The Bot's face in the toolbar.
const FACE: f32 = 24.0;

/// The side panel's tabs, as keys of the toolbar, and the links that stand before them. Every key
/// stays however little `left` leaves; the links go first, then what the keys say in words.
fn side_keys(
    s: &State,
    k: &Kit,
    (bot_id, bot): (&str, Option<&Value>),
    (room, whole): (bool, bool),
    left: f32,
    settings_width: f32,
) -> (Vec<El>, Vec<El>) {
    use crate::model::ChatSideTab;
    let typing = typing(s, super::quota::PHONE);
    let press = |key: El, tab: ChatSideTab| {
        // Closing the panel takes its field away: then only the message box keeps the keyboard.
        key.preserve_focus_on_press(!super::quota::PHONE && (!s.chat_side || typing))
            .on_press(move |s: &mut State| {
                if super::chat_side::shows(s, tab) {
                    super::chat_side::close(s);
                } else {
                    super::chat_side::open_tab(s, tab);
                }
            })
    };
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let (title, context, _, pending) = heading(s, bot_id, bot, name);
    // A room has a name and members to say, but no face, context or conversations.
    let bot = bot.filter(|_| !room);
    let ctx = dev_context(s, bot_id, bot, false);
    let repo = ctx.as_ref().filter(|_| s.developer).and_then(repository);
    let mut keys = Vec::new();
    // What each key may say, first come first served: where it is and the words.
    let mut words: Vec<(usize, &'static str, String)> = Vec::new();
    let hint = bot
        .and_then(|bot| team_hint(s, k, bot))
        .filter(|_| can_name(s, bot));
    for tab in super::chat_side::tabs(s) {
        let open = super::chat_side::shows(s, tab);
        let key = match tab {
            // A room's own chip already shows who is in it, and leads to its Overview only for
            // the history of a collaboration.
            ChatSideTab::Overview if !whole => continue,
            ChatSideTab::Overview => {
                let glyph = match bot {
                    Some(bot) => (
                        row()
                            .key("chat-bot-avatar")
                            .child(crate::art::avatar(s, bot, FACE, k.dark)),
                        FACE,
                    ),
                    None => strip_glyph(k, &icons::PANEL_RIGHT, open),
                };
                let value = format!("{context}, {}", team_label(&title, hint.is_some()));
                let label = tr("概览");
                let key = strip_key(k, "chat-side-toggle", label.clone(), 28.0, open, glyph)
                    .a11y_value(value.clone());
                let key = if open {
                    key
                } else {
                    key.help(format!("{label}, {value}"))
                };
                let badge = super::sidebar::approval_badge(pending, k)
                    .map(|badge| badge.key("thread-pending-badge"));
                let key = match (&hint, &badge) {
                    (None, None) => key,
                    _ => key.pr(6.0),
                };
                key.children(hint.clone()).children(badge)
            }
            ChatSideTab::Context => {
                let Some(meter) = ctx.as_ref().and_then(|ctx| ctx.context.as_ref()) else {
                    continue;
                };
                context_key(s, k, meter)
            }
            ChatSideTab::Changes => {
                let label = match &repo {
                    Some((_, about)) => format!("{}, {about}", tr("代码")),
                    None => tr("代码"),
                };
                if let Some((short, _)) = &repo {
                    words.push((keys.len(), "dev-repo-name", short.clone()));
                }
                let glyph = strip_glyph(k, &icons::CODE, open);
                strip_key(k, "chat-side-tab-changes", label, 28.0, open, glyph)
            }
            ChatSideTab::Terminal => {
                let glyph = strip_glyph(k, &icons::TERMINAL, open);
                strip_key(k, "chat-side-tab-terminal", tr("终端"), 28.0, open, glyph)
            }
            ChatSideTab::Browser => {
                let (at, held) = browser_page(s);
                let mut label = tr("浏览器");
                if let Some(at) = at {
                    label = format!("{label}, {at}");
                    words.push((keys.len(), "chat-side-browser-page", at));
                }
                let glyph = strip_glyph(k, &icons::GLOBE, open);
                let key = strip_key(k, "chat-side-tab-browser", label, 28.0, open, glyph);
                if held {
                    let held = super::badge::Tone::Warning;
                    key.pr(6.0)
                        .child(super::badge::badge(tr("已接管"), held, k))
                } else {
                    key
                }
            }
        };
        keys.push(press(key, tab));
    }
    let mut left = left - span(&keys);
    let mut links = match ctx.as_ref().filter(|_| s.developer) {
        Some(ctx) => dev_links(s, k, bot_id, bot, ctx, settings_width),
        None => Vec::new(),
    };
    fit(&mut links, left);
    left -= span(&links);
    let face = font(k, 12.0, 500.0);
    let natural = |words: &str| rune::text::measure(words, &[], face, None).0.ceil();
    for (at, name, line) in words {
        let wide = natural(&line).min(120.0);
        if said(wide) <= left {
            say(&mut keys[at], name, &line, wide, k);
            left -= said(wide);
        }
    }
    // The open conversation's name takes what is left. A letter or two would say nothing.
    let room = (left - said(0.0)).min(160.0);
    if can_name(s, bot) && whole && room >= natural(&title).min(48.0) {
        say(&mut keys[0], "chat-conversation", &title, room, k);
    }
    (keys, links)
}

/// Whether the Bot has several conversations, so the open one is worth naming.
fn can_name(s: &State, bot: Option<&Value>) -> bool {
    bot.and_then(|bot| bot["id"].as_str())
        .is_some_and(|id| conversation_choices(s, id).len() >= 2)
}

/// The page the virtual browser is on, in a few words, and whether a person has taken it over.
fn browser_page(s: &State) -> (Option<String>, bool) {
    let Some(vb) = &s.virtual_browser else {
        return (None, false);
    };
    let host = super::panels::screen::display_host(vb["url"].as_str().unwrap_or(""));
    let at = if host.is_empty() {
        vb["title"].as_str().unwrap_or("").to_owned()
    } else {
        host.to_owned()
    };
    (Some(at).filter(|at| !at.is_empty()), vb["held"] == true)
}

/// The chat's column: a reply at its widest between 20pt insets, with the owner's avatar beside it,
/// so replies, the owner's messages and the composer share both edges.
pub(super) fn chat_column(s: &State) -> f32 {
    super::timeline::REPLY_WIDTH + 40.0 + super::timeline::owner_gutter(s)
}

pub(super) fn chat(
    s: &State,
    k: &Kit,
    narrow: bool,
    width: f32,
    height: f32,
    available: f32,
) -> El {
    let settings_width = width * crate::theme::zoom(s);
    let Some(bot_id) = s.selected.as_deref() else {
        let visible = super::sidebar::ordered_visible_bot_ids(s);
        let suggested = match visible.as_slice() {
            [only] => s.bots.iter().find(|bot| bot["id"] == *only),
            _ => s.bots.iter().find(|bot| {
                bot["main"] == true && bot["id"].as_str().is_some_and(|id| visible.contains(&id))
            }),
        };
        let mut welcome = col()
            .w_full()
            .max_w(280.0)
            .items_center()
            .gap(10.0)
            .px(12.0)
            .py(16.0)
            .radius(crate::theme::radius::MD)
            .fill(crate::theme::well_fill(k))
            .box_shadow(crate::theme::well_shade(k));
        let (key, button) = if let Some(bot) = suggested {
            let id = bot["id"].as_str().unwrap_or_default().to_owned();
            let name = bot["name"].as_str().unwrap_or("Bot");
            welcome = welcome.child(crate::art::avatar(s, bot, 48.0, k.dark));
            (
                "welcome-chat",
                crate::theme::Button::new(genmubot_client_core::i18n::t("和 {0} 聊", &[name]))
                    .on_press_tx(move |s, tx| {
                        if super::sidebar::ordered_visible_bot_ids(s).contains(&id.as_str()) {
                            super::sidebar::press_row(s, tx, &id);
                        }
                    }),
            )
        } else {
            welcome = welcome.child(
                text(tr(if visible.is_empty() && s.ready {
                    "还没有 Bot"
                } else {
                    "选择一个 Bot"
                }))
                .role("heading")
                .font(crate::theme::title_font(s, k))
                .color(k.c.text_base),
            );
            if visible.is_empty() {
                (
                    "welcome-create",
                    crate::theme::Button::new(tr("新建 Bot"))
                        .on_press(super::sidebar::open_new_bot),
                )
            } else {
                (
                    "welcome-search",
                    crate::theme::Button::new(tr("搜索 Bot 和聊天记录"))
                        .on_press(State::open_search),
                )
            }
        };
        if !s.ready && !s.status.is_empty() {
            welcome = welcome.child(
                text(genmubot_client_core::i18n::t_server(&s.status))
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
            );
        }
        let page = col().key("welcome").h_full().px(16.0).center();
        return page.child(
            welcome.child(
                button
                    .variant(rune_kit::ButtonVariant::Submit)
                    .disabled(!s.ready)
                    .build_wrapped(k)
                    .key(key),
            ),
        );
    };
    let bot = s.bots.iter().find(|b| b["id"] == bot_id);
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let collaborating = bot.is_some_and(|b| b["room_mode"] == super::room::COMMANDER);
    let room = bot.filter(|b| b["members"].is_array());
    let history_visible = !collaborating || super::coordination::viewing_history(s);
    let header = navigation_header(s, k, bot_id, bot, narrow, settings_width);
    // A minimized panel leaves just the rail. Only Hide All has a horizontal
    // shortcut row. If the details pane leaves too little room, stack above it.
    let content_width = available - 20.0; // 10pt workbench inset or gap on either side.
    let pad_right = if narrow { 16.0 } else { 20.0 };
    let gutter = super::timeline::owner_gutter(s);
    let shortcuts = !narrow && s.island_dock.collapsed;
    let beside = content_width - 2.0 * pad_right - gutter - island_dock::OWNER_WIDTH;
    let stack = shortcuts && beside < super::MIN_CHAT_WIDTH;
    let bottom = if stack {
        island_dock::OWNER_HEIGHT + island_dock::PANEL_GAP
    } else {
        0.0
    };
    let reserved = if shortcuts && !stack {
        island_dock::OWNER_WIDTH
    } else {
        island_dock::rail_width(s)
    };
    let workspace_left = if narrow {
        pad_right
    } else {
        pad_right + reserved
    };
    let pad_left = if narrow {
        pad_right
    } else {
        let margin = (content_width - chat_column(s)).max(0.0) * 0.5;
        pad_right + (reserved - margin).max(0.0)
    };
    let writable = !archived(s) && room.is_none_or(|_| collaborating);
    let mut surface = col().key("chat-surface").h_full().pb(bottom).min_h(0.0);
    if writable {
        surface = surface
            .on_drop_files(|s: &mut State, files, _| {
                if accepts_attachments(s) {
                    s.queue_files(files.to_vec());
                }
            })
            .on_drop_hover(|s: &mut State, over, _| {
                s.files_over = over && accepts_attachments(s);
            })
            .on_paste_content(|s: &mut State, content, _| {
                super::composer_attachments::paste(s, content);
            });
    }
    let mut scroll = col()
        .key("chat-scroll")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        // Once for each turn; "Back to latest" follows the end again.
        .stick_bottom_stop_at(super::timeline::asked_row(s).unwrap_or_default(), 8.0)
        .on_at_bottom_if(|s: &mut State, at| {
            if s.chat_away != at {
                return false;
            }
            s.chat_away = !at;
            if at {
                s.chat_anchor = None;
            }
            s.record_last_read_entry();
            true
        })
        .on_drawn_layout_tx(|s: &mut State, [_, y, _, _], tx| {
            s.chat_top = y;
            tx.live_only();
        });
    if let Some(before) = s.older {
        // A page can advance the cursor without producing a new visible bubble.
        let page = format!(
            "{}/{}/{}",
            s.selected.as_deref().unwrap_or(""),
            s.thread.as_deref().unwrap_or(""),
            before
        );
        scroll = scroll.child(
            col()
                .key(format!("older-{page}"))
                .self_center()
                .child(goes_on_typing(
                    s,
                    button_off("load-older", tr("加载更早的消息"), k, s.busy, |s| {
                        s.dispatch(Action::LoadOlder)
                    }),
                ))
                .on_drawn_layout_tx(move |s: &mut State, [_, y, _, h], tx| {
                    if s.older == Some(before)
                        && !s.busy
                        && y + h >= s.chat_top - 400.0
                        && s.older_asked != page
                    {
                        s.older_asked = page.clone();
                        s.dispatch(Action::LoadOlder);
                    } else {
                        tx.live_only();
                    }
                }),
        );
    }
    let proposal = collaborating && super::coordination::proposed(s);
    let optimistic_send = s.optimistic_send_message();
    let empty_history = history_visible
        && !proposal
        && s.messages.is_empty()
        && s.thinking.is_empty()
        && optimistic_send.is_none();
    if empty_history && s.chat_loading {
        scroll = scroll.child(
            col()
                .grow(1.0)
                .min_h(240.0)
                .child(super::loading(k).key("chat-loading")),
        );
    } else if empty_history {
        let is_cat = bot.is_some_and(|b| b["special"] == "cat");
        let is_room = bot.is_some_and(|b| b["members"].is_array());
        let mut empty = col()
            .key("chat-empty")
            .grow(1.0)
            .min_h(240.0)
            .px(16.0)
            .center()
            .gap(12.0)
            .child(
                bot.map(|b| {
                    crate::art::avatar(s, super::room::commander(s, b).unwrap_or(b), 56.0, k.dark)
                })
                .unwrap_or_else(el),
            )
            .child(
                text(if collaborating {
                    tr("这次要一起做什么？")
                } else {
                    name.to_owned()
                })
                .font(font(k, 20.0, 600.0))
                .color(k.c.text_base),
            );
        if !is_room && s.ready && !is_cat && !archived(s) {
            let prompts = &BOT_STARTERS;
            let chips = row()
                .key("chat-empty-starters")
                .center_y()
                .max_w(520.0)
                .gap(8.0)
                .justify_center()
                .flex_wrap()
                .children(model_setup_link(s, k, bot))
                .children(prompts.iter().enumerate().map(|(index, prompt)| {
                    starter(
                        s,
                        k,
                        format!("empty-starter-{index}"),
                        tr(prompt),
                        None,
                        true,
                    )
                }));
            empty = empty.child(chips);
        }
        scroll = scroll.child(empty);
    } else if history_visible {
        // Use the same column and bubble insets as the virtual rows.
        s.widgets.reply_room.set(
            (content_width.min(chat_column(s)) - pad_left - pad_right - gutter)
                .min(super::timeline::REPLY_WIDTH)
                - 20.0,
        );
        let row_kit = k.clone();
        let timeline_index = super::timeline::TimelineIndex::cached(s);
        let visible_len = timeline_index.visible_rows.len();
        let visible_hash = timeline_index.visible_hash;
        let has_optimistic = optimistic_send.is_some();
        let has_live_thinking = !s.thinking.is_empty();
        let has_thinking = has_live_thinking || (has_optimistic && !s.is_room_selected());
        // Keep active thinking directly beneath the turn it belongs to when a follow-up message
        // is queued behind it; when idle, keep the optimistic message first and pending-send below.
        let mut next_slot = visible_len;
        let (thinking_slot, optimistic_slot) = if has_optimistic && has_live_thinking {
            let thinking = Some(next_slot);
            next_slot += 1;
            let optimistic = Some(next_slot);
            next_slot += 1;
            (thinking, optimistic)
        } else {
            let optimistic = has_optimistic.then(|| {
                let idx = next_slot;
                next_slot += 1;
                idx
            });
            let thinking = has_thinking.then(|| {
                let idx = next_slot;
                next_slot += 1;
                idx
            });
            (thinking, optimistic)
        };
        let proposal_slot = proposal.then(|| {
            let idx = next_slot;
            next_slot += 1;
            idx
        });
        let total_rows = next_slot;
        let key_index = std::sync::Arc::clone(&timeline_index);
        let render_index = timeline_index;
        let row_width = content_width.min(chat_column(s)) - pad_left - pad_right;
        let mut messages = super::virtual_column();
        if s.chat_away {
            // Retain the same rows on either side. Let eager refill use most
            // of that buffer before rebuilding the window during a scroll.
            messages = messages
                .virtual_overscan(0.14, 0.01)
                .virtual_fill(rune::VirtualFill::Eager);
        }
        scroll = scroll.child(
            messages
                .key("messages")
                // A row anchor survives changes in earlier replies' heights.
                .on_mount(|s: &mut State, tx| {
                    if let Some((row, at)) = s.chat_positions.remove(&s.draft_key())
                        && s.search.location.is_none()
                        && s.search.highlight.is_none()
                    {
                        tx.scroll_key_to(row, at);
                    }
                    tx.live_only();
                })
                .on_drawn_layout_tx(|s: &mut State, _, tx| {
                    if s.chat_away {
                        let view = s.chat_view;
                        tx.read_anchor("messages", move |s: &mut State, anchor, tx| {
                            if view == s.chat_view && s.chat_away {
                                s.chat_anchor = anchor;
                            }
                            tx.live_only();
                        });
                    }
                    tx.live_only();
                })
                .role("log")
                .label(tr("聊天记录"))
                .w_full()
                .max_w(chat_column(s))
                .self_center()
                .pt(if find::at_the_top(s) { 52.0 } else { 6.0 })
                .pl(pad_left)
                .pr(pad_right)
                .pb(20.0)
                // The virtual list must end the scroll viewport. Give live Bot status
                // its own trailing row so new messages push it down as they grow.
                .virtual_rows(
                    total_rows,
                    110.0 * (s.font_size / 14.0).clamp(0.85, 1.5),
                    move |s: &State, i| {
                        if i < visible_len {
                            s.message_key_at(key_index.visible_rows[i])
                        } else if optimistic_slot == Some(i) {
                            std::borrow::Cow::Borrowed("message-pending-send")
                        } else if proposal_slot == Some(i) {
                            std::borrow::Cow::Borrowed("coordination-proposal")
                        } else {
                            std::borrow::Cow::Borrowed("thinking")
                        }
                    },
                    move |s: &State, i| {
                        if i < visible_len {
                            let real_i = render_index.visible_rows[i];
                            return super::readable::readable(
                                super::timeline::message_row_indexed(
                                    s,
                                    real_i,
                                    &row_kit,
                                    settings_width,
                                    Some(render_index.as_ref()),
                                ),
                            );
                        }
                        if optimistic_slot == Some(i) {
                            if let Some(ref pending_msg) = optimistic_send {
                                return super::timeline::optimistic_user_row(
                                    s,
                                    pending_msg,
                                    &row_kit,
                                    visible_len == 0 && thinking_slot.is_none(),
                                );
                            }
                            return el();
                        }
                        if proposal_slot == Some(i) {
                            return super::readable::readable(super::coordination::proposal(
                                s, &row_kit, row_width,
                            ));
                        }
                        thinking_rows(s, &row_kit, row_width).w_full()
                    },
                )
                .virtual_rows_version((
                    s.selected.as_deref(),
                    s.thread.as_deref(),
                    s.message_keys_revision,
                    visible_len,
                    visible_hash,
                    optimistic_slot,
                    thinking_slot,
                    s.font_size.to_bits(),
                    s.ui_size.to_bits(),
                    proposal.then(|| bot.and_then(|b| b["coordination"]["plan_id"].as_str())),
                )),
        );
    }
    let composer = if let Some(legacy) = room.filter(|_| !collaborating) {
        let id = legacy["id"].as_str().unwrap_or_default().to_owned();
        row().w_full().justify_center().py(12.).children(
            (!crate::model::chat_only(legacy) && !archived(s)).then(|| {
                button_off(
                    "room-upgrade",
                    tr("指定指挥官"),
                    k,
                    s.busy || !s.ready,
                    move |s| super::room::open(s, Some(&id)),
                )
            }),
        )
    } else {
        composer(s, k, narrow, available, height - bottom, pad_left)
    };
    // Each Bot gets its own scroll viewport; the composer stays mounted across switches.
    let key = s.draft_key();
    let viewport = super::parts::bare_scrollbar(k, scroll);
    // A saved reading position or search result must land at its exact
    // coordinates, including on the frame before the anchor is consumed.
    let enter = if s.chat_positions.contains_key(&key)
        || s.search.location.is_some()
        || s.search.highlight.is_some()
        || s.motion.reduced_motion()
    {
        rune::Transition::none()
    } else {
        super::motion::page_enter(0., 14.)
    };
    let history = col()
        .grow(1.0)
        .min_h(0.0)
        .transition(enter)
        .enter_in_instant()
        .child(super::motion::chat_viewport(s, viewport))
        .children(find::bar(s, k, content_width - 2.0 * pad_right, pad_right));
    let mut page = col()
        .key(format!("chat-page-{key}"))
        .grow(1.0)
        .min_h(0.0)
        .transition(rune::Transition::none())
        .child(if collaborating {
            super::coordination::content(
                s,
                k,
                history,
                content_width,
                height - bottom,
                [workspace_left, pad_left, pad_right],
            )
        } else {
            history
        });
    if s.chat_away && history_visible {
        // Reading further up: one key back down to the newest message.
        let unread = s.last_read_entries.get(&s.draft_key()).is_some_and(|seen| {
            s.messages
                .iter()
                .rev()
                .find_map(crate::model::last_message_entry_id)
                .is_some_and(|id| id > *seen)
        });
        page = page.child(
            row()
                .pin(Some(0.0), None, Some(0.0), Some(8.0))
                .justify_center()
                .child(crate::theme::surface(
                    super::icon_key::round_icon_key_tx(
                        "chat-latest",
                        tr("回到最新"),
                        &icons::CHEVRON_DOWN,
                        32.0,
                        k,
                        Default::default(),
                        |_: &mut State, tx| tx.scroll_to_bottom("chat-scroll"),
                    )
                    .children(unread.then(|| {
                        super::badge::dot(tr("未读"), k)
                            .key("chat-new-below")
                            .absolute(22., 2.)
                    })),
                    s,
                    k,
                    19,
                )),
        );
    }
    let (bookmarks, previews) = island_dock::glance::in_chat(s, k, height - bottom);
    surface = surface.child(
        col()
            .key("chat-stage")
            .grow(1.0)
            .min_h(0.0)
            // Reserve the actual height of wrapped controls, including while reading older replies.
            .child(header)
            .children(bookmarks)
            .child(page)
            .children(previews),
    );
    if let Some(trouble) = offline_trouble(s) {
        surface = surface.child(
            composer_column(s, narrow, pad_left).child(
                over_composer(narrow)
                    .key("chat-read-error")
                    .role("status")
                    .gap(8.0)
                    .center_y()
                    .padding(8.0)
                    .mb(6.0)
                    .radius(crate::theme::radius::MD)
                    .fill(k.c.warning.bg)
                    .child(
                        text(trouble)
                            .color(k.c.warning.fg)
                            .font(font(k, 12.0, 400.0))
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap_anywhere(),
                    )
                    .child(goes_on_typing(
                        s,
                        compact_off("reconnect", tr("重试"), k, false, |s| {
                            s.dispatch(Action::Refresh)
                        }),
                    )),
            ),
        );
    }
    if super::update::unhidden(s)
        && let Some(notice) = super::update::notice(
            s,
            k,
            (available - 44.0).clamp(0.0, 520.0),
            s.motion.reduced_motion(),
        )
    {
        surface = surface.child(
            composer_column(s, narrow, pad_left)
                .pb(8.0)
                .child(over_composer(narrow).justify_center().child(notice)),
        );
    }
    if s.panel.is_none()
        && let Some(toast) = super::company_link_toast(s, k)
    {
        surface = surface.child(
            composer_column(s, narrow, pad_left).pb(6.0).child(
                over_composer(narrow)
                    .justify_center()
                    .child(toast.shrink().min_w(0.0)),
            ),
        );
    }
    if let Some(bar) = super::sidebar::review::bar(s, k) {
        surface = surface.child(
            composer_column(s, narrow, pad_left)
                .pb(6.0)
                .child(over_composer(narrow).child(bar)),
        );
    }
    surface = surface.child(composer);
    if (writable && s.files_over) || super::chat_drop::over(s) {
        // The drop veil while files, a widget card or a letter are carried.
        surface = surface.child(
            col()
                .key("drop-veil")
                .pin(Some(10.0), Some(10.0), Some(10.0), Some(10.0))
                .center()
                .radius(crate::theme::radius::LG)
                .border(
                    1.0,
                    crate::theme::accent_line(k, k.c.text_accent.alpha(0.55)),
                )
                .fill(k.c.text_accent.alpha(0.04))
                .transition(rune::Transition::opacity())
                .child(drop_hint(k, tr("松开添加到对话"))),
        );
    }
    surface
}

/// Says in the frame around the chat what letting go does.
pub(super) fn drop_hint(k: &Kit, words: String) -> El {
    row()
        .px(14.0)
        .py(8.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::raised_fill(k))
        .child(
            text(words)
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base)
                .min_w(0.0)
                .truncate(),
        )
}

fn starter(
    s: &State,
    k: &Kit,
    key: String,
    prompt: String,
    icon: Option<&'static rune::Icon>,
    empty: bool,
) -> El {
    let loading = super::quick_action::starting(s, &key);
    let disabled = loading || s.busy;
    let pill = if empty {
        crate::theme::raise_on(k, row(), crate::theme::face_fill(k))
            .min_h(28.0)
            .px(12.0)
            .py(4.0)
            .center()
    } else {
        row()
            .h(28.0)
            .px(10.0)
            .shrink()
            .min_w(0.0)
            .gap(5.0)
            .center_y()
            .fill(crate::theme::face_fill(k))
            .border(0.5, k.c.border_base)
            .press_scale(0.96)
    };
    let style = if empty {
        font(k, 13.0, 400.0)
    } else {
        font(k, 12.0, 500.0)
    };
    let mut pill = super::icon_key::keeps_typing(pill, super::quota::PHONE)
        .key(key.clone())
        .role("button")
        .label(if loading {
            tr("正在处理")
        } else {
            prompt.clone()
        })
        .focusable(!disabled)
        .disabled(disabled)
        .radius(crate::theme::radius::PILL)
        .focus_halo(k, crate::theme::radius::PILL)
        .hover(crate::theme::key_hover(k))
        .press(k.c.pressed)
        .children(icon.map(|glyph| {
            rune::icon(glyph, 13.0)
                .color(k.c.icon_base)
                .a11y_hidden()
                .opacity(if loading { 0.0 } else { 1.0 })
        }));
    let title = text(prompt.clone()).font(style).color(k.c.text_base);
    let title = if empty {
        title
    } else {
        title.min_w(0.0).max_lines(1).truncate().shrink()
    };
    if loading {
        // Keep the exact hit box as the chip hands off to the conversation.
        pill = pill.child(title.opacity(0.0)).child(
            row()
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .a11y_hidden()
                .child(super::parts::spinner(k, 14.0).key(format!("{key}-progress"))),
        );
    } else {
        pill = pill.child(title);
    }
    if disabled {
        pill
    } else {
        pill.on_press(move |s: &mut State, tx: &mut rune::Tx| {
            super::quick_action::start(s, &key, &prompt);
            // The starters go away. Pressed with a key, this one would hand the focus to the next,
            // and one more space would send that one too.
            s.composer.focused |= !super::quota::PHONE && tx.press_point().is_none();
        })
    }
}

fn cat_starters(s: &State, k: &Kit, bot: Option<&Value>) -> Option<El> {
    if !s.ready
        || s.running
        || s.chat_loading
        || !bot.is_some_and(|b| b["special"] == "cat")
        || s.messages.iter().any(|m| m["role"] == "user")
    {
        return None;
    }
    let third = if s.team().is_some() {
        (&icons::USERS, tr("团队版怎么协作"))
    } else if s.hooks.policy().genmu_account {
        (&super::action_card::MONITOR, tr("怎么用手机连电脑"))
    } else {
        (&super::panels::icons::BOXES, tr("怎么接入自定义模型"))
    };
    let prompts: [(&'static rune::Icon, String); 4] = [
        (&icons::LAYOUT_DASHBOARD, tr("教我做个实用挂件")),
        (&icons::CIRCLE_ALERT, tr("帮我看看哪里报错了")),
        third,
        (&icons::PLAY, tr("我还能怎么玩 Genmubot？")),
    ];
    let mut strip = row()
        .key("cat-starters")
        .w_full()
        .flex_wrap()
        .gap(6.0)
        .px(4.0)
        .pb(8.0);
    for (i, (glyph, prompt)) in prompts.into_iter().enumerate() {
        strip = strip.child(starter(
            s,
            k,
            format!("cat-starter-{i}"),
            prompt,
            Some(glyph),
            false,
        ));
    }
    Some(strip)
}

const BOT_STARTERS: [&str; 4] = [
    "梳理今天的待办和日程",
    "帮我分析资料空间里的文件",
    "帮我做一个实用小挂件",
    "总结最近的工作进展",
];

fn model_setup_link(s: &State, k: &Kit, bot: Option<&Value>) -> Option<El> {
    let bot = bot?;
    if s.team().is_some()
        || bot["members"].is_array()
        || bot["vendor"].as_str().is_some_and(|v| !v.is_empty())
    {
        return None;
    }
    let id = bot["provider"].as_str()?;
    let providers = s.catalogue(Some(bot["id"].as_str()?))["providers"].as_array()?;
    let provider = providers.iter().find(|p| p["id"] == id)?;
    if provider["installed"] == true && provider["signed_in"] == true {
        return None;
    }
    Some(
        text_link(
            k,
            "starter-open-providers",
            &tr("配置模型供应商"),
            |s| {
                super::notice::open_bot_providers(s, None);
            },
        )
        .help(tr("还没有配置可用的 AI 模型，配置后即可开始对话。")),
    )
}

fn main_bot_starters(s: &State, k: &Kit, bot: Option<&Value>) -> Option<El> {
    if !s.ready
        || s.running
        || s.chat_loading
        || s.messages.is_empty()
        || archived(s)
        || !bot
            .is_some_and(|b| b["main"] == true && b["special"] != "cat" && !b["members"].is_array())
        || super::timeline::TimelineIndex::try_cached(s).map_or_else(
            || s.messages.iter().any(|m| m["role"] == "user"),
            |idx| idx.has_user_message(),
        )
    {
        return None;
    }
    let mut strip = row()
        .key("main-bot-starters")
        .center_y()
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .px(4.0)
        .pb(8.0)
        .children(model_setup_link(s, k, bot));
    for (i, prompt) in BOT_STARTERS.into_iter().enumerate() {
        strip = strip.child(starter(
            s,
            k,
            format!("main-bot-starter-{i}"),
            tr(prompt),
            None,
            false,
        ));
    }
    Some(strip)
}

/// Who is working on a task: in a room the member, else the chat's Bot.
fn worker<'a>(s: &'a State, task: &str) -> Option<(&'a Value, &'a str)> {
    let (_, member, step) = s.thinking.iter().find(|(id, ..)| id == task)?;
    let bot = s
        .bots
        .iter()
        .find(|b| b["id"].as_str() == s.selected.as_deref())?;
    let who = if bot["members"].is_array() {
        s.bots
            .iter()
            .find(|b| b["id"].as_str() == Some(member.as_str()))
            .unwrap_or(bot)
    } else {
        bot
    };
    Some((who, step))
}

/// What a run says beside its dots: its place in the queue, else its Bot's playful line.
fn working_line(who: &Value, task: &str, raw_step: &str) -> String {
    // `queued:N` (controller/worker.rs): N runs wait ahead of this one for a sandbox.
    if let Some(ahead) = raw_step.strip_prefix("queued:") {
        genmubot_client_core::i18n::t("排队中（前面 {0} 个）", &[ahead])
    } else {
        super::progress::line(Some(who), task, raw_step)
    }
}

pub(crate) fn latest_thinking_preview(raw: &str) -> Option<String> {
    let line = raw
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let stripped = line
        .trim_start_matches(['#', '*', '-', '>'])
        .trim_end_matches('*')
        .trim();
    let candidate = if stripped.is_empty() { line } else { stripped };
    let collapsed = candidate.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(72).collect();
    Some(if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    })
}

/// A pending question or approval takes the place of its task's animation.
/// A final activity event can arrive before the live task list catches up.
#[derive(PartialEq)]
enum WorkState<'a> {
    Active(Option<&'a Value>),
    Waiting,
    Done,
}

fn work_state<'a>(s: &'a State, task: &str) -> WorkState<'a> {
    let mut run = None;
    let mut ended = false;
    let mut delegated = false;
    for m in s.messages.iter().rev() {
        let same_task = m["task_id"] == task;
        if matches!(m["role"].as_str(), Some("approval" | "question"))
            && m["action"]["status"] == "pending"
            && (same_task || m["action"]["task_id"] == task)
        {
            return WorkState::Waiting;
        }
        if !same_task {
            continue;
        }
        // The live stage can already have switched models before it has any visible text.
        if run.is_none() && m["role"] == "assistant" && m["streaming"] == true {
            run = m.get("run").filter(|r| r.is_object());
        }
        let activity = &m["activity"];
        // A model fallback also carries an end_note while its replacement is streaming.
        if activity["finished"] == true
            || m["failed"] == true
            || (m["streaming"] != true && m.str_nonempty("end_note").is_some())
        {
            return WorkState::Done;
        }
        if activity["waiting_since_ms"].is_number()
            || activity
                .list("bots")
                .iter()
                .any(|b| b["status"] == "waiting")
        {
            return WorkState::Waiting;
        }
        // A completed parent can still have a delegated Bot working.
        delegated |= activity["finished"] == false
            && activity
                .list("bots")
                .iter()
                .any(|b| b["status"] == "delegated");
        ended |= matches!(
            m["task_status"].as_str(),
            Some("completed" | "failed" | "stopped" | "interrupted")
        );
        if m["role"] == "user" {
            break;
        }
    }
    if ended && !delegated {
        WorkState::Done
    } else {
        WorkState::Active(run)
    }
}

/// Keep the activity on the chat background, independent of reply text and model changes.
fn thinking_row(
    s: &State,
    k: &Kit,
    (task, who, raw_step, run): (&str, &Value, &str, Option<&Value>),
    multi: bool,
    row_width: f32,
) -> El {
    let step = working_line(who, task, raw_step);
    let reduced = s.motion.reduced_motion();
    let cat = who["avatar_shape"] == "shape_13";
    let avatar_key = if multi {
        format!("thinking-avatar-{task}")
    } else {
        "thinking-avatar".to_owned()
    };
    let working_key = if multi {
        format!("message-working-{task}")
    } else {
        "message-working".to_owned()
    };
    let quiet_key = if multi {
        format!("message-quiet-{task}")
    } else {
        "message-quiet".to_owned()
    };
    let stop_key = if multi {
        format!("message-quiet-stop-{task}")
    } else {
        "message-quiet-stop".to_owned()
    };
    // A tool is in use: its call plays beside the Bot, whose face takes the answer.
    let tool = (!raw_step.is_empty() && !raw_step.starts_with("queued:")).then_some(raw_step);
    let face = s.avatars_bot.then(|| {
        let face =
            crate::art::thinking_avatar(s, who, task, run, crate::theme::line(k, 20.0), k.dark)
                .key(avatar_key);
        if tool.is_some() && !reduced {
            el().child(face).sequence(super::working::caught())
        } else {
            face
        }
    });
    let browser = ((raw_step == "web" || raw_step.starts_with("web:"))
        && s.virtual_browser_active())
    .then(|| format!("working-open-browser-{task}"));
    let (indicator, inset, activity_width) =
        super::working::indicator(k, tool, cat, reduced, &step, row_width, browser);
    const GAP: f32 = 6.0;
    const ACTIVITY_GAP: f32 = 9.0;
    let mark = crate::theme::line(k, 16.0);
    let name = who["name"].as_str().unwrap_or("Bot");
    let name_font = font(k, 12.0, 600.0).lh(mark);
    let name_width = rune::text::measure(name, &[], name_font, None)
        .0
        .ceil()
        .min((row_width * 0.4).max(0.0));
    let speaker = text(name)
        .help(name.to_owned())
        .key(format!("thinking-speaker-{task}"))
        .font(name_font)
        .color(k.c.text_base)
        .w(name_width)
        .max_lines(1)
        .truncate();
    // Decide where to wrap before the actual model is known. On two lines,
    // the model can use the rest of the first line without squeezing the name.
    let model = (!who["members"].is_array()).then(|| {
        let avatar = if face.is_some() {
            crate::theme::line(k, 20.0) + GAP
        } else {
            0.0
        };
        let room = (row_width - 2.0 * inset - avatar - name_width - GAP).max(0.0);
        let inline = 6.0 * mark;
        let width = if room >= inline + ACTIVITY_GAP + activity_width {
            inline
        } else {
            room
        };
        let slot = row().w(width).min_w(0.0).shrink().gap(4.0).center_y();
        let Some((source, name)) = super::panels::reply_model(s, who, run) else {
            return slot;
        };
        slot.help(name.clone())
            .child(super::panels::providers::provider_mark_at(&source, k, mark).a11y_hidden())
            .child(
                text(name)
                    .key(format!("thinking-model-{task}"))
                    .font(font(k, 12.0, 400.0).lh(mark))
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .max_lines(1)
                    .truncate()
                    .shrink(),
            )
    });
    let line = row()
        .key(working_key)
        .role("status")
        .label(step)
        .gap(ACTIVITY_GAP)
        .center_y()
        .flex_wrap()
        .min_w(0.0)
        .child(
            row()
                .gap(GAP)
                .center_y()
                .min_w(0.0)
                .shrink()
                .children(face)
                .child(speaker)
                .children(model),
        )
        .child(indicator);
    // Several subtasks handed out at once stand side by side under the line.
    let fan = s
        .messages
        .iter()
        .rev()
        .find(|m| m["task_id"] == task && m["run_steps"].is_array())
        .and_then(|m| super::working::side_by_side(m["run_steps"].as_array()?))
        .map(|(from, tracks)| {
            super::working::fan(k, &format!("{task}-{from}"), &tracks, reduced).ml(26.0)
        });
    let status = col()
        .key(format!("thinking-{task}"))
        .gap(4.0)
        .min_w(0.0)
        .px(inset)
        .child(line)
        .children(fan);
    // A long job can be quiet. Offer Stop without interrupting it.
    let Some(minutes) = s
        .task_heard
        .get(task)
        .map(|heard| (s.task_clock_ms - heard) / 60_000)
        .filter(|minutes| *minutes >= QUIET_MINUTES && !raw_step.starts_with("queued:"))
    else {
        return status;
    };
    let can_stop = !s.chat_only() || !super::timeline::TimelineIndex::has_other_author(s, task);
    let task = task.to_owned();
    let stop = (s.ready && can_stop).then(|| {
        link_capsule(k, &stop_key, &tr("停止"), k.c.text_accent, None)
            .on_press(move |s: &mut State| s.dispatch(Action::Stop(task.clone())))
    });
    status.child(
        row()
            .key(quiet_key)
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(
                text(genmubot_client_core::i18n::t(
                    "已经 {0} 分钟没有新动静，可能卡住了",
                    &[&minutes.to_string()],
                ))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap()
                .shrink(),
            )
            .children(stop),
    )
}

/// How long a run may say nothing before the owner hears it may be stuck.
const QUIET_MINUTES: i64 = 10;

fn thinking_rows(s: &State, k: &Kit, row_width: f32) -> El {
    let mut rows = col().key("thinking").gap(16.0).min_w(0.0);
    if s.thinking.is_empty()
        && !s.is_room_selected()
        && s.optimistic_send_message().is_some()
        && let Some(who) = s
            .bots
            .iter()
            .find(|b| b["id"].as_str() == s.selected.as_deref())
    {
        return rows.child(thinking_row(
            s,
            k,
            ("pending-send", who, "", None),
            false,
            row_width,
        ));
    }
    let mut active = Vec::new();
    for (i, (task, ..)) in s.thinking.iter().enumerate() {
        if !s.thinking[..i].iter().any(|(id, ..)| id == task)
            // The line of a job from another Bot says that it goes on.
            && !s
                .messages
                .iter()
                .any(|m| m["task_id"] == *task && m["exchange"].is_object())
            && let WorkState::Active(run) = work_state(s, task)
            && let Some((who, step)) = worker(s, task)
        {
            active.push((task.as_str(), who, step, run));
        }
    }
    let multi = active.len() > 1;
    for work in active {
        rows = rows.child(thinking_row(s, k, work, multi, row_width));
    }
    rows
}

fn active_seconds(activity: &Value, now: i64) -> Option<u64> {
    let end = activity["waiting_since_ms"].as_i64().unwrap_or(now);
    let elapsed = end.checked_sub(activity["started_ms"].as_i64()?)?;
    let wait = activity["waited_ms"].as_i64().unwrap_or_default().max(0);
    (elapsed >= 0).then_some((elapsed.saturating_sub(wait).max(0) / 1000) as u64)
}

fn thinking_elapsed(s: &State, task: &str) -> Option<u64> {
    let mut first = None;
    for m in s.messages.iter().filter(|m| m["task_id"] == task) {
        if m["activity"]["started_ms"].is_number() {
            return active_seconds(&m["activity"], s.task_clock_ms);
        }
        if let Some(at) = m["created_at"]
            .as_str()
            .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
            .map(|dt| dt.timestamp_millis())
        {
            first = Some(first.map_or(at, |time: i64| time.min(at)));
        }
    }
    let start = first.or_else(|| s.task_heard.get(task).copied())?;
    let since = s.task_clock_ms.checked_sub(start)?;
    (since >= 0).then_some((since / 1000) as u64)
}

pub(super) fn poll_task_time(s: &mut State, tx: &mut rune::Tx) -> bool {
    if s.thinking.is_empty() {
        return false;
    }
    let now = chrono::Utc::now().timestamp_millis();
    let until_next_second = 1000 - now.rem_euclid(1000);
    tx.wake_after(std::time::Duration::from_millis(until_next_second as u64));
    if now / 1000 == s.task_clock_ms / 1000 {
        return false;
    }
    s.task_clock_ms = now;
    true
}

pub(super) fn took(secs: u64) -> String {
    use genmubot_client_core::i18n::t;
    if secs < 60 {
        t("{0} 秒", &[&secs.to_string()])
    } else {
        t("{0} 分", &[&(secs / 60).to_string()])
    }
}

fn duration(seconds: u64) -> String {
    use genmubot_client_core::i18n::t;
    let hours = seconds / 3600;
    let minutes = seconds / 60 % 60;
    let remainder = seconds % 60;
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(t("{0} 小时", &[&hours.to_string()]));
    }
    if minutes > 0 {
        parts.push(t("{0} 分", &[&minutes.to_string()]));
    }
    if remainder > 0 || parts.is_empty() {
        parts.push(t("{0} 秒", &[&remainder.to_string()]));
    }
    parts.join(" ")
}

/// Time, steps and results share a disclosure. Live developer runs preview just the latest
/// step. Finishing switches to the history disclosure, so even an open run folds automatically.
/// `question` heads the turn and is what unfolds its steps; without one the time and step count
/// do. `plan` is a settled checklist's key and its opened rows.
pub(super) fn task_summary_indexed(
    s: &State,
    m: &Value,
    k: &Kit,
    raw_changes: Option<&Value>,
    question: Option<&str>,
    plan: Option<(El, Option<El>)>,
) -> Option<El> {
    use genmubot_client_core::i18n::t;
    let task = m.str_nonempty("task_id")?;
    let step = s
        .thinking
        .iter()
        .find(|(id, ..)| id == task)
        .map(|(_, _, step)| step.as_str());
    let state = if m["streaming"] == true || step.is_some() {
        work_state(s, task)
    } else {
        WorkState::Done
    };
    let steps = m["run_steps"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let activity = &m["activity"];
    let running = state != WorkState::Done;
    let elapsed = activity["elapsed_secs"].as_u64().or_else(|| {
        (running && !step.is_some_and(|raw| raw.starts_with("queued:")))
            .then(|| {
                active_seconds(activity, s.task_clock_ms).or_else(|| thinking_elapsed(s, task))
            })
            .flatten()
    });
    let waiting = state == WorkState::Waiting
        || activity["bots"]
            .as_array()
            .is_some_and(|bots| bots.iter().any(|bot| bot["status"] == "waiting"));
    let hidden_file_count = (!s.developer)
        .then(|| {
            raw_changes
                .and_then(|row| row["files"].as_array())
                .map(Vec::len)
                .filter(|&n| n > 0)
        })
        .flatten();
    let changes = raw_changes.and_then(|row| super::changes::shown(s, row));
    let thinking = m.str_nonempty("thinking");
    let thinking_flag = format!("thinking-open-{task}");
    let thinking_open = thinking.is_some() && s.edits.contains_key(&thinking_flag);
    let key = if running {
        format!("plan-{task}")
    } else {
        format!("plan-done-{task}")
    };
    let expandable = !steps.is_empty();
    let open = expandable && s.edits.contains_key(&key);
    let mut fields = Vec::new();
    if waiting || activity["waiting_since_ms"].is_number() {
        fields.push(tr("等待用户处理"));
    } else if running && let Some(ahead) = step.and_then(|v| v.strip_prefix("queued:")) {
        fields.push(t("排队中（前面 {0} 个）", &[ahead]));
    } else if running {
        fields.push(tr("正在处理"));
        if !s.developer
            && !open
            && let Some(activity) = super::run_steps::live_activity(steps)
        {
            fields.push(activity);
        }
    }
    if let Some(elapsed) = elapsed {
        let took = duration(elapsed);
        fields.push(match question {
            Some(_) if !running => took,
            _ => t("用时 {0}", &[&took]),
        });
        if !running && let Some(ms) = activity["waited_ms"].as_u64().filter(|n| *n >= 1000) {
            fields.push(t("等待审批 {0}", &[&duration(ms / 1000)]));
        }
    }
    if !steps.is_empty() {
        let completed = !running && !waiting && m["failed"] != true && m["end_note"].is_null();
        fields.push(super::run_steps::count(steps, completed));
    }
    if fields.is_empty()
        && changes.is_none()
        && hidden_file_count.is_none()
        && thinking.is_none()
        && plan.is_none()
    {
        return None;
    }
    let thinking_pill = thinking.map(|_| {
        let label = tr("思考过程");
        let toggle = thinking_flag.clone();
        super::icon_key::keeps_typing(row(), super::quota::PHONE)
            .key(format!("thinking-toggle-{task}"))
            .role("button")
            .label(label.clone())
            .expanded(thinking_open)
            .focusable(true)
            .min_h(24.0)
            .px(6.0)
            .gap(4.0)
            .center_y()
            .radius(crate::theme::radius::SM)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::SM)
            .child(text(label).font(font(k, 12.0, 400.0)).color(k.c.text_muted))
            .child(super::disclosure_chevron(k, thinking_open))
            .on_press(move |s: &mut State| {
                s.toggle_edit_flag(&toggle);
            })
    });
    let thinking_card = thinking.filter(|_| thinking_open).map(|raw_thinking| {
        row()
            .key(format!("thinking-card-{task}"))
            .w_full()
            .min_w(0.0)
            .items_stretch()
            .gap(9.0)
            .child(el().w(1.5).fill(k.c.border_base).a11y_hidden())
            .child(
                text(raw_thinking.to_owned())
                    .key(format!("thinking-body-{task}"))
                    .font(font(k, 13.0, 400.0).lh(line(k, 13.0 * 1.6)))
                    .color(k.c.text_muted)
                    .min_w(0.0)
                    .grow(1.0)
                    .wrap_anywhere()
                    .selectable(true)
                    .py(4.0),
            )
    });
    let title = fields.join("\u{2003}");
    let facts = (!title.is_empty()).then(|| {
        text(title.clone())
            .font(crate::theme::tnum(font(k, 12.0, 400.0)))
            .color(k.c.text_muted)
            .wrap_anywhere()
            .min_w(0.0)
            .shrink()
    });
    let (words, facts) = match question {
        Some(question) => (
            Some(
                text(question)
                    .font(font(k, 13.0, 500.0))
                    .color(k.c.text_base)
                    .max_lines(1)
                    .truncate()
                    .min_w(0.0)
                    .grow(1.0),
            ),
            facts.map(|facts| facts.px(6.0)),
        ),
        None => (facts, None),
    };
    let headed = words.is_some();
    let mut header = row()
        .key(key.clone())
        .min_h(if question.is_some() { 28.0 } else { 24.0 })
        .px(6.0)
        .gap(6.0)
        .center_y()
        .min_w(0.0)
        .radius(crate::theme::radius::SM)
        .children(words);
    if question.is_some() {
        header = header.w_full();
    }
    if expandable {
        let flag = key.clone();
        let title = fields.join(", ");
        header = super::icon_key::keeps_typing(header, super::quota::PHONE)
            .role("button")
            .label(match question {
                Some(question) => format!("{question}, {title}"),
                None => format!("{}, {title}", tr("任务过程")),
            })
            .expanded(open)
            .focusable(true)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::SM)
            .child(super::disclosure_chevron(k, open))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if s.developer {
                    // A long trace must not grow or shrink at the streaming text rate.
                    // Holding its header preserves reading position and restores end follow.
                    tx.instant();
                    tx.keep_on_screen(flag.clone());
                }
                s.toggle_edit_flag(&flag);
            });
    }
    let (changed, files) = match changes.map(|row| super::changes::line(s, &row, k)) {
        Some((head, files)) => (Some(head), files),
        None => (None, None),
    };
    let body = if open {
        Some(super::run_steps::list_in(s, k, task, steps, running))
    } else if running && s.developer {
        super::run_steps::latest(s, k, task, steps)
    } else {
        None
    };
    let cards = body.map(|body| {
        row()
            .key(format!("{key}-card"))
            .w_full()
            .min_w(0.0)
            .items_stretch()
            .gap(9.0)
            .child(el().w(1.0).fill(k.c.border_base).a11y_hidden())
            .child(body.py(4.0))
    });
    let browsing = running && step.is_some_and(|raw| raw == "web" || raw.starts_with("web:"));
    let web_step = steps.iter().any(|step| step["kind"] == "web");
    let summary_browser = (if web_step { !open } else { browsing })
        .then(|| super::run_steps::open_virtual_browser_link(s, k, format!("{key}-open-browser")))
        .flatten();
    let (normal_changes_pill, normal_changes_files) = hidden_file_count
        .map(|count| super::changes::normal_line(s, task, count, raw_changes, k))
        .unzip();
    let normal_changes_files = normal_changes_files.flatten();
    let (plan, plan_rows) = plan.unzip();
    let header = headed.then_some(header);
    let (head, lead) = if question.is_some() {
        (header, facts)
    } else {
        (None, header)
    };
    Some(
        col()
            .key(format!("{key}-summary"))
            .w_full()
            .min_w(0.0)
            .children(head)
            .child(
                row()
                    .flex_wrap()
                    .center_y()
                    .min_w(0.0)
                    .children(lead)
                    .children(plan)
                    .children(thinking_pill)
                    .children(changed)
                    .children(normal_changes_pill)
                    .children(summary_browser),
            )
            .children(
                [
                    plan_rows.flatten(),
                    thinking_card,
                    cards,
                    files,
                    normal_changes_files,
                ]
                .into_iter()
                .flatten()
                .map(|part| part.mt(4.0)),
            ),
    )
}

#[cfg(test)]
mod tests;
