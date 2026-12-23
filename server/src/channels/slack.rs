//! The owner's own Slack app. Socket Mode brings its events over a WebSocket, so nothing needs a
//! public address, and the Web API sends the replies.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

/// Slack cuts a message at 40,000 characters, and escaping can make one five times longer.
const TEXT_LIMIT: usize = 8000;
pub(super) const STEPS: &[&str] = &[
    "点「在 Slack 创建应用」，选好工作区，点 Next，再点 Create",
    "点 Install to Workspace，再点 Allow",
    "在 OAuth & Permissions 复制 Bot User OAuth Token，贴到「Bot 令牌」",
    "在 Basic Information 的 App-Level Tokens 点 Generate Token and Scopes，随便起个名字，加上 connections:write，点 Generate，复制后贴到「应用令牌」",
    "点「连接」",
];

#[derive(Clone)]
pub(super) struct Slack {
    pub(super) base: String,
    /// Sends and reads: xoxb-…
    pub(super) bot: String,
    /// Opens the socket: xapp-…
    pub(super) app: String,
}
impl Slack {
    pub(super) fn new(bot: &str, app: &str) -> Self {
        Self {
            base: "https://slack.com/api".into(),
            bot: bot.to_owned(),
            app: app.to_owned(),
        }
    }
    /// Errors carry a status (0 for no answer) plus any Retry-After delay, as for Telegram.
    async fn call(
        &self,
        token: &str,
        method: &str,
        form: &[(&str, &str)],
    ) -> Result<Value, RetryErr> {
        let response = HTTP
            .post(format!("{}/{method}", self.base))
            .bearer_auth(token)
            .form(form)
            .send()
            .await
            .map_err(|_| RetryErr::status(0))?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body: Value = match response.json().await {
            Ok(body) => body,
            Err(_) => {
                return Err(RetryErr::with_retry_after(
                    status,
                    parse_retry_after(&headers, None),
                ));
            }
        };
        if body["ok"] == true {
            return Ok(body);
        }
        let code = match body["error"].as_str() {
            Some(
                "invalid_auth" | "not_authed" | "account_inactive" | "token_revoked"
                | "token_expired",
            ) => 401,
            Some("ratelimited") => 429,
            _ if status != 200 => status,
            _ => 400,
        };
        Err(RetryErr::with_retry_after(
            code,
            parse_retry_after(&headers, Some(&body)),
        ))
    }
    /// Every page of a listing: Slack hands the next cursor for as long as there is more.
    async fn pages(&self, method: &str, form: &[(&str, &str)]) -> Result<Vec<Value>, u16> {
        let mut found = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut form = form.to_vec();
            if !cursor.is_empty() {
                form.push(("cursor", &cursor));
            }
            let mut page = self
                .call(&self.bot, method, &form)
                .await
                .map_err(|err| err.status)?;
            if let Some(messages) = page["messages"].as_array_mut() {
                found.append(messages);
            }
            match page["response_metadata"]["next_cursor"].as_str() {
                Some(next) if !next.is_empty() => cursor = next.to_owned(),
                _ => return Ok(found),
            }
        }
    }
}

