//! Explicit Save As, separate from the chat worker and the restricted HTML surface.
use crate::model::State;
use genmubot_client_core::{Api, backup::not_saved, i18n::t};
use rune::Tx;
use std::{
    cell::RefCell,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

/// What is said once a file is saved, and how it gets to where the person is looking.
type Said = (String, fn(&mut State, String));

struct PendingSave {
    notice: Option<Said>,
    backup: bool,
    receive: mpsc::Receiver<Result<bool, String>>,
}

#[derive(Default)]
struct Downloads {
    api: Option<Api>,
    pending: Option<PendingSave>,
    pending_copy: Option<mpsc::Receiver<Option<rune::ClipboardImage>>>,
    cancelled: Arc<Mutex<bool>>,
}
thread_local! {static DOWNLOADS:RefCell<Downloads>=RefCell::new(Downloads::default());}

impl Downloads {
    fn cancel_pending(&mut self) {
        *self.cancelled.lock().unwrap() = true;
        self.cancelled = Arc::default();
        self.pending = None;
        self.pending_copy = None;
    }
}

pub fn connected(api: Api) {
    DOWNLOADS.with(|slot| slot.borrow_mut().api = Some(api));
}

pub(crate) fn current_api() -> Option<Api> {
    DOWNLOADS.with(|slot| slot.borrow().api.clone().filter(Api::is_current))
}

pub(crate) fn has_pending() -> bool {
    DOWNLOADS.with(|slot| {
        let slot = slot.borrow();
        slot.pending.is_some() || slot.pending_copy.is_some()
    }) || THUMBS.with(|thumbs| {
        let thumbs = thumbs.borrow();
        !thumbs.pending.is_empty() || thumbs.decoding > 0
    })
}

pub fn cancel_pending() {
    DOWNLOADS.with(|slot| slot.borrow_mut().cancel_pending());
}

pub fn invalidate() {
    DOWNLOADS.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.cancel_pending();
        slot.api = None;
    });
    clear_thumbs();
}

/// Releases decoded thumbnail bitmaps, encoded PNG caches, and failed-fetch records while
/// leaving the connected backend API handle and any active file downloads untouched.
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub(crate) fn clear_thumbs() {
    THUMBS.with(|thumbs| *thumbs.borrow_mut() = Thumbs::default());
}

type PendingThumbnail = (String, mpsc::Receiver<Result<PreparedThumbnail, String>>);

enum PreparedThumbnail {
    Downscaled {
        width: u32,
        height: u32,
        rgba: Arc<[u8]>,
        png: Arc<[u8]>,
        downscaled: bool,
    },
    Raw(Arc<[u8]>),
}

struct ThumbEntry {
    image: rune::Image,
    png: Arc<[u8]>,
    estimated_bytes: usize,
    last_used: u64,
    raw_fallback: bool,
    downscaled: bool,
}

/// Pictures in the chat and the composer, read once per file off the UI thread, as the web's
/// `<img src=…?inline=true>`, a few at a time. A file that fails stays a plain file card until
/// it is asked for again a while later.
#[derive(Default)]
struct Thumbs {
    asked: std::collections::HashSet<String>,
    ready: std::collections::HashMap<String, ThumbEntry>,
    ready_bytes: usize,
    tick: u64,
    /// The view being drawn, and the tick it began with: used since, a picture is on the screen.
    drawn: Option<(u64, u64)>,
    pending: Vec<PendingThumbnail>,
    failed: std::collections::HashMap<String, std::time::Instant>,
    decoding: usize,
}
thread_local! {static THUMBS: RefCell<Thumbs> = RefCell::new(Thumbs::default());}
const THUMB_BYTES: usize = 20 * 1024 * 1024;
const THUMB_MAX_SIDE: u32 = 512;
const THUMB_MAX_ITEMS: usize = 24;
const THUMB_MAX_DECODED_BYTES: usize = 12 * 1024 * 1024;
const THUMB_DECODE_PIXELS: u64 = 64_000_000;
const THUMB_MAX_FAILED: usize = 64;
const THUMB_FAILED_TTL: Duration = Duration::from_secs(5 * 60);
/// Reads at once; the cards past them ask again when one is done.
const THUMB_READS: usize = 4;
const THUMB_RETRY: Duration = Duration::from_secs(30);

impl Thumbs {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn insert_ready(&mut self, key: String, mut entry: ThumbEntry) {
        if let Some(previous) = self.ready.remove(&key) {
            self.ready_bytes = self.ready_bytes.saturating_sub(previous.estimated_bytes);
        }
        entry.last_used = self.next_tick();
        self.ready_bytes = self.ready_bytes.saturating_add(entry.estimated_bytes);
        self.ready.insert(key.clone(), entry);
        self.evict_lru(Some(&key));
    }

    /// Pictures on the screen stay, however many: each one dropped would be read again at once,
    /// in the place of another.
    fn evict_lru(&mut self, protect: Option<&str>) {
        let drawn = self.drawn.map_or(u64::MAX, |(_, since)| since);
        while self.ready.len() > THUMB_MAX_ITEMS
            || (self.ready_bytes > THUMB_MAX_DECODED_BYTES && self.ready.len() > 1)
        {
            let Some(victim) = self
                .ready
                .iter()
                .filter(|(_, entry)| entry.last_used <= drawn)
                .filter(|(k, _)| protect != Some(k.as_str()) || self.ready.len() > THUMB_MAX_ITEMS)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.ready.remove(&victim) {
                self.ready_bytes = self.ready_bytes.saturating_sub(removed.estimated_bytes);
            }
            self.asked.remove(&victim);
        }
    }

