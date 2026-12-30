//! Remote screen: the owner looking at one of their computers from this device, and using it once
//! they hold control. Video where both ends can (`crate::video`), else the picture asked for
//! again and again; the rules are in `docs/computer-use.md`.
use super::{note, small_action, tr};
use crate::model::{Action, State};
use crate::view::badge::Tone;
use crate::view::choice_group::{Choice, ChoiceGroup};
use genmubot_client_core::Api;
use genmubot_client_core::i18n::t;
use rune::{Drag, El, Phase, Pixels, PointerButton, SurfaceFit, col, el, row, text};
use rune_kit::{Kit, TextInput};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

mod browser;
mod controls;
mod input;
mod terminal;

pub(crate) use browser::{BrowserState, display_host};
pub(crate) use controls::overlays;
use input::{
    LONG, MOVE_INTERVAL, StickyMods, TRACKPAD_GAIN, at_zoomed, button_name, clamp_pan,
    click_inputs, mouse_button_input, move_input, pressed_with, scroll_input, wire_modifiers,
    zoom_modifier,
};

pub(crate) const PAGE: &str = "screen";
/// Before the next picture, after one that changed and after one that did not: a screen that
/// moves is followed as fast as the pictures arrive, where no video comes.
const MOVING: Duration = Duration::from_millis(60);
const STILL: Duration = Duration::from_millis(400);
/// Virtual browser JPEG polling pace: snappier while held or changing, gentler while watching.
const VIRTUAL_HELD: Duration = Duration::from_millis(150);
const VIRTUAL_WATCHING: Duration = Duration::from_millis(350);
/// Who holds the computer is asked about this often, as it was when a picture came about once
/// a second, not with every picture: each question waits its turn on the one connection the
/// pictures use.
const STATUS: Duration = Duration::from_secs(1);
/// Interval between connection latency probes.
const PING_INTERVAL: Duration = Duration::from_secs(5);
/// Interval between automatic bidirectional clipboard checks.
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// File upload chunk size (256 KiB raw before base64).
const UPLOAD_CHUNK_BYTES: usize = 256 * 1024;
/// Maximum size per uploaded file (matches server `MAX_UPLOAD_BYTES`, 64 MiB).
const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum interval between two taps in virtual trackpad mode to start a live drag.
const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(320);
const TEXT: &str = "screen-text";
/// A phone has no keyboard of its own to send: it types into a field instead.
const TOUCH: bool = cfg!(any(target_os = "ios", target_os = "android"));

/// Stream quality preset passed to `POST /api/computers/{id}/stream`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Quality {
    Smooth,
    #[default]
    Hd,
    Original,
}

impl Quality {
    pub(super) fn key(self) -> &'static str {
        match self {
            Quality::Smooth => "smooth",
            Quality::Hd => "hd",
            Quality::Original => "original",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Quality::Smooth => "流畅",
            Quality::Hd => "高清",
            Quality::Original => "原画",
        }
    }

    pub(super) fn detail(self) -> String {
        match self {
            Quality::Smooth => "30 fps\u{2003}1280px\u{2003}4 Mbps".into(),
            Quality::Hd => "60 fps\u{2003}1920px\u{2003}10 Mbps".into(),
            Quality::Original => format!("120 fps\u{2003}{}\u{2003}25 Mbps", tr("原分辨率")),
        }
    }

    pub(super) fn fps(self) -> u32 {
        match self {
            Quality::Smooth => 30,
            Quality::Hd => 60,
            Quality::Original => 120,
        }
    }

    pub(super) fn long_edge(self) -> Option<u32> {
        match self {
            Quality::Smooth => Some(1280),
            Quality::Hd => Some(1920),
            Quality::Original => None,
        }
    }

    pub(super) fn bitrate(self) -> u64 {
        match self {
            Quality::Smooth => 3_000_000,
            Quality::Hd => 8_000_000,
            Quality::Original => 20_000_000,
        }
    }

    pub(super) fn bitrate_max(self) -> u64 {
        match self {
            Quality::Smooth => 4_000_000,
            Quality::Hd => 10_000_000,
            Quality::Original => 25_000_000,
        }
    }
}

/// One monitor reported by `POST /api/computers/{id}/displays`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisplayInfo {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) primary: bool,
}

/// Shared progress handle for background drag-and-drop chunked file uploads.
#[derive(Clone, Debug)]
pub(crate) struct UploadProgress {
    sent_bytes: Arc<AtomicU64>,
    total_bytes: Arc<AtomicU64>,
    current_name: Arc<Mutex<String>>,
}

impl PartialEq for UploadProgress {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.sent_bytes, &other.sent_bytes)
    }
}

impl UploadProgress {
    fn new(name: String, total: u64) -> Self {
        Self {
            sent_bytes: Arc::new(AtomicU64::new(0)),
            total_bytes: Arc::new(AtomicU64::new(total)),
            current_name: Arc::new(Mutex::new(name)),
        }
    }

    pub(super) fn sent(&self) -> u64 {
        self.sent_bytes.load(Ordering::Acquire)
    }

