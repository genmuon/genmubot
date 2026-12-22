//! Native conversation title, bookmarks and composer.
use super::*;
use crate::model::ThreadTools;

#[path = "composer_mentions.rs"]
pub(super) mod mentions;

pub(crate) const CLOSE_THREAD_PANEL: &str = "close-thread";
pub(super) const CLOSE_THREAD_TITLE: &str = "关掉这个对话？";
const CLOSE_THREAD_DETAILS: &str = "这段对话会从聊天里消失，Bot 的记忆还在。";
pub(super) const SEND_MODE: &str = "composer-queue-send";
pub(super) const SEND_MENU: &str = "composer-send-options";
pub(crate) const THREAD_MENU: &str = "chat-thread-picker";
pub(crate) const MORE_MENU: &str = "chat-more";
/// The context ring in the toolbar.
pub(crate) const CONTEXT_MENU: &str = "dev-capsule-context";
pub(super) const ROOM_MODE_PILL: &str = "room-mode-pill";
pub(crate) const ROOM_MODE_MENU: &str = "room-mode-menu";
pub(super) const ROOM_SUMMARIZE_BTN: &str = "room-summarize-btn";
pub(crate) const ROOM_SUMMARIZE_MENU: &str = "room-summarize-menu";
pub(super) const READINESS_PANEL: &str = "chat-development-readiness";
pub(super) const COMPUTER_GRANTS_PANEL: &str = "chat-computer-grants";
pub(super) const COMPUTER_GRANTS_TITLE: &str = "我的电脑授权";

mod composer;
mod dev_context;
mod room_bar;
mod thread_menus;

pub(super) use composer::type_next;
pub(crate) use composer::{can_start_thread, close_queue_editor, typing};
pub(super) use composer::{cycle_thread, send_menu, start_new_thread_shortcut, switch_visible_bot};
pub(super) use dev_context::{
    ContextCategoryKey, ContextTone, DevContextMeter, context_eligible, context_meter,
    format_context_tokens,
};
pub(crate) use dev_context::{dev_context_path, sync_dev_context};
pub(super) use room_bar::{room_mode_menu, room_summarize_menu};
pub(super) use thread_menus::{
    archived, choice_title, close_thread_details, close_thread_panel, conversation_choices,
    more_menu, thread_menu, thread_picker,
};

use composer::*;
use dev_context::*;
use room_bar::*;
use thread_menus::*;

/// Keep the actions in the window toolbar, without a separate glass surface. What is about the
/// open conversation, `thread`, stands beside the keys.
fn toolbar(pills: Vec<El>, thread: Vec<El>, keys: Vec<El>, k: &Kit) -> Option<El> {
    let chips = !pills.is_empty() || !thread.is_empty();
    if !chips && keys.is_empty() {
        return None;
    }
    let split = chips && !keys.is_empty();
    let strip = row()
        .key("chat-tools")
        .min_w(0.0)
        .min_h(32.0)
        .px(2.0)
        .gap(2.0)
        .center_y()
        .children(pills)
        // Takes up whatever width the corner gives it (the side panel's), keeping the rest right:
        // the context ring and the keys stay under the pointer that opens the panel.
        .child(el().grow(1.0))
        .children(thread)
        .children(split.then(|| {
            el().w(1.0)
                .h(16.0)
                .mx(4.0)
                .fill(k.c.border_muted)
                .a11y_hidden()
        }))
        .children(keys);
    Some(strip)
}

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

