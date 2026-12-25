//! The selection toolbar: selected words anywhere in the app get a row of things to do with
//! them, as Cherry Studio's selection assistant has it. Which buttons it has, actions and Bots,
//! is the owner's pick in Settings › General (`State::selection_bar`). What goes to a Bot goes
//! as a quote above its composer.
use crate::composition::{MessageReply, ReplyFrom};
use crate::model::{Action, State};
use crate::theme::{font, tr};
use genmubot_client_core::i18n::t;
use rune::{El, TextEdit, col, row, text};
use rune_kit::Kit;
use serde_json::Value;

/// The actions it may have, as Settings lists them: id, name. Ask Bot is `ask` for the Bot used
/// most, or `bot:<id>` for one picked; the bar has one of them at most.
pub(crate) const ACTIONS: [(&str, &str); 6] = [
    ("ask", "问 Bot"),
    ("translate", "翻译"),
    ("explain", "解释"),
    ("summarize", "总结"),
    ("search", "搜索"),
    ("copy", "复制"),
];

pub(crate) const MAX_SELECTION_BYTES: usize = 32_000;
const MAX_SEARCH_BYTES: usize = 2_000;

pub(crate) fn clip(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

pub(crate) fn defaults() -> Vec<String> {
    ["ask", "translate", "explain", "copy"]
        .map(str::to_owned)
        .to_vec()
}

pub(crate) fn asks(id: &str) -> bool {
    id == "ask" || id.starts_with("bot:")
}

pub(crate) fn one_ask(picks: Vec<String>) -> Vec<String> {
    let mut seen = false;
    picks
        .into_iter()
        .filter(|id| !asks(id) || !std::mem::replace(&mut seen, true))
        .collect()
}

/// Where the bar opens in other apps (desktop only, this computer's own): every app but those
/// left out, or only while ⌥ (Alt) is held as the words are let go of, in any app.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Rules {
    pub(crate) hold: bool,
    /// The apps left out: their id (a Mac's bundle id, a Windows program's file name in lower
    /// case; one ending in `.` covers those it starts) and the name they show.
    pub(crate) skipped: Vec<(String, String)>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            hold: false,
            skipped: SKIPPED
                .iter()
                .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
                .collect(),
        }
    }
}

impl Rules {
    /// The leave-out button: `app` (id, name) joins the list once.
    pub(crate) fn leave_out(&mut self, app: (String, String)) {
        if !app.0.is_empty() && !self.skipped.iter().any(|(id, _)| *id == app.0) {
            self.skipped.push(app);
        }
    }

    /// Whether words let go of in app `id` get the bar, with ⌥ held or not.
    pub(crate) fn allow(&self, id: &str, held: bool) -> bool {
        if self.hold {
            return held;
        }
        !self.skipped.iter().any(|(skip, _)| {
            id.eq_ignore_ascii_case(skip)
                || (skip.ends_with('.')
                    && id
                        .to_ascii_lowercase()
                        .starts_with(&skip.to_ascii_lowercase()))
        })
    }
}

/// Where selecting is work, not a question: terminals and code editors; password managers; and
/// another computer's screen.
#[cfg(not(target_os = "windows"))]
const SKIPPED: &[(&str, &str)] = &[
    ("com.apple.Terminal", "Terminal"),
    ("com.googlecode.iterm2", "iTerm"),
    ("dev.warp.Warp-Stable", "Warp"),
    ("com.mitchellh.ghostty", "Ghostty"),
    ("net.kovidgoyal.kitty", "kitty"),
    ("org.alacritty", "Alacritty"),
    ("com.microsoft.VSCode", "Visual Studio Code"),
    ("com.todesktop.230313mzl4w4u92", "Cursor"),
    ("dev.zed.Zed", "Zed"),
    ("com.apple.dt.Xcode", "Xcode"),
    ("com.jetbrains.", "JetBrains"),
    ("com.sublimetext.4", "Sublime Text"),
    ("com.1password.1password", "1Password"),
    ("com.bitwarden.desktop", "Bitwarden"),
    ("com.microsoft.rdc.macos", "Microsoft Remote Desktop"),
    ("com.apple.ScreenSharing", "Screen Sharing"),
];
#[cfg(target_os = "windows")]
const SKIPPED: &[(&str, &str)] = &[
    ("windowsterminal.exe", "Windows Terminal"),
    ("cmd.exe", "Command Prompt"),
    ("powershell.exe", "PowerShell"),
    ("pwsh.exe", "PowerShell 7"),
    ("code.exe", "Visual Studio Code"),
    ("cursor.exe", "Cursor"),
    ("devenv.exe", "Visual Studio"),
    ("idea64.exe", "IntelliJ IDEA"),
    ("pycharm64.exe", "PyCharm"),
    ("webstorm64.exe", "WebStorm"),
    ("rider64.exe", "Rider"),
    ("1password.exe", "1Password"),
    ("bitwarden.exe", "Bitwarden"),
    ("mstsc.exe", "Remote Desktop Connection"),
];

