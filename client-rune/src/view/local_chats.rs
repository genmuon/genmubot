//! Migrate context, memories, exported chats, rules files, or local CLI conversations into a new Bot.
use super::checkbox::Checkbox;
use super::timeline::approvals::label as detail;
use super::*;
use base64::Engine as _;
use genmubot_client_core::{
    Api,
    i18n::{t, t_server},
};
use rune::{TextEdit, Tx};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

const LIMIT: usize = 50;
const FILE_LIMIT: usize = 20;
const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;
/// Leaves headroom below the server's 32 MiB JSON body cap for escaping and pasted text.
const MAX_TOTAL_WIRE_BYTES: usize = 30 * 1024 * 1024;
const DEBOUNCE: f64 = 0.25;
const COPY_KEY: &str = "migration-export-prompt";
const COPY_SHOWN: Duration = Duration::from_secs(2);
const EXPORT_PROMPT: &str = "请把我之前告诉过你的所有重要背景、工作习惯、偏好、常用技术栈、正在推进的项目、固定规则和长期记忆，整理成一份清晰的 Markdown 摘要，方便我完整迁移到新的 AI 助手。不要包含密码或 API Key。";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Paste,
    Files,
    LocalCli,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Pick {
    provider: String,
    id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct ImportedFile {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_base64: Option<String>,
    #[serde(skip)]
    id: String,
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    size: usize,
    #[serde(skip)]
    wire_bytes: usize,
}

struct PickedBatch {
    files: Vec<ImportedFile>,
    skipped: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
struct MigrationPayload {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    chats: Vec<Pick>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pasted_text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<ImportedFile>,
}

#[derive(Debug, Deserialize)]
struct Chat {
    #[serde(flatten)]
    pick: Pick,
    title: String,
    updated_at: i64,
}

#[derive(Debug, Deserialize)]
struct ProviderError {
    provider: String,
    message: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Listing {
    chats: Vec<Chat>,
    errors: Vec<ProviderError>,
}

#[derive(Debug, Deserialize)]
struct Secret {
    id: String,
    name: String,
    mask: String,
}

fn default_one() -> usize {
    1
}

#[derive(Debug, Deserialize)]
struct SkippedItem {
    source: String,
    reason: String,
    #[serde(default = "default_one")]
    count: usize,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Preview {
    name: String,
    provider: Option<String>,
    access: String,
    folders: Vec<String>,
    secrets: Vec<Secret>,
    #[serde(default)]
    memory_files: usize,
    #[serde(default)]
    accepted_chats: usize,
    #[serde(default)]
    skipped_chats: usize,
    #[serde(default)]
    skipped_files: usize,
    #[serde(default)]
    skipped: Vec<SkippedItem>,
}

impl Preview {
    fn has_warnings(&self) -> bool {
        self.skipped_chats > 0 || self.skipped_files > 0 || !self.skipped.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReadKind {
    List(String),
    Preview(MigrationPayload),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub(crate) session: u32,
    sequence: u64,
    kind: ReadKind,
}

#[derive(Debug)]
pub(crate) enum ReadReply {
    Listed(Listing),
    Previewed(Preview),
}

#[derive(Clone, Serialize)]
struct UpgradeBody {
    #[serde(flatten)]
    payload: MigrationPayload,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    purpose: String,
    avatar_emoji: String,
    provider: String,
    access: String,
    secrets: Vec<String>,
}

#[derive(Clone)]
pub struct Upgrade {
    pub(crate) session: u32,
    pub(crate) sequence: u64,
    body: UpgradeBody,
    group: Option<crate::model::GroupPick>,
    appearance: serde_json::Map<String, Value>,
}

#[derive(Debug)]
pub(crate) struct Upgraded {
    bot: Value,
    settings_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct ImportState {
    expanded: bool,
    tab: Tab,
    paste: TextEdit,
    files: Vec<ImportedFile>,
    file_notice: Option<String>,
    query: TextEdit,
    observed_query: Option<String>,
    due: Option<f64>,
    sequence: u64,
    read: Option<Read>,
    listing: Option<Listing>,
    listing_error: Option<String>,
    picks: Vec<Pick>,
    preview: Option<Preview>,
    create: Option<(String, String, Option<crate::model::GroupPick>, String)>,
    secrets: Vec<String>,
    upgrading: Option<u64>,
    error: Option<String>,
}

impl ImportState {
    pub(crate) fn has_active_preedit(&self) -> bool {
        self.query.preedit().is_some() || self.paste.preedit().is_some()
    }

    pub(crate) fn has_picks(&self) -> bool {
        !self.picks.is_empty() || !self.paste.text.trim().is_empty() || !self.files.is_empty()
    }

    fn payload(&self) -> MigrationPayload {
        let pasted = self.paste.text.trim();
        MigrationPayload {
            chats: self.picks.clone(),
            pasted_text: (!pasted.is_empty()).then(|| pasted.to_owned()),
            files: self.files.clone(),
        }
    }

    fn invalidate_preview(&mut self) {
        self.error = None;
        self.preview = None;
        self.create = None;
        self.secrets.clear();
    }

    pub(crate) fn expanded(&self) -> bool {
        self.expanded || self.preview.is_some() || self.locked() || self.error.is_some()
    }

    pub(crate) fn locked(&self) -> bool {
        self.upgrading.is_some()
            || self
                .read
                .as_ref()
                .is_some_and(|read| matches!(read.kind, ReadKind::Preview(_)))
    }

    pub(crate) fn ready_to_create(&self, picked_provider: Option<&str>) -> bool {
        self.preview
            .as_ref()
            .is_none_or(|preview| picked_provider.is_some() || preview.provider.is_some())
    }

    pub(crate) fn close(&mut self) {
        *self = Self {
            sequence: self.sequence,
            ..Self::default()
        };
    }

    pub(crate) fn disconnected(&mut self) {
        self.read = None;
        self.upgrading = None;
        self.preview = None;
        self.create = None;
        self.secrets.clear();
        self.listing = None;
        self.listing_error = None;
        self.observed_query = None;
        self.due = None;
        self.error = None;
    }

    fn next_sequence(&mut self) -> u64 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }
}

fn current(s: &State, session: u32) -> bool {
    s.panel.as_deref() == Some("new-bot")
        && s.backend_session.or(s.fixture.then_some(0)) == Some(session)
}

pub(crate) fn fetch(api: &Api, read: &Read) -> Result<ReadReply, String> {
    if api.session() != Some(read.session) || !api.is_current() {
        return Err(tr("后台已变化，请重新读取。"));
    }
    match &read.kind {
        ReadKind::List(query) => {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("q", query)
                .finish();
            serde_json::from_value(api.get_slow(&format!("/local-chats?{query}"), 30)?)
                .map(ReadReply::Listed)
                .map_err(|_| tr("无法读取本地对话。"))
        }
        ReadKind::Preview(payload) => {
            let reply = api.post_slow(
                "/local-chats/upgrade/preview",
                serde_json::to_value(payload).map_err(|_| tr("无法读取迁移资料。"))?,
                120,
            )?;
            serde_json::from_value(reply)
                .map(ReadReply::Previewed)
                .map_err(|_| tr("无法读取迁移资料。"))
        }
    }
}

pub(crate) fn execute(api: &Api, request: &Upgrade) -> Result<Upgraded, String> {
    if api.session() != Some(request.session) || !api.is_current() {
        return Err(tr("后台已变化，请重新读取。"));
    }
    let mut bot = api.post_slow(
        "/local-chats/upgrade",
        serde_json::to_value(&request.body).map_err(|_| tr("无法读取迁移资料。"))?,
        120,
    )?;
    let id = bot
        .str_nonempty("id")
        .ok_or_else(|| tr("无法读取新 Bot。"))?;
    // Finish an already-created Bot even if its presentation settings cannot be saved.
    let mut changes = request.appearance.clone();
    let mut settings_error = None;
    match request.group.as_ref().map(|group| group.resolve(api)) {
        Some(Ok(group)) => {
            changes.insert("group_id".into(), group.into());
        }
        Some(Err(error)) => settings_error = Some(error),
        None => {}
    }
    if !changes.is_empty() {
        match api.patch(
            &format!("/bots/{}", crate::composition::encode(id)),
            Value::Object(changes),
        ) {
            Ok(updated) if updated["id"] == id => bot = updated,
            Ok(_) => settings_error = Some(tr("无法读取新 Bot。")),
            Err(error) => settings_error = Some(error),
        }
    }
    Ok(Upgraded {
        bot,
        settings_error,
    })
}

fn begin_read(s: &mut State, session: u32, kind: ReadKind) {
    let read = Read {
        session,
        sequence: s.local_chats.next_sequence(),
        kind,
    };
    s.local_chats.read = Some(read.clone());
    s.dispatch(Action::ReadLocalChats(read));
}

pub(crate) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some(session) = s.backend_session.filter(|_| s.ready) else {
        return false;
    };
    if !current(s, session)
        || !crate::capabilities::local_cli_chat_import(s)
        || !s.local_chats.expanded
        || s.local_chats.tab != Tab::LocalCli
        || s.local_chats.locked()
    {
        return false;
    }
    let query = s.local_chats.query.text.trim();
    let mut changed = false;
    if s.local_chats.observed_query.as_deref() != Some(query) {
        s.local_chats.observed_query = Some(query.to_owned());
        s.local_chats.due = Some(now + DEBOUNCE);
        s.local_chats.listing = None;
        s.local_chats.listing_error = None;
        changed = true;
    }
    if s.local_chats.read.is_none()
        && let Some(due) = s.local_chats.due
    {
        if now < due {
            tx.wake_after(Duration::from_secs_f64(due - now));
        } else {
            let query = query.to_owned();
            s.local_chats.due = None;
            begin_read(s, session, ReadKind::List(query));
            changed = true;
        }
    }
    changed
}

pub(crate) fn read_finished(s: &mut State, read: Read, reply: Result<ReadReply, String>) -> bool {
    if !current(s, read.session) || s.local_chats.read.as_ref() != Some(&read) {
        return false;
    }
    s.local_chats.read = None;
    match read.kind {
        ReadKind::List(query) => {
            if !crate::capabilities::local_cli_chat_import(s)
                || !s.local_chats.expanded
                || s.local_chats.tab != Tab::LocalCli
                || s.local_chats.query.text.trim() != query
            {
                return true;
            }
            s.local_chats.due = None;
            match reply {
                Ok(ReadReply::Listed(listing)) => s.local_chats.listing = Some(listing),
                Err(error) => s.local_chats.listing_error = Some(error),
                Ok(_) => return false,
            }
        }
        ReadKind::Preview(payload) => {
            if s.local_chats.payload() != payload {
                return false;
            }
            if s.local_chats.listing.is_none() {
                s.local_chats.observed_query = None;
            }
            match reply {
                Ok(ReadReply::Previewed(preview)) => {
                    s.local_chats.secrets.clear();
                    let needs_review = !preview.secrets.is_empty() || preview.has_warnings();
                    s.local_chats.preview = Some(preview);
                    if needs_review {
                        // Pause on the review summary (secrets and/or skipped items) and collapse
                        // the tabs so the user explicitly confirms before creating the Bot.
                        s.local_chats.create = None;
                        s.local_chats.expanded = false;
                    } else if let Some((name, emoji, group, purpose)) = s.local_chats.create.take()
                    {
                        submit(s, name, emoji, group, purpose);
                    }
                }
                Err(error) => {
                    s.local_chats.create = None;
                    s.local_chats.error = Some(error);
                }
                Ok(_) => return false,
            }
        }
    }
    true
}

fn load_picked_files(paths: Vec<PathBuf>) -> PickedBatch {
    let mut loaded = Vec::new();
    let mut skipped = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("import.txt")
            .to_owned();
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(_) => {
                skipped.push(t("已跳过 {0}：无法读取文件", &[&name]));
                continue;
            }
        };
        if meta.len() > MAX_FILE_BYTES as u64 {
            skipped.push(t("已跳过 {0}：超过 20 MB 限制", &[&name]));
            continue;
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                skipped.push(t("已跳过 {0}：无法读取文件", &[&name]));
                continue;
            }
        };
        let size = bytes.len();
        if size > MAX_FILE_BYTES {
            skipped.push(t("已跳过 {0}：超过 20 MB 限制", &[&name]));
            continue;
        }
        let is_zip =
            name.to_ascii_lowercase().ends_with(".zip") || bytes.starts_with(b"PK\x03\x04");
        let (content, content_base64) = if is_zip {
            (
                None,
                Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
            )
        } else {
            match String::from_utf8(bytes) {
                Ok(text) => (Some(text), None),
                Err(err) => (
                    None,
                    Some(base64::engine::general_purpose::STANDARD.encode(err.into_bytes())),
                ),
            }
        };
        let wire_bytes = content
            .as_ref()
            .map_or(0, String::len)
            .max(content_base64.as_ref().map_or(0, String::len))
            .saturating_add(name.len())
            .saturating_add(128);
        let id = path.to_string_lossy().into_owned();
        loaded.push(ImportedFile {
            name,
            content,
            content_base64,
            id,
            path: Some(path),
            size,
            wire_bytes,
        });
    }
    PickedBatch {
        files: loaded,
        skipped,
    }
}

fn add_files(s: &mut State, batch: PickedBatch) {
    if s.panel.as_deref() != Some("new-bot") || s.busy || s.local_chats.locked() {
        return;
    }
    let mut skipped = batch.skipped;
    let mut changed = false;
    let mut total_wire: usize = s.local_chats.files.iter().map(|f| f.wire_bytes).sum();
    for file in batch.files {
        if let Some(pos) = s
            .local_chats
            .files
            .iter()
            .position(|item| item.id == file.id)
        {
            let next_total = total_wire
                .saturating_sub(s.local_chats.files[pos].wire_bytes)
                .saturating_add(file.wire_bytes);
            if next_total > MAX_TOTAL_WIRE_BYTES {
                skipped.push(t("已跳过 {0}：总大小超过 32 MB 限制", &[&file.name]));
                continue;
            }
            total_wire = next_total;
            s.local_chats.files[pos] = file;
            changed = true;
        } else if s.local_chats.files.len() >= FILE_LIMIT {
            skipped.push(t(
                "已跳过 {0}：一次最多导入 {1} 个文件",
                &[&file.name, &FILE_LIMIT.to_string()],
            ));
        } else if total_wire.saturating_add(file.wire_bytes) > MAX_TOTAL_WIRE_BYTES {
            skipped.push(t("已跳过 {0}：总大小超过 32 MB 限制", &[&file.name]));
        } else {
            total_wire = total_wire.saturating_add(file.wire_bytes);
            s.local_chats.files.push(file);
            changed = true;
        }
    }
    if changed {
        s.local_chats.invalidate_preview();
    }
    if skipped.is_empty() {
        if changed {
            s.local_chats.file_notice = None;
        }
    } else if skipped.len() == 1 {
        s.local_chats.file_notice = Some(skipped.remove(0));
    } else {
        let count = skipped.len().to_string();
        let detail = skipped.into_iter().take(3).collect::<Vec<_>>().join("；");
        s.local_chats.file_notice = Some(t("已跳过 {0} 个文件：{1}", &[&count, &detail]));
    }
}

fn remove_file(s: &mut State, id: &str) {
    if s.busy || s.local_chats.locked() {
        return;
    }
    s.local_chats.files.retain(|file| file.id != id);
    s.local_chats.file_notice = None;
    s.local_chats.invalidate_preview();
}

/// Computes display labels for picked files, disambiguating files that share a basename
/// from different folders (e.g. `dirA/conversations.json` vs `dirB/conversations.json`).
fn file_display_labels(files: &[ImportedFile]) -> Vec<String> {
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    for file in files {
        *name_counts.entry(file.name.as_str()).or_default() += 1;
    }
    let tail_label = |file: &ImportedFile, depth: usize| -> String {
        let Some(path) = file.path.as_ref() else {
            return file.id.clone();
        };
        let parts: Vec<String> = path
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        if parts.is_empty() {
            return file.name.clone();
        }
        let start = parts.len().saturating_sub(depth);
        parts[start..].join("/")
    };

    files
        .iter()
        .enumerate()
        .map(|(idx, file)| {
            if name_counts.get(file.name.as_str()).copied().unwrap_or(0) <= 1 {
                return file.name.clone();
            }
            for depth in 2..=8 {
                let candidate = tail_label(file, depth);
                let collides = files.iter().enumerate().any(|(other_idx, other)| {
                    other_idx != idx
                        && other.name == file.name
                        && tail_label(other, depth) == candidate
                });
                if !collides {
                    return candidate;
                }
            }
            file.id.clone()
        })
        .collect()
}

fn toggle_pick(s: &mut State, pick: &Pick) {
    let state = &mut s.local_chats;
    if s.busy
        || state.locked()
        || state
            .listing
            .as_ref()
            .is_none_or(|listing| !listing.chats.iter().any(|chat| &chat.pick == pick))
    {
        return;
    }
    if let Some(index) = state.picks.iter().position(|chosen| chosen == pick) {
        state.picks.remove(index);
    } else if state.picks.len() < LIMIT {
        state.picks.push(pick.clone());
    } else {
        state.error = Some(t("最多选择 {0} 段本地对话。", &[&LIMIT.to_string()]));
        return;
    }
    state.invalidate_preview();
}

fn toggle_secret(s: &mut State, id: &str) {
    let state = &mut s.local_chats;
    if s.busy
        || state.locked()
        || state
            .preview
            .as_ref()
            .is_none_or(|preview| !preview.secrets.iter().any(|secret| secret.id == id))
    {
        return;
    }
    if let Some(index) = state.secrets.iter().position(|chosen| chosen == id) {
        state.secrets.remove(index);
    } else {
        state.secrets.push(id.to_owned());
    }
}

pub(super) fn submit(
    s: &mut State,
    name: String,
    emoji: String,
    group: Option<crate::model::GroupPick>,
    purpose: String,
) {
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        return;
    };
    if !current(s, session)
        || s.busy
        || !s.ready
        || s.local_chats.locked()
        || !s.local_chats.has_picks()
    {
        return;
    }
    let chosen_provider = super::panels::picked_provider(s);
    let payload = s.local_chats.payload();
    let state = &mut s.local_chats;
    state.error = None;
    // Preview scans secrets and reports any skipped items first; auto-creates only when clean.
    let Some(preview) = state.preview.as_ref() else {
        state.create = Some((name, emoji, group, purpose));
        begin_read(s, session, ReadKind::Preview(payload));
        return;
    };
    let Some(provider) = chosen_provider.or_else(|| preview.provider.clone()) else {
        return;
    };
    let body = UpgradeBody {
        payload,
        name: if name.is_empty() {
            preview.name.clone()
        } else {
            name
        },
        purpose,
        avatar_emoji: emoji,
        provider,
        access: preview.access.clone(),
        secrets: state.secrets.clone(),
    };
    let sequence = state.next_sequence();
    state.upgrading = Some(sequence);
    s.dispatch(Action::UpgradeLocalChats(Upgrade {
        session,
        sequence,
        body,
        group,
        appearance: {
            let mut changes = s.new_bot_look.changes(&Value::Null);
            if let Some(mode) = super::panels::picked_approval(s) {
                changes.insert("approval".into(), mode.into());
            }
            changes
        },
    }));
}

pub(crate) fn upgrade_finished(
    s: &mut State,
    session: u32,
    sequence: u64,
    reply: Result<Upgraded, String>,
) -> bool {
    if !current(s, session) || s.local_chats.upgrading != Some(sequence) {
        return false;
    }
    s.local_chats.upgrading = None;
    match reply {
        Ok(Upgraded {
            bot,
            settings_error,
        }) => {
            let Some(id) = bot["id"].as_str().map(str::to_owned) else {
                return false;
            };
            if let Some(previous) = s.bots.iter_mut().find(|item| item["id"] == id) {
                *previous = bot;
            } else {
                s.bots.push(bot);
            }
            s.local_chats.close();
            s.new_bot_look = Default::default();
            s.panel = None;
            s.edits.retain(|key, _| !key.starts_with("new-bot-"));
            s.select_bot(id);
            s.error = settings_error;
        }
        Err(error) => s.local_chats.error = Some(error),
    }
    true
}

fn issue(value: impl Into<String>, k: &Kit) -> El {
    super::notice::danger(k, value)
}

fn provider_label(id: &str) -> &str {
    match id {
        "codex" => "Codex",
        "claude" => "Claude Code",
        "cursor" => "Grok Build",
        "antigravity" => "Antigravity",
        "opencode" => "OpenCode",
        "gemini" => "Gemini",
        other => other,
    }
}

fn access_label(access: &str) -> String {
    match access {
        "read-only" => tr("只读"),
        "full" => tr("完全访问"),
        "workspace" => tr("工作目录"),
        other => other.to_owned(),
    }
}

fn format_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

fn toggle_label(state: &ImportState) -> String {
    let has_paste = !state.paste.text.trim().is_empty();
    let files = state.files.len();
    let chats = state.picks.len();
    let sources = usize::from(has_paste) + usize::from(files > 0) + usize::from(chats > 0);
    if sources == 0 {
        return tr("从其他 AI 迁移");
    }
    if sources > 1 {
        let total = usize::from(has_paste) + files + chats;
        return t("已准备 {0} 项迁移资料", &[&total.to_string()]);
    }
    if has_paste {
        tr("已准备迁移（粘贴记忆）")
    } else if files > 0 {
        t("已选 {0} 个导入文件", &[&files.to_string()])
    } else {
        t("已选 {0} 段本机对话", &[&chats.to_string()])
    }
}

fn paste_tab(s: &State, k: &Kit, blocked: bool) -> El {
    let state = &s.local_chats;
    let copied = s.copied(COPY_KEY);
    let copy_caption = tr(if copied {
        "已复制导出提示词"
    } else {
        "复制导出提示词"
    });
    let copy_label = copy_caption.clone();
    let success_fg = k.c.success.fg;
    let copy_btn = crate::theme::Button::new(copy_caption)
        .compact()
        .disabled(blocked)
        .label_with(move |style, color| {
            row()
                .center_y()
                .gap(4.0)
                .child(
                    rune::icon(if copied { &icons::CHECK } else { &icons::COPY }, 13.0)
                        .color(if copied { success_fg } else { color })
                        .a11y_hidden(),
                )
                .child(
                    text(copy_label)
                        .font(style)
                        .color(if copied { success_fg } else { color })
                        .a11y_hidden(),
                )
        })
        .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
            tx.copy(tr(EXPORT_PROMPT));
            s.mark_copied(COPY_KEY);
            tx.wake_after(COPY_SHOWN);
        })
        .build(k)
        .key("migration-copy-prompt");
    let clear_btn = (!state.paste.text.is_empty()).then(|| {
        let ink = k.c.text_accent;
        let link = super::link_capsule(k, "migration-clear-paste", &tr("清空"), ink, None);
        if blocked {
            link.focusable(false)
                .disabled(true)
                .hover(ink.alpha(0.07))
                .opacity(0.45)
        } else {
            link.on_press(|s: &mut State| {
                s.local_chats.paste = TextEdit::default();
                s.local_chats.invalidate_preview();
            })
        }
    });
    let textarea = super::parts::Textarea::new(&state.paste)
        .label(tr("粘贴从其他 AI 导出的记忆"))
        .placeholder(tr("把从 ChatGPT、Claude、Gemini 等复制的记忆摘要贴到这里"))
        .rows(4)
        .disabled(blocked)
        .on_edit(|s: &mut State| &mut s.local_chats.paste)
        .on_change(|s: &mut State, _| s.local_chats.invalidate_preview())
        .build(k)
        .w_full()
        .key("migration-paste-input");
    col()
        .gap(6.0)
        .w_full()
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(copy_btn)
                .children(clear_btn),
        )
        .child(textarea)
}

