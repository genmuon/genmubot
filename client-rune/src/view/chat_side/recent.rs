//! A small index of the original answers. No controls, field values or copies of
//! the card are kept here. Both pinned cards and the chat still use their own IDs.
use super::*;
use crate::view::{changes, conversation, list_row, stage, timeline};
use genmubot_widget::reply::RECENT_CARDS;

pub(in crate::view) fn sync(s: &mut State) -> bool {
    let Some(bot) = s
        .selected
        .as_deref()
        .filter(|_| s.ready && !s.fixture && !s.chat_loading)
    else {
        return false;
    };
    // Refresh on opening the overview, changing conversations or finishing a
    // turn. Streaming text, typing and hover must never poll the server.
    let idle = !s.running && s.thinking.is_empty();
    let stamp = (s.chat_view, s.message_keys_revision, idle);
    let previous = s.replies.recent_read.replace(stamp);
    if previous == Some(stamp)
        || (!idle && previous.is_some_and(|(view, _, _)| view == s.chat_view))
    {
        return false;
    }
    s.dispatch(Action::ReadPanel(crate::model::recent_cards_path(bot)));
    true
}

pub(in crate::view) fn has_cards(s: &State, bot: &str) -> bool {
    s.panel_cache
        .get(&crate::model::recent_cards_path(bot))
        .and_then(|page| page["cards"].as_array())
        .is_some_and(|items| !items.is_empty())
}

/// The compact thread drawer sizes its scroll area from its contents.
pub(in crate::view) fn section(s: &State, k: &Kit) -> Option<(El, f32)> {
    let bot = s.selected.as_deref()?;
    let page = s.panel_cache.get(&crate::model::recent_cards_path(bot))?;
    let items = page["cards"].as_array()?;
    let items = &items[..items.len().min(RECENT_CARDS)];
    if items.is_empty() {
        return None;
    }
    let count = text(items.len().to_string())
        .font(crate::theme::tnum(font(k, 12.0, 500.0)))
        .color(k.c.text_weak);
    let (head, open) = fold(s, k, "chat-side-recent", tr("近期交互"), count, true);
    if !open {
        return Some((head, 24.));
    }
    let show_source = items
        .iter()
        .any(|item| item.str_nonempty("thread") != s.thread.as_deref());
    let choices = show_source.then(|| conversation::conversation_choices(s, bot));
    let mut rows = Vec::with_capacity(items.len());
    let mut total = 24. + 4. + (items.len() - 1) as f32; // heading, gap and hairlines
    for item in items {
        let entry_id = item["entry_id"].as_i64()?;
        let ordinal = item["ordinal"].as_u64()? as usize;
        let thread = item.str_nonempty("thread");
        let source = choices.as_ref().and_then(|tabs| {
            let (index, (_, saved)) = tabs
                .iter()
                .enumerate()
                .find(|(_, (target, _))| *target == thread)?;
            Some(conversation::choice_title(s, index, thread, *saved))
        });
        let title = item
            .str_nonempty("title")
            .map(str::to_owned)
            .unwrap_or_else(|| tr("交互卡片"));
        let time = item["created_at"]
            .as_str()
            .and_then(changes::format_relative_time);
        let label = [Some(title.as_str()), source.as_deref(), time.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        let hit = crate::model::SearchHit {
            bot_id: bot.to_owned(),
            thread: thread.map(str::to_owned),
            entry_id,
            from: "bot".into(),
            text: title.clone(),
        };
        let time = time.map(|stamp| {
            text(stamp)
                .font(crate::theme::tnum(font(k, 12., 400.)))
                .color(k.c.text_muted)
                .max_lines(1)
        });
        let title = text(title)
            .font(font(k, 13., 500.))
            .color(k.c.text_base)
            .max_lines(1)
            .truncate();
        let height = if source.is_some() { 40. } else { 32. };
        total += height;
        let name = if let Some(source) = source {
            col().gap(2.).child(title).child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(
                        text(source)
                            .font(font(k, 12., 400.))
                            .color(k.c.text_muted)
                            .min_w(0.)
                            .grow(1.)
                            .max_lines(1)
                            .truncate(),
                    )
                    .children(time),
            )
        } else {
            row()
                .center_y()
                .gap(8.)
                .child(title.min_w(0.).grow(1.))
                .children(time)
        };
        let button = row()
            .w_full()
            .min_w(0.)
            .px(10.)
            .min_h(height)
            .gap(8.)
            .center_y()
            .key(format!("chat-side-card-{entry_id}-{ordinal}"))
            .role("button")
            .focusable(true)
            .disabled(!s.ready || s.busy)
            .label(label)
            .child(rune::icon(&icons::GRID2_X2, 15.).color(k.c.text_muted))
            .child(name.grow(1.).min_w(0.))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                if !s.ready || s.busy || s.selected.as_deref() != Some(hit.bot_id.as_str()) {
                    return;
                }
                if s.panel.as_deref() == Some(conversation::THREAD_MENU) {
                    crate::view::panels::close(s);
                }
                stage::close(s);
                close_overlay(s);
                if s.thread == hit.thread
                    && let Some(index) = s
                        .messages
                        .iter()
                        .position(|m| crate::presentation::has_entry(m, entry_id))
                {
                    let key = timeline::message_search_target(s, index, entry_id, Some(ordinal));
                    tx.scroll_center_in_instant("chat-scroll", key);
                } else {
                    s.follow_entry(&hit, Some(ordinal));
                }
            });
        let pin_action = (s.thread.as_deref() == thread)
            .then(|| crate::view::widget::answers::recent_pin_key(s, k, entry_id, ordinal))
            .flatten();
        let line = list_row::boxed(k, button);
        rows.push(if let Some(pin) = pin_action {
            row()
                .w_full()
                .min_w(0.)
                .center_y()
                .gap(4.)
                .pr(6.)
                .child(line.grow(1.).min_w(0.))
                .child(pin)
        } else {
            line
        });
    }
    Some((
        col().gap(4.).child(head).child(
            crate::view::panels::list(k, rows)
                .role("list")
                .clip_rounded(crate::theme::radius::MD),
        ),
        total,
    ))
}
