//! The owner's own Discord bot. The gateway pushes its private messages, the REST API sends the
//! replies, and each reconnect fetches what came in meanwhile.
use super::*;
use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use tokio_tungstenite::tungstenite::Message;

/// Discord takes 2,000 characters a message.
const TEXT_LIMIT: usize = 2000;
/// Private messages, whose text needs no privileged intent.
const DIRECT_MESSAGES: u64 = 1 << 12;
pub(super) const CREATE: &str = "https://discord.com/developers/applications";
pub(super) const STEPS: &[&str] = &[
    "点「打开 Discord 开发者后台」，点 New Application，起个名字，点 Create",
    "在左边点 Bot，点 Reset Token 并确认，复制令牌，贴到下面",
    "点「连接」",
];

#[derive(Clone)]
pub(super) struct Discord {
    pub(super) base: String,
    pub(super) token: String,
}
impl Discord {
    pub(super) fn new(token: &str) -> Self {
        Self {
            base: "https://discord.com/api/v10".into(),
            token: token.to_owned(),
        }
    }
    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        HTTP.request(method, format!("{}{path}", self.base))
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bot {}", self.token),
            )
            // Discord turns other agents away.
            .header(
                reqwest::header::USER_AGENT,
                "DiscordBot (https://genmubot.com, 1)",
            )
    }
    async fn call(request: reqwest::RequestBuilder) -> Result<Value, RetryErr> {
        let response = request.send().await.map_err(|_| RetryErr::status(0))?;
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.json::<Value>().await.ok();
        if !status.is_success() {
            return Err(RetryErr::with_retry_after(
                status.as_u16(),
                parse_retry_after(&headers, body.as_ref()),
            ));
        }
        Ok(body.unwrap_or(Value::Null))
    }
}

