//! Chats outside the app that reach a Bot: the owner's own Telegram bot, Slack app and Discord
//! bot. Each hears only the private chat that sent its pairing code, and what goes back out is
//! read off the events, so a restart loses nothing.
use super::*;
use rusqlite::OptionalExtension;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

mod discord;
mod slack;
mod telegram;
use discord::Discord;
use slack::Slack;
use telegram::Api;

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// A connected external channel client (e.g. registered at startup by an external plugin).
pub trait ExternalChannel: Send + Sync {
    fn kind(&self) -> &'static str;
    fn me(&self) -> BoxFuture<'_, Result<Me, ApiError>>;
    fn text<'a>(&'a self, chat: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), u16>>;
    fn approval<'a>(
        &'a self,
        chat: &'a str,
        text: &'a str,
        _action_id: &'a str,
        _lang: &'a str,
    ) -> BoxFuture<'a, Result<(), u16>> {
        self.text(chat, text)
    }
    fn file<'a>(
        &'a self,
        chat: &'a str,
        name: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), u16>>;
    fn typing<'a>(&'a self, _chat: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn download<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, u16>>;
    fn missed<'a>(
        &'a self,
        _chat: &'a str,
        _seen: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Heard>, u16>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn spawn_listener(&self, a: App, bot: String, id: String) -> tokio::task::JoinHandle<()>;
    fn after_connect(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn is_duplicate(&self, id: &str, seen: Option<&str>) -> bool {
        seen == Some(id)
    }
    fn map_download_error(&self, status: u16) -> AttachError {
        match status {
            401 => AttachError::Broken,
            _ => AttachError::Refused("文件没能下载下来，请再发一次".into()),
        }
    }
}

/// Descriptor and client factory for a pluggable external channel.
pub trait ChannelAdapter: Send + Sync {
    fn kind(&self) -> &'static str;
    fn create_link(&self, _bot_name: &str) -> String;
    fn setup_steps(&self) -> &'static [&'static str];
    fn uses_app_token(&self) -> bool {
        false
    }
    fn conflict_error(&self) -> &'static str;
    fn room_refused_error(&self) -> &'static str;
    fn build_client(&self, token: &str, app_token: &str) -> Arc<dyn ExternalChannel>;
    fn load_client(&self, fields: &BTreeMap<String, String>) -> Option<Arc<dyn ExternalChannel>> {
        let token = fields.get("token")?;
        let app_token = if self.uses_app_token() {
            fields.get("app_token")?.as_str()
        } else {
            ""
        };
        Some(self.build_client(token, app_token))
    }
}

struct BuiltinAdapter {
    kind: &'static str,
    create: fn(&str) -> String,
    steps: &'static [&'static str],
    app_token: bool,
    conflict: &'static str,
    room_refused: &'static str,
    build: fn(&str, &str) -> Arc<dyn ExternalChannel>,
}

impl ChannelAdapter for BuiltinAdapter {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn create_link(&self, bot_name: &str) -> String {
        (self.create)(bot_name)
    }
    fn setup_steps(&self) -> &'static [&'static str] {
        self.steps
    }
    fn uses_app_token(&self) -> bool {
        self.app_token
    }
    fn conflict_error(&self) -> &'static str {
        self.conflict
    }
    fn room_refused_error(&self) -> &'static str {
        self.room_refused
    }
    fn build_client(&self, token: &str, app_token: &str) -> Arc<dyn ExternalChannel> {
        (self.build)(token, app_token)
    }
}

/// Registry of built-in (`telegram`, `slack`, `discord`) and pluggable external channel adapters.
pub struct ChannelRegistry {
    adapters: Vec<Arc<dyn ChannelAdapter>>,
}

impl Default for ChannelRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelRegistry {
    pub fn new() -> Self {
        Self {
            adapters: vec![
                Arc::new(BuiltinAdapter {
                    kind: "telegram",
                    create: |_| String::new(),
                    steps: &[],
                    app_token: false,
                    conflict: "这个 Telegram 机器人已经连着别的 Bot",
                    room_refused: "协作不能连接 Telegram",
                    build: |token, _| Arc::new(Api::new(token)),
                }),
                Arc::new(BuiltinAdapter {
                    kind: "slack",
                    create: slack::create_link,
                    steps: slack::STEPS,
                    app_token: true,
                    conflict: "这个 Slack 应用已经连着别的 Bot",
                    room_refused: "协作不能连接 Slack",
                    build: |token, app| Arc::new(Slack::new(token, app)),
                }),
                Arc::new(BuiltinAdapter {
                    kind: "discord",
                    create: |_| discord::CREATE.to_owned(),
                    steps: discord::STEPS,
                    app_token: false,
                    conflict: "这个 Discord 机器人已经连着别的 Bot",
                    room_refused: "协作不能连接 Discord",
                    build: |token, _| Arc::new(Discord::new(token)),
                }),
            ],
        }
    }

    #[allow(dead_code)]
    pub fn register(&mut self, adapter: Arc<dyn ChannelAdapter>) {
        let kind = adapter.kind();
        if let Some(existing) = self.adapters.iter_mut().find(|item| item.kind() == kind) {
            *existing = adapter;
        } else {
            self.adapters.push(adapter);
        }
    }

    pub fn adapters(&self) -> &[Arc<dyn ChannelAdapter>] {
        &self.adapters
    }

    pub fn adapter(&self, kind: &str) -> Option<&Arc<dyn ChannelAdapter>> {
        self.adapters.iter().find(|adapter| adapter.kind() == kind)
    }

    pub fn resolve_kind(&self, kind: &str) -> Option<Kind> {
        self.adapter(kind)
            .map(|adapter| Kind::from_name(adapter.kind()))
    }

    pub fn outside(&self, request: &str) -> bool {
        self.adapters
            .iter()
            .map(|adapter| adapter.kind())
            .any(|kind| {
                let prefix = format!("{kind}:");
                request.starts_with(&prefix)
                    || request
                        .strip_prefix("action:ch:")
                        .is_some_and(|rest| rest.starts_with(&prefix))
            })
    }
}

pub const SPEAK_EVERY: Duration = Duration::from_millis(1500);
/// Telegram shows "typing…" for about five seconds, Discord for ten.
const TYPING_LASTS: Duration = Duration::from_secs(4);
/// How long a quiet socket waits before checking the link is still wanted.
pub const QUIET: Duration = Duration::from_secs(30);
pub const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(300);
/// A connection that held this long was healthy, so the next one starts without backing off.
const HELD: Duration = Duration::from_secs(60);
pub const WAITING: &str = "⏳ 有一步操作要你在 Genmubot 里批准";
const ASKED: &str = "❓ Bot 在 Genmubot 里问你一件事，等你回答";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChannelPhrase {
    Waiting = 0,
    Asked = 1,
    Failed = 2,
    FileUnavailable = 3,
    Limited = 4,
}

pub fn channel_text(lang: &str, key: ChannelPhrase) -> &'static str {
    const ROWS: [(&str, [&str; 5]); 15] = [
        (
            "zh",
            [
                WAITING,
                ASKED,
                "执行失败",
                "附件不可用，未发送。",
                "模型的额度用完了或请求太频繁，过一会儿再试",
            ],
        ),
        (
            "zh-Hant",
            [
                "⏳ 有一步操作需要你在 Genmubot 裡批准",
                "❓ Bot 在 Genmubot 裡問你一件事，等你回答",
                "執行失敗",
                "附件無法使用，未傳送。",
                "模型的額度用完了或請求太頻繁，過一會兒再試",
            ],
        ),
        (
            "en",
            [
                "⏳ An action is waiting for your approval in Genmubot",
                "❓ Your Bot asked you a question in Genmubot",
                "Failed",
                "Attachment unavailable. File not sent.",
                "The model's quota is used up or there were too many requests. Try again in a while",
            ],
        ),
        (
            "ja",
            [
                "⏳ Genmubot で承認待ちの操作があります",
                "❓ Bot が Genmubot で質問しています",
                "失敗しました",
                "添付ファイルを利用できないため、送信できませんでした。",
                "モデルの利用枠を使い切ったか、リクエストが多すぎます。しばらくしてから再試行してください",
            ],
        ),
        (
            "ko",
            [
                "⏳ Genmubot에서 승인을 기다리는 작업이 있습니다",
                "❓ Bot이 Genmubot에서 답변을 기다리고 있습니다",
                "실패했습니다",
                "첨부 파일을 사용할 수 없어 보내지 못했습니다.",
                "모델의 한도를 다 썼거나 요청이 너무 잦아요. 잠시 후 다시 시도하세요",
            ],
        ),
        (
            "de",
            [
                "⏳ Eine Aktion wartet in Genmubot auf deine Genehmigung",
                "❓ Dein Bot hat dir in Genmubot eine Frage gestellt",
                "Fehlgeschlagen",
                "Anhang nicht verfügbar. Datei nicht gesendet.",
                "Das Kontingent des Modells ist aufgebraucht oder es gab zu viele Anfragen. Versuche es später noch einmal",
            ],
        ),
        (
            "es",
            [
                "⏳ Hay una acción esperando tu aprobación en Genmubot",
                "❓ Tu Bot te hizo una pregunta en Genmubot",
                "Error",
                "Adjunto no disponible. No se envió el archivo.",
                "El límite del modelo se agotó o hubo demasiadas solicitudes. Inténtalo de nuevo en un rato",
            ],
        ),
        (
            "fr",
            [
                "⏳ Une action attend votre approbation dans Genmubot",
                "❓ Votre Bot vous a posé une question dans Genmubot",
                "Échec",
                "Pièce jointe indisponible. Fichier non envoyé.",
                "Le quota du modèle est épuisé ou il y a eu trop de requêtes. Réessayez dans un moment",
            ],
        ),
        (
            "id",
            [
                "⏳ Ada tindakan yang menunggu persetujuanmu di Genmubot",
                "❓ Bot mengajukan pertanyaan di Genmubot",
                "Gagal",
                "Lampiran tidak tersedia. File tidak terkirim.",
                "Kuota model habis atau terlalu banyak permintaan. Coba lagi nanti",
            ],
        ),
        (
            "it",
            [
                "⏳ Un'azione attende la tua approvazione in Genmubot",
                "❓ Il tuo Bot ti ha fatto una domanda in Genmubot",
                "Operazione non riuscita",
                "Allegato non disponibile. File non inviato.",
                "Il limite del modello è esaurito oppure ci sono state troppe richieste. Riprova tra un po'",
            ],
        ),
        (
            "nl",
            [
                "⏳ Een actie wacht op je goedkeuring in Genmubot",
                "❓ Je Bot heeft je een vraag gesteld in Genmubot",
                "Mislukt",
                "Bijlage niet beschikbaar. Bestand niet verzonden.",
                "Het tegoed van het model is op of er waren te veel verzoeken. Probeer het over een tijdje opnieuw",
            ],
        ),
        (
            "pl",
            [
                "⏳ Działanie czeka na Twoje zatwierdzenie w Genmubot",
                "❓ Twój Bot zadał Ci pytanie w Genmubot",
                "Niepowodzenie",
                "Załącznik niedostępny. Plik nie został wysłany.",
                "Limit modelu został wyczerpany albo było zbyt wiele żądań. Spróbuj ponownie za jakiś czas",
            ],
        ),
        (
            "pt",
            [
                "⏳ Uma ação aguarda sua aprovação no Genmubot",
                "❓ Seu Bot fez uma pergunta no Genmubot",
                "Falha",
                "Anexo indisponível. O arquivo não foi enviado.",
                "A cota do modelo acabou ou houve solicitações demais. Tente de novo daqui a pouco",
            ],
        ),
        (
            "ru",
            [
                "⏳ Действие ожидает вашего подтверждения в Genmubot",
                "❓ Бот задал вам вопрос в Genmubot",
                "Ошибка",
                "Вложение недоступно. Файл не отправлен.",
                "Лимит модели исчерпан или запросов слишком много. Повторите чуть позже",
            ],
        ),
        (
            "tr",
            [
                "⏳ Genmubot'ta onayını bekleyen bir işlem var",
                "❓ Botun Genmubot'ta sana bir soru sordu",
                "Başarısız",
                "Ek kullanılamıyor. Dosya gönderilmedi.",
                "Modelin kotası bitti veya çok fazla istek yapıldı. Biraz sonra tekrar deneyin",
            ],
        ),
    ];
    let row = ROWS
        .iter()
        .find_map(|(code, texts)| (*code == lang).then_some(texts))
        .unwrap_or(&ROWS[0].1);
    row[key as usize]
}