    fn prune_failed(&mut self, now: std::time::Instant) {
        self.failed
            .retain(|_, at| now.saturating_duration_since(*at) < THUMB_FAILED_TTL);
        while self.failed.len() > THUMB_MAX_FAILED {
            let Some(oldest) = self
                .failed
                .iter()
                .min_by_key(|(_, at)| *at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.failed.remove(&oldest);
        }
    }
}

fn decode_oriented_image(
    bytes: &[u8],
    allowed: Option<&[image::ImageFormat]>,
) -> Option<(
    Option<image::ImageFormat>,
    image::metadata::Orientation,
    image::DynamicImage,
)> {
    use image::{ImageDecoder, ImageReader};
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let format = reader.format();
    if let Some(allowed) = allowed
        && !format.is_some_and(|fmt| allowed.contains(&fmt))
    {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_000);
    limits.max_image_height = Some(16_000);
    limits.max_alloc = Some(THUMB_DECODE_PIXELS * 4);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > THUMB_DECODE_PIXELS {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    img.apply_orientation(orientation);
    Some((format, orientation, img))
}

fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    use image::ImageEncoder;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}

/// Decodes and downscales static raster thumbnails off the UI thread so full-resolution images
/// and raw multi-megabyte payloads are never retained in `THUMBS`. GIFs, SVGs, and unrecognized
/// formats fall back safely to `PreparedThumbnail::Raw`.
fn prepare_thumbnail(raw: Vec<u8>) -> PreparedThumbnail {
    use image::ImageFormat;

    type DecodedThumbnail = (u32, u32, Vec<u8>, Vec<u8>, bool);
    let decoded = (|| -> Option<DecodedThumbnail> {
        let (format, orientation, mut img) = decode_oriented_image(
            &raw,
            Some(&[ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP]),
        )?;
        let resized = img.width() > THUMB_MAX_SIDE || img.height() > THUMB_MAX_SIDE;
        if resized {
            img = img.thumbnail(THUMB_MAX_SIDE, THUMB_MAX_SIDE);
        }
        let rgba = img.into_rgba8();
        let (width, height) = rgba.dimensions();
        let raw_rgba = rgba.into_raw();
        let png = if !resized
            && format == Some(ImageFormat::Png)
            && orientation == image::metadata::Orientation::NoTransforms
            && raw.len() <= 512 * 1024
        {
            raw.clone()
        } else {
            encode_rgba_png(&raw_rgba, width, height)?
        };
        Some((width, height, raw_rgba, png, resized))
    })();

    match decoded {
        Some((width, height, rgba, png, downscaled)) => PreparedThumbnail::Downscaled {
            width,
            height,
            rgba: Arc::from(rgba),
            png: Arc::from(png),
            downscaled,
        },
        None => PreparedThumbnail::Raw(Arc::from(raw)),
    }
}

pub fn thumbnail(bot: &str, id: &str) -> Option<rune::Image> {
    picture(&format!("{bot}/{id}"))
}

/// A picture read with [`want_picture`], once it is decoded.
pub fn picture(key: &str) -> Option<rune::Image> {
    THUMBS.with(|t| {
        let mut t = t.borrow_mut();
        let view = rune::commit_generation();
        if t.drawn.is_none_or(|(last, _)| last != view) {
            t.drawn = Some((view, t.tick));
        }
        let tick = t.next_tick();
        let entry = t.ready.get_mut(key)?;
        entry.last_used = tick;
        entry.image.size().is_some().then(|| entry.image.clone())
    })
}

#[cfg(any(test, feature = "fixtures"))]
#[doc(hidden)]
pub fn seed_picture(key: &str) {
    let cache = rune::ImageCache::new(Arc::new(|| {}));
    let rgba = Arc::<[u8]>::from([0, 0, 0, 255]);
    let image = cache.rgba(1, 1, rgba.clone());
    assert_eq!(image.wait(), Ok([1, 1]));
    THUMBS.with(|t| {
        t.borrow_mut().insert_ready(
            key.into(),
            ThumbEntry {
                image,
                png: rgba,
                estimated_bytes: 8,
                last_used: 0,
                raw_fallback: false,
                downscaled: false,
            },
        );
    });
}

/// Drops the pictures kept under keys starting with `prefix`, so they are read again.
pub fn forget_pictures(prefix: &str) {
    THUMBS.with(|t| {
        let mut t = t.borrow_mut();
        t.ready.retain(|key, _| !key.starts_with(prefix));
        t.ready_bytes = t.ready.values().map(|entry| entry.estimated_bytes).sum();
        t.asked.retain(|key| !key.starts_with(prefix));
        t.failed.retain(|key, _| !key.starts_with(prefix));
        t.pending.retain(|(key, _)| !key.starts_with(prefix));
    });
}

/// Encodes full-resolution image bytes as PNG for the clipboard without downscaling.
fn clipboard_image_from_bytes(bytes: &[u8]) -> Option<rune::ClipboardImage> {
    if let Some(direct) = rune::ClipboardImage::from_png(bytes) {
        return Some(direct);
    }
    let (_, _, img) = decode_oriented_image(bytes, None)?;
    let rgba = img.into_rgba8();
    let (width, height) = rgba.dimensions();
    let png = encode_rgba_png(rgba.as_raw(), width, height)?;
    rune::ClipboardImage::from_png(png)
}

/// Whether right-click "copy image" is available without blocking the UI thread.
pub fn can_copy_thumbnail(bot: &str, id: &str) -> bool {
    let key = format!("{bot}/{id}");
    THUMBS.with(|t| t.borrow().ready.contains_key(&key))
        || (attachment_route(bot, id).is_ok() && current_api().is_some())
}

/// Copies the full-resolution attachment image to the clipboard. For images downscaled in the
/// thumbnail cache, fetches the original bytes from the backend on a background thread so
/// clipboard copies preserve full resolution without retaining raw multi-MB payloads in RAM.
pub fn copy_thumbnail(bot: &str, id: &str, tx: &mut Tx) {
    let key = format!("{bot}/{id}");
    let cached = THUMBS.with(|t| {
        let mut t = t.borrow_mut();
        let tick = t.next_tick();
        let entry = t.ready.get_mut(&key)?;
        entry.last_used = tick;
        Some((entry.png.clone(), entry.downscaled))
    });
    if let Some((bytes, false)) = &cached {
        if let Some(image) = clipboard_image_from_bytes(bytes) {
            tx.copy_rich(rune::ClipboardContent::default().with_image(image));
        }
        return;
    }
    let fallback = cached.map(|(bytes, _)| bytes);
    let route = attachment_route(bot, id).ok();
    let api = current_api();
    if let (Some(path), Some(api)) = (route, api) {
        let (send, receive) = mpsc::sync_channel(1);
        let url = format!("{path}?inline=true");
        let thread_fallback = fallback.clone();
        if std::thread::Builder::new()
            .name("rune-copy-image".into())
            .spawn(move || {
                let image = api
                    .bytes_limited(&url, crate::attachments::MAX_FILE_BYTES)
                    .ok()
                    .and_then(|raw| clipboard_image_from_bytes(&raw))
                    .or_else(|| {
                        thread_fallback
                            .as_deref()
                            .and_then(clipboard_image_from_bytes)
                    });
                let _ = send.send(image);
            })
            .is_ok()
        {
            DOWNLOADS.with(|slot| slot.borrow_mut().pending_copy = Some(receive));
            tx.wake_after(Duration::from_millis(50));
            return;
        }
    }
    if let Some(image) = fallback.as_deref().and_then(clipboard_image_from_bytes) {
        tx.copy_rich(rune::ClipboardContent::default().with_image(image));
    }
}

/// From an `on_layout_tx` handler: start reading the picture the first time its card shows.
pub fn want_thumbnail(state: &State, bot: &str, id: &str, tx: &mut Tx) -> bool {
    let Ok(path) = attachment_route(bot, id) else {
        return false;
    };
    want_picture(
        state,
        format!("{bot}/{id}"),
        format!("{path}?inline=true"),
        tx,
    )
}

/// Starts reading the picture at `path` once, kept under `key` (a key that changes with the
/// file, so a replaced one is read again).
pub fn want_picture(state: &State, key: String, path: String, tx: &mut Tx) -> bool {
    if state.fixture
        || THUMBS.with(|t| {
            let t = t.borrow();
            t.asked.contains(&key)
                || t.pending.len() >= THUMB_READS
                || t.failed
                    .get(&key)
                    .is_some_and(|at| at.elapsed() < THUMB_RETRY)
        })
    {
        return false;
    }
    let Some(api) = current_api() else {
        return false;
    };
    let (send, receive) = mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("rune-thumbnail".into())
        .spawn(move || {
            let prepared = api.bytes_limited(&path, THUMB_BYTES).map(prepare_thumbnail);
            let _ = send.send(prepared);
        })
        .is_err()
    {
        return false;
    }
    THUMBS.with(|t| {
        let mut t = t.borrow_mut();
        t.asked.insert(key.clone());
        t.pending.push((key, receive));
    });
    tx.wake_after(Duration::from_millis(50));
    true
}

pub fn poll_thumbnails(state: &State, tx: &mut Tx) -> bool {
    THUMBS.with(|t| {
        let mut t = t.borrow_mut();
        // Update estimated byte size for any raw-fallback image once Rune decodes its dimensions.
        let mut resized = false;
        for entry in t.ready.values_mut() {
            if entry.raw_fallback
                && let Some([w, h]) = entry.image.size()
            {
                let decoded = (w as usize)
                    .saturating_mul(h as usize)
                    .saturating_mul(4)
                    .saturating_add(entry.png.len());
                entry.estimated_bytes = decoded;
                entry.raw_fallback = false;
                resized = true;
            }
        }
        if resized {
            t.ready_bytes = t.ready.values().map(|entry| entry.estimated_bytes).sum();
            t.evict_lru(None);
        }
        // A decoded picture changes the card's size, so the view runs again once it is ready.
        let decoding = t
            .ready
            .values()
            .filter(|entry| entry.image.size().is_none() && entry.image.error().is_none())
            .count();
        let changed = decoding < t.decoding;
        t.decoding = decoding;
        if t.pending.is_empty() {
            if decoding > 0 {
                tx.wake_after(Duration::from_millis(50));
            }
            return changed;
        }
        let pending = std::mem::take(&mut t.pending);
        let mut changed = changed;
        for (key, receive) in pending {
            match receive.try_recv() {
                Ok(Ok(prepared)) => {
                    if let Some(cache) = &state.images {
                        let entry = match prepared {
                            PreparedThumbnail::Downscaled {
                                width,
                                height,
                                rgba,
                                png,
                                downscaled,
                            } => {
                                let estimated_bytes = rgba.len().saturating_add(png.len());
                                let image = cache.rgba(width, height, rgba);
                                ThumbEntry {
                                    image,
                                    png,
                                    estimated_bytes,
                                    last_used: 0,
                                    raw_fallback: false,
                                    downscaled,
                                }
                            }
                            PreparedThumbnail::Raw(bytes) => {
                                let estimated_bytes = bytes.len();
                                let image = cache.load(bytes.clone());
                                ThumbEntry {
                                    image,
                                    png: bytes,
                                    estimated_bytes,
                                    last_used: 0,
                                    raw_fallback: true,
                                    downscaled: false,
                                }
                            }
                        };
                        t.insert_ready(key, entry);
                        t.decoding += 1;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => t.pending.push((key, receive)),
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    t.asked.remove(&key);
                    let now = std::time::Instant::now();
                    t.failed.insert(key, now);
                    t.prune_failed(now);
                    // A read is free: the cards still waiting lay out and ask.
                    changed = true;
                }
            }
        }
        if !t.pending.is_empty() || t.decoding > 0 {
            tx.wake_after(Duration::from_millis(50));
        }
        changed
    })
}

pub(crate) fn filename(value: &str) -> String {
    const LONGEST: usize = 220;
    let value = value.rsplit(['/', '\\']).next().unwrap_or("");
    let result: String = value
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*'))
        .collect();
    let result = result.trim().trim_end_matches(['.', ' ']);
    if result.is_empty() || matches!(result, "." | "..") {
        "download".into()
    } else if result.len() > LONGEST {
        // The extension says what opens the file, so the cut goes before it.
        let ext = result.rfind('.').map_or("", |dot| &result[dot..]);
        let ext = if ext.len() > 16 { "" } else { ext };
        let stem = crate::view::selection_bar::clip(result, LONGEST - ext.len());
        format!("{}{ext}", stem.trim_end_matches(['.', ' ']))
    } else {
        result.into()
    }
}

fn segment(value: &str) -> Result<String, String> {
    if value.is_empty()
        || value.len() > 200
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("文件编号无效，请重新打开所属对话。".into());
    }
    Ok(value.into())
}

pub(crate) fn attachment_route(bot: &str, id: &str) -> Result<String, String> {
    let bot = segment(bot)?;
    let id = segment(id)?;
    Ok(format!("/bots/{bot}/attachments/{id}/download"))
}

/// After a collision, number the original name: `name 2.ext`, `name 3.ext`…
fn numbered_name(file: &Path, number: u64) -> PathBuf {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let ext = file
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    file.with_file_name(format!("{stem} {number}{ext}"))
}

pub fn save(path: &Path, bytes: &[u8], current: impl Fn() -> bool) -> Result<(), String> {
    save_scoped(path, true, bytes, &Mutex::default(), current).map(drop)
}

fn save_scoped(
    path: &Path,
    overwrite: bool,
    bytes: &[u8],
    cancelled: &Mutex<bool>,
    current: impl Fn() -> bool,
) -> Result<PathBuf, String> {
    write_scoped(path, overwrite, cancelled, current, |file| {
        file.write_all(bytes).map_err(not_saved)
    })
}

fn write_scoped(
    path: &Path,
    overwrite: bool,
    cancelled: &Mutex<bool>,
    current: impl Fn() -> bool,
    write: impl FnOnce(&mut std::fs::File) -> Result<(), String>,
) -> Result<PathBuf, String> {
    if *cancelled.lock().unwrap() || !current() {
        return Err("后台已断开，请检查文件状态后重新下载。".into());
    }
    let parent = path
        .parent()
        .filter(|p| p.is_dir())
        .ok_or("保存目录不可用。")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(not_saved)?;
    write(temporary.as_file_mut())?;
    temporary.as_file().sync_all().map_err(not_saved)?;
    let mut candidate = path.to_owned();
    let mut number = 1;
    loop {
        // Serialize each commit with cancellation, including numbered candidates.
        let guard = cancelled.lock().unwrap();
        if *guard || !current() {
            return Err("后台已断开，文件没有保存。".into());
        }
        let result = if overwrite {
            temporary.persist(&candidate)
        } else {
            temporary.persist_noclobber(&candidate)
        };
        drop(guard);
        match result {
            Ok(_) => return Ok(candidate),
            Err(error) if !overwrite && error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                temporary = error.file;
                number += 1;
                candidate = numbered_name(path, number);
            }
            Err(error) => return Err(not_saved(error.error)),
        }
    }
}