impl ExternalChannel for Discord {
    fn kind(&self) -> &'static str {
        "discord"
    }
    fn me(&self) -> BoxFuture<'_, Result<Me, ApiError>> {
        Box::pin(async move {
            // It goes in a header.
            let shaped = (50..128).contains(&self.token.len())
                && self
                    .token
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
            if !shaped {
                return Err(bad("这不是 Discord 令牌"));
            }
            let refused = || bad("Discord 没有接受这个令牌");
            let me = Self::call(self.request(Method::GET, "/users/@me"))
                .await
                .map_err(|error| token_error("Discord", error))?;
            let user = me["id"].as_str().ok_or_else(refused)?;
            let app = Self::call(self.request(Method::GET, "/oauth2/applications/@me"))
                .await
                .ok();
            let client = app
                .as_ref()
                .and_then(|app| app["id"].as_str())
                .unwrap_or(user);
            Ok(Me {
                account: user.to_owned(),
                name: me["username"].as_str().unwrap_or(user).to_owned(),
                // Discord opens a private chat only to someone who shares a server with the bot.
                open: Some(format!(
                    "https://discord.com/oauth2/authorize?client_id={client}&scope=bot&permissions=0"
                )),
            })
        })
    }
    fn text<'a>(&'a self, chat: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), u16>> {
        Box::pin(async move {
            let path = format!("/channels/{chat}/messages");
            for part in split(text, TEXT_LIMIT) {
                let body = json!({"content":part,"allowed_mentions":{"parse":[]}});
                insist(|| Self::call(self.request(Method::POST, &path).json(&body))).await?;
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
            let path = format!("/channels/{chat}/messages");
            insist(|| {
                let form = reqwest::multipart::Form::new().part(
                    "files[0]",
                    reqwest::multipart::Part::bytes(bytes.clone()).file_name(name.to_owned()),
                );
                Self::call(upload(self.request(Method::POST, &path), bytes.len()).multipart(form))
            })
            .await
            .map(|_| ())
        })
    }
    fn typing<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let path = format!("/channels/{chat}/typing");
            let _ = Self::call(self.request(Method::POST, &path).json(&json!({}))).await;
        })
    }
    fn download<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, u16>> {
        Box::pin(async move {
            // Attachments are on Discord's CDN, and nothing else is fetched.
            let ours = [
                "https://cdn.discordapp.com/",
                "https://media.discordapp.net/",
            ]
            .iter()
            .any(|host| url.starts_with(host))
                || url.starts_with(&format!("{}/", self.base));
            if !ours {
                return Err(400);
            }
            bytes_of(HTTP.get(url)).await
        })
    }
    fn missed<'a>(
        &'a self,
        chat: &'a str,
        seen: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Heard>, u16>> {
        Box::pin(async move {
            let mut found = Vec::new();
            let mut after = seen.to_owned();
            // Discord hands the hundred right after an id; a full page means there may be more.
            loop {
                let path = format!("/channels/{chat}/messages?after={after}&limit=100");
                let page = Self::call(self.request(Method::GET, &path))
                    .await
                    .map_err(|err| err.status)?;
                let page = page.as_array().map(Vec::as_slice).unwrap_or_default();
                let ids = page.iter().filter_map(|message| message["id"].as_str());
                let Some(newest) = ids.max_by_key(|id| (id.len(), *id)) else {
                    return Ok(found);
                };
                after = newest.to_owned();
                found.extend(page.iter().filter_map(heard));
                if page.len() < 100 {
                    return Ok(found);
                }
            }
        })
    }
    fn spawn_listener(&self, a: App, bot: String, id: String) -> tokio::task::JoinHandle<()> {
        tokio::spawn(listen(a, bot, id, self.clone()))
    }
    fn is_duplicate(&self, id: &str, seen: Option<&str>) -> bool {
        !newer(id, seen)
    }
    fn map_download_error(&self, _status: u16) -> AttachError {
        AttachError::Refused("文件没能下载下来，请再发一次".into())
    }
}
/// A person's private message: no server, and not the bot's own reply.
fn heard(message: &Value) -> Option<Heard> {
    if !message["guild_id"].is_null() || message["author"]["bot"] == true {
        return None;
    }
    let files = message["attachments"].as_array().into_iter().flatten();
    let id = message["id"].as_str()?.to_owned();
    let sent_at = id
        .parse::<u64>()
        .ok()
        .filter(|&sf| sf >= (1u64 << 40))
        .map(|sf| ((sf >> 22) / 1000) as i64 + 1_420_070_400);
    Some(Heard {
        chat: message["channel_id"].as_str()?.to_owned(),
        id,
        text: message["content"].as_str().unwrap_or("").to_owned(),
        files: files
            .filter_map(|file| {
                Some(Incoming {
                    name: file["filename"].as_str().unwrap_or("file").to_owned(),
                    size: file["size"].as_u64().unwrap_or(0),
                    url: file["url"].as_str()?.to_owned(),
                })
            })
            .collect(),
        sent_at,
    })
}