/// Where in the app the bar opens, by an ancestor's key: chat messages and a letter being read.
/// Words elsewhere (settings, Staff records, notes) are still selected and copied, with no bar.
pub(crate) const REGIONS: [&str; 2] = ["messages", "mail-letter"];

/// Every selected text lies in one of the [`REGIONS`].
fn in_region(selection: &rune::TextSelection) -> bool {
    let mut texts = selection.texts().iter().filter(|text| text.is_selected());
    let inside = |path: &str| path.split('/').any(|part| REGIONS.contains(&part));
    texts.clone().next().is_some() && texts.all(|text| inside(text.path()))
}

/// Words worth a bar: two letters or characters at least, not only spaces and marks.
pub(crate) fn worth(words: &str) -> bool {
    words
        .chars()
        .filter(|c| c.is_alphanumeric())
        .nth(1)
        .is_some()
}

/// The root hears every selection: the bar waits for the press making it to let go. A
/// selection made with keys (⌘A, see [`super::window_key`]) gets none. What it keeps is the
/// words; where they are is read from the selection itself when drawn.
pub(crate) fn heard(s: &mut State, change: &rune::SelectionChange) {
    let words = change
        .selection()
        .filter(|selection| !change.dragging() && in_region(selection))
        .map(|selection| clip(selection.text().trim(), MAX_SELECTION_BYTES))
        .filter(|words| worth(words) && !s.selection_bar.is_empty());
    s.selection = past_keys(&mut s.selection_keys, words);
}

/// The words for the bar, unless ⌘A selected them: `keys` holds whether ⌘A was just pressed and
/// the words it selected.
fn past_keys(keys: &mut (bool, Option<String>), words: Option<&str>) -> Option<String> {
    if std::mem::take(&mut keys.0) {
        keys.1 = words.map(str::to_owned);
    }
    // Both the window and a sheet over it hear the change: neither opens the bar over ⌘A's.
    if words.is_some() && words == keys.1.as_deref() {
        return None;
    }
    keys.1 = None;
    words.map(str::to_owned)
}

/// Quotes go to regular Bots.
pub(crate) fn askable(bot: &Value) -> bool {
    bot["special"] != "cat" && bot["provider"] != "room" && bot["id"].is_string()
}

/// The Bot written to most in the last 30 days (the server's `used`); the first listed on a tie.
pub(crate) fn favourite(s: &State) -> Option<(String, String)> {
    s.bots
        .iter()
        .filter(|bot| askable(bot))
        .rev()
        .max_by_key(|bot| bot["used"].as_i64().unwrap_or(0))
        .map(named)
}

/// The Bot pick `id` goes to: the one picked, else (`ask`, Translate and the like, or a picked Bot
/// since gone) the one used most.
pub(crate) fn target(s: &State, id: &str) -> Option<(String, String)> {
    id.strip_prefix("bot:")
        .and_then(|id| s.bots.iter().find(|b| b["id"] == id && askable(b)))
        .map(named)
        .or_else(|| favourite(s))
}

/// Default Bot for Spotlight-style Quick-Ask: the Bot configured for `selection_bar`'s Ask Bot
/// button (`bot:<id>` or `ask`), falling back to the most-used / first askable Bot.
#[cfg(any(test, target_os = "macos", target_os = "windows"))]
pub(crate) fn quick_ask_default_bot(s: &State) -> Option<(String, String)> {
    s.selection_bar
        .iter()
        .find(|pick| asks(pick))
        .and_then(|pick| target(s, pick))
        .or_else(|| favourite(s))
}

fn named(bot: &Value) -> (String, String) {
    (
        bot["id"].as_str().unwrap_or_default().to_owned(),
        bot["name"].as_str().unwrap_or_default().to_owned(),
    )
}

/// Only an open-ended "Ask Bot" goes into the draft. A named action takes its
/// own selection and no other parts of the conversation's current draft.
pub(crate) fn quote(
    s: &mut State,
    bot: &str,
    words: &str,
    from: Option<String>,
    ask: Option<String>,
) {
    s.selection = None;
    if crate::composition::protected_chat_text(words)
        || ask
            .as_deref()
            .is_some_and(crate::composition::protected_chat_text)
    {
        s.error = Some(crate::composition::protected_chat_notice());
        return;
    }
    let words = clip(words.trim(), MAX_SELECTION_BYTES);
    s.select_main(bot.to_owned());
    if s.selected.as_deref() != Some(bot) {
        return;
    }
    let Some(scope) = s.composition_scope() else {
        return;
    };
    let reply = MessageReply {
        sources: vec![],
        card: None,
        entry: 0,
        from: ReplyFrom::Selection,
        text: words.to_owned(),
        name: from,
    };
    if let Some(ask) = ask {
        super::quick_action::ask(s, &ask, Some(reply));
        return;
    }
    if let Err(error) = s.composition.set_reply(scope.conversation, Some(reply)) {
        s.error = Some(error);
        return;
    }
    let end = s.composer.text.len();
    s.composer.set_selection(end, end);
    s.composer.focused = true;
}

