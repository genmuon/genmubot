//! A report starts as an editable draft. Retain the owner's request and the shape
//! of the visible result, never the old result, tool inputs or attachment bytes.
use crate::model::{JsonExt, State};
use crate::theme::tr;
use crate::view::panels::{self, routines};
use rune::TextEdit;
use serde_json::Value;

pub(super) fn source<'a>(s: &'a State, answer: &Value) -> Option<&'a Value> {
    let task = answer.str_nonempty("task_id")?;
    if answer["role"] != "assistant"
        || answer["task_status"] != "completed"
        || answer["failed"] == true
        || answer["stopped"] == true
        || answer["streaming"] == true
        || answer["text"].as_str()?.trim().is_empty()
        || super::super::conversation::archived(s)
    {
        return None;
    }
    let bot = s
        .bots
        .iter()
        .find(|b| b["id"].as_str() == s.selected.as_deref())?;
    // A private tab's words must never become a shared routine.
    if !super::super::bot_details::can_manage_chat(bot)
        || !bot["special"].is_null()
        || bot["hidden"] == true
        || bot["team"].is_object()
            && s.thread.as_deref().is_some_and(|id| {
                id != crate::composition::SHARED_CHAT_THREAD && bot["team"]["main_thread"] != id
            })
    {
        return None;
    }
    let request = s
        .messages
        .iter()
        .find(|m| m["task_id"] == task && m["role"] == "user")?;
    let text = request.str_nonempty("text")?.trim();
    (s.other_author(request).is_none()
        && !text.is_empty()
        && text.len() <= 8000
        && !text.contains("[redacted]")
        && !crate::composition::protected_chat_text(text))
    .then_some(request)
}

// Keep literal examples out of the name, sources and layout. A blank line
// in their place also keeps two unrelated lines from forming a table.
fn report_lines(text: &str) -> impl Iterator<Item = &str> {
    use genmubot_widget::reply::{fence_closes, fence_opens};
    let mut fence = None;
    text.lines().map(move |line| {
        if let Some(open) = fence {
            if fence_closes(line, open) {
                fence = None;
            }
        } else if let Some(open) = fence_opens(line) {
            fence = Some(open);
        } else {
            return line;
        }
        ""
    })
}

fn sources(request: &Value, reply: &str) -> String {
    let mut names = Vec::new();
    let mut add = |name: &str| {
        let name = name.trim();
        if names.len() < 6
            && !name.is_empty()
            && name.len() <= 140
            && !name.contains(['\n', '@', '?', '#', '/', '\\'])
            && !name.contains("[redacted]")
            && !crate::composition::protected_chat_text(name)
            && !names.iter().any(|n| n == name)
        {
            names.push(name.to_owned());
        }
    };
    for name in request["mentions"]
        .list("widgets")
        .iter()
        .filter_map(|w| w["name"].as_str())
        .chain(
            request["mentions"]
                .list("plugins")
                .iter()
                .filter_map(Value::as_str),
        )
        .chain(request["reply"]["card"]["title"].as_str())
        .chain(
            request
                .list("attachments")
                .iter()
                .filter_map(|a| a["filename"].as_str()),
        )
    {
        add(name);
    }
    // A signed link can carry private values. Only use the site's name.
    for link in report_lines(reply)
        .flat_map(|line| line.split("](").skip(1))
        .take(12)
    {
        if let Some((raw, _)) = link.split_once(')')
            && let Ok(url) = url::Url::parse(raw)
            && matches!(url.scheme(), "http" | "https")
            && let Some(domain) = url.domain()
        {
            add(domain);
        }
    }
    names.join(", ")
}

fn layout(text: &str) -> String {
    let mut lines = report_lines(text).map(str::trim).peekable();
    let mut keys = Vec::new();
    let mut list = false;
    let mut table = false;
    while let Some(line) = lines.next() {
        if line.is_empty() {
            continue;
        }
        list |= ["- ", "* ", "1. "]
            .iter()
            .any(|prefix| line.starts_with(*prefix));
        let heading = line.trim_start_matches('#');
        let title = if heading.len() != line.len() && heading.starts_with(' ') {
            heading.trim()
        } else if line.contains('|')
            && lines.peek().is_some_and(|next| {
                next.contains("---")
                    && next.contains('|')
                    && next.trim_matches(['-', ':', '|', ' ']).is_empty()
            })
        {
            table = true;
            line.trim_matches('|').trim()
        } else {
            continue;
        };
        // Keep section and column titles, not dated headings, figures or links.
        if title.len() <= 140
            && !title.is_empty()
            && !title.chars().any(char::is_numeric)
            && !title.contains(['@', '/', '[', ']', '=', '$', '¥', '<', '>', '{', '}'])
            && !crate::composition::protected_chat_text(title)
            && !keys.contains(&title)
        {
            keys.push(title);
            if keys.len() == 6 {
                break;
            }
        }
    }
    let kind = tr(if table {
        "表格"
    } else if list {
        "列表"
    } else {
        "段落"
    });
    if keys.is_empty() {
        kind
    } else {
        format!("{kind} — {}", keys.join(" / "))
    }
}

pub(super) fn open(s: &mut State) {
    if !s.ready || s.busy {
        return;
    }
    let Some((menu, answer)) = super::tools_target(s) else {
        return;
    };
    let Some(request) = source(s, answer) else {
        return;
    };
    let prompt = request["text"].as_str().unwrap().trim();
    let reply = super::message_text(answer);
    let mut form = routines::RoutineForm::new(menu.scope.conversation.bot.clone(), true);
    let heading = report_lines(&reply).map(str::trim).find_map(|line| {
        let tail = line
            .strip_prefix('#')?
            .trim_start_matches('#')
            .strip_prefix(' ')?
            .trim();
        (!tail.is_empty()
            && tail.chars().count() <= 40
            && !tail.chars().any(char::is_numeric)
            && !tail.contains(['@', '/', '[', ']', '=', '$', '¥', '<', '>', '{', '}'])
            && !crate::composition::protected_chat_text(tail))
        .then_some(tail)
    });
    let title: String = heading
        .unwrap_or_else(|| prompt.lines().next().unwrap_or(prompt))
        .chars()
        .take(40)
        .collect();
    form.name = TextEdit::new(&title[..title.floor_char_boundary(100)]);
    form.prompt = TextEdit::new(prompt);
    form.report = Some(routines::ReportForm {
        sources: TextEdit::new(sources(request, &reply)),
        layout: TextEdit::new(layout(&reply)),
    });
    form.mode = routines::ScheduleMode::Weekly;
    panels::close(s);
    routines::open(s);
    s.routines.form = Some(form);
}
