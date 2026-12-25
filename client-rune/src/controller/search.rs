//! Search requests and history reads are limited to the currently visible scope.
use crate::model::{Action, FindHit, FindRead, SearchLocation, SearchRead, SearchResults, State};
use crate::presentation::{entry_ids, has_entry};
use rune::Tx;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const DEBOUNCE: Duration = Duration::from_millis(250);

pub(super) fn poll(state: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = poll_find(state, now, tx);
    if let Some((_, until)) = state.search.highlight {
        let remaining = until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            state.search.highlight = None;
            state.search.highlight_card = None;
            changed = true;
        }
    }
    if state.panel.as_deref() != Some("search") {
        return changed;
    }
    let words = state.search.input.text.trim();
    let session = state.backend_session.filter(|_| state.ready);
    let Some(session) = session.filter(|_| !words.is_empty() && words.len() <= 200) else {
        if state.search.read.is_some() {
            state.search.clear_results();
            changed = true;
        }
        return changed;
    };
    if state
        .search
        .read
        .as_ref()
        .is_none_or(|read| read.session != session || read.words != words)
    {
        let words = words.to_owned();
        state.search.clear_results();
        // Reopening the same query must not accept the old dialog's response.
        state.search.serial = state.search.serial.wrapping_add(1);
        state.search.read = Some(SearchRead {
            session,
            serial: state.search.serial,
            words,
        });
        state.search.loading = true;
        state.search.due = Some(now + DEBOUNCE.as_secs_f64());
        changed = true;
    }
    if let Some(due) = state.search.due {
        let remaining = due - now;
        if remaining > 0.0 {
            tx.wake_after(Duration::from_secs_f64(remaining));
        } else if let Some(read) = state.search.read.clone() {
            state.search.due = None;
            state.dispatch(Action::SearchChats(read));
        }
    }
    changed
}

pub(super) fn receive(
    state: &mut State,
    read: SearchRead,
    reply: Result<SearchResults, String>,
) -> bool {
    if state.panel.as_deref() != Some("search")
        || state.backend_session != Some(read.session)
        || state.search.read.as_ref() != Some(&read)
        || state.search.input.text.trim() != read.words
    {
        return false;
    }
    state.search.loading = false;
    match reply {
        Ok(results) => {
            state.search.hits = results
                .chat
                .into_iter()
                .filter(|hit| hit.entry_id > 0)
                .collect();
            state.search.space_hits = results
                .space
                .into_iter()
                .filter(|hit| !hit.path.is_empty())
                .collect();
            state.search.memory_hits = results.memory;
            state.search.widget_hits = results
                .widgets
                .into_iter()
                .filter(|hit| !hit.id.is_empty())
                .collect();
            state.search.selected_index = 0;
        }
        Err(error) => state.search.error = Some(error),
    }
    true
}

fn poll_find(state: &mut State, now: f64, tx: &mut Tx) -> bool {
    if !state.search.find.open {
        return false;
    }
    let scope = state.composition_scope();
    let words = state.search.find.input.text.trim();
    let valid = scope.filter(|_| !words.is_empty() && words.len() <= 200);
    let same = match (&state.search.find.read, &valid) {
        (Some(current), Some(scope)) => current.scope == *scope && current.words == words,
        (None, None) => true,
        _ => false,
    };
    let changed = !same;
    if changed {
        state.search.find.hits = None;
        state.search.find.due = valid.as_ref().map(|_| now + DEBOUNCE.as_secs_f64());
        state.search.find.read = valid.map(|scope| {
            state.search.find_serial = state.search.find_serial.wrapping_add(1);
            FindRead {
                scope,
                serial: state.search.find_serial,
                words: words.to_owned(),
            }
        });
    }
    if let Some(due) = state.search.find.due.filter(|_| state.ready) {
        if due > now {
            tx.wake_after(Duration::from_secs_f64(due - now));
        } else if let Some(read) = state.search.find.read.clone() {
            state.search.find.due = None;
            state.dispatch(Action::FindInChat(read));
        }
    }
    changed
}

pub(super) fn find(
    client: &genmubot_client_core::Api,
    read: &FindRead,
) -> Result<Vec<FindHit>, String> {
    use crate::composition::encode;
    let chat = &read.scope.conversation;
    let mut reply = client.get(&format!(
        "/bots/{}/search?q={}&thread={}",
        encode(&chat.bot),
        encode(&read.words),
        encode(&chat.thread)
    ))?;
    serde_json::from_value(reply["hits"].take())
        .map_err(|_| "搜索结果无法读取，请重试。".to_owned())
}

/// The bar opens on the newest match, the one nearest to where a conversation is read.
pub(super) fn found(
    state: &mut State,
    read: FindRead,
    reply: Result<Vec<FindHit>, String>,
    tx: &mut Tx,
) -> bool {
    let find = &mut state.search.find;
    // Enter can ask again before the first answer: the second one moves nothing.
    if find.read.as_ref() != Some(&read) || find.hits.is_some() {
        return false;
    }
    match reply {
        Ok(hits) => {
            find.at = hits.len().saturating_sub(1);
            find.hits = Some(hits);
            jump_to_match(state, tx);
        }
        Err(error) => state.error = Some(error),
    }
    true
}

/// Shows the match the find bar stands on, reading older pages for it when it is not loaded.
pub(crate) fn jump_to_match(state: &mut State, tx: &mut Tx) {
    let find = &state.search.find;
    let Some(hit) = find.hits.as_ref().and_then(|hits| hits.get(find.at)) else {
        return;
    };
    let entry = json!({"id": hit.entry_id, "task_id": hit.task_id});
    let (entry_id, assistant) = (hit.entry_id, hit.from == "bot");
    state.search.location = state.composition_scope().map(|scope| SearchLocation {
        scope,
        entry_id,
        assistant,
        card: None,
    });
    // One newer than the page is shown by the chat's next read. What a compaction kept stands in
    // its own row, under the entry that asked for it, and a streamed reply under its first frame.
    if crate::model::max_message_entry_id(&state.messages).is_some_and(|newest| entry_id <= newest)
        || state.messages.iter().any(|message| {
            compaction(message, &entry["task_id"])
                || assistant
                    && message["role"] == "assistant"
                    && message["task_id"] == entry["task_id"]
        })
    {
        after_chat(state, &[entry], tx);
    }
}