fn fetch_and_save(
    path: &Path,
    overwrite: bool,
    cancelled: &Mutex<bool>,
    current: impl Fn() -> bool,
    fetch: impl FnOnce(&mut std::fs::File) -> Result<(), String>,
) -> Result<Option<PathBuf>, String> {
    if *cancelled.lock().unwrap() || !current() {
        return Ok(None);
    }
    write_scoped(path, overwrite, cancelled, current, fetch).map(Some)
}

/// Called only from an explicit native download control. Creating the RFD future stays
/// on the UI thread; selecting, fetching and writing do not occupy the HTTP action queue.
/// A phone has no folders to choose from: the file goes to the app's own cache and the shell
/// opens it in the system's viewer, which can share it or save it elsewhere.
pub fn request(state: &mut State, bot: &str, id: &str, name: &str, tx: &mut Tx) {
    request_path(
        state,
        attachment_route(bot, id),
        name,
        crate::attachments::MAX_FILE_BYTES,
        tx,
    );
}

/// Downloads bytes from an extension-provided API route up to `limit` bytes and saves them
/// (optionally opening the saved file on desktop).
pub fn request_bytes_save(
    state: &mut State,
    route: String,
    name: &str,
    limit: usize,
    open: bool,
    tx: &mut Tx,
) {
    request_file(state, name, open, "save", tx, move |api| {
        api.bytes_limited(&route, limit)
    });
}

