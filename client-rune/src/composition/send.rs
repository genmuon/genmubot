//! Captured send payloads and explicit retry IDs, following web/src/App.tsx.
use super::*;

/// More than one message carries (the server takes 32,000 bytes): the composer sends it as a file.
pub fn too_long(text: &str) -> bool {
    text.encode_utf16().count() > 24_000 || trim_js(text).len() > 32_000
}

#[derive(Clone, Debug)]
pub struct SendSnapshot {
    pub scope: Scope,
    pub original_text: String,
    pub display_content: Option<String>,
    pub attachment_ids: Vec<String>,
    pub references: References,
    pub version: ReferenceVersion,
    /// The turn this message was first sent in: the server recovers its widgets from it, and
    /// takes it out of the chat when it failed, was cut off or was stopped (Retry).
    pub retry_of: Option<String>,
    /// The source user entry makes explicit retry attempts stable across tab switches.
    pub source_entry: Option<i64>,
    pub replaces: Option<String>,
    /// Optional per-turn execution mode (`"plan"` for read-only planning; `None` for normal execute).
    pub mode: Option<String>,
}
impl SendSnapshot {
    pub fn capture(
        scope: Scope,
        text: &str,
        attachment_ids: &[String],
        references: References,
        version: ReferenceVersion,
    ) -> Result<Self, String> {
        Self::capture_internal(scope, text, attachment_ids, references, version, true)
    }
    fn capture_internal(
        scope: Scope,
        text: &str,
        attachment_ids: &[String],
        references: References,
        version: ReferenceVersion,
        editor_limit: bool,
    ) -> Result<Self, String> {
        if protected_chat_text(text) {
            return Err(protected_chat_notice());
        }
        if !valid_id(&scope.conversation.bot, 128)
            || (!scope.conversation.thread.is_empty()
                && !crate::composition::valid_chat_thread(&scope.conversation.thread))
        {
            return Err("对话信息无效。".into());
        }
        if trim_js(text).is_empty() && attachment_ids.is_empty() {
            return Err("请输入消息或添加附件。".into());
        }
        if (if editor_limit {
            too_long(text)
        } else {
            text.len() > 32_000
        }) || text.contains('\0')
        {
            return Err("消息过长，请缩短文字或添加为附件。".into());
        }
        let mut seen = HashSet::new();
        if attachment_ids.len() > MAX_FILES
            || attachment_ids
                .iter()
                .any(|id| !valid_id(id, 128) || !seen.insert(id))
        {
            return Err("每条消息最多 10 个不同附件。".into());
        }
        if let Some(mentions) = &references.mentions {
            mentions.validate()?;
        }
        if let Some(reply) = &references.reply {
            reply.validate()?;
        }
        Ok(Self {
            scope,
            original_text: text.into(),
            display_content: None,
            attachment_ids: attachment_ids.to_vec(),
            references,
            version,
            retry_of: None,
            source_entry: None,
            replaces: None,
            mode: None,
        })
    }
    /// Retry original user content and its references; never turn a failure notice into a
    /// new prompt. Missing widget recovery is deliberately a server-only retry_of decision.
    pub fn retry(scope: Scope, entry: &Value) -> Result<Self, String> {
        if entry["kind"] != "user_message" {
            return Err("只能重试原始用户消息。".into());
        }
        let source = entry["id"]
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or("原消息编号无效。")?;
        let mentions = entry
            .get("mentions")
            .filter(|value| !value.is_null())
            .map(Mentions::from_value)
            .transpose()?;
        let reply = entry
            .get("reply")
            .filter(|value| !value.is_null())
            .map(MessageReply::from_value)
            .transpose()?;
        let ids = entry["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|file| {
                file["id"]
                    .as_str()
                    .filter(|id| valid_id(id, 128))
                    .map(str::to_owned)
                    .ok_or("原消息附件信息无效。".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut snapshot = Self::capture_internal(
            scope,
            entry["content"].as_str().unwrap_or(""),
            &ids,
            References { mentions, reply },
            ReferenceVersion::default(),
            false,
        )?;
        snapshot.source_entry = Some(source);
        snapshot.display_content = entry["display_content"].as_str().map(str::to_owned);
        snapshot.mode = (entry["mode"].as_str() == Some("plan")).then(|| "plan".into());
        if snapshot
            .display_content
            .as_deref()
            .is_some_and(protected_chat_text)
        {
            return Err(protected_chat_notice());
        }
        if snapshot
            .references
            .mentions
            .as_ref()
            .and_then(|m| m.widgets.as_ref())
            .is_some_and(|widgets| !widgets.is_empty())
        {
            snapshot.retry_of = Some(
                entry["task_id"]
                    .as_str()
                    .filter(|task| valid_id(task, 128))
                    .ok_or("原消息运行编号无效。")?
                    .into(),
            );
        }
        Ok(snapshot)
    }
    pub fn payload(&self) -> Value {
        let content = if self.source_entry.is_some() {
            self.original_text.as_str()
        } else {
            trim_js(&self.original_text)
        };
        let mut body = json!({"content":content,"attachment_ids":self.attachment_ids});
        if let Some(display) = &self.display_content {
            body["display_content"] = display.clone().into();
        }
        if !self.scope.conversation.thread.is_empty() {
            body["thread"] = self.scope.conversation.thread.clone().into();
        }
        if let Some(reply) = &self.references.reply {
            body["reply"] = reply.value();
        }
        if let Some(mentions) = &self.references.mentions {
            body["mentions"] = mentions.value();
        }
        if let Some(task) = &self.retry_of {
            body["retry_of"] = task.clone().into();
        }
        if self.mode.as_deref() == Some("plan") {
            body["mode"] = "plan".into();
        }
        body
    }
    pub fn signature(&self) -> String {
        self.payload().to_string()
    }
    pub fn request(&self, request_id: &str, current: &Scope) -> Result<HttpAction, String> {
        self.scope.ensure_current(current)?;
        if request_id.is_empty() || request_id.len() > 128 {
            return Err("请求编号无效，请保留原编号手动重试。".into());
        }
        let mut body = self.payload();
        body["request_id"] = request_id.into();
        Ok(HttpAction {
            scope: self.scope.clone(),
            method: Method::Post,
            path: format!("/bots/{}/messages", encode(&self.scope.conversation.bot)),
            body: Some(body),
        })
    }
}
