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
const LEAVE: Duration = Duration::from_millis(120);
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
    recent: Vec<String>,
    last_message_at: Option<String>,
}

impl Cached {
    /// Whether this still describes `bot`: the same history, or one that only grew since.
    fn holds(&self, bot: &Value, current: Version) -> bool {
        self.version.scope == current.scope
            && (self.version == current
                || super::sidebar::busy(bot)
                || self
                    .last_message_at
                    .as_deref()
                    .zip(bot["last_message_at"].as_str())
                    .is_some_and(|(old, new)| old < new))
    }
}

#[derive(Default)]
pub(crate) struct Intros {
    pub(super) hover: Option<String>,
    avatar_hovered: bool,
    card_hovered: bool,
    pressed: Option<Instant>,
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

pub(super) fn watch(s: &State, el: El, id: &str) -> El {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return el;
    }
    let dwell = if s.intros.hover.as_deref() == Some(id) {
        Duration::ZERO
    } else {
        DWELL
    };
    let id = id.to_owned();
    el.key(format!("bot-avatar-{id}"))
        .hover_delays(dwell, LEAVE)
        .on_hover_change(move |s: &mut State, inside, tx| {
            if inside {
                // The Bot was pressed before the card was due: it isn't wanted any more.
                if s.intros.pressed.is_some_and(|at| at.elapsed() < DWELL) {
                    return;
                }
                if s.intros.hover.as_ref() != Some(&id) {
                    s.intros.card_hovered = false;
                    s.intros.hover = Some(id.clone());
                }
                s.intros.avatar_hovered = true;
                poll(s);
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
    s.intros.avatar_hovered = false;
    s.intros.card_hovered = false;
}

/// A Bot was opened or picked up: the card leaves the list clear until the next hover.
pub(super) fn put_away(s: &mut State) {
    dismiss(s);
    s.intros.pressed = Some(Instant::now());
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
    if !s.ready || s.intros.pending.contains_key(id) {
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
    let current = version(s, b);
    // A working Bot's preview changes all the time. Its card is read again once it is done.
    if current != read.version && !(current.scope == read.version.scope && super::sidebar::busy(b))
    {
        return false;
    }
    let kept = reply.is_err()
        && s.intros
            .read
            .get(&read.bot)
            .is_some_and(|c| c.holds(b, current));
    if kept {
        if let Some(cached) = s.intros.read.get_mut(&read.bot) {
            cached.version = read.version;
            cached.at = Instant::now();
        }
    } else {
        cache(s, read.bot, read.version, &reply.unwrap_or_default());
    }
    true
}

fn cache(s: &mut State, id: String, version: Version, profile: &Value) {
    let intro = profile["intro"]
        .as_str()
        .unwrap_or("")
        .trim()
        .chars()
        .take(180)
        .collect();
    let recent = profile["recent"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['\n', '\r']))
        .take(3)
        .map(str::to_owned)
        .collect();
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
            recent,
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

pub(crate) fn reset(s: &mut State) {
    s.intros = Intros::default();
}

#[cfg(test)]
pub(crate) fn preload(s: &mut State, id: &str, line: &str) {
    preload_profile(s, id, &serde_json::json!({"intro":line}));
}

#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn preload_profile(s: &mut State, id: &str, profile: &Value) {
    let version = bot(s, id).map(|b| version(s, b)).unwrap_or_default();
    cache(s, id.to_owned(), version, profile);
}

#[cfg(test)]
pub(crate) fn cached_count(s: &State) -> usize {
    s.intros.read.len()
}

pub(super) fn peek(s: &State, k: &Kit, height: f32) -> Option<El> {
    if s.panel.is_some() || !s.ready {
        return None;
    }
    let id = s.intros.hover.as_deref()?;
    let b = bot(s, id)?;
    let name = b["name"].as_str().unwrap_or("Bot");
    let current = version(s, b);
    let cached = s.intros.read.get(id).filter(|c| c.holds(b, current));
    if cached.is_none()
        && s.intros
            .pending
            .get(id)
            .is_none_or(|r| r.version.scope != current.scope)
    {
        return None;
    }
    const HEADER: f32 = 28.;
    const GAP: f32 = 4.;
    let inset = crate::theme::corner(s, 9) - crate::theme::radius::MD;
    let jump = id.to_owned();
    let header = row()
        .key(format!("bot-intro-header-{id}"))
        .role("button")
        .label(format!("{}, {}", name, tr("打开聊天")))
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .min_h(HEADER)
        .px(10.0)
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
        .child(rune::icon(&super::icons::CHEVRON_RIGHT, 14.).color(k.c.icon_base))
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            dismiss(s);
            super::sidebar::reveal_chat(s);
            s.select_bot(jump.clone());
            super::conversation::type_next(s, tx);
        });
    // The anchor fits physical window edges. Also constrain the card in the
    // scaled canvas, leaving the Bot name visible when the body scrolls.
    let max_height = (height - 16.).max(1.);
    let mut card = col()
        .w(288.)
        .max_h(max_height)
        .min_w(0.)
        .min_h(0.)
        .shrink()
        .padding(inset)
        .gap(GAP)
        .child(header);
    if let Some(cached) = cached {
        // Nothing to introduce yet: the Bot's own line from the list, in full.
        let (words, ink) = if cached.intro.is_empty() {
            (super::sidebar::bot_subtitle(b), k.c.text_weak)
        } else {
            (cached.intro.clone(), k.c.text_base)
        };
        let mut body = col()
            .key(format!("bot-intro-body-{id}"))
            .w_full()
            .min_w(0.)
            .min_h(0.)
            .shrink()
            .max_h((max_height - 2. * inset - HEADER - GAP).max(1.))
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            // Room for the cards' shadows inside the scroll's clip.
            .px(3.)
            .pt(1.)
            .pb(4.)
            .gap(8.)
            .child(
                crate::theme::card(k)
                    .key("bot-intro-summary")
                    .px(10.)
                    .py(8.)
                    .child(
                        text(words)
                            .key("bot-intro-text")
                            .w_full()
                            .min_w(0.)
                            .font(font(k, 13., 400.))
                            .color(ink)
                            .wrap_anywhere()
                            .max_lines(6),
                    ),
            );
        if !cached.recent.is_empty() {
            let mut rows = vec![
                row().w_full().min_h(24.0).center_y().child(
                    text(tr("最近完成"))
                        .font(font(k, 12., 600.))
                        .color(k.c.text_weak)
                        .truncate(),
                ),
            ];
            for (index, title) in cached.recent.iter().enumerate() {
                rows.push(
                    row()
                        .key(format!("bot-intro-work-{index}"))
                        .role("listitem")
                        .w_full()
                        .min_w(0.0)
                        .min_h(28.0)
                        .center_y()
                        .gap(6.)
                        .child(rune::icon(&super::icons::CHECK, 14.).color(k.c.icon_accent))
                        .child(
                            text(title.clone())
                                .min_w(0.)
                                .grow(1.)
                                .truncate()
                                .font(font(k, 13., 400.))
                                .color(k.c.text_base),
                        ),
                );
            }
            body = body.child(super::grouped(k, rows).key("bot-intro-recent"));
        }
        card = card.child(body);
    } else {
        card = card.child(super::loading(k));
    }
    let hover = id.to_owned();
    // Keep the path from the avatar to the card hoverable, even in a detached window.
    Some(
        row()
            .key("bot-intro-peek")
            .hover_delays(Duration::ZERO, LEAVE)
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