pub fn request_workspace(state: &mut State, bot: &str, path: &str, name: &str, tx: &mut Tx) {
    request_path(
        state,
        workspace_route(bot, path),
        name,
        256 * 1024 * 1024,
        tx,
    );
}

pub fn request_mail(
    state: &mut State,
    scope: crate::mail_operations::Scope,
    id: String,
    index: usize,
    name: &str,
    tx: &mut Tx,
) {
    request_file(state, name, false, "save", tx, move |api| {
        crate::mail_operations::download_attachment(api, &scope, &id, index)
    });
}

pub fn request_backup_archive(
    state: &mut State,
    id: &str,
    passphrase: String,
    include_secrets: bool,
    tx: &mut Tx,
) {
    if id.is_empty() || id.len() > 200 || id.contains(['/', '\\']) {
        state.backup_error = Some(crate::theme::tr("无效的备份名称"));
        return;
    }
    state.backup_error = None;
    let route = format!(
        "{}/{}/archive",
        crate::view::panels::storage::BACKUPS,
        crate::composition::encode(id),
    );
    let name = format!("genmubot-backup-{id}.tar.gz.age");
    request_stream_kind(
        state,
        &name,
        false,
        "save",
        true,
        tx,
        move |api, file, cancelled| {
            api.download_backup(&route, passphrase, include_secrets, file, || {
                !*cancelled.lock().unwrap()
            })
        },
    );
}

pub fn request_space(state: &mut State, path: &str, name: &str, tx: &mut Tx) {
    let route = crate::view::space::file_route(path);
    request_path(state, Ok(route), name, 256 * 1024 * 1024, tx);
}

pub(crate) fn workspace_route(bot: &str, path: &str) -> Result<String, String> {
    if !crate::composition::workspace_path(path, false) {
        return Err("工作目录路径无效。".into());
    }
    Ok(format!(
        "/bots/{}/files/download?path={}",
        segment(bot)?,
        crate::composition::encode(path)
    ))
}

fn request_path(
    state: &mut State,
    path: Result<String, String>,
    name: &str,
    limit: usize,
    tx: &mut Tx,
) {
    let path = match path {
        Ok(path) => path,
        Err(error) => {
            state.error = Some(error);
            return;
        }
    };
    request_file(state, name, false, "save", tx, move |api| {
        api.bytes_limited(&path, limit)
    });
}