fn compaction(message: &Value, task: &Value) -> bool {
    message["origin"] == "compact" && message["task_id"] == *task
}

pub(super) fn after_chat(state: &mut State, entries: &[Value], tx: &mut Tx) -> bool {
    let Some(location) = state.search.location.as_ref() else {
        return false;
    };
    if state.composition_scope().as_ref() != Some(&location.scope) {
        return false;
    }
    let entry_id = location.entry_id;
    let row = state
        .messages
        .iter()
        .position(|message| has_entry(message, entry_id))
        .map(|index| (index, entry_id));
    // Presentation can coalesce a spoken stream event into the final message of its turn, and
    // shows a streamed reply under the frame that began it, which comes before the hit.
    let row = row.or_else(|| {
        let entry = entries
            .iter()
            .find(|entry| entry["id"].as_i64() == Some(entry_id))?;
        let task = entry["task_id"].as_str().filter(|task| !task.is_empty())?;
        let role = if location.assistant {
            "assistant"
        } else {
            "user"
        };
        state
            .messages
            .iter()
            .enumerate()
            .filter(|(_, message)| {
                message["task_id"] == task
                    && (message["role"] == role || compaction(message, &entry["task_id"]))
            })
            .flat_map(|(index, message)| {
                entry_ids(message)
                    .chain(message["id"].as_i64())
                    .map(move |id| (index, id))
            })
            .min_by_key(|(_, id)| (*id > entry_id, id.abs_diff(entry_id)))
    });
    if let Some((index, entry)) = row {
        let card = location.card;
        let key = crate::view::message_search_target(state, index, entry, card);
        state.search.location = None;
        state.search.reading_history = false;
        state.flash_search_card(index, entry, card, tx);
        tx.instant();
        tx.scroll_center_in_instant("chat-scroll", key);
        return true;
    }
    if state.older.is_some_and(|first| entry_id < first) {
        if !state.search.reading_history {
            let location = location.clone();
            state.search.reading_history = true;
            state.search.page_serial = state.search.page_serial.wrapping_add(1);
            state.dispatch(Action::FindOlder {
                location,
                serial: state.search.page_serial,
            });
        }
        false
    } else {
        missing(state)
    }
}

