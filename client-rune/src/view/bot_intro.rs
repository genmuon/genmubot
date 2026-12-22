//! Bot list hover card. Only a deliberate hover can request an introduction.
//! The server owns the summary and decides which conversations may contribute.
use std::collections::{HashMap, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use rune::{Align, El, Side, col, row, text};
use rune_kit::Kit;
use serde_json::Value;

use crate::model::{Action, State};
use crate::theme::{FocusHalo, font, tr};

const DWELL: Duration = Duration::from_millis(450);
const FRESH: Duration = Duration::from_secs(90);
const LIMIT: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub(crate) session: u32,
    bot: String,
    version: Version,
}

struct Cached {
    version: Version,
    at: Instant,
    intro: String,
    last_message_at: Option<String>,
}

#[derive(Default)]
pub(crate) struct Intros {
    hover: Option<String>,
    avatar_hovered: bool,
    card_hovered: bool,
    since: Option<Instant>,
    pending: HashMap<String, Read>,
    read: HashMap<String, Cached>,
}

fn bot<'a>(s: &'a State, id: &str) -> Option<&'a Value> {
    s.bots
        .iter()
        .find(|b| b["id"] == id && !b["members"].is_array())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Version {
    scope: u64,
    preview: u64,
}

fn version(s: &State, bot: &Value) -> Version {
    let mut h = DefaultHasher::new();
    s.backend_session.hash(&mut h);
    s.language.hash(&mut h);
    bot["team"].hash(&mut h);
    bot["name"].hash(&mut h);
    let scope = h.finish();
    for field in [
        "last_message_at",
        "last_message_preview",
        "working",
        "running",
    ] {
        bot[field].hash(&mut h);
    }
    Version {
        scope,
        preview: h.finish(),
    }
}

pub(super) fn watch(el: El, id: &str) -> El {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return el;
    }
    let id = id.to_owned();
    el.key(format!("bot-avatar-{id}"))
        .on_hover_change(move |s: &mut State, inside, tx| {
            if inside {
                if s.intros.hover.as_ref() != Some(&id) {
                    s.intros.card_hovered = false;
                    s.intros.since = Some(Instant::now());
                    s.intros.hover = Some(id.clone());
                }
                s.intros.avatar_hovered = true;
                tx.wake_after(DWELL);
            } else if s.intros.hover.as_ref() == Some(&id) {
                s.intros.avatar_hovered = false;
                if !s.intros.card_hovered {
                    dismiss(s);
                }
            }
            tx.wake_after(Duration::ZERO);
        })
}

pub(crate) fn dismiss(s: &mut State) {
    s.intros.hover = None;
    s.intros.since = None;
    s.intros.avatar_hovered = false;
    s.intros.card_hovered = false;
}

pub(crate) fn poll(s: &mut State) -> bool {
    let Some(id) = s.intros.hover.as_deref() else {
        return false;
    };
    let Some(b) = bot(s, id).filter(|_| s.panel.is_none()) else {
        dismiss(s);
        return true;
    };
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        return false;
    };
    if !s.ready
        || s.intros.pending.contains_key(id)
        || s.intros.since.is_none_or(|t| t.elapsed() < DWELL)
    {
        return false;
    }
    let version = version(s, b);
    if s.intros.read.get(id).is_some_and(|c| {
        c.version.scope == version.scope
            && (super::sidebar::busy(b) || (c.version == version && c.at.elapsed() < FRESH))
    }) {
        return false;
    }
    let read = Read {
        session,
        bot: id.to_owned(),
        version,
    };
    s.intros.pending.insert(read.bot.clone(), read.clone());
    s.dispatch(Action::ReadBotIntro(read));
    true
}

pub(crate) fn fetch(api: &genmubot_client_core::Api, read: &Read) -> Result<Value, String> {
    if api.session() != Some(read.session) || !api.is_current() {
        return Err(tr("后台已变化，请重新读取。"));
    }
    api.post_slow(
        &format!("/bots/{}/intro", read.bot),
        serde_json::json!({}),
        70,
    )
}