/// What a chat is told of a failed run. A reason without Chinese is an engine's or the server's
/// own text for its log.
fn failed_text(lang: &str, said: &str) -> String {
    let limited = crate::runner::LIMITED;
    if said.contains(limited) {
        return said.replace(limited, channel_text(lang, ChannelPhrase::Limited));
    }
    // A routine's line names the routine first.
    let (told, reason) = said.split_once("原因：").unwrap_or(("", said));
    if reason.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}')) {
        said.to_owned()
    } else if told.is_empty() {
        channel_text(lang, ChannelPhrase::Failed).to_owned()
    } else {
        told.to_owned()
    }
}

/// Why a channel did not take a token. Only its own answer can refuse one.
fn token_error(name: &str, error: RetryErr) -> ApiError {
    match error.status {
        0 => bad(format!("连不上 {name}，检查网络后再试。")),
        429 | 500..=599 => bad("上游服务暂时不可用，请稍后重试。"),
        _ => bad(format!("{name} 没有接受这个令牌")),
    }
}

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent("genmubot/0.1")
        .build()
        .expect("channel HTTP client")
});

pub fn init(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS channel_links(bot_id TEXT NOT NULL REFERENCES bots(id),kind TEXT NOT NULL,id TEXT NOT NULL,account TEXT NOT NULL,name TEXT NOT NULL,open TEXT,code TEXT,chat TEXT,seen TEXT,event_cursor INTEGER NOT NULL DEFAULT 0,error TEXT,look TEXT,PRIMARY KEY(bot_id,kind),UNIQUE(kind,account));
         CREATE TABLE IF NOT EXISTS channel_approval_messages(link_id TEXT NOT NULL,msg_id TEXT NOT NULL,action_id TEXT NOT NULL,decision TEXT NOT NULL,created_at INTEGER NOT NULL,PRIMARY KEY(link_id,msg_id));",
    )
}

pub fn approval_message_recorded(
    c: &Connection,
    link_id: &str,
    msg_id: &str,
) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM channel_approval_messages WHERE link_id=?1 AND msg_id=?2)",
        params![link_id, msg_id],
        |r| r.get(0),
    )
}

pub fn record_approval_message(
    c: &Connection,
    link_id: &str,
    msg_id: &str,
    action_id: &str,
    decision: &str,
) -> rusqlite::Result<bool> {
    Ok(c.execute(
        "INSERT OR IGNORE INTO channel_approval_messages(link_id,msg_id,action_id,decision,created_at)
         VALUES(?1,?2,?3,?4,?5)",
        params![link_id, msg_id, action_id, decision, crate::time_util::now()],
    )? == 1)
}

/// Whether a message came in from one of these chats (or a channel-approved continuation) rather than the app.
pub fn outside(a: &App, request: &str) -> bool {
    a.channels.outside(request)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    Text(String),
    Approval {
        text: String,
        action_id: String,
    },
    File {
        bot: String,
        id: String,
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelDecisionKind {
    Approve,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelDecision {
    pub kind: ChannelDecisionKind,
    pub code: Option<String>,
}

const APPROVAL_SUMMARY_MAX_CHARS: usize = 240;

fn is_valid_action_code_prefix(raw: &str) -> bool {
    (4..=36).contains(&raw.len())
        && raw.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && raw.bytes().any(|b| b.is_ascii_hexdigit())
        && !raw.starts_with('-')
        && !raw.ends_with('-')
}

/// Parses an explicit short approval/rejection command from a paired private chat.
/// Only matches exact short decision phrases (plus an optional 4..=36 hex/UUID prefix)
/// so normal conversation sentences are never hijacked.
pub fn parse_channel_approval(text: &str) -> Option<ChannelDecision> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let first = parts.next()?;
    let second = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let lower = first.to_ascii_lowercase();
    let kind = match lower.as_str() {
        "允许" | "允許" | "批准" | "同意" | "通过" | "通過" | "确认" | "確認" | "yes"
        | "approve" | "allow" => ChannelDecisionKind::Approve,
        "拒绝" | "拒絕" | "不同意" | "取消" | "no" | "reject" | "deny" | "cancel" => {
            ChannelDecisionKind::Reject
        }
        _ => return None,
    };
    let code = match second {
        None => None,
        Some(raw) if is_valid_action_code_prefix(raw) => Some(raw.to_ascii_lowercase()),
        Some(_) => return None,
    };
    Some(ChannelDecision { kind, code })
}

fn is_explicit_approval_keyword(text: &str) -> bool {
    let Some(first) = text.split_whitespace().next() else {
        return false;
    };
    matches!(
        first.to_ascii_lowercase().as_str(),
        "允许" | "允許" | "批准" | "approve" | "allow" | "拒绝" | "拒絕" | "reject" | "deny"
    )
}

pub fn short_action_code(action_id: &str) -> String {
    action_id
        .chars()
        .take(6)
        .collect::<String>()
        .to_ascii_lowercase()
}

pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    if max_chars <= 1 {
        return "…".to_owned();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn collapse_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(APPROVAL_SUMMARY_MAX_CHARS + 16));
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedSummary {
    pub text: String,
    pub was_redacted: bool,
}

fn has_url_userinfo(text: &str) -> bool {
    let mut rest = text;
    while let Some(idx) = rest.find("://") {
        let after = &rest[idx + 3..];
        let authority = after
            .split(|c: char| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '\'' | '"' | ')' | ']' | '>')
            })
            .next()
            .unwrap_or("");
        if let Some((userinfo, host)) = authority.rsplit_once('@') {
            if !userinfo.is_empty()
                && !host.is_empty()
                && (userinfo.contains(':')
                    || !matches!(userinfo.to_ascii_lowercase().as_str(), "git" | "anonymous"))
            {
                return true;
            }
        }
        rest = after;
    }
    false
}

fn has_basic_auth(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("basic ") {
        let abs = offset + pos;
        let boundary_ok = abs == 0 || !lower.as_bytes()[abs - 1].is_ascii_alphanumeric();
        let after = text[abs + 6..].trim_start_matches([' ', '\t']);
        let token = after
            .split(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ';' | ',' | ')' | ']'))
            .next()
            .unwrap_or("");
        let base64_chars = !token.is_empty()
            && token.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_')
            });
        let looks_encoded = (token.len() >= 4 && token.ends_with('='))
            || (token.len() >= 8
                && ((token.bytes().any(|b| b.is_ascii_uppercase())
                    && token.bytes().any(|b| b.is_ascii_lowercase()))
                    || token.bytes().any(|b| b.is_ascii_digit())));
        if boundary_ok && base64_chars && looks_encoded {
            return true;
        }
        offset = abs + 6;
    }
    false
}

fn has_cli_credential_flag(text: &str) -> bool {
    let tokens: Vec<String> = text
        .split_whitespace()
        .map(|t| {
            t.trim_matches(|c| matches!(c, '\'' | '"' | ';' | '&' | '|' | '(' | ')'))
                .to_owned()
        })
        .filter(|t| !t.is_empty())
        .collect();
    let has_http_client = tokens.iter().any(|t| {
        let base = t.rsplit('/').next().unwrap_or(t).to_ascii_lowercase();
        matches!(base.as_str(), "curl" | "wget" | "http" | "https")
    });
    let has_password_p_cli = tokens.iter().any(|t| {
        let base = t.rsplit('/').next().unwrap_or(t).to_ascii_lowercase();
        matches!(base.as_str(), "mysql" | "mysqldump" | "mariadb" | "sshpass")
    });
    let has_redis_cli = tokens.iter().any(|t| {
        let base = t.rsplit('/').next().unwrap_or(t).to_ascii_lowercase();
        base == "redis-cli"
    });
    for (idx, tok) in tokens.iter().enumerate() {
        let lower = tok.to_ascii_lowercase();
        if [
            "--password",
            "--passwd",
            "--api-key",
            "--apikey",
            "--client-secret",
            "--auth-token",
            "--access-token",
            "--secret",
            "--token",
            "--cookie",
        ]
        .iter()
        .any(|flag| lower == *flag || lower.starts_with(&format!("{flag}=")))
        {
            return true;
        }
        if lower == "-u" || lower == "--user" {
            let next = tokens.get(idx + 1).map(String::as_str).unwrap_or("");
            if has_http_client || next.contains(':') {
                return true;
            }
        } else if lower.starts_with("-u")
            && lower.len() > 2
            && !lower.starts_with("--")
            && (has_http_client || lower[2..].contains(':'))
        {
            return true;
        } else if let Some(val) = lower.strip_prefix("--user=") {
            if has_http_client || val.contains(':') {
                return true;
            }
        }
        if has_password_p_cli
            && (lower == "-p" || (lower.starts_with("-p") && !lower.starts_with("--")))
        {
            return true;
        }
        if has_redis_cli && (lower == "-a" || (lower.starts_with("-a") && !lower.starts_with("--")))
        {
            return true;
        }
    }
    false
}

