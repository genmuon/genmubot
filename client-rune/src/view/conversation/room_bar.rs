use super::*;

pub(super) fn room_header_pills(
    s: &State,
    k: &Kit,
    bot: Option<&Value>,
    narrow: bool,
    spare: f32,
) -> Vec<El> {
    let mut pills = Vec::new();
    let Some(bot) = bot.filter(|b| b["members"].is_array()) else {
        return pills;
    };
    if bot["room_mode"] == super::room::COMMANDER || !s.ready || crate::model::chat_only(bot) {
        return pills;
    }
    let compact = narrow || spare < 360.0;
    let icon_only_mode = spare < 220.0;
    let busy = s.busy;
    let current_mode = super::room::normalize_mode(bot["room_mode"].as_str());
    let mode_name = tr(super::room::mode_label(current_mode));
    s.motion.mark_mounted_anchor(ROOM_MODE_PILL);
    let mut mode_pill = capsule_chip(
        k,
        ROOM_MODE_PILL,
        Some(format!("{} · {mode_name}", tr("发言模式"))),
    )
    .gap(4.0)
    .help(tr(super::room::mode_subtitle(current_mode)))
    .expanded(s.panel.as_deref() == Some(ROOM_MODE_MENU))
    .disabled(busy)
    .on_drawn_layout_tx(|s: &mut State, rect, tx| {
        s.motion.record_anchor(ROOM_MODE_PILL, rect);
        tx.live_only();
    });
    if busy {
        mode_pill = mode_pill
            .focusable(false)
            .hover(Color::TRANSPARENT)
            .press(Color::TRANSPARENT)
            .opacity(0.45);
    } else {
        mode_pill = mode_pill.on_press(|s: &mut State| open_panel(s, ROOM_MODE_MENU, None));
    }
    mode_pill = if icon_only_mode {
        mode_pill.px(7.0).child(
            rune::icon(&icons::SLIDERS_HORIZONTAL, 14.0)
                .color(k.c.text_base)
                .a11y_hidden(),
        )
    } else {
        mode_pill.child(
            text(mode_name)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                // When space is tight, leave room for the other controls.
                .max_w(if compact && !narrow { 96.0 } else { 136.0 })
                .truncate(),
        )
    }
    .child(
        crate::view::menu_chevron(s.panel.as_deref() == Some(ROOM_MODE_MENU), 14.0)
            .color(k.c.text_weak),
    );
    pills.push(mode_pill);

    let summarize_label = tr("总结沉淀");
    let summarize_help = if s.messages.is_empty() {
        tr("先发送消息后再总结")
    } else if s.running || s.chat_loading {
        tr("回复完成后可总结")
    } else {
        summarize_label.clone()
    };
    s.motion.mark_mounted_anchor(ROOM_SUMMARIZE_BTN);
    let mut summarize_btn = capsule_chip(k, ROOM_SUMMARIZE_BTN, Some(summarize_label.clone()))
        .gap(4.0)
        .help(summarize_help)
        .expanded(s.panel.as_deref() == Some(ROOM_SUMMARIZE_MENU))
        .disabled(busy)
        .on_drawn_layout_tx(|s: &mut State, rect, tx| {
            s.motion.record_anchor(ROOM_SUMMARIZE_BTN, rect);
            tx.live_only();
        });
    if compact {
        summarize_btn = summarize_btn.px(7.0);
    }
    if busy {
        summarize_btn = summarize_btn
            .focusable(false)
            .hover(Color::TRANSPARENT)
            .press(Color::TRANSPARENT)
            .opacity(0.45);
    } else {
        summarize_btn =
            summarize_btn.on_press(|s: &mut State| open_panel(s, ROOM_SUMMARIZE_MENU, None));
    }
    summarize_btn = summarize_btn.child(
        rune::icon(&icons::SPARKLES, 14.0)
            .color(k.c.text_accent)
            .a11y_hidden(),
    );
    if !compact {
        summarize_btn = summarize_btn.child(
            text(summarize_label)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base)
                .max_lines(1)
                .max_w(104.0)
                .truncate(),
        );
    }
    pills.push(summarize_btn);
    pills
}