/// A preview-only file shown on a phone, which has no web view to preview it in: it comes
/// down into the app's own scratch folder (out of backups, emptied at each launch) and the shell
/// only shows it, deleting it when the preview closes. It never goes to Downloads. A desktop
/// previews these in the app and never reaches here.
pub fn request_view(state: &mut State, route: String, name: &str, tx: &mut Tx) {
    request_file(state, name, false, "view", tx, move |api| {
        api.bytes_limited(&route, 10 << 20)
    });
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(unused_variables))]
fn spawn_save_job(
    state: &mut State,
    name: &str,
    thread_name: &'static str,
    open: bool,
    phone: &'static str,
    notice: Option<Said>,
    backup: bool,
    cancelled: Arc<Mutex<bool>>,
    tx: &mut Tx,
    current: impl Fn() -> bool + Send + 'static,
    fetch: impl FnOnce(&mut std::fs::File) -> Result<(), String> + Send + 'static,
) -> bool {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let (direct, use_dialog) = {
        let folder = Path::new(&state.download_folder);
        let direct = (!state.download_folder.is_empty() && folder.is_dir())
            .then(|| folder.join(filename(name)));
        let use_dialog = direct.is_none();
        (direct, use_dialog)
    };
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let dialog = use_dialog.then(|| {
        crate::view::file_dialog(state, tx, |picker| {
            picker.set_file_name(filename(name)).save_file()
        })
    });
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let (direct, use_dialog) = (
        crate::hooks::default_hooks()
            .mobile()
            .scratch()
            .map(|folder| folder.join(filename(name))),
        false,
    );
    let (send, receive) = mpsc::sync_channel(1);
    match std::thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            let path = match (direct, dialog) {
                (Some(path), _) => Some(path),
                (None, Some(dialog)) => {
                    crate::view::composer_attachments::wait(dialog).map(|f| f.path().to_owned())
                }
                (None, None) => None,
            };
            #[cfg(any(target_os = "ios", target_os = "android"))]
            let path = direct;
            let result = match path {
                None => Ok(false),
                Some(path) => fetch_and_save(&path, use_dialog, &cancelled, current, fetch)
                    .and_then(|saved| {
                        #[cfg(not(any(target_os = "ios", target_os = "android")))]
                        if open && let Some(saved) = &saved {
                            crate::desktop::open_file(saved);
                        }
                        shown(phone, saved.is_some(), saved.as_deref().unwrap_or(&path))
                    }),
            };
            let _ = send.send(result);
        }) {
        Ok(_) => {
            DOWNLOADS.with(|slot| {
                slot.borrow_mut().pending = Some(PendingSave {
                    notice,
                    backup,
                    receive,
                })
            });
            tx.wake_after(Duration::from_millis(50));
            true
        }
        Err(_) => false,
    }
}

/// Saves already-fetched bytes (such as exported CSV) to the configured download folder or via
/// the native Save As dialog, returning `false` when unavailable so the caller can fall back.
pub fn save_bytes(
    state: &mut State,
    name: &str,
    bytes: Vec<u8>,
    notice: Said,
    tx: &mut Tx,
) -> bool {
    if state.fixture || cfg!(test) {
        return false;
    }
    let Some(cancelled) = DOWNLOADS.with(|slot| {
        let slot = slot.borrow();
        slot.pending.is_none().then(|| slot.cancelled.clone())
    }) else {
        return false;
    };
    spawn_save_job(
        state,
        name,
        "rune-export",
        false,
        "save",
        Some(notice),
        false,
        cancelled,
        tx,
        || true,
        move |file| file.write_all(&bytes).map_err(not_saved),
    )
}

/// `open`: show the saved file on a desktop. A phone's shell shows or files it itself: `phone`
/// is what it is asked to do, `save` (an iPhone shows it, Android files it in Downloads) or
/// `view` (shown only).
fn request_file(
    state: &mut State,
    name: &str,
    open: bool,
    phone: &'static str,
    tx: &mut Tx,
    fetch: impl FnOnce(&Api) -> Result<Vec<u8>, String> + Send + 'static,
) {
    request_stream(state, name, open, phone, tx, move |api, file, _| {
        file.write_all(&fetch(api)?).map_err(not_saved)
    });
}

fn request_stream(
    state: &mut State,
    name: &str,
    open: bool,
    phone: &'static str,
    tx: &mut Tx,
    fetch: impl FnOnce(&Api, &mut std::fs::File, &Mutex<bool>) -> Result<(), String> + Send + 'static,
) {
    request_stream_kind(state, name, open, phone, false, tx, fetch);
}

fn route_save_error(state: &mut State, backup: bool, error: String) {
    if backup {
        state.backup_error = Some(error);
    } else {
        state.error = Some(error);
    }
}

fn request_stream_kind(
    state: &mut State,
    name: &str,
    open: bool,
    phone: &'static str,
    backup: bool,
    tx: &mut Tx,
    fetch: impl FnOnce(&Api, &mut std::fs::File, &Mutex<bool>) -> Result<(), String> + Send + 'static,
) {
    if state.fixture {
        route_save_error(state, backup, "合成场景不会保存文件。".into());
        return;
    }
    let prepared = DOWNLOADS.with(|slot| {
        let slot = slot.borrow();
        if slot.pending.is_some() {
            return Err("另一个文件仍在保存，请稍后重试。".into());
        }
        let api = slot
            .api
            .clone()
            .filter(Api::is_current)
            .ok_or("后台尚未连接。")?;
        Ok((api, slot.cancelled.clone()))
    });
    let (api, cancelled) = match prepared {
        Ok(value) => value,
        Err(error) => {
            route_save_error(state, backup, error);
            return;
        }
    };
    let check_api = api.clone();
    let stop = cancelled.clone();
    if spawn_save_job(
        state,
        name,
        "rune-download",
        open,
        phone,
        None,
        backup,
        cancelled,
        tx,
        move || check_api.is_current(),
        move |file| fetch(&api, file, &stop),
    ) {
        if backup {
            state.backup_busy = true;
        }
    } else {
        route_save_error(state, backup, "无法打开保存对话框，请重试。".into());
    }
}

