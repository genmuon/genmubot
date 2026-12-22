//! Developer mode: hovering a bot's avatar in the list shows the PRs it opened and where each
//! one stands, read from `/bots/{id}/pulls`.
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::{Align, Color, El, Side, col, row, text};
use rune_kit::Kit;
use serde_json::Value;

use crate::model::{Action, State};
use crate::theme::{FocusHalo, font, tr};
use genmubot_client_core::Api;

/// A hover reads again once its answer is this old.
const FRESH: Duration = Duration::from_secs(60);
const MAX_PULLS_CACHE: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    session: u32,
    bot: String,
    links_first: bool,
}

#[derive(Default)]
pub(crate) struct Pulls {
    hover: Option<String>,
    avatar_hovered: bool,
    card_hovered: bool,
    pending: HashSet<String>,
    read: HashMap<String, (Instant, Result<Value, String>)>,
}

impl Pulls {
    fn insert_read(&mut self, bot: String, at: Instant, reply: Result<Value, String>) {
        self.read.insert(bot, (at, reply));
        while self.read.len() > MAX_PULLS_CACHE {
            let Some(oldest) = self
                .read
                .iter()
                .min_by_key(|(_, (instant, _))| *instant)
                .map(|(bot, _)| bot.clone())
            else {
                break;
            };
            self.read.remove(&oldest);
        }
    }
}

fn valid(bot: &str) -> bool {
    !bot.is_empty()
        && bot.len() <= 64
        && bot.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(crate) fn fetch(
    api: &Api,
    read: &Read,
    show_links: impl FnOnce(Value),
) -> Result<Value, String> {
    if api.session() != Some(read.session) || !api.is_current() {
        return Err(tr("后台已变化，请重新读取。"));
    }
    if !valid(&read.bot) {
        return Err(tr("无法读取 PR。"));
    }
    let path = format!("/bots/{}/pulls", read.bot);
    if read.links_first {
        match api.get(&format!("{path}?links_only=true")) {
            Ok(value) if value["github"] == "pending" => show_links(value),
            // No PRs, or an older backend already returned the full response.
            reply => return reply,
        }
    }
    api.get(&path)
}

/// The avatar `el`, made to show its bot's PRs while hovered in developer mode.
pub(super) fn watch(s: &State, el: El, bot: &str) -> El {
    if !s.developer || !valid(bot) {
        return el;
    }
    let bot = bot.to_owned();
    el.key(format!("bot-avatar-{bot}"))
        .on_hover_change(move |s: &mut State, inside, tx| {
            hover(s, &bot, inside);
            tx.wake_after(Duration::ZERO);
        })
}

fn hover(s: &mut State, bot: &str, inside: bool) {
    if !inside {
        if s.pulls.hover.as_deref() == Some(bot) {
            s.pulls.avatar_hovered = false;
            if !s.pulls.card_hovered {
                s.pulls.hover = None;
            }
        }
        return;
    }
    s.pulls.avatar_hovered = true;
    if s.pulls.hover.as_deref() != Some(bot) {
        s.pulls.card_hovered = false;
    }
    s.pulls.hover = Some(bot.to_owned());
    let cached = s.pulls.read.get(bot);
    let stale = cached.is_none_or(|(at, _)| at.elapsed() > FRESH);
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        return;
    };
    if s.ready && stale && s.pulls.pending.insert(bot.to_owned()) {
        let links_first = !cached.is_some_and(|(_, reply)| reply.is_ok());
        s.dispatch(Action::ReadBotPulls(Read {
            session,
            bot: bot.to_owned(),
            links_first,
        }));
    }
}

fn hover_card(s: &mut State, bot: &str, inside: bool) {
    if inside {
        s.pulls.card_hovered = true;
        s.pulls.hover = Some(bot.to_owned());
    } else {
        s.pulls.card_hovered = false;
        if !s.pulls.avatar_hovered && s.pulls.hover.as_deref() == Some(bot) {
            s.pulls.hover = None;
        }
    }
}

pub(crate) fn dismiss(s: &mut State) {
    s.pulls.hover = None;
    s.pulls.avatar_hovered = false;
    s.pulls.card_hovered = false;
}