pub(in crate::view) fn room_mode_menu(s: &State) -> Option<menu::Menu> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id)?;
    if bot["room_mode"] == super::room::COMMANDER
        || !bot["members"].is_array()
        || !s.ready
        || crate::model::chat_only(bot)
    {
        return None;
    }
    let current = super::room::normalize_mode(bot["room_mode"].as_str());
    let disabled = s.busy || !s.ready;
    let mut list = menu::Menu::new(280.0);
    for &(mode, label, subtitle) in &super::room::MODES {
        let room_id = id.to_owned();
        list = list
            .item(format!("{ROOM_MODE_MENU}-{mode}"), tr(label), move |s| {
                super::panels::close(s);
                if s.busy || !s.ready {
                    return;
                }
                let latest = s
                    .bots
                    .iter()
                    .find(|b| b["id"] == room_id)
                    .map(|b| super::room::normalize_mode(b["room_mode"].as_str()));
                if latest != Some(mode) {
                    s.dispatch(Action::SetRoomMode {
                        id: room_id.clone(),
                        mode: mode.to_owned(),
                    });
                }
            })
            .detail(tr(subtitle))
            .checked(current == mode)
            .disabled(disabled);
    }
    Some(list)
}

pub(in crate::view) fn room_summarize_menu(s: &State, k: &Kit) -> Option<menu::Menu> {
    let id = s.selected.as_deref()?;
    let bot = s.bots.iter().find(|b| b["id"] == id)?;
    if bot["room_mode"] == super::room::COMMANDER
        || !bot["members"].is_array()
        || !s.ready
        || crate::model::chat_only(bot)
    {
        return None;
    }
    let disabled = s.messages.is_empty() || s.chat_loading || s.running || s.busy || !s.ready;
    let disabled_reason = if disabled {
        if s.messages.is_empty() {
            Some(tr("先发送消息后再总结"))
        } else if s.chat_loading {
            Some(tr("聊天记录加载完成后可总结"))
        } else if s.running || s.busy {
            Some(tr("回复完成后可总结"))
        } else {
            Some(tr("后台尚未连接"))
        }
    } else {
        None
    };
    let targets: [(&str, &str, &'static rune::Icon); 3] = [
        ("chat", "在协作中总结", &icons::SPARKLES),
        ("shared_memory", "总结并写入共享记忆", &icons::BOOKMARK),
        ("space", "总结并存到资料空间", &super::panels::icons::FOLDER),
    ];
    let mut list = menu::Menu::new(340.0);
    if let Some(reason) = disabled_reason {
        list = list
            .raw(
                row()
                    .key("room-summarize-menu-hint")
                    .w_full()
                    .h(24.0)
                    .px(10.0)
                    .center_y()
                    .child(
                        text(reason)
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .max_lines(1)
                            .truncate(),
                    ),
                320.0,
                24.0,
            )
            .sep();
    }
    for (target, label, glyph) in targets {
        let room_id = id.to_owned();
        list = list
            .item(
                format!("{ROOM_SUMMARIZE_MENU}-{target}"),
                tr(label),
                move |s| {
                    super::panels::close(s);
                    if s.selected.as_deref() != Some(room_id.as_str())
                        || !s.is_room_selected()
                        || s.messages.is_empty()
                        || s.chat_loading
                        || s.running
                        || s.busy
                        || !s.ready
                    {
                        return;
                    }
                    crate::view::coordination::open_records(s);
                    s.dispatch(Action::SummarizeRoom {
                        id: room_id.clone(),
                        target: target.to_owned(),
                    });
                },
            )
            .icon(glyph)
            .disabled(disabled);
    }
    Some(list)
}