/// Whether to say the file was saved. A phone's shell takes the file from here: an iPhone
/// shows it and answers nothing, Android copies it into Downloads and answers whether it did.
fn shown(phone: &'static str, saved: bool, path: &Path) -> Result<bool, String> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    if saved {
        let (send, receive) = mpsc::channel();
        crate::hooks::default_hooks().mobile().ask(
            phone,
            serde_json::json!({ "path": path.to_string_lossy() }),
            Box::new(move |answer| {
                let _ = send.send(answer["saved"].as_bool());
            }),
        );
        return match receive.recv() {
            Ok(None) => Ok(false),
            Ok(Some(true)) => Ok(true),
            _ => Err("保存文件没有完成，请重试。".into()),
        };
    }
    let _ = (phone, path);
    Ok(saved)
}

pub fn poll(state: &mut State, tx: &mut Tx) -> bool {
    DOWNLOADS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let mut changed = false;
        let mut waiting = false;
        if let Some(receive) = &slot.pending_copy {
            match receive.try_recv() {
                Ok(Some(image)) => {
                    slot.pending_copy = None;
                    tx.copy_rich(rune::ClipboardContent::default().with_image(image));
                    changed = true;
                }
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                    slot.pending_copy = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    waiting = true;
                }
            }
        }
        if let Some(pending) = &slot.pending {
            match pending.receive.try_recv() {
                Ok(result) => {
                    let finished = slot.pending.take();
                    let (notice, backup) = finished
                        .map(|item| (item.notice, item.backup))
                        .unwrap_or((None, false));
                    if backup {
                        state.backup_busy = false;
                    }
                    match result {
                        Ok(true) => {
                            if let Some((notice, say)) = notice {
                                say(state, notice);
                            } else {
                                state.status = t("已保存", &[]);
                            }
                        }
                        Ok(false) => {}
                        Err(error) => route_save_error(state, backup, error),
                    }
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    waiting = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let backup = slot.pending.take().is_some_and(|item| item.backup);
                    if backup {
                        state.backup_busy = false;
                    }
                    route_save_error(state, backup, "保存文件没有完成，请重试。".into());
                    changed = true;
                }
            }
        }
        if waiting {
            tx.wake_after(Duration::from_millis(50));
        }
        changed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgotten_pictures_are_asked_for_again() {
        let paper = "/records/a/front@1";
        let other_side = "/records/a/back@1";
        let (send, receive) = mpsc::sync_channel(1);
        seed_picture(paper);
        seed_picture("bot/1");
        super::THUMBS.with(|t| {
            let mut t = t.borrow_mut();
            t.asked.insert(paper.into());
            t.asked.insert("bot/1".into());
            t.pending.push((other_side.into(), receive));
        });
        super::forget_pictures("/records");
        assert!(
            send.send(Ok(PreparedThumbnail::Raw(Arc::from([]))))
                .is_err()
        );
        assert!(picture(paper).is_none());
        assert!(picture("bot/1").is_some());
        super::THUMBS.with(|t| {
            let t = t.borrow();
            assert!(!t.asked.contains(paper));
            assert!(t.asked.contains("bot/1"));
        });
    }

    #[test]
    fn direct_download_preserves_a_file_created_during_fetch() {
        let folder = tempfile::tempdir().unwrap();
        let target = folder.path().join("合同.pdf");
        let saved = fetch_and_save(
            &target,
            false,
            &Mutex::default(),
            || true,
            |file| {
                std::fs::write(&target, b"arrived during download").unwrap();
                file.write_all(b"downloaded body")
                    .map_err(|e| e.to_string())
            },
        )
        .unwrap();
        assert_eq!(saved, Some(folder.path().join("合同 2.pdf")));
        assert_eq!(std::fs::read(&target).unwrap(), b"arrived during download");
        assert_eq!(
            std::fs::read(folder.path().join("合同 2.pdf")).unwrap(),
            b"downloaded body"
        );
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_download_into_the_chosen_folder_takes_the_next_free_name() {
        let folder = tempfile::tempdir().unwrap();
        let cancelled = Mutex::default();
        for (name, saved_as) in [
            ("合同.pdf", "合同.pdf"),
            ("合同.pdf", "合同 2.pdf"),
            ("合同.pdf", "合同 3.pdf"),
            ("notes", "notes"),
            ("notes", "notes 2"),
        ] {
            let path = folder.path().join(name);
            let body = saved_as.as_bytes();
            let saved = save_scoped(&path, false, body, &cancelled, || true).unwrap();
            assert_eq!(saved, folder.path().join(saved_as), "the name to open");
            assert_eq!(std::fs::read(folder.path().join(saved_as)).unwrap(), body);
        }
    }
    #[test]
    fn a_long_file_name_is_cut_before_its_extension() {
        let cut = filename(&format!("{}.pdf", "报".repeat(120)));
        assert!(cut.len() <= 220 && cut.ends_with("报.pdf"), "{cut}");
        // The last dot of a sentence starts no extension.
        let cut = filename(&format!("v1.{}", "x".repeat(300)));
        assert_eq!(cut, format!("v1.{}", "x".repeat(217)));
        // Nor does a cut leave a name Windows refuses.
        let cut = filename(&format!("{} {}", "x".repeat(219), "y".repeat(300)));
        assert_eq!(cut, "x".repeat(219));
    }
    #[test]
    fn file_metadata_cannot_select_a_parent_directory_or_make_a_blank_default_name() {
        assert_eq!(filename("../../outside/文件.txt"), "文件.txt");
        assert_eq!(filename("..\\outside\\file.txt"), "file.txt");
        assert_eq!(filename(".\0. "), "download");
        assert!(filename(&"中".repeat(200)).len() <= 220);
        for id in ["", "..", "a/b", "a\\b", "a\0b", "a?other=1", "../file"] {
            assert!(attachment_route(id, "id").is_err());
            assert!(attachment_route("bot", id).is_err());
        }
    }
    #[test]
    fn workspace_download_is_exactly_scoped_and_encoded() {
        assert_eq!(
            workspace_route("bot", "目录/A ? #.txt").unwrap(),
            "/bots/bot/files/download?path=%E7%9B%AE%E5%BD%95%2FA%20%3F%20%23.txt"
        );
        for path in ["", "../outside", "/absolute", "C:\\absolute"] {
            assert!(workspace_route("bot", path).is_err());
        }
        assert!(workspace_route("bot?x=y", "a.txt").is_err());
    }

    #[test]
    fn interrupted_save_preserves_the_previous_file_and_removes_the_temporary_body() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("file.txt");
        std::fs::write(&target, b"keep original").unwrap();
        let calls = std::cell::Cell::new(0);
        assert!(
            save(&target, b"new body", || {
                calls.set(calls.get() + 1);
                calls.get() == 1
            })
            .is_err()
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"keep original");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
        save(&target, b"complete new body", || true).unwrap();
        assert_eq!(std::fs::read(target).unwrap(), b"complete new body");
    }

    #[test]
    fn workspace_switch_ignores_old_dialog_and_fetch_completions() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("file.txt");
        let (send, receive) = mpsc::sync_channel(1);
        let mut downloads = Downloads {
            pending: Some(PendingSave {
                notice: None,
                backup: false,
                receive,
            }),
            ..Downloads::default()
        };
        let old = downloads.cancelled.clone();
        downloads.cancel_pending();
        assert!(send.send(Ok(true)).is_err());
        assert!(
            fetch_and_save(
                &target,
                true,
                &old,
                || true,
                |_| panic!("old dialog fetched a file")
            )
            .unwrap()
            .is_none()
        );

        let old = downloads.cancelled.clone();
        let result = fetch_and_save(
            &target,
            true,
            &old,
            || true,
            |file| {
                downloads.cancel_pending();
                file.write_all(b"old workspace").map_err(|e| e.to_string())
            },
        );
        assert!(result.is_err());
        assert!(!target.exists());
        std::fs::write(&target, b"selected for replacement").unwrap();
        assert!(
            fetch_and_save(
                &target,
                true,
                &downloads.cancelled,
                || true,
                |file| file.write_all(b"new workspace").map_err(|e| e.to_string())
            )
            .unwrap()
            .is_some()
        );
        assert_eq!(std::fs::read(target).unwrap(), b"new workspace");
    }

    #[test]
    fn thumbnails_downscale_large_images_and_keep_non_raster_fallback_safe() {
        use image::ImageEncoder as _;

        // Encode a 1600x800 PNG (aspect 2:1) — well above THUMB_MAX_SIDE (512).
        let img = image::RgbaImage::from_pixel(1600, 800, image::Rgba([40, 120, 200, 255]));
        let mut raw_png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut raw_png)
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();

        match prepare_thumbnail(raw_png.clone()) {
            PreparedThumbnail::Downscaled {
                width,
                height,
                rgba,
                png,
                downscaled,
            } => {
                assert!(downscaled);
                assert!(width <= THUMB_MAX_SIDE && height <= THUMB_MAX_SIDE);
                assert_eq!((width, height), (512, 256));
                assert_eq!(rgba.len(), (width * height * 4) as usize);
                let decoded = image::load_from_memory(&png).unwrap();
                assert_eq!((decoded.width(), decoded.height()), (512, 256));
            }
            PreparedThumbnail::Raw(_) => panic!("expected large PNG to be downscaled"),
        }
        // Full-resolution copy preserves original dimensions instead of the <=512px thumbnail.
        let full_copy = clipboard_image_from_bytes(&raw_png).expect("full-res PNG copy");
        assert_eq!(full_copy.size(), (1600, 800));

        // Small image (<= 512) is not upscaled.
        let small = image::RgbaImage::from_pixel(120, 80, image::Rgba([10, 20, 30, 255]));
        let mut small_png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut small_png)
            .write_image(
                small.as_raw(),
                small.width(),
                small.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        match prepare_thumbnail(small_png) {
            PreparedThumbnail::Downscaled {
                width,
                height,
                downscaled,
                ..
            } => {
                assert!(!downscaled);
                assert_eq!((width, height), (120, 80));
            }
            PreparedThumbnail::Raw(_) => panic!("expected small PNG to decode"),
        }

        // SVG / non-image bytes safely fall back to Raw.
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec();
        match prepare_thumbnail(svg.clone()) {
            PreparedThumbnail::Raw(bytes) => assert_eq!(&*bytes, svg.as_slice()),
            PreparedThumbnail::Downscaled { .. } => panic!("SVG must stay on Raw fallback"),
        }
    }

    #[test]
    fn thumbnail_cache_enforces_lru_item_and_byte_caps_and_prunes_failed() {
        let cache = rune::ImageCache::new(Arc::new(|| {}));
        let dummy_image = || {
            let rgba = Arc::<[u8]>::from([0, 0, 0, 255]);
            let image = cache.rgba(1, 1, rgba);
            assert_eq!(image.wait(), Ok([1, 1]));
            image
        };

        let mut thumbs = Thumbs::default();
        // Insert 20 entries of 1 MiB each -> 12 MiB byte cap must evict oldest 8.
        let one_mib = 1024 * 1024;
        for i in 0..20 {
            let key = format!("k/{i}");
            thumbs.asked.insert(key.clone());
            thumbs.insert_ready(
                key,
                ThumbEntry {
                    image: dummy_image(),
                    png: Arc::from([]),
                    estimated_bytes: one_mib,
                    last_used: 0,
                    raw_fallback: false,
                    downscaled: false,
                },
            );
            // Keep k/0 hot by touching it once while it is still present.
            if i == 10 {
                let tick = thumbs.next_tick();
                if let Some(entry) = thumbs.ready.get_mut("k/0") {
                    entry.last_used = tick;
                }
            }
        }
        assert!(thumbs.ready_bytes <= THUMB_MAX_DECODED_BYTES);
        assert!(thumbs.ready.len() <= THUMB_MAX_ITEMS);
        assert_eq!(thumbs.ready.len(), THUMB_MAX_DECODED_BYTES / one_mib);
        assert!(
            thumbs.ready.contains_key("k/0"),
            "recently touched entry stays"
        );
        assert!(
            !thumbs.ready.contains_key("k/1") && !thumbs.asked.contains("k/1"),
            "evicted LRU entry is also cleared from asked"
        );

        // Item cap: insert 60 tiny entries -> capped at THUMB_MAX_ITEMS (24).
        let mut small = Thumbs::default();
        for i in 0..60 {
            let key = format!("s/{i}");
            small.asked.insert(key.clone());
            small.insert_ready(
                key,
                ThumbEntry {
                    image: dummy_image(),
                    png: Arc::from([]),
                    estimated_bytes: 16,
                    last_used: 0,
                    raw_fallback: false,
                    downscaled: false,
                },
            );
        }
        assert_eq!(small.ready.len(), THUMB_MAX_ITEMS);
        assert!(!small.ready.contains_key("s/0"));
        assert!(small.ready.contains_key("s/59"));

        // Failed cache prunes expired entries (> 5 min) and caps count at 64.
        let now = std::time::Instant::now();
        small.failed.insert(
            "expired".into(),
            now - THUMB_FAILED_TTL - Duration::from_secs(1),
        );
        for i in 0..80 {
            small.failed.insert(
                format!("fail/{i}"),
                now - Duration::from_secs(80 - i as u64),
            );
        }
        small.prune_failed(now);
        assert!(!small.failed.contains_key("expired"));
        assert_eq!(small.failed.len(), THUMB_MAX_FAILED);
        assert!(!small.failed.contains_key("fail/0"));
        assert!(small.failed.contains_key("fail/79"));
    }

    #[test]
    fn pictures_on_the_screen_are_not_dropped_for_one_another() {
        clear_thumbs();
        let all = THUMB_MAX_ITEMS + 6;
        let mut rt = rune::Runtime::new(
            all,
            |shown: &usize, _| {
                for i in 0..*shown {
                    picture(&format!("bot/{i}"));
                }
                rune::el()
            },
            (100.0, 100.0),
            rune::Env::new(false, 1.0),
        );
        for i in 0..all {
            seed_picture(&format!("bot/{i}"));
            rt.update(|_, _| {});
            rt.frame(0.0);
        }
        let kept = || THUMBS.with(|t| t.borrow().ready.len());
        assert_eq!(kept(), all, "each evicted one would be read again at once");

        // Scrolled away, they make room for the next one.
        rt.update(|shown, _| *shown = 3);
        rt.frame(0.0);
        seed_picture("bot/next");
        assert_eq!(kept(), THUMB_MAX_ITEMS);
        for key in ["bot/0", "bot/1", "bot/2", "bot/next"] {
            assert!(picture(key).is_some(), "{key}");
        }
        clear_thumbs();
    }

    #[test]
    fn clear_thumbs_releases_decoded_cache_without_clearing_api_or_downloads() {
        let api = Api::new(
            4317,
            Arc::new(genmubot_client_core::Server::failed("fixture".into())),
            None,
        );
        connected(api);
        let (send, receive) = mpsc::sync_channel(1);
        DOWNLOADS.with(|slot| {
            slot.borrow_mut().pending = Some(PendingSave {
                notice: Some(("saving".into(), State::say_usage)),
                backup: false,
                receive,
            });
        });
        seed_picture("bot/thumb-1");
        THUMBS.with(|t| {
            let mut t = t.borrow_mut();
            t.asked.insert("bot/thumb-1".into());
            t.failed
                .insert("bot/failed".into(), std::time::Instant::now());
        });

        clear_thumbs();

        assert!(picture("bot/thumb-1").is_none());
        THUMBS.with(|t| {
            let t = t.borrow();
            assert!(t.ready.is_empty());
            assert_eq!(t.ready_bytes, 0);
            assert!(t.asked.is_empty());
            assert!(t.failed.is_empty());
        });
        DOWNLOADS.with(|slot| {
            let slot = slot.borrow();
            assert!(
                slot.api.is_some(),
                "clear_thumbs must preserve DOWNLOADS.api"
            );
            assert!(
                slot.pending.is_some(),
                "clear_thumbs must preserve active downloads"
            );
        });
        assert!(send.send(Ok(true)).is_ok());
        // Clean up thread-local test state.
        invalidate();
    }

    #[test]
    fn a_file_saved_from_the_usage_page_is_told_there_and_a_tables_rows_never_are() {
        let chat: fn(&mut State, String) = |s, words| s.notice = Some(words);
        for (panel, say, on_page) in [
            (
                Some("usage"),
                State::say_usage as fn(&mut State, String),
                true,
            ),
            (None, State::say_usage, false),
            (Some("usage"), chat, false),
        ] {
            let (send, receive) = mpsc::sync_channel(1);
            DOWNLOADS.with(|slot| {
                slot.borrow_mut().pending = Some(PendingSave {
                    notice: Some(("saved".into(), say)),
                    backup: false,
                    receive,
                });
            });
            send.send(Ok(true)).unwrap();
            let mut state = State {
                panel: panel.map(Into::into),
                ..State::default()
            };
            assert!(poll(&mut state, &mut Tx::default()));
            assert_eq!(state.usage.notice.is_some(), on_page);
            assert_eq!(state.notice.is_some(), !on_page);
        }
        invalidate();
    }

    #[test]
    fn backup_export_completion_clears_backup_busy_and_routes_errors_to_backup_error() {
        let state = State {
            backup_busy: true,
            ..State::default()
        };
        let (send, receive) = mpsc::sync_channel(1);
        DOWNLOADS.with(|slot| {
            slot.borrow_mut().pending = Some(PendingSave {
                notice: None,
                backup: true,
                receive,
            });
        });
        send.send(Err("export failed".into())).unwrap();
        let mut rt = rune::Runtime::new(
            state,
            |_, _| rune::el(),
            (100.0, 100.0),
            rune::Env::new(false, 1.0),
        );
        rt.update(|s, tx| {
            assert!(poll(s, tx));
        });
        assert!(!rt.state.backup_busy);
        assert_eq!(rt.state.backup_error.as_deref(), Some("export failed"));
        assert!(rt.state.error.is_none());
        invalidate();
    }
}