pub(crate) fn poll(s: &mut State) -> bool {
    if (!s.developer || s.panel.is_some())
        && (s.pulls.hover.is_some() || s.pulls.avatar_hovered || s.pulls.card_hovered)
    {
        dismiss(s);
        true
    } else {
        false
    }
}

pub(crate) fn apply(s: &mut State, read: Read, reply: Result<Value, String>) -> bool {
    if s.backend_session.or(s.fixture.then_some(0)) != Some(read.session) {
        return false;
    }
    let shown = s.pulls.hover.as_deref() == Some(&read.bot);
    if !reply
        .as_ref()
        .is_ok_and(|value| value["github"] == "pending")
    {
        s.pulls.pending.remove(&read.bot);
        if reply.is_err()
            && let Some((at, Ok(value))) = s.pulls.read.get_mut(&read.bot)
            && value["github"] == "pending"
        {
            *at = Instant::now();
            value["github"] = Value::String("unavailable".into());
            return shown;
        }
    }
    s.pulls.insert_read(read.bot, Instant::now(), reply);
    shown
}

/// A bot's answer already read, for the headless `pulls` scene.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn preload(s: &mut State, bot: &str, value: Value) {
    s.pulls.insert_read(bot.into(), Instant::now(), Ok(value));
}

pub(crate) fn reset(s: &mut State) {
    s.pulls = Pulls::default();
}

#[cfg(test)]
pub(crate) fn cached_count(s: &State) -> usize {
    s.pulls.read.len()
}

/// What a PR is waiting on, most urgent first, and its colour.
fn status(pr: &Value, k: &Kit) -> (&'static str, Color) {
    match pr["state"].as_str() {
        Some("merged") => ("已合并", k.c.text_accent),
        Some("closed") => ("已关闭", k.c.text_weak),
        Some(_) if pr["checks"] == "failed" => ("检查失败", crate::theme::danger(k)),
        Some(_) if pr["conflict"] == true => ("有合并冲突", k.c.warning.fg),
        Some(_) if pr["changes_requested"] == true => ("已要求修改", k.c.warning.fg),
        Some("draft") => ("草稿", k.c.text_weak),
        Some(_) if pr["checks"] == "running" => ("检查中", k.c.text_accent),
        Some(_) if pr["checks"] == "passed" => ("检查通过", k.c.success.fg),
        Some(_) => ("开放中", k.c.success.fg),
        None => ("", k.c.text_weak),
    }
}

fn pull(pr: &Value, k: &Kit) -> Option<El> {
    let repo = pr["repo"].as_str()?;
    let number = pr["number"].as_u64()?;
    let title = pr["title"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("#{number}"));
    let url = pr["url"]
        .as_str()
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://github.com/{repo}/pull/{number}"));
    let (label, tone) = status(pr, k);
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let place = match pr["branch"].as_str() {
        Some(branch) => format!("{name} #{number} · {branch}"),
        None => format!("{name} #{number}"),
    };
    let mut lines = row().gap(6.0).center_y();
    if let (Some(add), Some(del)) = (pr["additions"].as_u64(), pr["deletions"].as_u64()) {
        lines = lines
            .child(
                text(format!("+{add}"))
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.success.fg),
            )
            .child(
                text(format!("−{del}"))
                    .font(font(k, 12.0, 500.0))
                    .color(crate::theme::danger(k)),
            );
    }
    let when = pr["updated_at"]
        .as_str()
        .and_then(super::changes::format_relative_time)
        .unwrap_or_default();
    Some(
        col()
            .key(format!("bot-pull-{repo}-{number}"))
            .role("button")
            .label(format!("{repo} #{number} {title}"))
            .focusable(true)
            .focus_halo(k, crate::theme::radius::MD)
            .hover(crate::theme::hover_fill(k))
            .cursor(rune::Cursor::Pointer)
            .w_full()
            .gap(2.0)
            .px(8.0)
            .py(6.0)
            .radius(crate::theme::radius::MD)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(title)
                            .font(font(k, 13.0, 600.0))
                            .color(k.c.text_base)
                            .max_lines(1)
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(text(tr(label)).font(font(k, 12.0, 500.0)).color(tone)),
            )
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(place)
                            .font(font(k, 12.0, 400.0))
                            .color(k.c.text_muted)
                            .max_lines(1)
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(lines)
                    .child(text(when).font(font(k, 12.0, 400.0)).color(k.c.text_weak)),
            )
            .on_press(move |s: &mut State| {
                dismiss(s);
                s.dispatch(Action::OpenUrl(url.clone()));
            }),
    )
}

