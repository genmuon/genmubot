//! A notification is only a short preview. Read the delivered turn in its own
//! tab without selecting the Bot, advancing a read receipt or keeping a chat page.
use super::*;
use crate::composition::encode;

#[derive(Clone)]
pub struct ReplyRead {
    pub(crate) scope: AttachmentScope,
    task: String,
    cursor: u64,
}

fn message<'a>(messages: &'a [Value], task: &str) -> Option<&'a str> {
    messages.iter().rev().find_map(|m| {
        (m["role"] == "assistant" && m["task_id"] == task)
            .then(|| m.str_nonempty("text"))
            .flatten()
    })
}

pub(super) fn poll(s: &mut State) -> bool {
    let Some(p) = &s.island_dock.companions.panel else {
        return false;
    };
    let (Page::Ask(scope), Some(task)) = (&p.page, p.reply_task.as_deref()) else {
        return false;
    };
    if s.attachment_scope().as_ref() == Some(scope)
        && let Some(text) = message(&s.messages, task)
    {
        if p.answer.as_deref() == Some(text) {
            return false;
        }
        let p = s.island_dock.companions.panel.as_mut().unwrap();
        p.retry_reply = None;
        p.answer = Some(text.to_owned());
        return true;
    }
    let Some(b) = bot(s, &scope.bot) else {
        return false;
    };
    let cursor = b["unread_cursor"].as_u64().unwrap_or(0);
    if cursor <= p.reply_cursor
        || b["unread_tab"].as_str() != Some(scope.thread.as_deref().unwrap_or(""))
    {
        return false;
    }
    let read = ReplyRead {
        scope: scope.clone(),
        task: task.to_owned(),
        cursor,
    };
    let p = s.island_dock.companions.panel.as_mut().unwrap();
    p.reply_cursor = cursor;
    p.retry_reply = None;
    s.dispatch(Action::ReadDesktopReply(read));
    true
}

impl ReplyRead {
    pub(crate) fn path(&self) -> String {
        format!(
            "/bots/{}/chat?before={}&history_only=true&thread={}",
            encode(&self.scope.bot),
            self.cursor.saturating_add(1),
            encode(self.scope.thread.as_deref().unwrap_or(""))
        )
    }

    // Run projection on the read worker. Only a matching reply ever reaches the UI.
    pub(crate) fn text(&self, mut page: Value) -> Option<String> {
        if page["team_read"]["tab"].as_str() != Some(self.scope.thread.as_deref().unwrap_or("")) {
            return None;
        }
        let entries = page["entries"].as_array_mut()?;
        entries.retain(|e| e["task_id"] == self.task);
        let messages = crate::presentation::dialogue(entries);
        message(&messages, &self.task).map(str::to_owned)
    }

    pub(crate) fn apply(self, s: &mut State, result: Result<Option<String>, ()>) -> bool {
        let Some(p) = &s.island_dock.companions.panel else {
            return false;
        };
        if !p.current(s)
            || !matches!(&p.page, Page::Ask(scope) if scope == &self.scope)
            || p.reply_task.as_deref() != Some(&self.task)
            || p.reply_cursor != self.cursor
            || (s.attachment_scope().as_ref() == Some(&self.scope)
                && message(&s.messages, &self.task).is_some())
        {
            return false;
        }
        let p = s.island_dock.companions.panel.as_mut().unwrap();
        match result {
            Ok(Some(text)) => {
                // This delivered turn is complete. Later notifications for the
                // same tab must not re-read it or replace the open answer.
                p.answer = Some(text);
                p.reply_task = None;
                p.retry_reply = None;
            }
            Ok(None) => return false,
            Err(()) => p.retry_reply = Some(self),
        }
        true
    }
}

pub(super) fn failure(s: &State, p: &Open, k: &Kit) -> Option<El> {
    p.retry_reply.as_ref()?;
    let retry = crate::view::compact_off("desktop-read-retry", tr("重试"), k, !s.ready, |s| {
        if s.ready
            && let Some(p) = &mut s.island_dock.companions.panel
            && let Some(read) = p.retry_reply.take()
        {
            s.dispatch(Action::ReadDesktopReply(read));
        }
    });
    Some(
        row()
            .w_full()
            .center_y()
            .gap(6.)
            .child(
                text(tr("加载失败"))
                    .min_w(0.)
                    .grow(1.)
                    .wrap_anywhere()
                    .font(font(k, 13., 500.))
                    .color(k.c.danger.fg),
            )
            .child(retry),
    )
}