fn virtual_browser_pill(s: &State, k: &Kit, bot_id: &str, narrow: bool) -> Option<El> {
    if !s.virtual_browser_active() {
        return None;
    }
    let vb = s.virtual_browser.as_ref()?;
    let url = vb["url"].as_str().unwrap_or("");
    let title = vb["title"].as_str().unwrap_or("");
    let held = vb["held"] == true;
    let host = super::panels::screen::display_host(url);
    let caption = if !host.is_empty() {
        host.to_owned()
    } else if !title.is_empty() {
        title.to_owned()
    } else {
        tr("虚拟浏览器")
    };
    let dot_color = crate::theme::status(
        k.dark,
        if held {
            crate::theme::Kind::Warning
        } else {
            crate::theme::Kind::Success
        },
    )
    .fill;
    let open = !narrow && super::chat_side::shows(s, crate::model::ChatSideTab::Browser);
    let bot_id = bot_id.to_owned();
    let mut pill = row()
        .key("chat-virtual-browser-pill")
        .role("button")
        .label(format!("{} · {caption}", tr("虚拟浏览器")))
        .expanded(open)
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
                .color(if held {
                    k.c.text_accent
                } else {
                    k.c.text_muted
                })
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
        if narrow {
            let target =
                super::chat_side::virtual_browser_bot_id(s).unwrap_or_else(|| bot_id.clone());
            super::panels::screen::open_virtual_browser_page(s, &target);
        } else if super::chat_side::shows(s, crate::model::ChatSideTab::Browser) {
            super::chat_side::toggle(s);
        } else {
            super::chat_side::open_tab(s, crate::model::ChatSideTab::Browser);
        }
    });
    Some(crate::theme::surface(pill, s, k, 3).radius(crate::theme::radius::PILL))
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
        .children(virtual_browser_pill(s, k, bot_id, narrow))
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
    let key_size = if narrow { 32.0 } else { 28.0 };
    let mut keys = Vec::new();
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let (title, context, can_switch, pending) = heading(s, bot_id, bot, name);
    let collaborating = bot.is_some_and(|b| b["room_mode"] == super::room::COMMANDER);
    let show_side = if collaborating || (room && !super::coordination::viewing_history(s)) {
        false
    } else if room {
        !narrow
    } else {
        can_switch || !narrow || super::chat_side::recent::has_cards(s, bot_id)
    };
    if show_side {
        let open = if narrow {
            s.panel.as_deref() == Some(THREAD_MENU)
        } else {
            s.chat_side
        };
        if narrow {
            s.motion.mark_mounted_anchor("chat-side-toggle");
        }
        // The drawer and Overview's picker show it themselves.
        let picker = if narrow {
            open
        } else {
            super::chat_side::on_overview(s)
        };
        if !picker && let Some(badge) = super::sidebar::approval_badge(pending, k) {
            keys.push(badge.key("thread-pending-badge"));
        }
        let label = tr(if narrow && !can_switch {
            "近期交互"
        } else if narrow {
            "切换对话"
        } else {
            "这段对话"
        });
        // Under the pointer that opened it, a tooltip would cover the panel's title.
        let help = if open {
            String::new()
        } else {
            format!("{label} · {context} · {title}")
        };
        keys.push(
            super::icon_key::round_icon_key(
                "chat-side-toggle",
                label,
                &icons::PANEL_RIGHT,
                key_size,
                k,
                if open {
                    super::icon_key::Look::accent()
                } else {
                    super::icon_key::Look::default()
                },
                move |s| {
                    if narrow {
                        s.replies.recent_read = None;
                        open_panel(s, THREAD_MENU, None);
                        sync_side_reads(s);
                    } else {
                        super::chat_side::toggle(s);
                    }
                },
            )
            // Closing the panel takes its field away: then only the message box keeps the keyboard.
            .preserve_focus_on_press(
                !super::quota::PHONE && (!open || typing(s, super::quota::PHONE)),
            )
            .expanded(open)
            .a11y_value(format!("{context} · {title}"))
            .help(help),
        );
    }
    if room
        && !narrow
        && !super::coordination::showing_roster(s)
        && let Some(room_bot) = bot
    {
        let room_id = bot_id.to_owned();
        let show_title = collaborating || spare >= 460.0;
        let mut chip = capsule_chip(
            k,
            "room-members-btn",
            Some(format!("{name} · {}", tr("成员和名称"))),
        )
        .gap(5.0)
        .help(format!("{name} · {}", tr("成员和名称")))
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
        keys.push(
            round_icon_button(
                MORE_MENU,
                tr("更多操作"),
                &icons::DOTS,
                key_size,
                k,
                |s| open_panel(s, MORE_MENU, None),
            )
            .expanded(s.panel.as_deref() == Some(MORE_MENU)),
        );
    }
    let (mut pills, ring) = if room {
        (room_header_pills(s, k, bot, narrow, spare), None)
    } else {
        dev_context_pills(
            s,
            k,
            bot_id,
            bot,
            narrow,
            settings_width,
            spare >= PILLS_ROOM,
        )
    };
    let mut thread = Vec::from_iter(ring);
    if !narrow
        && !room
        && let Some(bot) = bot
    {
        // No wider than the panel under it, or than the chat while that is closed.
        let limit = if s.chat_side {
            spare.min(super::chat_side::width(s))
        } else {
            spare
        };
        // 16: the strip's padding, its gap and the hairline.
        let left = limit - 16.0 - span(&thread) - span(&keys);
        fit(&mut pills, left);
        if let Some(name) = open_conversation(s, k, bot, &title, &mut pills, left) {
            thread.insert(0, name);
        }
    }
    let tools = toolbar(pills, thread, keys, k);
    if !narrow {
        return tools;
    }
    let caption = if room || title == name {
        name.to_owned()
    } else {
        format!("{name} · {title}")
    };
    let heading_el = if room {
        let room_id = bot_id.to_owned();
        row()
            .key("chat-heading-btn")
            .role("button")
            .label(format!("{caption} · {}", tr("成员和名称")))
            .help(format!("{caption} · {}", tr("成员和名称")))
            .focusable(s.ready && !s.busy)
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
            .help(format!("{title} · {context}"))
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
        .child(round_icon_button(
            "back-bots",
            tr(if room {
                "返回协作列表"
            } else {
                "返回 Bot 列表"
            }),
            &icons::ARROW_LEFT,
            36.0,
            k,
            move |s| {
                s.deselect_bot();
                if room {
                    island_dock::show(s, island_dock::COLLAB);
                }
            },
        ))
        .child(heading_el)
        .children(tools);
    Some(controls)
}

