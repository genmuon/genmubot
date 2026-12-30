//! What two Bots said to each other. The chat with the owner keeps one line for it (`handed_line`,
//! `asked_line`); pressing that opens the window with the jobs and what came back.
use super::*;
use crate::composition::encode;
use crate::theme::{self, radius};
use genmubot_client_core::i18n::{t, t_server};
use serde_json::json;

pub(crate) const CARD: &str = "bot-exchange";
/// Jobs in one read, and how many more "Load earlier messages" brings.
const PAGE: usize = 50;
const FACE: f32 = 18.0;

/// The conversation the window shows: `bot` with one of `peers` (`{bot, name, job}`).
#[derive(Default)]
pub(crate) struct Open {
    bot: String,
    peers: Vec<Value>,
    at: usize,
    limit: usize,
    /// The chat behind it when this was last read, which moves on when a job does.
    seen: u64,
    /// Not yet scrolled to the job it was opened for.
    landing: bool,
}

impl Open {
    fn path(&self) -> Option<String> {
        let peer = self.peers.get(self.at)?;
        Some(format!(
            "/bots/{}/exchanges/{}?limit={}&job={}",
            encode(&self.bot),
            encode(peer["bot"].as_str()?),
            self.limit,
            encode(peer["job"].as_str().unwrap_or_default()),
        ))
    }
}

/// Whether a failed read of `path` leaves what is on screen there.
pub(crate) fn keeps(s: &mut State, path: &str) -> bool {
    let held = s.panel_cache.get_mut(path);
    let Some(held) = held.filter(|v| path.contains("/exchanges/") && v["messages"].is_array())
    else {
        return false;
    };
    // The longer list did not come: its key is back, to be pressed again.
    if held["reading"].take() == true {
        held["older"] = true.into();
    }
    true
}

fn open(s: &mut State, bot: String, peers: Vec<Value>) {
    s.exchange = Open {
        bot,
        peers,
        limit: PAGE,
        landing: true,
        ..Open::default()
    };
    popout::show(s, CARD);
    sync(s);
}

fn read(s: &mut State, path: String) {
    s.panel_cache.insert(path.clone(), Value::Null);
    s.dispatch(Action::ReadPanel(path));
}

/// Reads what is not here yet, and again once the chat behind the window has moved on.
pub(crate) fn sync(s: &mut State) -> bool {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let Some(path) = s.exchange.path().filter(|_| s.ready) else {
        return false;
    };
    let mut now = DefaultHasher::new();
    (s.messages.len(), &s.thinking, s.exchange.at).hash(&mut now);
    let now = now.finish();
    match s.panel_cache.get(&path) {
        None => {
            s.exchange.seen = now;
            read(s, path);
            true
        }
        Some(held) if !held.is_null() && s.exchange.seen != now => {
            s.exchange.seen = now;
            crate::controller::read_once(s, &path);
            true
        }
        _ => false,
    }
}

fn earlier(s: &mut State) {
    let held = s
        .exchange
        .path()
        .and_then(|path| s.panel_cache.get(&path).cloned());
    // The server gives more than asked for when the job it was opened for is further back.
    let given = held.as_ref().and_then(|held| held["limit"].as_u64());
    s.exchange.limit = s.exchange.limit.max(given.unwrap_or(0) as usize) + PAGE;
    if let (Some(path), Some(mut held)) = (s.exchange.path(), held) {
        // What is here stays while the longer list is read.
        held["older"] = false.into();
        held["reading"] = true.into();
        s.panel_cache.insert(path.clone(), held);
        crate::controller::read_once(s, &path);
    }
}

/// The Bot as the sidebar has it, or as the server or the chat names it once it is deleted.
fn face<'a>(s: &'a State, id: &Value, other: &'a Value) -> &'a Value {
    s.bots.iter().find(|b| b["id"] == *id).unwrap_or(other)
}

fn name(bot: &Value) -> &str {
    bot.str_nonempty("name").unwrap_or("Bot")
}

fn words(k: &Kit, words: impl Into<String>) -> El {
    text(words.into())
        .font(font(k, 12.0, 400.0))
        .color(k.c.text_muted)
}