fn looks_like_secret_text(text: &str) -> bool {
    if crate::chat_secrets::contains(text.as_bytes())
        || has_url_userinfo(text)
        || has_basic_auth(text)
        || has_cli_credential_flag(text)
    {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    [
        "bearer ",
        "authorization:",
        "x-api-key",
        "cookie:",
        "set-cookie:",
        "password=",
        "passwd=",
        "secret=",
        "api_key=",
        "apikey=",
        "api-key=",
        "access_token=",
        "refresh_token=",
        "auth_token=",
        "token=",
        "mysql_pwd=",
        "private_key=",
        "secret_key=",
        "signing_key=",
        "access_key=",
        "session_id=",
        "sessionid=",
        "_pass=",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn sanitize_summary(raw: &str, fallback: &str) -> (String, bool) {
    let cleaned = collapse_whitespace(raw);
    let redacted = !cleaned.is_empty() && looks_like_secret_text(&cleaned);
    let safe = if cleaned.is_empty() || redacted {
        let fb = collapse_whitespace(fallback);
        if fb.is_empty() || looks_like_secret_text(&fb) {
            "action".to_owned()
        } else {
            fb
        }
    } else {
        cleaned
    };
    (truncate_chars(&safe, APPROVAL_SUMMARY_MAX_CHARS), redacted)
}

/// Builds a concise, secret-free summary of a connector action (<= 240 chars) along with
/// `was_redacted` indicating whether any secret pattern had to be stripped or hidden.
/// Never exposes request bodies for arbitrary connectors, mail, SSH keys, or vault secrets.
pub fn redacted_approval_summary(
    connector: &str,
    request_json: &str,
    event_data: &Value,
) -> RedactedSummary {
    let request: Value = serde_json::from_str(request_json).unwrap_or_default();
    let connector = if !connector.is_empty() {
        connector
    } else {
        request["connector"]
            .as_str()
            .or(event_data["connector"].as_str())
            .unwrap_or("")
    };
    let method = request["method"]
        .as_str()
        .or(event_data["method"].as_str())
        .unwrap_or("");
    let raw_path = request["path"]
        .as_str()
        .or(event_data["path"].as_str())
        .unwrap_or("");
    // Strip both `?query` and `#fragment` to avoid leaking tokens carried in URLs.
    let (path, had_query_or_fragment) = match raw_path.split_once(['?', '#']) {
        Some((clean, rest)) => (clean, !rest.is_empty()),
        None => (raw_path, false),
    };
    let mut was_redacted = had_query_or_fragment && looks_like_secret_text(raw_path);
    let fallback = if connector.is_empty() {
        "action".to_owned()
    } else if !method.is_empty() {
        format!("{connector} {method}")
    } else {
        connector.to_owned()
    };

    let raw = match connector {
        approvals::permission::CONNECTOR => {
            let tool = path.trim_start_matches('/');
            let input = &request["body"]["input"];
            match tool {
                "Bash" => match input["command"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(cmd) if looks_like_secret_text(cmd) => {
                        was_redacted = true;
                        "Bash".to_owned()
                    }
                    Some(cmd) => format!("Bash: {cmd}"),
                    None => "Bash".to_owned(),
                },
                "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
                    let target = input["file_path"]
                        .as_str()
                        .or(input["notebook_path"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    match target {
                        Some(fp) if looks_like_secret_text(fp) => {
                            was_redacted = true;
                            tool.to_owned()
                        }
                        Some(fp) => format!("{tool}: {fp}"),
                        None => tool.to_owned(),
                    }
                }
                "WebFetch" => {
                    if let Some(raw_url) = input["url"].as_str() {
                        if looks_like_secret_text(raw_url) {
                            was_redacted = true;
                        }
                    }
                    let host = input["url"]
                        .as_str()
                        .and_then(|u| reqwest::Url::parse(u).ok())
                        .and_then(|u| u.host_str().map(str::to_owned))
                        .filter(|h| !h.is_empty());
                    match host {
                        Some(h) => format!("WebFetch: {h}"),
                        None => "WebFetch".to_owned(),
                    }
                }
                "Files" => match input["files"].as_array().map(Vec::len) {
                    Some(n) if n > 0 => format!("Files ({n})"),
                    _ => "Files".to_owned(),
                },
                other if !other.is_empty() => other.to_owned(),
                _ => "permission".to_owned(),
            }
        }
        bot_tools::deployment::CONNECTOR => {
            if let Some(node) = request["body"]["node"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!("{connector} {method} {path} ({node})")
            } else {
                format!("{connector} {method} {path}")
            }
        }
        crate::computer::CONNECTOR => {
            if let Some(app) = request["body"]["app"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!("{connector}: {app}")
            } else {
                format!("{connector} {method} {path}")
            }
        }
        mail::CONNECTOR => format!("{connector} {method} {path}"),
        _ => {
            if method == "TOOL" && !path.is_empty() {
                format!("{connector} {}", path.trim_start_matches('/'))
            } else if !method.is_empty() && !path.is_empty() {
                format!("{connector} {method} {path}")
            } else if !connector.is_empty() {
                connector.to_owned()
            } else {
                "action".to_owned()
            }
        }
    };
    let (text, sanitized_redacted) = sanitize_summary(&raw, &fallback);
    RedactedSummary {
        text,
        was_redacted: was_redacted || sanitized_redacted,
    }
}

pub fn channel_locale<'a>(lang: &str, zh: &'a str, zh_hant: &'a str, en: &'a str) -> &'a str {
    match lang {
        "zh" => zh,
        "zh-Hant" => zh_hant,
        "en" | "ja" | "ko" | "de" | "es" | "fr" | "id" | "it" | "nl" | "pl" | "pt" | "ru"
        | "tr" => en,
        _ => zh,
    }
}

pub fn format_approval_prompt(lang: &str, summary: &str, code: &str) -> String {
    channel_locale(
        lang,
        &format!("⏳ 需要你批准：{summary}\n回复「允许」或「拒绝」（有多条待审批时可回复「允许 {code}」/「拒绝 {code}」）。"),
        &format!("⏳ 需要你批准：{summary}\n回覆「允許」或「拒絕」（有多條待審批時可回覆「允許 {code}」/「拒絕 {code}」）。"),
        &format!("⏳ Approval needed: {summary}\nReply 'approve' or 'reject' (or 'approve {code}' / 'reject {code}')."),
    )
    .to_owned()
}

enum PendingApprovalState {
    Waiting(String),
    AppOnly,
    Resolved,
    Missing,
}

fn pending_approval_summary(
    a: &App,
    c: &Connection,
    action_id: &str,
    event_data: &Value,
) -> rusqlite::Result<PendingApprovalState> {
    let row: Option<(String, String, String, i64)> = c
        .query_row(
            "SELECT connector,request,status,expires_at FROM connector_actions WHERE id=?1",
            [action_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((connector, request, status, expires_at)) = row else {
        return Ok(PendingApprovalState::Missing);
    };
    if connector == approvals::QUESTION
        || status != "pending"
        || expires_at <= crate::time_util::now()
    {
        return Ok(PendingApprovalState::Resolved);
    }
    let request_val: Value = serde_json::from_str(&request).unwrap_or_default();
    let action_stub = json!({"connector": &connector, "request": request_val});
    if approvals::channel_inline_refused(a, &action_stub) {
        return Ok(PendingApprovalState::AppOnly);
    }
    let summary = redacted_approval_summary(&connector, &request, event_data);
    if summary.was_redacted {
        return Ok(PendingApprovalState::AppOnly);
    }
    Ok(PendingApprovalState::Waiting(summary.text))
}
pub fn latest_event(c: &Connection) -> rusqlite::Result<i64> {
    c.query_row("SELECT COALESCE(max(id),0) FROM events", [], |r| r.get(0))
}

/// Climbs same-bot continuation parents across `delegations` (`d.from_bot IS NULL`, covering
/// `bot_ask`, `background_start`, and `team_relays` report turns) and app-decided
/// `connector_actions` (`action:{id}` excluding `action:ch:*`) up to depth 16 to resolve the
/// root conversation turn that started the chain.
fn root_task_sql(task_expr: &str) -> String {
    format!(
        "(WITH RECURSIVE climb(id, bot_id, depth) AS (
             SELECT t0.id, t0.bot_id, 0 FROM tasks t0 WHERE t0.id = {task_expr}
             UNION ALL
             SELECT pt.id, climb.bot_id, climb.depth + 1
             FROM climb
             LEFT JOIN bot_messages cm ON cm.task_id = climb.id
             LEFT JOIN delegations d ON d.task_id = climb.id AND d.from_bot IS NULL
             LEFT JOIN connector_actions ca
               ON cm.request_id LIKE 'action:%'
              AND cm.request_id NOT LIKE 'action:ch:%'
              AND ca.id = substr(cm.request_id, 8)
             JOIN tasks pt
               ON pt.id = COALESCE(d.parent_task, ca.task_id)
              AND pt.bot_id = climb.bot_id
              AND pt.id <> climb.id
             WHERE climb.depth < 16
         )
         SELECT id FROM climb ORDER BY depth DESC LIMIT 1)"
    )
}

enum QuestionState {
    NotQuestion,
    Resolved,
    AppOnly,
    Inline(String),
}

fn question_items_app_only(request: &Value) -> bool {
    request
        .pointer("/body/questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|item| {
            ["secret", "command", "connector"]
                .iter()
                .any(|k| item[*k].is_string())
        })
}

fn question_is_app_only_by_id(c: &Connection, action: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM connector_actions a, json_each(a.request,'$.body.questions')
             WHERE a.id=?1
               AND (json_type(value,'$.secret') IS 'text' OR json_type(value,'$.command') IS 'text'
                    OR json_type(value,'$.connector') IS 'text')
         )",
        [action],
        |r| r.get(0),
    )
}

