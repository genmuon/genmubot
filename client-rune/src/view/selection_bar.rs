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

/// Bots a quote may go to: not a room, not one bought or rented.
pub(crate) fn askable(bot: &Value) -> bool {
    bot["provider"] != "room" && bot["id"].is_string() && bot["market"].is_null()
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

/// Files or repositories waiting in the composer, which a send would take along.
fn carries(s: &State) -> bool {
    !s.selected_attachments().is_empty() || !s.selected_repositories().is_empty()
}

/// The words go to `bot`'s chat as a quote. With `ask`, it is sent at once when that chat had
/// no draft yet; otherwise it waits under the draft, for the owner to send.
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
        card: None,
        entry: 0,
        from: ReplyFrom::Selection,
        text: words.to_owned(),
        name: from,
    };
    if let Err(error) = s
        .composition
        .set_reply(scope.conversation.clone(), Some(reply))
    {
        s.error = Some(error);
        return;
    }
    match ask {
        Some(ask) if s.composer.text.trim().is_empty() && !carries(s) => {
            s.composer = rune::TextEdit::new(&ask);
            s.queue_send();
            // Still there: the chat switched to is loading, and sends once it has.
            if !s.composer.text.is_empty() {
                s.send_when_loaded = waiting(s);
            }
        }
        Some(ask) => s.ask_in_composer(&ask),
        None => {}
    }
    let end = s.composer.text.len();
    s.composer.set_selection(end, end);
    s.composer.focused = true;
}

/// An ask waiting for its chat: where it is, what it says and what it quotes.
pub(crate) type Waiting = (
    crate::composition::Scope,
    String,
    crate::composition::References,
);

/// The composer as it stands, to be sent unchanged once loaded.
pub(crate) fn waiting(s: &State) -> Option<Waiting> {
    Some((
        s.composition_scope()?,
        s.composer.text.clone(),
        s.selected_references(),
    ))
}

/// An ask waiting for its chat: sent once the chat and its drafts have loaded and sending is
/// free, dropped once the owner went to another conversation or touched the ask, which is then
/// theirs to send.
pub(crate) fn poll(s: &mut State) -> bool {
    if s.send_when_loaded.is_none() {
        return false;
    }
    if waiting(s) != s.send_when_loaded {
        s.send_when_loaded = None;
        return false;
    }
    if s.chat_loading || !s.attachments_ready() {
        return false;
    }
    // Its drafts held files after all: the ask stays in the composer, sent by hand.
    if carries(s) {
        s.send_when_loaded = None;
        return true;
    }
    let failed = s.error.is_some();
    s.queue_send();
    let sent = s
        .actions
        .iter()
        .any(|action| matches!(action, Action::Send { .. }));
    // Held up for now (another change still saving): kept, and tried again next turn.
    if !sent && (failed || s.error.is_none()) {
        return false;
    }
    s.send_when_loaded = None;
    true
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

/// Sends an error question from the selection popup to the cat's composer.
pub(crate) fn ask_cat(s: &mut State, question: String) {
    super::sidebar::ask_cat(s, Some(question));
}

/// The backend's answer to a send keyed `key`: kept for the small window when it is its.
pub(crate) fn outcome(s: &mut State, key: &str, result: Result<(), String>) {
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
    // The controller drops a send made while another change, onboarding, or quota gate is active.
    if s.onboarding.active()
        || s.local_execution_unavailable()
        || super::quota::sleeping(s, bot)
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
            Some((mine, text.to_owned(), m["streaming"] == true))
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
        let face = crate::art::avatar_in::<S>(s, bot, 18.0, k.dark).a11y_hidden();
        return Some((tr("问 Bot"), t("问 {0}", &[&named(bot).1]), face));
    }
    let (label, glyph) = match id {
        "translate" => (tr("翻译"), &icons::GLOBE),
        "explain" => (tr("解释"), &icons::SPARKLES),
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
        icon_key_in(
            id,
            tr(label),
            glyph,
            28.0,
            k,
            Look::default(),
            move |s: &mut S| act(s, what()),
            |base| base,
        )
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
    let field = crate::theme::well(
        k,
        rune::el()
            .w_full()
            .px(8.0)
            .py(5.0)
            .child(rune::auto_grow(field_inner, 1, 4)),
        w.edit.focused,
    )
    .pl(8.0)
    .key("aside-question")
    .grow(1.0)
    .min_w(0.0);
    let can_send = !w.asking && w.edit.preedit().is_none() && !w.edit.text.trim().is_empty();
    let mut line = row().gap(6.0).center_y().child(field).child(icon_key_in(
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
    ));
    if let Some(last) = last {
        line = line.child(icon_key_in(
            "aside-copy",
            tr("复制"),
            &icons::COPY,
            28.0,
            k,
            Look::default(),
            move |s: &mut S| act(s, Do::Copy(last.clone())),
            |base| base,
        ));
    }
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
        .padding(12.0)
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
        body = body.child(super::notice::danger_in(
            k,
            notice,
            move |s: &mut S, question| act(s, Do::AskCat(question)),
        ));
    }
    crate::theme::surface(body.child(line), s, k, 16)
}

