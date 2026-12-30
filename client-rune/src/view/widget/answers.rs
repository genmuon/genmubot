//! Local changes to a reply are scoped like drafts. They never go to the Bot, the connector
//! or a widget's program. A device keeps the most recently edited cards, not a chat archive.
use super::*;
use crate::composition::protected_chat_text;
use crate::theme::{self as T, radius as R};
use crate::view::{connector_widget as cw, icon_key, panels};

const PIN_BYTES: usize = 384 * 1024;
const RECENT: usize = 128;
const EDIT_BYTES: usize = 128 * 1024;

#[derive(Default)]
pub(crate) struct Replies {
    fields: VecDeque<(String, Value)>,
    pub(in crate::view) pins: Vec<Value>,
    pub(crate) recent_read: Option<(u64, u64, bool)>,
    pub(crate) bookmarks_read: Option<(u64, Option<u32>)>,
    pub(crate) dev_context_read: Option<(u64, Option<u32>)>,
    pub(in crate::view) preview: Option<std::sync::Arc<Value>>,
    /// Why the last button pressed in a pinned card could not open: the card and the reason.
    pub(in crate::view) failed: Option<(String, String)>,
    pub(crate) revision: u64,
}

impl Replies {
    pub(crate) fn read_again(&mut self) {
        (self.recent_read, self.bookmarks_read, self.dev_context_read) = (None, None, None);
    }

    pub(super) fn values(&self, id: &str) -> Option<&Value> {
        self.fields
            .iter()
            .rev()
            .find(|(k, _)| k == id)
            .map(|(_, v)| v)
    }

    pub(super) fn set(&mut self, id: &str, field: &str, value: Value) {
        if !valid_value(&value) || self.values(id).is_some_and(|v| v[field] == value) {
            return;
        }
        let mut entry = self
            .fields
            .iter()
            .position(|(k, _)| k == id)
            .and_then(|i| self.fields.remove(i))
            .unwrap_or_else(|| (id.to_owned(), json!({})));
        entry.1[field] = value;
        self.fields.push_back(entry);
        if self.fields.len() > RECENT {
            self.fields.pop_front();
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn saved(&self) -> Value {
        let (mut left, mut edits) = (EDIT_BYTES, Vec::new());
        for pair in self.fields.iter().rev() {
            if let Ok(b) = serde_json::to_vec(pair)
                && b.len() <= left
            {
                left -= b.len();
                edits.push(pair);
            }
        }
        edits.reverse();
        json!({"edits": edits, "pins": self.pins})
    }

    pub(crate) fn restore(saved: &Value) -> Self {
        let mut cards = Self::default();
        let valid_id = |v: &Value| {
            v.as_str()
                .filter(|s| s.starts_with("reply-") && s.len() <= 80)
                .map(str::to_owned)
        };
        for entry in saved.list("edits").iter().take(RECENT) {
            let (Some(id), Some(map)) = (valid_id(&entry[0]), entry[1].as_object()) else {
                continue;
            };
            for (k, v) in map.iter().take(reply::MAX_FIELDS) {
                if reply::field_key(&Value::String(k.clone())) {
                    cards.set(&id, k, v.clone());
                }
            }
        }
        let mut remaining = PIN_BYTES;
        for pin in saved.list("pins").iter().take(64) {
            if pin["kind"] == "reply"
                && pin["bot_id"].is_string()
                && pin["chat_id"].is_string()
                && let Some(id) = valid_id(&pin["id"])
                && pin["source"]
                    .as_str()
                    .is_some_and(|s| s.len() <= reply::MAX_BYTES && !protected_chat_text(s))
                && cards.pin(&id).is_none()
                && let Some(left) = remaining.checked_sub(pin_bytes(pin))
            {
                remaining = left;
                cards.pins.push(pin.clone());
            }
        }
        cards
    }

    pub(in crate::view) fn pin(&self, id: &str) -> Option<&Value> {
        self.pins
            .iter()
            .chain(self.preview.as_deref())
            .find(|p| p["id"] == id)
    }

    /// The IDs of the pins this device just lost access to.
    pub(in crate::view) fn retain_access(&mut self, bots: &[Value]) -> Vec<String> {
        let mut lost = Vec::new();
        self.pins.retain(|pin| {
            let ok = can_access(bots, pin);
            if !ok {
                lost.extend(pin["id"].as_str().map(str::to_owned));
            }
            ok
        });
        if !lost.is_empty() {
            self.revision = self.revision.wrapping_add(1);
        }
        lost
    }
}

// In group conversations only an actual member may claim authorship.
pub(super) fn author<'a>(bots: &'a [Value], chat: &str, speaker: Option<&str>) -> Option<&'a str> {
    let bot = bots.iter().find(|b| b["id"] == chat)?;
    if let Some(members) = bot["members"].as_array() {
        let speaker = speaker.filter(|sp| members.iter().any(|id| id == sp))?;
        return bots.iter().find(|b| b["id"] == speaker)?["id"].as_str();
    }
    (speaker.is_none_or(|id| id == chat) && bot["provider"] != "room")
        .then(|| bot["id"].as_str())
        .flatten()
}