fn language() -> &'static str {
    let now = genmubot_client_core::i18n::current();
    genmubot_client_core::i18n::LANGUAGES
        .iter()
        .find(|(code, _)| *code == now)
        .map_or("English", |(_, name)| name)
}

static NEXT_ASIDE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A monotonic session id for the selection popup window, so outcomes and answers from one
/// selection can never land on another.
pub(crate) fn next_aside_id() -> u64 {
    NEXT_ASIDE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Aside {
    pub(crate) id: u64,
    pub(crate) bot: String,
    pub(crate) words: String,
    /// First prompt sent in this popup session, used to locate Quick-Ask turns when no selection
    /// quote (`words`) was attached.
    pub(crate) first_prompt: Option<String>,
    /// Backend task id returned when the session's first ask was accepted, anchoring `answer()`
    /// strictly to this turn even after switching Bots so earlier matching prompts never flash.
    pub(crate) task_id: Option<String>,
    /// Number of messages already in `bot`'s main chat when this session first asked, so
    /// earlier replies quoting the same words are never flashed before the new turn lands.
    pub(crate) baseline: Option<usize>,
    /// Whether this session's first ask has been accepted by the backend.
    pub(crate) sent: bool,
    /// Key of the currently in-flight send, cleared when the backend answers or resets.
    pub(crate) pending_key: Option<String>,
    /// How the last question went once the backend answered, for the window to pick up.
    pub(crate) outcome: Option<Result<(), String>>,
}

/// Hands the selection popup's error to the cat without touching its draft.
pub(crate) fn ask_cat(s: &mut State, question: String) {
    super::sidebar::ask_cat(s, Some(question));
}

/// The backend's answer to a send keyed `key`: kept for the small window when it is its.
pub(crate) fn outcome(s: &mut State, key: &str, result: Result<(), String>) {
    if let Err(error) = &result {
        super::quick_action::failed(s, key, error);
    }
    outcome_with_task(s, key, result, None);
}

/// Same as [`outcome`], additionally recording the accepted turn's `task_id` on the session's
/// first send so `answer()` anchors strictly to the newly dispatched turn.
pub(crate) fn outcome_with_task(
    s: &mut State,
    key: &str,
    result: Result<(), String>,
    task_id: Option<String>,
) {
    if let Some(aside) = &mut s.aside
        && aside.pending_key.as_deref() == Some(key)
    {
        aside.pending_key = None;
        if result.is_ok() {
            if !aside.sent {
                aside.task_id = task_id.filter(|id| !id.is_empty());
            }
            aside.sent = true;
        }
        aside.outcome = Some(result);
    }
}

/// Fails an in-flight aside send when the backend session resets before answering.
pub(crate) fn fail_pending(s: &mut State, error: impl Into<String>) {
    if let Some(aside) = &mut s.aside
        && aside.pending_key.take().is_some()
    {
        aside.outcome = Some(Err(error.into()));
    }
}

/// What the small window shows: the asks and replies since the words were asked about, as
/// (from the owner, text, still coming), and whether the Bot is still at it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Answer {
    pub(crate) rows: Vec<(bool, String, bool)>,
    pub(crate) replying: bool,
}

/// What a button asks with the words, if it asks something by itself.
pub(crate) fn asked(id: &str) -> Option<String> {
    match id {
        "translate" => Some(t("翻译成{0}", &[language()])),
        "explain" => Some(tr("解释一下")),
        "summarize" => Some(tr("总结一下")),
        _ => None,
    }
}