/// One quiet line in the middle of the chat that opens the window.
fn line(s: &State, k: &Kit, key: String, label: &str, peers: Vec<Value>, said: Vec<El>) -> El {
    let bot = s.selected.clone().unwrap_or_default();
    let pill = icon_key::keeps_typing(row(), quota::PHONE)
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .min_w(0.0)
        .shrink()
        .min_h(28.0)
        .px(10.0)
        .py(4.0)
        .gap(6.0)
        .center_y()
        .radius(radius::PILL)
        .fill(theme::well_fill(k))
        .hover(theme::hover_fill(k))
        .focus_halo(k, radius::PILL)
        .children(said)
        .child(
            rune::icon(&icons::CHEVRON_RIGHT, 14.0)
                .color(k.c.icon_base)
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| open(s, bot.clone(), peers.clone()))
        .press_on_return();
    row()
        .w_full()
        .py(4.0)
        .pr(timeline::off_centre(s))
        .center()
        .child(pill)
}

/// "Job from Adjust": all that a job another Bot handed this one leaves in its chat.
pub(super) fn handed_line<'a>(
    s: &'a State,
    message: &Value,
    rows: impl Iterator<Item = &'a Value>,
    k: &Kit,
) -> El {
    let from = &message["exchange"];
    let bot = face(s, &from["bot"], from);
    let (mut live, mut last) = (false, None);
    for row in rows {
        // One waiting for its turn is not among those thinking.
        live |= row["exchange"]["queued"] == true
            || s.thinking.iter().any(|(task, ..)| row["task_id"] == **task);
        if row["role"] == "assistant" {
            last = Some(row);
        }
    }
    let state = if live {
        Some("进行中")
    } else if last.is_some_and(|row| row["failed"] == true) {
        Some("没有完成")
    } else if last.is_some_and(|row| row["stopped"] == true) {
        Some("已停止")
    } else {
        None
    };
    let title = t("{0} 派来的活", &[name(bot)]);
    let label = state.map_or_else(|| title.clone(), |state| format!("{title}, {}", tr(state)));
    let mut said = vec![
        crate::art::avatar(s, bot, FACE, k.dark).a11y_hidden(),
        words(k, title).min_w(0.0).shrink().wrap(),
    ];
    said.extend(state.map(|state| words(k, tr(state)).color(k.c.text_weak).max_lines(1)));
    let key = format!("handed-{}", from["job"].as_str().unwrap_or_default());
    let line = line(s, k, key, &label, vec![from.clone()], said);
    // What it takes to go on (sign in, connect again) is the owner's to do, so its key stays here.
    let failed = last.filter(|row| !live && row["failed"] == true);
    let own = s
        .bots
        .iter()
        .find(|b| b["id"].as_str() == s.selected.as_deref());
    let key = failed.and_then(|row| {
        notice::recovery_button(s, k, &timeline::failure_words(row), own, Some(row))
    });
    let Some(key) = key else { return line };
    col().w_full().child(line).child(
        row()
            .w_full()
            .pr(timeline::off_centre(s))
            .center()
            .child(key),
    )
}

/// "Messaged [faces] 3 bots": under the turn that handed out the work.
pub(super) fn asked_line(s: &State, message: &Value, k: &Kit) -> El {
    let peers = message.list("asked").to_vec();
    let label = match &peers[..] {
        [one] => t("已发消息给 {0}", &[name(face(s, &one["bot"], one))]),
        many => t("已发消息给 {0} 个 Bot", &[&many.len().to_string()]),
    };
    let mut faces = row().gap(-6.0).center_y().a11y_hidden();
    for peer in peers.iter().take(3) {
        faces = faces.child(crate::art::avatar(
            s,
            face(s, &peer["bot"], peer),
            FACE,
            k.dark,
        ));
    }
    let said = vec![faces, words(k, &label).min_w(0.0).shrink().wrap()];
    let key = message["id"].as_str().unwrap_or("asked").to_owned();
    line(s, k, key, &label, peers, said)
}