fn glyph_of(k: &Kit, glyph: &'static rune::Icon) -> El {
    rune::icon(glyph, 14.0).color(k.c.text_weak).a11y_hidden()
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
    s.selection_bar
        .iter()
        .filter_map(|id| {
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
    let bar = crate::theme::surface(strip(items)?.key("selection-preview-bar"), s, k, 16);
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
            .child(rune::el().self_center().child(bar)),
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
mod tests {
    use super::*;
    use serde_json::json;

    /// Shared non-`State` host for `selection_bar` tests so they reuse a single `Runtime<TestHost>`
    /// monomorphization instead of stamping out five separate `Runtime<S>` copies.
    #[derive(Default)]
    struct TestHost {
        look: State,
        boxes: Vec<[f32; 4]>,
        bot: String,
        answer: Answer,
        edit: TextEdit,
        notice: Option<String>,
        actions: Vec<Do>,
        pressed: Vec<String>,
    }

    /// Where `layer` puts the bar for words in `boxes`, in a 600 by 400 window.
    pub(super) fn placed(boxes: &[[f32; 4]]) -> Option<[f32; 4]> {
        fn view(h: &TestHost, _: &mut rune::Cx<TestHost>) -> El {
            let k = crate::theme::with_system(&h.look, false);
            let bar = layer(&h.look, &k, [600.0, 400.0], &h.boxes);
            rune::el().w_full().h_full().children(bar)
        }
        let host = TestHost {
            look: State {
                selection_bar: defaults(),
                selection: Some("words".into()),
                ..Default::default()
            },
            boxes: boxes.to_vec(),
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(host, view, (600.0, 400.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("selection-bar"))
            .map(|e| e.rect)
    }

    #[test]
    fn the_bar_sits_above_the_words_under_them_near_the_top_and_goes_when_they_leave() {
        // Two lines: the bar is over the box around both, its left at theirs.
        let bar = placed(&[[120.0, 200.0, 200.0, 18.0], [100.0, 218.0, 80.0, 18.0]]).unwrap();
        assert_eq!([bar[0], bar[1] + bar[3]], [100.0, 194.0]);
        // No room above: under the words.
        let bar = placed(&[[120.0, 20.0, 40.0, 18.0]]).unwrap();
        assert_eq!(bar[1], 44.0);
        // From near the top to past the bottom: kept in the window.
        let bar = placed(&[[120.0, 20.0, 200.0, 18.0], [100.0, 38.0, 200.0, 500.0]]).unwrap();
        assert_eq!(bar[1] + bar[3], 392.0);
        // Near the right edge: kept in the window.
        let bar = placed(&[[580.0, 200.0, 10.0, 18.0]]).unwrap();
        assert!(bar[0] + bar[2] <= 600.0, "{bar:?}");
        // Scrolled out of the window, or no longer drawn: no bar.
        assert!(placed(&[[120.0, -60.0, 40.0, 18.0]]).is_none());
        assert!(placed(&[[120.0, 460.0, 40.0, 18.0]]).is_none());
        assert!(placed(&[]).is_none());
    }

    #[test]
    fn old_picks_keep_only_their_first_ask() {
        let picks = ["translate", "bot:b", "ask", "bot:c", "copy"].map(String::from);
        assert_eq!(one_ask(picks.to_vec()), ["translate", "bot:b", "copy"]);
    }

    #[test]
    fn oversized_cjk_selection_and_search_truncate_cleanly_on_a_char_boundary() {
        let mut s = State {
            backend_session: Some(1),
            bots: vec![json!({"id": "b", "name": "Bot"})],
            ..Default::default()
        };
        let huge = format!("  {}  ", "季度目标".repeat(3000));
        assert!(huge.len() > MAX_SELECTION_BYTES);
        assert_eq!(clip(huge.trim(), MAX_SELECTION_BYTES).len(), 31_998);

        quote(&mut s, "b", &huge, Some("计划.md".into()), None);
        let quoted = s
            .selected_references()
            .reply
            .expect("selection is quoted")
            .text;
        assert_eq!(quoted.len(), 31_998);
        assert!(quoted.len() <= MAX_SELECTION_BYTES);
        assert!(quoted.ends_with("季度"));

        run(&mut s, &mut rune::Tx::default(), "search", &huge, None);
        let opened = s.actions.iter().find_map(|action| match action {
            Action::OpenUrl(url) => Some(url.as_str()),
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::OpenUrl(url) => Some(url.as_str()),
                _ => None,
            },
            _ => None,
        });
        let parsed = url::Url::parse(opened.expect("search opens a URL")).unwrap();
        let query = parsed
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())
            .unwrap();
        assert_eq!(query.len(), 1_998);
        assert!(query.len() <= MAX_SEARCH_BYTES);
        assert!(query.ends_with("季度"));
    }

    #[test]
    fn asking_from_another_app_refuses_vault_commands_without_queuing_them() {
        let mut s = State {
            backend_session: Some(1),
            ready: true,
            composer: rune::TextEdit::new("原有草稿"),
            ..Default::default()
        };
        let command = "存入保险箱 密码：synthetic-only";
        let id = next_aside_id();
        let notice = tr("此对话无法存入保险箱");
        assert_eq!(
            ask_aside(&mut s, id, "b", "词", command, true),
            Err(notice.clone())
        );
        assert_eq!(
            ask_aside(&mut s, id, "b", command, "解释一下", true),
            Err(notice)
        );
        assert!(s.actions.is_empty() && s.aside.is_none());
        assert_eq!(s.composer.text, "原有草稿");
    }

    #[test]
    fn asking_from_another_app_sends_beside_the_draft_and_reads_back_the_reply() {
        let mut s = State {
            backend_session: Some(1),
            bots: vec![json!({"id": "b", "name": "Bot"})],
            selected: Some("b".into()),
            composer: rune::TextEdit::new("没写完的草稿"),
            busy: true,
            ..Default::default()
        };
        let id = next_aside_id();
        // While another change is on its way the controller would drop it: the window is told.
        assert!(ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).is_err());
        assert!(s.actions.is_empty() && s.aside.is_none());

        // Onboarding or disabled local runners refuse cleanly; legacy sleeping_bots does not.
        (s.busy, s.ready) = (false, true);
        s.onboarding = crate::onboarding::Onboarding::desktop();
        assert!(ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).is_err());
        s.onboarding = crate::onboarding::Onboarding::default();
        s.boot = json!({"runners": [{"id": "codex", "enabled": false}]});
        assert!(ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).is_err());
        s.boot = Value::Null;

        // Pre-existing messages quoting the same words must not flash before the new turn lands.
        let quoting =
            json!({"role":"user","text":"翻译成中文","reply":{"from":"selection","text":"相場"}});
        s.messages = vec![
            json!({"role":"assistant","text":"更早的回复"}),
            quoting.clone(),
            json!({"role":"assistant","text":"旧的一次"}),
        ];

        ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).unwrap();
        // A second queued Action::Send while the first is still pending is refused cleanly.
        assert!(ask_aside(&mut s, id, "b", " 相場 ", "再问一句", false).is_err());
        assert!(
            answer(&s).unwrap().rows.is_empty(),
            "stale earlier replies for the same words do not flash before the new turn arrives"
        );

        // The backend's answer waits for the window: only its own session's send key matches.
        outcome(&mut s, "island:x", Err("别的".into()));
        outcome(
            &mut s,
            &format!("selection:{}:b", id + 99),
            Err("旧卡".into()),
        );
        assert_eq!(s.aside.as_ref().unwrap().outcome, None);
        outcome(&mut s, &format!("selection:{id}:b"), Err("发不出去".into()));
        assert_eq!(
            s.aside.as_ref().unwrap().outcome,
            Some(Err("发不出去".into()))
        );
        assert_eq!(s.composer.text, "没写完的草稿", "the draft is left alone");
        let sent = s.actions.iter().find_map(|action| match action {
            Action::Send {
                origin, snapshot, ..
            } => Some((origin, snapshot.payload())),
            _ => None,
        });
        let (origin, payload) = sent.expect("asked at once");
        assert!(matches!(origin, crate::model::SendOrigin::Widget));
        assert_eq!(payload["reply"]["text"], "相場");
        assert_eq!(payload["reply"]["from"], "selection");

        // Retry succeeds, and a SessionReset while pending fails cleanly without sticking.
        s.actions.clear();
        ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).unwrap();
        fail_pending(&mut s, "后台重启");
        assert_eq!(
            s.aside.as_ref().unwrap().outcome,
            Some(Err("后台重启".into()))
        );
        s.actions.clear();
        ask_aside(&mut s, id, "b", " 相場 ", "翻译成中文", true).unwrap();
        outcome(&mut s, &format!("selection:{id}:b"), Ok(()));

        s.messages.push(quoting);
        s.messages
            .push(json!({"role":"assistant","text":"行情","streaming":true}));
        s.running = true;
        let answer = answer(&s).expect("its chat is open");
        assert_eq!(
            answer.rows,
            vec![
                (true, "翻译成中文".to_owned(), false),
                (false, "行情".to_owned(), true)
            ],
            "from the new turn after baseline"
        );
        assert!(answer.replying);
        s.selected = Some("other".into());
        assert!(
            super::answer(&s).is_none(),
            "another chat says nothing of it"
        );
    }

    #[test]
    fn popup_window_in_non_state_runtime_handles_markdown_links_code_copy_and_notice_without_panicking()
     {
        fn popup_view(p: &TestHost, _: &mut rune::Cx<TestHost>) -> El {
            let k = crate::theme::with_system(&p.look, false);
            let w = Window {
                bot: "b",
                words: "selected text",
                quick_ask: false,
                answer: &p.answer,
                sent: true,
                asking: false,
                edit: &p.edit,
                size: [392.0, 312.0],
                notice: p.notice.as_deref(),
            };
            window(
                &p.look,
                &k,
                w,
                |p: &mut TestHost| &mut p.edit,
                |p: &mut TestHost, what| p.actions.push(what),
            )
        }

        fn click_at(rt: &mut rune::Runtime<TestHost>, x: f32, y: f32) {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
        }

        let look = State {
            bots: vec![json!({"id": "b", "name": "Bot"})],
            ..Default::default()
        };
        let reply = "[docs](https://example.com/guide)\n\n```rust\nfn hi() {}\n```";
        let state = TestHost {
            look,
            answer: Answer {
                rows: vec![
                    (true, "解释一下".into(), false),
                    (false, reply.into(), false),
                ],
                replying: false,
            },
            edit: TextEdit::default(),
            notice: Some("发不出去".into()),
            ..Default::default()
        };
        let clipboard = rune::clipboard::memory();
        let mut rt = rune::Runtime::new(
            state,
            popup_view,
            (420.0, 360.0),
            rune::Env::new(false, 1.0),
        );
        rt.use_clipboard(&clipboard);
        rt.frame(0.0);

        // 1. Click the Markdown link: must route through Do::OpenUrl without panicking.
        let link = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref().is_some_and(|t| t.contains("docs")))
            .expect("rendered markdown link");
        click_at(
            &mut rt,
            link.rect[0] + link.rect[2].min(24.0) * 0.5,
            link.rect[1] + link.rect[3] * 0.5,
        );
        assert!(
            rt.state
                .actions
                .contains(&Do::OpenUrl("https://example.com/guide".into())),
            "link click routed to Do::OpenUrl: {:?}",
            rt.state.actions
        );

        // 2. Click the fenced code block Copy button: must copy to clipboard & route Do::Copy.
        let (cx, cy) = rt.find("code-copy-1").expect("code block copy button");
        click_at(&mut rt, cx, cy);
        assert_eq!(
            clipboard.text().as_deref().map(String::as_str),
            Some("fn hi() {}")
        );
        assert!(rt.state.actions.contains(&Do::Copy("fn hi() {}".into())));

        // 3. Click Ask-Cat on the error notice: must route through Do::AskCat without panicking.
        let (nx, ny) = rt
            .find("notice-ask-cat")
            .expect("error notice ask-cat button");
        click_at(&mut rt, nx, ny);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Do::AskCat(q) if q.contains("发不出去"))),
            "notice click routed to Do::AskCat: {:?}",
            rt.state.actions
        );

        // 4. Press Escape on the popup root: routes Do::Close.
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.actions.contains(&Do::Close));

        // 5. Follow-up `asking: true` renders Working immediately even after an assistant reply,
        //    and the selection bar itself renders Bot avatars safely inside a non-State runtime.
        let mut bar_rt = rune::Runtime::new(
            TestHost {
                look: State {
                    bots: vec![json!({"id": "b", "name": "Bot"})],
                    selection_bar: defaults(),
                    ..Default::default()
                },
                answer: Answer {
                    rows: vec![(false, "上一轮回复".into(), false)],
                    replying: false,
                },
                ..Default::default()
            },
            |h: &TestHost, _| {
                let k = crate::theme::with_system(&h.look, false);
                let items = buttons_in::<TestHost>(&h.look, &k)
                    .into_iter()
                    .map(|(id, e)| e.on_press(move |h: &mut TestHost| h.pressed.push(id.clone())))
                    .collect();
                let mut root = col();
                if let Some(bar) = frame(&h.look, &k, items) {
                    root = root.child(bar);
                }
                root.child(window(
                    &h.look,
                    &k,
                    Window {
                        bot: "b",
                        words: "相場",
                        quick_ask: false,
                        answer: &h.answer,
                        sent: true,
                        asking: true,
                        edit: &h.edit,
                        size: [392.0, 312.0],
                        notice: None,
                    },
                    |h: &mut TestHost| &mut h.edit,
                    |_: &mut TestHost, _| {},
                ))
            },
            (420.0, 420.0),
            rune::Env::new(false, 1.0),
        );
        bar_rt.frame(0.0);
        let (ax, ay) = bar_rt.find("selection-ask").expect("ask bot button");
        bar_rt.pointer_down(ax, ay);
        bar_rt.pointer_up(ax, ay);
        bar_rt.frame(0.0);
        assert_eq!(bar_rt.state.pressed, ["ask"]);
        assert!(
            bar_rt
                .elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(tr("正在处理").as_str())),
            "follow-up asking shows 正在处理 immediately"
        );
    }

    #[test]
    fn quick_ask_submits_without_selected_text_and_reads_streaming_and_followup_replies() {
        let mut s = State {
            backend_session: Some(1),
            ready: true,
            bots: vec![
                json!({"id": "alpha", "name": "Alpha", "used": 2}),
                json!({"id": "beta", "name": "Beta", "used": 9}),
            ],
            selection_bar: vec!["bot:alpha".into()],
            selected: Some("beta".into()),
            composer: rune::TextEdit::new("主窗口草稿"),
            messages: vec![
                json!({"role": "user", "text": "如何写单测"}),
                json!({"role": "assistant", "text": "旧回复"}),
            ],
            ..Default::default()
        };
        assert_eq!(
            quick_ask_default_bot(&s),
            Some(("alpha".into(), "Alpha".into()))
        );
        s.selection_bar.clear();
        assert_eq!(
            quick_ask_default_bot(&s),
            Some(("beta".into(), "Beta".into()))
        );

        let id = next_aside_id();
        // Empty selected text must never attach a selection reply quote, even if `quote` is true.
        ask_aside(&mut s, id, "beta", "", "如何写单测", true).unwrap();
        assert_eq!(s.composer.text, "主窗口草稿");
        let payload = s
            .actions
            .iter()
            .find_map(|action| match action {
                Action::Send {
                    origin: crate::model::SendOrigin::Widget,
                    bot,
                    snapshot,
                    ..
                } => Some((bot.clone(), snapshot.payload())),
                _ => None,
            })
            .expect("quick-ask queued Action::Send");
        assert_eq!(payload.0, "beta");
        assert!(
            payload.1["reply"].is_null(),
            "quick-ask sends without a selection quote: {:?}",
            payload.1
        );
        // Earlier identical message before baseline must not flash.
        assert!(answer(&s).unwrap().rows.is_empty());

        outcome(&mut s, &format!("selection:{id}:beta"), Ok(()));
        s.messages
            .push(json!({"role": "user", "text": "如何写单测"}));
        s.messages
            .push(json!({"role": "assistant", "text": "用 #[test]", "streaming": true}));
        s.running = true;
        let streamed = answer(&s).expect("streaming reply visible");
        assert_eq!(
            streamed.rows,
            vec![
                (true, "如何写单测".into(), false),
                (false, "用 #[test]".into(), true),
            ]
        );
        assert!(streamed.replying);

        // Follow-up turn keeps first_prompt anchored so both turns stay visible.
        s.actions.clear();
        ask_aside(&mut s, id, "beta", "", "给个例子", false).unwrap();
        outcome(&mut s, &format!("selection:{id}:beta"), Ok(()));
        s.messages.push(json!({"role": "user", "text": "给个例子"}));
        s.messages
            .push(json!({"role": "assistant", "text": "fn demo() {}", "streaming": false}));
        s.running = false;
        let final_answer = answer(&s).expect("follow-up reply visible");
        assert_eq!(
            final_answer.rows,
            vec![
                (true, "如何写单测".into(), false),
                (false, "用 #[test]".into(), true),
                (true, "给个例子".into(), false),
                (false, "fn demo() {}".into(), false),
            ]
        );
        assert!(!final_answer.replying);
    }

    #[test]
    fn quick_ask_popup_ui_supports_bot_switching_multiline_shift_enter_send_and_escape() {
        fn quick_ask_view(h: &TestHost, _: &mut rune::Cx<TestHost>) -> El {
            let k = crate::theme::with_system(&h.look, false);
            window(
                &h.look,
                &k,
                Window {
                    bot: &h.bot,
                    words: "",
                    quick_ask: true,
                    answer: &h.answer,
                    sent: false,
                    asking: false,
                    edit: &h.edit,
                    size: [432.0, 332.0],
                    notice: None,
                },
                |h: &mut TestHost| &mut h.edit,
                |h: &mut TestHost, what| {
                    if let Do::SelectBot(ref id) = what {
                        h.bot = id.clone();
                    }
                    h.actions.push(what);
                },
            )
        }

        let mut edit = TextEdit::new("第一行");
        edit.focused = true;
        let len = edit.text.len();
        edit.set_selection(len, len);
        let host = TestHost {
            look: State {
                bots: vec![
                    json!({"id": "alpha", "name": "Alpha"}),
                    json!({"id": "beta", "name": "Beta"}),
                    json!({"id": "room-1", "name": "Group", "provider": "room"}),
                ],
                ..Default::default()
            },
            bot: "alpha".into(),
            edit,
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(
            host,
            quick_ask_view,
            (460.0, 360.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Bot selector row shows askable Bots and excludes rooms.
        assert!(rt.find("quick-ask-bots").is_some());
        assert!(rt.find("quick-ask-bot-alpha").is_some());
        assert!(rt.find("quick-ask-bot-beta").is_some());
        assert!(rt.find("quick-ask-bot-room-1").is_none());

        // Clicking Beta selects it.
        let (bx, by) = rt.find("quick-ask-bot-beta").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        assert_eq!(rt.state.bot, "beta");
        assert!(rt.state.actions.contains(&Do::SelectBot("beta".into())));

        // Focus input, Shift+Enter inserts newline without sending, plain Enter sends.
        let (ix, iy) = rt.find("aside-question").unwrap();
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods {
                shift: true,
                ..Default::default()
            },
        });
        rt.frame(0.0);
        assert!(
            rt.state.edit.text.contains('\n'),
            "{:?}",
            rt.state.edit.text
        );
        assert!(!rt.state.actions.contains(&Do::Send));

        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.actions.contains(&Do::Send));

        // Open-in-main-window and Escape close controls work.
        let (ox, oy) = rt.find("aside-open").unwrap();
        rt.pointer_down(ox, oy);
        rt.pointer_up(ox, oy);
        rt.frame(0.0);
        assert!(rt.state.actions.contains(&Do::Open));

        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.actions.contains(&Do::Close));
    }

    #[test]
    fn quick_ask_escape_during_ime_preedit_keeps_popup_open_and_preserves_draft() {
        fn ime_view(h: &TestHost, _: &mut rune::Cx<TestHost>) -> El {
            let k = crate::theme::with_system(&h.look, false);
            window(
                &h.look,
                &k,
                Window {
                    bot: "alpha",
                    words: "",
                    quick_ask: true,
                    answer: &h.answer,
                    sent: false,
                    asking: false,
                    edit: &h.edit,
                    size: [432.0, 332.0],
                    notice: None,
                },
                |h: &mut TestHost| &mut h.edit,
                |h: &mut TestHost, what| h.actions.push(what),
            )
        }

        let mut edit = TextEdit::new("保留草稿");
        edit.focused = true;
        let host = TestHost {
            look: State {
                bots: vec![json!({"id": "alpha", "name": "Alpha"})],
                ..Default::default()
            },
            edit,
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(host, ime_view, (460.0, 360.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);

        // Focus input so both `on_input_key` and `body.on_key` see Escape while preedit is set.
        let (ix, iy) = rt.find("aside-question").unwrap();
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(0.0);
        rt.update(|s, _| {
            s.edit.ime(&rune::Ime::Preedit(
                "nihao".into(),
                Some((0, 5)),
                Vec::new(),
            ));
        });
        rt.frame(0.0);

        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            !rt.state.actions.contains(&Do::Close),
            "Escape during IME preedit must not close Quick-Ask: {:?}",
            rt.state.actions
        );
        assert_eq!(rt.state.edit.text, "保留草稿");

        // Clear part-1 preedit before clicking outside the field (clicking away confirms an open
        // composition under Rune's AppKit/Chrome click-away IME rules).
        rt.update(|s, _| {
            s.edit.cancel_composition();
        });
        rt.frame(0.0);

        // Outer `body.on_key` must also ignore Escape while preedit is active (focus a non-input
        // control inside `body` so `on_key` receives Escape without routing through `on_input_key`).
        let (bx, by) = rt.find("quick-ask-bot-alpha").unwrap();
        rt.pointer_down(bx, by);
        rt.pointer_up(bx, by);
        rt.frame(0.0);
        // Set preedit directly on state (without a commit clearing unfocused preedit) so
        // `body.on_key`'s defensive guard is exercised directly.
        rt.state.edit.ime(&rune::Ime::Preedit(
            "nihao".into(),
            Some((0, 5)),
            Vec::new(),
        ));
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(!rt.state.actions.contains(&Do::Close));
        assert_eq!(rt.state.edit.text, "保留草稿");

        // Once preedit clears, Escape closes Quick-Ask normally.
        rt.update(|s, _| {
            s.edit.cancel_composition();
        });
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.state.actions.contains(&Do::Close));
    }

    #[test]
    fn quick_ask_switching_bots_never_flashes_stale_historical_reply_for_same_prompt() {
        let mut s = State {
            backend_session: Some(1),
            ready: true,
            bots: vec![
                json!({"id": "alpha", "name": "Alpha"}),
                json!({"id": "beta", "name": "Beta"}),
            ],
            selected: Some("alpha".into()),
            messages: vec![json!({"role": "user", "text": "alpha msg", "task_id": "t-a1"})],
            ..Default::default()
        };

        let id = next_aside_id();
        ask_aside(&mut s, id, "beta", "", "你好", false).unwrap();
        assert_eq!(s.aside.as_ref().unwrap().baseline, None);

        // Backend accepts the send with a new task id and switches the main chat to `beta`,
        // whose loaded history already contains an older greeting Q&A before the new turn appears.
        outcome_with_task(
            &mut s,
            &format!("selection:{id}:beta"),
            Ok(()),
            Some("t-new-1".into()),
        );
        s.selected = Some("beta".into());
        s.messages = vec![
            json!({"role": "user", "text": "你好", "task_id": "t-old-1"}),
            json!({"role": "assistant", "text": "旧的历史回复", "task_id": "t-old-1"}),
        ];
        let before_new_turn = answer(&s).expect("beta chat is open");
        assert!(
            before_new_turn.rows.is_empty(),
            "historical '你好' reply must never flash before the new turn arrives: {:?}",
            before_new_turn.rows
        );

        // Once the new turn lands, only the new turn's rows appear.
        s.messages
            .push(json!({"role": "user", "text": "你好", "task_id": "t-new-1"}));
        s.messages.push(json!({
            "role": "assistant",
            "text": "新的回复",
            "streaming": true,
            "task_id": "t-new-1",
        }));
        s.running = true;
        let active = answer(&s).expect("new turn visible");
        assert_eq!(
            active.rows,
            vec![
                (true, "你好".into(), false),
                (false, "新的回复".into(), true),
            ]
        );

        s.actions.clear();
        ask_aside(&mut s, id, "beta", "", "你好", false).unwrap();
        outcome_with_task(
            &mut s,
            &format!("selection:{id}:beta"),
            Ok(()),
            Some("t-new-2".into()),
        );
        s.messages
            .push(json!({"role": "user", "text": "你好", "task_id": "t-new-2"}));
        s.messages.push(json!({
            "role": "assistant",
            "text": "第二次回复",
            "streaming": false,
            "task_id": "t-new-2",
        }));
        s.running = false;
        let both_turns = answer(&s).expect("both turns stay visible");
        assert_eq!(
            both_turns.rows,
            vec![
                (true, "你好".into(), false),
                (false, "新的回复".into(), true),
                (true, "你好".into(), false),
                (false, "第二次回复".into(), false),
            ]
        );
    }
}