/// Asks `bot` about `words` in a message of its own, as a widget does: the composer and its
/// draft stay as they are. Only the first ask quotes the words; the window's later questions
/// follow on under it.
pub(crate) fn ask_aside(
    s: &mut State,
    id: u64,
    bot: &str,
    words: &str,
    text: &str,
    quote: bool,
) -> Result<(), String> {
    use crate::composition::{
        ReferenceVersion, References, Scope, SendSnapshot, protected_chat_notice,
        protected_chat_text, vault_command,
    };
    let words = clip(words.trim(), MAX_SELECTION_BYTES).to_owned();
    let attach_quote = quote && !words.is_empty();
    if vault_command(text).is_some() || (attach_quote && vault_command(&words).is_some()) {
        return Err(tr("此对话无法存入保险箱"));
    }
    if protected_chat_text(text) || (attach_quote && protected_chat_text(&words)) {
        return Err(protected_chat_notice());
    }
    // The controller drops a send made while another change or onboarding is active.
    if s.onboarding.active()
        || s.local_execution_unavailable()
        || s.actions
            .iter()
            .any(|action| matches!(action, Action::Send { .. }))
    {
        return Err(tr("现在发不出去，稍后再试"));
    }
    let session = s
        .backend_session
        .or(s.fixture.then_some(0))
        .filter(|_| s.ready && !s.busy)
        .ok_or_else(|| tr("现在发不出去，稍后再试"))?;
    let references = References {
        reply: attach_quote.then(|| MessageReply {
            sources: vec![],
            card: None,
            entry: 0,
            from: ReplyFrom::Selection,
            text: words.clone(),
            name: None,
        }),
        ..Default::default()
    };
    let snapshot = SendSnapshot::capture(
        Scope::new(session, bot, None),
        text,
        &[],
        references,
        ReferenceVersion::default(),
    )?;
    let (baseline, sent, first_prompt, task_id) =
        match s.aside.as_ref().filter(|aside| aside.id == id) {
            Some(existing) => (
                existing.baseline,
                existing.sent,
                if existing.sent {
                    existing.first_prompt.clone()
                } else {
                    Some(text.trim().to_owned())
                },
                existing.task_id.clone(),
            ),
            None => {
                let same_chat =
                    s.selected.as_deref() == Some(bot) && s.thread.is_none() && !s.chat_loading;
                (
                    same_chat.then_some(s.messages.len()),
                    false,
                    Some(text.trim().to_owned()),
                    None,
                )
            }
        };
    let key = format!("selection:{id}:{bot}");
    s.actions.push(Action::Send {
        origin: crate::model::SendOrigin::Widget,
        session,
        bot: bot.to_owned(),
        thread: None,
        key: key.clone(),
        sent: text.to_owned(),
        attachment_ids: Vec::new(),
        snapshot,
    });
    s.aside = Some(Aside {
        id,
        bot: bot.to_owned(),
        words,
        first_prompt,
        task_id,
        baseline,
        sent,
        pending_key: Some(key),
        outcome: None,
    });
    Ok(())
}

/// The small window's rows, read from the Bot's main chat once it is the one open: from the
/// last message quoting the words on (after `baseline` when the chat was already open). None
/// while another chat is open or this one loads.
pub(crate) fn answer(s: &State) -> Option<Answer> {
    let aside = s.aside.as_ref()?;
    if s.selected.as_deref() != Some(aside.bot.as_str()) || s.thread.is_some() || s.chat_loading {
        return None;
    }
    let replying = s.running || !s.thinking.is_empty();
    if !aside.sent {
        return Some(Answer {
            rows: Vec::new(),
            replying,
        });
    }
    let (start, has_valid_baseline) = match aside.baseline {
        Some(base) if base <= s.messages.len() => (base, true),
        _ => (0, false),
    };
    let tail = &s.messages[start..];
    let asked = if let Some(task_id) = aside.task_id.as_deref().filter(|id| !id.is_empty()) {
        tail.iter()
            .position(|m| m["role"] == "user" && m["task_id"].as_str() == Some(task_id))
    } else if !aside.words.is_empty() {
        tail.iter().rposition(|m| {
            m["role"] == "user"
                && m["reply"]["from"] == "selection"
                && m["reply"]["text"].as_str() == Some(aside.words.as_str())
        })
    } else if has_valid_baseline
        && let Some(first) = aside.first_prompt.as_deref().filter(|p| !p.is_empty())
    {
        tail.iter().position(|m| {
            m["role"] == "user"
                && m["reply"].is_null()
                && m["text"].as_str().map(str::trim) == Some(first)
        })
    } else {
        None
    };
    let rows = asked
        .map(|at| &tail[at..])
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let text = m["text"].as_str().filter(|text| !text.trim().is_empty())?;
            let mine = match m["role"].as_str() {
                Some("user") => true,
                Some("assistant") => false,
                _ => return None,
            };
            // This small window draws no cards: a Bot's card reads as its words.
            let text = if mine {
                text.to_owned()
            } else {
                genmubot_widget::reply::readable(text).into_owned()
            };
            Some((mine, text, m["streaming"] == true))
        })
        .collect();
    Some(Answer { rows, replying })
}

