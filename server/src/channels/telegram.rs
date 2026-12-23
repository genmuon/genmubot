//! A bot in the owner's Telegram. Genmubot has no public address, so it long-polls Telegram, and
//! only the private chat that opened the pairing link is ever heard.
use super::*;
use sha2::{Digest, Sha256};

const LONG_POLL: u64 = 30;
/// Telegram allows 4096 UTF-16 units a message.
const TEXT_LIMIT: usize = 4000;
pub(super) const PHOTO_LIMIT: usize = 1024 * 1024;
const CLAIM_EVERY: Duration = Duration::from_secs(2);
/// How long the owner has to tap Create in Telegram.
const CLAIM_ROUNDS: u32 = 300;

/// Its own client: the token is in the address, so no redirect is followed.
static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(120))
        .user_agent("genmubot/0.1")
        .build()
        .expect("Telegram HTTP client")
});

#[derive(Clone)]
pub(super) struct Api {
    pub(super) base: String,
    pub(super) token: String,
}
/// Errors are a status alone, 0 for no answer: reqwest's own text carries the URL and the token.
impl Api {
    pub(super) fn new(token: &str) -> Self {
        Self {
            base: std::env::var("GENMUBOT_TELEGRAM_API")
                .unwrap_or_else(|_| "https://api.telegram.org".into()),
            token: token.to_owned(),
        }
    }
    fn url(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.base, self.token)
    }
    async fn read(response: Result<reqwest::Response, reqwest::Error>) -> Result<Value, RetryErr> {
        let response = response.map_err(|_| RetryErr::status(0))?;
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
            Ok(body["result"].clone())
        } else {
            Err(RetryErr::with_retry_after(
                status,
                parse_retry_after(&headers, Some(&body)),
            ))
        }
    }
    async fn call(&self, method: &str, body: &Value) -> Result<Value, RetryErr> {
        Self::read(HTTP.post(self.url(method)).json(body).send().await).await
    }
    /// Telegram's chats are numbers; a link keeps them as text, like the other chats'.
    fn chat(chat: &str) -> i64 {
        chat.parse().unwrap_or(0)
    }
    pub(super) async fn answer_callback(&self, callback_id: &str, text: Option<&str>) {
        let mut body = json!({"callback_query_id": callback_id});
        if let Some(text) = text {
            body["text"] = json!(truncate_chars(text, 200));
        }
        let _ = self.call("answerCallbackQuery", &body).await;
    }
    async fn photo(&self, photo: Vec<u8>) -> Result<(), u16> {
        let form = reqwest::multipart::Form::new()
            .text(
                "photo",
                json!({"type":"static","photo":"attach://face"}).to_string(),
            )
            .part(
                "face",
                reqwest::multipart::Part::bytes(photo).file_name("face.jpg"),
            );
        let sent = HTTP
            .post(self.url("setMyProfilePhoto"))
            .multipart(form)
            .send()
            .await;
        Self::read(sent).await.map(|_| ()).map_err(|err| err.status)
    }
}