pub(super) fn card(s: &State, k: &Kit) -> El {
    let open = &s.exchange;
    let path = open.path().unwrap_or_default();
    let held = s.panel_cache.get(&path).unwrap_or(&Value::Null);
    let bots = held.list("bots");
    let known = |id: &Value| bots.iter().find(|b| b["id"] == *id);
    let peer = open.peers.get(open.at).unwrap_or(&Value::Null);
    let own = json!(open.bot);
    let sides = [
        face(s, &own, known(&own).unwrap_or(&Value::Null)),
        face(s, &peer["bot"], known(&peer["bot"]).unwrap_or(peer)),
    ];
    let title = sides.map(name).join(" ⇄ ");
    let side = |at: usize| {
        row()
            .gap(6.0)
            .center_y()
            .min_w(0.0)
            .shrink()
            .child(crate::art::avatar(s, sides[at], 24.0, k.dark))
            .child(
                text(name(sides[at]))
                    .font(font(k, 14.0, 600.0))
                    .color(k.c.text_base)
                    .min_w(0.0)
                    .shrink()
                    .max_lines(1)
                    .truncate(),
            )
    };
    let bar = reader::bar("exchange-header")
        .child(
            row()
                .key("exchange-title")
                .role("heading")
                .label(title)
                .grow(1.0)
                .min_w(0.0)
                .gap(10.0)
                .center()
                .child(side(0))
                .child(
                    rune::icon(&panels::icons::ARROWS_LEFT_RIGHT, 14.0)
                        .color(k.c.icon_base)
                        .a11y_hidden(),
                )
                .child(side(1)),
        )
        .child(icon_button(
            "exchange-close",
            tr("关闭面板"),
            &icons::X,
            28.0,
            k,
            panels::close,
        ));
    let mut top = col().w_full().child(bar);
    if open.peers.len() > 1 {
        let mut strip = tabs::choices(k, "exchange-peers", "选择一个 Bot");
        for (at, peer) in open.peers.iter().enumerate() {
            let key = format!("exchange-peers-{at}");
            let name = name(face(s, &peer["bot"], peer));
            strip = strip.child(tabs::choice(
                k,
                &key,
                name,
                at == open.at,
                false,
                move |s| {
                    s.exchange.at = at;
                    s.exchange.limit = PAGE;
                    s.exchange.landing = true;
                    sync(s);
                },
            ));
        }
        top = top.child(
            row()
                .w_full()
                .px(20.0)
                .pb(8.0)
                .center()
                .flex_wrap()
                .child(strip),
        );
    }
    let body = match held["messages"].as_array() {
        Some(messages) if messages.is_empty() => note(k, words(k, tr("还没有消息"))),
        Some(messages) => conversation(s, k, messages, held["older"] == true, &known),
        None if held["error"].is_string() => note(
            k,
            row()
                .gap(8.0)
                .center_y()
                .child(words(k, tr("加载失败")).color(k.c.danger.fg))
                .child(compact_off(
                    "exchange-retry",
                    tr("重试"),
                    k,
                    !s.ready,
                    move |s: &mut State| read(s, path.clone()),
                )),
        ),
        None => note(k, parts::spinner(k, 16.0))
            .role("status")
            .label(tr("加载中")),
    };
    let scroll = col()
        .key("exchange-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .child(reader::column(s, body));
    col()
        .key(CARD)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(top.child(theme::hairline(k)))
        .child(parts::dialog_scroll(k, scroll))
}

/// A job from a while ago is brought into sight; the newest one stands at the end already.
fn land(s: &mut State, tx: &mut rune::Tx) -> bool {
    if !s.exchange.landing {
        return false;
    }
    let held = s.exchange.path().and_then(|path| s.panel_cache.get(&path));
    let Some(messages) = held.and_then(|held| held["messages"].as_array()) else {
        return false;
    };
    let job = &s.exchange.peers[s.exchange.at]["job"];
    let old = messages.last().is_some_and(|m| m["job"] != *job);
    let row = messages
        .iter()
        .find(|m| old && m["id"] == *job)
        .map(said_key);
    s.exchange.landing = false;
    if let Some(row) = row {
        tx.scroll_center_in_instant("exchange-scroll", row);
    }
    true
}

fn said_key(message: &Value) -> String {
    format!("exchange-{}", message["id"].as_str().unwrap_or_default())
}

fn note(k: &Kit, what: El) -> El {
    row().w_full().center().child(
        row()
            .min_h(32.0)
            .px(12.0)
            .center_y()
            .radius(radius::PILL)
            .fill(theme::well_fill(k))
            .child(what),
    )
}

fn conversation<'a>(
    s: &'a State,
    k: &Kit,
    messages: &'a [Value],
    older: bool,
    known: &dyn Fn(&Value) -> Option<&'a Value>,
) -> El {
    // A list of its own for each Bot: it reports once it is drawn, and is scrolled to the job then.
    let mut list = col()
        .key(format!("exchange-said-{}", s.exchange.at))
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .on_drawn_layout_tx(|s: &mut State, _, tx| {
            if !land(s, tx) {
                tx.live_only();
            }
        });
    if older {
        list = list.child(row().w_full().center().child(button_off(
            "exchange-earlier",
            tr("加载更早的消息"),
            k,
            !s.ready,
            earlier,
        )));
    }
    // As in the chat: the date on the first of each day, the time alone after an hour's silence.
    let mut stamped: Option<timeline::CachedTimestamp> = None;
    for message in messages {
        if message["id"] == message["job"]
            && let Some(now) = timeline::cached_timestamp(message)
            && let (Some(date), Some(hhmm), Some(minutes)) = (now.date, &now.hhmm, now.minutes)
        {
            let last = stamped.as_ref();
            let when = if last.and_then(|last| last.date) != Some(date) {
                Some(format!("{} {hhmm}", written_day(date, &s.language, true)))
            } else {
                last.and_then(|last| last.minutes)
                    .filter(|last| minutes - last >= 60)
                    .map(|_| hhmm.to_string())
            };
            list = list.children(when.map(|when| {
                words(k, when)
                    .font(theme::tnum(font(k, 12.0, 400.0)))
                    .self_center()
            }));
            stamped = Some(now);
        }
        list = list.child(said(s, k, message, known));
    }
    list
}