pub(super) fn missing(state: &mut State) -> bool {
    state.search.location = None;
    state.search.reading_history = false;
    state.error = Some(genmubot_client_core::i18n::t(
        "这条聊天记录已无法定位。",
        &[],
    ));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::{Event, apply, prepared_fixture};
    use crate::model::{MemorySearchHit, SearchHit, SpaceSearchHit, WidgetSearchHit};
    use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit};

    fn search_ready() -> State {
        let mut state = State {
            ready: true,
            bots: vec![json!({"id": "alpha", "name": "合成助手"})],
            ..State::default()
        };
        state.backend_session = Some(17);
        state
    }

    fn hit() -> SearchHit {
        SearchHit {
            entry_id: 5,
            bot_id: "alpha".into(),
            text: "东京天气".into(),
            from: "user".into(),
            thread: Some("old-tab".into()),
        }
    }

    #[test]
    fn search_debounces_committed_words_and_drops_responses_for_an_old_query_or_dialog() {
        let mut state = search_ready();
        state.open_search();
        state.search.input = TextEdit::new(" 天气 ");
        assert!(poll(&mut state, 0.0, &mut Tx::default()));
        assert!(!poll(&mut state, 0.2, &mut Tx::default()));
        assert!(state.actions.is_empty());
        poll(&mut state, 0.25, &mut Tx::default());
        assert_eq!(state.actions.len(), 1);
        let Some(Action::Scoped {
            session: 17,
            action,
        }) = state.actions.pop()
        else {
            panic!("missing session-scoped debounced search");
        };
        let Action::SearchChats(old) = *action else {
            panic!("expected debounced search")
        };
        assert_eq!(old.session, 17);
        assert_eq!(old.words, "天气");
        state.search.input = TextEdit::new("东京");
        assert!(!receive(
            &mut state,
            old.clone(),
            Ok(SearchResults {
                chat: vec![hit()],
                ..Default::default()
            })
        ));
        poll(&mut state, 0.3, &mut Tx::default());
        poll(&mut state, 0.55, &mut Tx::default());
        assert_eq!(state.actions.len(), 1);
        let Some(Action::Scoped {
            session: 17,
            action,
        }) = state.actions.pop()
        else {
            panic!("missing session-scoped new search");
        };
        let Action::SearchChats(current) = *action else {
            panic!("expected new search")
        };
        assert_eq!(current.session, 17);
        assert!(receive(
            &mut state,
            current.clone(),
            Ok(SearchResults {
                chat: vec![hit()],
                ..Default::default()
            })
        ));
        assert_eq!(state.search.hits.len(), 1);
        state.close_search();
        state.open_search();
        state.search.input = TextEdit::new("东京");
        poll(&mut state, 0.6, &mut Tx::default());
        assert!(!receive(
            &mut state,
            current,
            Ok(SearchResults {
                chat: vec![hit()],
                ..Default::default()
            })
        ));
        assert!(state.search.hits.is_empty());
    }

    #[test]
    fn search_result_loads_the_correct_thread_pages_and_centers_the_virtual_message() {
        let mut state = search_ready();
        state.follow_search_hit(&hit());
        assert_eq!(state.selected.as_deref(), Some("alpha"));
        assert_eq!(state.thread.as_deref(), Some("old-tab"));
        state.actions.clear();
        let location = state.search.location.clone().unwrap();
        let later = (100..165).map(entry).collect::<Vec<_>>();
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.update_if(|state, tx| {
            let view = state.chat_view;
            apply(
                state,
                Event::ChatPrepared {
                    view,
                    bot: "alpha".into(),
                    thread: Some("old-tab".into()),
                    prepared: prepared_fixture(json!({"entries": later, "older": true})),
                },
                tx,
            )
        });
        rt.frame(0.0);
        // Beside the page, the opened conversation reads its context figures and saved messages.
        rt.state.actions.retain(|action| {
            !matches!(action, Action::Scoped { action, .. } if matches!(action.as_ref(), Action::ReadPanel(_)))
        });
        assert!(
            matches!(rt.state.actions.as_slice(), [Action::Scoped {session:17,action}]
                if matches!(action.as_ref(), Action::FindOlder { location: next, .. } if next == &location))
        );
        assert!(rt.find("message-5").is_none());
        let mut loaded = vec![entry(5)];
        loaded.extend((100..165).map(entry));
        rt.update_if(|state, tx| {
            let serial = state.search.page_serial;
            apply(
                state,
                Event::SearchPage {
                    location,
                    serial,
                    reply: Ok(Some(prepared_fixture(
                        json!({"entries": loaded, "older": false}),
                    ))),
                },
                tx,
            )
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.search.location.is_none());
        assert!(rt.state.search.highlight.is_some_and(|(id, _)| id == 5));
        assert_visible_hit(&rt, "message-5");
    }

    #[test]
    fn searching_a_long_virtual_reply_reveals_and_highlights_the_matching_part() {
        const FIRST: i64 = 60;
        const LAST: i64 = 68;
        const ROW: &str = "message-reply:t:0";
        let words = |id: i64, text: &str| {
            json!({
                "id":id,"kind":"task_event","task_id":"t","event":{"kind":"output",
                "data":{"type":"item.completed","item":{"type":"agent_message","id":format!("a{id}"),"text":text}}}
            })
        };
        let mut history = (1..45).map(entry).collect::<Vec<_>>();
        history.push(json!({"id":49,"task_id":"t","kind":"user_message","content":"请分段回答"}));
        history.push(words(FIRST, "开头的短段"));
        for id in FIRST + 1..LAST {
            history.push(words(
                id,
                "核对一项。\n\n记录一项。\n\n说明一项。\n\n验证一项。\n\n汇报一项。",
            ));
        }
        history.push(words(LAST, "最后的短段"));
        history.extend((100..145).map(entry));

        let mut state = search_ready();
        state.select_bot("alpha".into());
        state.select_thread(Some("old-tab".into()));
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 620.0),
            Env::new(false, 1.0),
        );
        let load = |rt: &mut Runtime<State>| {
            rt.update_if(|state, tx| {
                let view = state.chat_view;
                apply(
                    state,
                    Event::ChatPrepared {
                        view,
                        bot: "alpha".into(),
                        thread: Some("old-tab".into()),
                        prepared: prepared_fixture(json!({"entries": &history})),
                    },
                    tx,
                )
            });
            for _ in 0..10 {
                rt.frame(1.0 / 60.0);
            }
        };
        load(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .all(|node| node.key.as_deref() != Some(ROW))
        );

        for (id, query, other) in [
            (LAST, "最后的短段", FIRST),
            (FIRST, "开头的短段", LAST),
            (LAST, "最后的短段", FIRST),
        ] {
            rt.update(|state, _| {
                state.open_search();
                state.search.input = TextEdit::new(query);
                let read = SearchRead {
                    session: 17,
                    serial: state.search.serial,
                    words: query.into(),
                };
                state.search.read = Some(read.clone());
                assert!(receive(
                    state,
                    read,
                    Ok(SearchResults {
                        chat: vec![SearchHit {
                            entry_id: id,
                            text: query.into(),
                            from: "bot".into(),
                            ..hit()
                        }],
                        ..Default::default()
                    })
                ));
            });
            rt.settle_all();
            rt.frame(0.0);
            let (x, y) = rt.find(&format!("search-hit-{id}")).expect("search result");
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..10 {
                rt.frame(1.0 / 60.0);
            }

            assert!(rt.state.search.location.is_none());
            assert!(
                rt.state
                    .search
                    .highlight
                    .is_some_and(|(entry, _)| entry == id)
            );
            let part = format!("message-{id}");
            assert_visible_hit(&rt, &part);
            assert!(element(&rt, &part).path.contains(&format!("{ROW}/")));
            let row = element(&rt, ROW);
            let viewport = rt.presented("chat-scroll").unwrap().0[3];
            assert!(row.rect[3] > viewport, "fixture must exceed one viewport");
            assert_eq!(row.fill, rune::Color::TRANSPARENT);
            let other = element(&rt, &format!("message-{other}"));
            assert_eq!(other.fill, rune::Color::TRANSPARENT);
            assert!(
                other.visible[3] < 0.5,
                "the other short part should be outside the viewport"
            );
        }
    }

    #[test]
    fn recent_cards_jump_to_the_exact_fence_in_a_long_reply_and_keep_the_draft() {
        let mut state = search_ready();
        state.select_bot("alpha".into());
        state.chat_side = true;
        state.composer = TextEdit::new("unfinished");
        let mut history = (1..25).map(entry).collect::<Vec<_>>();
        let card = "```genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Checklist\"},\"c\":[{\"t\":\"check\",\"p\":{\"label\":\"Review\",\"key\":\"reviewed\"}}]}\n```";
        let middle = "Intermediate steps.\n\n".repeat(60);
        history.push(json!({"id":30,"task_id":"t","kind":"user_message","content":card}));
        for (id, text) in [
            (31, card.to_owned()),
            (32, "More below".into()),
            (33, format!("{card}\n\n{middle}{card}")),
        ] {
            history.push(json!({"id":id,"kind":"task_event","task_id":"t","event":{"kind":"output",
                "data":{"type":"item.completed","item":{"type":"agent_message","id":format!("a{id}"),"text":text}}}}));
        }
        history.extend((55..120).map(entry));
        let mut rt = Runtime::new(state, crate::view::view, (1380., 940.), Env::new(false, 1.));
        rt.update_if(|s, tx| {
            apply(
                s,
                Event::ChatPrepared {
                    view: s.chat_view,
                    bot: "alpha".into(),
                    thread: None,
                    prepared: prepared_fixture(json!({"entries": &history})),
                },
                tx,
            )
        });
        rt.update(|s, _| {
            super::super::apply_panel(
                s,
                crate::model::recent_cards_path("alpha"),
                Ok(json!({"cards":[
                    {"entry_id":33,"ordinal":1,"thread":"","title":"Checklist"},
                    {"entry_id":33,"ordinal":0,"thread":"","title":"Checklist"},
                    {"entry_id":31,"ordinal":0,"thread":"","title":"Checklist"}
                ]})),
            );
        });
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("chat-side-card-30-0").is_none());
        let view = rt.state.chat_view;
        let tap = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.);
        };
        tap(&mut rt, "chat-side-recent");
        assert!(rt.find("chat-side-card-33-1").is_none());
        tap(&mut rt, "chat-side-recent");
        assert!(
            element(&rt, "chat-side-card-33-1").rect[1]
                < element(&rt, "chat-side-card-33-0").rect[1]
        );
        for ordinal in [1, 0] {
            tap(&mut rt, &format!("chat-side-card-33-{ordinal}"));
            let path = format!("-card-2/reply-card-{ordinal}");
            let target = rt
                .elements()
                .into_iter()
                .find(|n| n.path.ends_with(&path))
                .expect("mounted card");
            assert!(
                target.visible[3] >= target.rect[3] - 0.5 && target.rect[3] > 0.,
                "{path}: {:?} {:?}",
                target.rect,
                target.visible
            );
            if ordinal == 1 {
                let [x, y, w, h] = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.text.as_deref() == Some("Review") && e.visible[3] > 0.)
                    .expect("visible checkbox")
                    .rect;
                rt.pointer_down(x + w / 2., y + h / 2.);
                rt.pointer_up(x + w / 2., y + h / 2.);
                rt.frame(0.);
            }
            assert_eq!(rt.state.replies.saved()["edits"][0][1]["reviewed"], true);
            assert!(rt.state.chat_side);
            assert_eq!(rt.state.chat_view, view);
            assert_eq!(rt.state.composer.text, "unfinished");
        }
    }

    #[test]
    fn recent_cards_preserve_the_thread_and_ordinal_through_history_loading() {
        let mut state = search_ready();
        state.select_bot("alpha".into());
        state.chat_side = true;
        state.threads = vec![json!({"id":"old-tab","title":"History"})];
        state.panel_cache.insert(
            crate::model::recent_cards_path("alpha"),
            json!({"cards":[
                {"entry_id":5,"ordinal":1,"thread":"old-tab","title":"Cost"}
            ]}),
        );
        let mut rt = Runtime::new(state, crate::view::view, (1380., 940.), Env::new(false, 1.));
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("History"))
        );
        let (x, y) = rt.find("chat-side-card-5-1").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        assert_eq!(rt.state.thread.as_deref(), Some("old-tab"));
        let location = rt.state.search.location.clone().unwrap();
        assert_eq!((location.entry_id, location.card), (5, Some(1)));
        let later = (100..165).map(entry).collect::<Vec<_>>();
        rt.update_if(|s, tx| {
            apply(
                s,
                Event::ChatPrepared {
                    view: s.chat_view,
                    bot: "alpha".into(),
                    thread: Some("old-tab".into()),
                    prepared: prepared_fixture(json!({"entries":later,"older":true})),
                },
                tx,
            )
        });
        rt.frame(0.);
        assert!(rt.state.search.reading_history);
        let mut loaded = vec![
            json!({"id":5,"kind":"task_event","task_id":"card","event":{"kind":"output",
            "data":{"type":"assistant","message":{"content":[{"type":"text","text":format!("~~~genmubot-card\n[\"A\"]\n~~~\n{}~~~genmubot-card\n[\"Cost\"]\n~~~","Steps.\n\n".repeat(48))}]}}}}),
        ];
        loaded.extend(later);
        rt.update_if(|s, tx| {
            let serial = s.search.page_serial;
            apply(
                s,
                Event::SearchPage {
                    location,
                    serial,
                    reply: Ok(Some(prepared_fixture(
                        json!({"entries":loaded,"older":false}),
                    ))),
                },
                tx,
            )
        });
        for _ in 0..10 {
            rt.frame(1. / 60.);
        }
        assert!(rt.state.search.location.is_none());
        let node = element(&rt, "reply-card-1");
        assert!(node.visible[3] > 0. && (node.visible[3] - node.rect[3]).abs() < 0.5);
        rt.update(|s, _| s.select_bot("beta".into()));
        rt.settle_all();
        rt.frame(0.);
        assert!(rt.find("chat-side-card-5-1").is_none());
    }

    fn element(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|node| !node.exiting && node.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
    }

    fn assert_visible_hit(rt: &Runtime<State>, key: &str) {
        let node = element(rt, key);
        let [_, top, _, height] = rt.presented("chat-scroll").unwrap().0;
        assert!(
            node.rect[3] > 0.0
                && node.rect[1] >= top - 0.5
                && node.rect[1] + node.rect[3] <= top + height + 0.5
                && node.visible[3] >= node.rect[3] - 0.5,
            "{key}: box {:?}, visible {:?}, viewport {top}..{}",
            node.rect,
            node.visible,
            top + height
        );
        // One part of a reply is washed itself; a whole message wears the mark on its bubble.
        let elements = rt.elements();
        let bubbles = elements
            .iter()
            .filter(|e| !e.exiting && e.key.as_deref() == Some("message-bubble"));
        let (own, others): (Vec<_>, Vec<_>) =
            bubbles.partition(|e| e.path.starts_with(&format!("{}/", node.path)));
        let marked = |e: &&rune::ElementInfo| others.iter().all(|other| other.fill != e.fill);
        assert!(
            node.fill != rune::Color::TRANSPARENT || !others.is_empty() && own.iter().any(marked),
            "{key} is highlighted"
        );
    }

    fn find_key(rt: &mut Runtime<State>, key: Key, mods: Mods) {
        rt.key(KeyEvent { key, mods });
        rt.settle_all();
        rt.frame(0.0);
    }

    const COMMAND: Mods = Mods {
        cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        shift: false,
        alt: false,
        logo: false,
    };

    fn open_find(rt: &mut Runtime<State>) {
        rt.on_key = Some(crate::view::window_key);
        find_key(rt, Key::Command('f'), COMMAND);
    }

    fn found_in(rt: &mut Runtime<State>, words: &str, ids: &[i64]) -> FindRead {
        rt.ime(rune::Ime::Commit(words.into()));
        rt.frame(0.0);
        rt.update_if(|state, tx| poll(state, 0.0, tx));
        assert!(rt.state.search.find.hits.is_none());
        assert!(take_find(&mut rt.state).is_none(), "waits for more typing");
        rt.update_if(|state, tx| poll(state, 0.25, tx));
        let read = take_find(&mut rt.state).expect("one debounced read");
        let hits = ids
            .iter()
            .map(|id| FindHit {
                entry_id: *id,
                from: "user".into(),
                task_id: format!("task-{id}"),
            })
            .collect();
        rt.update_if(|state, tx| found(state, read.clone(), Ok(hits), tx));
        rt.settle_all();
        rt.frame(0.0);
        read
    }

    fn take_find(state: &mut State) -> Option<FindRead> {
        let at = state.actions.iter().position(|action| {
            matches!(action, Action::Scoped { action, .. } if matches!(**action, Action::FindInChat(_)))
        })?;
        let Action::Scoped { action, .. } = state.actions.remove(at) else {
            unreachable!()
        };
        let Action::FindInChat(read) = *action else {
            unreachable!()
        };
        Some(read)
    }

    fn older_reads(state: &State) -> Vec<SearchLocation> {
        state
            .actions
            .iter()
            .filter_map(|action| match action {
                Action::Scoped { action, .. } => match &**action {
                    Action::FindOlder { location, .. } => Some(location.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    fn find_count(rt: &Runtime<State>) -> Option<String> {
        let count = element(rt, "chat-find-count").path;
        rt.elements()
            .into_iter()
            .find(|e| e.path.starts_with(&count) && e.text.is_some())
            .and_then(|e| e.text)
    }

    fn find_chat(thread: Option<&str>, size: (f32, f32)) -> Runtime<State> {
        let mut state = search_ready();
        state.select_bot("alpha".into());
        if let Some(thread) = thread {
            state.select_thread(Some(thread.into()));
        }
        state.composer = TextEdit::new("unfinished");
        state.composer.focused = true;
        let mut rt = Runtime::new(state, crate::view::view, size, Env::new(false, 1.0));
        let entries = (100..165).map(entry).collect::<Vec<_>>();
        rt.update_if(|state, tx| {
            apply(
                state,
                Event::ChatPrepared {
                    view: state.chat_view,
                    bot: "alpha".into(),
                    thread: thread.map(str::to_owned),
                    prepared: prepared_fixture(json!({"entries": entries, "older": true})),
                },
                tx,
            )
        });
        rt.settle_all();
        rt.frame(0.0);
        rt.state.actions.clear();
        rt
    }

    #[test]
    fn finding_in_a_chat_steps_round_its_matches_and_leaves_the_draft_alone() {
        for thread in [None, Some("old-tab")] {
            let mut rt = find_chat(thread, (1180.0, 800.0));
            let history = rt.presented("chat-scroll").unwrap().0;
            let view = rt.state.chat_view;
            assert!(rt.find("chat-find").is_none());
            open_find(&mut rt);
            assert!(rt.find("chat-find").is_some());
            assert_eq!(rt.presented("chat-scroll").unwrap().0, history);
            assert_eq!(find_count(&rt), None);

            let read = found_in(&mut rt, "天气", &[110, 130, 164]);
            assert_eq!(read.words, "天气");
            assert_eq!(read.scope.conversation.thread, thread.unwrap_or_default());
            let plain = Mods::default();
            let shift = Mods {
                shift: true,
                ..Mods::default()
            };
            let stands = |rt: &Runtime<State>, at: &str, id: i64| {
                assert_eq!(find_count(rt).as_deref(), Some(at));
                assert_visible_hit(rt, &format!("message-{id}"));
                assert!(rt.state.search.highlight.is_some_and(|(on, _)| on == id));
            };
            stands(&rt, "3\u{2003}3", 164);
            for (key, mods, at, id) in [
                (Key::Enter, plain, "2\u{2003}3", 130),
                (Key::Down, plain, "3\u{2003}3", 164),
                (Key::Enter, shift, "1\u{2003}3", 110),
                (Key::Up, plain, "3\u{2003}3", 164),
            ] {
                find_key(&mut rt, key, mods);
                stands(&rt, at, id);
            }
            let (x, y) = rt.find("chat-find-up").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.settle_all();
            rt.frame(0.0);
            stands(&rt, "2\u{2003}3", 130);
            assert!(rt.state.search.find.input.focused, "typing goes on");

            assert_eq!(rt.state.chat_view, view, "nothing is loaded again");
            assert!(older_reads(&rt.state).is_empty());
            find_key(&mut rt, Key::Escape, plain);
            assert!(rt.find("chat-find").is_none());
            find_key(&mut rt, Key::Text("!".into()), plain);
            assert_eq!(rt.state.composer.text.replace('!', ""), "unfinished");
            assert!(rt.state.composer.text.contains('!'));
            // The answer to a closed bar moves nothing.
            assert!(!found(&mut rt.state, read, Ok(vec![]), &mut Tx::default()));
        }
    }

    #[test]
    fn a_second_answer_to_the_same_words_keeps_the_place() {
        let mut rt = find_chat(None, (1180.0, 800.0));
        open_find(&mut rt);
        let read = found_in(&mut rt, "天气", &[110, 130, 164]);
        find_key(&mut rt, Key::Enter, Mods::default());
        assert_eq!(find_count(&rt).as_deref(), Some("2\u{2003}3"));
        assert!(!found(&mut rt.state, read, Ok(vec![]), &mut Tx::default()));
        assert_eq!(find_count(&rt).as_deref(), Some("2\u{2003}3"));
    }

    #[test]
    fn a_match_in_what_a_compaction_kept_leads_to_its_row() {
        // Followed by another turn, and as the last thing in the chat.
        for later in [true, false] {
            let mut rt = find_chat(None, (1180.0, 800.0));
            let mut entries = (100..165).map(entry).collect::<Vec<_>>();
            entries.push(json!({"id":170,"kind":"user_message","task_id":"c","origin":"compact","content":"压缩上下文"}));
            entries.push(json!({"id":171,"kind":"event","task_id":"c",
                "event":{"id":9,"kind":"output","data":{"type":"item.completed","item":{"type":"agent_message","text":"天气的摘要"}}}}));
            if later {
                entries.push(entry(180));
            }
            rt.update_if(|state, tx| {
                apply(
                    state,
                    Event::ChatPrepared {
                        view: state.chat_view,
                        bot: "alpha".into(),
                        thread: None,
                        prepared: prepared_fixture(json!({"entries": entries, "older": true,
                            "tasks": [{"id":"c","status":"completed"}]})),
                    },
                    tx,
                )
            });
            let hit = FindHit {
                entry_id: 171,
                from: "bot".into(),
                task_id: "c".into(),
            };
            open_find(&mut rt);
            rt.state.search.find.hits = Some(vec![hit]);
            rt.update_if(|state, tx| {
                jump_to_match(state, tx);
                true
            });
            assert!(
                rt.state.search.highlight.is_some_and(|(on, _)| on == 170),
                "{later}"
            );
            assert!(rt.state.search.location.is_none() && rt.state.error.is_none());
        }
    }

    #[test]
    fn finding_in_a_chat_reaches_a_match_on_a_page_that_is_not_loaded() {
        let mut rt = find_chat(None, (1180.0, 800.0));
        open_find(&mut rt);
        found_in(&mut rt, "天气", &[4, 5, 130]);
        assert_eq!(find_count(&rt).as_deref(), Some("3\u{2003}3"));
        find_key(&mut rt, Key::Up, Mods::default());
        assert_eq!(find_count(&rt).as_deref(), Some("2\u{2003}3"));
        // Going on before the page is in asks for no second one.
        find_key(&mut rt, Key::Up, Mods::default());
        let reads = older_reads(&rt.state);
        assert_eq!(reads.iter().map(|l| l.entry_id).collect::<Vec<_>>(), [5]);
        let mut loaded = vec![entry(4), entry(5)];
        loaded.extend((100..165).map(entry));
        let page = |rt: &mut Runtime<State>, location: SearchLocation| {
            let reply = Ok(Some(prepared_fixture(
                json!({"entries": &loaded, "older": false}),
            )));
            rt.update_if(|state, tx| {
                let serial = state.search.page_serial;
                apply(
                    state,
                    Event::SearchPage {
                        location,
                        serial,
                        reply,
                    },
                    tx,
                )
            });
            for _ in 0..10 {
                rt.frame(1.0 / 60.0);
            }
        };
        page(&mut rt, reads[0].clone());
        assert_eq!(find_count(&rt).as_deref(), Some("1\u{2003}3"));
        assert!(rt.state.search.highlight.is_some_and(|(id, _)| id == 4));
        assert_visible_hit(&rt, "message-4");
        assert_eq!(rt.state.composer.text, "unfinished");
        assert!(rt.state.error.is_none());

        // A page that comes after the bar closed is kept without a jump or an error.
        let mut rt = find_chat(None, (1180.0, 800.0));
        open_find(&mut rt);
        found_in(&mut rt, "天气", &[5]);
        let reads = older_reads(&rt.state);
        find_key(&mut rt, Key::Escape, Mods::default());
        page(&mut rt, reads[0].clone());
        assert_eq!(rt.state.messages.len(), 67);
        assert!(rt.state.search.highlight.is_none());
        rt.update_if(|state, tx| {
            let serial = state.search.page_serial;
            let (location, reply) = (reads[0].clone(), Err("offline".into()));
            apply(
                state,
                Event::SearchPage {
                    location,
                    serial,
                    reply,
                },
                tx,
            )
        });
        assert!(rt.state.error.is_none());
    }

    #[test]
    fn the_find_bar_belongs_to_the_open_chat_and_fits_a_narrow_window() {
        let mut rt = find_chat(None, (380.0, 700.0));
        open_find(&mut rt);
        found_in(&mut rt, "无", &[]);
        assert_eq!(find_count(&rt).as_deref(), Some("0\u{2003}0"));
        let bar = element(&rt, "chat-find");
        assert!(bar.rect[0] >= 0.0 && bar.rect[0] + bar.rect[2] <= 380.0);
        for key in ["chat-find-input", "chat-find-count", "chat-find-close"] {
            let part = element(&rt, key);
            assert!((part.visible[2] - part.rect[2]).abs() < 0.5, "{key}");
        }
        assert!(element(&rt, "chat-find-input").rect[2] >= 120.0);
        // Nothing to go to, and a failed read says so and can be asked again.
        find_key(&mut rt, Key::Enter, Mods::default());
        assert!(rt.state.search.location.is_none());
        rt.update_if(|state, tx| {
            state.search.find.hits = None;
            let read = state.search.find.read.clone().unwrap();
            found(state, read, Err("offline".into()), tx)
        });
        assert_eq!(rt.state.error.take().as_deref(), Some("offline"));
        find_key(&mut rt, Key::Enter, Mods::default());
        rt.update_if(|state, tx| poll(state, 1.0, tx));
        assert!(take_find(&mut rt.state).is_some());

        rt.update(|state, _| state.select_thread(Some("another-tab".into())));
        assert!(!rt.state.search.find.open);
        // Without messages, or under a panel, the shortcut opens nothing.
        open_find(&mut rt);
        assert!(!rt.state.search.find.open);
        let mut rt = find_chat(None, (1180.0, 800.0));
        rt.update(|state, _| state.open_search());
        open_find(&mut rt);
        assert!(!rt.state.search.find.open);
    }

    #[test]
    fn the_find_bar_moves_no_message_and_covers_no_match() {
        for size in [(1180.0, 800.0), (380.0, 700.0)] {
            let mut rt = find_chat(None, size);
            // `settle_all` takes the history back to its end, so these are frames as they are drawn.
            let frames = |rt: &mut Runtime<State>| (0..30).for_each(|_| _ = rt.frame(0.02));
            rt.on_key = Some(crate::view::window_key);
            let [x, y, _, _] = rt.presented("chat-scroll").unwrap().0;
            for _ in 0..2 {
                rt.wheel(x + 40.0, y + 40.0, 600.0);
                rt.frame(0.1);
            }
            frames(&mut rt);
            assert!(rt.state.chat_away);
            let (row, before) = rt
                .elements()
                .into_iter()
                .filter(|e| e.rect[1] > y + 100.0)
                .find_map(|e| Some((e.key.filter(|k| k.starts_with("message-1"))?, e.rect[1])))
                .unwrap();
            let still = |rt: &Runtime<State>| {
                let after = element(rt, &row).rect[1];
                assert!((after - before).abs() < 0.5, "{row}: {before} {after}");
            };
            for (key, mods, open) in [
                (Key::Command('f'), COMMAND, true),
                (Key::Escape, Mods::default(), false),
            ] {
                rt.key(KeyEvent { key, mods });
                frames(&mut rt);
                assert_eq!(rt.find("chat-find").is_some(), open);
                still(&rt);
            }

            open_find(&mut rt);
            rt.update(|state, _| state.older = None);
            found_in(&mut rt, "天气", &[100, 101]);
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: Mods::default(),
            });
            frames(&mut rt);
            let bar = element(&rt, "chat-find").rect;
            let first = element(&rt, "message-100").rect;
            assert!(first[1] >= bar[1] + bar[3], "{bar:?} {first:?}");
        }
    }

    #[test]
    fn finding_in_a_group_goes_from_its_board_to_its_records() {
        let mut state = State::default();
        crate::view::coordination::fixture::scene(&mut state, true);
        assert!(crate::view::coordination::workspace_visible(&state));
        state.messages = vec![json!({"id": 1, "role": "user", "text": "Quartz"})];
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        rt.settle_all();
        rt.frame(0.0);
        open_find(&mut rt);
        assert!(rt.find("chat-find").is_some());
        assert!(rt.find("chat-scroll").is_some());
    }

    #[test]
    fn search_history_page_cannot_take_over_another_tab() {
        let mut state = search_ready();
        state.follow_search_hit(&hit());
        let location = state.search.location.clone().unwrap();
        state.select_thread(Some("another-tab".into()));
        let serial = state.search.page_serial;
        let changed = apply(
            &mut state,
            Event::SearchPage {
                location,
                serial,
                reply: Ok(Some(prepared_fixture(json!({"entries": [entry(5)]})))),
            },
            &mut Tx::default(),
        );
        assert!(!changed);
        assert!(state.messages.is_empty());
        assert!(state.search.highlight.is_none());
    }

    #[test]
    fn jumping_to_folded_narration_stays_open_after_highlight_expires_and_card_jump_tints_only_card()
     {
        let mut state = search_ready();
        state.select_bot("alpha".into());
        let card_a = "```genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Alpha Card\"},\"c\":[{\"t\":\"text\",\"p\":{\"value\":\"First\"}}]}\n```";
        let card_b = "```genmubot-card\n{\"t\":\"card\",\"p\":{\"title\":\"Beta Card\"},\"c\":[{\"t\":\"text\",\"p\":{\"value\":\"Second\"}}]}\n```";
        let entries = json!({
            "entries": [
                {"id": 10, "task_id": "t1", "kind": "user_message", "content": "Run check"},
                {"id": 11, "task_id": "t1", "kind": "task_event", "created_at": "2026-12-08T00:00:00Z", "event": {"kind": "running", "data": {}}},
                {"id": 12, "task_id": "t1", "kind": "task_event", "event": {"kind": "output", "data": {
                    "type": "assistant",
                    "message": {"content": [{"type": "tool_use", "id": "tu-1", "name": "read_file", "input": {"path": "src/main.rs"}}]}
                }}},
                {"id": 13, "task_id": "t1", "kind": "task_event", "event": {"kind": "output", "data": {
                    "type": "user",
                    "message": {"content": [{"type": "tool_result", "tool_use_id": "tu-1", "is_error": false}]}
                }}},
                {"id": 14, "task_id": "t1", "kind": "task_event", "event": {"kind": "output", "data": {
                    "type": "item.completed",
                    "item": {"type": "agent_message", "id": "a14", "text": "Checking the build logs first."}
                }}},
                {"id": 15, "task_id": "t1", "kind": "task_event", "event": {"kind": "output", "data": {
                    "type": "item.completed",
                    "item": {"type": "agent_message", "id": "a15", "text": "Build succeeded cleanly."}
                }}},
                {"id": 16, "task_id": "t1", "kind": "task_event", "created_at": "2026-12-08T00:00:02Z", "event": {"kind": "completed", "data": {}}},
                {"id": 20, "task_id": "t2", "kind": "user_message", "content": "Show cards"},
                {"id": 21, "task_id": "t2", "kind": "task_event", "event": {"kind": "output", "data": {
                    "type": "item.completed",
                    "item": {"type": "agent_message", "id": "a21", "text": format!("{card_a}\n\n{card_b}")}
                }}}
            ]
        });
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 820.0),
            Env::new(false, 1.0),
        );
        rt.update_if(|s, tx| {
            apply(
                s,
                Event::ChatPrepared {
                    view: s.chat_view,
                    bot: "alpha".into(),
                    thread: None,
                    prepared: prepared_fixture(entries),
                },
                tx,
            )
        });
        rt.settle_all();
        rt.frame(0.0);

        let has_text = |rt: &Runtime<State>, needle: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
        };
        assert!(!has_text(&rt, "Checking the build logs first."));
        assert!(has_text(&rt, "Build succeeded cleanly."));

        // Jump to entry 14 via search::after_chat; narration opens and stays open after highlight expires.
        rt.update(|s, tx| {
            s.search.location = Some(crate::model::SearchLocation {
                scope: s.composition_scope().unwrap(),
                entry_id: 14,
                assistant: true,
                card: None,
            });
            assert!(after_chat(s, &[], tx));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(has_text(&rt, "Checking the build logs first."));
        assert!(
            rt.state
                .edits
                .contains_key("narration-open-message-reply:t1:0")
        );

        // Expire the 1.8s search highlight via search::poll and verify narration does not re-collapse.
        rt.update(|s, tx| {
            s.search.highlight = Some((14, Instant::now() - Duration::from_millis(5)));
            assert!(poll(s, 3.0, tx));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.search.highlight.is_none());
        assert!(
            has_text(&rt, "Checking the build logs first."),
            "jumped narration must remain open after 1.8s highlight expires"
        );

        // Jumping to card ordinal 1 on entry 21 highlights only reply-card-1, not reply-card-0 or bubble.
        let baseline_bubbles: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.key.as_deref() == Some("message-bubble"))
            .map(|e| (e.path, e.fill))
            .collect();
        rt.update(|s, tx| {
            s.search.location = Some(crate::model::SearchLocation {
                scope: s.composition_scope().unwrap(),
                entry_id: 21,
                assistant: true,
                card: Some(1),
            });
            assert!(after_chat(s, &[], tx));
        });
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.search.highlight_card, Some(1));
        assert_eq!(element(&rt, "reply-card-0").fill, rune::Color::TRANSPARENT);
        assert_ne!(element(&rt, "reply-card-1").fill, rune::Color::TRANSPARENT);
        for (path, fill) in &baseline_bubbles {
            let now = rt
                .elements()
                .into_iter()
                .find(|e| &e.path == path)
                .expect("message bubble");
            assert_eq!(
                now.fill, *fill,
                "card jump must not wash the enclosing message bubble"
            );
        }
    }

    #[test]
    fn a_hit_in_a_streamed_reply_lands_on_the_message_that_holds_it() {
        let output = |id: i64, data: Value| {
            json!({"id": id, "task_id": "t", "kind": "task_event",
                "event": {"kind": "output", "data": data}})
        };
        let start = |id, message: &str| {
            output(
                id,
                json!({"type": "stream_event",
                    "event": {"type": "message_start", "message": {"id": message}}}),
            )
        };
        let reply = |id, message: &str, text: &str| {
            output(
                id,
                json!({"type": "assistant", "message": {"id": message,
                    "content": [{"type": "text", "text": text}]}}),
            )
        };
        let entries = json!([
            {"id": 1, "task_id": "t", "kind": "user_message", "content": "Run check"},
            start(2, "first"),
            reply(6, "first", "Checking the build logs first."),
            start(7, "second"),
            reply(9, "second", "Build succeeded cleanly."),
        ]);
        let mut state = search_ready();
        state.select_bot("alpha".into());
        let mut tx = Tx::default();
        let view = state.chat_view;
        apply(
            &mut state,
            Event::ChatPrepared {
                view,
                bot: "alpha".into(),
                thread: None,
                prepared: prepared_fixture(json!({"entries": entries})),
            },
            &mut tx,
        );
        // Also in the newest reply, although the hit is newer than every entry on the page.
        for (hit, shown) in [(6, 2), (9, 7)] {
            state.search.find.hits = Some(vec![FindHit {
                entry_id: hit,
                from: "bot".into(),
                task_id: "t".into(),
            }]);
            jump_to_match(&mut state, &mut tx);
            assert_eq!(state.search.highlight.as_ref().unwrap().0, shown);
        }
    }

    #[test]
    fn receive_populates_and_clears_all_four_search_categories() {
        let mut state = search_ready();
        state.open_search();
        state.search.input = TextEdit::new("部署");
        let read = SearchRead {
            session: 17,
            serial: state.search.serial,
            words: "部署".into(),
        };
        state.search.read = Some(read.clone());
        state.search.selected_index = 3;
        assert!(receive(
            &mut state,
            read,
            Ok(SearchResults {
                chat: vec![
                    hit(),
                    SearchHit {
                        entry_id: 0,
                        ..hit()
                    },
                ],
                space: vec![
                    SpaceSearchHit {
                        path: "mine/deploy.md".into(),
                        name: "deploy.md".into(),
                        kind: "file".into(),
                        scope: "mine".into(),
                        snippet: Some("自动部署说明".into()),
                    },
                    SpaceSearchHit {
                        path: String::new(),
                        name: "empty".into(),
                        kind: "file".into(),
                        scope: "mine".into(),
                        snippet: None,
                    },
                ],
                memory: vec![MemorySearchHit {
                    kind: "skill".into(),
                    bot_id: Some("alpha".into()),
                    bot: Some("合成助手".into()),
                    name: "deploy".into(),
                    path: "bots/alpha/skills/deploy.md".into(),
                    snippet: Some("一键部署".into()),
                }],
                widgets: vec![WidgetSearchHit {
                    id: "w-deploy".into(),
                    name: "部署看板".into(),
                    emoji: Some("🚀".into()),
                    kind: None,
                    bot_id: Some("alpha".into()),
                }],
            })
        ));
        assert_eq!(state.search.hits.len(), 1);
        assert_eq!(state.search.space_hits.len(), 1);
        assert_eq!(state.search.memory_hits.len(), 1);
        assert_eq!(state.search.widget_hits.len(), 1);
        assert_eq!(state.search.selected_index, 0);

        state.close_search();
        assert!(state.search.hits.is_empty());
        assert!(state.search.space_hits.is_empty());
        assert!(state.search.memory_hits.is_empty());
        assert!(state.search.widget_hits.is_empty());
    }

    fn entry(id: i64) -> Value {
        json!({"id": id, "task_id": format!("task-{id}"), "kind": "user_message", "content": "东京天气"})
    }
}