/// The right-hand toolbar is independent of the Bot list and its placement.
pub(super) fn corner_tools(s: &State, k: &Kit, settings_width: f32, room: f32) -> Option<El> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id);
    chat_tools(s, k, id, bot, false, settings_width, room)
}

/// About the widest the developer's chips get with their names at their 120-point caps, an
/// offline run location and a high context share, plus the hairline and two keys: about 530.
// Known limit: a fixed estimate, not a measurement; measure the strip if it ever runs over.
const PILLS_ROOM: f32 = 560.0;

const CHAT_COLUMN: f32 = 850.0;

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
        let mut welcome = col()
            .w_full()
            .max_w(280.0)
            .items_center()
            .gap(6.0)
            .px(12.0)
            .py(16.0)
            .radius(crate::theme::radius::MD)
            // EmptyState: the well, as everywhere else.
            .fill(crate::theme::well_fill(k))
            .box_shadow(crate::theme::well_shade(k))
            .child(
                text(tr("选择一个 Bot"))
                    .role("heading")
                    .font(crate::theme::title_font(s, k))
                    .color(k.c.text_base),
            );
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
                crate::theme::Button::new(tr("创建新 Bot"))
                    .variant(rune_kit::ButtonVariant::Submit)
                    .label_with(|style, color| {
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(rune::icon(&icons::PLUS, 16.0).color(color).a11y_hidden())
                            .child(text(tr("创建新 Bot")).font(style).color(color))
                    })
                    .on_press(super::sidebar::open_new_bot)
                    .build(k)
                    .key("welcome-create")
                    .mt(4.0),
            ),
        );
    };
    let bot = s.bots.iter().find(|b| b["id"] == bot_id);
    let name = bot.and_then(|b| b["name"].as_str()).unwrap_or("Bot");
    let collaborating = bot.is_some_and(|b| b["room_mode"] == super::room::COMMANDER);
    let room = bot.filter(|b| b["members"].is_array());
    let history_visible = room.is_none() || super::coordination::viewing_history(s);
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
    let pad_left = if narrow {
        pad_right
    } else {
        let reserved = if shortcuts && !stack {
            island_dock::OWNER_WIDTH
        } else {
            island_dock::rail_width(s)
        };
        let margin = (content_width - CHAT_COLUMN).max(0.0) * 0.5;
        pad_right + (reserved - margin).max(0.0)
    };
    let mut surface = col()
        .key("chat-surface")
        .h_full()
        .pb(bottom)
        .min_h(0.0)
        .on_drop_files(|s: &mut State, files, _| s.queue_files(files.to_vec()))
        .on_drop_hover(|s: &mut State, over, _| s.files_over = over)
        .on_paste_content(|s: &mut State, content, _| {
            super::composer_attachments::paste(s, content);
        });
    let chat_scroll = s.composer_drag_scroll.chat_scroll.clone();
    let mut scroll = col()
        .key("chat-scroll")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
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
        .drawn_rect_into(&s.composer_drag_scroll.chat_rect)
        .on_scroll_offset(move |pos| {
            chat_scroll.set([pos.offset[1], pos.max[1], pos.viewport[1], pos.drawn[1]]);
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
                .child(button_off(
                    "load-older",
                    tr("加载更早的消息"),
                    k,
                    s.busy,
                    |s| s.dispatch(Action::LoadOlder),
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
    let empty_history =
        history_visible && !proposal && s.messages.is_empty() && optimistic_send.is_none();
    if empty_history && s.chat_loading {
        scroll = scroll.child(
            col().grow(1.0).min_h(240.0).center().child(
                super::parts::spinner(k, 20.0)
                    .key("chat-loading")
                    .role("status")
                    .label(tr("正在读取")),
            ),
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
        if !collaborating && s.ready && !is_cat && !archived(s) {
            const ROOM_STARTERS: [&str; 3] = [
                "大家先各自说说看法",
                "分工梳理这件事的方案",
                "帮大家梳理一下这个议题的思路",
            ];
            let prompts: &[&str] = if is_room {
                &ROOM_STARTERS
            } else {
                &BOT_STARTERS
            };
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
            if !narrow && !cfg!(any(target_os = "ios", target_os = "android")) {
                let mut hint = tr("Cmd+K 搜索 · @ 引用资料 · / 技能与模式");
                if !cfg!(target_os = "macos") {
                    hint = hint.replace("Cmd+K", "Ctrl+K");
                }
                empty = empty.child(
                    text(hint)
                        .key("chat-empty-hint")
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted),
                );
            }
        }
        scroll = scroll.child(empty);
    } else if history_visible {
        // Use the same column and bubble insets as the virtual rows.
        s.widgets.reply_room.set(
            (content_width.min(CHAT_COLUMN) - pad_left - pad_right - gutter)
                .min(super::timeline::REPLY_WIDTH)
                - 20.0,
        );
        let row_kit = k.clone();
        let timeline_index = std::rc::Rc::new(std::cell::OnceCell::<
            std::sync::Arc<super::timeline::TimelineIndex>,
        >::new());
        let has_optimistic = optimistic_send.is_some();
        let has_thinking = !s.thinking.is_empty() || (has_optimistic && !s.is_room_selected());
        let base_len = s.messages.len();
        let total_rows = base_len
            + usize::from(has_optimistic)
            + usize::from(has_thinking)
            + usize::from(proposal);
        let proposal_width = content_width.min(CHAT_COLUMN) - pad_left - pad_right;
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
                .max_w(CHAT_COLUMN)
                .self_center()
                .pt(6.0)
                .pl(pad_left)
                .pr(pad_right)
                .pb(20.0)
                // The virtual list must end the scroll viewport. Give live Bot status
                // its own trailing row so new messages push it down as they grow.
                .virtual_rows(
                    total_rows,
                    110.0 * (s.font_size / 14.0).clamp(0.85, 1.5),
                    move |s: &State, i| {
                        if i < base_len {
                            s.message_key_at(i)
                        } else if has_optimistic && i == base_len {
                            std::borrow::Cow::Borrowed("message-pending-send")
                        } else if proposal && i + 1 == total_rows {
                            std::borrow::Cow::Borrowed("coordination-proposal")
                        } else {
                            std::borrow::Cow::Borrowed("thinking")
                        }
                    },
                    move |s: &State, i| {
                        if i < base_len {
                            let index = timeline_index
                                .get_or_init(|| super::timeline::TimelineIndex::cached(s));
                            return super::timeline::message_row_indexed(
                                s,
                                i,
                                &row_kit,
                                settings_width,
                                Some(index.as_ref()),
                            );
                        }
                        if has_optimistic && i == base_len {
                            if let Some(ref pending_msg) = optimistic_send {
                                return super::timeline::optimistic_user_row(
                                    s,
                                    pending_msg,
                                    &row_kit,
                                );
                            }
                            return el();
                        }
                        if proposal && i + 1 == total_rows {
                            return super::coordination::proposal(s, &row_kit, proposal_width);
                        }
                        thinking_rows(s, &row_kit).w_full()
                    },
                )
                .virtual_rows_version((
                    s.selected.as_deref(),
                    s.thread.as_deref(),
                    s.message_keys_revision,
                    has_optimistic,
                    has_thinking,
                    s.font_size.to_bits(),
                    s.ui_size.to_bits(),
                    proposal.then(|| bot.and_then(|b| b["coordination"]["plan_id"].as_str())),
                )),
        );
    }
    let composer = composer(s, k, narrow, available, height - bottom, pad_left);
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
        .child(super::motion::chat_viewport(s, viewport));
    let mut page = col()
        .key(format!("chat-page-{key}"))
        .grow(1.0)
        .min_h(0.0)
        .transition(rune::Transition::none())
        .child(if let Some(room) = room {
            super::coordination::content(
                room,
                s,
                k,
                history,
                content_width,
                height - bottom,
                [pad_left, pad_right],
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
                .child(
                    crate::theme::surface(
                        round_icon_button_tx(
                            "chat-latest",
                            tr("回到最新"),
                            &icons::CHEVRON_DOWN,
                            32.0,
                            k,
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
                    )
                    .radius(crate::theme::radius::PILL),
                ),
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
            row()
                .key("chat-read-error")
                .role("status")
                .w_full()
                .max_w(CHAT_COLUMN)
                .self_center()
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
                .child(button("reconnect", tr("重试"), k, |s| {
                    s.dispatch(Action::Refresh)
                })),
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
        surface = surface.child(col().w_full().items_center().pb(8.0).child(notice));
    }
    surface = surface.child(composer);
    if s.files_over || super::chat_drop::over(s) {
        // The drop veil while files, a widget card or a letter are carried.
        surface = surface.child(
            col()
                .key("drop-veil")
                .pin(Some(10.0), Some(10.0), Some(10.0), Some(10.0))
                .center()
                .radius(crate::theme::radius::LG)
                .border(1.0, k.c.text_accent.alpha(0.55))
                .fill(k.c.text_accent.alpha(0.04))
                .transition(rune::Transition::opacity())
                .child(
                    row()
                        .px(14.0)
                        .py(8.0)
                        .radius(crate::theme::radius::MD)
                        .fill(crate::theme::raised_fill(k))
                        .child(
                            text(tr("松开添加到对话"))
                                .font(font(k, 13.0, 500.0))
                                .color(k.c.text_base),
                        ),
                ),
        );
    }
    surface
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
                .color(k.c.text_weak)
                .a11y_hidden()
                .opacity(if loading { 0.0 } else { 1.0 })
        }));
    // In a room the chip only fills the draft (below); say so on hover.
    // Known limit: hover only, so touch screens never show it; a tap still fills the draft.
    if s.is_room_selected() {
        pill = pill.help(tr("点一下放进输入框，补上话题再发"));
    }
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
        pill.on_press(move |s: &mut State| {
            // A room starter names no topic, and a room message without an @mention wakes
            // every member: it waits in the draft for the topic.
            if s.is_room_selected() {
                s.ask_in_composer(&prompt);
                s.composer.focused = true;
            } else {
                super::quick_action::start(s, &key, &prompt);
            }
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
    } else if s.hooks.policy().shows_account_entry {
        (&super::action_card::MONITOR, tr("怎么用手机连电脑"))
    } else {
        (&super::panels::icons::BOXES, tr("怎么接入自定义模型"))
    };
    let prompts: [(&'static rune::Icon, String); 4] = [
        (&icons::LAYOUT_DASHBOARD, tr("教我做个实用挂件")),
        (&icons::CIRCLE_ALERT, tr("帮我看看哪里报错了")),
        third,
        (&icons::SPARKLES, tr("我还能怎么玩 Genmubot？")),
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
        || s.messages.iter().any(|m| m["role"] == "user")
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

/// The dots and what a run is doing, for the head of its Bot's bubble; the cat dozes ("z z z")
/// instead of dots.
pub(super) fn working(s: &State, k: &Kit, task: &str) -> Option<El> {
    let (who, raw_step) = worker(s, task)?;
    let queued = raw_step.starts_with("queued:");
    let browsing = raw_step == "web" || raw_step.starts_with("web:");
    let step = working_line(who, task, raw_step);
    let reduced = s.motion.reduced_motion();
    let cat = who["avatar_shape"] == "shape_13";
    let open_browser = browsing
        .then(|| {
            super::run_steps::open_virtual_browser_link(
                s,
                k,
                format!("working-open-browser-{task}"),
            )
        })
        .flatten();
    let in_reply = writing(s, task);
    let active_msg = s.messages.iter().rev().find(|m| {
        m["task_id"].as_str() == Some(task)
            && matches!(m["role"].as_str(), Some("assistant" | "plan"))
    });
    let reply_text_empty = active_msg
        .and_then(|m| m["text"].as_str())
        .is_none_or(|t| t.trim().is_empty());
    let live_thinking = (!queued && (reply_text_empty || raw_step.is_empty()))
        .then(|| {
            active_msg
                .and_then(|m| m["thinking"].as_str())
                .and_then(latest_thinking_preview)
        })
        .flatten()
        .map(|preview| {
            text(preview)
                .key(format!("working-thinking-preview-{task}"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .max_lines(1)
                .min_w(0.0)
                .shrink()
                .truncate()
        });
    let elapsed = (!queued && !in_reply)
        .then(|| thinking_elapsed(s, task))
        .flatten()
        .map(|secs| {
            text(genmubot_client_core::i18n::t(
                "用时 {0}",
                &[&duration(secs)],
            ))
            .key(format!("thinking-elapsed-{task}"))
            .font(crate::theme::tnum(font(k, 12.0, 400.0)))
            .color(k.c.text_muted)
            .max_lines(1)
        });
    let line = row()
        .key("message-working")
        .role("status")
        .label(step.clone())
        .gap(9.0)
        .center_y()
        .min_w(0.0)
        .child(super::parts::thinking_dots(k, cat, reduced))
        .child(super::parts::shimmer(k, &step, reduced).shrink())
        .children(live_thinking)
        .children(elapsed)
        .children(open_browser);
    // Nothing is stopped for being quiet (a long job can be); the owner is told, Stop at hand.
    // Known limit: the primary's clock against this one; a skew of minutes shifts the note.
    let Some(minutes) = s
        .task_heard
        .get(task)
        .map(|heard| (s.task_clock_ms - heard) / 60_000)
        .filter(|minutes| *minutes >= QUIET_MINUTES && !queued)
        .filter(|_| {
            // A run waiting on the owner's answer is quiet for them, not stuck.
            !s.messages.iter().any(|m| {
                (m["task_id"] == task || m["action"]["task_id"] == task)
                    && matches!(m["role"].as_str(), Some("approval" | "question"))
                    && m["action"]["status"] == "pending"
            })
        })
    else {
        // A running checklist already names the work. Preserve queue position,
        // the browser link and the stalled-task controls when applicable.
        if !queued
            && !browsing
            && in_reply
            && s.plans
                .get(task)
                .is_some_and(|steps| steps.iter().any(|step| step.1 != "completed"))
        {
            return None;
        }
        return Some(line);
    };
    let task = task.to_owned();
    let stop = (s.ready && s.may_stop()).then(|| {
        let key = link_capsule(k, "message-quiet-stop", &tr("停止"), k.c.text_accent, None);
        super::icon_key::keeps_typing(key, super::quota::PHONE)
            .on_press(move |s: &mut State| s.dispatch(Action::Stop(task.clone())))
    });
    Some(
        col().gap(4.0).min_w(0.0).child(line).child(
            row()
                .key("message-quiet")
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
                    .wrap(),
                )
                .children(stop),
        ),
    )
}

/// How long a run may say nothing before the owner hears it may be stuck.
const QUIET_MINUTES: i64 = 10;

/// Whether the run already has a bubble for its live status and plan.
fn writing(s: &State, task: &str) -> bool {
    s.messages
        .iter()
        .rev()
        .any(|m| m["role"] == "assistant" && m["streaming"] == true && m["task_id"] == task)
}

fn thinking_rows(s: &State, k: &Kit) -> El {
    let mut rows = col().key("thinking").gap(16.0).min_w(0.0);
    if s.thinking.is_empty()
        && !s.is_room_selected()
        && s.optimistic_send_message().is_some()
        && let Some(who) = s
            .bots
            .iter()
            .find(|b| b["id"].as_str() == s.selected.as_deref())
    {
        let face = s.avatars_bot.then(|| {
            crate::art::thinking_avatar(
                s,
                who,
                "pending-send",
                crate::theme::line(k, super::timeline::HEAD_FACE),
                k.dark,
            )
            .key("thinking-avatar")
        });
        let reduced = s.motion.reduced_motion();
        let cat = who["avatar_shape"] == "shape_13";
        let step = super::progress::line(Some(who), "pending-send", "");
        let mut status = Some(
            row()
                .key("message-working")
                .role("status")
                .label(step.clone())
                .gap(9.0)
                .center_y()
                .min_w(0.0)
                .child(super::parts::thinking_dots(k, cat, reduced))
                .child(super::parts::shimmer(k, &step, reduced).shrink()),
        );
        let narrow = super::island_dock::narrow(s);
        let head = super::timeline::reply_head(
            s,
            (Some(who), who["name"].as_str().unwrap_or("Bot")),
            face,
            false,
            if narrow { None } else { status.take() },
            None,
            k,
        );
        return rows.child(
            col()
                .key("thinking-pending-send")
                .gap(8.0)
                .min_w(0.0)
                .child(head)
                .children(status),
        );
    }
    for (task, ..) in &s.thinking {
        if writing(s, task) {
            continue;
        }
        let mut said = col().key(format!("thinking-{task}")).gap(8.0).min_w(0.0);
        if let Some((who, _)) = worker(s, task) {
            let face = s.avatars_bot.then(|| {
                crate::art::thinking_avatar(
                    s,
                    who,
                    task,
                    crate::theme::line(k, super::timeline::HEAD_FACE),
                    k.dark,
                )
                .key("thinking-avatar")
            });
            let narrow = super::island_dock::narrow(s);
            let mut status = working(s, k, task);
            let head = super::timeline::reply_head(
                s,
                (Some(who), who["name"].as_str().unwrap_or("Bot")),
                face,
                false,
                if narrow { None } else { status.take() },
                None,
                k,
            );
            said = said.child(head).children(status);
        }
        rows = rows.child(said);
    }
    rows
}

fn active_seconds(activity: &Value, now: i64) -> Option<u64> {
    let end = activity["waiting_since_ms"].as_i64().unwrap_or(now);
    let elapsed = end.checked_sub(activity["started_ms"].as_i64()?)?;
    let wait = activity["waited_ms"].as_i64().unwrap_or_default().max(0);
    (elapsed >= 0).then(|| (elapsed.saturating_sub(wait).max(0) / 1000) as u64)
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

/// The steps down a thread: finished ones ticked and dimmed with the time they took, the one
/// the Bot is on turning, the rest waiting as empty rings. A step that used a connected app
/// wears that app's logo in the ring's place, the tick or the turning in its corner.
pub(super) fn trail(k: &Kit, key: &str, plan: &[crate::presentation::Step], live: bool) -> El {
    let done = plan.iter().filter(|step| step.1 == "completed").count();
    let mut list = col()
        .role("list")
        .label(format!("{} {done}/{}", tr("任务清单"), plan.len()))
        .w_full();
    for (i, (step, status, secs, tools)) in plan.iter().enumerate() {
        let (done, doing) = (status == "completed", live && status == "in_progress");
        let last = i + 1 == plan.len();
        let mark = match tools
            .iter()
            .find(|kind| !crate::presentation::BUILT_IN.contains(&kind.as_str()))
        {
            Some(app) => app_mark(k, app, done, doing),
            None if doing => super::parts::spinner(k, 14.0),
            None if done => rune::icon(&icons::CHECK, 16.0)
                .color(k.c.text_muted)
                .a11y_hidden(),
            None => super::check_mark(k, false),
        };
        let mut lead = col()
            .w(16.0)
            .items_center()
            .child(el().size(16.0, 18.0).center().child(mark));
        if !last {
            lead = lead.child(
                el().w(2.0)
                    .grow(1.0)
                    .min_h(6.0)
                    .my(1.0)
                    .radius(crate::theme::radius::PILL)
                    .fill(k.c.border_base)
                    .a11y_hidden(),
            );
        }
        let mut line = rune::row()
            .key(format!("{key}-{i}"))
            .role("listitem")
            .gap(8.0)
            .items_stretch()
            .child(lead)
            .child(
                text(step)
                    .font(font(k, 13.0, if doing { 500.0 } else { 400.0 }))
                    .color(if done { k.c.text_muted } else { k.c.text_base })
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere()
                    .pb(if last { 0.0 } else { 8.0 }),
            );
        if done && *secs > 0 {
            line = line.child(
                text(took(*secs))
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .pt(1.0),
            );
        }
        list = list.child(line);
    }
    list
}

/// A connected app's logo in a step's ring's place: ticked in its corner once the step is
/// done, turning there while the Bot is on it.
fn app_mark(k: &Kit, app: &str, done: bool, doing: bool) -> El {
    let mut mark = el()
        .size(16.0, 16.0)
        .a11y_hidden()
        .child(super::panels::connections::brands::mark_sized(app, 16.0, k));
    // The corner sits on a disc of the card's face, so it reads over any logo.
    let corner = |inner: El| {
        el().size(10.0, 10.0)
            .absolute(9.0, 9.0)
            .radius(crate::theme::radius::PILL)
            .fill(crate::theme::face_fill(k))
            .center()
            .child(inner)
    };
    if done {
        // Smaller than any icon on the scale, so the tick is two strokes of its own.
        let (ink, cap) = (k.c.text_muted, rune::LineCap::Round);
        let tick = rune::Shape::new()
            .line([2.1, 4.2], [3.5, 5.6], 1.2, cap, ink)
            .line([3.5, 5.6], [6.0, 2.7], 1.2, cap, ink);
        mark = mark.child(corner(rune::canvas(tick).size(8.0, 8.0)));
    } else if doing {
        mark = mark.child(corner(super::parts::spinner(k, 8.0)));
    }
    mark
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
pub(super) fn task_summary_indexed(
    s: &State,
    m: &Value,
    k: &Kit,
    index: Option<&super::timeline::TimelineIndex>,
) -> Option<El> {
    use genmubot_client_core::i18n::t;
    let task = m.str_nonempty("task_id")?;
    let live = m["streaming"] == true;
    let steps = m["run_steps"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let activity = &m["activity"];
    let running = live && activity["finished"] != true;
    let elapsed = activity["elapsed_secs"].as_u64().or_else(|| {
        running
            .then(|| active_seconds(activity, s.task_clock_ms))
            .flatten()
    });
    let waiting = activity["bots"]
        .as_array()
        .is_some_and(|bots| bots.iter().any(|bot| bot["status"] == "waiting"));
    // What the run changed, on this line when this is the row that carries it.
    let result_host = match index {
        Some(idx) => idx.host(s, &m["task_id"]),
        None => super::changes::host(s, &m["task_id"]),
    }
    .filter(|host| std::ptr::eq(*host, m))
    .is_some();
    let raw_changes = result_host
        .then(|| match index {
            Some(idx) => idx.changes(s, &m["task_id"]),
            None => s
                .messages
                .iter()
                .find(|row| row["role"] == "changes" && row["task_id"] == m["task_id"]),
        })
        .flatten();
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
    } else if running && (activity["started_ms"].is_number() || !steps.is_empty()) {
        fields.push(tr("正在处理"));
        if !s.developer
            && !open
            && let Some(activity) = super::run_steps::live_activity(steps)
        {
            fields.push(activity);
        }
    }
    if let Some(elapsed) = elapsed {
        fields.push(t("用时 {0}", &[&duration(elapsed)]));
        if !running && let Some(ms) = activity["waited_ms"].as_u64().filter(|n| *n >= 1000) {
            fields.push(t("等待审批 {0}", &[&duration(ms / 1000)]));
        }
    }
    if !steps.is_empty() {
        let completed = !live && !waiting && m["failed"] != true && m["end_note"].is_null();
        fields.push(super::run_steps::count(steps, completed));
    }
    if fields.is_empty() && changes.is_none() && hidden_file_count.is_none() && thinking.is_none() {
        return None;
    }
    let thinking_pill = thinking.map(|_| {
        let label = tr("思考过程");
        let toggle = thinking_flag.clone();
        row()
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
    let title = fields.join(" · ");
    let mut header = row()
        .key(key.clone())
        .min_h(28.0)
        .gap(6.0)
        .center_y()
        .min_w(0.0)
        .radius(crate::theme::radius::SM)
        .child(
            text(title.clone())
                .font(crate::theme::tnum(font(k, 12.0, 400.0)))
                .color(k.c.text_weak)
                .max_lines(1)
                .min_w(0.0)
                .shrink(),
        );
    if expandable {
        let flag = key.clone();
        header = header
            .role("button")
            .label(format!("{} · {title}", tr("任务过程")))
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
        // No inset of its own: wrapped to a second line it starts under the time.
        Some((head, files)) => (Some(head.px(0.0)), files),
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
    let summary_browser = (!open && steps.iter().any(|step| step["kind"] == "web"))
        .then(|| super::run_steps::open_virtual_browser_link(s, k, format!("{key}-open-browser")))
        .flatten();
    let normal_changes_flag = format!("normal-changes-open-{task}");
    let normal_changes_open =
        hidden_file_count.is_some() && s.edits.contains_key(&normal_changes_flag);
    let normal_changes_pill = hidden_file_count.map(|count| {
        let label = t("修改了 {0} 个文件", &[&count.to_string()]);
        let raw_files = raw_changes
            .and_then(|row| row["files"].as_array())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let added: i64 = raw_files.iter().filter_map(|f| f["added"].as_i64()).sum();
        let removed: i64 = raw_files.iter().filter_map(|f| f["removed"].as_i64()).sum();
        let toggle = normal_changes_flag.clone();
        let mut pill = row()
            .key(format!("normal-changes-{task}"))
            .role("button")
            .label(label.clone())
            .expanded(normal_changes_open)
            .focusable(true)
            .min_h(24.0)
            .min_w(0.0)
            .px(6.0)
            .gap(6.0)
            .center_y()
            .radius(crate::theme::radius::XS)
            .hover(crate::theme::hover_fill(k))
            .focus_halo(k, crate::theme::radius::XS)
            .child(text(label).font(font(k, 12.0, 400.0)).color(k.c.text_muted));
        if added > 0 || removed > 0 {
            pill = pill.child(super::diff::counts(k, added, removed));
        }
        pill.child(super::disclosure_chevron(k, normal_changes_open))
            .on_press(move |s: &mut State| {
                s.toggle_edit_flag(&toggle);
            })
    });
    let normal_changes_files = (normal_changes_open)
        .then(|| raw_changes.map(|row| super::changes::normal_files_list(s, row, k).pl(12.0)))
        .flatten();
    Some(
        col()
            .key(format!("{key}-summary"))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                row()
                    .flex_wrap()
                    .gap(10.0)
                    .center_y()
                    .min_w(0.0)
                    .children((!title.is_empty()).then_some(header))
                    .children(thinking_pill)
                    .children(changed)
                    .children(normal_changes_pill)
                    .children(summary_browser),
            )
            .children(thinking_card)
            .children(cards)
            .children(files)
            .children(normal_changes_files),
    )
}

#[cfg(test)]
mod tests;