/// What one button says, its full name for screen readers, and what leads it, by its id in
/// `State::selection_bar`: a Bot's own face and a short Ask Bot for asking that Bot.
fn button<S: 'static>(s: &State, k: &Kit, id: &str) -> Option<(String, String, El)> {
    use super::icons;
    use super::panels::icons as more;
    let bot = asks(id)
        .then(|| target(s, id))
        .flatten()
        .and_then(|(id, _)| s.bots.iter().find(|b| b["id"] == id.as_str()));
    if let Some(bot) = bot {
        let face = crate::art::avatar_in::<S>(s, bot, 20.0, k.dark).a11y_hidden();
        return Some((tr("问 Bot"), t("问 {0}", &[&named(bot).1]), face));
    }
    let (label, glyph) = match id {
        "translate" => (tr("翻译"), &icons::GLOBE),
        "explain" => (tr("解释"), &icons::INFO),
        "summarize" => (tr("总结"), &more::FILE_TEXT),
        "search" => (tr("搜索"), &icons::SEARCH),
        "copy" => (tr("复制"), &icons::COPY),
        _ => return None,
    };
    Some((label.clone(), label, glyph_of(k, glyph)))
}

/// What the small window shows.
pub(crate) struct Window<'a> {
    pub(crate) bot: &'a str,
    pub(crate) words: &'a str,
    pub(crate) quick_ask: bool,
    pub(crate) answer: &'a Answer,
    /// Something was asked; until then the window waits for a question.
    pub(crate) sent: bool,
    /// A question is currently being sent to the backend.
    pub(crate) asking: bool,
    pub(crate) edit: &'a TextEdit,
    pub(crate) size: [f32; 2],
    /// Why the last question didn't go out, kept in the line to send again.
    pub(crate) notice: Option<&'a str>,
}

/// The small window's scrolling replies.
pub(crate) const REPLIES: &str = "aside-replies";

/// What a press in the small window asks of whoever holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Do {
    Open,
    Close,
    Send,
    SelectBot(String),
    Copy(String),
    OpenUrl(String),
    AskCat(String),
}

fn step_to_xs(mut e: El) -> El {
    e = e.radius(crate::theme::radius::XS);
    for child in &mut e.children {
        if child.vis.radii() != [0.0; 4] {
            *child = std::mem::replace(child, rune::el()).radius(crate::theme::radius::XS);
        }
    }
    e
}