fn can_access(bots: &[Value], pin: &Value) -> bool {
    matches!((pin["chat_id"].as_str(), pin["bot_id"].as_str()), (Some(c), Some(o)) if author(bots, c, Some(o)) == Some(o))
}

fn valid_value(value: &Value) -> bool {
    value.is_number()
        || value.is_boolean()
        || value
            .as_str()
            .is_some_and(|v| v.len() <= reply::INPUT_BYTES && !protected_chat_text(v))
}

pub(super) fn reset_icon(s: &State, k: &Kit, id: &str) -> El {
    let (session, id) = (s.backend_session, id.to_owned());
    crate::view::icon_button_off(
        format!("answer-reset-{id}"),
        tr("恢复默认"),
        &icons::RESET,
        28.0,
        k,
        s.replies.values(&id).is_none(),
        move |s| {
            if s.backend_session == session {
                reset(s, &id);
            }
        },
    )
}

pub(super) fn reset(s: &mut State, id: &str) {
    s.replies.fields.retain(|(k, _)| k != id);
    let prefix = format!("{id}\n");
    s.edits.retain(|k, _| !k.starts_with(&prefix));
    s.replies.revision = s.replies.revision.wrapping_add(1);
}

fn pin_bytes(pin: &Value) -> usize {
    serde_json::to_vec(pin).map_or(PIN_BYTES + 1, |b| b.len())
}

// Resolve the original Bot again at click time, including for a detached pane over another chat.
fn open_object(s: &mut State, owner: &str, p: &Value, body: &str) -> Result<(), String> {
    let closed = || tr("这一项现在打不开。");
    let denied = || tr("这个 Bot 还没有获得访问权限。");
    let bot = s
        .bots
        .iter()
        .find(|b| b["id"] == owner && s.ready)
        .ok_or_else(closed)?;
    match p["action"].as_str() {
        Some("github") => {
            let repo = p["repo"]
                .as_str()
                .filter(|r| crate::view::repositories::valid_repo(r))
                .ok_or_else(closed)?;
            let number = p["number"].as_u64().filter(|n| *n > 0).ok_or_else(closed)?;
            let has_conn = bot["connectors"]
                .as_array()
                .is_none_or(|a| a.iter().any(|id| id == "github"));
            let has_repo = bot["github_repos"].as_array().is_none_or(|r| {
                r.iter()
                    .any(|i| i.as_str().is_some_and(|n| n.eq_ignore_ascii_case(repo)))
            });
            if !has_conn || !has_repo {
                return Err(denied());
            }
            let kind = if bot["team"].is_object() {
                "team-github"
            } else {
                "github"
            };
            cw::open_reply_pull(s, kind, repo, number)
                .then_some(())
                .ok_or_else(closed)
        }
        Some("mail" | "reply") => {
            let (Some(acct), Some(addr), Some(folder), Some(uid)) = (
                p["mailbox"].as_str(),
                p["address"].as_str().filter(|a| !a.is_empty()),
                p["folder"].as_str(),
                p["id"].as_str(),
            ) else {
                return Err(closed());
            };
            if s.mail.session.is_none()
                || s.mail.session != s.backend_session
                || !island(s, acct).is_some_and(|v| v["kind"] == "mail")
            {
                return Err(closed());
            }
            let Some(b) = s
                .mail
                .boxes
                .get(acct)
                .filter(|b| b.relogin || (b.status.is_some() && !b.needs_refresh))
            else {
                if s.mail.ui_for(acct).is_some_and(|ui| ui.error.is_some()) {
                    return Err(closed());
                }
                if !s.mail.busy_for(acct) {
                    s.mail.ui_mut(acct).settings_page = false;
                    s.mail.open_for(acct);
                }
                return Err(tr("邮箱正在连接，请稍后再点一次。"));
            };
            let status = b.status.as_ref();
            if b.relogin || status.and_then(|s| s.address.as_deref()) != Some(addr) {
                return Err(tr("邮箱需要重新登录，或已换成别的账号。"));
            }
            if !status.is_some_and(|st| st.allows_bot(owner)) {
                return Err(denied());
            }
            let (switch, dest) = (
                b.folder != folder,
                b.folders.iter().find(|f| f.name == folder),
            );
            if (switch && dest.is_none())
                || crate::mail_operations::encode_id(uid).is_err()
                || (!b.pop() && uid.parse::<u32>().is_err())
            {
                return Err(closed());
            }
            let (loaded, reply) = (
                !switch && b.letter.as_ref().is_some_and(|l| l.id == uid),
                p["action"] == "reply",
            );
            if reply && s.mail.drafts.contains_key(acct) {
                return Err(tr("请先处理邮箱里未完成的草稿。"));
            }
            if reply
                && (dest.and_then(|f| f.role.as_deref()) == Some("drafts")
                    || protected_chat_text(body))
            {
                return Err(closed());
            }
            s.mail.activate(Some(acct.to_owned()));
            if switch {
                s.mail.folder(folder.to_owned());
            }
            if !loaded {
                let read = crate::mail_operations::CardRead {
                    owner: owner.to_owned(),
                    proposal: reply.then(|| body.to_owned()),
                };
                s.mail.read_letter(uid.to_owned(), Some(read));
            } else if reply && !s.mail.propose_reply(body) {
                return Err(closed());
            }
            crate::view::mail::open_card(s);
            Ok(())
        }
        _ => Err(closed()),
    }
}