fn files_tab(s: &State, k: &Kit, blocked: bool) -> El {
    let state = &s.local_chats;
    let pick_label = tr("选择导出文件");
    let pick_btn = crate::theme::Button::new(pick_label.clone())
        .compact()
        .disabled(blocked)
        .label_with(move |style, ink| {
            row()
                .gap(4.0)
                .center_y()
                .child(rune::icon(&icons::UPLOAD, 13.0).color(ink).a11y_hidden())
                .child(text(pick_label).font(style).color(ink).max_lines(1))
        })
        .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
            // Leave the OS filter unset so extensionless dotfiles like `.cursorrules` and
            // `.windsurfrules` remain selectable on macOS NSOpenPanel as well as Windows/Linux.
            super::composer_attachments::dialog_with(
                s,
                tx,
                tr("选择要迁移的文件"),
                None,
                true,
                false,
                load_picked_files,
                add_files,
            );
        })
        .build(k)
        .key("migration-pick-files")
        .help(tr(
            "支持 ChatGPT / Claude 导出包（.zip / conversations.json）、CLAUDE.md、AGENTS.md、.cursorrules",
        ));
    let labels = file_display_labels(&state.files);
    let mut list = col().gap(4.0).w_full();
    for (file, label) in state.files.iter().zip(labels) {
        let id = file.id.clone();
        let size = format_size(file.size);
        let remove = format!("{}, {label}", tr("移除文件"));
        list = list.child(
            row()
                .key(format!("migration-file-{}", file.id))
                .w_full()
                .pl(8.0)
                .pr(4.0)
                .py(4.0)
                .gap(6.0)
                .center_y()
                .radius(crate::theme::radius::MD)
                .fill(crate::theme::well_fill(k))
                .child(rune::icon(&super::panels::icons::FILE_TEXT, 14.0).color(k.c.icon_base))
                .child(
                    text(label)
                        .font(crate::theme::font(k, 12.0, 400.0))
                        .color(k.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .max_lines(1)
                        .truncate_middle(),
                )
                .child(
                    text(size)
                        .font(crate::theme::font(k, 12.0, 400.0))
                        .color(k.c.text_muted),
                )
                .child(crate::view::icon_button_off_corner(
                    format!("migration-file-remove-{}", file.id),
                    remove,
                    &icons::X,
                    24.0,
                    crate::theme::radius::XS,
                    k,
                    blocked,
                    move |s: &mut State| remove_file(s, &id),
                )),
        );
    }
    col()
        .gap(6.0)
        .w_full()
        .child(row().child(pick_btn))
        .children(
            state
                .file_notice
                .as_ref()
                .map(|notice| super::notice::caution(k, notice.clone())),
        )
        .children((!state.files.is_empty()).then(|| {
            super::parts::dialog_scroll(
                k,
                col()
                    .key("migration-files-list")
                    .max_h(120.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(list),
            )
        }))
}

fn local_cli_tab(s: &State, k: &Kit, blocked: bool) -> El {
    let state = &s.local_chats;
    let mut body = col().gap(6.0).w_full().child(
        crate::theme::search(
            k,
            TextInput::new(&state.query)
                .label(tr("搜索本地对话"))
                .placeholder(tr("搜索 Codex / Claude Code 对话"))
                .disabled(blocked)
                .on_edit(|s: &mut State| &mut s.local_chats.query)
                .on_change(|_: &mut State, tx| tx.wake_after(Duration::ZERO))
                .on_key(|s: &mut State, event, _| {
                    crate::theme::escape_clears(&mut s.local_chats.query, event)
                }),
            state.query.focused,
        )
        .key("local-chat-query"),
    );
    if let Some(listing) = &state.listing {
        let mut choices = col().gap(4.0);
        for error in &listing.errors {
            choices = choices.child(issue(
                format!("{}：{}", provider_label(&error.provider), error.message),
                k,
            ));
        }
        for chat in &listing.chats {
            let pick = chat.pick.clone();
            let key = format!("local-chat-{}-{}", pick.provider, pick.id);
            let provider = provider_label(&pick.provider);
            let description = chrono::DateTime::from_timestamp(chat.updated_at, 0)
                .map(|at| {
                    let at = at.with_timezone(&chrono::Local);
                    format!(
                        "{provider}, {} {}",
                        day(s, at.date_naive()),
                        at.format("%H:%M")
                    )
                })
                .unwrap_or_else(|| provider.to_owned());
            choices = choices.child(
                Checkbox::new(state.picks.contains(&pick))
                    .label(&chat.title)
                    .description(description)
                    .disabled(blocked)
                    .on_toggle(move |s: &mut State| toggle_pick(s, &pick))
                    .build(k)
                    .key(key),
            );
        }
        if listing.chats.is_empty() && listing.errors.is_empty() {
            choices = choices.child(super::empty_note(k, "没有本机 CLI 对话"));
        }
        body = body.child(super::parts::dialog_scroll(
            k,
            col()
                .key("local-chat-choices")
                .max_h(144.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(choices),
        ));
    } else if let Some(error) = &state.listing_error {
        body = body
            .child(issue(error.clone(), k))
            .child(row().w_full().child(super::panels::line_action(
                k,
                "local-chat-retry",
                "重试",
                blocked,
                |s| {
                    let Some(session) = s.backend_session.filter(|_| s.ready) else {
                        return;
                    };
                    let query = s.local_chats.query.text.trim().to_owned();
                    s.local_chats.observed_query = Some(query.clone());
                    s.local_chats.listing = None;
                    s.local_chats.listing_error = None;
                    s.local_chats.due = None;
                    begin_read(s, session, ReadKind::List(query));
                },
            )));
    } else if !s.ready {
        body = body.child(super::notice::caution(k, tr("后台尚未连接。")));
    } else {
        body = body.child(super::loading(k));
    }
    body
}

/// The link on the new-bot dialog's shelf that opens [`picker`] in its card.
pub(super) fn picker_toggle(s: &State, k: &Kit) -> El {
    let state = &s.local_chats;
    let blocked = s.busy || !s.ready || state.locked();
    let label = toggle_label(state);
    let toggle = crate::theme::Button::new(label.clone())
        .variant(rune_kit::ButtonVariant::Ghost)
        .control_size(rune_kit::ControlSize::Small)
        .disabled(blocked)
        .on_press(|s: &mut State| {
            let allow_cli = crate::capabilities::local_cli_chat_import(s);
            let state = &mut s.local_chats;
            state.expanded = !state.expanded;
            if state.expanded && state.tab == Tab::LocalCli {
                if !allow_cli {
                    state.tab = Tab::Paste;
                } else {
                    state.observed_query = None;
                    state.listing = None;
                    state.listing_error = None;
                    state.query.focused = true;
                }
            }
        })
        .build(k)
        .key("local-chat-toggle")
        .expanded(state.expanded);
    // On a phone without room beside Cancel and Create it has the line over them.
    let natural = if super::island_dock::narrow(s) {
        rune::text::measure(&label, &[], font(k, 12.0, 600.0), None)
            .0
            .ceil()
            + 24.0
    } else {
        0.0
    };
    row().grow(1.0).flex_basis(natural).min_w(0.0).child(toggle)
}

/// What to bring along, once the toggle is open or something is picked.
pub(super) fn picker(s: &State, k: &Kit) -> El {
    let state = &s.local_chats;
    let allow_cli = crate::capabilities::local_cli_chat_import(s);
    let active_tab = if state.tab == Tab::LocalCli && !allow_cli {
        Tab::Paste
    } else {
        state.tab
    };
    let blocked = s.busy || !s.ready || state.locked();
    let mut body = col().gap(8.0).w_full();
    if state.expanded {
        let dialog_w = super::island_dock::window_width(s).min(460.0);
        let iconic = dialog_w < 260.0 + (s.font_size - 14.0).max(0.0) * 12.0;
        let mut strip = super::tabs::choices(k, "migration-tabs", "迁移方式")
            .child(super::tabs::named(
                s,
                k,
                "migration-tabs",
                "migration-tab-paste",
                &tr("粘贴记忆"),
                &icons::COPY,
                iconic,
                active_tab == Tab::Paste,
                blocked,
                |s| {
                    s.local_chats.tab = Tab::Paste;
                },
            ))
            .child(super::tabs::named(
                s,
                k,
                "migration-tabs",
                "migration-tab-files",
                &tr("导入文件"),
                &icons::UPLOAD,
                iconic,
                active_tab == Tab::Files,
                blocked,
                |s| {
                    s.local_chats.tab = Tab::Files;
                },
            ));
        if allow_cli {
            strip = strip.child(super::tabs::named(
                s,
                k,
                "migration-tabs",
                "migration-tab-cli",
                &tr("本机 CLI"),
                &icons::TERMINAL,
                iconic,
                active_tab == Tab::LocalCli,
                blocked,
                |s| {
                    s.local_chats.tab = Tab::LocalCli;
                    s.local_chats.observed_query = None;
                    s.local_chats.listing = None;
                    s.local_chats.listing_error = None;
                    s.local_chats.query.focused = true;
                },
            ));
        }
        body = body.child(row().child(strip)).child(match active_tab {
            Tab::Paste => paste_tab(s, k, blocked),
            Tab::Files => files_tab(s, k, blocked),
            Tab::LocalCli => local_cli_tab(s, k, blocked),
        });
    }
    if let Some(preview) = &state.preview {
        let name = s
            .edits
            .get("new-bot-name")
            .map(|edit| edit.text.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(&preview.name);
        body = body.child(detail(t("Bot 名称：{0}", &[name]), k));
        if preview.accepted_chats > 0 && preview.memory_files > 0 {
            body = body.child(detail(
                t(
                    "将导入 {0} 段对话、{1} 份记忆资料",
                    &[
                        &preview.accepted_chats.to_string(),
                        &preview.memory_files.to_string(),
                    ],
                ),
                k,
            ));
        } else if preview.accepted_chats > 0 {
            body = body.child(detail(
                t("将导入 {0} 段对话", &[&preview.accepted_chats.to_string()]),
                k,
            ));
        } else if preview.memory_files > 0 {
            body = body.child(detail(
                t(
                    "将导入 {0} 份记忆资料",
                    &[&preview.memory_files.to_string()],
                ),
                k,
            ));
        }
        if let Some(provider) = super::panels::picked_provider(s)
            .as_deref()
            .or(preview.provider.as_deref())
        {
            body = body.child(detail(
                format!(
                    "{}\u{2003}{}",
                    provider_label(provider),
                    access_label(&preview.access)
                ),
                k,
            ));
        } else {
            body = body.child(super::notice::validation(
                k,
                tr("请先在设置中配置至少一个模型或 CLI"),
            ));
        }
        for folder in &preview.folders {
            body = body.child(detail(folder.clone(), k));
        }
        if preview.has_warnings() {
            let summary = match (preview.skipped_chats, preview.skipped_files) {
                (c, f) if c > 0 && f > 0 => t(
                    "部分内容已跳过（{0} 段对话、{1} 个文件），请确认后再点创建",
                    &[&c.to_string(), &f.to_string()],
                ),
                (c, 0) if c > 0 => t(
                    "部分内容已跳过（{0} 段对话），请确认后再点创建",
                    &[&c.to_string()],
                ),
                (0, f) if f > 0 => t(
                    "部分内容已跳过（{0} 个文件），请确认后再点创建",
                    &[&f.to_string()],
                ),
                _ => tr("部分内容已跳过，请确认后再点创建"),
            };
            body = body.child(super::notice::caution(k, summary));
            for item in preview.skipped.iter().take(5) {
                let source = t_server(&item.source);
                let reason = t_server(&item.reason);
                let line = if item.count > 1 {
                    format!("{source}（×{}）：{reason}", item.count)
                } else {
                    format!("{source}：{reason}")
                };
                body = body.child(detail(line, k));
            }
            if preview.skipped.len() > 5 {
                body = body.child(detail(
                    t(
                        "还有 {0} 条跳过记录",
                        &[&(preview.skipped.len() - 5).to_string()],
                    ),
                    k,
                ));
            }
        }
        if !preview.secrets.is_empty() {
            body = body.child(super::notice::caution(
                k,
                t(
                    "找到 {0} 个密钥，默认都不带",
                    &[&preview.secrets.len().to_string()],
                ),
            ));
        }
        for secret in &preview.secrets {
            let id = secret.id.clone();
            body = body.child(
                Checkbox::new(state.secrets.contains(&id))
                    .label(&secret.name)
                    .description(&secret.mask)
                    .disabled(blocked)
                    .on_toggle(move |s: &mut State| toggle_secret(s, &id))
                    .build(k)
                    .key(format!("local-chat-secret-{}", secret.id)),
            );
        }
    }
    if let Some(error) = &state.error {
        body = body.child(issue(error.clone(), k));
    }
    if state.locked() {
        body = body.child(super::loading(k));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dialog() -> State {
        State {
            panel: Some("new-bot".into()),
            backend_session: Some(4),
            ready: true,
            fixture: true,
            developer: true,
            ..State::default()
        }
    }

    fn listing() -> Listing {
        serde_json::from_value(json!({"chats":[
            {"provider":"codex","id":"same","title":"Draft one","updated_at":10},
            {"provider":"claude","id":"same","title":"Draft two","updated_at":11}
        ],"errors":[]}))
        .unwrap()
    }

    fn preview() -> Preview {
        serde_json::from_value(json!({
            "name":"Imported Bot", "provider":"codex", "access":"read-only",
            "folders":["/tmp/synthetic-project"],
            "secrets":[{"id":"masked-id","name":"FIXTURE_API_KEY","mask":"••••XY"}]
        }))
        .unwrap()
    }

    #[test]
    fn lookup_is_owner_initiated_and_ignores_a_previous_query_and_dialog() {
        let mut s = dialog();
        let mut tx = Tx::default();
        assert!(!poll(&mut s, 0.0, &mut tx));
        assert!(s.actions.is_empty());
        // Opening on the default Paste tab does not scan local CLI transcripts.
        s.local_chats.expanded = true;
        assert!(!poll(&mut s, 0.0, &mut tx));
        assert!(s.actions.is_empty());
        // Without node local_chats capability (e.g. team container), Local CLI does not poll.
        s.developer = false;
        s.boot["node_capabilities"] = json!({"local_chats": false});
        s.local_chats.tab = Tab::LocalCli;
        assert!(!poll(&mut s, 0.0, &mut tx));
        assert!(s.actions.is_empty());
        // With local_chats available, Normal Mode triggers the debounced lookup on Local CLI tab.
        s.boot["node_capabilities"] = json!({"local_chats": true});
        assert!(poll(&mut s, 0.0, &mut tx));
        assert!(!poll(&mut s, 0.2, &mut tx));
        assert!(s.actions.is_empty());
        assert!(poll(&mut s, 0.3, &mut tx));
        let Some(Action::ReadLocalChats(old)) = s.actions.pop() else {
            panic!("expected list");
        };
        assert_eq!(old.kind, ReadKind::List(String::new()));
        s.local_chats.query = TextEdit::new("Codex");
        assert!(poll(&mut s, 0.35, &mut tx));
        assert!(read_finished(
            &mut s,
            old.clone(),
            Ok(ReadReply::Listed(listing()))
        ));
        assert!(s.local_chats.listing.is_none());
        assert!(poll(&mut s, 0.7, &mut tx));
        let Some(Action::ReadLocalChats(new)) = s.actions.pop() else {
            panic!("expected new list");
        };
        assert_eq!(new.kind, ReadKind::List("Codex".into()));
        s.local_chats.close();
        assert!(!read_finished(
            &mut s,
            new,
            Ok(ReadReply::Listed(listing()))
        ));
        assert!(!read_finished(
            &mut s,
            old,
            Ok(ReadReply::Listed(listing()))
        ));
    }

    #[test]
    fn collapsed_preview_feedback() {
        let mut s = dialog();
        s.local_chats.paste = TextEdit::new("Memory");
        assert!(!s.local_chats.expanded());
        submit(&mut s, String::new(), String::new(), None, String::new());
        let Some(Action::ReadLocalChats(read)) = s.actions.pop() else {
            panic!("expected preview");
        };
        assert!(s.local_chats.expanded());
        assert!(read_finished(&mut s, read, Err("offline".into())));
        assert!(s.local_chats.expanded());
        assert_eq!(s.local_chats.error.as_deref(), Some("offline"));
        assert_eq!(s.local_chats.paste.text, "Memory");
        assert!(!s.local_chats.locked());
        assert!(!s.local_chats.expanded);
    }

    #[test]
    fn preview_uses_current_name() {
        for (edit, expected) in [("   ", "Imported Bot"), ("  Work  ", "Work")] {
            let mut s = dialog();
            s.local_chats.preview = Some(preview());
            s.edits.insert("new-bot-name".into(), TextEdit::new(edit));
            let mut rt = rune::Runtime::new(
                s,
                |s, _| picker(s, &crate::theme::for_state(s)).w(420.0),
                (460.0, 600.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let name = t("Bot 名称：{0}", &[expected]);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(name.as_str()))
            );
        }
    }

    #[test]
    fn local_chat_date_follows_language() {
        for language in ["en", "ja"] {
            let mut s = dialog();
            s.language = language.into();
            s.local_chats.listing = Some(listing());
            let at = chrono::DateTime::from_timestamp(10, 0).unwrap();
            let date = day(&s, at.with_timezone(&chrono::Local).date_naive());
            let mut rt = rune::Runtime::new(
                s,
                |s, _| local_cli_tab(s, &crate::theme::for_state(s), false).w(420.0),
                (460.0, 600.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| { e.text.as_deref().is_some_and(|text| text.contains(&date)) })
            );
        }
    }

    #[test]
    fn preview_is_read_only_and_create_includes_only_explicit_source_and_secret_choices() {
        let mut s = dialog();
        let sample = listing();
        let first = sample.chats[0].pick.clone();
        let second = sample.chats[1].pick.clone();
        s.local_chats.tab = Tab::LocalCli;
        s.local_chats.listing = Some(sample);
        toggle_pick(&mut s, &first);
        toggle_pick(&mut s, &second);
        submit(
            &mut s,
            String::new(),
            "🤖".into(),
            Some(crate::model::GroupPick::Id("group".into())),
            String::new(),
        );
        let Some(Action::ReadLocalChats(read)) = s.actions.pop() else {
            panic!("expected preview");
        };
        assert_eq!(
            read.kind,
            ReadKind::Preview(MigrationPayload {
                chats: vec![first, second],
                pasted_text: None,
                files: Vec::new(),
            })
        );
        assert!(s.actions.is_empty());
        s.new_bot_look =
            crate::view::bot_avatar::Look::from_bot(&json!({"avatar_shape":"shape_09"}));
        assert!(read_finished(
            &mut s,
            read,
            Ok(ReadReply::Previewed(preview()))
        ));
        // When secrets are found, pause on the secret review checklist and collapse the tabs.
        assert!(s.actions.is_empty());
        assert!(s.local_chats.preview.is_some());
        assert!(!s.local_chats.expanded);
        assert!(s.local_chats.secrets.is_empty());
        // Confirming without selecting secrets creates with secrets: [].
        submit(
            &mut s,
            String::new(),
            "🤖".into(),
            Some(crate::model::GroupPick::Id("group".into())),
            String::new(),
        );
        let Some(Action::UpgradeLocalChats(commit)) = s.actions.pop() else {
            panic!("expected the create after reviewing secrets");
        };
        assert_eq!(commit.body.secrets, Vec::<String>::new());
        assert_eq!(
            commit.group,
            Some(crate::model::GroupPick::Id("group".into()))
        );
        assert!(upgrade_finished(
            &mut s,
            4,
            commit.sequence,
            Err("offline".into())
        ));
        assert!(s.local_chats.secrets.is_empty());
        toggle_secret(&mut s, "forged-id");
        assert!(s.local_chats.secrets.is_empty());
        toggle_secret(&mut s, "masked-id");
        submit(
            &mut s,
            String::new(),
            "🤖".into(),
            Some(crate::model::GroupPick::Id("group".into())),
            String::new(),
        );
        let Some(Action::UpgradeLocalChats(commit)) = s.actions.pop() else {
            panic!("expected upgrade");
        };
        assert_eq!(
            serde_json::to_value(&commit.body).unwrap(),
            json!({
                "chats":[{"provider":"codex","id":"same"},{"provider":"claude","id":"same"}],
                "name":"Imported Bot","avatar_emoji":"🤖","provider":"codex",
                "access":"read-only","secrets":["masked-id"]
            })
        );
        assert_eq!(
            commit.group,
            Some(crate::model::GroupPick::Id("group".into()))
        );
        assert_eq!(
            Value::Object(commit.appearance.clone()),
            json!({"avatar_shape":"shape_09"})
        );
        assert!(!upgrade_finished(
            &mut s,
            3,
            commit.sequence,
            Err("stale".into())
        ));
        assert!(upgrade_finished(
            &mut s,
            4,
            commit.sequence,
            Err("offline".into())
        ));
        assert_eq!(s.local_chats.picks.len(), 2);
        assert_eq!(s.local_chats.secrets, ["masked-id"]);
        assert_eq!(s.local_chats.error.as_deref(), Some("offline"));
        submit(
            &mut s,
            String::new(),
            "🤖".into(),
            Some(crate::model::GroupPick::Id("group".into())),
            String::new(),
        );
        let Some(Action::UpgradeLocalChats(commit)) = s.actions.pop() else {
            panic!("expected explicit retry");
        };
        assert!(upgrade_finished(
            &mut s,
            4,
            commit.sequence,
            Ok(Upgraded {
                bot: json!({"id":"created","name":"Imported Bot"}),
                settings_error: Some("group unavailable".into()),
            })
        ));
        assert_eq!(s.selected.as_deref(), Some("created"));
        assert!(s.panel.is_none());
        assert!(!s.local_chats.has_picks());
        assert_eq!(s.error.as_deref(), Some("group unavailable"));
        assert!(
            s.actions
                .iter()
                .all(|action| !matches!(action, Action::UpgradeLocalChats(_)))
        );
    }

    #[test]
    fn zero_secret_preview_auto_submits_while_secret_or_partial_preview_pauses_and_collapses() {
        let mut s = dialog();
        let sample = listing();
        let pick = sample.chats[0].pick.clone();
        s.local_chats.expanded = true;
        s.local_chats.tab = Tab::LocalCli;
        s.local_chats.listing = Some(sample);
        toggle_pick(&mut s, &pick);

        // Zero-secret, zero-warning preview auto-submits immediately when Create was already clicked.
        submit(
            &mut s,
            "My Bot".into(),
            "🤖".into(),
            None,
            "帮我整理项目周报".into(),
        );
        let Some(Action::ReadLocalChats(read)) = s.actions.pop() else {
            panic!("expected preview request");
        };
        let clean_preview: Preview = serde_json::from_value(json!({
            "name": "Clean Bot",
            "provider": "codex",
            "access": "read-only",
            "folders": [],
            "secrets": [],
            "accepted_chats": 1,
            "skipped_chats": 0,
            "accepted_files": 0,
            "skipped_files": 0,
            "skipped": []
        }))
        .unwrap();
        assert!(read_finished(
            &mut s,
            read,
            Ok(ReadReply::Previewed(clean_preview))
        ));
        assert!(matches!(
            s.actions.last(),
            Some(Action::UpgradeLocalChats(commit))
                if commit.body.name == "My Bot"
                    && commit.body.purpose == "帮我整理项目周报"
                    && commit.body.secrets.is_empty()
        ));

        // Partial-import preview (skipped chats/files, even with 0 secrets) MUST NOT auto-submit.
        let mut s_partial = dialog();
        s_partial.local_chats.expanded = true;
        s_partial.local_chats.paste = TextEdit::new("Memory");
        submit(
            &mut s_partial,
            "Partial Bot".into(),
            "🤖".into(),
            None,
            String::new(),
        );
        let Some(Action::ReadLocalChats(read_partial)) = s_partial.actions.pop() else {
            panic!("expected preview request");
        };
        let partial_preview: Preview = serde_json::from_value(json!({
            "name": "Partial Bot",
            "provider": "codex",
            "access": "full",
            "folders": [],
            "secrets": [],
            "accepted_chats": 50,
            "skipped_chats": 12,
            "accepted_files": 1,
            "skipped_files": 1,
            "skipped": [
                {"source": "bad.json", "reason": "不支持这个 JSON 文件的格式", "count": 1},
                {"source": "对话导入", "reason": "超过单次 50 段对话上限，已按时间保留最新的 50 段", "count": 12}
            ]
        }))
        .unwrap();
        assert!(read_finished(
            &mut s_partial,
            read_partial,
            Ok(ReadReply::Previewed(partial_preview))
        ));
        assert!(
            s_partial.actions.is_empty(),
            "partial import must pause for explicit confirmation"
        );
        assert!(s_partial.local_chats.create.is_none());
        assert!(!s_partial.local_chats.expanded);
        let shown = s_partial.local_chats.preview.as_ref().unwrap();
        assert_eq!(shown.accepted_chats, 50);
        assert_eq!(shown.skipped_chats, 12);
        assert_eq!(shown.skipped_files, 1);
        assert_eq!(shown.skipped.len(), 2);

        // Explicit second submit proceeds with creating the Bot.
        submit(
            &mut s_partial,
            "Partial Bot".into(),
            "🤖".into(),
            None,
            String::new(),
        );
        assert!(matches!(
            s_partial.actions.last(),
            Some(Action::UpgradeLocalChats(commit)) if commit.body.name == "Partial Bot"
        ));

        // Secret-bearing preview pauses create and collapses the tabs to surface the secrets.
        let mut s2 = dialog();
        let sample2 = listing();
        let pick2 = sample2.chats[0].pick.clone();
        s2.local_chats.expanded = true;
        s2.local_chats.tab = Tab::LocalCli;
        s2.local_chats.listing = Some(sample2);
        toggle_pick(&mut s2, &pick2);
        submit(
            &mut s2,
            "Secret Bot".into(),
            "🤖".into(),
            None,
            String::new(),
        );
        let Some(Action::ReadLocalChats(read2)) = s2.actions.pop() else {
            panic!("expected preview request");
        };
        assert!(read_finished(
            &mut s2,
            read2,
            Ok(ReadReply::Previewed(preview()))
        ));
        assert!(s2.actions.is_empty());
        assert!(s2.local_chats.create.is_none());
        assert!(!s2.local_chats.expanded);
        assert!(s2.local_chats.preview.is_some());
    }

    #[test]
    fn same_basename_files_from_different_folders_are_both_kept_disambiguated_and_removable() {
        let dir = tempfile::tempdir().unwrap();
        let dir_a = dir.path().join("chatgpt-jan");
        let dir_b = dir.path().join("chatgpt-feb");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let file_a = dir_a.join("conversations.json");
        let file_b = dir_b.join("conversations.json");
        std::fs::write(&file_a, r#"[{"title":"Jan"}]"#).unwrap();
        std::fs::write(&file_b, r#"[{"title":"Feb"}]"#).unwrap();

        let mut s = dialog();
        let batch = load_picked_files(vec![file_a.clone(), file_b.clone()]);
        assert!(batch.skipped.is_empty());
        assert_eq!(batch.files.len(), 2);
        add_files(&mut s, batch);

        assert_eq!(s.local_chats.files.len(), 2);
        assert_ne!(s.local_chats.files[0].id, s.local_chats.files[1].id);
        assert_eq!(
            s.local_chats.files[0].content.as_deref(),
            Some(r#"[{"title":"Jan"}]"#)
        );
        assert_eq!(
            s.local_chats.files[1].content.as_deref(),
            Some(r#"[{"title":"Feb"}]"#)
        );

        let labels = file_display_labels(&s.local_chats.files);
        assert_eq!(
            labels,
            vec![
                "chatgpt-jan/conversations.json",
                "chatgpt-feb/conversations.json"
            ]
        );

        // Re-adding the exact same full path updates in place instead of duplicating.
        std::fs::write(&file_a, r#"[{"title":"Jan-updated"}]"#).unwrap();
        add_files(&mut s, load_picked_files(vec![file_a.clone()]));
        assert_eq!(s.local_chats.files.len(), 2);
        assert_eq!(
            s.local_chats.files[0].content.as_deref(),
            Some(r#"[{"title":"Jan-updated"}]"#)
        );

        let mut rt = rune::Runtime::new(
            s,
            |s, _| files_tab(s, &crate::theme::for_state(s), false).w(420.0),
            (460.0, 600.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        for (index, label) in labels.iter().enumerate() {
            let id = &rt.state.local_chats.files[index].id;
            let key = format!("migration-file-remove-{id}");
            assert!(rt.elements().iter().any(|e| {
                e.key.as_deref() == Some(key.as_str())
                    && e.label.as_deref().is_some_and(|name| name.contains(label))
            }));
        }
        let s = &mut rt.state;
        // Removing one by its unique ID leaves the other intact.
        let id_a = s.local_chats.files[0].id.clone();
        remove_file(s, &id_a);
        assert_eq!(s.local_chats.files.len(), 1);
        assert_eq!(
            s.local_chats.files[0].content.as_deref(),
            Some(r#"[{"title":"Feb"}]"#)
        );
        assert_eq!(
            file_display_labels(&s.local_chats.files),
            vec!["conversations.json"]
        );
    }

    #[test]
    fn file_picker_enforces_limits_without_silent_drops_and_guards_closed_or_locked_dialog() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for i in 0..22 {
            let p = dir.path().join(format!("note-{i:02}.md"));
            std::fs::write(&p, format!("Note {i}")).unwrap();
            paths.push(p);
        }

        // Closed dialog ignores late async picker results.
        let mut closed = dialog();
        closed.panel = None;
        add_files(&mut closed, load_picked_files(paths[..2].to_vec()));
        assert!(closed.local_chats.files.is_empty());

        // Picking 22 files keeps 20 and reports a clear notice for the 2 skipped files.
        let mut s = dialog();
        add_files(&mut s, load_picked_files(paths));
        assert_eq!(s.local_chats.files.len(), FILE_LIMIT);
        let notice = s
            .local_chats
            .file_notice
            .as_deref()
            .expect("expected skip notice for files over limit");
        assert!(notice.contains("2"), "{notice}");

        // Total wire size budget prevents exceeding the 32 MiB request limit across multiple files.
        let mut s_big = dialog();
        let big_1 = ImportedFile {
            name: "a.zip".into(),
            content: None,
            content_base64: Some("A".repeat(16 * 1024 * 1024)),
            id: "/tmp/a.zip".into(),
            path: None,
            size: 12 * 1024 * 1024,
            wire_bytes: 16 * 1024 * 1024 + 128,
        };
        let big_2 = ImportedFile {
            name: "b.zip".into(),
            content: None,
            content_base64: Some("B".repeat(16 * 1024 * 1024)),
            id: "/tmp/b.zip".into(),
            path: None,
            size: 12 * 1024 * 1024,
            wire_bytes: 16 * 1024 * 1024 + 128,
        };
        add_files(
            &mut s_big,
            PickedBatch {
                files: vec![big_1, big_2],
                skipped: Vec::new(),
            },
        );
        assert_eq!(s_big.local_chats.files.len(), 1);
        assert!(s_big.local_chats.file_notice.is_some());
    }

    #[test]
    fn pasted_memory_and_imported_files_flow_through_preview_and_upgrade() {
        let mut s = dialog();
        s.local_chats.expanded = true;
        s.local_chats.paste = TextEdit::new("# 我的偏好\n\n使用中文回答，结论先行。");
        add_files(
            &mut s,
            PickedBatch {
                files: vec![ImportedFile {
                    name: "CLAUDE.md".into(),
                    content: Some("Always run tests before shipping.".into()),
                    content_base64: None,
                    id: "/tmp/CLAUDE.md".into(),
                    path: Some(PathBuf::from("/tmp/CLAUDE.md")),
                    size: 32,
                    wire_bytes: 170,
                }],
                skipped: Vec::new(),
            },
        );
        assert!(s.local_chats.has_picks());
        submit(&mut s, String::new(), "✨".into(), None, String::new());
        let Some(Action::ReadLocalChats(read)) = s.actions.pop() else {
            panic!("expected preview");
        };
        let ReadKind::Preview(payload) = &read.kind else {
            panic!("expected preview payload");
        };
        assert!(payload.chats.is_empty());
        assert_eq!(
            payload.pasted_text.as_deref(),
            Some("# 我的偏好\n\n使用中文回答，结论先行。")
        );
        assert_eq!(payload.files.len(), 1);
        assert_eq!(payload.files[0].name, "CLAUDE.md");

        // Preview without secrets or warnings auto-submits upgrade with pasted + files payload.
        let clean_preview: Preview = serde_json::from_value(json!({
            "name": "我的偏好",
            "provider": "gemini",
            "access": "full",
            "folders": [],
            "secrets": []
        }))
        .unwrap();
        assert!(read_finished(
            &mut s,
            read,
            Ok(ReadReply::Previewed(clean_preview))
        ));
        let Some(Action::UpgradeLocalChats(commit)) = s.actions.pop() else {
            panic!("expected upgrade");
        };
        assert_eq!(commit.body.name, "我的偏好");
        assert_eq!(commit.body.provider, "gemini");
        assert_eq!(commit.body.payload.files.len(), 1);
        assert!(commit.body.payload.pasted_text.is_some());
    }

    #[test]
    fn ready_to_create_and_disconnected_respect_picked_provider_and_clear_pending_create() {
        let mut s = dialog();
        s.local_chats.preview = Some(
            serde_json::from_value(json!({
                "name": "Bot",
                "provider": null,
                "access": "full",
                "folders": [],
                "secrets": []
            }))
            .unwrap(),
        );
        assert!(!s.local_chats.ready_to_create(None));
        assert!(s.local_chats.ready_to_create(Some("claude")));

        s.local_chats.create = Some(("Bot".into(), "🤖".into(), None, String::new()));
        s.local_chats.disconnected();
        assert!(s.local_chats.create.is_none());
    }

    #[test]
    fn paste_textarea_preserves_preview_on_focus_and_ignores_enter_during_ime_preedit() {
        let mut s = dialog();
        s.local_chats.expanded = true;
        s.local_chats.tab = Tab::Paste;
        s.local_chats.paste = TextEdit::new("existing memory");
        s.local_chats.preview = Some(
            serde_json::from_value(json!({
                "name": "Bot",
                "provider": "codex",
                "access": "full",
                "folders": [],
                "secrets": []
            }))
            .unwrap(),
        );
        let mut rt = rune::Runtime::new(
            s,
            |s, _| picker(s, &crate::theme::for_state(s)).w(420.0),
            (460.0, 600.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("migration-paste-input").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(
            rt.state.local_chats.preview.is_some(),
            "focusing the paste textarea must not invalidate preview"
        );
        // During active IME composition, Enter must not insert a raw newline.
        rt.ime(rune::Ime::Preedit("ni".into(), Some((0, 2)), Vec::new()));
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(!rt.state.local_chats.paste.text.contains('\n'));
    }
}
