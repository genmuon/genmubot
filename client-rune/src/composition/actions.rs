//! Typed effects for App.tsx react/forgetTurn and ComposerMentions workspace-file picks.
use super::*;

pub const QUICK_REACTIONS: [&str; 3] = ["👍", "❤️", "👎"];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Delete,
}
#[derive(Clone, Debug, PartialEq)]
pub struct HttpAction {
    pub scope: Scope,
    pub method: Method,
    pub path: String,
    pub body: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionAction {
    pub scope: Scope,
    pub entry: i64,
    pub emoji: Option<String>,
    pub text: String,
}
impl ReactionAction {
    pub fn toggle(
        scope: Scope,
        entry: i64,
        emoji: &str,
        reactions: &[Value],
        text: &str,
    ) -> Result<Self, String> {
        if entry <= 0
            || emoji.is_empty()
            || emoji.len() > 128
            || emoji.chars().any(char::is_control)
        {
            return Err("表情或消息编号无效。".into());
        }
        let mine = reactions
            .iter()
            .find(|reaction| reaction["entry"] == entry && reaction["who"] == "user");
        let emoji = if mine.is_some_and(|reaction| reaction["emoji"] == emoji) {
            None
        } else {
            Some(emoji.into())
        };
        Ok(Self {
            scope,
            entry,
            emoji,
            text: text.into(),
        })
    }
    pub fn request(&self, current: &Scope) -> Result<HttpAction, String> {
        self.scope.ensure_current(current)?;
        if self.entry <= 0 || !valid_id(&self.scope.conversation.bot, 128) {
            return Err("消息编号无效。".into());
        }
        Ok(HttpAction {
            scope: self.scope.clone(),
            method: Method::Post,
            path: format!("/bots/{}/reactions", encode(&self.scope.conversation.bot)),
            body: Some(json!({"entry":self.entry,"emoji":self.emoji,"text":self.text})),
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgetTurn {
    pub scope: Scope,
    pub task: String,
}
impl ForgetTurn {
    /// Call after the UI's ConfirmDialog: this deletes the user message and all replies
    /// of one completed turn. It does not cancel or remove the underlying task/history.
    pub fn confirmed(scope: Scope, task: &str, status: Option<&str>) -> Result<Self, String> {
        if !valid_id(task, 128) || matches!(status, Some("queued" | "running")) {
            return Err("请等这条回复结束后再删除。".into());
        }
        Ok(Self {
            scope,
            task: task.into(),
        })
    }
    pub fn request(&self, current: &Scope) -> Result<HttpAction, String> {
        self.scope.ensure_current(current)?;
        Ok(HttpAction {
            scope: self.scope.clone(),
            method: Method::Delete,
            path: format!(
                "/bots/{}/turns/{}",
                encode(&self.scope.conversation.bot),
                encode(&self.task)
            ),
            body: None,
        })
    }
    pub fn accepted(&self, response: &Value) -> Result<(), String> {
        if response["task_id"] == self.task {
            Ok(())
        } else {
            Err("删除结果尚不确定，请重新读取对话。".into())
        }
    }
}
/// Shows another answer to the message that `task`, the newest turn, answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowAnswer {
    pub scope: Scope,
    pub task: String,
    pub answer: String,
}
impl ShowAnswer {
    pub fn request(&self, current: &Scope) -> Result<HttpAction, String> {
        self.scope.ensure_current(current)?;
        Ok(HttpAction {
            scope: self.scope.clone(),
            method: Method::Post,
            path: format!(
                "/bots/{}/turns/{}/answer",
                encode(&self.scope.conversation.bot),
                encode(&self.task)
            ),
            body: Some(json!({ "answer": self.answer })),
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevertTurn {
    pub scope: Scope,
    pub task: String,
    pub files: Vec<String>,
    pub cumulative: bool,
    pub dry_run: bool,
}
impl RevertTurn {
    pub fn new(scope: Scope, task: &str) -> Result<Self, String> {
        if !valid_id(task, 128) {
            return Err("这一轮的编号无效。".into());
        }
        Ok(Self {
            scope,
            task: task.into(),
            files: Vec::new(),
            cumulative: false,
            dry_run: false,
        })
    }
    pub fn with_files(mut self, files: Vec<String>) -> Self {
        self.files = files;
        self
    }
    pub fn with_cumulative(mut self, cumulative: bool) -> Self {
        self.cumulative = cumulative;
        self
    }
    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }
    pub fn request(&self, current: &Scope) -> Result<HttpAction, String> {
        self.scope.ensure_current(current)?;
        let mut body = serde_json::Map::new();
        if !self.files.is_empty() {
            body.insert("files".into(), json!(self.files));
        }
        if self.cumulative {
            body.insert("cumulative".into(), json!(true));
        }
        if self.dry_run {
            body.insert("dry_run".into(), json!(true));
        }
        Ok(HttpAction {
            scope: self.scope.clone(),
            method: Method::Post,
            path: format!(
                "/bots/{}/turns/{}/revert",
                encode(&self.scope.conversation.bot),
                encode(&self.task)
            ),
            body: Some(Value::Object(body)),
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReapplyTurn {
    pub scope: Scope,
    pub task: String,
    pub files: Vec<String>,
}
impl ReapplyTurn {
    pub fn new(scope: Scope, task: &str) -> Result<Self, String> {
        if !valid_id(task, 128) {
            return Err("这一轮的编号无效。".into());
        }
        Ok(Self {
            scope,
            task: task.into(),
            files: Vec::new(),
        })
    }
    pub fn with_files(mut self, files: Vec<String>) -> Self {
        self.files = files;
        self
    }
    pub fn request(&self, current: &Scope) -> Result<HttpAction, String> {
        self.scope.ensure_current(current)?;
        let mut body = serde_json::Map::new();
        if !self.files.is_empty() {
            body.insert("files".into(), json!(self.files));
        }
        Ok(HttpAction {
            scope: self.scope.clone(),
            method: Method::Post,
            path: format!(
                "/bots/{}/turns/{}/reapply",
                encode(&self.scope.conversation.bot),
                encode(&self.task)
            ),
            body: Some(Value::Object(body)),
        })
    }
}
pub fn attach_workspace(scope: &Scope, path: &str, size: u64) -> Result<HttpAction, String> {
    if !workspace_path(path, false)
        || size > MAX_FILE_BYTES
        || !valid_id(&scope.conversation.bot, 128)
    {
        return Err("这个工作目录文件不能添加为附件。".into());
    }
    let thread = if scope.conversation.thread.is_empty() {
        String::new()
    } else {
        format!("&thread={}", encode(&scope.conversation.thread))
    };
    Ok(HttpAction {
        scope: scope.clone(),
        method: Method::Post,
        path: format!(
            "/bots/{}/files/attach?path={}{}",
            encode(&scope.conversation.bot),
            encode(path),
            thread
        ),
        body: Some(json!({})),
    })
}