/// The small window over another app: the Bot and the words up top, its replies, then a line
/// to ask more. `s` gives the look and the Bots.
pub(crate) fn window<S: 'static>(
    s: &State,
    k: &Kit,
    w: Window<'_>,
    edit: fn(&mut S) -> &mut TextEdit,
    act: fn(&mut S, Do),
) -> El {
    use super::icon_key::{Look, icon_key_in};
    use super::icons;
    let bot = s.bots.iter().find(|bot| bot["id"] == w.bot);
    let name = bot
        .and_then(|bot| bot["name"].as_str())
        .unwrap_or_default()
        .to_owned();
    let key = |id: &str, label: &str, glyph, what: fn() -> Do| {
        step_to_xs(icon_key_in(
            id,
            tr(label),
            glyph,
            28.0,
            k,
            Look::default(),
            move |s: &mut S| act(s, what()),
            |base| base,
        ))
    };
    let mut head = row().gap(8.0).center_y();
    if let Some(bot) = bot {
        head = head.child(crate::art::avatar_in::<S>(s, bot, 20.0, k.dark).a11y_hidden());
    }
    head = head
        .child(
            text(name)
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base)
                .max_lines(1)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(key(
            "aside-open",
            if w.quick_ask {
                "在主窗口打开"
            } else {
                "打开 Genmubot"
            },
            &icons::MAXIMIZE2,
            || Do::Open,
        ))
        .child(key("aside-close", "关闭", &icons::X, || Do::Close));
    let context_row = if w.quick_ask {
        let mut pills = row().key("quick-ask-bots").w_full().flex_wrap().gap(4.0);
        let mut any = false;
        for candidate in s.bots.iter().filter(|b| askable(b)) {
            let Some(bot_id) = candidate["id"].as_str() else {
                continue;
            };
            let bot_name = candidate["name"].as_str().unwrap_or(bot_id);
            let active = bot_id == w.bot;
            let chosen_id = bot_id.to_owned();
            let mut pill = row()
                .key(format!("quick-ask-bot-{bot_id}"))
                .role("button")
                .label(bot_name.to_owned())
                .focusable(!w.asking)
                .disabled(w.asking)
                .h(24.0)
                .px(7.0)
                .gap(4.0)
                .center_y()
                .radius(crate::theme::radius::PILL)
                .child(crate::art::avatar_in::<S>(s, candidate, 16.0, k.dark).a11y_hidden())
                .child(
                    text(bot_name.to_owned())
                        .font(font(k, 12.0, if active { 600.0 } else { 400.0 }))
                        .color(if active { k.c.text_base } else { k.c.text_weak })
                        .max_w(140.0)
                        .min_w(0.0)
                        .max_lines(1)
                        .truncate(),
                );
            if active {
                pill = crate::theme::chosen(k, pill);
            }
            if !w.asking {
                pill = pill
                    .hover_group()
                    .press(super::menu::sunken(k))
                    .press_scale(0.985)
                    .on_press(move |s: &mut S| act(s, Do::SelectBot(chosen_id.clone())));
                if !active {
                    pill = pill.hover(crate::theme::hover_fill(k));
                }
            }
            pill = crate::theme::focus_ring(k, pill, crate::theme::radius::PILL);
            pills = pills.child(pill);
            any = true;
        }
        any.then(|| {
            col()
                .key("quick-ask-bots-scroll")
                .w_full()
                .max_h(52.0)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(pills)
        })
    } else if !w.words.is_empty() {
        Some(
            row()
                .gap(8.0)
                .child(
                    rune::el()
                        .w(2.0)
                        .h_full()
                        .radius(crate::theme::radius::XS)
                        .fill(k.c.border_base),
                )
                .child(
                    text(w.words.to_owned())
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_muted)
                        .max_lines(2)
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        )
    } else {
        None
    };
    let mut replies = col().gap(8.0);
    let mut last: Option<String> = None;
    for (mine, said, streaming) in &w.answer.rows {
        if *mine {
            replies = replies.child(
                text(said.clone())
                    .font(font(k, 12.0, 500.0))
                    .color(k.c.text_weak)
                    .wrap_anywhere()
                    .w_full(),
            );
        } else {
            replies = replies.child(super::markdown::render_in(
                said,
                *streaming,
                13.0,
                k,
                bot.is_some_and(|b| b["special"] == "cat"),
                move |s: &mut S, url, _| act(s, Do::OpenUrl(url)),
                move |s: &mut S, code, tx| {
                    tx.copy(code.clone());
                    act(s, Do::Copy(code));
                },
            ));
            last = Some(said.clone());
        }
    }
    if w.asking || (w.sent && (w.answer.replying || w.answer.rows.last().is_none_or(|row| row.0))) {
        replies = replies.child(
            text(tr("正在处理"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    let placeholder = tr(if w.sent || w.asking {
        "继续问"
    } else if w.quick_ask {
        "随时问点什么…"
    } else {
        "问点什么"
    });
    let input_style = font(k, 13.0, 400.0).lh(crate::theme::line(k, 13.0) * 1.4);
    let mod_send = s.send_key == "mod";
    let field_inner = rune::text_input(w.edit, input_style)
        .w_full()
        .color(k.c.text_base)
        .placeholder(placeholder.clone(), k.c.text_muted)
        .caret(k.c.text_base, k.selection())
        .label(placeholder)
        .on_edit(edit)
        .on_input_key(move |s: &mut S, event: &rune::KeyEvent, _| {
            if event.key == rune::Key::Escape {
                if edit(s).preedit().is_some() {
                    return false;
                }
                act(s, Do::Close);
                return true;
            }
            if event.key == rune::Key::Enter {
                if edit(s).preedit().is_some() {
                    return false;
                }
                let mod_key = event.mods.cmd || event.mods.ctrl;
                if mod_send {
                    if mod_key && !event.mods.alt && !event.mods.shift {
                        act(s, Do::Send);
                    } else if !mod_key && !event.mods.alt {
                        edit(s).insert("\n");
                    } else {
                        return false;
                    }
                } else if event.mods.shift {
                    edit(s).insert("\n");
                } else if !mod_key && !event.mods.alt {
                    act(s, Do::Send);
                } else {
                    return false;
                }
                return true;
            }
            false
        });
    let field = step_to_xs(crate::theme::well(
        k,
        rune::el()
            .w_full()
            .px(8.0)
            .py(5.0)
            .child(rune::auto_grow(field_inner, 1, 4)),
        w.edit.focused,
    ))
    .pl(8.0)
    .key("aside-question")
    .grow(1.0)
    .min_w(0.0);
    let can_send = !w.asking && w.edit.preedit().is_none() && !w.edit.text.trim().is_empty();
    let mut line = row().gap(6.0).center_y().child(field);
    if let Some(last) = last {
        line = line.child(step_to_xs(icon_key_in(
            "aside-copy",
            tr("复制"),
            &icons::COPY,
            28.0,
            k,
            Look::default(),
            move |s: &mut S| act(s, Do::Copy(last.clone())),
            |base| base,
        )));
    }
    let line = line.child(step_to_xs(icon_key_in(
        "aside-send",
        tr("发送"),
        &icons::ARROW_UP_SEND,
        28.0,
        k,
        Look::accent().disabled(!can_send),
        move |s: &mut S| {
            if can_send {
                act(s, Do::Send);
            }
        },
        |base| base,
    )));
    let list = col()
        .key(REPLIES)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: true })
        .child(replies);
    let mut body = col()
        .key("aside")
        .role("dialog")
        .label(tr(if w.quick_ask {
            "全局随时问"
        } else {
            "功能条"
        }))
        .size(w.size[0], w.size[1])
        .padding(8.0)
        .gap(10.0)
        .on_key(move |s: &mut S, event: &rune::KeyEvent, _| {
            if event.key == rune::Key::Escape {
                if edit(s).preedit().is_some() {
                    return false;
                }
                act(s, Do::Close);
                return true;
            }
            false
        })
        .child(head)
        .children(context_row)
        .child(list);
    if let Some(notice) = w.notice {
        let ask = move |s: &mut S, question| act(s, Do::AskCat(question));
        body = body
            .child(super::notice::danger_in(k, notice, true, ask).radius(crate::theme::radius::XS));
    }
    crate::theme::surface(body.child(line), s, k, 16)
}

fn glyph_of(k: &Kit, glyph: &'static rune::Icon) -> El {
    rune::icon(glyph, 14.0).color(k.c.icon_base).a11y_hidden()
}

pub(crate) fn run(s: &mut State, tx: &mut rune::Tx, id: &str, words: &str, from: Option<String>) {
    match id {
        "copy" => {
            tx.copy(words.to_owned());
            s.selection = None;
        }
        "search" => {
            let mut url = url::Url::parse("https://www.google.com/search").expect("a fixed url");
            url.query_pairs_mut()
                .append_pair("q", clip(words.trim(), MAX_SEARCH_BYTES));
            s.selection = None;
            s.dispatch(Action::OpenUrl(url.into()));
        }
        _ => {
            let Some((bot, _)) = target(s, id) else {
                return;
            };
            let asked = asked(id);
            // Whatever stands over the chat steps aside for it; a document's pane too, as
            // Chat with Bot has it.
            super::space::close_card(s);
            if from.is_some() {
                super::island_dock::minimize(s, super::space::BOOKMARK);
            }
            quote(s, &bot, words, from, asked);
        }
    }
    tx.clear_text_selection();
}

/// The owner's picks as buttons, each with its id; what a press does is the caller's.
pub(crate) fn buttons(s: &State, k: &Kit) -> Vec<(String, El)> {
    buttons_in::<State>(s, k)
}

/// Same buttons for a host whose runtime state is `S` instead of [`State`].
pub(crate) fn buttons_in<S: 'static>(s: &State, k: &Kit) -> Vec<(String, El)> {
    use super::icon_key::{Look, icon_key_in};
    s.selection_bar
        .iter()
        .filter_map(|id| {
            if id == "copy" {
                let copy_label = tr("复制");
                return Some((
                    id.clone(),
                    icon_key_in(
                        "selection-copy",
                        copy_label.clone(),
                        &super::icons::COPY,
                        28.0,
                        k,
                        Look::default(),
                        |_: &mut S| {},
                        |base| base.keeps_text_selection().help(copy_label),
                    ),
                ));
            }
            let (label, name, lead) = button::<S>(s, k, id)?;
            Some((
                id.clone(),
                entry(k, &format!("selection-{id}"), label, name, lead),
            ))
        })
        .collect()
}

/// The bar holding `items`; none when there are none.
pub(crate) fn frame(s: &State, k: &Kit, items: Vec<El>) -> Option<El> {
    Some(crate::theme::surface(strip(items)?, s, k, 16))
}

/// The bar as the owner's picks draw it, centred under a few selected words: a picture, nothing to
/// press. None when nothing is picked.
pub(crate) fn preview(s: &State, k: &Kit) -> Option<El> {
    let items = buttons(s, k)
        .into_iter()
        .map(|(id, e)| e.key(format!("selection-preview-{id}")).focusable(false))
        .collect();
    let bar = crate::theme::surface(
        strip(items)?
            .flex_wrap()
            .justify_center()
            .key("selection-preview-bar"),
        s,
        k,
        16,
    );
    let words = rune::el()
        .self_center()
        .px(2.0)
        .radius(crate::theme::radius::SM)
        .fill(crate::theme::chosen_fill(k))
        .child(
            text(tr("选中的文字"))
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_base),
        );
    Some(
        col()
            .key("selection-preview")
            .a11y_hidden()
            .w_full()
            .gap(6.0)
            .px(10.0)
            .py(12.0)
            .child(words)
            .child(
                row()
                    .w_full()
                    .justify_center()
                    .child(bar.min_w(0.0).shrink()),
            ),
    )
}

