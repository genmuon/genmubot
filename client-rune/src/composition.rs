//! Composition rules ported from the website's composer and mentions, chat timeline,
//! reaction menu and send/retry. This module performs no IO and grants no
//! permissions. The backend remains authoritative for models, plugins and widget IDs.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

#[path = "composition/actions.rs"]
mod actions;
#[path = "composition/models.rs"]
pub mod models;
#[path = "composition/picker.rs"]
mod picker;
#[path = "composition/send.rs"]
mod send;
pub use actions::*;
pub use picker::*;
pub use send::*;

/// Explicit shared main for a team member. An absent thread keeps older private drafts private.
/// Mirrors the wire value accepted by the team workbench.
pub const SHARED_CHAT_THREAD: &str = ":shared";

pub fn valid_chat_thread(thread: &str) -> bool {
    thread == SHARED_CHAT_THREAD
        || (!thread.is_empty()
            && thread.len() <= 64
            && thread
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-'))
}

pub const MAX_FILES: usize = 10;
pub const MAX_MENTIONS: usize = 10;
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;

/// A deliberate vault command only. Normal messages mentioning passwords or numbers stay in chat.
pub(crate) fn vault_command(input: &str) -> Option<(crate::view::vault::Kind, &str)> {
    use crate::view::vault::Kind;
    let (label, value) = input.split_once([':', '：'])?;
    let kind = match label.trim().to_ascii_lowercase().as_str() {
        "存入保险箱 密钥" | "save to vault key" | "保管庫に保存 キー" => Kind::Key,
        "存入保险箱 密码" | "save to vault password" | "保管庫に保存 パスワード" => {
            Kind::Login
        }
        "存入保险箱 银行卡" | "save to vault card" | "保管庫に保存 カード" => {
            Kind::Card
        }
        _ => return None,
    };
    Some((kind, value.strip_prefix(' ').unwrap_or(value)))
}

#[path = "../../shared/chat_secrets.rs"]
pub(crate) mod chat_secrets;

pub(crate) fn protected_chat_text(text: &str) -> bool {
    vault_command(text).is_some() || chat_secrets::contains(text.as_bytes())
}

pub(crate) fn protected_chat_notice() -> String {
    crate::theme::tr(chat_secrets::REJECTED)
}

/// A paste of a complete credential can go to the masked form. A message that
/// mixes a credential with ordinary text is never used as the vault value.
pub(crate) fn capture_vault_entry(s: &mut crate::model::State, input: &str) -> bool {
    use crate::view::vault::{self, Kind};
    let Some((kind, value)) = vault_command(input)
        .or_else(|| chat_secrets::standalone(input).map(|secret| (Kind::Key, secret)))
    else {
        let protected = protected_chat_text(input);
        if protected {
            s.error = Some(protected_chat_notice());
        }
        return protected;
    };
    if let Some(bot) = s
        .selected
        .clone()
        .filter(|bot| vault::chat_available(s, bot))
    {
        vault::open_chat_form(s, &bot, Some(kind));
        if !value.is_empty() {
            vault::seed_chat_value(s, value.to_owned());
        }
    } else {
        s.error = Some(crate::theme::tr("此对话无法存入保险箱"));
    }
    true
}

/// What a field says once the word its input method still composes is taken as it stands. The app
/// may quit, or on a phone end in the background, before the word is chosen.
pub(crate) fn whole(edit: &rune::TextEdit) -> Cow<'_, str> {
    if edit.preedit().is_none() {
        return Cow::Borrowed(&edit.text);
    }
    let mut edit = edit.clone();
    edit.finish_composition();
    Cow::Owned(std::mem::take(&mut edit.text))
}

pub(crate) fn capture_vault_draft(s: &mut crate::model::State) -> bool {
    if s.composer.preedit().is_some() || !protected_chat_text(&s.composer.text) {
        return false;
    }
    let input = std::mem::take(&mut s.composer.text);
    s.composer = rune::TextEdit::new("");
    s.mention_picker = Default::default();
    if vault_command(&input).is_some() || chat_secrets::standalone(&input).is_some() {
        capture_vault_entry(s, &input);
    } else {
        s.error = Some(protected_chat_notice());
    }
    true
}