pub(super) fn peek(s: &State, k: &Kit) -> Option<El> {
    if !s.developer || s.panel.is_some() {
        return None;
    }
    let bot = s.pulls.hover.as_deref()?;
    let bot_id = bot.to_owned();
    let name = s
        .bots
        .iter()
        .find(|b| b["id"] == bot)
        .and_then(|b| b["name"].as_str())
        .unwrap_or("Bot");
    let note = |line: &str| {
        text(tr(line))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .px(8.0)
            .py(4.0)
    };
    let reply = s.pulls.read.get(bot).map(|(_, reply)| reply);
    let pull_count = reply
        .and_then(|res| res.as_ref().ok())
        .and_then(|value| value["pulls"].as_array())
        .map(|pulls| {
            pulls
                .iter()
                .filter(|pr| pr["repo"].as_str().is_some() && pr["number"].as_u64().is_some())
                .count()
        });
    let pr_tag = match pull_count {
        Some(n) if n > 0 => format!("PR · {n}"),
        _ => "PR".to_owned(),
    };
    let jump_bot = bot_id.clone();
    let header = row()
        .key(format!("bot-pulls-header-{bot}"))
        .role("button")
        .label(format!("{name} {pr_tag}"))
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(
            text(name)
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_weak)
                .max_lines(1)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
        .child(
            text(pr_tag)
                .font(crate::theme::tnum(font(k, 12.0, 500.0)))
                .color(k.c.text_muted)
                .max_lines(1),
        )
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            dismiss(s);
            super::sidebar::reveal_chat(s);
            s.select_bot(jump_bot.clone());
            super::conversation::type_next(s, tx);
        });
    // Keep the avatar reachable and let Rune fit the preview alongside it,
    // including in a narrow desktop window at the user's chosen zoom.
    let mut card = col()
        .w(320.0)
        .min_w(0.0)
        .min_h(0.0)
        .shrink()
        .padding(6.0)
        .gap(2.0)
        .child(header);
    card = match reply {
        None => card.child(super::loading(k)),
        Some(Err(error)) => card.child(super::notice::danger(k, error.to_string())),
        Some(Ok(value)) => {
            let rows: Vec<El> = value["pulls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|pr| pull(pr, k))
                .collect();
            if rows.is_empty() {
                card.child(super::empty_note(k, "还没有 PR"))
            } else {
                let list = col()
                    .w_full()
                    .min_w(0.0)
                    .max_h(360.0)
                    .min_h(0.0)
                    .shrink()
                    .gap(2.0)
                    .scroll(rune::ScrollSpec {
                        stick_bottom: false,
                    })
                    .children(rows);
                let card = card.child(super::parts::dialog_scroll(k, list));
                match value["github"].as_str() {
                    Some("ok") => card,
                    Some("pending") => card.child(note("加载中")),
                    _ => card.child(note("无法获取 GitHub 实时状态")),
                }
            }
        }
    };
    let hover_bot = bot_id.clone();
    // Wrap the card in a small left bridge anchored flush against the avatar so moving the
    // pointer from the avatar onto the card never crosses an unhovered gap.
    let surface = crate::theme::surface(card, s, k, 9).role("dialog");
    Some(
        row()
            .key("bot-pulls-peek")
            .pl(6.0)
            .child(surface)
            .on_hover_change(move |s: &mut State, inside, tx| {
                hover_card(s, &hover_bot, inside);
                tx.wake_after(Duration::ZERO);
            })
            .anchored_fit(
                format!("bot-avatar-{bot_id}"),
                Side::Right,
                Align::Start,
                0.0,
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_urgent_state_names_the_pull() {
        let k = crate::theme::kit(false);
        let label = |pr: Value| status(&pr, &k).0;
        assert_eq!(label(serde_json::json!({"state": "merged"})), "已合并");
        assert_eq!(
            label(serde_json::json!({"state": "open", "checks": "failed", "conflict": true})),
            "检查失败"
        );
        assert_eq!(
            label(serde_json::json!({"state": "open", "conflict": true})),
            "有合并冲突"
        );
        assert_eq!(
            label(serde_json::json!({"state": "draft", "checks": "running"})),
            "草稿"
        );
        assert_eq!(
            label(serde_json::json!({"state": "open", "checks": "passed"})),
            "检查通过"
        );
        assert_eq!(label(serde_json::json!({"number": 3})), "");
        assert!(!valid("../x") && valid("5bf06aaf-b220"));
    }

    #[test]
    fn hover_card_persists_when_moving_from_avatar_and_clicks_open_url() {
        let mut s = State {
            developer: true,
            ready: true,
            backend_session: Some(1),
            bots: vec![serde_json::json!({"id": "b1", "name": "DevBot"})],
            ..State::default()
        };
        preload(
            &mut s,
            "b1",
            serde_json::json!({
                "github": "ok",
                "pulls": [{
                    "repo": "acme/repo",
                    "number": 12,
                    "title": "Add hover click",
                    "url": "https://github.com/acme/repo/pull/12",
                    "state": "open",
                    "checks": "passed"
                }]
            }),
        );

        // Hovering avatar opens card; moving into card keeps it open even after avatar leave.
        hover(&mut s, "b1", true);
        assert_eq!(s.pulls.hover.as_deref(), Some("b1"));
        hover_card(&mut s, "b1", true);
        hover(&mut s, "b1", false);
        assert_eq!(s.pulls.hover.as_deref(), Some("b1"));

        // Clicking a PR row inside peek dispatches Action::OpenUrl and dismisses the card.
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                let k = crate::theme::kit(false);
                let mut root = rune::el()
                    .size(800.0, 600.0)
                    .child(rune::el().key("bot-avatar-b1").size(28.0, 28.0));
                if let Some(card) = peek(s, &k) {
                    root = root.child(card);
                }
                root
            },
            (800.0, 600.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("bot-pull-acme/repo-12").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.pulls.hover.is_none());
        assert!(rt.state.actions.iter().any(|a| match a {
            Action::Scoped { action, .. } => matches!(
                action.as_ref(),
                Action::OpenUrl(url) if url == "https://github.com/acme/repo/pull/12"
            ),
            Action::OpenUrl(url) => url == "https://github.com/acme/repo/pull/12",
            _ => false,
        }));

        // Leaving both avatar and card closes peek.
        rt.update(|s, _| {
            hover(s, "b1", true);
            hover_card(s, "b1", true);
            hover(s, "b1", false);
            hover_card(s, "b1", false);
        });
        assert!(rt.state.pulls.hover.is_none());

        // Opening a panel or turning off developer mode clears hover/card_hovered so peek never sticks.
        rt.update(|s, _| {
            hover(s, "b1", true);
            hover_card(s, "b1", true);
            s.panel = Some("settings".into());
            assert!(poll(s));
        });
        assert!(rt.state.pulls.hover.is_none());
        assert!(!rt.state.pulls.avatar_hovered);
        assert!(!rt.state.pulls.card_hovered);

        rt.update(|s, _| {
            s.panel = None;
            hover(s, "b1", true);
            hover_card(s, "b1", true);
            s.developer = false;
            assert!(poll(s));
        });
        assert!(rt.state.pulls.hover.is_none());
        assert!(!rt.state.pulls.avatar_hovered);
        assert!(!rt.state.pulls.card_hovered);
    }

    #[test]
    fn pulls_cache_caps_at_max_bots_and_evicts_oldest() {
        let mut pulls = Pulls::default();
        let base = Instant::now();
        for i in 0..(MAX_PULLS_CACHE + 5) {
            let at = base + Duration::from_millis(i as u64);
            pulls.insert_read(format!("bot-{i}"), at, Ok(serde_json::json!({"pulls": []})));
        }
        assert_eq!(pulls.read.len(), MAX_PULLS_CACHE);
        assert!(!pulls.read.contains_key("bot-0"));
        assert!(!pulls.read.contains_key("bot-4"));
        assert!(pulls.read.contains_key("bot-5"));
        assert!(
            pulls
                .read
                .contains_key(&format!("bot-{}", MAX_PULLS_CACHE + 4))
        );
    }
}