fn question_state(c: &Connection, action: &str) -> rusqlite::Result<QuestionState> {
    let request: Option<String> = c
        .query_row(
            "SELECT request FROM connector_actions WHERE id=?1 AND connector=?2",
            params![action, approvals::QUESTION],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = request else {
        return Ok(QuestionState::NotQuestion);
    };
    if !card_waiting(c, action)? {
        return Ok(QuestionState::Resolved);
    }
    let Ok(request) = serde_json::from_str::<Value>(&raw) else {
        return Ok(QuestionState::AppOnly);
    };
    if question_items_app_only(&request) {
        return Ok(QuestionState::AppOnly);
    }
    let mut text = Vec::new();
    for item in request
        .pointer("/body/questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        text.push(format!("❓ {}", item["question"].as_str().unwrap_or("")));
        for (number, option) in item["options"].as_array().into_iter().flatten().enumerate() {
            text.push(format!("{}. {}", number + 1, option.as_str().unwrap_or("")));
        }
    }
    Ok(QuestionState::Inline(text.join("\n")))
}
fn asked(c: &Connection, task: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM connector_actions WHERE task_id=?1 AND connector=?2)",
        params![task, approvals::QUESTION],
        |r| r.get(0),
    )
}
fn card_waiting(c: &Connection, action: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM connector_actions WHERE id=?1 AND status='pending' AND expires_at>?2)",
        params![action, crate::time_util::now()],
        |r| r.get(0),
    )
}
/// [`pending`] runs every 1.5 s for the few events since the last look. It starts from those, or
/// SQLite would look up the root of every turn the Bot ever took.
fn pending_sql() -> String {
    let root_sql = root_task_sql("t.id");
    format!(
        "SELECT e.id,e.task_id,e.kind,e.data,x.provider,
         (rm.origin IN ('routine','quiet') OR ((rm.request_id LIKE ?4 OR rm.request_id LIKE ?5) AND NOT EXISTS(SELECT 1 FROM room_runs rr WHERE rr.task_id=t.id OR rr.task_id=rm.task_id))),
         ((rm.request_id LIKE ?4 OR rm.request_id LIKE ?5) AND NOT EXISTS(SELECT 1 FROM room_runs rr WHERE rr.task_id=t.id OR rr.task_id=rm.task_id)),
         rm.request_id
         FROM events e NOT INDEXED
         CROSS JOIN tasks t ON t.id=e.task_id
         JOIN bot_messages rm ON rm.task_id={root_sql}
         JOIN task_context x ON x.task_id=t.id
         WHERE t.bot_id=?1 AND e.id>?2 AND e.id<=?3
         AND e.kind IN ('completed','failed','bot_file','connector_action')
         AND (rm.origin IN ('routine','quiet')
              OR ((rm.request_id LIKE ?4 OR rm.request_id LIKE ?5) AND NOT EXISTS(SELECT 1 FROM room_runs rr WHERE rr.task_id=t.id OR rr.task_id=rm.task_id))
              OR (?6 AND e.kind='connector_action'))
         ORDER BY e.id"
    )
}
/// What belongs in the chat called `from`: answers to its own messages, channel-approved
/// continuation runs (`action:ch:{from}:{action_id}`), same-bot continuation chains (`bot_ask` /
/// `background_start` / `team_relays` reports and app-decided approvals), and what routines found.
/// Work the owner started in the app stays there, but with `cards` a card waiting in it is still
/// announced without what it says so someone away hears the Bot is waiting on them.
pub fn pending(
    a: &App,
    c: &Connection,
    bot: &str,
    from: &str,
    after: i64,
    top: i64,
    cards: bool,
) -> rusqlite::Result<Vec<(i64, Out)>> {
    let lang = crate::settings::language(c).map_or("zh", |(code, _)| code);
    let direct_prefix = format!("{from}:%");
    let approved_prefix = format!("{}%", approvals::channel_approval_prefix(from));
    let mut q = c.prepare(&pending_sql())?;
    let rows = q
        .query_map(
            params![bot, after, top, direct_prefix, approved_prefix, cards],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, bool>(6)?,
                    r.get::<_, String>(7)?,
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for (id, task, kind, data, provider, here, channel_owned, request_id) in rows {
        let data: Value = serde_json::from_str(&data).unwrap_or_default();
        let item = match kind.as_str() {
            "connector_action" if !here => {
                let action_id = data["action_id"].as_str().unwrap_or("");
                if outside(a, &request_id) || !card_waiting(c, action_id)? {
                    None
                } else {
                    Some(Out::Text(
                        channel_text(
                            lang,
                            if data["connector"] == approvals::QUESTION {
                                ChannelPhrase::Asked
                            } else {
                                ChannelPhrase::Waiting
                            },
                        )
                        .to_owned(),
                    ))
                }
            }
            // As in the chat, the question is the bot's last word.
            "completed" if asked(c, &task)? => None,
            "completed" => bot_workbench::last_reply(c, &task, &provider)?
                .filter(|reply| reply.trim() != routines::SILENT)
                // A channel has no cards: it gets the same words as copy and export. A card
                // that could not be read goes out as written, never as silence.
                .map(|reply| genmubot_widget::reply::sendable(&reply).into_owned())
                .map(Out::Text),
            "failed" if data["routine_alert"] == false => None,
            "failed" => Some(Out::Text(format!(
                "⚠️ {}",
                failed_text(lang, data["message"].as_str().unwrap_or(""))
            ))),
            "bot_file" => Some(Out::File {
                bot: data["file"]["bot_id"].as_str().unwrap_or(bot).to_owned(),
                id: data["file"]["id"].as_str().unwrap_or("").to_owned(),
                name: data["file"]["filename"]
                    .as_str()
                    .unwrap_or("file")
                    .to_owned(),
            }),
            "connector_action" => {
                let action_id = data["action_id"].as_str().unwrap_or("");
                match question_state(c, action_id)? {
                    QuestionState::Inline(q) => Some(Out::Text(q)),
                    QuestionState::AppOnly => Some(Out::Text(
                        channel_text(lang, ChannelPhrase::Asked).to_owned(),
                    )),
                    QuestionState::Resolved => None,
                    QuestionState::NotQuestion if data["connector"] == approvals::QUESTION => None,
                    QuestionState::NotQuestion if cards && channel_owned => {
                        match pending_approval_summary(a, c, action_id, &data)? {
                            PendingApprovalState::Waiting(summary) => Some(Out::Approval {
                                text: format_approval_prompt(
                                    lang,
                                    &summary,
                                    &short_action_code(action_id),
                                ),
                                action_id: action_id.to_owned(),
                            }),
                            PendingApprovalState::Resolved => None,
                            PendingApprovalState::AppOnly | PendingApprovalState::Missing => Some(
                                Out::Text(channel_text(lang, ChannelPhrase::Waiting).to_owned()),
                            ),
                        }
                    }
                    QuestionState::NotQuestion => Some(Out::Text(
                        channel_text(lang, ChannelPhrase::Waiting).to_owned(),
                    )),
                }
            }
            _ => None,
        };
        out.extend(item.map(|item| (id, item)));
    }
    Ok(out)
}
pub fn replying(c: &Connection, bot: &str, from: &str) -> rusqlite::Result<bool> {
    let direct_prefix = format!("{from}:%");
    let approved_prefix = format!("{}%", approvals::channel_approval_prefix(from));
    let root_sql = root_task_sql("t.id");
    c.query_row(
        &format!(
            "SELECT EXISTS(
                 SELECT 1 FROM tasks t
                 JOIN bot_messages rm ON rm.task_id={root_sql}
                 WHERE t.bot_id=?1 AND t.status='running'
                   AND (rm.request_id LIKE ?2 OR rm.request_id LIKE ?3)
                   AND NOT EXISTS(SELECT 1 FROM room_runs rr WHERE rr.task_id=t.id OR rr.task_id=rm.task_id)
             )"
        ),
        params![bot, direct_prefix, approved_prefix],
        |r| r.get(0),
    )
}
/// The first wait for a chat that takes no more just now; each one after is twice as long.
pub const BUSY: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 1000 });
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);
#[doc(hidden)]
pub const RETRY_TEST_CAP: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RetryErr {
    pub status: u16,
    pub retry_after: Option<Duration>,
}

impl RetryErr {
    pub fn status(status: u16) -> Self {
        Self {
            status,
            retry_after: None,
        }
    }

    pub fn with_retry_after(status: u16, retry_after: Option<Duration>) -> Self {
        Self {
            status,
            retry_after,
        }
    }
}

fn clamp_retry_after(secs: f64) -> Option<Duration> {
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let clamped = secs.clamp(RETRY_MIN.as_secs_f64(), RETRY_MAX.as_secs_f64());
    Some(Duration::from_secs_f64(clamped))
}

/// Reads a rate-limit wait from HTTP `Retry-After` (seconds), Telegram `parameters.retry_after`,
/// or Discord `retry_after`, clamped to `1s..=60s`.
pub fn parse_retry_after(headers: &HeaderMap, body: Option<&Value>) -> Option<Duration> {
    if let Some(delay) = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<f64>().ok())
        .and_then(clamp_retry_after)
    {
        return Some(delay);
    }
    let body = body?;
    if let Some(delay) = body
        .pointer("/parameters/retry_after")
        .and_then(Value::as_f64)
        .and_then(clamp_retry_after)
    {
        return Some(delay);
    }
    body.get("retry_after")
        .and_then(Value::as_f64)
        .and_then(clamp_retry_after)
}

fn retry_delay(wait: Duration, retry_after: Option<Duration>) -> Duration {
    retry_after.map_or(wait, |after| after.min(RETRY_MAX).max(wait))
}

/// Busy, broken down or out of reach: the same request may well go through later.
fn passing(status: u16) -> bool {
    matches!(status, 0 | 429 | 500..)
}