pub(crate) fn apply(s: &mut State, read: Read, reply: Result<Value, String>) -> bool {
    if s.backend_session.or(s.fixture.then_some(0)) != Some(read.session)
        || s.intros.pending.get(&read.bot) != Some(&read)
    {
        return false;
    }
    s.intros.pending.remove(&read.bot);
    let Some(b) = bot(s, &read.bot) else {
        return false;
    };
    if version(s, b) != read.version {
        return false;
    }
    let line = reply
        .as_ref()
        .ok()
        .and_then(|v| v["intro"].as_str())
        .unwrap_or("")
        .trim();
    cache(s, read.bot, read.version, line.chars().take(180).collect());
    true
}

fn cache(s: &mut State, id: String, version: Version, intro: String) {
    let last_message_at = bot(s, &id)
        .and_then(|b| b["last_message_at"].as_str())
        .map(str::to_owned);
    let cache = &mut s.intros.read;
    cache.insert(
        id,
        Cached {
            version,
            at: Instant::now(),
            last_message_at,
            intro,
        },
    );
    if cache.len() > LIMIT
        && let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, c)| c.at)
            .map(|(id, _)| id.clone())
    {
        cache.remove(&oldest);
    }
}

#[cfg(test)]
pub(crate) fn dwell(s: &mut State) {
    s.intros.since = Some(Instant::now() - DWELL);
    poll(s);
}

pub(crate) fn reset(s: &mut State) {
    s.intros = Intros::default();
}

#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn preload(s: &mut State, id: &str, line: &str) {
    let version = bot(s, id).map(|b| version(s, b)).unwrap_or_default();
    cache(s, id.to_owned(), version, line.to_owned());
}

#[cfg(test)]
pub(crate) fn cached_count(s: &State) -> usize {
    s.intros.read.len()
}

pub(super) fn peek(s: &State, k: &Kit) -> Option<El> {
    if s.panel.is_some() || !s.ready {
        return None;
    }
    let id = s.intros.hover.as_deref()?;
    let b = bot(s, id)?;
    let name = b["name"].as_str().unwrap_or("Bot");
    let current = version(s, b);
    let cached = s.intros.read.get(id).filter(|c| {
        c.version.scope == current.scope
            && !c.intro.is_empty()
            && (c.version == current
                || super::sidebar::busy(b)
                || c.last_message_at
                    .as_deref()
                    .zip(b["last_message_at"].as_str())
                    .is_some_and(|(old, new)| old < new))
    });
    if cached.is_none()
        && s.intros
            .pending
            .get(id)
            .is_none_or(|r| r.version != current)
    {
        return None;
    }
    let jump = id.to_owned();
    let header = row()
        .key(format!("bot-intro-header-{id}"))
        .role("button")
        .label(format!("{} · {}", name, tr("打开聊天")))
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .min_h(28.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(
            text(name)
                .font(font(k, 14., 600.))
                .color(k.c.text_base)
                .min_w(0.)
                .grow(1.)
                .max_lines(1)
                .truncate(),
        )
        .on_press(move |s: &mut State| {
            dismiss(s);
            super::sidebar::reveal_chat(s);
            s.select_bot(jump.clone());
        });
    let mut card = col()
        .w(288.)
        .min_w(0.)
        .min_h(0.)
        .shrink()
        .padding(8.)
        .gap(2.)
        .child(header);
    if let Some(cached) = cached {
        card = card.child(
            text(cached.intro.clone())
                .key("bot-intro-text")
                .w_full()
                .min_w(0.)
                .px(6.)
                .pb(4.)
                .font(font(k, 13., 400.))
                .color(k.c.text_weak)
                .wrap_anywhere()
                .max_lines(4)
                .truncate(),
        );
    } else {
        card = card.child(super::loading(k));
    }
    let hover = id.to_owned();
    // Keep the path from the avatar to the card hoverable, even in a detached window.
    Some(
        row()
            .key("bot-intro-peek")
            .pl(6.)
            .child(crate::theme::surface(card, s, k, 9).role("dialog"))
            .on_hover_change(move |s: &mut State, inside, tx| {
                if s.intros.hover.as_ref() == Some(&hover) {
                    s.intros.card_hovered = inside;
                    if !inside && !s.intros.avatar_hovered {
                        dismiss(s);
                    }
                    tx.wake_after(Duration::ZERO);
                }
            })
            .anchored_fit(format!("bot-avatar-{id}"), Side::Right, Align::Start, 0.),
    )
}