/// The bar's row of `items` before it has a face; none when there are none.
pub(crate) fn strip(items: Vec<El>) -> Option<El> {
    if items.is_empty() {
        return None;
    }
    Some(
        row()
            .key("selection-bar")
            .role("toolbar")
            .label(tr("功能条"))
            .gap(2.0)
            .padding(4.0)
            .center_y()
            .flex_wrap()
            .children(items),
    )
}

/// The bar for `words`: the owner's picks, then `extra` (a document's own). `from` names the
/// document the words are in, for the quote.
pub(crate) fn bar(
    s: &State,
    k: &Kit,
    words: &str,
    from: Option<String>,
    extra: Vec<El>,
) -> Option<El> {
    let mut items: Vec<El> = buttons(s, k)
        .into_iter()
        .map(|(id, e)| {
            let (words, from) = (words.to_owned(), from.clone());
            e.on_press(move |s: &mut State, tx: &mut rune::Tx| {
                run(s, tx, &id, &words, from.clone())
            })
        })
        .collect();
    items.extend(extra);
    frame(s, k, items)
}

/// One button of the bar: its icon and name, a tint under the pointer.
pub(crate) fn item(k: &Kit, key: &str, label: String, glyph: &'static rune::Icon) -> El {
    entry(k, key, label.clone(), label, glyph_of(k, glyph))
}