#[cfg(test)]
mod scope_tests {
    #[test]
    fn two_letters_or_characters_are_worth_a_bar() {
        for (words, worth) in [
            ("ab", true),
            ("翻译", true),
            ("字", false),
            ("a", false),
            ("— …", false),
            ("a, b", true),
        ] {
            assert_eq!(super::worth(words), worth, "{words}");
        }
    }

    #[test]
    fn other_apps_follow_the_list_or_the_held_key() {
        let mut rules = super::Rules {
            hold: false,
            skipped: vec![
                ("com.apple.Terminal".into(), "Terminal".into()),
                ("com.jetbrains.".into(), "JetBrains".into()),
                ("code.exe".into(), "Visual Studio Code".into()),
            ],
        };
        for (id, allowed) in [
            ("com.apple.Terminal", false),
            ("com.jetbrains.pycharm", false),
            ("Code.exe", false),
            ("com.apple.Safari", true),
            ("winword.exe", true),
        ] {
            assert_eq!(rules.allow(id, false), allowed, "{id}");
        }
        // Held: anywhere, as asked for; not held, nowhere.
        rules.hold = true;
        assert!(rules.allow("com.apple.Terminal", true));
        assert!(!rules.allow("com.apple.Safari", false));
    }

    /// Property tests over random lists, apps and key presses.
    mod properties {
        use super::super::{Rules, past_keys, worth};
        use proptest::prelude::*;