pub(crate) fn vault_entry_available(s: &crate::model::State) -> bool {
    s.selected
        .as_deref()
        .is_some_and(|bot| crate::view::vault::chat_available(s, bot))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Conversation {
    pub bot: String,
    pub thread: String,
}
impl Conversation {
    pub fn new(bot: impl Into<String>, thread: Option<&str>) -> Self {
        Self {
            bot: bot.into(),
            thread: thread.unwrap_or("").into(),
        }
    }
    pub fn key(&self) -> String {
        if self.thread.is_empty() {
            self.bot.clone()
        } else {
            format!("{}#{}", self.bot, self.thread)
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Scope {
    pub session: u32,
    pub conversation: Conversation,
}
impl Scope {
    pub fn new(session: u32, bot: impl Into<String>, thread: Option<&str>) -> Self {
        Self {
            session,
            conversation: Conversation::new(bot, thread),
        }
    }
    pub fn key(&self) -> String {
        format!("{}:{}", self.session, self.conversation.key())
    }
    pub fn ensure_current(&self, current: &Scope) -> Result<(), String> {
        if self == current {
            Ok(())
        } else {
            Err("会话或后台已经改变，请检查当前草稿后手动重试。".into())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelMention {
    pub provider: String,
    pub vendor: Option<String>,
    pub model: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetMention {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mentions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelMention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widgets: Option<Vec<WidgetMention>>,
}
impl Mentions {
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let result: Self =
            serde_json::from_value(value.clone()).map_err(|_| "消息引用信息无效。".to_owned())?;
        result.validate()?;
        Ok(result)
    }
    pub fn value(&self) -> Value {
        serde_json::to_value(self).expect("typed mentions")
    }
    pub fn validate(&self) -> Result<(), String> {
        if let Some(model) = &self.model
            && (!models::provider(&model.provider)
                || !models::choice(&model.model)
                || model.vendor.as_ref().is_some_and(|id| !valid_id(id, 128)))
        {
            return Err("本条消息的模型引用无效。".into());
        }
        if let Some(plugins) = &self.plugins {
            let mut seen = HashSet::new();
            if plugins.len() > MAX_MENTIONS
                || plugins
                    .iter()
                    .any(|id| !valid_id(id, 128) || !seen.insert(id))
            {
                return Err("一条消息最多可选 10 个不同插件。".into());
            }
        }
        if let Some(widgets) = &self.widgets {
            let mut seen = HashSet::new();
            if widgets.len() > MAX_MENTIONS
                || widgets.iter().any(|widget| {
                    !valid_id(&widget.id, 64)
                        || widget.name.is_empty()
                        || widget.name.chars().count() > 24
                        || widget.name.contains('\0')
                        || !seen.insert(&widget.id)
                })
            {
                return Err("挂件引用无效。".into());
            }
        }
        Ok(())
    }
    pub fn is_empty(&self) -> bool {
        self.model.is_none()
            && self.plugins.as_ref().is_none_or(Vec::is_empty)
            && self.widgets.as_ref().is_none_or(Vec::is_empty)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplyFrom {
    User,
    Bot,
    Island,
    Edit,
    Selection,
}
#[path = "../../shared/widget_card.rs"]
mod widget_card;
pub use widget_card::{WidgetCard, WidgetSource};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageReply {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<WidgetSource>,
    /// Only display text and the public row target. Never serialize a widget node, its
    /// callbacks, a calendar guest list or the current connection's credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<Box<WidgetCard>>,
    pub entry: i64,
    pub from: ReplyFrom,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}
impl MessageReply {
    pub fn widget(source: WidgetSource) -> Self {
        Self {
            sources: vec![],
            card: Some(Box::new(source.card)),
            entry: 0,
            from: ReplyFrom::Island,
            text: source.text,
            name: Some(source.name),
        }
    }

    pub fn includes(&self, card: &WidgetCard, text: &str, name: &str) -> bool {
        let same = |c: &WidgetCard, t: &str, n: &str| {
            c.kind == card.kind
                && n == name
                && (if card.target.is_empty() {
                    c == card && t == text
                } else {
                    c.target == card.target
                })
        };
        self.card
            .as_ref()
            .is_some_and(|c| same(c, &self.text, self.name.as_deref().unwrap_or("")))
            || self.sources.iter().any(|v| same(&v.card, &v.text, &v.name))
    }

    /// A message reply quotes the visible bubble, not a raw event/tool payload.
    pub fn quote(
        entry: i64,
        from: ReplyFrom,
        text: &str,
        name: Option<String>,
    ) -> Result<Self, String> {
        if entry <= 0 || !matches!(from, ReplyFrom::User | ReplyFrom::Bot) {
            return Err("请选择一条可见消息。".into());
        }
        if protected_chat_text(text) {
            return Err(protected_chat_notice());
        }
        let reply = Self {
            sources: vec![],
            card: None,
            entry,
            from,
            text: excerpt(text),
            name,
        };
        reply.validate()?;
        Ok(reply)
    }
    pub(crate) fn from_entry(entry: &Value) -> Result<Option<Self>, String> {
        entry
            .get("widget_reply")
            .or_else(|| entry.get("reply"))
            .filter(|value| !value.is_null())
            .map(Self::from_value)
            .transpose()
    }
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let reply: Self =
            serde_json::from_value(value.clone()).map_err(|_| "回复引用信息无效。".to_owned())?;
        reply.validate()?;
        Ok(reply)
    }
    pub fn value(&self) -> Value {
        serde_json::to_value(self).expect("typed reply")
    }
    fn validate(&self) -> Result<(), String> {
        if self.sources.len() >= WidgetSource::LIMIT {
            return Err("一次最多引用 8 项，请先移除一项。".into());
        }
        if !WidgetSource::valid_group(&self.text, &self.sources) {
            return Err("回复引用信息无效。".into());
        }
        if self
            .sources
            .iter()
            .any(|item| item.protected(protected_chat_text))
        {
            return Err(protected_chat_notice());
        }
        if let Some(card) = &self.card {
            if self.from != ReplyFrom::Island || self.entry != 0 || !card.valid_for(&self.text) {
                return Err("回复引用信息无效。".into());
            }
            if [&card.title, &card.meta, &card.target]
                .iter()
                .any(|value| protected_chat_text(value))
            {
                return Err(protected_chat_notice());
            }
        }
        if protected_chat_text(&self.text) || self.name.as_deref().is_some_and(protected_chat_text)
        {
            return Err(protected_chat_notice());
        }
        if self.entry < 0
            || (self.entry == 0 && matches!(self.from, ReplyFrom::User | ReplyFrom::Bot))
            || self.text.contains('\0')
            || self.name.as_ref().is_some_and(|name| name.contains('\0'))
        {
            Err("回复引用信息无效。".into())
        } else {
            Ok(())
        }
    }
}
/// ChatTimeline's plain excerpt: strip rendering marks, collapse JS whitespace, 200 UTF-16
/// units. Rust never splits a Unicode scalar at the limit (unlike a JS surrogate slice).
pub fn excerpt(text: &str) -> String {
    let mut result = String::new();
    let mut gap = false;
    for ch in text.chars().filter(|ch| !"\x60*_#>~|".contains(*ch)) {
        if js_space(ch) {
            gap = !result.is_empty();
            continue;
        }
        if gap {
            result.push(' ');
            gap = false;
        }
        result.push(ch);
    }
    if result.is_empty() {
        return genmubot_client_core::i18n::bundled_t("附件", &[]);
    }
    let mut units = 0;
    result
        .chars()
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= 200
        })
        .collect()
}
pub(crate) fn js_space(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}
/// Trim the same whitespace as JavaScript's String.trim().
pub fn trim_js(value: &str) -> &str {
    value.trim_matches(js_space)
}
pub(crate) fn valid_id(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && !matches!(value, "." | "..")
        && !value
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
}
/// RFC 3986 encoding also safely handles filename/query separators, Unicode and literal `%`.
pub fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct References {
    pub mentions: Option<Mentions>,
    pub reply: Option<MessageReply>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReferenceVersion {
    pub mentions: u64,
    pub reply: u64,
}
#[derive(Clone, Debug, Default)]
struct Draft {
    refs: References,
    version: ReferenceVersion,
}
#[derive(Default)]
pub struct DraftBook {
    drafts: HashMap<Conversation, Draft>,
}
impl DraftBook {
    pub fn references(&self, conversation: &Conversation) -> References {
        self.drafts
            .get(conversation)
            .map(|draft| draft.refs.clone())
            .unwrap_or_default()
    }
    pub fn set_mentions(
        &mut self,
        conversation: Conversation,
        mentions: Option<Mentions>,
    ) -> Result<(), String> {
        if let Some(mentions) = &mentions {
            mentions.validate()?;
        }
        let draft = self.drafts.entry(conversation).or_default();
        draft.refs.mentions = mentions;
        draft.version.mentions = draft.version.mentions.wrapping_add(1);
        Ok(())
    }
    pub fn set_reply(
        &mut self,
        conversation: Conversation,
        reply: Option<MessageReply>,
    ) -> Result<(), String> {
        if let Some(reply) = &reply {
            reply.validate()?;
        }
        let draft = self.drafts.entry(conversation).or_default();
        draft.refs.reply = reply;
        draft.version.reply = draft.version.reply.wrapping_add(1);
        Ok(())
    }
    pub(crate) fn reply(&self, conversation: &Conversation) -> Option<&MessageReply> {
        self.drafts.get(conversation)?.refs.reply.as_ref()
    }

    /// Changing the quoted message must not discard independently picked rows.
    pub(crate) fn reply_with_sources(
        &mut self,
        conversation: Conversation,
        mut next: MessageReply,
    ) -> Result<(), String> {
        if let Some(previous) = self.reply(&conversation) {
            if let Some(card) = previous.card.as_deref() {
                next.sources.push(WidgetSource {
                    card: card.clone(),
                    name: previous.name.clone().unwrap_or_default(),
                    text: previous.text.clone(),
                });
            }
            next.sources.extend_from_slice(&previous.sources);
        }
        self.set_reply(conversation, Some(next))
    }

    pub fn append_source(
        &mut self,
        conversation: Conversation,
        source: WidgetSource,
    ) -> Result<(), String> {
        let Some(mut reply) = self.reply(&conversation).cloned() else {
            return self.set_reply(conversation, Some(MessageReply::widget(source)));
        };
        if reply.includes(&source.card, &source.text, &source.name) {
            return Ok(());
        }
        reply.sources.push(source);
        self.set_reply(conversation, Some(reply))
    }

    pub fn remove_source(&mut self, conversation: Conversation, index: usize) {
        let Some(mut reply) = self.reply(&conversation).cloned() else {
            return;
        };
        if index > reply.sources.len() {
            return;
        }
        let next = if index > 0 {
            reply.sources.remove(index - 1);
            Some(reply)
        } else if reply.sources.is_empty() {
            None
        } else {
            let mut first = MessageReply::widget(reply.sources.remove(0));
            first.sources = reply.sources;
            Some(first)
        };
        let _ = self.set_reply(conversation, next);
    }
    pub fn close(&mut self, conversation: &Conversation) {
        self.drafts.remove(conversation);
    }
    pub fn capture(
        &self,
        scope: Scope,
        text: &str,
        attachment_ids: &[String],
    ) -> Result<SendSnapshot, String> {
        let draft = self
            .drafts
            .get(&scope.conversation)
            .cloned()
            .unwrap_or_default();
        SendSnapshot::capture(scope, text, attachment_ids, draft.refs, draft.version)
    }
    /// Equivalent to App.tsx object-identity checks: a new selection made during a send
    /// survives even when its visible contents happen to equal the old selection.
    pub fn sent(&mut self, snapshot: &SendSnapshot) {
        if let Some(draft) = self.drafts.get_mut(&snapshot.scope.conversation) {
            if draft.version.mentions == snapshot.version.mentions {
                draft.refs.mentions = None;
                draft.version.mentions = draft.version.mentions.wrapping_add(1);
            }
            if draft.version.reply == snapshot.version.reply {
                draft.refs.reply = None;
                draft.version.reply = draft.version.reply.wrapping_add(1);
            }
        }
    }
}

#[cfg(test)]
#[path = "composition/tests.rs"]
mod tests;