pub(super) async fn listen(a: App, bot: String, id: String, discord: Discord) {
    let client: Client = Arc::new(discord.clone());
    let mut wait = FIRST_WAIT;
    while serving(&a, &bot, Kind::Discord, &id) {
        if !a.accepting_work() {
            tokio::time::sleep(SPEAK_EVERY).await;
            continue;
        }
        let began = Instant::now();
        let mut retry_after = None;
        match Discord::call(discord.request(Method::GET, "/gateway/bot")).await {
            Err(RetryErr { status: 401, .. }) => return broke(&a, &id),
            Err(RetryErr {
                status: 429,
                retry_after: Some(delay),
            }) => retry_after = Some(delay),
            Ok(gateway) => {
                let limit = &gateway["session_start_limit"];
                // Each connection spends one of a daily allowance; spent, Discord resets the token.
                if limit["remaining"] == 0 {
                    let reset = limit["reset_after"].as_u64().unwrap_or(60_000);
                    tokio::time::sleep(Duration::from_millis(reset)).await;
                    continue;
                }
                let url = gateway["url"]
                    .as_str()
                    .unwrap_or("wss://gateway.discord.gg");
                let url = format!("{url}/?v=10&encoding=json");
                if session(&a, &bot, &id, &discord, &client, &url)
                    .await
                    .is_err()
                {
                    return broke(&a, &id);
                }
            }
            Err(_) => {}
        }
        if !serving(&a, &bot, Kind::Discord, &id) {
            return;
        }
        sleep_reconnect(&mut wait, began, retry_after).await;
    }
}
/// One gateway connection, until Discord hangs up or asks for a new one. Err when it refuses the
/// token or a setting this can't change.
async fn session(
    a: &App,
    bot: &str,
    id: &str,
    discord: &Discord,
    client: &Client,
    url: &str,
) -> Result<(), ()> {
    let Ok((mut socket, _)) = tokio_tungstenite::connect_async(url).await else {
        return Ok(());
    };
    // Hello names the heartbeat; identifying starts the events.
    let hello = match tokio::time::timeout(QUIET, socket.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => {
            serde_json::from_str::<Value>(text.as_str()).unwrap_or_default()
        }
        _ => return Ok(()),
    };
    let every = hello["d"]["heartbeat_interval"]
        .as_u64()
        .filter(|every| *every > 0)
        .unwrap_or(41_250);
    let identify = json!({"op":2,"d":{
        "token":discord.token,
        "intents":DIRECT_MESSAGES,
        "properties":{"os":std::env::consts::OS,"browser":"genmubot","device":"genmubot"},
    }});
    if socket
        .send(Message::text(identify.to_string()))
        .await
        .is_err()
    {
        return Ok(());
    }
    // Catching up or a file's download can outlast a heartbeat, so the socket only queues what
    // it hears and the messages are taken beside it, in order.
    let (queue, mut queued) = tokio::sync::mpsc::unbounded_channel();
    let taking = async {
        if !catch_up(a, bot, id, client).await {
            return;
        }
        while let Some(heard) = queued.recv().await {
            // Not taken: the next connection reads it from the history.
            if !hear(a, bot, id, client, heard).await {
                return;
            }
        }
    };
    let gateway = async move {
        let mut beat = tokio::time::interval(Duration::from_millis(every));
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        beat.tick().await;
        let mut sequence = Value::Null;
        // A beat Discord never answered means the connection is gone.
        let mut answered = true;
        loop {
            tokio::select! {
                biased;
                frame = tokio::time::timeout(QUIET, socket.next()) => {
                    let frame = match frame {
                        Ok(Some(Ok(frame))) => frame,
                        Ok(_) => return Ok(()),
                        Err(_) if serving(a, bot, Kind::Discord, id) => continue,
                        Err(_) => return Ok(()),
                    };
                    match frame {
                        Message::Text(text) => {
                            let Ok(payload) = serde_json::from_str::<Value>(text.as_str()) else {
                                continue;
                            };
                            if !payload["s"].is_null() {
                                sequence = payload["s"].clone();
                            }
                            match payload["op"].as_u64() {
                                Some(0) if payload["t"] == "MESSAGE_CREATE" => {
                                    if let Some(heard) = heard(&payload["d"]) {
                                        let _ = queue.send(heard);
                                    }
                                }
                                Some(1) => {
                                    let beat = json!({"op":1,"d":sequence}).to_string();
                                    let _ = socket.send(Message::text(beat)).await;
                                }
                                Some(11) => answered = true,
                                // Reconnect, or start the session over.
                                Some(7 | 9) => return Ok(()),
                                _ => {}
                            }
                        }
                        // A wrong token, or intents or a version this can't change.
                        Message::Close(Some(close))
                            if matches!(u16::from(close.code), 4004 | 4010..=4014) =>
                        {
                            return Err(());
                        }
                        Message::Close(_) => return Ok(()),
                        _ => {}
                    }
                    if !serving(a, bot, Kind::Discord, id) {
                        return Ok(());
                    }
                }
                _ = beat.tick() => {
                    if !answered {
                        return Ok(());
                    }
                    answered = false;
                    let beat = json!({"op":1,"d":sequence}).to_string();
                    if socket.send(Message::text(beat)).await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    };
    tokio::pin!(taking);
    tokio::select! {
        // What was heard before the socket closed is still taken.
        ended = gateway => {
            taking.await;
            ended
        }
        () = &mut taking => Ok(()),
    }
}