/// Pull requests belong to developer mode or a team's shared read-only feed.
pub(super) fn drawn(s: &State, p: &Value) -> bool {
    p["action"] != "github" || s.developer || s.islands.iter().any(cw::read_only)
}

fn missing_widget(s: &State, p: &Value, owner: &str) -> bool {
    p["action"] == "widget" && !p["widget"].as_str().is_some_and(|t| linked(s, t, owner))
}

/// Precomputed per-card button facts so every button avoids full-tree scans on every frame.
#[derive(Clone, Copy, Default)]
pub(super) struct CardFacts {
    pub has_primary: bool,
    pub has_input: bool,
}

pub(super) fn card_facts(s: &State, root: &Value, owner: &str) -> CardFacts {
    fn walk(s: &State, n: &Value, owner: &str, out: &mut CardFacts) {
        if out.has_primary && out.has_input {
            return;
        }
        match n["t"].as_str() {
            Some("input") => out.has_input = true,
            Some("button")
                if !out.has_primary
                    && n["p"]["secondary"] != true
                    && matches!(
                        n["p"]["action"].as_str(),
                        Some("github" | "mail" | "reply" | "widget")
                    )
                    && drawn(s, &n["p"])
                    && !missing_widget(s, &n["p"], owner) =>
            {
                out.has_primary = true;
            }
            _ => {}
        }
        n.list("c").iter().for_each(|c| walk(s, c, owner, out));
    }
    let mut facts = CardFacts::default();
    walk(s, root, owner, &mut facts);
    facts
}

/// A card whose values can be changed always has a way back to the Bot's own figures.
pub(super) fn offer_reset(root: &mut Value) {
    if root["p"]["partial"] == true || !matches!(root["t"].as_str(), Some("card" | "stack")) {
        return;
    }
    fn scan(n: &Value, field: &mut bool, reset: &mut bool) {
        match n["t"].as_str() {
            Some("slider" | "input" | "select" | "check" | "toggle" | "filter") => *field = true,
            Some("button") if n["p"]["action"] == "reset" => *reset = true,
            _ => {}
        }
        for c in n.list("c") {
            if !(*field && *reset) {
                scan(c, field, reset);
            }
        }
    }
    let (mut has_field, mut has_reset) = (false, false);
    scan(root, &mut has_field, &mut has_reset);
    if has_field
        && !has_reset
        && let Some(parts) = root["c"].as_array_mut()
    {
        parts.push(json!({"t": "button", "p": {"action": "reset", "secondary": true}}));
    }
}

fn draft_text<'a>(node: &'a Value, key: &str) -> Option<&'a str> {
    if node["t"] == "input" && node["p"]["key"] == key {
        return node["p"]["value"].as_str();
    }
    node.list("c").iter().find_map(|c| draft_text(c, key))
}