/// One part of a long reply. A part the chat cannot take just now goes again by itself: failing
/// would send the whole reply over, the parts already there included.
pub async fn insist<T, F>(send: impl Fn() -> F) -> Result<T, u16>
where
    F: std::future::Future<Output = Result<T, RetryErr>>,
{
    let mut wait = BUSY;
    let mut retries = 0;
    loop {
        match send().await {
            Ok(sent) => return Ok(sent),
            Err(err) if passing(err.status) && retries < 4 => {
                let delay = retry_delay(wait, err.retry_after);
                #[cfg(test)]
                let delay = delay.min(RETRY_TEST_CAP);
                tokio::time::sleep(delay).await;
                wait *= 2;
                retries += 1;
            }
            Err(err) => return Err(err.status),
        }
    }
}
/// The target of a Markdown link right after its label's `]`, and the bytes it takes. A bare
/// target holds blanks only where `blanks` says so.
fn link_target(after_bracket: &str, blanks: bool) -> Option<(&str, usize)> {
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
            b' ' | b'\t' if !blanks => return None,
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
/// Where a link's label that begins at `from` closes, on the same line.
fn label_end(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut j = from;
    let mut bracket_depth = 1usize;
    while j < bytes.len() {
        match bytes[j] {
            b'\r' | b'\n' => return None,
            b'\\' => j += 2,
            b'`' => {
                let ticks = bytes[j..].iter().take_while(|b| **b == b'`').count();
                j += ticks;
                while j < bytes.len() {
                    if matches!(bytes[j], b'\r' | b'\n') {
                        return None;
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
                    return Some(j);
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// Parts of at most `limit` UTF-16 units, the way the chats count.
pub fn split(text: &str, limit: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut units = 0;
    for ch in text.chars() {
        if units + ch.len_utf16() > limit {
            parts.push(std::mem::take(&mut part));
            units = 0;
        }
        part.push(ch);
        units += ch.len_utf16();
    }
    if !part.trim().is_empty() {
        parts.push(part);
    }
    parts
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Telegram,
    Slack,
    Discord,
    External(&'static str),
}
impl Kind {
    fn from_name(name: &'static str) -> Self {
        match name {
            "telegram" => Kind::Telegram,
            "slack" => Kind::Slack,
            "discord" => Kind::Discord,
            other => Kind::External(other),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Kind::Telegram => "telegram",
            Kind::Slack => "slack",
            Kind::Discord => "discord",
            Kind::External(name) => name,
        }
    }
    fn vault(self, bot: &str) -> String {
        format!("{}:{bot}", self.name())
    }
    /// The code alone pairs a chat; Telegram's link sends it as `/start <code>`.
    fn pairs(self, text: &str, code: &str) -> bool {
        match self {
            Kind::Telegram => text.strip_prefix("/start ") == Some(code),
            _ => text.trim().eq_ignore_ascii_case(code),
        }
    }
}

type Client = Arc<dyn ExternalChannel>;

fn client_kind(client: &Client) -> Kind {
    Kind::from_name(client.kind())
}

/// What the owner sent while no socket was open. False when it couldn't be read: the socket is
/// then left alone, since one live message would move `seen` past everything missed.
async fn catch_up(a: &App, bot: &str, id: &str, client: &Client) -> bool {
    let found = link(&a.db(), bot, client_kind(client));
    let Some((chat, seen)) = found
        .ok()
        .flatten()
        .and_then(|found| Some((found.chat?, found.seen?)))
    else {
        return true;
    };
    let mut missed = match client.missed(&chat, &seen).await {
        Ok(missed) => missed,
        Err(401) => {
            broke(a, id);
            return false;
        }
        Err(_) => return false,
    };
    missed.sort_by(|a, b| (a.id.len(), &a.id).cmp(&(b.id.len(), &b.id)));
    for heard in missed {
        if !hear_incoming(a, bot, id, client, heard, false).await {
            return false;
        }
    }
    true
}
/// Who the token belongs to there.
pub struct Me {
    /// One Slack app or Discord bot answers for one Bot, or both would reply.
    pub account: String,
    pub name: String,
    /// Where the owner finds it to send the code.
    pub open: Option<String>,
}
/// The client's own limit would cut off a large file on a slow uplink at every try. This one
/// leaves room for 32 KiB a second.
fn upload(request: reqwest::RequestBuilder, size: usize) -> reqwest::RequestBuilder {
    request.timeout(Duration::from_secs(120 + size as u64 / (32 * 1024)))
}
async fn send_checked(request: reqwest::RequestBuilder) -> Result<Vec<u8>, RetryErr> {
    let response = request.send().await.map_err(|_| RetryErr::status(0))?;
    let status = response.status();
    if !status.is_success() {
        let retry_after = parse_retry_after(response.headers(), None);
        return Err(RetryErr::with_retry_after(status.as_u16(), retry_after));
    }
    Ok(response
        .bytes()
        .await
        .map_err(|_| RetryErr::status(0))?
        .to_vec())
}

async fn bytes_of(request: reqwest::RequestBuilder) -> Result<Vec<u8>, u16> {
    send_checked(request).await.map_err(|err| err.status)
}

struct Link {
    id: String,
    code: Option<String>,
    chat: Option<String>,
    seen: Option<String>,
    cursor: i64,
}
/// A deleted bot's link stays on file but goes quiet.
fn link(c: &Connection, bot: &str, kind: Kind) -> rusqlite::Result<Option<Link>> {
    c.query_row(
        "SELECT l.id,l.code,l.chat,l.seen,l.event_cursor FROM channel_links l
         LEFT JOIN bot_metadata m ON m.bot_id=l.bot_id
         WHERE l.bot_id=?1 AND l.kind=?2 AND l.error IS NULL AND m.deleted_at IS NULL",
        params![bot, kind.name()],
        |r| {
            Ok(Link {
                id: r.get(0)?,
                code: r.get(1)?,
                chat: r.get(2)?,
                seen: r.get(3)?,
                cursor: r.get(4)?,
            })
        },
    )
    .optional()
}
/// Whether this run still serves its link: not shut down, replaced, removed or broken.
pub fn serving(a: &App, bot: &str, kind: Kind, id: &str) -> bool {
    !a.shutting_down.load(Ordering::SeqCst)
        && link(&a.db.lock().unwrap(), bot, kind)
            .map_or(true, |found| found.is_some_and(|found| found.id == id))
}
pub fn broke(a: &App, id: &str) {
    let _ =
        a.db.lock()
            .unwrap()
            .execute("UPDATE channel_links SET error='token' WHERE id=?1", [id]);
}
/// Doubles after a connection that didn't hold.
pub fn backoff(wait: Duration, began: Instant) -> Duration {
    if began.elapsed() >= HELD {
        FIRST_WAIT
    } else {
        wait.clamp(FIRST_WAIT / 2, LONGEST_WAIT / 2) * 2
    }
}

pub(super) async fn sleep_reconnect(
    wait: &mut Duration,
    began: Instant,
    retry_after: Option<Duration>,
) {
    *wait = backoff(*wait, began);
    let delay = retry_after.map_or(*wait, |d| (*wait).max(d));
    #[cfg(test)]
    let delay = delay.min(RETRY_TEST_CAP);
    tokio::time::sleep(delay).await;
}
/// Message ids there grow with time; a longer one is later.
fn newer(id: &str, seen: Option<&str>) -> bool {
    seen.is_none_or(|seen| (id.len(), id) > (seen.len(), seen))
}

/// A person's message in a private chat there.
pub struct Heard {
    pub chat: String,
    pub id: String,
    pub text: String,
    pub files: Vec<Incoming>,
    /// Unix timestamp (seconds) when the message was created, when supplied by the platform.
    pub sent_at: Option<i64>,
}
pub struct Incoming {
    pub name: String,
    pub size: u64,
    pub url: String,
}
/// The owner's messages, each once and in order: a reconnect's catch-up and a redelivered event
/// both stop at `seen`. Before pairing only the code is listened for. False when the backend
/// can't take it now: the connection ends there, and the next one catches up from `seen`.
async fn hear(a: &App, bot: &str, link_id: &str, client: &Client, heard: Heard) -> bool {
    hear_incoming(a, bot, link_id, client, heard, true).await
}

pub async fn hear_external(
    a: &App,
    bot: &str,
    link_id: &str,
    ch: &Arc<dyn ExternalChannel>,
    heard: Heard,
) -> bool {
    hear(a, bot, link_id, ch, heard).await
}

async fn hear_incoming(
    a: &App,
    bot: &str,
    link_id: &str,
    client: &Client,
    heard: Heard,
    allow_bare_approval: bool,
) -> bool {
    if !a.accepting_work() {
        return false;
    }
    let kind = client_kind(client);
    let found = link(&a.db(), bot, kind);
    let Ok(Some(found)) = found else {
        return true;
    };
    if found.id != link_id {
        return true;
    }
    let Some(owner) = found.chat else {
        // Only the owner is shown the code, so whoever sends it is them.
        let claimed = found
            .code
            .is_some_and(|code| kind.pairs(&heard.text, &code))
            && a.db
                .lock()
                .unwrap()
                .execute(
                    "UPDATE channel_links SET chat=?2,code=NULL,seen=?3 WHERE id=?1 AND chat IS NULL",
                    params![link_id, heard.chat, heard.id],
                )
                .is_ok_and(|n| n == 1);
        if claimed && client.text(&heard.chat, "✅").await == Err(401) {
            broke(a, link_id);
            return false;
        }
        return true;
    };
    if owner != heard.chat || client.is_duplicate(&heard.id, found.seen.as_deref()) {
        return true;
    }
    let mark_seen = || {
        let c = a.db();
        if !a.accepting_work() {
            return false;
        }
        let _ = c.execute(
            "UPDATE channel_links SET seen=?2 WHERE id=?1",
            params![link_id, heard.id],
        );
        true
    };
    // Persisted message-id idempotency: if this message was already processed as a channel
    // approval before a crash/retirement/HTTP error prevented `seen` from advancing, never
    // replay it against a newly created action or forward it as a new chat message.
    if approval_message_recorded(&a.db(), link_id, &heard.id).unwrap_or(false) {
        return mark_seen();
    }
    // Opening the link again, or a made bot's first Start.
    if kind == Kind::Telegram && heard.text.starts_with("/start") {
        let _ = client.text(&owner, "✅").await;
        return true;
    }
    let Ok(main) = a.hooks.policy().central_main_thread(a, bot) else {
        return false;
    };
    let thread = inbound_tab(a, &a.db(), bot, main);
    // Inline approval / rejection from the already-paired private chat on personal bots only.
    // Suppress bare un-coded decision words only when there is unambiguously one chat-answerable
    // (non-secret, non-command) open question on this bot/thread so the reply answers it.
    if heard.files.is_empty() && !a.hooks.policy().shared(a) {
        let suppress_for_question = parse_channel_approval(&heard.text).is_some_and(|decision| {
            decision.code.is_none() && {
                let c = a.db();
                approvals::workbench_questions(&c, bot, &thread, None)
                    .and_then(|open| {
                        let mut answerable = 0usize;
                        for (qid, _) in open {
                            if !question_is_app_only_by_id(&c, &qid)? {
                                answerable += 1;
                            }
                        }
                        Ok(answerable == 1)
                    })
                    .unwrap_or(false)
            }
        });
        if !suppress_for_question {
            match try_channel_approval(
                a,
                bot,
                link_id,
                client,
                &owner,
                &heard.id,
                &heard.text,
                heard.sent_at,
                allow_bare_approval,
            )
            .await
            {
                ChannelApprovalOutcome::Handled => {
                    return mark_seen();
                }
                ChannelApprovalOutcome::Broken => return false,
                ChannelApprovalOutcome::NotHandled => {}
            }
        }
    }
    let request = format!("{}:{}", kind.name(), heard.id);
    let mut files = Vec::new();
    let mut refused = None;
    for (number, file) in heard.files.into_iter().enumerate() {
        // Telegram has a single attachment. Its upload key already matches the message key.
        let upload_request = if kind == Kind::Telegram {
            request.clone()
        } else {
            format!("{request}:{number}")
        };
        match attach(a, bot, client, &upload_request, &thread, file).await {
            Ok(id) => files.push(id),
            Err(AttachError::Broken) => {
                discard_attachments(a, bot, files).await;
                broke(a, link_id);
                return false;
            }
            Err(AttachError::Refused(reason)) => {
                refused = Some(reason);
                break;
            }
        }
    }
    if refused.is_none() && (!heard.text.trim().is_empty() || !files.is_empty()) {
        // Same path as typing in the app: steers a running reply and answers an open question.
        let sent = serde_json::from_value(json!({
            "content":heard.text,
            "request_id":request,
            "attachment_ids":files,
            "thread":thread,
        }));
        if let Ok(sent) = sent {
            let sent = bot_workbench::send(State(a.clone()), Path(bot.to_owned()), Json(sent));
            refused = sent.await.err().map(|error| error.1);
        }
    }
    // A backend retiring mid-message leaves it for the next one to hear again.
    if !a.accepting_work() {
        return false;
    }
    if let Some(reason) = refused {
        // The files that did arrive have no message to go in, and would fill the composer.
        discard_attachments(a, bot, files).await;
        if client.text(&owner, &format!("⚠️ {reason}")).await == Err(401) {
            broke(a, link_id);
            return false;
        }
    }
    mark_seen()
}

async fn discard_attachments(a: &App, bot: &str, files: Vec<String>) {
    for file in files {
        let _ = attachments::delete(
            State(a.clone()),
            Path((bot.to_owned(), file)),
            HeaderMap::new(),
        )
        .await;
    }
}

enum ChannelApprovalOutcome {
    NotHandled,
    Handled,
    Broken,
}

struct PendingActionItem {
    id: String,
    summary: String,
    created_at: i64,
    inline_refused: bool,
}

/// Where a channel message goes: the tab of the Bot's newest open question, in the main
/// conversation or in an open tab a routine has run in (a check's own, `routines::scheduler`),
/// else `main`. Every question in such a tab counts, a follow-up asked after a channel reply too,
/// also once the routine is deleted. So a reply answers the question sent last, as when checks
/// asked in the main conversation and each question replaced the one before, and the
/// open-question guard in `hear_incoming` keeps a bare "yes" meant for it from approving a card.
/// A Team Bot's messages always go to `main`.
fn inbound_tab(a: &App, c: &Connection, bot: &str, main: String) -> String {
    if a.hooks.policy().shared(a) {
        return main;
    }
    let newest = c
        .query_row(
            &format!(
                "SELECT q.tab FROM (
                     SELECT {} AS tab,a.created_at,a.rowid AS n FROM connector_actions a
                     WHERE a.bot_id=?1 AND a.connector=?2 AND a.status='pending'
                       AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.task_id=a.task_id AND d.from_bot IS NOT NULL)
                       AND NOT EXISTS(
                           SELECT 1 FROM json_each(a.request,'$.body.questions')
                           WHERE json_type(value,'$.secret') IS 'text'
                              OR json_type(value,'$.command') IS 'text'
                              OR json_type(value,'$.connector') IS 'text'
                       )
                 ) q
                 WHERE q.tab=?3 OR (EXISTS(SELECT 1 FROM thread_tasks tt JOIN bot_messages m ON m.task_id=tt.task_id
                                           WHERE tt.thread_id=q.tab AND m.request_id LIKE 'routine:%')
                     AND NOT EXISTS(SELECT 1 FROM closed_bot_threads th WHERE th.thread_id=q.tab))
                 ORDER BY q.created_at DESC,q.n DESC LIMIT 1",
                bot_workbench::thread_sql("a.task_id"),
            ),
            params![bot, approvals::QUESTION, main],
            |r| r.get(0),
        )
        .optional();
    newest.ok().flatten().unwrap_or(main)
}

fn pending_approvals_for_channel(
    a: &App,
    c: &Connection,
    bot: &str,
    channel_kind: &str,
    link_id: &str,
) -> rusqlite::Result<Vec<PendingActionItem>> {
    let direct_prefix = format!("{channel_kind}:%");
    let approved_prefix = format!("{}%", approvals::channel_approval_prefix(channel_kind));
    let root_sql = root_task_sql("a.task_id");
    let sql = format!(
        "SELECT a.id,a.connector,a.request,COALESCE(CAST(strftime('%s',a.created_at) AS INTEGER),0)
         FROM connector_actions a
         JOIN bot_messages rm ON rm.task_id={root_sql}
         WHERE a.bot_id=?1
           AND a.status='pending'
           AND a.expires_at>?2
           AND a.connector<>?3
           AND (rm.request_id LIKE ?4 OR rm.request_id LIKE ?5)
           AND NOT EXISTS(SELECT 1 FROM room_runs rr WHERE rr.task_id=a.task_id OR rr.task_id=rm.task_id)
           AND EXISTS(
               SELECT 1 FROM events e
               JOIN channel_links l
                 ON l.id=?6 AND l.bot_id=a.bot_id AND l.kind=?7
                    AND l.error IS NULL AND l.chat IS NOT NULL
               WHERE e.task_id=a.task_id
                 AND e.kind='connector_action'
                 AND json_extract(e.data,'$.action_id')=a.id
                 AND e.id <= l.event_cursor
           )
         ORDER BY a.created_at DESC,a.id DESC"
    );
    let mut q = c.prepare(&sql)?;
    let rows = q
        .query_map(
            params![
                bot,
                crate::time_util::now(),
                approvals::QUESTION,
                direct_prefix,
                approved_prefix,
                link_id,
                channel_kind,
            ],
            |r| {
                let id: String = r.get(0)?;
                let connector: String = r.get(1)?;
                let request: String = r.get(2)?;
                let created_at: i64 = r.get(3)?;
                let request_val: Value = serde_json::from_str(&request).unwrap_or_default();
                let action_stub = json!({"connector": &connector, "request": request_val});
                let summary = redacted_approval_summary(&connector, &request, &Value::Null);
                let inline_refused =
                    summary.was_redacted || approvals::channel_inline_refused(a, &action_stub);
                Ok(PendingActionItem {
                    id,
                    summary: summary.text,
                    created_at,
                    inline_refused,
                })
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn non_pending_action_matches_prefix(
    c: &Connection,
    bot: &str,
    channel_kind: &str,
    prefix: &str,
) -> rusqlite::Result<bool> {
    let direct_prefix = format!("{channel_kind}:%");
    let approved_prefix = format!("{}%", approvals::channel_approval_prefix(channel_kind));
    let id_like = format!("{}%", prefix.to_ascii_lowercase());
    let root_sql = root_task_sql("a.task_id");
    c.query_row(
        &format!(
            "SELECT EXISTS(
                 SELECT 1 FROM connector_actions a
                 JOIN bot_messages rm ON rm.task_id={root_sql}
                 WHERE a.bot_id=?1
                   AND a.connector<>?2
                   AND (a.status<>'pending' OR a.expires_at<=?3)
                   AND (rm.request_id LIKE ?4 OR rm.request_id LIKE ?5)
                   AND NOT EXISTS(SELECT 1 FROM room_runs rr WHERE rr.task_id=a.task_id OR rr.task_id=rm.task_id)
                   AND LOWER(a.id) LIKE ?6
                 LIMIT 1
             )"
        ),
        params![
            bot,
            approvals::QUESTION,
            crate::time_util::now(),
            direct_prefix,
            approved_prefix,
            id_like,
        ],
        |r| r.get(0),
    )
}

fn latest_bot_event_was_action_decision(
    c: &Connection,
    bot: &str,
    channel_kind: &str,
) -> rusqlite::Result<bool> {
    let direct_prefix = format!("{channel_kind}:%");
    let approved_prefix = format!("{}%", approvals::channel_approval_prefix(channel_kind));
    let root_sql = root_task_sql("t.id");
    c.query_row(
        &format!(
            "SELECT EXISTS(
                 SELECT 1 FROM events e
                 JOIN tasks t ON t.id=e.task_id
                 JOIN bot_messages rm ON rm.task_id={root_sql}
                 JOIN connector_actions ca ON ca.id=json_extract(e.data,'$.action_id')
                 WHERE t.bot_id=?1
                   AND (rm.request_id LIKE ?2 OR rm.request_id LIKE ?3)
                   AND NOT EXISTS(SELECT 1 FROM room_runs rr WHERE rr.task_id=t.id OR rr.task_id=rm.task_id)
                   AND ca.connector<>?4
                   AND e.kind IN ('connector_action_started','connector_action_finished')
                   AND COALESCE(json_extract(e.data,'$.automatic'),0)=0
                   AND COALESCE(json_extract(e.data,'$.status'),'')<>'answered'
                   AND e.created_at >= strftime('%Y-%m-%dT%H:%M:%fZ','now','-60 seconds')
                   AND NOT EXISTS(
                       SELECT 1 FROM events e2
                       JOIN tasks t2 ON t2.id=e2.task_id
                       WHERE t2.bot_id=?1 AND e2.id > e.id AND e2.kind IN ('completed','failed','stopped')
                   )
             )"
        ),
        params![bot, direct_prefix, approved_prefix, approvals::QUESTION],
        |r| r.get(0),
    )
}

fn format_disambiguation_list(
    lang: &str,
    items: &[PendingActionItem],
    ambiguous_prefix: Option<&str>,
) -> String {
    let shown = &items[..items.len().min(5)];
    let mut code_len = 6usize;
    if shown.len() > 1 {
        let prefixes: std::collections::HashSet<String> = shown
            .iter()
            .map(|item| {
                item.id
                    .chars()
                    .take(6)
                    .collect::<String>()
                    .to_ascii_lowercase()
            })
            .collect();
        if prefixes.len() < shown.len() {
            code_len = 10;
        }
    }
    let mut lines: Vec<String> = shown
        .iter()
        .map(|item| {
            let code: String = item
                .id
                .chars()
                .take(code_len)
                .collect::<String>()
                .to_ascii_lowercase();
            format!("• {code} — {}", truncate_chars(&item.summary, 80))
        })
        .collect();
    if items.len() > shown.len() {
        let more = items.len() - shown.len();
        lines.push(
            channel_locale(
                lang,
                &format!("… 以及另外 {more} 条（请在 Genmubot 中查看全部）"),
                &format!("… 以及另外 {more} 筆（請在 Genmubot 中查看全部）"),
                &format!("… and {more} more (view all in Genmubot)"),
            )
            .to_owned(),
        );
    }
    let list = lines.join("\n");
    let example_code: String = shown[0]
        .id
        .chars()
        .take(code_len)
        .collect::<String>()
        .to_ascii_lowercase();
    match ambiguous_prefix {
        Some(prefix) => channel_locale(
            lang,
            &format!("编号「{prefix}」匹配到多条待审批操作，请提供更长编号：\n{list}\n回复「允许 {example_code}」或「拒绝 {example_code}」。"),
            &format!("編號「{prefix}」符合多筆待審批操作，請提供更長編號：\n{list}\n回覆「允許 {example_code}」或「拒絕 {example_code}」。"),
            &format!("Code '{prefix}' matches multiple pending approvals. Please specify a longer prefix:\n{list}\nReply 'approve {example_code}' or 'reject {example_code}'."),
        )
        .to_owned(),
        None => channel_locale(
            lang,
            &format!("当前有 {} 条待批准操作，请指定编号：\n{list}\n回复「允许 {example_code}」或「拒绝 {example_code}」。", items.len()),
            &format!("目前有 {} 筆待批准操作，請指定編號：\n{list}\n回覆「允許 {example_code}」或「拒絕 {example_code}」。", items.len()),
            &format!("There are {} pending approvals. Please specify which one:\n{list}\nReply 'approve {example_code}' or 'reject {example_code}'.", items.len()),
        )
        .to_owned(),
    }
}

async fn send_channel_notice(
    a: &App,
    link_id: &str,
    client: &Client,
    owner: &str,
    text: &str,
) -> ChannelApprovalOutcome {
    // Notices are plain text (including command summaries) and must not be stripped by `readable`.
    let sent = client.text(owner, text).await;
    if sent == Err(401) {
        broke(a, link_id);
        ChannelApprovalOutcome::Broken
    } else {
        ChannelApprovalOutcome::Handled
    }
}

#[allow(clippy::too_many_arguments)]
async fn try_channel_approval(
    a: &App,
    bot: &str,
    link_id: &str,
    client: &Client,
    owner: &str,
    msg_id: &str,
    text: &str,
    sent_at: Option<i64>,
    allow_bare_approval: bool,
) -> ChannelApprovalOutcome {
    let Some(decision) = parse_channel_approval(text) else {
        return ChannelApprovalOutcome::NotHandled;
    };
    // Never apply bare-text approvals (without an explicit action-code ID) during catch-up.
    if decision.code.is_none() && !allow_bare_approval {
        return ChannelApprovalOutcome::NotHandled;
    }
    let channel_kind = client.kind();
    enum Resolution {
        NotHandled,
        Notice(String),
        Execute(String),
    }
    let resolution = {
        let c = a.db();
        let lang = crate::settings::language(&c).map_or("zh", |(code, _)| code);
        let Ok(all_pending) = pending_approvals_for_channel(a, &c, bot, channel_kind, link_id)
        else {
            return ChannelApprovalOutcome::NotHandled;
        };
        let (refused, mut approvable): (Vec<PendingActionItem>, Vec<PendingActionItem>) =
            all_pending
                .into_iter()
                .partition(|item| item.inline_refused);
        // Never apply bare-text approvals to actions created AFTER the incoming message timestamp.
        if decision.code.is_none() {
            if let Some(msg_ts) = sent_at {
                approvable.retain(|item| item.created_at <= msg_ts);
            }
        }
        let already_handled = || {
            channel_locale(
                lang,
                "该操作已处理，无需重复操作",
                "該操作已處理，無需重複操作",
                "This action has already been handled.",
            )
            .to_owned()
        };
        let app_only = || {
            channel_locale(
                lang,
                "该操作需要在 Genmubot 中审核批准",
                "該操作需要在 Genmubot 中審核批准",
                "This action requires review and approval in Genmubot.",
            )
            .to_owned()
        };
        match decision.code.as_deref() {
            Some(prefix) => {
                let matches: Vec<PendingActionItem> = approvable
                    .into_iter()
                    .filter(|item| item.id.to_ascii_lowercase().starts_with(prefix))
                    .collect();
                match matches.as_slice() {
                    [] if refused
                        .iter()
                        .any(|item| item.id.to_ascii_lowercase().starts_with(prefix)) =>
                    {
                        Resolution::Notice(app_only())
                    }
                    [] if non_pending_action_matches_prefix(&c, bot, channel_kind, prefix)
                        .unwrap_or(false) =>
                    {
                        Resolution::Notice(already_handled())
                    }
                    [] => Resolution::Notice(
                        channel_locale(
                            lang,
                            &format!("没找到编号 {prefix} 对应的待批准操作"),
                            &format!("沒找到編號 {prefix} 對應的待批准操作"),
                            &format!("No pending approval found matching '{prefix}'."),
                        )
                        .to_owned(),
                    ),
                    [only] => Resolution::Execute(only.id.clone()),
                    _ => {
                        Resolution::Notice(format_disambiguation_list(lang, &matches, Some(prefix)))
                    }
                }
            }
            None => match approvable.as_slice() {
                [] if !refused.is_empty() && is_explicit_approval_keyword(text) => {
                    Resolution::Notice(app_only())
                }
                [] if is_explicit_approval_keyword(text)
                    && latest_bot_event_was_action_decision(&c, bot, channel_kind)
                        .unwrap_or(false) =>
                {
                    Resolution::Notice(already_handled())
                }
                [] => Resolution::NotHandled,
                [only] => Resolution::Execute(only.id.clone()),
                _ => Resolution::Notice(format_disambiguation_list(lang, &approvable, None)),
            },
        }
    };
    match resolution {
        Resolution::NotHandled => ChannelApprovalOutcome::NotHandled,
        Resolution::Notice(msg) => {
            if !a.accepting_work() {
                return ChannelApprovalOutcome::Broken;
            }
            let _ = record_approval_message(&a.db(), link_id, msg_id, "", "notice");
            send_channel_notice(a, link_id, client, owner, &msg).await
        }
        Resolution::Execute(action_id) => {
            if !a.accepting_work() {
                return ChannelApprovalOutcome::Broken;
            }
            let approve = decision.kind == ChannelDecisionKind::Approve;
            let reply = match approvals::decide_from_channel(
                a,
                bot,
                &action_id,
                approve,
                channel_kind,
                Some((link_id, msg_id)),
            )
            .await
            {
                Ok(receipt) => receipt,
                Err(reason) => format!("⚠️ {reason}"),
            };
            if !a.accepting_work() {
                return ChannelApprovalOutcome::Broken;
            }
            send_channel_notice(a, link_id, client, owner, &reply).await
        }
    }
}
pub enum AttachError {
    Refused(String),
    Broken,
}
async fn attach(
    a: &App,
    bot: &str,
    client: &Client,
    request: &str,
    thread: &str,
    file: Incoming,
) -> Result<String, AttachError> {
    if file.size > attachments::FILE_LIMIT as u64 {
        return Err(AttachError::Refused(
            "超过 25 MiB 的文件不能发进聊天".into(),
        ));
    }
    let bytes = client
        .download(&file.url)
        .await
        .map_err(|status| client.map_download_error(status))?;
    // A Telegram retry must match the name recorded before the channel migration.
    let name = if client_kind(client) == Kind::Telegram
        && attachments::validate_name(&file.name).is_ok()
    {
        file.name
    } else {
        file_name(&file.name)
    };
    let upload =
        serde_json::from_value(json!({"filename":name,"request_id":request,"thread":thread}))
            .map_err(|e| AttachError::Refused(e.to_string()))?;
    let saved = attachments::upload(
        State(a.clone()),
        Path(bot.to_owned()),
        Query(upload),
        bytes.into(),
    )
    .await
    .map_err(|e| AttachError::Refused(e.1))?;
    Ok(saved.0["id"].as_str().unwrap_or("").to_owned())
}
/// The app takes a bare name of at most 255 bytes.
fn file_name(name: &str) -> String {
    let mut kept = String::new();
    for ch in name.chars() {
        let ch = if ch.is_control() || ch == '/' || ch == '\\' {
            '_'
        } else {
            ch
        };
        if kept.len() + ch.len_utf8() > 200 {
            break;
        }
        kept.push(ch);
    }
    match kept.trim() {
        "" | "." | ".." => "file".into(),
        _ => kept,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Delivery {
    Done,
    Retry,
    Broken,
}
/// What the sender of one link remembers between looks.
#[derive(Default)]
struct Speaker {
    typed: Option<Instant>,
    /// The event everything waits behind, and since when.
    stuck: Option<(i64, Instant)>,
}
/// How long one event may hold up the rest of a chat that takes other messages. Each look in
/// that time sends the parts before a failing one again, so it is a few looks and no more.
const GIVE_UP: Duration = Duration::from_secs(60);
/// A chat refusal is final, or one blocked chat would stall the queue; 401 breaks the link.
async fn deliver(a: &App, client: &Client, chat: &str, item: Out) -> Delivery {
    let sent = match item {
        Out::Text(text) if client_kind(client) == Kind::Telegram => {
            client.text(chat, &telegram::readable(&text)).await
        }
        Out::Text(text) => client.text(chat, &text).await,
        Out::Approval { text, action_id } => {
            let lang =
                crate::settings::language(&a.db.lock().unwrap()).map_or("zh", |(code, _)| code);
            client.approval(chat, &text, &action_id, lang).await
        }
        Out::File { bot, id, name } => {
            let sent = match attachments::bytes(a, &bot, &id).await {
                Ok(bytes) => client.file(chat, &name, bytes).await,
                Err(_) => Err(404),
            };
            match sent {
                // Too large for this chat, say: the owner hears that a file is missing.
                Err(status) if status != 401 && !passing(status) => {
                    let lang = crate::settings::language(&a.db.lock().unwrap())
                        .map_or("zh", |(code, _)| code);
                    client
                        .text(chat, channel_text(lang, ChannelPhrase::FileUnavailable))
                        .await
                }
                sent => sent,
            }
        }
    };
    match sent {
        Err(401) => Delivery::Broken,
        Err(status) if passing(status) => Delivery::Retry,
        Ok(()) | Err(_) => Delivery::Done,
    }
}
async fn speak_once(a: &App, bot: &str, id: &str, client: &Client, speaker: &mut Speaker) -> bool {
    let kind = client_kind(client);
    let work = {
        let c = a.db.lock().unwrap();
        link(&c, bot, kind).and_then(|current| {
            let Some(current) = current else {
                return Ok(None);
            };
            let top = latest_event(&c)?;
            // The central workbench's cards are for its admins, not whoever linked the chat.
            let cards = !a.hooks.policy().shared(a);
            let items = pending(a, &c, bot, kind.name(), current.cursor, top, cards)?;
            let typing = replying(&c, bot, kind.name())?;
            Ok(Some((current, top, items, typing)))
        })
    };
    let (current, top, items, typing) = match work {
        Ok(Some(work)) => work,
        Ok(None) => return false,
        Err(_) => return true,
    };
    if current.id != id {
        return false;
    }
    let Some(chat) = current.chat else {
        return true;
    };
    if typing && speaker.typed.is_none_or(|at| at.elapsed() >= TYPING_LASTS) {
        speaker.typed = Some(Instant::now());
        client.typing(&chat).await;
    }
    let mut reached = top;
    let mut delivered = None;
    for (event, item) in items {
        if !a.hooks.policy().ready(a) {
            reached = event - 1;
            break;
        }
        let instead = match &item {
            Out::File { .. } => ("", ChannelPhrase::FileUnavailable),
            Out::Approval { .. } => ("", ChannelPhrase::Waiting),
            Out::Text(_) => ("⚠️ ", ChannelPhrase::Failed),
        };
        let since = match speaker.stuck {
            Some((stuck, since)) if stuck == event => Some(since),
            _ => None,
        };
        // Asked before the event is tried: an outage that ends just after it, while the few
        // words below go out, is not the event's fault.
        let blamed =
            since.is_some_and(|since| since.elapsed() >= GIVE_UP) && client.me().await.is_ok();
        let mut sent = deliver(a, client, &chat, item).await;
        if sent == Delivery::Retry {
            speaker.stuck = Some((event, since.unwrap_or_else(Instant::now)));
            if blamed {
                let lang =
                    crate::settings::language(&a.db.lock().unwrap()).map_or("zh", |(code, _)| code);
                let words = format!("{}{}", instead.0, channel_text(lang, instead.1));
                sent = deliver(a, client, &chat, Out::Text(words)).await;
            }
        }
        match sent {
            Delivery::Done => delivered = Some(event),
            Delivery::Retry => {
                reached = event - 1;
                break;
            }
            Delivery::Broken => {
                broke(a, id);
                if let Some(last) = delivered {
                    let _ = a.db.lock().unwrap().execute(
                        "UPDATE channel_links SET event_cursor=?2 WHERE id=?1",
                        params![id, last],
                    );
                }
                return false;
            }
        }
    }
    let _ = a.db.lock().unwrap().execute(
        "UPDATE channel_links SET event_cursor=?2 WHERE id=?1",
        params![id, reached],
    );
    true
}
async fn speak(a: App, bot: String, id: String, client: Client) {
    let mut speaker = Speaker::default();
    while !a.shutting_down.load(Ordering::SeqCst) {
        tokio::time::sleep(SPEAK_EVERY).await;
        if !a.hooks.policy().ready(&a) {
            continue;
        }
        if !speak_once(&a, &bot, &id, &client, &mut speaker).await {
            return;
        }
    }
}

fn start(a: &App, bot: String, id: String, client: Client) {
    tokio::spawn(speak(a.clone(), bot.clone(), id.clone(), client.clone()));
    client.spawn_listener(a.clone(), bot, id);
}
fn client_of(a: &App, bot: &str, kind: Kind) -> Option<Client> {
    let entry = a.connectors.store.get(&kind.vault(bot))?;
    a.channels.adapter(kind.name())?.load_client(&entry.fields)
}
pub fn spawn_all(a: &App) {
    let links = {
        let c = a.db.lock().unwrap();
        let mut q = c.prepare("SELECT bot_id,kind,id FROM channel_links WHERE error IS NULL");
        q.as_mut().map_or(Vec::new(), |q| {
            q.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_or(Vec::new(), |rows| rows.flatten().collect())
        })
    };
    for (bot, kind, id) in links {
        let Some(kind) = a.channels.resolve_kind(&kind) else {
            continue;
        };
        if let Some(client) = client_of(a, &bot, kind) {
            start(a, bot, id, client);
        }
    }
}

fn view(
    registry: &ChannelRegistry,
    c: &Connection,
    bot: &str,
    kind: Kind,
) -> rusqlite::Result<Value> {
    let row = c
        .query_row(
            "SELECT name,open,code,chat,error,look FROM channel_links WHERE bot_id=?1 AND kind=?2",
            params![bot, kind.name()],
            |r| {
                let (name, code): (String, Option<String>) = (r.get(0)?, r.get(2)?);
                let paired = r.get::<_, Option<String>>(3)?.is_some();
                let error: Option<String> = r.get(4)?;
                Ok(match kind {
                    // Its code goes in a link, and its bot wears the `look` last sent.
                    Kind::Telegram => json!({
                        "username":name,
                        "link":code.map(|code| format!("https://t.me/{name}?start={code}")),
                        "paired":paired,
                        "error":error,
                        "look":r.get::<_, Option<String>>(5)?,
                    }),
                    _ => json!({
                        "name":name,
                        "open":r.get::<_, Option<String>>(1)?,
                        "code":code,
                        "paired":paired,
                        "error":error,
                    }),
                })
            },
        )
        .optional()?;
    // Telegram makes its bot in its own window (`telegram::create`), with no steps to show.
    if kind == Kind::Telegram {
        return Ok(json!({"telegram":row}));
    }
    let name: String = c.query_row("SELECT name FROM bots WHERE id=?1", [bot], |r| r.get(0))?;
    let (create, steps) = match registry.adapter(kind.name()) {
        Some(adapter) => (adapter.create_link(&name), adapter.setup_steps()),
        None => (String::new(), &[][..]),
    };
    Ok(json!({kind.name():row,"create":create,"steps":steps}))
}
/// A deleted Bot's link only goes quiet; linking the same app again replaces it.
fn taken(c: &Connection, kind: Kind, account: &str, bot: &str) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM channel_links l LEFT JOIN bot_metadata m ON m.bot_id=l.bot_id
         WHERE l.kind=?1 AND l.account=?2 AND l.bot_id<>?3 AND m.deleted_at IS NULL)",
        params![kind.name(), account, bot],
        |r| r.get(0),
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connect {
    token: String,
    /// Slack's app-level token, for Socket Mode.
    #[serde(default)]
    app_token: String,
}
fn save_link(
    a: &App,
    bot: &str,
    kind: Kind,
    token: &str,
    app_token: &str,
    me: Me,
    owner: Option<String>,
) -> Result<(String, Value), ApiError> {
    let replaced: Option<String> = {
        let c = a.db.lock().unwrap();
        if taken(&c, kind, &me.account, bot)? {
            return Err(conflict(
                a.channels
                    .adapter(kind.name())
                    .map_or("已经设置好了", |adapter| adapter.conflict_error()),
            ));
        }
        c.query_row(
            "SELECT bot_id FROM channel_links WHERE kind=?1 AND account=?2 AND bot_id<>?3",
            params![kind.name(), me.account, bot],
            |r| r.get(0),
        )
        .optional()?
    };
    a.connectors
        .store
        .update(&kind.vault(bot), |entry| {
            entry.fields.insert("token".into(), token.to_owned());
            let save_app_token = a
                .channels
                .adapter(kind.name())
                .is_some_and(|adapter| adapter.uses_app_token());
            if save_app_token {
                entry
                    .fields
                    .insert("app_token".into(), app_token.to_owned());
            }
        })
        .map_err(bad)?;
    if let Some(old) = replaced {
        a.connectors
            .store
            .remove(&[&kind.vault(&old)])
            .map_err(bad)?;
    }
    let id = Uuid::new_v4().to_string();
    // Anyone can find a Telegram bot by its name, so its code stays whole; the others' is typed.
    let code = Uuid::new_v4().simple().to_string();
    let code = match (&owner, kind) {
        (Some(_), _) => None,
        (None, Kind::Telegram) => Some(code),
        (None, _) => Some(code[..8].to_owned()),
    };
    let result = {
        let c = a.db.lock().unwrap();
        c.execute(
            "INSERT OR REPLACE INTO channel_links(bot_id,kind,id,account,name,open,code,chat,event_cursor) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![bot, kind.name(), id, me.account, me.name, me.open, code, owner, latest_event(&c)?],
        )?;
        view(&a.channels, &c, bot, kind)?
    };
    Ok((id, result))
}
fn refuse_rooms(a: &App, bot: &str, kind: Kind) -> Result<(), ApiError> {
    let provider: String =
        a.db.lock()
            .unwrap()
            .query_row("SELECT provider FROM bots WHERE id=?1", [bot], |r| r.get(0))?;
    if provider == rooms::PROVIDER {
        return Err(bad(a
            .channels
            .adapter(kind.name())
            .map_or("请求无效", |adapter| adapter.room_refused_error())));
    }
    Ok(())
}
/// `owner` is the chat of whoever made the bot in Telegram's one-tap window: paired from the start.
async fn connect(
    a: App,
    bot: String,
    kind: Kind,
    connect: Connect,
    owner: Option<String>,
) -> ApiResult {
    let (token, app_token) = (connect.token.trim(), connect.app_token.trim());
    let adapter = a
        .channels
        .adapter(kind.name())
        .ok_or_else(|| unknown("未知的渠道"))?;
    let client = adapter.build_client(token, app_token);
    connect_client(a, bot, client, token, app_token, owner).await
}
async fn connect_client(
    a: App,
    bot: String,
    client: Client,
    token: &str,
    app_token: &str,
    owner: Option<String>,
) -> ApiResult {
    let kind = client_kind(&client);
    refuse_rooms(&a, &bot, kind)?;
    let me = client.me().await?;
    let (id, result) = save_link(&a, &bot, kind, token, app_token, me, owner)?;
    client.after_connect().await;
    start(&a, bot, id, client);
    Ok(Json(result))
}
async fn disconnect(a: App, bot: String, kind: Kind) -> ApiResult {
    a.connectors
        .store
        .remove(&[&kind.vault(&bot)])
        .map_err(bad)?;
    let c = a.db.lock().unwrap();
    c.execute(
        "DELETE FROM channel_approval_messages WHERE link_id IN (SELECT id FROM channel_links WHERE bot_id=?1 AND kind=?2)",
        params![bot, kind.name()],
    )?;
    c.execute(
        "DELETE FROM channel_links WHERE bot_id=?1 AND kind=?2",
        params![bot, kind.name()],
    )?;
    Ok(Json(view(&a.channels, &c, &bot, kind)?))
}
/// Someone leaving a team takes their Telegram bots, Slack apps and Discord bots with them.
pub fn forget_all(a: &App) -> Result<(), ApiError> {
    let mut keys: Vec<String> = {
        let c = a.db.lock().unwrap();
        let mut q = c.prepare("SELECT kind||':'||bot_id FROM channel_links")?;
        let rows = q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        rows
    };
    for adapter in a.channels.adapters() {
        keys.extend(a.connectors.store.ids(&format!("{}:", adapter.kind())));
    }
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    if !refs.is_empty() {
        a.connectors.store.remove(&refs).map_err(bad)?;
    }
    let c = a.db.lock().unwrap();
    c.execute("DELETE FROM channel_approval_messages", [])?;
    c.execute("DELETE FROM channel_links", [])?;
    Ok(())
}

/// What pairs a chat with the Bot is shown to the workbench's own person alone: a guest who
/// sent it first would be taken for the owner.
pub fn owners_only(a: &crate::App, headers: &HeaderMap, view: &mut Value, secret: &str) {
    if a.hooks.policy().guest(a, headers) {
        if let Some(secret) = view.pointer_mut(secret) {
            *secret = Value::Null;
        }
    }
}

pub fn routes(registry: &ChannelRegistry) -> Router<App> {
    fn one(kind: Kind) -> axum::routing::MethodRouter<App> {
        get(
            move |State(a): State<App>, headers: HeaderMap, Path(bot): Path<String>| async move {
                let mut view = view(&a.channels, &a.read_db(), &bot, kind)?;
                // Telegram's code is inside its link.
                for secret in ["code", "link"] {
                    owners_only(
                        &a,
                        &headers,
                        &mut view,
                        &format!("/{}/{secret}", kind.name()),
                    );
                }
                Ok::<_, ApiError>(Json(view))
            },
        )
        .post(
            move |State(a): State<App>, Path(bot): Path<String>, Json(body): Json<Connect>| {
                connect(a, bot, kind, body, None)
            },
        )
        .delete(move |State(a): State<App>, Path(bot): Path<String>| disconnect(a, bot, kind))
    }
    let mut router = Router::new()
        .route("/api/bots/{id}/telegram/create", post(telegram::create))
        .route(
            "/api/bots/{id}/telegram/look",
            post(telegram::dress_up).layer(DefaultBodyLimit::max(telegram::PHOTO_LIMIT)),
        );
    for adapter in registry.adapters() {
        let path = format!("/api/bots/{{id}}/{}", adapter.kind());
        router = router.route(&path, one(Kind::from_name(adapter.kind())));
    }
    router
}

#[cfg(test)]
mod tests;