    pub(super) fn snapshot(&self) -> (String, u8) {
        let name = self.current_name.lock().unwrap().clone();
        let total = self.total_bytes.load(Ordering::Acquire);
        let sent = self.sent_bytes.load(Ordering::Acquire);
        let pct = sent
            .saturating_mul(100)
            .checked_div(total)
            .unwrap_or(0)
            .min(100) as u8;
        (name, pct)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ask {
    Computers,
    /// Opens the system prompts on that Mac, for whoever sits at it.
    Permissions(String),
    Control(bool),
    Input(Value),
    /// The next picture of this visit after `wait`, unless it is still the one marked `seen`.
    /// With the video showing, only the wait: it paces the questions about who holds it.
    Frame {
        seen: String,
        wait: Duration,
        streamed: bool,
        display: Option<String>,
    },
    /// A step of a Linux computer's shell: keys to write, or what it says next.
    Terminal(Value),
    /// The screen as video, where this device decodes it.
    Video {
        quality: Quality,
        display: Option<String>,
        audio: bool,
        stream_id: u64,
    },
    /// Enumerates monitors on the selected computer.
    Displays,
    /// Measures round-trip latency to the selected computer.
    Ping,
    /// Wake or lock the remote computer's display.
    Power(&'static str),
    /// Reads text from the remote computer's clipboard.
    ClipboardRead {
        silent: bool,
    },
    /// Writes text to the remote computer's clipboard.
    ClipboardWrite(String),
    /// Streams local dropped files in 256 KiB base64 chunks to the remote desktop.
    UploadFiles {
        files: Vec<PathBuf>,
        progress: UploadProgress,
    },
    /// Virtual browser navigation / close command (`POST /api/computers/virtual:<id>/browser`).
    Browser(Value),
}

#[derive(Clone, Debug)]
pub struct Request {
    session: u32,
    visit: u64,
    computer: String,
    ask: Ask,
    cancelled: Arc<AtomicBool>,
    /// Set when an input has landed: the picture waiting its turn is taken at once.
    hurry: Arc<AtomicBool>,
}

#[derive(Debug)]
pub(crate) enum Answer {
    Computers(Value),
    Sent,
    /// Its mark and, when it changed, the picture with its width over its height and pixel width.
    Frame(String, Option<(Pixels, f32, u32)>),
    /// Virtual browser JPEG frame along with live URL/title/navigation/control state.
    VirtualFrame {
        mark: String,
        picture: Option<(Pixels, f32, u32)>,
        state: Value,
    },
    /// Reply from `POST /api/computers/virtual:<id>/browser`.
    Browser(Value),
    Terminal(Value),
    /// Held as its stop, so a reply the page throws away stops reading too.
    Video(Stream),
    Displays(Vec<DisplayInfo>),
    Ping(u32),
    Power(&'static str),
    ClipboardRead {
        text: String,
        silent: bool,
    },
    ClipboardWritten,
    Uploaded {
        count: usize,
        last_name: String,
    },
}

/// The video of the computer on the page; stops reading when the page lets go of it.
#[derive(Debug)]
pub(crate) struct Stream(Arc<crate::video::Feed>);
impl Drop for Stream {
    fn drop(&mut self) {
        self.0.stop();
    }
}

pub(crate) struct Screen {
    computers: Option<Value>,
    /// The computer on the page, by id; kept from one visit to the next.
    chosen: Option<String>,
    /// The computer this device is, which it cannot look at from itself.
    here: Option<String>,
    /// The list of computers is open.
    listing: bool,
    /// Drops replies from before the page reopened or control was invalidated.
    visit: u64,
    cancelled: Arc<AtomicBool>,
    hurry: Arc<AtomicBool>,
    control: Option<Request>,
    watching: bool,
    /// When who holds the computer was last asked about.
    asked: Option<Instant>,
    /// The last picture failed and is being asked for once more before the page says so.
    retried: bool,
    frame: Option<(String, Pixels, f32)>,
    frame_width: u32,
    video: Option<Stream>,
    /// Monotonic id for the active video stream request, so preset/display switches drop stale feeds.
    stream_id: u64,
    /// Selected video quality / FPS preset.
    quality: Quality,
    /// Opt-in remote system audio streaming and instant local mute toggle.
    audio_enabled: bool,
    audio_muted: bool,
    /// Monitors reported by the remote computer.
    displays: Vec<DisplayInfo>,
    displays_fetched: bool,
    selected_display: Option<String>,
    /// Measured RTT in ms from periodic 5s ping probes.
    rtt_ms: Option<u32>,
    last_ping: Option<Instant>,
    ping_in_flight: bool,
    ping_unsupported: bool,
    /// Whether the connection stats HUD pill shows full details.
    show_stats: bool,
    /// Smart Mac↔Win modifier mapping (Cmd↔Ctrl across OSes).
    map_modifiers: bool,
    /// The computer on the page sends no video: pictures it is, until the page reopens.
    stills: bool,
    /// The picture viewport as laid out, for pointer and wheel coordinate mapping.
    size: [f32; 2],
    /// Local zoom scale (`1.0` = fit window, `> 1.0` = zoomed / 100% native).
    zoom: f32,
    pan: [f32; 2],
    pan_grab: [f32; 2],
    pan_mode: bool,
    pressed: Option<Instant>,
    drag_button: Option<&'static str>,
    drag_active: bool,
    drag_mods: Vec<&'static str>,
    drag_pos: [f32; 2],
    /// Latest pointer move waiting for the 60 Hz throttle slot (coalesced, never queues).
    pending_move: Option<[f32; 2]>,
    last_move_sent: Option<Instant>,
    /// Wheel travel not sent yet, where on the picture it was made, and smooth/modifier metadata.
    wheel: [f32; 2],
    wheel_at: [f32; 2],
    wheel_smooth: bool,
    wheel_mods: Vec<&'static str>,
    /// Sticky modifiers toggled on the mobile shortcut bar.
    sticky: StickyMods,
    /// Virtual trackpad mode (relative pointer cursor) vs direct touch mode on mobile.
    trackpad_mode: bool,
    cursor: [f32; 2],
    trackpad_start: [f32; 2],
    trackpad_dragging: bool,
    last_tap: Option<Instant>,
    mobile_bar_open: bool,
    mobile_keyboard_open: bool,
    /// Bidirectional clipboard auto-sync state.
    auto_clipboard: bool,
    clipboard_in_flight: bool,
    last_clipboard_poll: Option<Instant>,
    last_local_clipboard: Option<u64>,
    last_remote_clipboard: Option<u64>,
    pending_local_copy: Option<String>,
    /// Lock-screen confirmation dialog state.
    confirm_lock: bool,
    /// Local file drag-and-drop hover and active upload state.
    drop_hover: bool,
    upload: Option<UploadProgress>,
    upload_seen_bytes: u64,
    toast: Option<(String, Instant)>,
    /// Input goes one at a time, in the order it was made.
    outbox: VecDeque<Value>,
    sending: bool,
    input_blocked: bool,
    /// Native focus and composition belong to the displayed remote picture.
    keyboard: rune::TextEdit,
    failed: Option<String>,
    term: terminal::Term,
    /// Mirror of the terminal's visible screen text so docked actions can quote recent output.
    term_mirror: Option<vt100::Parser>,
    term_mirror_shell: u64,
    term_mirror_next: u64,
    /// A bot's folder instead of a computer: only its shell is on the page.
    bot: Option<Value>,
    /// Synthetic computer entry when a personal virtual browser is docked in `chat_side`
    /// (or immediately after popping out into `screen::PAGE` before `/computers` arrives).
    virtual_dock: Option<Value>,
    /// Live URL, title, navigation, and takeover state for the active virtual browser.
    pub(super) browser: BrowserState,
}

impl Screen {
    pub(crate) fn has_active_preedit(&self) -> bool {
        self.keyboard.preedit().is_some()
            || self.term.keyboard.preedit().is_some()
            || self.browser.url_draft.preedit().is_some()
    }
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            computers: None,
            chosen: None,
            here: None,
            listing: false,
            visit: 0,
            cancelled: Arc::default(),
            hurry: Arc::default(),
            control: None,
            watching: false,
            asked: None,
            retried: false,
            frame: None,
            frame_width: 0,
            video: None,
            stream_id: 0,
            quality: Quality::default(),
            audio_enabled: false,
            audio_muted: false,
            displays: Vec::new(),
            displays_fetched: false,
            selected_display: None,
            rtt_ms: None,
            last_ping: None,
            ping_in_flight: false,
            ping_unsupported: false,
            show_stats: true,
            map_modifiers: true,
            stills: false,
            size: [0.0, 0.0],
            zoom: 1.0,
            pan: [0.0, 0.0],
            pan_grab: [0.0, 0.0],
            pan_mode: false,
            pressed: None,
            drag_button: None,
            drag_active: false,
            drag_mods: Vec::new(),
            drag_pos: [0.0, 0.0],
            pending_move: None,
            last_move_sent: None,
            wheel: [0.0, 0.0],
            wheel_at: [0.0, 0.0],
            wheel_smooth: false,
            wheel_mods: Vec::new(),
            sticky: StickyMods::default(),
            trackpad_mode: false,
            cursor: [0.5, 0.5],
            trackpad_start: [0.5, 0.5],
            trackpad_dragging: false,
            last_tap: None,
            mobile_bar_open: true,
            mobile_keyboard_open: TOUCH,
            auto_clipboard: false,
            clipboard_in_flight: false,
            last_clipboard_poll: None,
            last_local_clipboard: None,
            last_remote_clipboard: None,
            pending_local_copy: None,
            confirm_lock: false,
            drop_hover: false,
            upload: None,
            upload_seen_bytes: 0,
            toast: None,
            outbox: VecDeque::new(),
            sending: false,
            input_blocked: false,
            keyboard: rune::TextEdit::default(),
            failed: None,
            term: terminal::Term::default(),
            term_mirror: None,
            term_mirror_shell: 0,
            term_mirror_next: 0,
            bot: None,
            virtual_dock: None,
            browser: BrowserState::default(),
        }
    }
}

pub(crate) fn is_virtual(id: &str) -> bool {
    id.starts_with("virtual:")
}

fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn clipboard_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    normalized.hash(&mut hasher);
    hasher.finish()
}

fn valid(computer: &str) -> bool {
    if computer.is_empty() || computer.len() > 100 {
        return false;
    }
    if let Some(bot_id) = computer.strip_prefix("virtual:") {
        valid_token(bot_id)
    } else {
        valid_token(computer)
    }
}

fn parse_displays(reply: &Value) -> Vec<DisplayInfo> {
    reply["displays"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, item)| DisplayInfo {
            id: item["id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| item["id"].as_u64().map(|n| n.to_string()))
                .or_else(|| item["index"].as_u64().map(|n| n.to_string()))
                .unwrap_or_else(|| i.to_string()),
            name: item["name"].as_str().unwrap_or_default().to_owned(),
            width: item["width"].as_u64().unwrap_or_default() as u32,
            height: item["height"].as_u64().unwrap_or_default() as u32,
            primary: item["main"]
                .as_bool()
                .or_else(|| item["primary"].as_bool())
                .unwrap_or(i == 0),
        })
        .collect()
}

fn virtual_frame_body(seen: &str) -> Value {
    json!({"seen": seen})
}

pub(crate) fn fetch(api: &Api, request: &Request) -> Result<Answer, String> {
    let current = || {
        api.session() == Some(request.session)
            && api.is_current()
            && (request.ask == Ask::Control(false) || !request.cancelled.load(Ordering::Acquire))
    };
    if !current() {
        return Err(tr("后台已变化，请重新读取。"));
    }
    let path = |leaf: &str| format!("/computers/{}/{leaf}", request.computer);
    match &request.ask {
        Ask::Computers => api.get("/computers").map(Answer::Computers),
        Ask::Control(held) => api
            .post(
                &path(if *held && !is_virtual(&request.computer) {
                    "control?screen=true"
                } else {
                    "control"
                }),
                json!({"held":held}),
            )
            .map(Answer::Computers),
        Ask::Permissions(_) => api
            .post(&path("permissions"), json!({}))
            .map(Answer::Computers),
        Ask::Input(body) => api.post(&path("input"), body.clone()).map(|_| Answer::Sent),
        Ask::Video {
            quality,
            display,
            audio,
            ..
        } => {
            let (api, path) = (api.clone(), path("stream"));
            let body = video_stream_body(*quality, display.as_deref(), *audio);
            Ok(Answer::Video(Stream(crate::video::watch(move || {
                api.stream(&path, body)
            }))))
        }
        Ask::Frame {
            seen,
            wait,
            streamed: true,
            display,
        } => {
            rest(*wait, &request.hurry);
            // The video may come straight from the computer, past the primary that keeps the
            // turn: saying so is what keeps it. An older primary refuses, and has its own way.
            if current() {
                let mut body = json!({"seen":seen,"watching":true});
                if let Some(display) = display {
                    body["display"] = json!(display);
                }
                let _ = api.post(&path("screen"), body);
            }
            Ok(Answer::Frame(seen.clone(), None))
        }
        Ask::Frame {
            seen,
            wait,
            display,
            ..
        } => {
            rest(*wait, &request.hurry);
            if !current() {
                return Err(tr("后台已变化，请重新读取。"));
            }
            if is_virtual(&request.computer) {
                let reply = api.post(&path("screen"), virtual_frame_body(seen))?;
                let mark = reply["mark"].as_str().unwrap_or_default().to_owned();
                let picture = reply["image"].as_str().map(decode).transpose()?;
                return Ok(Answer::VirtualFrame {
                    mark,
                    picture,
                    state: reply,
                });
            }
            let mut body = json!({"seen":seen});
            if let Some(display) = display {
                body["display"] = json!(display);
            }
            let reply = api.post(&path("screen"), body)?;
            let mark = reply["mark"].as_str().unwrap_or_default().to_owned();
            let picture = reply["image"].as_str().map(decode).transpose()?;
            Ok(Answer::Frame(mark, picture))
        }
        // A read waits up to 8 seconds for the shell to say something.
        Ask::Terminal(body) => api
            .post_slow(&path("terminal"), body.clone(), 20)
            .map(Answer::Terminal),
        Ask::Displays => api
            .post(&path("displays"), json!({}))
            .map(|reply| Answer::Displays(parse_displays(&reply))),
        Ask::Ping => {
            let started = Instant::now();
            api.post(&path("ping"), json!({}))?;
            Ok(Answer::Ping(
                started.elapsed().as_millis().min(u32::MAX as u128) as u32,
            ))
        }
        Ask::Power(action) => api
            .post(&path("power"), json!({"action": action}))
            .map(|_| Answer::Power(action)),
        Ask::ClipboardRead { silent } => {
            let reply = api.post(&path("clipboard"), json!({"action": "read"}))?;
            let text = reply["text"]
                .as_str()
                .or_else(|| reply["content"].as_str())
                .unwrap_or_default()
                .to_owned();
            Ok(Answer::ClipboardRead {
                text,
                silent: *silent,
            })
        }
        Ask::ClipboardWrite(text) => api
            .post(&path("clipboard"), json!({"action": "write", "text": text}))
            .map(|_| Answer::ClipboardWritten),
        Ask::UploadFiles { files, progress } => {
            upload_files(api, &path("files"), files, progress, &current)
        }
        Ask::Browser(body) => api
            .post(&path("browser"), body.clone())
            .map(Answer::Browser),
    }
}

struct PreparedUpload {
    path: PathBuf,
    name: String,
    size: u64,
}

fn prepare_upload_files(
    files: &[PathBuf],
    max_bytes: u64,
) -> Result<(Vec<PreparedUpload>, u64), String> {
    let mut total_all = 0u64;
    let mut prepared: Vec<PreparedUpload> = Vec::new();
    for path in files {
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        if size > max_bytes {
            return Err(genmubot_client_core::i18n::t_server("附件过大"));
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned();
        total_all = total_all.saturating_add(size);
        prepared.push(PreparedUpload {
            path: path.clone(),
            name,
            size,
        });
    }
    if prepared.is_empty() {
        return Err(tr("只能发送本地文件"));
    }
    Ok((prepared, total_all))
}

fn upload_files(
    api: &Api,
    endpoint: &str,
    files: &[PathBuf],
    progress: &UploadProgress,
    current: &dyn Fn() -> bool,
) -> Result<Answer, String> {
    use base64::Engine;
    use std::io::Read;

    let (prepared, total_all) = prepare_upload_files(files, MAX_UPLOAD_BYTES)?;
    progress
        .total_bytes
        .store(total_all.max(1), Ordering::Release);
    let mut sent_all = 0u64;
    let mut last_name = String::new();
    let mut buf = vec![0u8; UPLOAD_CHUNK_BYTES];
    for item in &prepared {
        *progress.current_name.lock().unwrap() = item.name.clone();
        last_name = item.name.clone();
        let mut file = std::fs::File::open(&item.path).map_err(|_| tr("无法读取本地文件"))?;
        let transfer_id = Api::request_id();
        let mut offset = 0u64;
        loop {
            if !current() {
                return Err(tr("后台已变化，请重新读取。"));
            }
            let read = file.read(&mut buf).map_err(|_| tr("无法读取本地文件"))?;
            let is_final = read == 0 || offset.saturating_add(read as u64) >= item.size;
            let encoded = base64::engine::general_purpose::STANDARD.encode(&buf[..read]);
            api.post_slow(
                endpoint,
                json!({
                    "action": "upload_chunk",
                    "transfer_id": transfer_id,
                    "name": item.name,
                    "target": "desktop",
                    "offset": offset,
                    "total": item.size,
                    "data": encoded,
                    "final": is_final,
                }),
                60,
            )?;
            offset = offset.saturating_add(read as u64);
            sent_all = sent_all.saturating_add(read as u64);
            progress.sent_bytes.store(sent_all, Ordering::Release);
            if is_final {
                break;
            }
        }
    }
    Ok(Answer::Uploaded {
        count: prepared.len(),
        last_name,
    })
}

/// Waits out the time between pictures, or until an input has landed.
fn rest(wait: Duration, hurry: &AtomicBool) {
    let until = Instant::now() + wait;
    while Instant::now() < until && !hurry.swap(false, Ordering::AcqRel) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn decode(encoded: &str) -> Result<(Pixels, f32, u32), String> {
    use base64::Engine;
    let invalid = || tr("读不了这张图片");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| invalid())?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .map_err(|_| invalid())?
        .into_rgba8();
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return Err(invalid());
    }
    let pixels = Pixels::new();
    pixels.set(w, h, image.into_raw());
    Ok((pixels, w as f32 / h as f32, w))
}

/// The computers that can be looked at: the owner's Macs and Windows PCs that run Genmubot; a
/// Linux computer's shell. Phones cannot.
fn able(s: &State) -> impl Iterator<Item = &Value> {
    let computers = s.screen.computers.as_ref();
    computers
        .and_then(|found| found["computers"].as_array())
        .into_iter()
        .flatten()
        .filter(|c| {
            (c["screen"] == true || terminal::is_terminal(c)) && c["id"].as_str().is_some_and(valid)
        })
        .filter(|c| !here(s, c))
}

fn here(s: &State, computer: &Value) -> bool {
    s.screen.here.is_some() && computer["id"].as_str() == s.screen.here.as_deref()
}

/// The one the page opens on.
fn first(s: &State) -> Option<String> {
    able(s).next()?["id"].as_str().map(str::to_owned)
}

/// The computer on the page (or currently docked inside `chat_side`).
fn computer(s: &State) -> Option<&Value> {
    s.screen.bot.as_ref().or_else(|| {
        if s.panel.as_deref() == Some(PAGE) {
            able(s)
                .find(|c| c["id"].as_str() == s.screen.chosen.as_deref())
                .or_else(|| {
                    s.screen
                        .virtual_dock
                        .as_ref()
                        .filter(|v| v["id"].as_str() == s.screen.chosen.as_deref())
                })
        } else {
            s.screen
                .virtual_dock
                .as_ref()
                .or_else(|| able(s).find(|c| c["id"].as_str() == s.screen.chosen.as_deref()))
        }
    })
}

pub(crate) fn for_bot(s: &State) -> bool {
    s.screen.bot.is_some()
}

/// The current target is a personal bot's virtual browser (`virtual:<bot_id>`).
pub(crate) fn for_virtual(s: &State) -> bool {
    computer(s)
        .and_then(|c| c["id"].as_str())
        .is_some_and(is_virtual)
}

/// Whether the virtual browser is currently active — either popped out in `screen::PAGE`
/// or docked inside `chat_side`'s Browser tab.
pub(crate) fn browser_active(s: &State) -> bool {
    (s.panel.as_deref() == Some(PAGE) && for_virtual(s))
        || (s.chat_side
            && s.chat_side_tab == crate::model::ChatSideTab::Browser
            && s.screen.virtual_dock.is_some())
}

fn screen_shown(s: &State) -> bool {
    s.panel.as_deref() == Some(PAGE) || browser_active(s)
}

/// Whether the terminal is currently active — either in the full `screen` sheet or docked inside
/// `chat_side`'s Developer Terminal tab.
pub(crate) fn terminal_active(s: &State) -> bool {
    s.panel.as_deref() == Some(PAGE)
        || (s.developer
            && s.chat_side
            && s.chat_side_tab == crate::model::ChatSideTab::Terminal
            && s.screen.bot.is_some())
}

fn virtual_entry(surface_id: &str, browser: &BrowserState) -> Value {
    json!({
        "id": surface_id,
        "name": if browser.title.is_empty() { tr("虚拟浏览器") } else { browser.title.clone() },
        "os": "virtual",
        "screen": true,
        "terminal": false,
        "online": true,
        "control": if browser.held { "human" } else { "bot" },
        "url": browser.url,
        "title": browser.title,
        "can_go_back": browser.can_go_back,
        "can_go_forward": browser.can_go_forward,
    })
}

fn sync_virtual_browser_state(s: &mut State, surface_id: &str, meta: &Value) {
    s.screen.browser.surface_id = surface_id.to_owned();
    s.screen.browser.apply_meta(meta);
    let control = if s.screen.browser.held {
        "human"
    } else {
        "bot"
    };
    if let Some(dock) = s.screen.virtual_dock.as_mut()
        && dock["id"].as_str() == Some(surface_id)
    {
        dock["control"] = json!(control);
        dock["url"] = json!(s.screen.browser.url);
        dock["title"] = json!(s.screen.browser.title);
        dock["can_go_back"] = json!(s.screen.browser.can_go_back);
        dock["can_go_forward"] = json!(s.screen.browser.can_go_forward);
    }
    if let Some(computers) = s
        .screen
        .computers
        .as_mut()
        .and_then(|c| c["computers"].as_array_mut())
        && let Some(item) = computers.iter_mut().find(|c| c["id"] == surface_id)
    {
        item["control"] = json!(control);
        item["url"] = json!(s.screen.browser.url);
        item["title"] = json!(s.screen.browser.title);
        item["can_go_back"] = json!(s.screen.browser.can_go_back);
        item["can_go_forward"] = json!(s.screen.browser.can_go_forward);
    }
    if meta["active"] == false {
        if s.virtual_browser
            .as_ref()
            .and_then(|vb| vb["surface_id"].as_str())
            .is_none_or(|id| id == surface_id)
        {
            s.virtual_browser = None;
        }
    } else if let Some(vb) = s.virtual_browser.as_mut()
        && vb["surface_id"]
            .as_str()
            .is_none_or(|id| id.is_empty() || id == surface_id)
    {
        vb["surface_id"] = json!(surface_id);
        vb["active"] = json!(s.screen.browser.active);
        vb["url"] = json!(s.screen.browser.url);
        vb["title"] = json!(s.screen.browser.title);
        vb["held"] = json!(s.screen.browser.held);
        vb["can_go_back"] = json!(s.screen.browser.can_go_back);
        vb["can_go_forward"] = json!(s.screen.browser.can_go_forward);
    }
}

/// Keeps `Screen::browser` aligned whenever `chat["virtual_browser"]` arrives from the backend.
pub(crate) fn sync_virtual_browser_metadata(s: &mut State) {
    let Some(vb) = s.virtual_browser.clone() else {
        if s.screen.virtual_dock.is_some() && s.panel.as_deref() != Some(PAGE) {
            s.screen.browser.active = false;
        }
        return;
    };
    let target_id = vb["surface_id"]
        .as_str()
        .filter(|id| is_virtual(id))
        .map(str::to_owned)
        .or_else(|| s.selected.as_deref().map(|bot| format!("virtual:{bot}")));
    let Some(surface_id) = target_id else {
        return;
    };
    let matches_current = s.screen.browser.surface_id.is_empty()
        || s.screen.browser.surface_id == surface_id
        || s.screen
            .virtual_dock
            .as_ref()
            .is_some_and(|dock| dock["id"] == surface_id);
    if matches_current {
        sync_virtual_browser_state(s, &surface_id, &vb);
    }
}

fn attach_bot_docked(s: &mut State, bot: &str, focus: bool) {
    if s.panel.as_deref() == Some(PAGE) {
        return;
    }
    let target = format!("bot:{bot}");
    if s.screen.bot.as_ref().and_then(|value| value["id"].as_str()) == Some(target.as_str()) {
        terminal::read(s);
        return;
    }
    leave(s);
    s.screen.virtual_dock = None;
    s.screen.bot = Some(json!({"id": target, "terminal": true, "online": true}));
    if focus && !TOUCH {
        s.screen.term.keyboard.focused = true;
    }
    terminal::read(s);
}

/// Attaches a bot's shell inside the docked `chat_side` Terminal tab without opening the
/// full-screen `PAGE` sheet. Keeps an already-attached shell for the same bot alive without
/// disturbing keyboard focus.
pub(crate) fn show_bot_docked(s: &mut State, bot: &str) {
    attach_bot_docked(s, bot, true);
}

/// Re-attaches the docked bot shell after a backend reconnect without stealing keyboard focus.
pub(crate) fn reconnect_docked(s: &mut State) {
    if s.panel.as_deref() == Some(PAGE) {
        return;
    }
    if let Some(bot) = crate::view::chat_side::terminal_bot_id(s) {
        leave(s);
        s.screen.virtual_dock = None;
        s.screen.bot = Some(json!({"id": format!("bot:{bot}"), "terminal": true, "online": true}));
        terminal::read(s);
    } else {
        leave_docked(s);
    }
}

/// Tears down a docked bot shell when leaving the docked terminal (without touching the full `PAGE`).
pub(crate) fn leave_docked(s: &mut State) {
    if s.panel.as_deref() != Some(PAGE) && s.screen.bot.is_some() {
        leave(s);
        s.screen.bot = None;
    }
}

/// Keeps the docked `chat_side` Terminal tab aligned with the selected bot and developer mode.
pub(crate) fn sync_docked(s: &mut State) {
    if s.panel.as_deref() == Some(PAGE) {
        return;
    }
    if s.chat_side_tab == crate::model::ChatSideTab::Browser {
        leave_docked(s);
        return;
    }
    if !s.developer {
        if !matches!(
            s.chat_side_tab,
            crate::model::ChatSideTab::Overview | crate::model::ChatSideTab::Context
        ) {
            s.chat_side_tab = crate::model::ChatSideTab::Overview;
        }
        leave_docked(s);
        return;
    }
    if !s.chat_side {
        leave_docked(s);
        return;
    }
    if s.chat_side_tab != crate::model::ChatSideTab::Terminal {
        leave_docked(s);
        return;
    }
    if let Some(bot) = crate::view::chat_side::terminal_bot_id(s) {
        attach_bot_docked(s, &bot, false);
    } else {
        leave_docked(s);
    }
}

fn attach_virtual_browser_docked(s: &mut State, bot_id: &str) {
    if s.panel.as_deref() == Some(PAGE) {
        return;
    }
    let target = if is_virtual(bot_id) {
        bot_id.to_owned()
    } else {
        format!("virtual:{bot_id}")
    };
    if !valid(&target) {
        return;
    }
    if s.screen
        .virtual_dock
        .as_ref()
        .and_then(|value| value["id"].as_str())
        == Some(target.as_str())
    {
        if let Some(vb) = s.virtual_browser.clone() {
            sync_virtual_browser_state(s, &target, &vb);
        }
        if !s.screen.watching && s.screen.failed.is_none() {
            watch(s);
        }
        return;
    }
    leave(s);
    s.screen.bot = None;
    s.screen.browser = BrowserState {
        surface_id: target.clone(),
        active: true,
        ..BrowserState::default()
    };
    if let Some(vb) = s.virtual_browser.clone() {
        s.screen.browser.apply_meta(&vb);
    }
    s.screen.virtual_dock = Some(virtual_entry(&target, &s.screen.browser));
    watch(s);
}

/// Attaches a personal bot's virtual browser inside the docked `chat_side` Browser tab.
pub(crate) fn show_virtual_browser_docked(s: &mut State, bot_id: &str) {
    attach_virtual_browser_docked(s, bot_id);
}

/// Re-attaches the docked virtual browser after a backend reconnect.
pub(crate) fn reconnect_virtual_browser_docked(s: &mut State) {
    if s.panel.as_deref() == Some(PAGE) {
        return;
    }
    if s.virtual_browser_active()
        && let Some(bot_id) = crate::view::chat_side::virtual_browser_bot_id(s)
    {
        leave(s);
        s.screen.virtual_dock = None;
        attach_virtual_browser_docked(s, &bot_id);
    } else {
        leave_virtual_browser_docked(s);
    }
}

/// Tears down a docked virtual browser when leaving the Browser tab (without touching `screen::PAGE`).
pub(crate) fn leave_virtual_browser_docked(s: &mut State) {
    if s.panel.as_deref() != Some(PAGE) && s.screen.virtual_dock.is_some() {
        leave(s);
        s.screen.virtual_dock = None;
        s.screen.browser = BrowserState::default();
    }
}

/// Keeps the docked `chat_side` Browser tab aligned with `State::virtual_browser`.
pub(crate) fn sync_virtual_browser_docked(s: &mut State) {
    if s.panel.as_deref() == Some(PAGE) {
        return;
    }
    if !s.chat_side || s.chat_side_tab != crate::model::ChatSideTab::Browser {
        leave_virtual_browser_docked(s);
        return;
    }
    if !s.ready {
        return;
    }
    if s.virtual_browser_active()
        && let Some(bot_id) = crate::view::chat_side::virtual_browser_bot_id(s)
    {
        attach_virtual_browser_docked(s, &bot_id);
    } else {
        // A browser that ended takes its tab along. One left behind in another chat keeps it.
        if s.screen.virtual_dock.is_some() && !s.screen.browser.active {
            s.chat_side_tab = crate::model::ChatSideTab::Overview;
        }
        leave_virtual_browser_docked(s);
    }
}

/// Opens the full-screen `screen::PAGE` CardWindow pre-selected on `virtual:<bot_id>`.
pub(crate) fn open_virtual_browser_page(s: &mut State, bot_id: &str) {
    let target = if is_virtual(bot_id) {
        bot_id.to_owned()
    } else {
        format!("virtual:{bot_id}")
    };
    if !valid(&target) {
        return;
    }
    let same_docked = s
        .screen
        .virtual_dock
        .as_ref()
        .and_then(|v| v["id"].as_str())
        == Some(target.as_str());
    let mut browser = if s.screen.browser.surface_id == target {
        s.screen.browser.clone()
    } else {
        let mut fresh = BrowserState {
            surface_id: target.clone(),
            active: true,
            ..BrowserState::default()
        };
        if let Some(vb) = s.virtual_browser.as_ref()
            && vb["surface_id"]
                .as_str()
                .is_none_or(|id| id.is_empty() || id == target)
        {
            fresh.apply_meta(vb);
        }
        fresh
    };
    browser.surface_id = target.clone();
    browser.active = true;
    browser.navigating = false;
    browser.url_draft.focused = false;
    let dock_seed = virtual_entry(&target, &browser);
    if same_docked {
        release_active_drag(s);
        s.screen.cancelled.store(true, Ordering::Release);
        s.screen.cancelled = Arc::default();
        clear_input(s);
        s.screen.visit += 1;
        s.screen.watching = false;
        s.screen.sending = false;
        s.screen.input_blocked = false;
        s.screen.failed = None;
    } else {
        leave(s);
    }
    crate::view::open_panel(s, PAGE, None);
    s.screen.bot = None;
    s.screen.chosen = Some(target);
    s.screen.browser = browser;
    s.screen.virtual_dock = Some(dock_seed);
    ask(s, Ask::Computers);
    watch(s);
}

pub(super) fn popout_virtual_browser(s: &mut State) {
    let target = s
        .screen
        .virtual_dock
        .as_ref()
        .and_then(|v| v["id"].as_str())
        .or_else(|| {
            (!s.screen.browser.surface_id.is_empty())
                .then_some(s.screen.browser.surface_id.as_str())
        })
        .map(str::to_owned)
        .or_else(|| crate::view::chat_side::virtual_browser_bot_id(s));
    if let Some(target) = target {
        open_virtual_browser_page(s, &target);
    }
}

/// Docked virtual browser body for embedding inside `chat_side`'s Browser tab.
pub(crate) fn browser_body(s: &State, k: &Kit) -> El {
    browser::view(s, k, true)
}

fn mirror_terminal_reply(s: &mut State, asked: &Value, reply: &Result<Value, String>) {
    let Ok(reply) = reply else {
        return;
    };
    if asked.get("input").is_some() {
        if asked["restart"] == true {
            s.screen.term_mirror = None;
            s.screen.term_mirror_shell = 0;
            s.screen.term_mirror_next = 0;
        }
        return;
    }
    let fresh = reply["shell"].as_u64() != Some(s.screen.term_mirror_shell)
        || reply["from"].as_u64() != Some(s.screen.term_mirror_next)
        || s.screen.term_mirror.is_none();
    if fresh {
        s.screen.term_mirror = Some(vt100::Parser::new(60, 120, 200));
    }
    use base64::Engine;
    let said = reply["data"]
        .as_str()
        .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .unwrap_or_default();
    if let Some(parser) = &mut s.screen.term_mirror {
        parser.process(&said);
    }
    s.screen.term_mirror_shell = reply["shell"].as_u64().unwrap_or_default();
    s.screen.term_mirror_next = reply["next"].as_u64().unwrap_or(s.screen.term_mirror_next);
}

fn recent_terminal_output(s: &State) -> Option<String> {
    let parser = s.screen.term_mirror.as_ref()?;
    let contents = parser.screen().contents();
    let mut lines: Vec<&str> = contents
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    if lines.len() > 40 {
        lines = lines.split_off(lines.len() - 40);
    }
    let joined = lines.join("\n").replace('\0', "");
    if joined.trim().is_empty() {
        return None;
    }
    if joined.len() <= 4000 {
        Some(joined)
    } else {
        let mut start = joined.len() - 4000;
        while start < joined.len() && !joined.is_char_boundary(start) {
            start += 1;
        }
        Some(joined[start..].to_owned())
    }
}

/// Docked terminal body for embedding inside `chat_side`, with a quick action to send recent
/// terminal output into the conversation composer as a quoted selection.
pub(crate) fn terminal_body(s: &State, k: &Kit) -> El {
    let can_send = recent_terminal_output(s).is_some() && s.selected.is_some();
    let mut send_btn = small_action(
        k,
        "chat-side-terminal-send",
        "把终端输出发给 Bot",
        !can_send,
        |s: &mut State| {
            let Some(text) = recent_terminal_output(s) else {
                return;
            };
            let name = tr("终端输出");
            if crate::composition::protected_chat_text(&text)
                || crate::composition::protected_chat_text(&name)
            {
                s.error = Some(crate::composition::protected_chat_notice());
                return;
            }
            let Some(scope) = s.composition_scope() else {
                return;
            };
            let reply = crate::composition::MessageReply {
                sources: vec![],
                card: None,
                entry: 0,
                from: crate::composition::ReplyFrom::Selection,
                text,
                name: Some(name),
            };
            match s.composition.set_reply(scope.conversation, Some(reply)) {
                Ok(()) => {
                    s.screen.term.keyboard.focused = false;
                    s.composer.focused = true;
                }
                Err(error) => s.error = Some(error),
            }
        },
    );
    if !can_send {
        send_btn = send_btn.help(tr("终端有输出后可发送给 Bot"));
    }
    let send_bar = row().w_full().justify_end().child(send_btn);
    col()
        .key("chat-side-terminal-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(terminal::page(s, k, true))
        .child(send_bar)
}

/// Looks at another computer. The one left goes back to the bots, as when the page closes.
fn choose(s: &mut State, id: &str) {
    s.screen.listing = false;
    if s.screen.chosen.as_deref() == Some(id) {
        return;
    }
    let (computers, here) = (s.screen.computers.clone(), s.screen.here.clone());
    leave(s);
    s.screen.virtual_dock = None;
    s.screen.computers = computers;
    s.screen.here = here;
    s.screen.chosen = Some(id.to_owned());
    if is_virtual(id)
        && let Some(comp) = computer(s).cloned()
    {
        s.screen.browser = BrowserState::default();
        s.screen.browser.apply_meta(&comp);
    } else {
        s.screen.browser = BrowserState::default();
    }
    watch(s);
}

/// Whether the question went out.
fn ask(s: &mut State, ask: Ask) -> bool {
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        return false;
    };
    let computer = match &ask {
        Ask::Permissions(id) => id.clone(),
        _ => computer(s)
            .and_then(|c| c["id"].as_str())
            .unwrap_or_default()
            .to_owned(),
    };
    if computer.is_empty() && ask != Ask::Computers {
        return false;
    }
    if matches!(ask, Ask::Control(_)) {
        if s.screen.control.is_some() {
            return false;
        }
        if ask == Ask::Control(false) {
            release_active_drag(s);
        }
        suspend_input(s);
    }
    let request = Request {
        session,
        visit: s.screen.visit,
        computer,
        ask,
        cancelled: s.screen.cancelled.clone(),
        hurry: s.screen.hurry.clone(),
    };
    if matches!(request.ask, Ask::Control(_)) {
        s.screen.control = Some(request.clone());
    }
    s.dispatch(Action::Screen(request));
    true
}

pub(crate) fn show(s: &mut State) {
    leave(s);
    s.screen.bot = None;
    s.screen.virtual_dock = None;
    s.screen.browser = BrowserState::default();
    crate::view::open_panel(s, PAGE, None);
    ask(s, Ask::Computers);
}

pub(crate) fn open(s: &mut State) {
    leave(s);
    ask(s, Ask::Computers);
}

fn is_mobile(s: &State) -> bool {
    TOUCH || crate::view::island_dock::narrow(s)
}

fn remote_os(s: &State) -> Option<&str> {
    computer(s).and_then(|c| c["os"].as_str())
}

fn video_stream_body(quality: Quality, display: Option<&str>, audio: bool) -> Value {
    let mut body = json!({
        "codecs": crate::video::codecs(),
        "fps": quality.fps(),
        "bitrate": quality.bitrate(),
        "bitrate_max": quality.bitrate_max(),
    });
    if let Some(edge) = quality.long_edge() {
        body["long_edge"] = json!(edge);
    }
    if let Some(display) = display {
        body["display"] = json!(display);
    }
    if audio && crate::video::audio::supported() {
        body["audio"] = json!(true);
    }
    body
}

fn current_video_ask(s: &mut State) -> Ask {
    s.screen.stream_id = s.screen.stream_id.wrapping_add(1);
    Ask::Video {
        quality: s.screen.quality,
        display: s.screen.selected_display.clone(),
        audio: s.screen.audio_enabled && crate::video::audio::supported(),
        stream_id: s.screen.stream_id,
    }
}

pub(super) fn toggle_audio(s: &mut State) {
    if !crate::video::audio::supported() {
        return;
    }
    if !s.screen.audio_enabled {
        s.screen.audio_enabled = true;
        s.screen.audio_muted = false;
        reconnect_video(s);
    } else {
        s.screen.audio_muted = !s.screen.audio_muted;
        if let Some(Stream(feed)) = &s.screen.video {
            feed.set_audio_muted(s.screen.audio_muted);
        }
    }
}

pub(super) fn select_quality(s: &mut State, quality: Quality) {
    if s.screen.quality == quality {
        return;
    }
    s.screen.quality = quality;
    reconnect_video(s);
}

pub(super) fn select_display(s: &mut State, display: String) {
    if s.screen.selected_display.as_deref() == Some(display.as_str()) {
        return;
    }
    release_active_drag(s);
    s.screen.selected_display = Some(display);
    s.screen.zoom = 1.0;
    s.screen.pan = [0.0, 0.0];
    s.screen.pan_mode = false;
    s.screen.frame = None;
    s.screen.frame_width = 0;
    s.screen.hurry.store(true, Ordering::Release);
    reconnect_video(s);
}

fn reconnect_video(s: &mut State) {
    s.screen.video = None;
    s.screen.stills = false;
    if !s.fixture && !crate::video::codecs().is_empty() && computer(s).is_some() {
        let video = current_video_ask(s);
        ask(s, video);
    }
}

pub(super) fn native_zoom_scale(s: &State) -> f32 {
    let native_w = feed(s)
        .map(|f| f.stats().width)
        .filter(|&w| w > 0)
        .or_else(|| (s.screen.frame_width > 0).then_some(s.screen.frame_width));
    let view_w = s.screen.size[0];
    match native_w {
        Some(nw) if view_w > 0.0 => (nw as f32 / view_w).clamp(1.5, 3.0),
        _ => 1.75,
    }
}

pub(super) fn set_zoom(s: &mut State, zoom: f32) {
    s.screen.zoom = zoom.clamp(1.0, 3.0);
    if s.screen.zoom <= 1.0 {
        s.screen.pan = [0.0, 0.0];
        s.screen.pan_mode = false;
    } else {
        s.screen.pan = clamp_pan(s.screen.pan, s.screen.size, s.screen.zoom);
    }
}

pub(super) fn send_shortcut_key(s: &mut State, key_name: &str) {
    let mods = wire_modifiers(
        s.screen.sticky.merge(rune::Mods::default()),
        s.screen.map_modifiers,
        remote_os(s),
    );
    let key = if mods.is_empty() {
        key_name.to_owned()
    } else {
        format!("{}+{key_name}", mods.join("+"))
    };
    send(s, json!({"kind": "key", "key": key}));
}

pub(super) fn send_clipboard_write(s: &mut State, text: String) {
    if s.screen.clipboard_in_flight || !can_input(s) {
        return;
    }
    let hash = clipboard_hash(&text);
    if ask(s, Ask::ClipboardWrite(text)) {
        s.screen.clipboard_in_flight = true;
        s.screen.last_local_clipboard = Some(hash);
        // Whether it arrives is not known yet. If it fails, the next read only learns what is
        // there, and does not bring it here over what was just copied.
        s.screen.last_remote_clipboard = None;
    }
}

pub(super) fn request_clipboard_read(s: &mut State, silent: bool) {
    if s.screen.clipboard_in_flight {
        return;
    }
    if ask(s, Ask::ClipboardRead { silent }) {
        s.screen.clipboard_in_flight = true;
    }
}

pub(super) fn toggle_auto_clipboard(s: &mut State, tx: &mut rune::Tx) {
    s.screen.auto_clipboard = !s.screen.auto_clipboard;
    s.screen.last_local_clipboard = None;
    s.screen.last_remote_clipboard = None;
    if !s.screen.auto_clipboard {
        s.screen.last_clipboard_poll = None;
        return;
    }
    s.screen.last_clipboard_poll = Some(Instant::now());
    // Seed local and remote baseline hashes without pushing stale local text.
    tx.read_clipboard(|s: &mut State, content, _| {
        if s.screen.auto_clipboard {
            s.screen.last_local_clipboard = Some(clipboard_hash(content.text()));
        }
    });
    if !s.fixture && can_input(s) && !s.screen.clipboard_in_flight {
        request_clipboard_read(s, true);
    }
}

fn queue_upload_files(s: &mut State, files: Vec<PathBuf>) {
    if files.is_empty() || s.screen.upload.is_some() || computer(s).is_none() {
        return;
    }
    let first_name = files[0]
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_owned();
    let progress = UploadProgress::new(first_name, 0);
    if ask(
        s,
        Ask::UploadFiles {
            files,
            progress: progress.clone(),
        },
    ) {
        s.screen.upload = Some(progress);
        s.screen.upload_seen_bytes = 0;
    }
}

fn set_toast(s: &mut State, message: String) {
    s.screen.toast = Some((message, Instant::now()));
}

/// Periodic housekeeping run from `controller::poll` while the remote screen is open.
pub(crate) fn poll(s: &mut State, tx: &mut rune::Tx) -> bool {
    let mut changed = false;
    let mut copied_local = false;
    if let Some(copy) = s.screen.pending_local_copy.take() {
        tx.copy(copy);
        copied_local = true;
        s.screen.last_clipboard_poll = Some(Instant::now());
    }
    if !screen_shown(s) || for_bot(s) {
        return changed;
    }
    let Some(comp) = computer(s) else {
        return changed;
    };
    if terminal::is_terminal(comp) {
        return changed;
    }
    let virtual_browser = for_virtual(s);
    if let Some((_, at)) = &s.screen.toast
        && at.elapsed() >= Duration::from_secs(3)
    {
        s.screen.toast = None;
        changed = true;
    }
    if let Some(upload) = &s.screen.upload {
        let sent = upload.sent();
        if sent != s.screen.upload_seen_bytes {
            s.screen.upload_seen_bytes = sent;
            changed = true;
        }
        tx.wake_after(Duration::from_millis(150));
    }
    if s.screen.pending_move.is_some() && !s.screen.sending {
        pump(s);
    }
    if !virtual_browser
        && !s.fixture
        && !s.screen.ping_in_flight
        && !s.screen.ping_unsupported
        && s.screen
            .last_ping
            .is_none_or(|at| at.elapsed() >= PING_INTERVAL)
    {
        s.screen.last_ping = Some(Instant::now());
        s.screen.ping_in_flight = ask(s, Ask::Ping);
    }
    if !virtual_browser
        && !s.fixture
        && !copied_local
        && !s.screen.clipboard_in_flight
        && s.screen.auto_clipboard
        && can_input(s)
        && s.screen
            .last_clipboard_poll
            .is_none_or(|at| at.elapsed() >= CLIPBOARD_POLL_INTERVAL)
    {
        s.screen.last_clipboard_poll = Some(Instant::now());
        tx.read_clipboard(|s: &mut State, content, _| {
            if !s.screen.auto_clipboard
                || !can_input(s)
                || s.screen.clipboard_in_flight
                || s.screen.pending_local_copy.is_some()
            {
                return;
            }
            let text = content.text();
            let hash = clipboard_hash(text);
            if s.screen.last_local_clipboard.is_none() {
                // First observation: seed local baseline without pushing stale local text.
                s.screen.last_local_clipboard = Some(hash);
                request_clipboard_read(s, true);
            } else if !text.is_empty() && s.screen.last_local_clipboard != Some(hash) {
                send_clipboard_write(s, text.to_owned());
            } else {
                request_clipboard_read(s, true);
            }
        });
    }
    if s.screen.show_stats && feed(s).is_some() {
        tx.wake_after(Duration::from_secs(1));
    }
    changed
}

fn watch(s: &mut State) {
    if computer(s).is_some_and(terminal::is_terminal) {
        s.screen.term.keyboard.focused = !TOUCH;
        return terminal::read(s);
    }
    if s.screen.watching || computer(s).is_none() {
        return;
    }
    let virtual_browser = for_virtual(s);
    s.screen.failed = None;
    s.screen.retried = false;
    let display = if virtual_browser {
        None
    } else {
        s.screen.selected_display.clone()
    };
    s.screen.watching = ask(
        s,
        Ask::Frame {
            seen: String::new(),
            wait: Duration::ZERO,
            streamed: false,
            display,
        },
    );
    if virtual_browser {
        return;
    }
    if !s.fixture && !s.screen.displays_fetched {
        s.screen.displays_fetched = ask(s, Ask::Displays);
    }
    if s.screen.video.is_none()
        && !s.screen.stills
        && !s.fixture
        && !crate::video::codecs().is_empty()
    {
        let video = current_video_ask(s);
        ask(s, video);
    }
}

/// The video, once it shows a picture and while it lasts.
pub(crate) fn feed(s: &State) -> Option<Arc<crate::video::Feed>> {
    let feed = &s.screen.video.as_ref()?.0;
    (feed.ratio().is_some() && feed.ended().is_none()).then(|| feed.clone())
}

/// The next picture's question: none while the video shows. A video that ended before its
/// first picture leaves this computer to pictures; one cut later (the relay closes every
/// connection after a quarter of an hour) is asked for again.
fn next(s: &mut State, seen: String, wait: Duration) -> bool {
    if for_virtual(s) {
        return ask(
            s,
            Ask::Frame {
                seen,
                wait,
                streamed: false,
                display: None,
            },
        );
    }
    if let Some(Stream(feed)) = &s.screen.video
        && feed.ended().is_some()
    {
        let shown = feed.ratio().is_some();
        s.screen.video = None;
        s.screen.stills = !shown;
        if shown {
            let video = current_video_ask(s);
            ask(s, video);
        }
    }
    let streamed = feed(s).is_some();
    let wait = if streamed { STATUS } else { wait };
    let display = s.screen.selected_display.clone();
    ask(
        s,
        Ask::Frame {
            seen,
            wait,
            streamed,
            display,
        },
    )
}

/// The picture again; with no computer read yet, the computers first.
fn retry(s: &mut State) {
    if computer(s).is_some() {
        return watch(s);
    }
    s.screen.failed = None;
    ask(s, Ask::Computers);
}

fn failure(s: &State, k: &Kit, failed: &str) -> El {
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(crate::view::notice::danger(k, failed.to_owned()).grow(1.0))
        .child(super::line_action(
            k,
            "screen-retry",
            "重试",
            !s.ready,
            retry,
        ))
}

fn can_input(s: &State) -> bool {
    screen_shown(s)
        && s.screen.control.is_none()
        && !s.screen.input_blocked
        && s.screen.failed.is_none()
        && (computer(s).is_some_and(|c| c["control"] == "human")
            || (for_virtual(s) && s.screen.browser.held))
}

fn dispatch_uncancelled_input(s: &mut State, input: Value) {
    let Some(session) = s.backend_session.or(s.fixture.then_some(0)) else {
        return;
    };
    let Some(computer) = computer(s)
        .and_then(|c| c["id"].as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
    else {
        return;
    };
    s.dispatch(Action::Screen(Request {
        session,
        visit: s.screen.visit,
        computer,
        ask: Ask::Input(input),
        cancelled: Arc::default(),
        hurry: s.screen.hurry.clone(),
    }));
}

pub(super) fn release_active_drag(s: &mut State) {
    let mut releases = Vec::new();
    let display = s.screen.selected_display.clone();
    if s.screen.drag_active {
        s.screen.drag_active = false;
        let btn = s.screen.drag_button.take().unwrap_or("left");
        let mods = std::mem::take(&mut s.screen.drag_mods);
        let [x, y] = s.screen.drag_pos;
        releases.push(mouse_button_input(
            "mouse_up",
            x,
            y,
            btn,
            &mods,
            display.as_deref(),
        ));
    }
    if s.screen.trackpad_dragging {
        s.screen.trackpad_dragging = false;
        let [cx, cy] = s.screen.cursor;
        releases.push(mouse_button_input(
            "mouse_up",
            cx,
            cy,
            "left",
            &[],
            display.as_deref(),
        ));
    }
    if releases.is_empty() {
        return;
    }
    s.screen.pending_move = None;
    s.screen.pressed = None;
    if s.screen.control.is_none()
        && !s.screen.input_blocked
        && s.screen.failed.is_none()
        && computer(s).is_some_and(|c| c["control"] == "human")
    {
        for input in releases {
            dispatch_uncancelled_input(s, input);
        }
    }
}

fn clear_input(s: &mut State) {
    s.screen.outbox.clear();
    s.screen.wheel = [0.0, 0.0];
    s.screen.wheel_smooth = false;
    s.screen.wheel_mods.clear();
    s.screen.pending_move = None;
    s.screen.pressed = None;
    s.screen.drag_button = None;
    s.screen.drag_active = false;
    s.screen.drag_mods.clear();
    s.screen.drag_pos = [0.0, 0.0];
    s.screen.trackpad_dragging = false;
    s.screen.sticky.clear();
    s.edits.remove(TEXT);
    s.screen.keyboard = rune::TextEdit::default();
    s.screen.browser.reset_url_draft();
}

fn suspend_input(s: &mut State) {
    s.screen.cancelled.store(true, Ordering::Release);
    s.screen.cancelled = Arc::default();
    clear_input(s);
    s.screen.input_blocked = true;
    s.screen.visit += 1;
    s.screen.watching = false;
    s.screen.sending = false;
    s.screen.upload = None;
    s.screen.upload_seen_bytes = 0;
    s.screen.ping_in_flight = false;
    s.screen.clipboard_in_flight = false;
    s.screen.browser.navigating = false;
}

fn queue_move(s: &mut State, x: f32, y: f32, tx: Option<&mut rune::Tx>) {
    if !can_input(s) {
        return;
    }
    s.screen.pending_move = Some([x, y]);
    if !s.screen.sending && s.screen.outbox.is_empty() {
        let ready = s
            .screen
            .last_move_sent
            .is_none_or(|at| at.elapsed() >= MOVE_INTERVAL);
        if ready {
            pump(s);
        } else if let Some(tx) = tx {
            tx.wake_after(MOVE_INTERVAL);
        }
    }
}

fn send(s: &mut State, input: Value) {
    if !can_input(s) {
        clear_input(s);
        return;
    }
    // A discrete input supersedes any pending coalesced pointer hover move.
    s.screen.pending_move = None;
    // Wheel travel made before this input goes before it: a click lands where the scroll left things.
    if let Some(scroll) = scroll(s) {
        s.screen.outbox.push_back(scroll);
    }
    s.screen.wheel = [0.0, 0.0];
    s.screen.wheel_smooth = false;
    s.screen.wheel_mods.clear();
    // Keys typed while the last one is on its way go together.
    let waiting = s
        .screen
        .outbox
        .back_mut()
        .filter(|last| last["kind"] == "text");
    match (waiting, input["text"].as_str()) {
        (Some(last), Some(typed))
            if input["kind"] == "text"
                && last["text"]
                    .as_str()
                    .is_some_and(|t| t.len() + typed.len() <= 4000) =>
        {
            last["text"] = json!(format!(
                "{}{typed}",
                last["text"].as_str().unwrap_or_default()
            ));
        }
        _ => s.screen.outbox.push_back(input),
    }
    pump(s);
}

#[cfg(test)]
fn pressed(event: &rune::KeyEvent) -> Option<Value> {
    pressed_with(event, StickyMods::default(), false, None)
}

/// The wheel travel waiting to go, as one input. A trackpad sends many small moves: they add up
/// while the last input is on its way.
fn scroll(s: &mut State) -> Option<Value> {
    let [dx, dy] = s.screen.wheel;
    let [x, y] = s.screen.wheel_at;
    let out = scroll_input(
        x,
        y,
        dx,
        dy,
        s.screen.wheel_smooth,
        &s.screen.wheel_mods,
        s.screen.selected_display.as_deref(),
    );
    if out.is_some() {
        s.screen.wheel = [0.0, 0.0];
        s.screen.wheel_smooth = false;
        s.screen.wheel_mods.clear();
    }
    out
}

fn pump(s: &mut State) {
    if !can_input(s) {
        clear_input(s);
        return;
    }
    if s.screen.sending {
        return;
    }
    let next_input = s
        .screen
        .outbox
        .pop_front()
        .or_else(|| scroll(s))
        .or_else(|| {
            let ready = s
                .screen
                .last_move_sent
                .is_none_or(|at| at.elapsed() >= MOVE_INTERVAL);
            if !ready {
                return None;
            }
            let [x, y] = s.screen.pending_move.take()?;
            s.screen.last_move_sent = Some(Instant::now());
            Some(move_input(x, y, s.screen.selected_display.as_deref()))
        });
    if let Some(input) = next_input {
        s.screen.sending = ask(s, Ask::Input(input));
    }
}

pub(crate) fn apply(s: &mut State, request: Request, reply: Result<Answer, String>) -> bool {
    let shown = screen_shown(s);
    let page_shown = s.panel.as_deref() == Some(PAGE);
    let term_shown = terminal_active(s);
    if s.backend_session.or(s.fixture.then_some(0)) != Some(request.session) {
        return false;
    }
    if matches!(request.ask, Ask::Control(_)) {
        if !s.screen.control.as_ref().is_some_and(|pending| {
            pending.session == request.session
                && pending.visit == request.visit
                && pending.computer == request.computer
                && pending.ask == request.ask
        }) {
            return false;
        }
        s.screen.control = None;
        if request.ask == Ask::Control(true) && (!shown || request.visit != s.screen.visit) {
            let back = Request {
                visit: s.screen.visit,
                ask: Ask::Control(false),
                cancelled: s.screen.cancelled.clone(),
                ..request
            };
            s.screen.control = Some(back.clone());
            s.dispatch(Action::Screen(back));
            return false;
        }
        if request.visit != s.screen.visit {
            return page_shown && ask(s, Ask::Computers);
        }
    }
    if request.visit != s.screen.visit {
        return false;
    }
    if let Ask::Terminal(asked) = &request.ask {
        let reply = reply.map(|answer| match answer {
            Answer::Terminal(reply) => reply,
            _ => Value::Null,
        });
        if term_shown {
            mirror_terminal_reply(s, asked, &reply);
        }
        return terminal::apply(s, asked, reply, term_shown) && term_shown;
    }
    if matches!(request.ask, Ask::Browser(_)) {
        s.screen.browser.navigating = false;
        if !shown {
            return false;
        }
        match reply {
            Ok(Answer::Browser(state)) => {
                sync_virtual_browser_state(s, &request.computer, &state);
                if state["active"] == false {
                    if !page_shown {
                        s.chat_side_tab = crate::model::ChatSideTab::Overview;
                        leave_virtual_browser_docked(s);
                    } else {
                        s.screen.virtual_dock = None;
                        ask(s, Ask::Computers);
                    }
                } else {
                    s.screen.hurry.store(true, Ordering::Release);
                }
            }
            Ok(_) => {}
            Err(error) => {
                s.screen.browser.reset_url_draft();
                s.error = Some(error);
            }
        }
        return true;
    }
    if let Ask::Frame { seen, .. } = &request.ask {
        s.screen.watching = false;
        if !shown {
            return false;
        }
        match reply {
            Ok(Answer::VirtualFrame {
                mark,
                picture,
                state,
            }) => {
                s.screen.retried = false;
                let was_held = s.screen.browser.held;
                sync_virtual_browser_state(s, &request.computer, &state);
                if state["active"] == false {
                    if !page_shown {
                        s.chat_side_tab = crate::model::ChatSideTab::Overview;
                        leave_virtual_browser_docked(s);
                    } else {
                        s.screen.virtual_dock = None;
                        ask(s, Ask::Computers);
                    }
                    return true;
                }
                if was_held && !s.screen.browser.held {
                    suspend_input(s);
                    s.screen.input_blocked = false;
                }
                let changed = picture.is_some();
                if let Some((pixels, ratio, width)) = picture {
                    s.screen.frame = Some((mark.clone(), pixels, ratio));
                    s.screen.frame_width = width;
                }
                let wait = if s.screen.browser.held || changed {
                    VIRTUAL_HELD
                } else {
                    VIRTUAL_WATCHING
                };
                s.screen.watching = next(s, mark, wait);
                if page_shown {
                    let due = s.screen.asked.is_none_or(|at| at.elapsed() >= STATUS);
                    if due {
                        s.screen.asked = Some(Instant::now());
                        ask(s, Ask::Computers);
                    }
                }
                return true;
            }
            Ok(Answer::Frame(mark, picture)) => {
                s.screen.retried = false;
                let changed = picture.is_some();
                if let Some((pixels, ratio, width)) = picture {
                    s.screen.frame = Some((mark.clone(), pixels, ratio));
                    s.screen.frame_width = width;
                }
                let wait = if changed { MOVING } else { STILL };
                s.screen.watching = next(s, mark, wait);
                // Another paired device can hand control back even while the picture stays
                // still; a takeover on its way is asked about with every picture.
                let due = s.screen.asked.is_none_or(|at| at.elapsed() >= STATUS)
                    || computer(s).is_some_and(|c| c["control"] == "taking");
                if due {
                    s.screen.asked = Some(Instant::now());
                    ask(s, Ask::Computers);
                }
                return due || changed;
            }
            Ok(_) => return false,
            // The relay ends a connection after a quarter of an hour, mid-picture or not: the
            // next request opens a new one, so one failure is not yet worth the owner's click.
            Err(_) if !s.screen.retried => {
                s.screen.retried = true;
                let wait = if is_virtual(&request.computer) {
                    VIRTUAL_WATCHING
                } else {
                    STILL
                };
                s.screen.watching = next(s, seen.clone(), wait);
                return false;
            }
            Err(error) => {
                suspend_input(s);
                s.screen.failed = Some(error);
                ask(s, Ask::Computers);
            }
        }
        return true;
    }
    if let Ask::Video { stream_id, .. } = request.ask {
        if stream_id != s.screen.stream_id {
            return false;
        }
        match reply {
            Ok(Answer::Video(stream)) if shown => {
                stream.0.set_audio_muted(s.screen.audio_muted);
                s.screen.video = Some(stream);
            }
            Ok(_) => {}
            Err(_) => s.screen.stills = true,
        }
        return false;
    }
    if request.ask == Ask::Displays {
        if let Ok(Answer::Displays(displays)) = reply {
            s.screen.displays = displays;
            if let Some(sel) = s.screen.selected_display.as_deref()
                && !s.screen.displays.iter().any(|d| d.id == sel)
            {
                s.screen.selected_display = None;
            }
            return shown;
        }
        return false;
    }
    if request.ask == Ask::Ping {
        s.screen.ping_in_flight = false;
        match reply {
            Ok(Answer::Ping(ms)) => {
                s.screen.rtt_ms = Some(ms);
                return shown;
            }
            Err(_) => {
                s.screen.ping_unsupported = true;
                return false;
            }
            Ok(_) => return false,
        }
    }
    if matches!(request.ask, Ask::Power(_)) {
        if !shown {
            return false;
        }
        match reply {
            Ok(Answer::Power("wake")) => set_toast(s, tr("已发送唤醒指令")),
            Ok(Answer::Power("lock")) => set_toast(s, tr("已锁定远程屏幕")),
            Ok(_) => {}
            Err(error) => s.error = Some(error),
        }
        return true;
    }
    if matches!(request.ask, Ask::ClipboardRead { .. }) {
        s.screen.clipboard_in_flight = false;
        if !shown {
            return false;
        }
        return match reply {
            Ok(Answer::ClipboardRead { text, silent }) => {
                let hash = clipboard_hash(&text);
                if silent && s.screen.last_remote_clipboard.is_none() {
                    // Seed remote baseline without overwriting local clipboard.
                    s.screen.last_remote_clipboard = Some(hash);
                    false
                } else if !text.is_empty()
                    && (!silent || s.screen.last_remote_clipboard != Some(hash))
                {
                    s.screen.last_remote_clipboard = Some(hash);
                    s.screen.last_local_clipboard = Some(hash);
                    s.screen.pending_local_copy = Some(text);
                    if !silent {
                        set_toast(s, tr("已复制到本机剪贴板"));
                    }
                    true
                } else {
                    if silent {
                        s.screen.last_remote_clipboard = Some(hash);
                    }
                    false
                }
            }
            Ok(_) => false,
            Err(error) if matches!(request.ask, Ask::ClipboardRead { silent: false }) => {
                s.error = Some(error);
                true
            }
            Err(_) => false,
        };
    }
    if let Ask::ClipboardWrite(text) = &request.ask {
        s.screen.clipboard_in_flight = false;
        if reply.is_ok() {
            s.screen.last_remote_clipboard = Some(clipboard_hash(text));
        }
        if !shown {
            return false;
        }
        return match reply {
            Ok(Answer::ClipboardWritten) if !s.screen.auto_clipboard => {
                set_toast(s, tr("已发送到远程剪贴板"));
                true
            }
            Ok(_) => false,
            Err(error) => {
                s.error = Some(error);
                true
            }
        };
    }
    if matches!(request.ask, Ask::UploadFiles { .. }) {
        s.screen.upload = None;
        s.screen.upload_seen_bytes = 0;
        if !shown {
            return false;
        }
        match reply {
            Ok(Answer::Uploaded { count, last_name }) => {
                let msg = if count <= 1 {
                    t("已发送 {0}", &[&last_name])
                } else {
                    t("已发送 {0} 个文件", &[&count.to_string()])
                };
                set_toast(s, msg);
            }
            Ok(_) => {}
            Err(error) => s.error = Some(error),
        }
        return true;
    }
    if matches!(request.ask, Ask::Input(_)) {
        s.screen.sending = false;
        // What the input did is worth seeing now, not after the wait between pictures.
        s.screen.hurry.store(true, Ordering::Release);
    }
    if !shown {
        return false;
    }
    match reply {
        Ok(Answer::Computers(found)) => {
            let was_held = computer(s).is_some_and(|c| c["control"] == "human");
            if is_virtual(&request.computer) && !page_shown {
                let entry = found["computers"]
                    .as_array()
                    .and_then(|list| list.iter().find(|c| c["id"] == request.computer))
                    .cloned();
                if let Some(entry) = entry {
                    sync_virtual_browser_state(s, &request.computer, &entry);
                }
                sync_virtual_browser_state(s, &request.computer, &found);
                if !s.screen.browser.held {
                    if was_held {
                        suspend_input(s);
                    } else {
                        clear_input(s);
                    }
                }
                s.screen.input_blocked = false;
                s.screen.hurry.store(true, Ordering::Release);
                if s.screen.failed.is_none() {
                    watch(s);
                }
                return true;
            }
            if request.ask == Ask::Computers {
                s.screen.here = found["here"].as_str().map(str::to_owned);
            }
            if found["computers"].is_array() {
                s.screen.computers = Some(found.clone());
            }
            // Nothing chosen yet, or the chosen one is gone: the first that can be looked at.
            let first = first(s);
            if computer(s).is_none() && first != s.screen.chosen {
                s.screen.chosen = first;
                s.screen.failed = None;
                s.screen.virtual_dock = None;
                s.screen.frame = None;
                s.screen.frame_width = 0;
                s.screen.video = None;
                s.screen.stills = false;
                s.screen.audio_enabled = false;
                s.screen.audio_muted = false;
                s.screen.displays.clear();
                s.screen.displays_fetched = false;
                s.screen.selected_display = None;
                s.screen.rtt_ms = None;
                s.screen.ping_unsupported = false;
                suspend_input(s);
            }
            if is_virtual(&request.computer) {
                sync_virtual_browser_state(s, &request.computer, &found);
            }
            if let Some(comp) = computer(s).cloned()
                && comp["id"].as_str().is_some_and(is_virtual)
            {
                let id = comp["id"].as_str().unwrap_or_default().to_owned();
                sync_virtual_browser_state(s, &id, &comp);
            }
            if !computer(s).is_some_and(|c| c["control"] == "human") {
                if was_held {
                    suspend_input(s);
                } else {
                    clear_input(s);
                }
            }
            s.screen.input_blocked = false;
            if s.screen.failed.is_none() {
                watch(s);
            }
        }
        Ok(_) => pump(s),
        Err(error) => {
            if let Ask::Input(input) = &request.ask
                && input["kind"] == "mouse_down"
            {
                // It may have gone in without its answer: the button must not stay down there.
                let mut up = input.clone();
                up["kind"] = json!("mouse_up");
                dispatch_uncancelled_input(s, up);
            }
            suspend_input(s);
            // Shown once: on the page, where it can be tried again, or above it.
            if request.ask == Ask::Computers {
                s.screen.failed = Some(error);
            } else {
                s.error = Some(error);
                ask(s, Ask::Computers);
            }
        }
    }
    true
}

fn close_screen_menus(s: &mut State) {
    if s.edits
        .get(crate::view::SELECT_OPEN)
        .is_some_and(|edit| edit.text.starts_with("screen-"))
    {
        s.edits.remove(crate::view::SELECT_OPEN);
    }
}

pub(crate) fn reset(s: &mut State) {
    s.screen.cancelled.store(true, Ordering::Release);
    close_screen_menus(s);
    clear_input(s);
    let mut virtual_dock = s.screen.virtual_dock.take();
    if let Some(dock) = virtual_dock.as_mut() {
        dock["control"] = json!("bot");
    }
    let mut browser = std::mem::take(&mut s.screen.browser);
    browser.held = false;
    browser.navigating = false;
    browser.reset_url_draft();
    s.screen = Screen {
        visit: s.screen.visit + 1,
        chosen: s.screen.chosen.take(),
        bot: s.screen.bot.take(),
        virtual_dock,
        browser,
        quality: s.screen.quality,
        show_stats: s.screen.show_stats,
        map_modifiers: s.screen.map_modifiers,
        trackpad_mode: s.screen.trackpad_mode,
        ..Default::default()
    };
}

/// Wipes all account-scoped remote screen and virtual browser state on sign-out or account switch.
pub(crate) fn clear(s: &mut State) {
    s.screen.cancelled.store(true, Ordering::Release);
    close_screen_menus(s);
    clear_input(s);
    s.screen = Screen {
        visit: s.screen.visit + 1,
        quality: s.screen.quality,
        show_stats: s.screen.show_stats,
        map_modifiers: s.screen.map_modifiers,
        trackpad_mode: s.screen.trackpad_mode,
        ..Default::default()
    };
}

/// The page closed with the owner still holding the computer: it goes back to the bots.
pub(crate) fn left(s: &mut State) {
    if !terminal_active(s)
        && !browser_active(s)
        && (s.screen.computers.is_some()
            || s.screen.watching
            || s.screen.frame.is_some()
            || s.screen.video.is_some()
            || s.screen.virtual_dock.is_some())
    {
        leave(s);
        s.screen.virtual_dock = None;
        s.screen.browser = BrowserState::default();
    }
}

fn leave(s: &mut State) {
    release_active_drag(s);
    if s.screen.control.is_none()
        && computer(s).is_some_and(|c| matches!(c["control"].as_str(), Some("human" | "taking")))
    {
        ask(s, Ask::Control(false));
    }
    let pending = s.screen.control.take();
    reset(s);
    s.screen.control = pending;
}

/// A computer and its picture already read, for the headless `screen` scene.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn preload(s: &mut State, computers: Value, picture: Option<(Pixels, f32)>) {
    s.screen.here = computers["here"].as_str().map(str::to_owned);
    s.screen.computers = Some(computers);
    s.screen.chosen = first(s);
    s.screen.frame = picture.map(|(pixels, ratio)| (String::new(), pixels, ratio));
}

/// A Linux computer whose shell has already said `said`, for the headless `terminal` scene.
#[cfg(any(test, feature = "fixtures"))]
pub(crate) fn preload_terminal(s: &mut State, computers: Value, cols: u16, said: &[u8]) {
    preload(s, computers, None);
    terminal::preload(s, cols, said);
    let mut mirror = vt100::Parser::new(60, cols.max(20), 200);
    mirror.process(said);
    s.screen.term_mirror = Some(mirror);
    s.screen.term_mirror_shell = 1;
    s.screen.term_mirror_next = said.len() as u64;
}

fn picture(s: &State, k: &Kit, held: bool) -> El {
    let video = feed(s);
    let ratio = video
        .as_ref()
        .and_then(|feed| feed.ratio())
        .or(s.screen.frame.as_ref().map(|f| f.2))
        .unwrap_or(16.0 / 10.0);
    let zoom = s.screen.zoom;
    let [pan_x, pan_y] = s.screen.pan;
    let [vw, vh] = s.screen.size;

    let mut content = el().w_full().h_full();
    if let Some(feed) = &video {
        content = content.child(
            rune::effect(crate::video::MARK)
                .w_full()
                .h_full()
                .live_offset(&feed.wake),
        );
    } else if let Some((_, pixels, _)) = &s.screen.frame {
        content = content.pixels_fit(pixels, SurfaceFit::Fit);
    } else if s.screen.failed.is_none() {
        content = content.center().child(
            text(tr("正在加载画面…"))
                .font(crate::theme::font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    if zoom > 1.0 && vw > 0.0 && vh > 0.0 {
        content = content.absolute(pan_x, pan_y).size(vw * zoom, vh * zoom);
    }

    let virtual_browser = for_virtual(s);
    let mut frame = el()
        .key("screen-picture")
        .role("img")
        .label(tr(if virtual_browser {
            "虚拟浏览器画面"
        } else {
            "远程屏幕"
        }))
        .w_full()
        .aspect_ratio(ratio)
        .radius(crate::theme::radius::MD)
        .clip_rounded(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .child(content)
        .children(controls::virtual_cursor(s, k))
        .children((!virtual_browser && s.screen.drop_hover).then(|| controls::drop_overlay(k)))
        .on_layout(|s: &mut State, rect| {
            s.screen.size = [rect[2], rect[3]];
            if s.screen.zoom > 1.0 {
                s.screen.pan = clamp_pan(s.screen.pan, s.screen.size, s.screen.zoom);
            }
        })
        .on_drop_hover(|s: &mut State, over, _| {
            if !for_virtual(s) {
                s.screen.drop_hover = over;
            }
        })
        .on_drop_files(|s: &mut State, files, _| {
            s.screen.drop_hover = false;
            if !for_virtual(s) {
                queue_upload_files(s, files.to_vec());
            }
        });

    let shown = video.is_some() || s.screen.frame.is_some();
    if !held {
        if zoom > 1.0 {
            return frame.on_drag(|s: &mut State, d: &mut Drag, tx| match d.phase {
                Phase::Down => s.screen.pan_grab = s.screen.pan,
                Phase::Move | Phase::Up => {
                    s.screen.pan = clamp_pan(
                        [s.screen.pan_grab[0] + d.dx, s.screen.pan_grab[1] + d.dy],
                        s.screen.size,
                        s.screen.zoom,
                    );
                    tx.instant();
                }
            });
        }
        let free = s.ready
            && s.screen.control.is_none()
            && computer(s).is_some_and(|c| c["control"].as_str().unwrap_or("bot") == "bot");
        return if free {
            frame.on_press(|s: &mut State| {
                ask(s, Ask::Control(true));
            })
        } else {
            frame
        };
    }

    let touch = TOUCH;
    frame = frame
        .pointer_buttons([PointerButton::Middle])
        .on_pointer_move_local(move |s: &mut State, p, tx| {
            if touch || s.screen.trackpad_mode || s.screen.pan_mode || s.screen.drag_active {
                return;
            }
            if let Some([x, y]) = at_zoomed(p.x, p.y, s.screen.size, s.screen.zoom, s.screen.pan) {
                queue_move(s, x, y, Some(tx));
                tx.live_only();
            }
        })
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            // Zoomed local panning mode on desktop.
            if s.screen.pan_mode && s.screen.zoom > 1.0 {
                match d.phase {
                    Phase::Down => s.screen.pan_grab = s.screen.pan,
                    Phase::Move | Phase::Up => {
                        s.screen.pan = clamp_pan(
                            [s.screen.pan_grab[0] + d.dx, s.screen.pan_grab[1] + d.dy],
                            s.screen.size,
                            s.screen.zoom,
                        );
                        tx.instant();
                    }
                }
                return;
            }

            let display = s.screen.selected_display.clone();
            let display_ref = display.as_deref();
            let mods = wire_modifiers(
                s.screen.sticky.merge(tx.mods()),
                s.screen.map_modifiers,
                remote_os(s),
            );

            // Mobile virtual trackpad mode: relative cursor + tap click + double-tap live drag.
            if s.screen.trackpad_mode {
                match d.phase {
                    Phase::Down => {
                        s.screen.pressed = Some(Instant::now());
                        s.screen.trackpad_start = s.screen.cursor;
                        let is_double_tap = s
                            .screen
                            .last_tap
                            .is_some_and(|at| at.elapsed() <= DOUBLE_TAP_WINDOW);
                        if is_double_tap {
                            s.screen.last_tap = None;
                            s.screen.trackpad_dragging = true;
                            let [cx, cy] = s.screen.cursor;
                            send(
                                s,
                                mouse_button_input(
                                    "mouse_down",
                                    cx,
                                    cy,
                                    "left",
                                    &mods,
                                    display_ref,
                                ),
                            );
                        }
                    }
                    Phase::Move => {
                        if d.w > 0.0 && d.h > 0.0 {
                            let [sx, sy] = s.screen.trackpad_start;
                            let cx = (sx + (d.dx / d.w) * TRACKPAD_GAIN).clamp(0.0, 1.0);
                            let cy = (sy + (d.dy / d.h) * TRACKPAD_GAIN).clamp(0.0, 1.0);
                            s.screen.cursor = [cx, cy];
                            queue_move(s, cx, cy, Some(tx));
                        }
                    }
                    Phase::Up => {
                        let pressed = s.screen.pressed.take();
                        let [cx, cy] = s.screen.cursor;
                        if s.screen.trackpad_dragging {
                            s.screen.trackpad_dragging = false;
                            send(
                                s,
                                mouse_button_input("mouse_up", cx, cy, "left", &mods, display_ref),
                            );
                        } else if let Some(pressed) = pressed.filter(|_| !d.cancelled())
                            && d.dx.hypot(d.dy) < 6.0
                        {
                            let right = pressed.elapsed() >= LONG;
                            if !right {
                                s.screen.last_tap = Some(Instant::now());
                            }
                            for ev in click_inputs(cx, cy, right, 1, &mods, display_ref) {
                                send(s, ev);
                            }
                        }
                    }
                }
                return;
            }

            // Direct touch mode on phones/tablets: tap = click, long-press = right, swipe = scroll.
            if touch {
                match d.phase {
                    Phase::Down => {
                        s.screen.pressed = Some(Instant::now());
                    }
                    Phase::Move => {}
                    Phase::Up => {
                        let pressed = s.screen.pressed.take();
                        if let Some(pressed) = pressed.filter(|_| !d.cancelled())
                            && let Some([x, y]) = at_zoomed(
                                d.start_x,
                                d.start_y,
                                [d.w, d.h],
                                s.screen.zoom,
                                s.screen.pan,
                            )
                        {
                            let [dx, dy] = [d.x - d.start_x, d.y - d.start_y];
                            if dx.hypot(dy) < 6.0 {
                                for ev in click_inputs(
                                    x,
                                    y,
                                    pressed.elapsed() >= LONG,
                                    d.clicks,
                                    &mods,
                                    display_ref,
                                ) {
                                    send(s, ev);
                                }
                            } else if let Some(sc) =
                                scroll_input(x, y, dx, dy, true, &mods, display_ref)
                            {
                                send(s, sc);
                            }
                        }
                    }
                }
                return;
            }

            // Desktop live press / drag / release (left & middle buttons, with modifiers).
            match d.phase {
                Phase::Down => {
                    let btn = button_name(tx.button());
                    s.screen.pressed = Some(Instant::now());
                    s.screen.drag_button = Some(btn);
                    s.screen.drag_active = false;
                    s.screen.drag_mods = mods.clone();
                    if s.screen.frame.is_some() || feed(s).is_some() {
                        s.screen.keyboard.focused = true;
                        s.screen.browser.url_draft.focused = false;
                    }
                    if btn == "middle"
                        && let Some([x, y]) = at_zoomed(
                            d.start_x,
                            d.start_y,
                            [d.w, d.h],
                            s.screen.zoom,
                            s.screen.pan,
                        )
                    {
                        s.screen.drag_active = true;
                        s.screen.drag_pos = [x, y];
                        send(
                            s,
                            mouse_button_input("mouse_down", x, y, btn, &mods, display_ref),
                        );
                    }
                }
                Phase::Move => {
                    let Some(btn) = s.screen.drag_button else {
                        return;
                    };
                    if !s.screen.drag_active
                        && (d.x - d.start_x).hypot(d.y - d.start_y) >= 4.0
                        && let Some([sx, sy]) = at_zoomed(
                            d.start_x,
                            d.start_y,
                            [d.w, d.h],
                            s.screen.zoom,
                            s.screen.pan,
                        )
                    {
                        s.screen.drag_active = true;
                        s.screen.drag_pos = [sx, sy];
                        let drag_mods = s.screen.drag_mods.clone();
                        send(
                            s,
                            mouse_button_input("mouse_down", sx, sy, btn, &drag_mods, display_ref),
                        );
                    }
                    if s.screen.drag_active
                        && let Some([x, y]) =
                            at_zoomed(d.x, d.y, [d.w, d.h], s.screen.zoom, s.screen.pan)
                    {
                        s.screen.drag_pos = [x, y];
                        queue_move(s, x, y, Some(tx));
                    }
                }
                Phase::Up => {
                    let pressed = s.screen.pressed.take();
                    let btn = s.screen.drag_button.take().unwrap_or("left");
                    let was_dragging = std::mem::take(&mut s.screen.drag_active);
                    let drag_mods = std::mem::take(&mut s.screen.drag_mods);
                    if was_dragging {
                        if let Some([x, y]) =
                            at_zoomed(d.x, d.y, [d.w, d.h], s.screen.zoom, s.screen.pan)
                        {
                            send(
                                s,
                                mouse_button_input("mouse_up", x, y, btn, &drag_mods, display_ref),
                            );
                        }
                    } else if let Some(pressed) = pressed.filter(|_| !d.cancelled())
                        && let Some([x, y]) = at_zoomed(
                            d.start_x,
                            d.start_y,
                            [d.w, d.h],
                            s.screen.zoom,
                            s.screen.pan,
                        )
                    {
                        for ev in click_inputs(
                            x,
                            y,
                            pressed.elapsed() >= LONG,
                            d.clicks,
                            &drag_mods,
                            display_ref,
                        ) {
                            send(s, ev);
                        }
                    }
                }
            }
        })
        .on_secondary_press_local(|s: &mut State, p, tx| {
            let display = s.screen.selected_display.clone();
            let mods = wire_modifiers(
                s.screen.sticky.merge(tx.mods()),
                s.screen.map_modifiers,
                remote_os(s),
            );
            let pos = if s.screen.trackpad_mode {
                Some(s.screen.cursor)
            } else {
                at_zoomed(p.x, p.y, s.screen.size, s.screen.zoom, s.screen.pan)
            };
            if let Some([x, y]) = pos {
                for ev in click_inputs(x, y, true, 1, &mods, display.as_deref()) {
                    send(s, ev);
                }
            }
        })
        .on_wheel(|s: &mut State, wheel, _| {
            let pos = if s.screen.trackpad_mode {
                Some(s.screen.cursor)
            } else {
                at_zoomed(wheel.x, wheel.y, s.screen.size, s.screen.zoom, s.screen.pan)
            };
            let Some([x, y]) = pos else {
                return false;
            };
            s.screen.wheel[0] += wheel.dx;
            s.screen.wheel[1] += wheel.dy;
            s.screen.wheel_at = [x, y];
            s.screen.wheel_smooth = s.screen.wheel_smooth || wheel.precise;
            s.screen.wheel_mods = wire_modifiers(
                s.screen.sticky.merge(wheel.mods),
                s.screen.map_modifiers,
                remote_os(s),
            );
            pump(s);
            true
        })
        .on_magnify(|s: &mut State, mag, _| {
            if is_mobile(s) {
                set_zoom(s, s.screen.zoom * (1.0 + mag.delta));
                return true;
            }
            let Some([x, y]) = at_zoomed(mag.x, mag.y, s.screen.size, s.screen.zoom, s.screen.pan)
            else {
                return false;
            };
            let zmod = [zoom_modifier(remote_os(s))];
            if let Some(sc) = scroll_input(
                x,
                y,
                0.0,
                mag.delta * 40.0,
                true,
                &zmod,
                s.screen.selected_display.as_deref(),
            ) {
                send(s, sc);
            }
            true
        });

    if touch || !shown {
        return frame;
    }
    // The image handles pointer gestures inside the native editor, so clicking and dragging
    // still reach the remote computer. The editor owns focus and IME; it draws no extra field.
    crate::theme::focus_ring(
        k,
        rune::text_input(&s.screen.keyboard, crate::theme::font(k, 13.0, 400.0))
            .key("screen-keyboard")
            .label(format!("{}, {}", tr("远程屏幕"), tr("键盘")))
            .without_field_menu()
            .w_full()
            .color(rune::Color::TRANSPARENT)
            .caret(rune::Color::TRANSPARENT, rune::Color::TRANSPARENT)
            .on_edit(|s: &mut State| &mut s.screen.keyboard)
            .on_input_key(|s: &mut State, event, _| {
                let Some(input) =
                    pressed_with(event, s.screen.sticky, s.screen.map_modifiers, remote_os(s))
                        .filter(|_| {
                            can_input(s) && (s.screen.frame.is_some() || feed(s).is_some())
                        })
                else {
                    return false;
                };
                send(s, input);
                true
            })
            .on_input_change(|s: &mut State, _| {
                let typed = s.screen.keyboard.text.clone();
                s.screen.keyboard.clear();
                if !typed.is_empty() && s.screen.keyboard.focused {
                    send(s, json!({"kind":"text","text":typed}));
                }
            })
            .child(frame),
        crate::theme::radius::MD,
    )
}

fn key(k: &Kit, name: &'static str, label: &str) -> El {
    small_action(k, &format!("screen-key-{name}"), label, false, move |s| {
        send(s, json!({"kind":"key","key":name}))
    })
}

fn typing(s: &State, k: &Kit) -> El {
    let edit = s.edits.get(TEXT).cloned().unwrap_or_default();
    // Return in the field sends what is in it; with nothing in it, the computer gets Return.
    let submit = |s: &mut State| {
        let typed = if let Some(edit) = s.edits.get_mut(TEXT) {
            let typed = edit.text.clone();
            edit.clear();
            typed
        } else {
            String::new()
        };
        send(
            s,
            if typed.is_empty() {
                json!({"kind":"key","key":"return"})
            } else {
                json!({"kind":"text","text":typed})
            },
        );
    };
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            crate::theme::well(
                k,
                TextInput::new(&edit)
                    .label(tr("输入文字"))
                    .placeholder(tr("输入文字"))
                    .width(None)
                    .on_edit(|s: &mut State| s.edits.entry(TEXT.into()).or_default())
                    .on_submit(move |s: &mut State, _| submit(s))
                    .plain()
                    .build(k),
                edit.focused,
            )
            .key(TEXT)
            .grow(1.0)
            .min_w(160.0),
        )
        .child(key(k, "return", "回车"))
        .child(key(k, "delete", "删除"))
        .child(key(k, "escape", "Esc"))
}

/// Whether a computer can be used from here, as the word or two its status shows.
fn standing(computer: &Value) -> (&'static str, Tone) {
    if computer["os"] == "virtual" || computer["id"].as_str().is_some_and(is_virtual) {
        return ("虚拟浏览器", Tone::Plain);
    }
    if terminal::is_terminal(computer) {
        return match computer["online"] == true {
            true => ("终端", Tone::Plain),
            false => ("不在线", Tone::Plain),
        };
    }
    if computer["screen"] != true {
        return ("需要更新助手", Tone::Warning);
    }
    let ready = crate::view::bot_details::computer_ready(computer);
    let tone = match ready {
        "可以使用" | "不在线" | "助手没有响应" => Tone::Plain,
        _ => Tone::Warning,
    };
    (ready, tone)
}

/// Every Mac and Windows PC with a helper, folded under the one on the page. Choosing one
/// folds the list again. This device is listed too, marked, but cannot be chosen.
fn devices(s: &State, k: &Kit) -> Option<El> {
    let found = s.screen.computers.as_ref()?["computers"].as_array()?;
    let name = |c: &Value| {
        let raw = c["name"].as_str();
        if c["id"] == "mac" {
            crate::view::primary_label(s, raw)
        } else {
            genmubot_client_core::i18n::t_server(raw.unwrap_or_default())
        }
    };
    let badges = |c: &Value| {
        let (words, tone) = standing(c);
        let mut tags = row().gap(6.0).center_y();
        if here(s, c) {
            tags = tags.child(
                text(tr("本设备"))
                    .font(crate::theme::font(k, 12.0, 500.0))
                    .color(k.c.text_muted),
            );
        }
        let status = if matches!(tone, Tone::Plain) {
            text(tr(words))
                .font(crate::theme::font(k, 12.0, 400.0))
                .color(k.c.text_muted)
        } else {
            crate::view::badge::badge(tr(words), tone, k)
        };
        tags.child(status)
    };
    let listed = || {
        found.iter().filter(|c| {
            (c["installed"] == true
                || terminal::is_terminal(c)
                || c["os"] == "virtual"
                || c["id"].as_str().is_some_and(is_virtual))
                && c["id"].as_str().is_some_and(valid)
        })
    };
    listed().next()?;
    let chosen = computer(s);
    let mut summary = row().gap(6.0).center_y().child(
        text(chosen.map_or_else(|| tr("设备"), name))
            .font(crate::theme::font(k, 13.0, 500.0))
            .color(k.c.text_base)
            .truncate(),
    );
    if let Some(chosen) = chosen {
        summary = summary.child(badges(chosen));
    }
    Some(crate::view::disclosure(
        k,
        "screen-devices",
        summary,
        None,
        s.screen.listing,
        |s: &mut State| s.screen.listing = !s.screen.listing,
        || {
            let mut list = ChoiceGroup::new("screen-device-list", tr("设备"));
            for c in listed() {
                let id = c["id"].as_str().unwrap_or_default().to_owned();
                let selected = s.screen.chosen.as_deref() == Some(&id);
                list = list.choice(
                    Choice::new(format!("screen-device-{id}"), name(c), selected, move |s| {
                        choose(s, &id)
                    })
                    .tag(badges(c))
                    .disabled((c["screen"] != true && !terminal::is_terminal(c)) || here(s, c)),
                );
            }
            list.build(k)
        },
    ))
}

/// The least the device or a note is squeezed to before the keys beside it go under.
const BESIDE: f32 = 200.0;

/// This Mac, short of a permission the others need to use it, with the way to give it.
fn here_lacks(s: &State, k: &Kit) -> Option<El> {
    let found = s.screen.computers.as_ref()?["computers"].as_array()?;
    let me = found.iter().find(|c| here(s, c))?;
    let id = me["id"].as_str()?.to_owned();
    (crate::view::bot_details::lacks_permission(me) && me["online"] != false).then(|| {
        let line = row()
            .w_full()
            .px(10.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .justify_end()
            .flex_wrap()
            .child(
                crate::view::muted_selectable(tr("本设备还差系统权限，其他设备控制不了它"), k)
                    .wrap_anywhere()
                    .grow(1.0)
                    .flex_basis(BESIDE)
                    .min_w(0.0),
            )
            .child(super::line_action(
                k,
                "screen-here-permissions",
                "打开系统权限",
                !s.ready,
                move |s| {
                    ask(s, Ask::Permissions(id.clone()));
                },
            ));
        crate::theme::card(k).child(line)
    })
}

pub(super) fn page(s: &State, k: &Kit) -> El {
    if for_bot(s) {
        return col().w_full().grow(1.0).child(terminal::page(s, k, false));
    }
    if s.screen.computers.is_none() {
        if for_virtual(s) {
            return col().w_full().gap(10.0).child(browser::view(s, k, false));
        }
        return match &s.screen.failed {
            Some(failed) => failure(s, k, failed),
            None => crate::view::loading(k),
        };
    }
    let page = col().w_full().gap(10.0);
    let Some(computer) = computer(s) else {
        return page
            .children(devices(s, k))
            .children(here_lacks(s, k))
            .child(crate::theme::card(k).px(10.0).py(8.0).child(note(
                "在其他电脑上登录同一个 GenmuID，就能在这里远程操控它",
                k,
            )));
    };
    if terminal::is_terminal(computer) {
        return page
            .grow(1.0)
            .children(devices(s, k))
            .children(here_lacks(s, k))
            .child(terminal::page(s, k, false));
    }
    if computer["os"] == "virtual" || computer["id"].as_str().is_some_and(is_virtual) {
        return page
            .grow(1.0)
            .children(devices(s, k))
            .children(here_lacks(s, k))
            .child(browser::view(s, k, false));
    }
    let control = computer["control"].as_str().unwrap_or("bot");
    let held = control == "human";
    let remote_permissions = (crate::view::bot_details::lacks_permission(computer)
        && computer["online"] == true)
        .then(|| {
            let id = computer["id"].as_str().unwrap_or_default().to_owned();
            let missing_msg = if computer["permissions"]["accessibility"] != true {
                tr("还差辅助功能权限")
            } else {
                tr("还差录屏与系统录音权限")
            };
            let line = row()
                .w_full()
                .px(10.0)
                .py(4.0)
                .gap(8.0)
                .center_y()
                .justify_end()
                .flex_wrap()
                .child(
                    crate::view::muted_selectable(missing_msg, k)
                        .wrap_anywhere()
                        .grow(1.0)
                        .flex_basis(BESIDE)
                        .min_w(0.0),
                )
                .child(super::line_action(
                    k,
                    "screen-permissions",
                    "打开系统权限",
                    !s.ready,
                    move |s| {
                        ask(s, Ask::Permissions(id.clone()));
                    },
                ));
            crate::theme::card(k).child(line)
        });
    // The computer on the page and what can be done with it, on one line.
    let head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .justify_end()
        .flex_wrap()
        .child(devices(s, k).map_or_else(
            || el().grow(1.0),
            |list| list.grow(1.0).flex_basis(BESIDE).min_w(0.0),
        ))
        .child(small_action(
            k,
            "screen-control",
            match control {
                "bot" => "由我接管",
                "taking" => "正在停止",
                _ => "交回 Bot",
            },
            !s.ready || control == "taking" || s.screen.control.is_some(),
            move |s| {
                ask(s, Ask::Control(!held));
            },
        ));
    let mobile = is_mobile(s);
    let mut page = page
        .children(remote_permissions)
        .child(head)
        .child(controls::toolbar(s, k, mobile))
        .children(controls::transfer_banner(s, k))
        .children((!here(s, computer)).then(|| here_lacks(s, k)).flatten());
    if let Some(failed) = &s.screen.failed {
        page = page.child(failure(s, k, failed));
    }
    page = page.child(picture(s, k, can_input(s)));
    if can_input(s) && mobile {
        page = page.child(controls::mobile_shortcut_bar(s, k));
        if s.screen.mobile_keyboard_open {
            page = page.child(typing(s, k));
        }
    }
    super::asking(page, controls::lock_question(s, k))
}

#[cfg(test)]
mod tests;