pub(super) fn button(
    s: &State,
    k: &Kit,
    (id, pane): (&str, bool),
    root: &Arc<Value>,
    owner: &str,
    p: &Value,
    facts: CardFacts,
) -> El {
    use crate::theme::Button;
    use rune_kit::ButtonVariant as V;
    let (id, session, gone) = (
        id.to_owned(),
        s.backend_session,
        missing_widget(s, p, owner),
    );
    let b = match p["action"].as_str() {
        Some("reset") => {
            let disabled = s.replies.values(&id).is_none();
            return crate::view::icon_key::icon_key(
                "widget-reset",
                tr("恢复默认"),
                &crate::view::icons::RESET,
                crate::view::panels::KEY,
                k,
                crate::view::icon_key::Look::default().disabled(disabled),
                move |s| {
                    if s.backend_session == session {
                        reset(s, &id);
                    }
                },
            );
        }
        Some("copy") => {
            let done = s.copied(&id);
            let label = tr(if done { "已复制" } else { "复制" });
            let glyph = if done {
                &crate::view::icons::CHECK
            } else {
                &crate::view::icons::COPY
            };
            let content = root.clone();
            let look = if done {
                crate::view::icon_key::Look::accent()
            } else {
                crate::view::icon_key::Look::default()
            };
            return crate::view::icon_key::icon_key_tx(
                "widget-copy",
                label,
                glyph,
                crate::view::panels::KEY,
                k,
                look,
                move |s, tx| {
                    if s.backend_session == session {
                        tx.copy(reply::markdown(&content));
                        s.mark_copied(&id);
                    }
                },
            );
        }
        Some(action @ ("github" | "mail" | "reply" | "widget")) => {
            if !drawn(s, p) {
                return el();
            }
            let label = match action {
                "github" => tr("查看 PR"),
                "mail" => tr("查看邮件"),
                "reply" => tr("拟回复"),
                _ => tr("打开挂件"),
            };
            let (owner, view, fixed) =
                (owner.to_owned(), s.chat_view, s.replies.pin(&id).is_some());
            let body = p["field"]
                .as_str()
                .and_then(|key| draft_text(root, key))
                .unwrap_or_default()
                .to_owned();
            let props = p.clone();
            Button::new(label)
                .disabled(!s.ready || owner.is_empty() || gone)
                .on_press_tx(move |s, tx| {
                    if s.backend_session != session || !s.ready {
                        return;
                    }
                    s.replies.failed = None;
                    let valid = if fixed {
                        s.replies
                            .pin(&id)
                            .is_some_and(|v| v["bot_id"] == owner && can_access(&s.bots, v))
                    } else {
                        s.chat_view == view
                            && s.selected
                                .as_deref()
                                .and_then(|chat| author(&s.bots, chat, Some(&owner)))
                                == Some(owner.as_str())
                    };
                    if !valid {
                        return;
                    }
                    let opened = if props["action"] == "widget" {
                        props["widget"]
                            .as_str()
                            .filter(|t| linked(s, t, &owner))
                            .map(|t| island_dock::show_related(s, t, tx))
                            .ok_or_else(|| tr("这一项现在打不开。"))
                    } else {
                        open_object(s, &owner, &props, &body)
                    };
                    match opened {
                        Ok(()) => {}
                        Err(why) if pane => s.replies.failed = Some((id.clone(), why)),
                        Err(why) => s.error = Some(why),
                    }
                })
        }
        _ => return el(),
    };
    b.variant(if gone || (p["secondary"] == true && facts.has_primary) {
        V::Neutral
    } else {
        V::Submit
    })
    .control_size(rune_kit::ControlSize::Small)
    .build_wrapped(k)
}

fn live_id<'a>(s: &State, root: &'a Value, owner: &str) -> Option<&'a str> {
    root["p"]["live"].as_str().filter(|id| linked(s, id, owner))
}

fn linked(s: &State, id: &str, owner: &str) -> bool {
    !owner.is_empty() && island(s, id).is_some_and(|v| is_widget(v) && v["bot_id"] == owner)
}

pub(super) fn handle(s: &State, k: &Kit, id: &str, source: &str, root: &Value, owner: &str) -> El {
    pin_handle(s, k, id, source, root, owner, None)
}

pub(super) fn folds(node: &Value) -> bool {
    let p = &node["p"];
    p["fold"].as_nonempty_str().is_some()
        || p["fold"] == true
        || (p["fold"] != false && p["folded"].is_boolean())
}

pub(super) fn titled(root: &Value) -> Option<&str> {
    (root["t"] == "card")
        .then(|| root["p"]["title"].as_nonempty_str())
        .flatten()
}

pub(super) fn title_chip(k: &Kit, title: &str, glyph: &'static rune::Icon, on: bool) -> El {
    let ink = k.c.text_accent;
    row()
        .min_w(0.0)
        .shrink()
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .gap(6.0)
        .center_y()
        .radius(R::MD)
        .fill(if on {
            T::chosen_fill(k)
        } else {
            ink.alpha(0.1)
        })
        .child(rune::icon(glyph, 14.0).color(ink))
        .child(
            text(title.to_owned())
                .font(font(k, 13.0, 500.0))
                .color(ink)
                .min_w(0.0)
                .shrink()
                .wrap_anywhere(),
        )
}