impl ExternalChannel for Slack {
    fn kind(&self) -> &'static str {
        "slack"
    }
    fn me(&self) -> BoxFuture<'_, Result<Me, ApiError>> {
        Box::pin(async move {
            // They go in a header.
            let shaped = |token: &str, prefix: &str| {
                token.starts_with(prefix)
                    && token.len() < 256
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            };
            if !shaped(&self.bot, "xoxb-") || !shaped(&self.app, "xapp-") {
                return Err(bad("这不是 Slack 令牌"));
            }
            let refused = || bad("Slack 没有接受这个令牌");
            let me = self
                .call(&self.bot, "auth.test", &[])
                .await
                .map_err(|_| refused())?;
            self.call(&self.app, "apps.connections.open", &[])
                .await
                .map_err(|_| refused())?;
            let (Some(team), Some(user)) = (me["team_id"].as_str(), me["user_id"].as_str()) else {
                return Err(refused());
            };
            let app = match me["bot_id"].as_str() {
                Some(bot) => self
                    .call(&self.bot, "bots.info", &[("bot", bot)])
                    .await
                    .ok(),
                None => None,
            };
            let open = app
                .as_ref()
                .and_then(|info| info["bot"]["app_id"].as_str())
                .map(|app| format!("https://slack.com/app_redirect?app={app}&team={team}"));
            Ok(Me {
                account: format!("{team}/{user}"),
                name: me["user"].as_str().unwrap_or(user).to_owned(),
                open,
            })
        })
    }
    fn text<'a>(&'a self, chat: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), u16>> {
        Box::pin(async move {
            for (number, text) in mrkdwn_parts(text, TEXT_LIMIT).iter().enumerate() {
                // Slack takes about a message a second in one chat.
                if number > 0 {
                    tokio::time::sleep(BUSY).await;
                }
                let form = [("channel", chat), ("text", text.as_str())];
                insist(|| self.call(&self.bot, "chat.postMessage", &form)).await?;
            }
            Ok(())
        })
    }
    fn file<'a>(
        &'a self,
        chat: &'a str,
        name: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), u16>> {
        Box::pin(async move {
            let length = bytes.len().to_string();
            let ticket_form = [("filename", name), ("length", length.as_str())];
            let ticket =
                insist(|| self.call(&self.bot, "files.getUploadURLExternal", &ticket_form)).await?;
            let (Some(url), Some(file)) =
                (ticket["upload_url"].as_str(), ticket["file_id"].as_str())
            else {
                return Err(400);
            };
            insist(|| send_checked(HTTP.post(url).body(bytes.clone()))).await?;
            let files = json!([{"id":file,"title":name}]).to_string();
            let complete_form = [("files", files.as_str()), ("channel_id", chat)];
            insist(|| self.call(&self.bot, "files.completeUploadExternal", &complete_form))
                .await
                .map(|_| ())
        })
    }
    fn download<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, u16>> {
        Box::pin(async move {
            // The bot's token goes to Slack's own file host alone.
            if !url.starts_with("https://files.slack.com/")
                && !url.starts_with(&format!("{}/", self.base))
            {
                return Err(400);
            }
            bytes_of(HTTP.get(url).bearer_auth(&self.bot)).await
        })
    }
    fn missed<'a>(
        &'a self,
        chat: &'a str,
        seen: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Heard>, u16>> {
        Box::pin(async move {
            let history = "conversations.history";
            let since = [("channel", chat), ("oldest", seen), ("limit", "200")];
            let mut messages = self.pages(history, &since).await?;
            // A reply in a thread is listed under the message it answers, not in the chat, and that
            // message may be from before `seen`.
            // Known limit: one page back; a thread begun over 200 messages ago is not looked into.
            let before = [
                ("channel", chat),
                ("latest", seen),
                ("inclusive", "true"),
                ("limit", "200"),
            ];
            let before = self
                .call(&self.bot, history, &before)
                .await
                .map_err(|err| err.status)?;
            let threads: Vec<String> = messages
                .iter()
                .chain(before["messages"].as_array().into_iter().flatten())
                .filter(|message| {
                    let replied = message["latest_reply"].as_str();
                    replied.is_some_and(|reply| newer(reply, Some(seen)))
                })
                .filter_map(|message| Some(message["ts"].as_str()?.to_owned()))
                .collect();
            for thread in threads {
                let form = [
                    ("channel", chat),
                    ("ts", thread.as_str()),
                    ("oldest", seen),
                    ("limit", "200"),
                ];
                let replies = self.pages("conversations.replies", &form).await?;
                // A thread's listing opens with the message it hangs from.
                messages.extend(replies.into_iter().filter(|reply| reply["ts"] != thread));
            }
            Ok(messages
                .iter()
                .filter_map(|message| heard(message, chat))
                .collect())
        })
    }
    fn spawn_listener(&self, a: App, bot: String, id: String) -> tokio::task::JoinHandle<()> {
        tokio::spawn(listen(a, bot, id, self.clone()))
    }
    fn is_duplicate(&self, id: &str, seen: Option<&str>) -> bool {
        !newer(id, seen)
    }
}
fn parse_slack_link(after_bracket: &str) -> Option<(&str, usize)> {
    let inner = after_bracket.strip_prefix('(')?;
    let trimmed = inner.trim_start_matches([' ', '\t']);
    let lead_ws = inner.len() - trimmed.len();
    if let Some(after_lt) = trimmed.strip_prefix('<') {
        let gt = after_lt.find('>')?;
        if after_lt[..gt].contains(['\r', '\n']) {
            return None;
        }
        let target = &after_lt[..gt];
        let rest = after_lt[gt + 1..].trim_start_matches([' ', '\t']);
        if !rest.starts_with(')') {
            return None;
        }
        let mid_ws = after_lt[gt + 1..].len() - rest.len();
        return Some((target, 1 + lead_ws + 1 + gt + 1 + mid_ws + 1));
    }
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut depth = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\r' | b'\n' | b' ' | b'\t' => return None,
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&trimmed[..i], 1 + lead_ws + i + 1));
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn escape_slack_url(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for ch in url.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '|' => out.push_str("%7C"),
            _ => out.push(ch),
        }
    }
    out
}