fn said<'a>(
    s: &'a State,
    k: &Kit,
    message: &'a Value,
    known: &dyn Fn(&Value) -> Option<&'a Value>,
) -> El {
    let id = &message["bot"];
    let bot = face(s, id, known(id).unwrap_or(&Value::Null));
    let key = said_key(message);
    let mut bubble = col()
        .min_w(0.0)
        .shrink()
        .max_w(640.0)
        .px(12.0)
        .py(8.0)
        .gap(4.0)
        .radius(radius::MD)
        .child(
            text(name(bot))
                .font(font(k, 12.0, 600.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    let state = match message["status"].as_str() {
        None | Some("completed") => None,
        Some("running") => Some("进行中"),
        Some("waiting") => Some("等你处理"),
        Some("stopped") => Some("已停止"),
        Some(_) => Some("没有完成"),
    };
    if let Some(state) = state {
        let mut line = row()
            .role("status")
            .label(tr(state))
            .gap(8.0)
            .center_y()
            .child(words(k, tr(state)));
        if state == "进行中" {
            line = line.child(parts::thinking_dots(k, false, s.motion.reduced_motion()));
        }
        bubble = bubble.child(line);
    }
    if let Some(reason) = message.str_nonempty("reason") {
        bubble = bubble.child(
            text(t_server(reason))
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_base)
                .wrap_anywhere()
                .selectable(true),
        );
    }
    if let Some(source) = message.str_nonempty("text") {
        bubble = bubble.child(markdown::reply(
            s,
            source,
            false,
            k,
            id.as_str(),
            false,
            Some(&key),
        ));
    }
    for file in message.list("files") {
        bubble = bubble.child(timeline::file_card(s, file, k, 320.0));
    }
    row()
        .key(key.clone())
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_end()
        .child(crate::art::avatar(s, bot, 28.0, k.dark).a11y_hidden())
        .child(theme::raised_on(k, bubble, theme::raised_fill(k)))
}

/// The chat of a Bot that another one hands work to, and what the two said.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) mod fixture {
    use super::*;
    use crate::fixtures::loc;

    /// Two finished jobs from one Bot, one going on, and the chat's own words around them.
    pub(crate) fn chat(s: &mut State) {
        crate::fixtures::chat(s);
        let bot = |id: &str, name: &str, shape: &str| json!({"id":id,"name":name,"avatar_shape":shape,"avatar_emoji":"🤖","provider":"claude","project":"/w"});
        s.bots = vec![
            bot(
                "fixture-ads",
                loc(s, "投放分析", "Ad Analyst", "広告アナリスト"),
                "shape_02",
            ),
            bot(
                "fixture-data",
                loc(s, "数据核对", "Data Checker", "データ確認"),
                "shape_22",
            ),
            bot(
                "fixture-copy",
                loc(s, "文案", "Copywriter", "コピーライター"),
                "shape_08",
            ),
            bot(
                "fixture-chart",
                loc(s, "图表", "Charts", "グラフ"),
                "shape_05",
            ),
        ];
        s.selected = Some("fixture-ads".into());
        let main = loc(s, "运营主管", "Operations Lead", "運営リード");
        let say = |id: i64, task: &str, kind: &str, origin: &str, text: &str, at: &str| {
            let mut entry = json!({"id":id,"task_id":task,"kind":kind,"origin":origin,"from":main,"created_at":at,"content":text});
            if kind == "task_event" {
                entry["content"] = Value::Null;
                entry["event"] = json!({"id":id,"kind":"output","created_at":at,
                    "data":{"type":"assistant","message":{"content":[{"type":"text","text":text}]}}});
            }
            entry
        };
        let report = loc(
            s,
            "搜索广告的转化最好，信息流点击多但下单少。",
            "Search ads convert best; feed ads get clicks but few orders.",
            "検索広告の成果が最も高く、フィード広告はクリックの割に注文が少ないです。",
        );
        let entries = [
            say(
                1,
                "job",
                "user_message",
                "delegate",
                loc(
                    s,
                    "看一下上周的投放。",
                    "Look at last week's ads.",
                    "先週の広告を見てください。",
                ),
                "2026-11-05T12:20:00Z",
            ),
            say(
                2,
                "job",
                "task_event",
                "delegate",
                report,
                "2026-11-05T12:23:00Z",
            ),
            say(
                3,
                "own",
                "user_message",
                "user",
                loc(
                    s,
                    "哪个渠道该加预算？",
                    "Which channel should get more budget?",
                    "予算を増やすべきチャネルは？",
                ),
                "2026-11-06T02:00:00Z",
            ),
            say(
                4,
                "own",
                "task_event",
                "user",
                loc(
                    s,
                    "我先请三个 Bot 各查一部分，再给你结论。",
                    "I'll have three Bots check a part each, then tell you.",
                    "三つの Bot に分担して確認してもらい、結論をお伝えします。",
                ),
                "2026-11-06T02:01:00Z",
            ),
            say(
                5,
                "back",
                "user_message",
                "report",
                "",
                "2026-11-06T02:08:00Z",
            ),
            say(
                6,
                "back",
                "task_event",
                "report",
                loc(
                    s,
                    "给搜索广告加预算：每单成本最低，还有余量。",
                    "Give search ads more: they cost least per order and still have room.",
                    "検索広告に増やしましょう。注文あたりの費用が最も低く、まだ余地があります。",
                ),
                "2026-11-06T02:09:00Z",
            ),
            say(
                7,
                "next",
                "user_message",
                "delegate",
                loc(
                    s,
                    "再看一下这周的。",
                    "Now this week's.",
                    "今週分もお願いします。",
                ),
                "2026-11-06T03:30:00Z",
            ),
        ];
        let from = |job: &str| json!({"bot":"fixture-main","name":main,"job":job});
        let peers: Vec<Value> = s.bots[1..]
            .iter()
            .map(|b| json!({"bot":b["id"],"name":b["name"],"job":format!("for-{}", b["id"].as_str().unwrap())}))
            .collect();
        let tasks = [
            (
                "job",
                json!({"id":"job","bot_id":"fixture-ads","status":"completed","exchange":from("job")}),
            ),
            (
                "own",
                json!({"id":"own","bot_id":"fixture-ads","status":"completed","asked":peers}),
            ),
            (
                "back",
                json!({"id":"back","bot_id":"fixture-ads","status":"completed","reported":peers[0]}),
            ),
            (
                "next",
                json!({"id":"next","bot_id":"fixture-ads","status":"running","exchange":from("next")}),
            ),
        ];
        s.thinking = vec![("next".into(), "fixture-ads".into(), String::new())];
        s.running = true;
        let tasks = tasks
            .into_iter()
            .map(|(id, task)| (id.to_owned(), task))
            .collect();
        let (rows, models) =
            crate::presentation::dialogue_with_models_and_tasks(&entries, &[], Some(&tasks));
        s.messages = crate::presentation::reply_bubbles(rows, &s.thinking, &models);
        s.bots.push(bot("fixture-main", main, "shape_13"));
    }

    /// The window: two days, a report with a table and a file, a failure and a job going on.
    pub(crate) fn window(s: &mut State) {
        chat(s);
        let main = s.bots[4].clone();
        open(
            s,
            "fixture-ads".into(),
            vec![json!({"bot":main["id"],"name":main["name"],"job":"next"})],
        );
        s.actions.clear();
        let report = loc(
            s,
            "搜索广告的转化最好，信息流点击多但下单少。\n\n| 渠道 | 花费 | 下单 |\n|---|---|---|\n| 搜索 | 1,200 | 86 |\n| 信息流 | 1,900 | 31 |",
            "Search ads convert best; feed ads get clicks but few orders.\n\n| Channel | Spend | Orders |\n|---|---|---|\n| Search | 1,200 | 86 |\n| Feed | 1,900 | 31 |",
            "検索広告の成果が最も高く、フィード広告はクリックの割に注文が少ないです。\n\n| チャネル | 費用 | 注文 |\n|---|---|---|\n| 検索 | 1,200 | 86 |\n| フィード | 1,900 | 31 |",
        );
        let job = |id: &str, text: &str, at: &str| json!({"id":id,"job":id,"bot":"fixture-main","text":text,"created_at":at});
        let read = json!({"bots":[s.bots[0], main],"older":false,"limit":PAGE,"messages":[
            job("job", loc(s, "看一下上周的投放。", "Look at last week's ads.", "先週の広告を見てください。"), "2026-11-05T12:20:00Z"),
            {"id":"job:answer","job":"job","bot":"fixture-ads","status":"completed","text":report,"created_at":"2026-11-05T12:23:00Z",
             "files":[{"id":"f","bot_id":"fixture-ads","filename":"ads-week-44.csv","size_bytes":4200}]},
            job("sheet", loc(s, "把明细放进共享表格。", "Put the details in the shared sheet.", "明細を共有シートに入れてください。"), "2026-11-06T02:30:00Z"),
            {"id":"sheet:answer","job":"sheet","bot":"fixture-ads","status":"failed","created_at":"2026-11-06T02:31:00Z",
             "reason":loc(s, "共享表格是只读的。", "The shared sheet is read-only.", "共有シートは閲覧専用です。")},
            job("next", loc(s, "再看一下这周的。", "Now this week's.", "今週分もお願いします。"), "2026-11-06T03:30:00Z"),
            {"id":"next:answer","job":"next","bot":"fixture-ads","status":"running"},
        ]});
        let path = s.exchange.path().unwrap();
        s.panel_cache.insert(path, read);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_turns_keep_their_date_and_corners() {
        let s = State::default();
        let k = crate::theme::kit(false);
        let messages = [
            json!({"id":"a","job":"a","bot":"one","created_at":"2026-11-05T12:00:00Z"}),
            json!({"id":"a:answer","job":"a","bot":"two","created_at":"2026-11-06T12:00:00Z"}),
            json!({"id":"b","job":"b","bot":"one","created_at":"2026-11-06T12:01:00Z"}),
        ];
        let list = conversation(&s, &k, &messages, false, &|_| None);
        let rows = &list.children;
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[1].key.as_deref(), Some("exchange-a"));
        assert_eq!(rows[2].key.as_deref(), Some("exchange-a:answer"));
        assert_eq!(rows[4].key.as_deref(), Some("exchange-b"));
        for row in [&rows[1], &rows[2]] {
            let bubble = row.children.last().unwrap();
            assert_eq!(bubble.vis.radii(), [radius::MD; 4]);
        }
    }

    #[test]
    fn a_failed_refresh_keeps_what_the_window_shows_and_a_first_failure_does_not() {
        let mut s = State {
            ready: true,
            ..State::default()
        };
        open(
            &mut s,
            "a".into(),
            vec![json!({"bot":"b","name":"B","job":"j"})],
        );
        let path = s.exchange.path().unwrap();
        assert_eq!(path, "/bots/a/exchanges/b?limit=50&job=j");
        assert!(crate::model::dev_workbench_read(&path));
        assert!(matches!(&s.actions[..], [Action::ReadPanel(read)] if *read == path));
        assert!(!keeps(&mut s, &path));
        s.panel_cache
            .insert(path.clone(), json!({"messages":[],"older":true}));
        assert!(keeps(&mut s, &path));
        // Nothing new in the chat: nothing to read. A turn that ends: once more, over what is held.
        assert!(!sync(&mut s));
        s.messages.push(json!({"id":1,"role":"assistant"}));
        s.actions.clear();
        s.backend_session = Some(1);
        assert!(sync(&mut s) && !sync(&mut s));
        assert_eq!(s.actions.len(), 1);
        assert!(keeps(&mut s, &path));
        earlier(&mut s);
        let longer = s.exchange.path().unwrap();
        assert!(longer.contains("limit=100") && s.panel_cache[&longer]["older"] == false);
        // The longer list did not come: its key is back.
        assert!(keeps(&mut s, &longer) && s.panel_cache[&longer]["older"] == true);
        // Opened on an old job, the server went back 120: the next read asks for more than that.
        s.panel_cache.get_mut(&longer).unwrap()["limit"] = 120.into();
        earlier(&mut s);
        assert!(s.exchange.path().unwrap().contains("limit=170"));
    }
}