fn entry(k: &Kit, key: &str, label: String, name: String, lead: El) -> El {
    let e = row()
        .key(key.to_owned())
        .role("button")
        .label(name)
        .focusable(true)
        .h(28.0)
        .min_w(0.0)
        .shrink()
        .px(8.0)
        .gap(4.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(lead)
        .child(
            text(label)
                .font(font(k, 12.0, 500.0))
                .color(k.c.text_base)
                .min_w(0.0)
                .max_lines(1)
                .truncate()
                .shrink(),
        )
        .keeps_text_selection();
    super::list_row::states(k, e, false)
}

/// Dismisses the floating bar once without adding the current app to the exclusion list.
pub(crate) fn dismiss(k: &Kit) -> El {
    let e = row()
        .key("selection-dismiss")
        .role("button")
        .label(tr("关闭面板"))
        .help(tr("关闭面板"))
        .focusable(true)
        .h(28.0)
        .px(7.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(glyph_of(k, &super::icons::X))
        .keeps_text_selection();
    super::list_row::states(k, e, false)
}

pub(crate) fn leave_out(k: &Kit, app: &str) -> El {
    let name = if app.is_empty() {
        tr("不在这个应用里显示")
    } else {
        t("不在{0}里显示", &[app])
    };
    entry(
        k,
        "selection-leave-out",
        tr("不再显示"),
        name.clone(),
        glyph_of(k, &super::icons::MINUS),
    )
    .help(name)
}

/// The bar's height: a 28 button and the strip's 4 around it.
const HEIGHT: f32 = 36.0;

/// The bar over words selected outside a field, on the box around their lines (`boxes`, in the
/// layer's points): just above it, or just under it when the window's top is too near. None
/// when the words are out of the window (scrolled away, or no longer drawn).
pub(crate) fn layer(s: &State, k: &Kit, view: [f32; 2], boxes: &[[f32; 4]]) -> Option<El> {
    layer_in(s, k, view, boxes, [0.0, 0.0])
}

/// Same floating bar placed inside a parent whose top-left sits at `origin` in window points
/// (for example a modal card so Rune's modal hit-isolation keeps the bar's buttons interactive).
pub(crate) fn layer_in(
    s: &State,
    k: &Kit,
    view: [f32; 2],
    boxes: &[[f32; 4]],
    origin: [f32; 2],
) -> Option<El> {
    let words = s.selection.as_ref()?;
    let [x0, y0, x1, y1] = boxes.iter().fold(
        [f32::MAX, f32::MAX, f32::MIN, f32::MIN],
        |[x0, y0, x1, y1], [x, y, w, h]| [x0.min(*x), y0.min(*y), x1.max(x + w), y1.max(y + h)],
    );
    if boxes.is_empty() || y1 <= 0.0 || y0 >= view[1] || x1 <= 0.0 || x0 >= view[0] {
        return None;
    }
    let max_wide = (view[0] - 16.0).max(0.0);
    // Known limit: the width is a guess from the button count, measure it if labels grow long.
    let wide = (16.0 + s.selection_bar.len() as f32 * 70.0).min(max_wide);
    let left = x0.min((view[0] - wide - 8.0).max(8.0)).max(8.0);
    let above = y0 - 6.0 - HEIGHT;
    let max_top = (view[1] - HEIGHT - 8.0).max(8.0);
    // Words from near the top to past the bottom: over their last visible line, not cut off.
    let top = if above >= 8.0 {
        above.min(max_top)
    } else {
        (y1 + 6.0).min(max_top).max(8.0)
    };
    let bar_max_w = (view[0] - left - 8.0).max(0.0).min(max_wide);
    Some(
        bar(s, k, words, None, Vec::new())?
            .max_w(bar_max_w)
            .absolute(left - origin[0], top - origin[1]),
    )
}

#[cfg(test)]
mod tests;