fn push_escaped_char(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        _ => out.push(ch),
    }
}

fn find_bold_close(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' | b'\n' => return None,
            b'\\' => i += 2,
            b'`' => {
                let ticks = bytes[i..].iter().take_while(|b| **b == b'`').count();
                i += ticks;
                while i < bytes.len() {
                    if matches!(bytes[i], b'\r' | b'\n') {
                        return None;
                    }
                    let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
                    if run == ticks {
                        i += ticks;
                        break;
                    }
                    i += run.max(1);
                }
            }
            b'*' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

fn mrkdwn_inline(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() {
            out.push('\\');
            push_escaped_char(&mut out, bytes[i + 1] as char);
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|b| **b == b'`').count();
            let start = i + ticks;
            let limit = text[start..]
                .find("\n\n")
                .map_or(bytes.len(), |end| start + end);
            let mut close = start;
            let mut found = None;
            while close < limit {
                let run = bytes[close..].iter().take_while(|b| **b == b'`').count();
                if run == ticks {
                    found = Some(close + ticks);
                    break;
                }
                close += run.max(1);
            }
            if let Some(end) = found {
                out.push_str(&crate::mail::escape(&text[i..end]));
                i = end;
                continue;
            }
            out.push_str(&text[i..start]);
            i = start;
            continue;
        }
        if text[i..].starts_with("**") {
            let after = &text[i + 2..];
            if let Some(close) = find_bold_close(after).filter(|&len| len > 0) {
                out.push('*');
                out.push_str(&mrkdwn_inline(&after[..close]));
                out.push('*');
                i += 2 + close + 2;
                continue;
            }
        }
        let is_bang_link = bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[';
        if bytes[i] == b'[' || is_bang_link {
            let open = i + usize::from(is_bang_link);
            let mut j = open + 1;
            let mut bracket_depth = 1usize;
            let mut close_bracket = None;
            while j < bytes.len() {
                match bytes[j] {
                    b'\r' | b'\n' => break,
                    b'\\' => j += 2,
                    b'`' => {
                        let ticks = bytes[j..].iter().take_while(|b| **b == b'`').count();
                        j += ticks;
                        while j < bytes.len() {
                            if matches!(bytes[j], b'\r' | b'\n') {
                                break;
                            }
                            let run = bytes[j..].iter().take_while(|b| **b == b'`').count();
                            if run == ticks {
                                j += ticks;
                                break;
                            }
                            j += run.max(1);
                        }
                    }
                    b'[' => {
                        bracket_depth += 1;
                        j += 1;
                    }
                    b']' => {
                        bracket_depth -= 1;
                        if bracket_depth == 0 {
                            close_bracket = Some(j);
                            break;
                        }
                        j += 1;
                    }
                    _ => j += 1,
                }
            }
            if let Some(end_bracket) = close_bracket {
                if let Some((target, consumed)) = parse_slack_link(&text[end_bracket + 1..]) {
                    let target = target.trim();
                    let lower = target.to_ascii_lowercase();
                    if lower.starts_with("http://") || lower.starts_with("https://") {
                        let url = escape_slack_url(target);
                        let raw_label = &text[open + 1..end_bracket];
                        if raw_label.trim().is_empty() {
                            out.push('<');
                            out.push_str(&url);
                            out.push('>');
                        } else {
                            let label = mrkdwn_inline(raw_label)
                                .replace('|', "\u{00a6}")
                                .replace(['\r', '\n'], " ");
                            out.push('<');
                            out.push_str(&url);
                            out.push('|');
                            out.push_str(&label);
                            out.push('>');
                        }
                        i = end_bracket + 1 + consumed;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().expect("valid char boundary");
        push_escaped_char(&mut out, ch);
        i += ch.len_utf8();
    }
    out
}

/// The messages `text` goes out as. Markdown bold and external web links become Slack `mrkdwn`
/// outside fenced code blocks and inline code spans, and Slack's special `&`, `<`, and `>` are
/// escaped. Code blocks are found in the whole text: a message may begin inside one.
pub(super) fn mrkdwn_parts(text: &str, limit: usize) -> Vec<String> {
    use genmubot_widget::reply::{fence_closes, fence_opens};
    // Where prose turns to code and back, starting with prose.
    let mut turns = Vec::new();
    let mut fence = None;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let end = pos + line.len();
        if let Some(opened) = fence {
            if fence_closes(line, opened) {
                fence = None;
                turns.push(end);
            }
        } else if let Some(opened) = fence_opens(line) {
            fence = Some(opened);
            turns.push(pos);
        }
        pos = end;
    }
    turns.push(text.len());
    let mut start = 0;
    let parts = split(text, limit).into_iter().map(|part| {
        let end = start + part.len();
        let mut out = String::with_capacity(part.len());
        let mut from = 0;
        for (index, &to) in turns.iter().enumerate() {
            let piece = from.max(start)..to.min(end);
            from = to;
            if piece.is_empty() {
                continue;
            }
            out.push_str(&if index % 2 == 0 {
                mrkdwn_inline(&text[piece])
            } else {
                crate::mail::escape(&text[piece])
            });
        }
        start = end;
        out
    });
    parts.collect()
}

#[cfg(test)]
pub(super) fn mrkdwn(text: &str) -> String {
    mrkdwn_parts(text, usize::MAX).concat()
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}
/// A person's message: not an edit, a join or the bot's own reply.
fn heard(message: &Value, chat: &str) -> Option<Heard> {
    let person = message["type"] == "message"
        && message["bot_id"].is_null()
        && matches!(message["subtype"].as_str(), None | Some("file_share"));
    if !person {
        return None;
    }
    let files = message["files"].as_array().into_iter().flatten();
    let id = message["ts"].as_str()?.to_owned();
    let sent_at = id
        .split('.')
        .next()
        .and_then(|secs| secs.parse::<i64>().ok())
        .filter(|&ts| ts >= 1_000_000_000);
    Some(Heard {
        chat: chat.to_owned(),
        id,
        text: unescape(message["text"].as_str().unwrap_or("")),
        files: files
            .filter_map(|file| {
                Some(Incoming {
                    name: file["name"].as_str().unwrap_or("file").to_owned(),
                    size: file["size"].as_u64().unwrap_or(0),
                    url: file["url_private_download"].as_str()?.to_owned(),
                })
            })
            .collect(),
        sent_at,
    })
}
/// Slack's create-an-app page, filled in: the bot's private chat, files both ways, and Socket
/// Mode, which needs no public address.
pub(super) fn create_link(name: &str) -> String {
    // The bot's handle takes lowercase letters, digits and dashes alone.
    let handle: String = name
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
        .take(80)
        .collect();
    let manifest = json!({
        "display_information":{"name":name.chars().take(35).collect::<String>()},
        "features":{
            "app_home":{"home_tab_enabled":false,"messages_tab_enabled":true,"messages_tab_read_only_enabled":false},
            "bot_user":{"display_name":if handle.is_empty() { "genmubot" } else { &handle },"always_online":true},
        },
        "oauth_config":{"scopes":{"bot":["chat:write","files:read","files:write","im:history","users:read"]}},
        "settings":{
            "event_subscriptions":{"bot_events":["message.im"]},
            "socket_mode_enabled":true,
            "org_deploy_enabled":false,
            "token_rotation_enabled":false,
        },
    });
    let mut link =
        reqwest::Url::parse("https://api.slack.com/apps?new_app=1").expect("Slack's page");
    link.query_pairs_mut()
        .append_pair("manifest_json", &manifest.to_string());
    link.into()
}

pub(super) async fn listen(a: App, bot: String, id: String, slack: Slack) {
    let client: Client = Arc::new(slack.clone());
    let mut wait = FIRST_WAIT;
    while serving(&a, &bot, Kind::Slack, &id) {
        if !a.accepting_work() {
            tokio::time::sleep(SPEAK_EVERY).await;
            continue;
        }
        let began = Instant::now();
        let mut retry_after = None;
        match slack.call(&slack.app, "apps.connections.open", &[]).await {
            Err(RetryErr { status: 401, .. }) => return broke(&a, &id),
            Err(RetryErr {
                status: 429,
                retry_after: Some(delay),
            }) => retry_after = Some(delay),
            Ok(answer) => {
                if let Some(url) = answer["url"].as_str() {
                    session(&a, &bot, &id, &client, url).await;
                }
            }
            Err(_) => {}
        }
        if !serving(&a, &bot, Kind::Slack, &id) {
            return;
        }
        sleep_reconnect(&mut wait, began, retry_after).await;
    }
}
/// One socket, until Slack hangs up or asks for a fresh one.
async fn session(a: &App, bot: &str, id: &str, client: &Client, url: &str) {
    let Ok((mut socket, _)) = tokio_tungstenite::connect_async(url).await else {
        return;
    };
    if !catch_up(a, bot, id, client).await {
        return;
    }
    // A quiet socket gets a ping; one that stays quiet is gone.
    let mut pinged = false;
    loop {
        let frame = match tokio::time::timeout(QUIET, socket.next()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(_) => return,
            Err(_) if !pinged && serving(a, bot, Kind::Slack, id) => {
                pinged = true;
                if socket
                    .send(Message::Ping(Default::default()))
                    .await
                    .is_err()
                {
                    return;
                }
                continue;
            }
            Err(_) => return,
        };
        pinged = false;
        let Message::Text(text) = frame else {
            continue;
        };
        let Ok(envelope) = serde_json::from_str::<Value>(text.as_str()) else {
            continue;
        };
        // Unanswered, Slack sends it again.
        if let Some(envelope_id) = envelope["envelope_id"].as_str() {
            let ack = json!({"envelope_id":envelope_id}).to_string();
            if socket.send(Message::text(ack)).await.is_err() {
                return;
            }
        }
        match envelope["type"].as_str() {
            Some("disconnect") => return,
            Some("events_api") => {
                let event = &envelope["payload"]["event"];
                let private = event["channel_type"] == "im";
                if let Some(heard) = event["channel"]
                    .as_str()
                    .filter(|_| private)
                    .and_then(|chat| heard(event, chat))
                {
                    // Not taken: the next connection reads it from the history.
                    if !hear(a, bot, id, client, heard).await {
                        return;
                    }
                }
            }
            _ => {}
        }
        if !serving(a, bot, Kind::Slack, id) {
            return;
        }
    }
}