impl ExternalChannel for Api {
    fn kind(&self) -> &'static str {
        "telegram"
    }
    fn me(&self) -> BoxFuture<'_, Result<Me, ApiError>> {
        Box::pin(async move {
            // It goes in a URL path.
            let shaped = !self.token.is_empty()
                && self.token.len() < 128
                && self
                    .token
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ":_-".contains(c));
            if !shaped {
                return Err(bad("这不是 Telegram 令牌"));
            }
            let refused = || bad("Telegram 没有接受这个令牌");
            let me = self
                .call("getMe", &json!({}))
                .await
                .map_err(|_| refused())?;
            let username = me["username"].as_str().ok_or_else(refused)?;
            Ok(Me {
                account: username.to_owned(),
                name: username.to_owned(),
                open: None,
            })
        })
    }
    fn text<'a>(&'a self, chat: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), u16>> {
        Box::pin(async move {
            for part in split(text, TEXT_LIMIT) {
                let body = json!({"chat_id":Self::chat(chat),"text":part});
                insist(|| self.call("sendMessage", &body)).await?;
            }
            Ok(())
        })
    }
    fn approval<'a>(
        &'a self,
        chat: &'a str,
        text: &'a str,
        action_id: &'a str,
        lang: &'a str,
    ) -> BoxFuture<'a, Result<(), u16>> {
        Box::pin(async move {
            let parts = split(text, TEXT_LIMIT);
            if parts.is_empty() {
                return Ok(());
            }
            let approve_label = channel_locale(lang, "✅ 允许", "✅ 允許", "✅ Approve");
            let reject_label = channel_locale(lang, "❌ 拒绝", "❌ 拒絕", "❌ Reject");
            let approve_data = format!("approve:{action_id}");
            let reject_data = format!("reject:{action_id}");
            // Telegram enforces a 64-byte cap on callback_data; UUID action IDs fit cleanly (44 bytes).
            let markup = (approve_data.len() <= 64 && reject_data.len() <= 64).then(|| {
                json!({
                    "inline_keyboard": [[
                        {"text": approve_label, "callback_data": approve_data},
                        {"text": reject_label, "callback_data": reject_data},
                    ]]
                })
            });
            let last = parts.len() - 1;
            for (idx, part) in parts.into_iter().enumerate() {
                let mut body = json!({"chat_id": Self::chat(chat), "text": part});
                if idx == last {
                    if let Some(reply_markup) = &markup {
                        body["reply_markup"] = reply_markup.clone();
                    }
                }
                insist(|| self.call("sendMessage", &body)).await?;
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
            insist(|| {
                let form = reqwest::multipart::Form::new()
                    .text("chat_id", chat.to_owned())
                    .part(
                        "document",
                        reqwest::multipart::Part::bytes(bytes.clone()).file_name(name.to_owned()),
                    );
                async move {
                    let sent = HTTP
                        .post(self.url("sendDocument"))
                        .multipart(form)
                        .send()
                        .await;
                    Self::read(sent).await.map(|_| ())
                }
            })
            .await
        })
    }
    fn typing<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let body = json!({"chat_id":Self::chat(chat),"action":"typing"});
            let _ = self.call("sendChatAction", &body).await;
        })
    }
    fn download<'a>(&'a self, file_id: &'a str) -> BoxFuture<'a, Result<Vec<u8>, u16>> {
        Box::pin(async move {
            let file = self
                .call("getFile", &json!({"file_id":file_id}))
                .await
                .map_err(|err| err.status)?;
            let path = file["file_path"].as_str().ok_or(0u16)?;
            let url = format!("{}/file/bot{}/{path}", self.base, self.token);
            let response = HTTP.get(url).send().await.map_err(|_| 0u16)?;
            if !response.status().is_success() {
                return Err(response.status().as_u16());
            }
            Ok(response.bytes().await.map_err(|_| 0u16)?.to_vec())
        })
    }
    fn spawn_listener(&self, a: App, bot: String, id: String) -> tokio::task::JoinHandle<()> {
        tokio::spawn(listen(a, bot, id, self.clone()))
    }
    fn after_connect(&self) -> BoxFuture<'_, ()> {
        // A webhook left over from elsewhere would block long polling.
        Box::pin(async move {
            let _ = self.call("deleteWebhook", &json!({})).await;
        })
    }
    fn is_duplicate(&self, _id: &str, _seen: Option<&str>) -> bool {
        // Telegram's poll already hands each update once, and its numbers restart after a quiet week.
        false
    }
    fn map_download_error(&self, status: u16) -> AttachError {
        if status == 400 {
            AttachError::Refused("Telegram 只让机器人下载 20 MB 以内的文件".into())
        } else {
            AttachError::Refused("文件没能从 Telegram 下载下来，请再发一次".into())
        }
    }
}
fn parse_inline_link(after_bracket: &str) -> Option<(&str, usize)> {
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
            b'\r' | b'\n' => return None,
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((
                        trimmed[..i].trim_end_matches([' ', '\t']),
                        1 + lead_ws + i + 1,
                    ));
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn plain_inline(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() {
            out.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|b| **b == b'`').count();
            let start = i + ticks;
            let mut close = start;
            let mut found = None;
            while close < bytes.len() {
                let run = bytes[close..].iter().take_while(|b| **b == b'`').count();
                if run == ticks {
                    found = Some(close);
                    break;
                }
                close += run.max(1);
            }
            if let Some(end) = found {
                out.push_str(&line[start..end]);
                i = end + ticks;
                continue;
            }
            i += ticks;
            continue;
        }
        if line[i..].starts_with("**") || line[i..].starts_with("~~") {
            i += 2;
            continue;
        }
        let is_bang_link = bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[';
        if bytes[i] == b'[' || is_bang_link {
            let open = i + usize::from(is_bang_link);
            let mut j = open + 1;
            let mut bracket_depth = 1usize;
            let mut close_bracket = None;
            while j < bytes.len() {
                match bytes[j] {
                    b'\\' => j += 2,
                    b'`' => {
                        let ticks = bytes[j..].iter().take_while(|b| **b == b'`').count();
                        j += ticks;
                        while j < bytes.len() {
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
                if let Some((target, consumed)) = parse_inline_link(&line[end_bracket + 1..]) {
                    let clean_label = plain_inline(&line[open + 1..end_bracket]);
                    let target = target.trim();
                    let lower = target.to_ascii_lowercase();
                    if lower.starts_with("http://") || lower.starts_with("https://") {
                        if clean_label.trim().is_empty() || clean_label.trim() == target {
                            out.push_str(target);
                        } else {
                            out.push_str(&clean_label);
                            out.push_str(" (");
                            out.push_str(target);
                            out.push(')');
                        }
                    } else {
                        out.push_str(&clean_label);
                    }
                    i = end_bracket + 1 + consumed;
                    continue;
                }
            }
        }
        let ch = line[i..].chars().next().expect("valid char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Telegram shows plain text: preserve code/diff fence bodies intact, strip prose Markdown marks,
/// and render external web links `[label](https://url)` as `label (https://url)`.
pub(super) fn readable(text: &str) -> String {
    use genmubot_widget::reply::{fence_closes, fence_opens};
    let mut out = Vec::new();
    let mut fence = None;
    for raw_line in text.lines() {
        let indent = raw_line.len() - raw_line.trim_start_matches(' ').len();
        if let Some((opened, outer)) = fence {
            if fence_closes(&raw_line[indent.min(outer)..], opened) {
                fence = None;
            } else {
                out.push(raw_line.to_owned());
            }
            continue;
        }
        // In a list a block stands as far in as its item's text, and closes there too.
        let outer = if indent > 3 { indent } else { 0 };
        if let Some(opened) = fence_opens(&raw_line[outer..]) {
            fence = Some((opened, outer));
            continue;
        }
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            out.push(String::new());
            continue;
        }
        let ruler = trimmed.contains('-') && trimmed.chars().all(|c| "|-: ".contains(c));
        if ruler {
            if !trimmed.contains('|') {
                out.push(String::new());
            }
            continue;
        }
        let line = match trimmed.trim_start_matches('#').strip_prefix(' ') {
            Some(title) if trimmed.starts_with('#') => title,
            _ => trimmed,
        };
        let line = ["> ", "- ", "* ", "+ "]
            .iter()
            .find_map(|mark| line.strip_prefix(mark))
            .unwrap_or(line);
        let line = if line.starts_with('|') {
            line.split('|')
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            line.to_owned()
        };
        out.push(plain_inline(&line));
    }
    out.join("\n")
}

fn relay() -> String {
    std::env::var("GENMUBOT_TELEGRAM_RELAY")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "https://telegram.genmubot.com".into())
}
/// The relay's name for a bot made with this secret. Must match `workers/telegram/index.js`.
fn suggested_username(secret: &str) -> String {
    let hash = format!("{:x}", Sha256::digest(secret));
    format!("genmu_{}_bot", &hash[..20])
}
async fn claim(a: App, bot: String, secret: String) {
    for _ in 0..CLAIM_ROUNDS {
        if a.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(CLAIM_EVERY).await;
        let asked = HTTP
            .post(format!("{}/claim", relay()))
            .json(&json!({"secret":secret}))
            .timeout(Duration::from_secs(20))
            .send()
            .await;
        let Ok(answer) = asked else {
            continue;
        };
        if !answer.status().is_success() {
            continue;
        }
        let Ok(found) = answer.json::<Value>().await else {
            continue;
        };
        if let (Some(token), Some(owner)) = (found["token"].as_str(), found["owner"].as_i64()) {
            let body = Connect {
                token: token.to_owned(),
                app_token: String::new(),
            };
            let owner = Some(owner.to_string());
            if let Err(error) = connect(a, bot.clone(), Kind::Telegram, body, owner).await {
                eprintln!("Telegram bot {bot} could not be linked: {}", error.1);
            }
            return;
        }
    }
}
/// Opens Telegram's own create-a-bot window. The bot's token and owner arrive by themselves.
// Known limit: a username edited in that window can't be matched, so nothing connects and the owner
// taps Connect again. Finding it by owner instead needs a first chat with the manager bot.
pub(super) async fn create(State(a): State<App>, Path(bot): Path<String>) -> ApiResult {
    refuse_rooms(&a, &bot, Kind::Telegram)?;
    let closed = || bad("一键连接暂时不可用");
    let answer = HTTP
        .get(relay())
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| closed())?;
    if !answer.status().is_success() {
        return Err(closed());
    }
    let info: Value = answer.json().await.map_err(|_| closed())?;
    let manager = info["manager"].as_str().ok_or_else(closed)?;
    let name: String =
        a.db.lock()
            .unwrap()
            .query_row("SELECT name FROM bots WHERE id=?1", [&bot], |r| r.get(0))?;
    let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let mut link = reqwest::Url::parse(&format!(
        "https://t.me/newbot/{manager}/{}",
        suggested_username(&secret)
    ))
    .map_err(|_| closed())?;
    link.query_pairs_mut().append_pair("name", &name);
    tokio::spawn(claim(a, bot, secret));
    Ok(Json(json!({"link":link.as_str()})))
}
/// Telegram holds few name changes a day, so a name that already matches isn't sent.
async fn dress(api: &Api, name: &str, photo: Vec<u8>) -> Result<(), u16> {
    let me = api
        .call("getMe", &json!({}))
        .await
        .map_err(|err| err.status)?;
    if me["first_name"].as_str() != Some(name) {
        api.call("setMyName", &json!({"name":name}))
            .await
            .map_err(|err| err.status)?;
    }
    api.photo(photo).await
}
#[derive(Deserialize)]
pub(super) struct Look {
    look: String,
}
/// The client draws the picture: avatars are vectors and emoji, and Telegram takes only JPEG.
pub(super) async fn dress_up(
    State(a): State<App>,
    Path(bot): Path<String>,
    Query(Look { look }): Query<Look>,
    photo: axum::body::Bytes,
) -> ApiResult {
    if !photo.starts_with(&[0xff, 0xd8]) || look.len() > 512 {
        return Err(bad("这不是 JPEG 图片"));
    }
    let Some(api) = a
        .connectors
        .store
        .get(&Kind::Telegram.vault(&bot))
        .and_then(|entry| entry.fields.get("token").map(|token| Api::new(token)))
    else {
        return Err(bad("这个 Bot 没有连接 Telegram"));
    };
    let name: String =
        a.db.lock()
            .unwrap()
            .query_row("SELECT name FROM bots WHERE id=?1", [&bot], |r| r.get(0))?;
    dress(&api, &name, photo.to_vec())
        .await
        .map_err(|_| bad("头像和名字没能同步到 Telegram"))?;
    let c = a.db.lock().unwrap();
    c.execute(
        "UPDATE channel_links SET look=?2 WHERE bot_id=?1 AND kind='telegram'",
        params![bot, look],
    )?;
    Ok(Json(view(&a.channels, &c, &bot, Kind::Telegram)?))
}

/// The file's id stands where the other chats have an address; Telegram tells no size before the
/// download, and refuses the download itself past 20 MB.
fn attachment_of(update: &Value) -> Option<Incoming> {
    let message = &update["message"];
    let number = message["message_id"].as_i64().unwrap_or(0);
    if let Some(photo) = message["photo"].as_array().and_then(|sizes| sizes.last()) {
        return Some(Incoming {
            name: format!("photo-{number}.jpg"),
            size: 0,
            url: photo["file_id"].as_str()?.to_owned(),
        });
    }
    ["document", "video", "audio", "voice"]
        .iter()
        .find_map(|kind| {
            let file = &message[*kind];
            let name = file["file_name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| match *kind {
                    "voice" => format!("voice-{number}.ogg"),
                    other => format!("{other}-{number}"),
                });
            Some(Incoming {
                name,
                size: 0,
                url: file["file_id"].as_str()?.to_owned(),
            })
        })
}
/// A private chat's message, numbered by its update. A group's is never heard.
fn heard(update: &Value) -> Option<Heard> {
    let message = &update["message"];
    if message["chat"]["type"] != "private" {
        return None;
    }
    let text = message["text"].as_str().or(message["caption"].as_str());
    Some(Heard {
        chat: message["chat"]["id"].as_i64()?.to_string(),
        id: update["update_id"].as_i64().unwrap_or(0).to_string(),
        text: text.unwrap_or("").to_owned(),
        files: attachment_of(update).into_iter().collect(),
        sent_at: message["date"].as_i64().filter(|&ts| ts >= 1_000_000_000),
    })
}
/// An inline-button tap in a private chat.
pub(super) struct CallbackQuery {
    pub(super) id: String,
    pub(super) chat: String,
    pub(super) data: String,
}

fn callback_query(update: &Value) -> Option<CallbackQuery> {
    let cb = update.get("callback_query")?;
    let id = cb["id"].as_str()?.to_owned();
    let data = cb["data"].as_str()?.to_owned();
    let message = cb.get("message")?;
    if message["chat"]["type"] != "private" {
        return None;
    }
    let chat_id = message["chat"]["id"].as_i64()?;
    let from = cb.get("from")?;
    if from["id"].as_i64() != Some(chat_id) || from["is_bot"].as_bool() == Some(true) {
        return None;
    }
    Some(CallbackQuery {
        id,
        chat: chat_id.to_string(),
        data,
    })
}

async fn handle_callback(a: &App, bot: &str, link_id: &str, api: &Api, cb: CallbackQuery) -> bool {
    if !a.accepting_work() {
        return false;
    }
    let found = link(&a.db(), bot, Kind::Telegram);
    let Ok(Some(found)) = found else {
        return true;
    };
    if found.id != link_id {
        return true;
    }
    let Some(owner) = found.chat else {
        return true;
    };
    // Strictly ignore callbacks from any chat other than the already-paired private chat.
    if owner != cb.chat {
        return true;
    }
    let parsed = cb
        .data
        .strip_prefix("approve:")
        .map(|id| (true, id))
        .or_else(|| cb.data.strip_prefix("reject:").map(|id| (false, id)));
    let Some((approve, action_id)) = parsed.filter(|(_, id)| !id.is_empty() && id.len() <= 64)
    else {
        api.answer_callback(&cb.id, None).await;
        return true;
    };
    let reply = match approvals::decide_from_channel(
        a,
        bot,
        action_id,
        approve,
        Kind::Telegram.name(),
        None,
    )
    .await
    {
        Ok(receipt) => {
            api.answer_callback(&cb.id, Some(&receipt)).await;
            receipt
        }
        Err(reason) => {
            api.answer_callback(&cb.id, Some(&reason)).await;
            format!("⚠️ {reason}")
        }
    };
    if !a.accepting_work() {
        return false;
    }
    if api.text(&owner, &reply).await == Err(401) {
        broke(a, link_id);
        return false;
    }
    true
}

async fn process_update(
    a: &App,
    bot: &str,
    id: &str,
    api: &Api,
    client: &Client,
    update: &Value,
) -> bool {
    if let Some(heard) = heard(update) {
        hear(a, bot, id, client, heard).await
    } else if let Some(cb) = callback_query(update) {
        handle_callback(a, bot, id, api, cb).await
    } else {
        true
    }
}

pub(super) async fn listen(a: App, bot: String, id: String, api: Api) {
    let client: Client = Arc::new(api.clone());
    while !a.shutting_down.load(Ordering::SeqCst) {
        let current = link(&a.db(), &bot, Kind::Telegram);
        let current = match current {
            Ok(Some(current)) => current,
            Ok(None) => return,
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
        };
        if current.id != id {
            return;
        }
        if !a.accepting_work() {
            tokio::time::sleep(SPEAK_EVERY).await;
            continue;
        }
        // `seen` is the last update taken, strangers' included; Telegram is asked for the next.
        let seen = current.seen.and_then(|seen| seen.parse::<i64>().ok());
        let offset = seen.map_or(0, |seen| seen + 1);
        let asked = json!({"offset":offset,"timeout":LONG_POLL,"allowed_updates":["message","callback_query"]});
        match api.call("getUpdates", &asked).await {
            Ok(updates) => {
                for update in updates.as_array().into_iter().flatten() {
                    if a.shutting_down.load(Ordering::SeqCst) {
                        return;
                    }
                    if !process_update(&a, &bot, &id, &api, &client, update).await {
                        break;
                    }
                    let seen = update["update_id"].as_i64().unwrap_or(0).to_string();
                    let c = a.db.lock().unwrap();
                    // If retirement raced with handling the update, the next backend
                    // must be able to receive it again. Sends already use an idempotent ID.
                    if a.shutting_down.load(Ordering::SeqCst) {
                        return;
                    }
                    if !a.accepting_work() {
                        break;
                    }
                    let _ = c.execute(
                        "UPDATE channel_links SET seen=?2 WHERE id=?1",
                        params![id, seen],
                    );
                }
            }
            Err(RetryErr {
                status: 401 | 404, ..
            }) => return broke(&a, &id),
            Err(RetryErr {
                status: 429,
                retry_after: Some(delay),
            }) => {
                #[cfg(test)]
                let delay = delay.min(RETRY_TEST_CAP);
                tokio::time::sleep(delay).await;
            }
            Err(_) => tokio::time::sleep(Duration::from_secs(10)).await,
        }
    }
}

#[cfg(test)]
mod tests;