        fn id() -> impl Strategy<Value = String> {
            prop_oneof![
                "(com|dev|net)\\.[a-zA-Z]{1,6}\\.[a-zA-Z]{1,6}",
                "(com|dev)\\.[a-z]{1,4}\\.",
                "[a-zA-Z0-9]{1,8}\\.exe",
                "\\PC{0,10}",
            ]
        }

        fn rules() -> impl Strategy<Value = Rules> {
            (
                any::<bool>(),
                prop::collection::vec((id(), "[A-Za-z ]{0,8}"), 0..6),
            )
                .prop_map(|(hold, skipped)| Rules { hold, skipped })
        }

        #[derive(Debug, Clone, Copy)]
        enum Event {
            /// ⌘A.
            SelectAll,
            /// The pointer moved or pressed.
            Pointer,
            /// A selection change heard, by the window or a sheet over it.
            Heard(Option<&'static str>),
        }

        /// Hearing a change twice (the window and a sheet both do) is hearing it once; ⌘A's
        /// words never open the bar until the pointer moves; anything else heard opens it.
        /// Exhaustive: `past_keys` only compares words, so two words stand for all; its state is
        /// one of 2 × 3, each reached within two events, so every sequence of up to six covers
        /// every state with every event.
        #[test]
        fn hearing_twice_is_hearing_once_and_select_all_never_opens_the_bar() {
            const EVENTS: [Event; 5] = [
                Event::SelectAll,
                Event::Pointer,
                Event::Heard(None),
                Event::Heard(Some("ab")),
                Event::Heard(Some("翻译")),
            ];
            let mut checked = 0;
            for length in 0..=6u32 {
                for n in 0..EVENTS.len().pow(length) {
                    let events =
                        (0..length).map(|i| EVENTS[n / EVENTS.len().pow(i) % EVENTS.len()]);
                    let mut keys = (false, None);
                    // The words ⌘A selected, while no pointer has moved since.
                    let mut select_all: Option<Option<&str>> = None;
                    for event in events {
                        match event {
                            Event::SelectAll => {
                                keys.0 = true;
                                select_all = None;
                            }
                            Event::Pointer => {
                                keys = (false, None);
                                select_all = None;
                            }
                            Event::Heard(words) => {
                                if keys.0 {
                                    select_all = Some(words);
                                }
                                let once = past_keys(&mut keys, words);
                                let after_once = keys.clone();
                                assert_eq!(once, past_keys(&mut keys, words));
                                assert_eq!(keys, after_once);
                                let from_select_all = select_all == Some(words);
                                assert_eq!(once.is_some(), words.is_some() && !from_select_all);
                                if !from_select_all {
                                    select_all = None;
                                }
                                checked += 1;
                            }
                        }
                    }
                }
            }
            assert!(checked > 10_000, "{checked}");
        }