fn pin_handle(
    s: &State,
    k: &Kit,
    id: &str,
    source: &str,
    root: &Value,
    owner: &str,
    recent: Option<(i64, usize)>,
) -> El {
    let live = live_id(s, root, owner);
    let target = live.unwrap_or(id);
    let existing = s.replies.pins.iter().find(|p| p["id"] == id);
    let pinned = existing.is_some();
    let new = (live.is_none() && !pinned).then(|| {
        let name = reply::card_name(root);
        let title = if name.is_empty() { tr("挂件") } else { name };
        Arc::new(json!({"kind":"reply","id":id,"name":title,"source":source,"bot_id":owner,"chat_id":s.selected}))
    });
    let (session, view, open, pin) = (
        s.backend_session,
        s.chat_view,
        target.to_owned(),
        new.clone(),
    );
    let (label, glyph) = if live.is_some() {
        (tr("打开实时挂件"), &icons::REFRESH)
    } else if pinned {
        (tr("打开挂件"), &icons::PIN)
    } else {
        (tr("固定到侧边栏"), &icons::PIN)
    };
    let name = titled(root)
        .or_else(|| new.as_deref().or(existing)?.str_nonempty("name"))
        .map_or_else(|| label.clone(), |title| format!("{title}, {label}"));
    let key = recent.map_or_else(
        || format!("answer-pin-{id}"),
        |(e, o)| format!("chat-side-pin-{e}-{o}"),
    );
    let press = move |s: &mut State, tx: &mut rune::Tx| {
        if session != s.backend_session
            || view != s.chat_view
            || !s.ready
            || island_dock::ends_answer_drag(s, &open, tx)
        {
            return;
        }
        if pin.as_deref().is_none_or(|p| pin_card(s, p)) {
            if recent.is_some() {
                if s.panel.as_deref() == Some(crate::view::conversation::THREAD_MENU) {
                    panels::close(s);
                }
                crate::view::chat_side::close_overlay(s);
            }
            island_dock::show_related(s, &open, tx);
        }
    };
    let button = match titled(root).filter(|_| recent.is_none()) {
        Some(title) => {
            let chip = title_chip(k, title, glyph, pinned)
                .key(key)
                .role("button")
                .focusable(true)
                .focus_halo(k, R::MD)
                .hover(T::hover_fill(k))
                .help(label.clone())
                .on_press(press);
            icon_key::say_name(
                icon_key::keeps_typing(chip, crate::view::quota::PHONE),
                label,
            )
        }
        None => icon_key::icon_key_corner_tx(
            key,
            label,
            glyph,
            if recent.is_some() { 24.0 } else { 28.0 },
            if recent.is_some() {
                crate::theme::radius::XS
            } else {
                crate::theme::radius::MD
            },
            k,
            if pinned {
                icon_key::Look::accent()
            } else {
                Default::default()
            },
            press,
        ),
    };
    island_dock::answer_handle(s, button.label(name), target, new)
}

pub(in crate::view) fn recent_pin_key(
    s: &State,
    k: &Kit,
    entry_id: i64,
    ordinal: usize,
) -> Option<El> {
    if !s.ready || s.busy {
        return None;
    }
    let chat = s.selected.as_deref()?;
    let idx = s
        .messages
        .iter()
        .rposition(|m| crate::presentation::has_entry(m, entry_id))?;
    let (part, msg_key) = crate::view::timeline::card_part_and_key(s, idx, entry_id)?;
    if part["streaming"] == true {
        return None;
    }
    let source = crate::view::markdown::reply_card_source(part["text"].as_str()?, ordinal)?;
    let root = parsed(&source, false)?;
    let speaker = part["speaker_id"]
        .as_str()
        .or_else(|| s.messages[idx]["speaker_id"].as_str());
    let owner = author(&s.bots, chat, speaker)?;
    let id = genmubot_client_core::preferences::reply_card_id(&s.draft_key(), &msg_key, ordinal);
    Some(pin_handle(
        s,
        k,
        &id,
        &source,
        &root,
        owner,
        Some((entry_id, ordinal)),
    ))
}

pub(in crate::view) fn pin_card(s: &mut State, pin: &Value) -> bool {
    let Some(id) = pin["id"].as_str() else {
        return false;
    };
    if s.selected.as_deref() != pin["chat_id"].as_str() || !s.ready || !can_access(&s.bots, pin) {
        return false;
    }
    if s.replies.pins.iter().any(|item| item["id"] == id) {
        return true;
    }
    if pin["source"].as_str().is_none_or(protected_chat_text) {
        s.error = Some(crate::composition::protected_chat_notice());
        return false;
    }
    if s.replies.pins.len() >= 64
        || s.replies.pins.iter().map(pin_bytes).sum::<usize>() + pin_bytes(pin) > PIN_BYTES
    {
        s.error = Some(tr("已固定的回复过多，请先移除不需要的挂件。"));
        return false;
    }
    s.replies.pins.push(pin.clone());
    s.replies.revision = s.replies.revision.wrapping_add(1);
    true
}

