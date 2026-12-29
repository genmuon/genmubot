//! Explicit selections for one message. They use the Bot's current permissions.
use super::*;

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mentions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<Model>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    widgets: Vec<Widget>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Widget {
    id: String,
    // For the chat chip only.
    name: String,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Model {
    provider: String,
    vendor: Option<String>,
    model: String,
}

impl Mentions {
    pub(super) fn is_empty(&self) -> bool {
        !self.has_run_options() && self.widgets.is_empty()
    }

    /// A selection for this message, independent of the Bot's saved model.
    pub fn picks_model(&self) -> bool {
        self.model.is_some()
    }

    pub fn company_model(&self) -> Result<Option<(&str, crate::hooks::ModelRef)>, String> {
        self.model
            .as_ref()
            .map(|model| {
                let refused = || providers::COMPANY_MODEL_REQUIRED.to_owned();
                let reference = crate::hooks::ModelRef {
                    vendor: model.vendor.clone().ok_or_else(refused)?,
                    model: model.model.clone(),
                };
                reference
                    .valid()
                    .then_some((model.provider.as_str(), reference))
                    .ok_or_else(refused)
            })
            .transpose()
    }

    pub(super) fn has_run_options(&self) -> bool {
        self.model.is_some() || !self.plugins.is_empty()
    }

    pub(super) fn widget_context(
        &self,
        c: &Connection,
        retry: bool,
    ) -> Result<Vec<Value>, ApiError> {
        let mut seen = BTreeSet::new();
        if self.widgets.len() > 10
            || self.widgets.iter().any(|widget| {
                widget.id.is_empty()
                    || widget.id.len() > 64
                    || widget.name.is_empty()
                    || widget.name.chars().count() > 24
                    || !seen.insert(&widget.id)
            })
        {
            return Err(bad("挂件引用无效。"));
        }
        let mut context = Vec::new();
        for widget in &self.widgets {
            let found = c
                .query_row("SELECT id FROM islands WHERE id=?1", [&widget.id], |r| {
                    Ok(json!({"id": r.get::<_, String>(0)?}))
                })
                .optional()?;
            if let Some(found) = found {
                context.push(found);
            } else if !retry {
                return Err(bad("所选挂件已不可用。"));
            }
        }
        Ok(context)
    }

    pub(super) fn into_model_only(self) -> Option<Self> {
        Some(Self {
            model: Some(self.model?),
            plugins: Vec::new(),
            widgets: Vec::new(),
        })
    }

    pub fn apply_model(
        &self,
        provider: &str,
        choice: &mut bot_config::ModelChoice,
    ) -> Result<bool, String> {
        if let Some(model) = &self.model {
            if model.provider != provider || model.vendor != choice.vendor {
                return Err("本条消息所选模型与 Bot 当前的 CLI 或供应商不匹配，请重新选择".into());
            }
            if !bot_config::valid_choice(&model.model) {
                return Err("本条消息的模型 ID 无效".into());
            }
            if choice.model.as_ref() != Some(&model.model) {
                choice.effort = None;
                choice.speed = None;
            }
            choice.model = Some(model.model.clone());
        }
        Ok(self.model.is_some())
    }

    pub fn validate_plugins(&self, a: &App, allowed: Option<&[String]>) -> Result<(), String> {
        if self.plugins.len() > 10 {
            return Err("一条消息最多可选 10 个插件".into());
        }
        for id in &self.plugins {
            let connected = a
                .connectors
                .status(a, id)
                .is_ok_and(|entry| entry["status"] == "connected");
            if !connected || allowed.is_some_and(|ids| !ids.contains(id)) {
                return Err(format!("所选插件不可用或未授权：{id}"));
            }
        }
        Ok(())
    }
}

/// Read only IDs, including from older room snapshots that still have widget metadata.
pub fn widget_prompt(context: &Value) -> String {
    let ids = context
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|widget| widget["id"].as_str())
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return String::new();
    }
    format!(
        "\n\n用户引用了这些挂件（ID 仅用于定位，按现有权限处理）：\n{}",
        json!(ids)
    )
}

/// Queued messages from older clients can still contain a per-message model.
/// Apply the same selection policy to execution and approval continuations.
pub fn for_run(a: &App, c: &Connection, task: &str) -> Result<Option<Mentions>, String> {
    let mut mentions = for_task(c, task)?;
    if let Some(selection) = mentions.as_mut().filter(|m| m.picks_model()) {
        if a.hooks.policy().central_member_turn(a, c, task) {
            selection.model = None;
        }
    }
    Ok(mentions)
}

pub fn for_task(c: &Connection, task: &str) -> Result<Option<Mentions>, String> {
    let selected: Option<String> = c
        .query_row(
            "SELECT json_extract(payload,'$.mentions') FROM bot_messages WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    selected
        .map(|json| serde_json::from_str(&json).map_err(|e| e.to_string()))
        .transpose()
}

/// Whether `widget_id` appears in the server-validated `widget_context` of `task`
/// (either directly on the user's message or in the room messages delivered to a room turn).
pub fn widget_mentioned_for_task(
    c: &Connection,
    task: &str,
    widget_id: &str,
) -> rusqlite::Result<bool> {
    let has_widget = |payload: Option<String>| -> bool {
        payload
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|v| v["widget_context"].as_array().cloned())
            .into_iter()
            .flatten()
            .any(|entry| entry["id"].as_str() == Some(widget_id))
    };
    let direct: Option<String> = c
        .query_row(
            "SELECT payload FROM bot_messages WHERE task_id=?1 AND origin='user'",
            [task],
            |r| r.get(0),
        )
        .optional()?;
    if has_widget(direct) {
        return Ok(true);
    }
    let room_run: Option<(String, String, i64)> = c
        .query_row(
            "SELECT r.room_id, t.bot_id, r.seen FROM room_runs r JOIN tasks t ON t.id=r.task_id WHERE r.task_id=?1",
            [task],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((room_id, bot_id, seen)) = room_run {
        if seen > 0 {
            let prev_seen: i64 = c.query_row(
                "SELECT COALESCE(MAX(r.seen),0) FROM room_runs r JOIN tasks t ON t.id=r.task_id WHERE r.room_id=?1 AND t.bot_id=?2 AND t.status='completed'",
                params![room_id, bot_id],
                |r| r.get(0),
            )?;
            let mut q = c.prepare(
                "SELECT bm.payload FROM bot_chat_entries ce JOIN bot_messages bm ON bm.task_id=ce.task_id AND bm.bot_id=ce.bot_id WHERE ce.bot_id=?1 AND ce.kind='user_message' AND bm.origin='user' AND ce.id>?2 AND ce.id<=?3",
            )?;
            let payloads = q.query_map(params![room_id, prev_seen, seen], |r| {
                r.get::<_, Option<String>>(0)
            })?;
            for payload in payloads {
                if has_widget(payload?) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}