        proptest! {
            #[test]
            fn held_mode_is_the_key_alone(rules in rules(), id in id(), held in any::<bool>()) {
                let rules = Rules { hold: true, ..rules };
                prop_assert_eq!(rules.allow(&id, held), held);
            }

            /// The leave-out button always takes effect for that app, and lets no other app in.
            #[test]
            fn leaving_an_app_out_only_ever_closes(
                rules in rules(),
                app in id(),
                other in id(),
                held in any::<bool>(),
            ) {
                let rules = Rules { hold: false, ..rules };
                let mut after = rules.clone();
                after.leave_out((app.clone(), "App".into()));
                if !app.is_empty() {
                    prop_assert!(!after.allow(&app, held));
                }
                prop_assert!(!after.allow(&other, held) || rules.allow(&other, held));
                // Pressed again: the list does not grow.
                let mut again = after.clone();
                again.leave_out((app, "App".into()));
                prop_assert_eq!(again.skipped.len(), after.skipped.len());
            }

            /// The list ignores ASCII case, as Windows file names and the default list need.
            #[test]
            fn case_never_matters(rules in rules(), id in id(), held in any::<bool>()) {
                prop_assert_eq!(rules.allow(&id, held), rules.allow(&id.to_ascii_uppercase(), held));
                prop_assert_eq!(rules.allow(&id, held), rules.allow(&id.to_ascii_lowercase(), held));
            }

            /// Saved and read back (selection-rules.json), the rules decide the same.
            #[test]
            fn saved_rules_decide_the_same(rules in rules(), id in id(), held in any::<bool>()) {
                let back: Rules = serde_json::from_str(&serde_json::to_string(&rules).unwrap()).unwrap();
                prop_assert_eq!(back.allow(&id, held), rules.allow(&id, held));
            }

            /// Never a bar for fewer than two letters or characters.
            #[test]
            fn one_character_is_never_worth_a_bar(c in any::<char>(), marks in "[ ,.…—!?]{0,6}") {
                let words = format!("{marks}{c}{marks}");
                prop_assert!(!worth(&words));
            }

            /// Selection bar placement is permutation-invariant over line boxes, returns
            /// `None` whenever the union box has zero overlap with the viewport (including grazing
            /// edges `y1 == 0`, `x1 == 0`, `y0 == view[1]`, `x0 == view[0]`), and stays clamped
            /// inside the viewport vertically.
            #[test]
            fn selection_bar_layer_geometry_is_permutation_invariant_and_hides_zero_overlap(
                x in -100.0f32..700.0,
                y in -100.0f32..500.0,
                w in 1.0f32..250.0,
                h in 1.0f32..80.0,
                dx in -50.0f32..50.0,
                dy in 0.0f32..40.0,
            ) {
                let b1 = [x, y, w, h];
                let b2 = [x + dx, y + dy, w, h];
                let forward = crate::view::selection_bar::tests::placed(&[b1, b2]);
                let reversed = crate::view::selection_bar::tests::placed(&[b2, b1]);
                prop_assert_eq!(forward, reversed);

                let x0 = b1[0].min(b2[0]);
                let y0 = b1[1].min(b2[1]);
                let x1 = (b1[0] + b1[2]).max(b2[0] + b2[2]);
                let y1 = (b1[1] + b1[3]).max(b2[1] + b2[3]);
                let offscreen = y1 <= 0.0 || y0 >= 400.0 || x1 <= 0.0 || x0 >= 600.0;
                prop_assert_eq!(forward.is_none(), offscreen);
                if let Some(bar) = forward {
                    prop_assert!(bar[1] >= 8.0 - 0.01);
                    prop_assert!(bar[1] + bar[3] <= 400.0 - 8.0 + 0.01);
                }
            }
        }
    }
}