pub(in crate::view) fn pane(s: &State, k: &Kit, id: &str, room: f32) -> El {
    let pin = s.replies.pin(id);
    let Some(node) = pin
        .and_then(|p| p["source"].as_str())
        .and_then(|src| parsed_for(s, src, false, id))
    else {
        return text(tr("卡片没能显示"))
            .font(font(k, 13.0, 400.0))
            .color(k.c.text_muted);
    };
    let owner = pin
        .filter(|p| can_access(&s.bots, p))
        .and_then(|p| p["bot_id"].as_str())
        .unwrap_or_default();
    let card = nodes::answer(
        s,
        k,
        (&node, owner),
        id,
        &format!("pane-{id}"),
        room.max(120.0),
        None,
    );
    let failed = s
        .replies
        .failed
        .as_ref()
        .filter(|(c, _)| c == id)
        .map(|(_, why)| {
            T::card(k).key("pane-status").px(10.0).py(8.0).child(
                text(why.clone())
                    .font(font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
            )
        });
    let view = crate::view::parts::scrollbar(
        k,
        col()
            .key(format!("pane-scroll-{id}"))
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .ml(-12.0)
            .pl(12.0)
            .mt(-T::RING)
            .pt(T::RING)
            .mr(-crate::view::parts::SCROLL_ROOM)
            .child(card),
    );
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(view)
        .children(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opens(s: &mut State, owner: &str, p: &Value, body: &str) -> bool {
        open_object(s, owner, p, body).is_ok()
    }

    #[test]
    fn reply_card_restore_bounds_local_fields_and_rechecks_access() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        let pin = json!({"kind":"reply","id":"reply-test","source":"[\"Test\"]","chat_id":"fixture-main","bot_id":"fixture-main"});
        let mut cards = Replies::restore(
            &json!({"pins":[pin,pin],"edits":[["reply-test",{"memo":"safe","bad\nkey":"rejected","oversized":"a".repeat(reply::INPUT_BYTES+1)}]]}),
        );
        assert_eq!(cards.pins.len(), 1);
        assert_eq!(cards.values("reply-test"), Some(&json!({"memo":"safe"})));
        cards.retain_access(&s.bots);
        assert_eq!(cards.pins.len(), 1);
        cards.retain_access(&[]);
        assert!(cards.pins.is_empty());
        for i in 0..RECENT + 1 {
            cards.set(&format!("reply-{i}"), "text", json!("x".repeat(2048)));
        }
        assert_eq!(cards.fields.len(), RECENT);
        let saved = cards.saved();
        assert!(saved.list("edits").len() < RECENT);
        assert_eq!(
            Replies::restore(&saved).values(&format!("reply-{RECENT}")),
            Some(&json!({"text":"x".repeat(2048)}))
        );
    }

    #[test]
    fn reply_card_rooms_require_a_current_speaker_in_the_originating_room() {
        let mut bots = vec![
            json!({"id":"room","provider":"room","members":["member"]}),
            json!({"id":"member"}),
            json!({"id":"other"}),
        ];
        let pin = json!({"chat_id":"room","bot_id":"member"});
        assert!(can_access(&bots, &pin));
        assert!(author(&bots, "room", None).is_none());
        assert!(author(&bots, "room", Some("other")).is_none());
        bots[0]["members"] = json!([]);
        assert!(!can_access(&bots, &pin));
        assert!(author(&bots, "member", Some("other")).is_none());
    }

    #[test]
    fn reply_card_personal_pr_needs_a_connection_but_no_pinned_widget() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        s.developer = true;
        s.boot["connectors"] = json!([{"id":"github","status":"connected"}]);
        let target = json!({"action":"github","repo":"app/demo","number":6});
        assert!(opens(&mut s, "fixture-main", &target, ""));
        assert!(s.connector_widgets.pull.take().is_some());
        assert!(!s.islands.iter().any(|v| v["kind"] == "github"));
        s.boot["connectors"][0]["policy"] = json!("closed");
        assert!(!opens(&mut s, "fixture-main", &target, ""));
        s.boot["connectors"][0]["policy"] = Value::Null;
        s.developer = false;
        assert!(!opens(&mut s, "fixture-main", &target, ""));
    }

    #[test]
    fn reply_card_pr_uses_its_original_team_even_after_switching_bot() {
        let mut s = State::default();
        crate::fixtures::member_team_github(&mut s);
        s.bots[0]["team"] = json!({"owner":"fixture"});
        s.islands.push(json!({"id":"personal","kind":"github"}));
        s.selected = Some("fixture-work".into());
        let target = json!({"action":"github","repo":"team/wiki","number":21});
        assert!(!opens(
            &mut s,
            "fixture-main",
            &json!({"action":"github","repo":"team/hidden","number":21}),
            ""
        ));
        assert!(!opens(
            &mut s,
            "fixture-main",
            &json!({"action":"github","repo":"foo/bar/pull/2","number":21}),
            ""
        ));
        assert!(s.connector_widgets.pull.is_none());
        s.bots[0]["connectors"] = json!([]);
        assert!(!opens(&mut s, "fixture-main", &target, ""));
        s.bots[0]["connectors"] = json!(["github"]);
        s.bots[0]["github_repos"] = json!(["team/other"]);
        assert!(!opens(&mut s, "fixture-main", &target, ""));
        s.bots[0]["github_repos"] = json!(["Team/Wiki"]);
        assert!(opens(&mut s, "fixture-main", &target, ""));
        assert!(s.connector_widgets.pull.take().is_some());
        s.developer = true;
        s.islands.retain(|i| i["kind"] != "team-github");
        assert!(!opens(&mut s, "fixture-main", &target, ""));
        assert!(s.connector_widgets.pull.is_none());
    }

    #[test]
    fn reply_card_mail_reads_the_known_folder_even_if_the_list_is_on_another_page() {
        use crate::mail_operations::MailAction;
        let mut s = State::default();
        crate::fixtures::mail_letter(&mut s);
        s.backend_session = s.mail.session;
        let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
        b.status.as_mut().unwrap().bots = Some(vec!["fixture-main".into()]);
        let mut p = json!({"action":"mail","mailbox":"fixture-mail","address":"hello@example.com","folder":"Unknown","id":"321"});
        assert!(!opens(&mut s, "fixture-main", &p, ""));
        p["folder"] = json!("Archive");
        p.as_object_mut().unwrap().remove("address");
        assert!(!opens(&mut s, "fixture-main", &p, ""));
        p["address"] = json!("other@example.invalid");
        assert!(!opens(&mut s, "fixture-main", &p, ""));
        p["address"] = json!("hello@example.com");
        assert!(opens(&mut s, "fixture-main", &p, ""));
        assert!(matches!(s.mail.actions.back(),
            Some(MailAction::Letter { scope, id, card: Some(card), .. })
                if scope.folder == "Archive" && id == "321" && card.owner == "fixture-main"
        ));
        assert!(s.mail.boxes["fixture-mail"].letter.is_none());
        assert!(s.mail.drafts.is_empty());
    }

    #[test]
    fn reply_card_mail_keeps_scope_recipients_and_an_existing_draft() {
        let mut s = State::default();
        crate::fixtures::mail_letter(&mut s);
        s.backend_session = s.mail.session;
        let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
        let uid = b.letter.as_ref().unwrap().id.clone();
        let mut target = json!({"action":"reply","mailbox":"fixture-mail","address":"hello@example.com","folder":b.folder,"id":uid,"to":"ignored@example.net"});
        assert!(!opens(&mut s, "fixture-main", &target, "Body"));
        s.mail
            .boxes
            .get_mut("fixture-mail")
            .unwrap()
            .status
            .as_mut()
            .unwrap()
            .bots = Some(vec!["fixture-main".into()]);
        assert!(!opens(&mut s, "fixture-work", &target, "Body"));
        target["id"] = json!("another");
        assert!(!opens(&mut s, "fixture-main", &target, "Body"));
        target["id"] = json!(uid);
        assert!(opens(&mut s, "fixture-main", &target, "Review me"));
        assert!(!opens(&mut s, "fixture-main", &target, "Overwrite"));
        let d = s.mail.compose().unwrap();
        assert_eq!(d.text.text, "Review me");
        assert_ne!(d.to.text, "ignored@example.net");
        assert_eq!(d.reply_to.as_deref(), Some(uid.as_str()));
        s.backend_session = None;
        target["action"] = json!("mail");
        assert!(!opens(&mut s, "fixture-main", &target, ""));
    }

    #[test]
    fn reply_card_button_says_why_it_cannot_open_and_wakes_a_mailbox_that_is_not_loaded() {
        let mut s = State::default();
        crate::fixtures::mail_letter(&mut s);
        s.backend_session = s.mail.session;
        let p = json!({"action":"mail","mailbox":"fixture-mail","address":"hello@example.com","folder":"Archive","id":"321"});
        let why = open_object(&mut s, "fixture-main", &p, "").unwrap_err();
        assert_eq!(why, tr("这个 Bot 还没有获得访问权限。"));
        let b = s.mail.boxes.get_mut("fixture-mail").unwrap();
        b.status.as_mut().unwrap().bots = Some(vec!["fixture-main".into()]);
        let mut other = p.clone();
        other["address"] = json!("other@example.invalid");
        let why = open_object(&mut s, "fixture-main", &other, "").unwrap_err();
        assert_eq!(why, tr("邮箱需要重新登录，或已换成别的账号。"));
        s.mail.boxes.get_mut("fixture-mail").unwrap().needs_refresh = true;
        s.mail.activate(None);
        let (front, queued) = (s.mail.current.clone(), s.mail.actions.len());
        let why = open_object(&mut s, "fixture-main", &p, "").unwrap_err();
        assert_eq!(why, tr("邮箱正在连接，请稍后再点一次。"));
        assert!(s.mail.actions.len() > queued);
        assert_eq!(s.mail.current, front);
        assert!(s.mail.boxes["fixture-mail"].letter.is_some());
    }

    #[test]
    fn reply_card_with_values_to_change_gets_one_way_back() {
        let offered = |mut card: Value| {
            offer_reset(&mut card);
            card.list("c")
                .iter()
                .filter(|c| c["t"] == "button" && c["p"]["action"] == "reset")
                .count()
        };
        let slider = json!({"t":"slider","p":{"key":"n"}});
        let reset = json!({"t":"button","p":{"action":"reset"}});
        assert_eq!(offered(json!({"t":"card","c":[slider]})), 1);
        assert_eq!(
            offered(json!({"t":"stack","c":[{"t":"columns","c":[slider]}]})),
            1
        );
        assert_eq!(offered(json!({"t":"card","c":[slider, reset]})), 1);
        assert_eq!(offered(json!({"t":"card","c":["Words"]})), 0);
        assert_eq!(
            offered(json!({"t":"card","c":[{"t":"details","p":{"key":"d"}}]})),
            0
        );
        assert_eq!(
            offered(json!({"t":"card","p":{"partial":true},"c":[slider]})),
            0
        );
    }

    #[test]
    fn reply_card_without_a_title_is_named_by_its_first_words() {
        let name = |card: Value| reply::card_name(&reply::parse(&card.to_string()).unwrap());
        let ticked = json!([{"t":"check","p":{"key":"a","label":"Verified","value":true}}]);
        assert_eq!(name(ticked), "Verified");
        let patch = json!([{"t":"diff","p":{"patch":"+ new"}}, "After"]);
        assert_eq!(name(patch), "+ new");
        assert_eq!(
            name(json!([{"t":"pairs","p":{"items":[["CPU",16]]}}])),
            "CPU: 16"
        );
        let nested = json!([{"t":"card","p":{"title":"Weather"},"c":["Sunny"]}]);
        assert_eq!(name(nested), "Weather");
        assert_eq!(name(json!(["-5 degrees tonight"])), "-5 degrees tonight");
    }

    #[test]
    fn reply_card_pin_names_its_target() {
        fn scene(s: &State, _: &mut rune::Cx<State>) -> El {
            recent_pin_key(s, &crate::theme::kit(false), 20, 0).unwrap()
        }
        for card in [
            json!({"t":"card","p":{"title":"Budget"},"c":["Estimate"]}),
            json!(["Budget"]),
        ] {
            let mut s = State::default();
            crate::fixtures::recent_cards(&mut s);
            s.messages[1]["text"] = json!(format!("```genmubot-card\n{card}\n```"));
            let mut rt = rune::Runtime::new(s, scene, (320., 480.), rune::Env::new(false, 1.));
            rt.frame(0.);
            let pin = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("chat-side-pin-20-0"))
                .unwrap();
            assert_eq!(pin.role, "button");
            assert_eq!(pin.label, Some(format!("Budget, {}", tr("固定到侧边栏"))));
        }
    }

    #[test]
    fn reply_card_pin_lost_with_its_bot_reports_its_place() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        let pin = |id: &str, bot: &str| json!({"kind":"reply","id":id,"source":"[\"Test\"]","chat_id":bot,"bot_id":bot});
        let mut cards = Replies::restore(
            &json!({"pins":[pin("reply-kept","fixture-main"), pin("reply-lost","gone")]}),
        );
        assert_eq!(cards.retain_access(&s.bots), ["reply-lost"]);
        assert_eq!(cards.pins.len(), 1);
        assert!(cards.retain_access(&s.bots).is_empty());
    }

    #[test]
    fn reply_card_live_widget_reuses_the_granted_program_and_owner() {
        let mut s = State::default();
        crate::fixtures::chat(&mut s);
        let root = json!({"t":"card","p":{"live":"cost"},"c":["Original"]});
        s.islands
            .push(json!({"id":"cost","bot_id":"fixture-work","version":"v1"}));
        assert!(live_id(&s, &root, "fixture-main").is_none());
        assert!(!linked(&s, "cost", "fixture-main"));
        s.selected = Some("fixture-work".into());
        assert_eq!(live_id(&s, &root, "fixture-work"), Some("cost"));
        assert!(linked(&s, "cost", "fixture-work"));
        assert!(s.replies.pins.is_empty());
        s.islands.clear();
        assert!(!linked(&s, "cost", "fixture-work"));
    }
}
