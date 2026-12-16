//! The web's BotFace drawing, composed from its original path data. Never fetches an avatar.
use crate::model::State;
use rune::{El, SurfaceFit, el, text};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    fmt::Write,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
};

mod arrival;
pub(crate) mod behavior;
mod frames;
mod material;
pub(crate) mod portraits;
mod sprites;

pub(crate) fn observe(s: &State, reduced: bool, viewport: [f32; 2]) {
    s.characters.observe(
        reduced,
        !s.fixture || s.boot["_rune_fixture_animation"] == true,
        viewport,
    );
}

/// The art is drawn for the pixels it lands on: `pixels` is the display's scale times the page zoom.
pub(crate) fn sharpness(s: &State, pixels: f32) {
    s.characters.pixels.set(pixels);
}

pub(crate) fn pointer(s: &State, position: Option<[f32; 2]>, pressed: bool) {
    s.characters.pointer(position, pressed);
}

pub(crate) fn hover_control(s: &State, control: &str, inside: bool) {
    s.characters.hover_control(control, inside);
}

pub(crate) fn poll(s: &State, now: f64, tx: &mut rune::Tx) -> bool {
    let sprites_ready = drain_ready_mips(s);
    s.characters.pressed(crate::desktop::primary_pointer_down());
    sprites_ready
        | s.characters.poll(
            now,
            // A phone host draws frames only while its view is on screen; without this the clock
            // stays at 0 and every idle face is frozen mid-pose (one name lands mid-spin, upside down).
            cfg!(any(target_os = "ios", target_os = "android"))
                || (s.fixture && s.boot["_rune_fixture_animation"] == true)
                || crate::desktop::visible(),
            tx,
        )
}

/// How far gear is drawn past the head's 56-unit canvas on every side, in art units. Hats stand
/// a little taller than the canvas (BotFace.css: `overflow: visible`), 6 units at the most.
pub(crate) const ROOM: f32 = 8.0;

fn data() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("../assets/art/bot-art.json")).expect("exported web art")
    })
}
fn color(value: Option<&str>, fallback: &str) -> String {
    value
        .filter(|s| {
            s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .unwrap_or(fallback)
        .to_owned()
}
fn num(value: &Value, key: &str) -> f64 {
    value[key].as_f64().unwrap_or(0.0)
}
fn layers(out: &mut String, value: &Value) {
    for part in value.as_array().into_iter().flatten() {
        if let (Some(path), Some(fill)) = (part["d"].as_str(), part["fill"].as_str()) {
            // Only static source-controlled artwork is passed here.
            out.push_str(&format!("<path d=\"{path}\" fill=\"{fill}\"/>"));
        }
    }
}
pub fn svg(bot: &Value, dark: bool) -> String {
    let data = data();
    let h = &data["head"];
    let candidate = bot["avatar_shape"].as_str().unwrap_or("shape_05");
    let shape = if candidate == "shape_05" || data["gear"].get(candidate).is_some() {
        candidate
    } else {
        "shape_05"
    };
    let angle = bot["avatar_angle"]
        .as_f64()
        .filter(|v| v.is_finite())
        .unwrap_or(-20.0)
        .clamp(-45.0, 45.0);
    let ink = color(
        bot["avatar_body"].as_str(),
        if dark { "#565867" } else { "#17171c" },
    );
    let paper = color(bot["avatar_face"].as_str(), "#fbfaf7");
    let light = crate::theme::parse(&paper).is_none_or(|color| color.luminance() >= 0.27);
    let eye = if light { "#17171c" } else { "#fbfaf7" };
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"4 6 56 56\"><g transform=\"translate(32 40) rotate({angle}) scale({}) translate(-32 -40)\">",
        1.0 - angle.abs() / 400.0
    );
    if matches!(shape, "shape_05" | "shape_10") {
        let stem = &h["stem"];
        let ball = &h["ball"];
        out.push_str(&format!(
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{ink}\"/>",
            num(stem, "x"),
            num(stem, "y"),
            num(stem, "width"),
            num(stem, "height")
        ));
        if shape != "shape_10" {
            out.push_str(&format!(
                "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{ink}\"/>",
                num(ball, "cx"),
                num(ball, "cy"),
                num(ball, "r")
            ));
        }
        out.push_str(&format!(
            "<path d=\"{}\" fill=\"{paper}\"/>",
            h["crescent"].as_str().unwrap_or("")
        ));
    }
    if matches!(shape, "shape_04" | "shape_06" | "shape_10") {
        layers(&mut out, &data["gear"][shape]);
    }
    out.push_str(&format!("<path d=\"{}\" fill=\"{ink}\"/><g transform=\"translate({} {})\"><path d=\"{}\" fill=\"{paper}\"/>",h["pebble"].as_str().unwrap_or(""),-angle*0.12,-angle.abs()*0.05,h["mask"].as_str().unwrap_or("")));
    for eye_shape in h["eyes"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" fill=\"{eye}\"/>",
            num(eye_shape, "cx"),
            num(eye_shape, "cy"),
            num(eye_shape, "rx"),
            num(eye_shape, "ry")
        ));
    }
    out.push_str("</g>");
    if !matches!(shape, "shape_04" | "shape_06" | "shape_10") {
        layers(&mut out, &data["gear"][shape]);
    }
    if shape == "shape_04" {
        layers(
            &mut out,
            &data["gear"][if angle <= 0.0 {
                "shape_04_left"
            } else {
                "shape_04_right"
            }],
        );
    }
    out.push_str("</g></svg>");
    out.replace("var(--bf-ink)", &ink)
}
pub fn avatar(s: &State, bot: &Value, size: f32, dark: bool) -> El {
    avatar_in::<State>(s, bot, size, dark)
}

/// Same avatar for a host whose runtime state is `S` instead of [`State`] (such as the selection
/// bar overlay or its popup window).
pub fn avatar_in<S: 'static>(s: &State, bot: &Value, size: f32, dark: bool) -> El {
    avatar_with::<S>(
        s,
        bot,
        size,
        dark,
        activity(s, bot),
        size >= 52.0,
        "ui",
        PortraitSource::Current,
    )
}

fn activity(s: &State, bot: &Value) -> frames::Activity {
    frames::Activity {
        cat: bot["avatar_shape"] == "shape_13",
        busy: bot["working"]
            .as_bool()
            .unwrap_or(bot["can_change_provider"] == false),
        waiting: bot["pending_actions"].as_u64().unwrap_or(0) > 0,
        reading: bot["id"]
            .as_str()
            .is_some_and(|id| s.selected.as_deref() == Some(id))
            && s.composer.focused
            && !s.composer.text.is_empty(),
        idle: true,
        blink: true,
        sleeping: crate::view::quota::sleeping(s, bot["id"].as_str().unwrap_or_default()),
        ..Default::default()
    }
}

pub(crate) fn message_avatar(s: &State, bot: &Value, index: usize, size: f32, dark: bool) -> El {
    let message = &s.messages[index];
    let recent = index.saturating_add(3) >= s.messages.len();
    let working = message["streaming"] == true;
    let source = message.get("run").filter(|run| run.is_object()).map_or(
        if working {
            PortraitSource::Current
        } else {
            PortraitSource::Fixed
        },
        PortraitSource::Recorded,
    );
    avatar_with::<State>(
        s,
        bot,
        size,
        dark,
        frames::Activity {
            cat: bot["avatar_shape"] == "shape_13",
            busy: working,
            thinking: working,
            blink: recent || working,
            ..Default::default()
        },
        false,
        &format!("message:{}", message["id"]),
        source,
    )
}

pub(crate) fn thinking_avatar(s: &State, bot: &Value, task: &str, size: f32, dark: bool) -> El {
    let cat = bot["avatar_shape"] == "shape_13";
    avatar_with::<State>(
        s,
        bot,
        size,
        dark,
        frames::Activity {
            cat,
            busy: true,
            thinking: true,
            blink: true,
            ..Default::default()
        },
        false,
        &format!("thinking:{task}"),
        PortraitSource::Current,
    )
}

/// One of the startup screen's Bots: idle and blinking, its pose kept apart by `index`.
pub(crate) fn startup_avatar(s: &State, bot: &Value, size: f32, dark: bool, index: usize) -> El {
    let activity = frames::Activity {
        idle: true,
        blink: true,
        ..Default::default()
    };
    avatar_with::<State>(
        s,
        bot,
        size,
        dark,
        activity,
        false,
        &format!("startup:{index}"),
        PortraitSource::Fixed,
    )
}

pub fn picker_avatar(s: &State, bot: &Value, size: f32, dark: bool, glad: bool) -> El {
    avatar_with::<State>(
        s,
        bot,
        size,
        dark,
        frames::Activity {
            cat: bot["avatar_shape"] == "shape_13",
            idle: true,
            blink: true,
            mood: if glad {
                behavior::Mood::Glad
            } else {
                behavior::Mood::None
            },
            ..Default::default()
        },
        true,
        &format!(
            "picker:{}:{size}",
            bot["avatar_shape"].as_str().unwrap_or("shape_05")
        ),
        PortraitSource::Fixed,
    )
}

pub(crate) fn owner_avatar(s: &State, k: &rune_kit::Kit, size: f32) -> El {
    owner(s, k, size, "owner-static")
}

pub(crate) fn owner_bar_avatar(s: &State, k: &rune_kit::Kit, size: f32) -> El {
    owner(s, k, size, &format!("owner:{size}"))
}

fn owner(s: &State, k: &rune_kit::Kit, size: f32, role: &str) -> El {
    face(s, k, s.boot["owner_avatar"].as_str(), size, role)
}

/// Another account's avatar on this computer, as its owner last set it.
pub fn account_avatar(s: &State, k: &rune_kit::Kit, emoji: Option<&str>, size: f32) -> El {
    face(s, k, emoji, size, &format!("account:{size}"))
}

fn face(s: &State, k: &rune_kit::Kit, emoji: Option<&str>, size: f32, role: &str) -> El {
    match emoji.filter(|emoji| !emoji.is_empty()) {
        Some(emoji) => avatar_with::<State>(
            s,
            &serde_json::json!({"id":"owner","avatar_emoji":emoji}),
            size,
            k.dark,
            frames::Activity {
                idle: true,
                blink: true,
                ..Default::default()
            },
            false,
            role,
            PortraitSource::Fixed,
        ),
        // Avatar.css owner: the accent washed into the key face, standing raised.
        None => crate::theme::raise_on(
            k,
            el(),
            crate::theme::accent_wash(k, crate::theme::face_fill(k)),
        )
        .size(size, size)
        .radius(crate::theme::radius::MD)
        .center()
        .child(
            rune::icon(&crate::view::icons::USER, (size * 0.5).round())
                .color(k.c.text_accent)
                .a11y_hidden(),
        ),
    }
}

#[derive(Clone, Copy)]
enum PortraitSource<'a> {
    Current,
    Recorded(&'a Value),
    Fixed,
}

fn model_char(model: Option<&str>, source: &Value) -> Option<&'static str> {
    const FAMILIES: &[(&str, &[&str])] = &[
        ("gpt", &["gpt", "chatgpt", "o1", "o3", "o4"]),
        ("claude", &["claude"]),
        ("gemini", &["gemini"]),
        ("deepseek", &["deepseek"]),
        ("glm", &["glm", "chatglm"]),
        ("kimi", &["kimi", "moonshot"]),
        ("qwen", &["qwen", "qwq"]),
        ("grok", &["grok"]),
        ("minimax", &["minimax", "abab"]),
        ("doubao", &["doubao", "seed"]),
    ];
    if let Some(raw) = model {
        // The qualified model ID may have an aggregator namespace and a variant tag.
        let name = raw.rsplit('/').next().unwrap_or(raw);
        let name = name.split(':').next().unwrap_or(name).to_ascii_lowercase();
        for &(character, names) in FAMILIES {
            if names.iter().any(|&prefix| {
                name.strip_prefix(prefix).is_some_and(|tail| {
                    tail.bytes()
                        .next()
                        .is_none_or(|next| next.is_ascii_digit() || b"-_.@".contains(&next))
                })
            }) {
                return Some(character);
            }
        }
    }
    // API providers can use a CLI adapter from another family; only use the adapter
    // identity when there is no vendor. Aggregators have no fixed character.
    match source["vendor"]
        .as_str()
        .or_else(|| source["provider"].as_str())?
    {
        "codex" | "openai" => Some("gpt"),
        "claude" | "anthropic" => Some("claude"),
        // Antigravity's own default is Gemini; its Claude/GPT models are caught by name above.
        "gemini" | "google" | "vertex" | "antigravity" => Some("gemini"),
        "deepseek" => Some("deepseek"),
        "zhipu" => Some("glm"),
        "moonshot" => Some("kimi"),
        "xai" => Some("grok"),
        "minimax" => Some("minimax"),
        _ => None,
    }
}

fn portrait_choice<'a>(s: &State, bot: &'a Value, source: PortraitSource<'_>) -> Option<&'a str> {
    let (saved, follow) = portraits::selection(bot["avatar_material"].as_str()?)?;
    if !follow {
        return Some(saved);
    }
    let chosen = match source {
        PortraitSource::Fixed => None,
        PortraitSource::Recorded(run) => model_char(run["model"].as_str(), run),
        PortraitSource::Current => crate::view::panels::portrait_model(s, bot)
            .and_then(|(model, source)| model_char(model["model"].as_str(), source)),
    };
    Some(chosen.unwrap_or(saved))
}

#[allow(clippy::too_many_arguments)]
fn avatar_with<S: 'static>(
    s: &State,
    bot: &Value,
    size: f32,
    dark: bool,
    activity: frames::Activity,
    follow: bool,
    role: &str,
    source: PortraitSource<'_>,
) -> El {
    if let Some(members) = bot["members"].as_array() {
        let faces: Vec<_> = s
            .bots
            .iter()
            .filter(|member| !member["members"].is_array() && members.contains(&member["id"]))
            .take(4)
            .collect();
        let (part, positions): (f32, &[[f32; 2]]) = match faces.len() {
            1 => (1.0, &[[0.0, 0.0]]),
            2 => (0.68, &[[0.0, 0.0], [1.0, 1.0]]),
            3 => (0.58, &[[0.5, 0.0], [0.0, 1.0], [1.0, 1.0]]),
            4 => (0.52, &[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]),
            _ => (0.0, &[]),
        };
        if !positions.is_empty() {
            let part = size * part;
            let gap = size - part;
            return el()
                .size(size, size)
                .children(faces.into_iter().zip(positions).map(|(member, &[x, y])| {
                    avatar_with::<S>(
                        s,
                        member,
                        part,
                        dark,
                        frames::Activity {
                            cat: member["avatar_shape"] == "shape_13",
                            busy: false,
                            waiting: false,
                            thinking: false,
                            reading: false,
                            ..activity
                        },
                        false,
                        role,
                        source,
                    )
                    .absolute(x * gap, y * gap)
                }));
        }
    }
    let emoji = bot["avatar_emoji"].as_str().unwrap_or("🤖");
    if !emoji.is_empty() && emoji != "🤖" {
        return el()
            .size(size, size)
            .center()
            .child(text(emoji).font(crate::theme::ui(size * 0.79, 400.0)));
    }
    if let Some(picture) =
        portrait_choice(s, bot, source).and_then(|character| portraits::portrait(character, size))
    {
        return picture;
    }
    if let Some((id, png)) = meme_of(bot) {
        return meme::<S>(s, bot, id, png, size, dark, activity, follow, role);
    }
    robot::<S>(s, bot, size, dark, activity, follow, role)
}

pub(crate) const ARTWORK_LIMIT: usize = 192;

/// Bounds the shared picture cache, preferring to drop stale `@scale` entries from earlier
/// zoom/DPI levels before falling back to half-eviction.
pub(crate) fn make_room(images: &mut std::collections::HashMap<String, rune::Image>, key: &str) {
    if images.len() >= ARTWORK_LIMIT && !images.contains_key(key) {
        if let Some((_, scale_suffix)) = key
            .rsplit_once('@')
            .filter(|(_, suffix)| suffix.parse::<f32>().is_ok())
        {
            let active_tag = format!("@{scale_suffix}");
            images.retain(|k, _| k.ends_with(&active_tag) || !k.contains('@'));
        }
        if images.len() >= ARTWORK_LIMIT {
            let drop_count = images.len() / 2;
            let victims: Vec<String> = images.keys().take(drop_count).cloned().collect();
            for victim in victims {
                images.remove(&victim);
            }
        }
    }
}

pub fn plate(s: &State, key: String, size: f32, svg: impl FnOnce() -> String) -> El {
    let plate = el().size(size, size);
    let Some(cache) = &s.images else {
        return plate;
    };
    // Two pixels a point at least, as before; a 3x phone or a larger interface size gets more,
    // in half steps so a drag on the size slider redraws the plates twice at most.
    let scale = ((s.characters.pixels.get() * 2.0).ceil() / 2.0).max(2.0);
    let key = format!("{key}@{scale}");
    let mut images = s.artwork.borrow_mut();
    // Shared original parts (head, mask, eyes) stay shared across the picker and contacts.
    make_room(&mut images, &key);
    let image = images
        .entry(key)
        .or_insert_with(|| cache.svg(Arc::<[u8]>::from(svg().into_bytes()), size, scale));
    plate.pixels(image.pixels())
}

pub(crate) const MEMES: &[(&str, &str, &[u8])] = &[
    (
        "meme-man",
        "表情包人",
        include_bytes!("../assets/art/memes/meme-man.png"),
    ),
    (
        "milk-frog",
        "奶蛙",
        include_bytes!("../assets/art/memes/milk-frog.png"),
    ),
];

pub(crate) fn meme_of(bot: &Value) -> Option<(&'static str, &'static [u8])> {
    let id = bot["avatar_material"].as_str()?;
    MEMES
        .iter()
        .find(|(meme, ..)| *meme == id)
        .map(|&(meme, _, png)| (meme, png))
}

fn decode(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    Some((image.width(), image.height(), image.into_raw()))
}

/// A meme moves like the robot: the same hop, squash and turn, on its one picture.
#[allow(clippy::too_many_arguments)]
fn meme<S: 'static>(
    s: &State,
    bot: &Value,
    id: &str,
    png: &[u8],
    size: f32,
    dark: bool,
    activity: frames::Activity,
    follow: bool,
    role: &str,
) -> El {
    // No ears to fold: a meme saved over the cat's shape still moves like a robot.
    let activity = frames::Activity {
        cat: false,
        ..activity
    };
    let seed = bot["name"].as_str().or(bot["id"].as_str()).unwrap_or(id);
    let identity = format!(
        "{}:{id}:{size}:{role}",
        bot["id"].as_str().unwrap_or("preview")
    );
    let track = s.characters.track(&identity, seed, size, activity, follow);
    let mut picture = el().size(size, size);
    if let Some(cache) = &s.images {
        let key = format!("bot-meme:{id}");
        let mut images = s.artwork.borrow_mut();
        make_room(&mut images, &key);
        let image = images.entry(key).or_insert_with(|| cache.load(png));
        picture = picture.pixels(image.pixels());
    }
    let bob = el()
        .size(size, size)
        .absolute(0.0, 0.0)
        .origin(0.5, 34.0 / 56.0)
        .key("character-head")
        .live_rotation(&track.turn)
        .child(
            picture
                .key("character-meme")
                .absolute(0.0, 0.0)
                .live_rect(&track.body)
                .live_offset(&track.body_offset),
        );
    stage::<S>(s, &track, size, dark, activity, 0.0, bob)
}

type SpriteWake = Arc<dyn Fn() + Send + Sync>;
type SpriteJob = Box<dyn FnOnce() + Send + 'static>;

struct SpriteEntry {
    pixels: rune::Pixels,
}

struct ReadySpriteMips {
    key: String,
    pixels: rune::Pixels,
    width: u32,
    height: u32,
    rgba: Arc<[u8]>,
    generation: u64,
}

#[derive(Default)]
struct SpriteCacheState {
    entries: HashMap<String, SpriteEntry>,
    order: VecDeque<String>,
    pending: HashMap<String, u64>,
    next_job_id: u64,
    ready_mips: Vec<ReadySpriteMips>,
    generation: u64,
    wake: Option<SpriteWake>,
}

fn sprite_cache() -> &'static Mutex<SpriteCacheState> {
    static CACHE: OnceLock<Mutex<SpriteCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(SpriteCacheState::default()))
}

struct SpritePool {
    tx: mpsc::Sender<SpriteJob>,
    rx: Arc<Mutex<mpsc::Receiver<SpriteJob>>>,
    spawned: AtomicUsize,
    idle: Arc<AtomicUsize>,
    pending: Arc<AtomicUsize>,
}

impl SpritePool {
    fn global() -> &'static Self {
        static POOL: OnceLock<SpritePool> = OnceLock::new();
        POOL.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            Self {
                tx,
                rx: Arc::new(Mutex::new(rx)),
                spawned: AtomicUsize::new(0),
                idle: Arc::new(AtomicUsize::new(0)),
                pending: Arc::new(AtomicUsize::new(0)),
            }
        })
    }

    fn spawn(&self, job: impl FnOnce() + Send + 'static) {
        const WORKERS: usize = 2;
        let queued = self.pending.fetch_add(1, Ordering::AcqRel) + 1;
        if self.tx.send(Box::new(job)).is_err() {
            self.pending.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        if self.idle.load(Ordering::Acquire) < queued {
            let mut current = self.spawned.load(Ordering::Acquire);
            while current < WORKERS {
                match self.spawned.compare_exchange_weak(
                    current,
                    current + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        let rx = Arc::clone(&self.rx);
                        let idle = Arc::clone(&self.idle);
                        let pending = Arc::clone(&self.pending);
                        let _ = std::thread::Builder::new()
                            .name(format!("rune-art-{}", current + 1))
                            .spawn(move || {
                                loop {
                                    idle.fetch_add(1, Ordering::AcqRel);
                                    let next = {
                                        let guard =
                                            rx.lock().unwrap_or_else(|poison| poison.into_inner());
                                        guard.recv()
                                    };
                                    idle.fetch_sub(1, Ordering::AcqRel);
                                    let Ok(job) = next else {
                                        break;
                                    };
                                    pending.fetch_sub(1, Ordering::AcqRel);
                                    job();
                                }
                            });
                        break;
                    }
                    Err(actual) => current = actual,
                }
            }
        }
    }
}

pub(crate) fn set_wake(wake: Option<SpriteWake>) {
    sprite_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .wake = wake;
}

#[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
pub(crate) fn clear_sprite_cache() {
    let mut cache = sprite_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    cache.generation = cache.generation.wrapping_add(1);
    cache.entries.clear();
    cache.order.clear();
    cache.pending.clear();
    cache.ready_mips.clear();
}

fn drain_ready_mips(s: &State) -> bool {
    let Some(image_cache) = &s.images else {
        return false;
    };
    let ready = {
        let mut cache = sprite_cache()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if cache.ready_mips.is_empty() {
            return false;
        }
        let generation = cache.generation;
        let items = std::mem::take(&mut cache.ready_mips);
        items
            .into_iter()
            .filter(|item| {
                item.generation == generation
                    && cache.entries.get(&item.key).is_some_and(|entry| {
                        entry.pixels.signature().0 == item.pixels.signature().0
                    })
            })
            .collect::<Vec<_>>()
    };
    let drained = !ready.is_empty();
    for item in ready {
        image_cache.rgba_into(&item.pixels, item.width, item.height, item.rgba);
    }
    drained
}

fn make_sprite_room(cache: &mut SpriteCacheState, key: &str) {
    if cache.entries.len() >= ARTWORK_LIMIT && !cache.entries.contains_key(key) {
        let drop_count = (cache.entries.len() / 2).max(1);
        let mut dropped = 0;
        while dropped < drop_count {
            let Some(victim) = cache.order.pop_front() else {
                break;
            };
            if cache.entries.remove(&victim).is_some() {
                cache.pending.remove(&victim);
                dropped += 1;
            }
        }
    }
}

/// A plate drawn from a material's tinted pictures instead of an SVG.
/// Keyed only by `(material, layers)` because `material.picture` outputs fixed-resolution RGBA
/// independent of display size and unused tint axes. Decodes off the UI thread with a placeholder
/// `Pixels` handle that fills and wakes the UI once ready.
fn picture(
    s: &State,
    size: f32,
    material: material::Material,
    layers: &[(String, Option<String>)],
) -> El {
    let plate = el().size(size, size);
    if s.images.is_none() {
        return plate;
    }
    let mut key = format!("bot-pic:{material:?}");
    for (name, tint) in layers {
        let _ = write!(key, ":{name}={}", tint.as_deref().unwrap_or(""));
    }
    let (pixels, job_id) = {
        let mut cache = sprite_cache()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(entry) = cache.entries.get(&key) {
            return plate.pixels(&entry.pixels);
        }
        make_sprite_room(&mut cache, &key);
        let pixels = rune::Pixels::new();
        cache.entries.insert(
            key.clone(),
            SpriteEntry {
                pixels: pixels.clone(),
            },
        );
        cache.order.push_back(key.clone());
        let job_id = if cache.pending.contains_key(&key) {
            None
        } else {
            cache.next_job_id = cache.next_job_id.wrapping_add(1);
            let id = cache.next_job_id;
            cache.pending.insert(key.clone(), id);
            Some(id)
        };
        (pixels, job_id)
    };
    if let Some(job_id) = job_id {
        let layers = layers.to_vec();
        SpritePool::global().spawn(move || {
            let decoded = material.picture(&layers);
            let wake = {
                let mut cache = sprite_cache()
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if cache.pending.get(&key) == Some(&job_id) {
                    cache.pending.remove(&key);
                }
                if let Some((width, height, rgba)) = decoded {
                    let rgba: Arc<[u8]> = Arc::from(rgba);
                    if let Some(entry) = cache.entries.get(&key) {
                        let current = entry.pixels.clone();
                        let generation = cache.generation;
                        current.set_shared(width, height, Arc::clone(&rgba));
                        cache.ready_mips.push(ReadySpriteMips {
                            key,
                            pixels: current,
                            width,
                            height,
                            rgba,
                            generation,
                        });
                        cache.wake.clone()
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(wake) = wake {
                wake();
            }
        });
    }
    plate.pixels(&pixels)
}

fn robot<S: 'static>(
    s: &State,
    bot: &Value,
    size: f32,
    dark: bool,
    activity: frames::Activity,
    follow: bool,
    role: &str,
) -> El {
    let data = data();
    let h = &data["head"];
    let shape = bot["avatar_shape"]
        .as_str()
        .filter(|shape| *shape == "shape_05" || data["gear"].get(*shape).is_some())
        .unwrap_or("shape_05");
    let angle = bot["avatar_angle"]
        .as_f64()
        .filter(|v| v.is_finite())
        .unwrap_or(-20.0)
        .clamp(-45.0, 45.0) as f32;
    let ink = color(
        bot["avatar_body"].as_str(),
        if dark { "#565867" } else { "#17171c" },
    );
    let paper = color(bot["avatar_face"].as_str(), "#fbfaf7");
    let material = material::Material::of(bot);
    // Glass and felt have colours of their own until the Bot picks some.
    let (body, face) = material.map_or((ink.clone(), paper.clone()), |m| {
        let (body, face) = m.colors();
        (
            color(bot["avatar_body"].as_str(), body),
            color(bot["avatar_face"].as_str(), face),
        )
    });
    let eye = if crate::theme::parse(&face).is_some_and(|c| c.luminance() < 0.27) {
        "#fbfaf7"
    } else {
        "#17171c"
    };
    let seed = bot["name"].as_str().or(bot["id"].as_str()).unwrap_or(shape);
    let message_seed = role
        .starts_with("message:")
        .then(|| format!("{seed}:{role}"));
    let seed = message_seed.as_deref().unwrap_or(seed);
    let identity = format!(
        "{}:{shape}:{size}:{role}",
        bot["id"].as_str().unwrap_or("preview")
    );
    let track = s.characters.track(&identity, seed, size, activity, follow);
    let unit = size / 56.0;
    // One layer on its own plate. `room` is how far the plate reaches past the canvas: gear gets
    // ROOM so no hat is cut at the canvas edge, the head and face need none.
    let part = |name: &str, content: String, room: f32| {
        let key = format!("bot-part:{name}:{ink}:{paper}:{size}");
        let side = 56.0 + 2.0 * room;
        let (frame, offset) = if room > 0.0 {
            (&track.gear, &track.gear_offset)
        } else {
            (&track.body, &track.body_offset)
        };
        let layers = material.and_then(|m| Some((m, m.layers(name, &body, &face, eye)?)));
        match layers {
            Some((m, layers)) => picture(s, size * side / 56.0, m, &layers),
            None => plate(s, key, size * side / 56.0, || {
                format!(
                    "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {side} {side}\">{content}</svg>",
                    4.0 - room,
                    6.0 - room
                )
                .replace("var(--bf-ink)", &ink)
            }),
        }
        .key(format!("character-{name}"))
        .absolute(0.0, 0.0)
        .live_rect(frame)
        .live_offset(offset)
    };
    let gear = |name: &str, side: Option<usize>| {
        let mut out = String::new();
        if let Some(side) = side {
            for layer in data["gear"][name].as_array().into_iter().flatten() {
                if let (Some(path), Some(fill)) = (layer["d"].as_str(), layer["fill"].as_str()) {
                    // The source's cat ears are exactly two closed subpaths.
                    let path = if side == 0 {
                        path.split_once("ZM").map(|p| format!("{}Z", p.0))
                    } else {
                        path.split_once("ZM").map(|p| format!("M{}", p.1))
                    }
                    .unwrap_or_default();
                    let _ = write!(out, "<path d=\"{path}\" fill=\"{fill}\"/>");
                }
            }
        } else {
            layers(&mut out, &data["gear"][name]);
        }
        // The cat's ears stretch on their own canvas-sized rect and fit inside it.
        let room = if side.is_some() { 0.0 } else { ROOM };
        part(&format!("{name}-{side:?}"), out, room)
    };
    let mut bob = el()
        .size(size, size)
        .absolute(0.0, 0.0)
        .origin(0.5, 34.0 / 56.0)
        .key("character-head")
        .live_rotation(&track.turn);
    let mut sway = el()
        .size(size, size)
        .absolute(0.0, 0.0)
        .origin(0.5, 17.5 / 56.0)
        .live_rotation(&track.sway);
    if matches!(shape, "shape_05" | "shape_10") {
        let stem = &h["stem"];
        let ball = &h["ball"];
        let mut out = format!(
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{ink}\"/>",
            num(stem, "x"),
            num(stem, "y"),
            num(stem, "width"),
            num(stem, "height")
        );
        if shape != "shape_10" {
            let _ = write!(
                out,
                "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{ink}\"/>",
                num(ball, "cx"),
                num(ball, "cy"),
                num(ball, "r")
            );
        }
        let _ = write!(
            out,
            "<path d=\"{}\" fill=\"{paper}\"/>",
            h["crescent"].as_str().unwrap_or("")
        );
        sway = sway.child(part(&format!("antenna-{shape}"), out, 0.0));
    }
    if matches!(shape, "shape_06" | "shape_10") {
        sway = sway.child(gear(shape, None));
    }
    bob = bob.child(sway);
    if shape == "shape_04" {
        bob = bob.child(gear(shape, None));
    }
    bob = bob.child(part(
        "head",
        format!(
            "<path d=\"{}\" fill=\"{ink}\"/>",
            h["pebble"].as_str().unwrap_or("")
        ),
        0.0,
    ));
    let mut eyes = el()
        .size(size, size)
        .absolute(0.0, 0.0)
        .live_offset(track.gaze.smooth(rune::Spring::from_motion(0.18, 0.0)))
        .live_opacity(&track.eyes_opacity);
    for index in 0..2 {
        let drawn = match material.and_then(|m| Some((m, m.layers("eye", &body, &face, eye)?))) {
            Some((m, layers)) => picture(s, 8.0 * unit, m, &layers),
            None => plate(
                s,
                format!("bot-eye:{eye}:{}", 8.0 * unit),
                8.0 * unit,
                || {
                    format!(
                        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4.92 8\"><ellipse cx=\"2.46\" cy=\"4\" rx=\"2.46\" ry=\"4\" fill=\"{eye}\"/></svg>"
                    )
                },
            ),
        };
        eyes = eyes.child(
            drawn
                .key(format!("character-eye-{index}"))
                .absolute(0.0, 0.0)
                .live_rect(&track.eyes[index])
                .live_offset(&track.eye_offsets[index]),
        );
    }
    let glad=plate(s,format!("bot-glad:{eye}:{size}"),size,||format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"4 6 56 56\"><g fill=\"none\" stroke=\"{eye}\" stroke-width=\"2.2\" stroke-linecap=\"round\"><path d=\"M21.6 41.8c1.2-4.4 5.5-4.4 6.7 0\"/><path d=\"M35.7 41.8c1.2-4.4 5.5-4.4 6.7 0\"/></g></svg>"))
        .key("character-smile").absolute(0.0,0.0).live_rect(&track.glad).live_offset(&track.glad_offset).live_opacity(&track.glad_opacity);
    bob = bob.child(
        el().size(size, size)
            .absolute(-angle * 0.12 * unit, -angle.abs() * 0.05 * unit)
            .live_offset(track.face.smooth(rune::Spring::from_motion(0.18, 0.0)))
            .child(part(
                "mask",
                format!(
                    "<path d=\"{}\" fill=\"{paper}\"/>",
                    h["mask"].as_str().unwrap_or("")
                ),
                0.0,
            ))
            .child(eyes)
            .child(glad),
    );
    match shape {
        "shape_14" => {
            bob = bob.child(
                el().size(size, size)
                    .absolute(0.0, 0.0)
                    .live_offset(&track.float)
                    .child(gear(shape, None)),
            )
        }
        "shape_13" => {
            for side in 0..2 {
                bob = bob.child(
                    el().key(format!("character-ear-{side}"))
                        .size(size, size)
                        .absolute(0.0, 0.0)
                        .origin(
                            if side == 0 { 16.0 / 56.0 } else { 40.0 / 56.0 },
                            22.0 / 56.0,
                        )
                        .live_rotation(&track.ear_turn[side])
                        .child(
                            gear(shape, Some(side))
                                .live_rect(&track.ears[side])
                                .live_offset(&track.ear_offsets[side]),
                        ),
                );
            }
        }
        "shape_04" => {
            if angle <= 0.0 {
                bob = bob.child(gear("shape_04_left", None));
            }
            if angle >= 0.0 {
                bob = bob.child(gear("shape_04_right", None));
            }
        }
        "shape_05" | "shape_06" | "shape_10" => {}
        _ => bob = bob.child(gear(shape, None)),
    }
    stage::<S>(s, &track, size, dark, activity, angle, bob)
}

/// Where a moving face stands: tilted by its angle, watched for screen time, z's when asleep.
fn stage<S: 'static>(
    s: &State,
    track: &Rc<behavior::Track>,
    size: f32,
    dark: bool,
    activity: frames::Activity,
    angle: f32,
    bob: El,
) -> El {
    let unit = size / 56.0;
    let mounted = track.clone();
    let mut drawing = el()
        .key(&track.key)
        .size(size, size)
        .absolute(0.0, 0.0)
        .drawn_rect_into(&track.bounds)
        .on_layout_tx(move |_: &mut S, _, tx| {
            let _ = &mounted;
            tx.wake_after(std::time::Duration::ZERO);
            tx.live_only();
        })
        .child(
            el().key(format!("character-motion-{}", s.characters.still()))
                .size(0.0, 0.0)
                .absolute(0.0, 0.0)
                .on_layout_tx(|_: &mut S, _, tx| {
                    tx.wake_after(std::time::Duration::ZERO);
                    tx.live_only();
                }),
        )
        .child(
            el().size(size, size)
                .absolute(0.0, 0.0)
                .origin(0.5, 34.0 / 56.0)
                .rotate(angle.to_radians())
                .scale(1.0 - angle.abs() / 400.0)
                .child(bob),
        );
    if activity.cat || activity.sleeping {
        for (index, (offset, opacity)) in track.zzz.iter().enumerate() {
            drawing = drawing.child(
                text("z")
                    .key(format!("character-sleep-z-{index}"))
                    .font(crate::theme::ui(9.0 * unit, 700.0))
                    .color(crate::theme::with_system(s, dark).c.text_accent)
                    .absolute(42.0 * unit, 9.0 * unit)
                    .live_offset(offset)
                    .live_opacity(opacity),
            );
        }
    }
    el().size(size, size).child(drawing.a11y_hidden())
}

pub(crate) fn cat_arrival(s: &State, width: f32, height: f32) -> Option<El> {
    let arrival = s.characters.arrival()?;
    arrival.canvas.set([width, height]);
    let still = s.characters.still();
    let mut painter = arrival.painter.borrow_mut();
    if painter.is_none() {
        let mut image =
            arrival::Painter::new(&arrival.bot, crate::theme::with_system(s, s.dark).dark);
        image.sample(0.0, still);
        arrival
            .offset
            .snap([if still { 0.0 } else { -width * 0.6 }, 0.0]);
        *painter = Some(image);
    }
    let pixels = painter.as_ref().unwrap().pixels.clone();
    if still {
        painter.as_mut().unwrap().sample(0.0, true);
    }
    drop(painter);
    Some(
        el().key("cat-arrival")
            .size(120.0, 120.0)
            .absolute(width / 2.0 - 60.0, height * 0.82 - 120.0)
            .live_offset(&arrival.offset)
            .a11y_hidden()
            .child(
                el().size(arrival::SIDE, arrival::SIDE)
                    .key(format!("cat-motion-{still}"))
                    .absolute(-arrival::PAD, -arrival::PAD)
                    .on_layout_tx(|_: &mut State, _, tx| {
                        tx.wake_after(std::time::Duration::ZERO);
                        tx.live_only();
                    })
                    .pixels(&pixels),
            ),
    )
}

pub(crate) fn sidebar_avatar(s: &State, bot: &Value, size: f32, dark: bool) -> El {
    avatar_with::<State>(
        s,
        bot,
        size,
        dark,
        activity(s, bot),
        size >= 52.0,
        &format!("sidebar:{}:{size}", bot["id"].as_str().unwrap_or("")),
        PortraitSource::Current,
    )
}

/// The desktop Telegram portrait is rendered from the same art and emoji as the workbench.
/// Called off the UI thread on an isolated scene with an opaque background.
pub(crate) fn telegram_photo(bot: &Value) -> Result<Vec<u8>, String> {
    use rune::{
        Color, Cx, Env, Image, Runtime,
        compose::Frame,
        render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer},
    };

    const SIZE: u32 = 640;
    struct Portrait {
        background: Color,
        robot: Option<Image>,
        emoji: String,
    }
    fn draw(portrait: &Portrait, _: &mut Cx<Portrait>) -> El {
        let size = SIZE as f32;
        let ink = if let Some(robot) = &portrait.robot {
            el().size(size, size)
                .pixels_fit(robot.pixels(), SurfaceFit::Fit)
        } else {
            text(&portrait.emoji).font(crate::theme::ui(size * 0.6, 400.0))
        };
        el().w_full()
            .h_full()
            .fill(portrait.background)
            .center()
            .child(ink)
    }

    let emoji = bot["avatar_emoji"].as_str().unwrap_or("");
    let robot = if let Some((_, png)) = meme_of(bot).filter(|_| emoji.is_empty() || emoji == "🤖")
    {
        let (width, height, rgba) = decode(png).ok_or("meme picture")?;
        let cache = rune::ImageCache::new(Arc::new(|| {}));
        Some(cache.rgba(width, height, Arc::<[u8]>::from(rgba)))
    } else if emoji.is_empty() || emoji == "🤖" {
        let roomy = svg(bot, false).replacen("4 6 56 56", "-4 -2 72 72", 1);
        let cache = rune::ImageCache::new(Arc::new(|| {}));
        let drawing = cache.svg(Arc::<[u8]>::from(roomy.into_bytes()), SIZE as f32, 1.0);
        drawing.wait().map_err(|error| error.to_string())?;
        Some(drawing)
    } else {
        None
    };
    let pale = robot.is_some()
        && bot["avatar_body"]
            .as_str()
            .and_then(rune::color::hex)
            .is_some_and(|color| color.luminance() >= 0.27);
    let background =
        rune::color::hex(if pale { "#17171c" } else { "#fbfaf7" }).unwrap_or(Color::WHITE);
    let mut runtime = Runtime::new(
        Portrait {
            background,
            robot,
            emoji: emoji.to_owned(),
        },
        draw,
        (SIZE as f32, SIZE as f32),
        Env::new(false, 1.0),
    );
    runtime.frame(0.0);
    let gpu = Gpu::try_new(Gpu::instance(), None)?;
    let target = Offscreen::new(&gpu.device, SIZE, SIZE);
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    renderer.upload_images(&gpu.device, &gpu.queue, &mut runtime.images);
    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    Frame {
        device: &gpu.device,
        queue: &gpu.queue,
        encoder: &mut encoder,
        target: &target.view,
        format: OFFSCREEN_FORMAT,
        size: (SIZE, SIZE),
        dt: 0.0,
        update_ms: 0.0,
        rt: &mut runtime,
        ui: &mut renderer,
    }
    .draw_ui();
    target.copy(&mut encoder);
    renderer.submit(&gpu.queue, encoder);
    let rgba = target.read(&gpu.device);
    let rgb = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect::<Vec<_>>();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode(&rgb, SIZE, SIZE, image::ExtendedColorType::Rgb8)
        .map_err(|error| error.to_string())?;
    Ok(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn artwork_cache_make_room_bounds_entries_at_192() {
        let cache = rune::ImageCache::new(Arc::new(|| {}));
        let rgba = Arc::<[u8]>::from([0, 0, 0, 255]);
        let mut images = std::collections::HashMap::new();
        for i in 0..ARTWORK_LIMIT {
            let key = format!("k/{i}");
            make_room(&mut images, &key);
            images.insert(key, cache.rgba(1, 1, rgba.clone()));
        }
        assert_eq!(images.len(), ARTWORK_LIMIT);
        // Existing key does not trigger eviction.
        make_room(&mut images, "k/0");
        assert_eq!(images.len(), ARTWORK_LIMIT);
        // Inserting past ARTWORK_LIMIT evicts half instead of wiping everything.
        make_room(&mut images, "k/new");
        assert_eq!(images.len(), ARTWORK_LIMIT - ARTWORK_LIMIT / 2);
        images.insert("k/new".into(), cache.rgba(1, 1, rgba));
        assert!(images.len() <= ARTWORK_LIMIT);
    }

    #[test]
    fn ai_portraits_use_the_actual_model_family_before_its_gateway() {
        for (model, character) in [
            ("openai/gpt-5.5", "gpt"),
            ("anthropic/claude-sonnet-4.6", "claude"),
            ("google/gemini-3-pro", "gemini"),
            ("deepseek-ai/DeepSeek-V4-Pro:free", "deepseek"),
            ("z-ai/glm-5.3", "glm"),
            ("moonshotai/kimi-k3.1-pro", "kimi"),
            ("Qwen/Qwen3.8-Max", "qwen"),
            ("x-ai/grok-4.3", "grok"),
            ("minimax/minimax-m3.1", "minimax"),
            ("doubao-seed-2.0", "doubao"),
        ] {
            let gateway = json!({"vendor":"dashscope","provider":"claude"});
            assert_eq!(model_char(Some(model), &gateway), Some(character));
        }
        assert_eq!(model_char(None, &json!({"provider":"codex"})), Some("gpt"));
        assert_eq!(
            model_char(None, &json!({"provider":"claude","vendor":"deepseek"})),
            Some("deepseek")
        );
        assert_eq!(
            model_char(None, &json!({"provider":"gemini","vendor":"vertex"})),
            Some("gemini")
        );
        assert_eq!(
            model_char(
                Some("private/deepseeker"),
                &json!({"vendor":"openrouter","provider":"claude"})
            ),
            None
        );
    }

    #[test]
    fn ai_portraits_follow_the_selected_tab_and_keep_the_recorded_reply_character() {
        let mut state = State {
            selected: Some("one".into()),
            thread: Some("tab".into()),
            threads: vec![json!({"id":"tab","model":{"model":"kimi-k3.1-pro"}})],
            ..Default::default()
        };
        let bot = json!({
            "id":"one","provider":"codex","model":"gpt-5.5",
            "avatar_material":"portrait-auto-claude"
        });
        let other = json!({
            "id":"two","provider":"claude","model":"claude-opus-5.5",
            "avatar_material":"portrait-auto-gpt"
        });
        assert_eq!(
            portrait_choice(&state, &bot, PortraitSource::Current),
            Some("kimi")
        );
        assert_eq!(
            portrait_choice(&state, &other, PortraitSource::Current),
            Some("claude")
        );
        assert_eq!(
            portrait_choice(&state, &bot, PortraitSource::Fixed),
            Some("claude")
        );
        let saved = json!({"provider":"claude","vendor":"deepseek","model":"deepseek-v4"});
        assert_eq!(
            portrait_choice(&state, &bot, PortraitSource::Recorded(&saved)),
            Some("deepseek")
        );
        let unknown = json!({"provider":"claude","vendor":"openrouter","model":"unlisted"});
        assert_eq!(
            portrait_choice(&state, &bot, PortraitSource::Recorded(&unknown)),
            Some("claude")
        );
        state.company_conversation_model = json!({
            "bot": "one","thread": "tab","available":true,
            "provider":"claude","vendor":"openrouter","model":"google/gemini-3-pro"
        });
        assert_eq!(
            portrait_choice(&state, &bot, PortraitSource::Current),
            Some("gemini")
        );
        state.company_conversation_model["available"] = json!(false);
        assert_eq!(
            portrait_choice(&state, &bot, PortraitSource::Current),
            Some("claude")
        );
        let default_antigravity = json!({
            "id":"three","provider":"antigravity",
            "avatar_material":"portrait-auto-deepseek"
        });
        assert_eq!(
            portrait_choice(&state, &default_antigravity, PortraitSource::Current),
            Some("gemini")
        );
    }

    fn alignment_runtime(
        width: f32,
        scale: f32,
        reduced: bool,
        name: &str,
        shape: &str,
    ) -> rune::Runtime<State> {
        let s = State {
            fixture: false,
            ready: true,
            bots_loaded: true,
            backend_session: Some(4),
            boot: json!({"owner_avatar":"🤖"}),
            bots: vec![json!({"id":"bot","name":name,"avatar_emoji":"🤖","avatar_shape":shape,"avatar_angle":-20,"avatar_body":"#ff0000","main":true})],
            selected: Some("bot".into()),
            messages: (0..12).map(|id| json!({"id":id,"role":"assistant","text":"Avatar alignment\nOriginal artwork\nVisible eyes\nScroll and cached rows"})).collect(),
            images: Some(rune::ImageCache::new(Arc::new(|| {}))),
            glass_mode: "flow".into(),
            theme_mode: "light".into(),
            ..State::default()
        };
        let mut rt = rune::Runtime::new(
            s,
            crate::view::view,
            (width, 860.0),
            rune::Env::new(false, scale),
        );
        rt.set_system_reduced_motion(reduced);
        rt.set_srgb_blend(true);
        rt.track_marks = true;
        rt.poll = Some(|s, now, tx| s.characters.poll(now, true, tx));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        for image in rt.state.artwork.borrow().values() {
            image.wait().unwrap();
        }
        rt.frame(0.0);
        rt
    }

    #[test]
    fn every_original_full_canvas_part_overlaps_the_head_at_all_native_sizes() {
        fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
            observe(s, cx.is_reduced_motion(), [180.0, 160.0]);
            let size = s.boot["size"].as_f64().unwrap() as f32;
            el().size(180.0, 160.0)
                .child(avatar(s, &s.bots[0], size, false).absolute(20.0, 20.0))
        }
        let shapes = std::iter::once("shape_05").chain(
            data()["gear"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .filter(|shape| shape.len() == 8),
        );
        for shape in shapes {
            for size in [32.0, 56.0, 70.0] {
                let s = State {
                    fixture: true,
                    boot: json!({"size":size}),
                    bots: vec![json!({"id":"bot","avatar_shape":shape,"avatar_angle":0})],
                    images: Some(rune::ImageCache::new(Arc::new(|| {}))),
                    ..State::default()
                };
                let mut rt =
                    rune::Runtime::new(s, view, (180.0, 160.0), rune::Env::new(false, 1.0));
                rt.set_system_reduced_motion(true);
                for _ in 0..4 {
                    rt.frame(0.0);
                }
                for image in rt.state.artwork.borrow().values() {
                    image.wait().unwrap();
                }
                rt.frame(0.0);
                let elements = rt.elements();
                let head = elements
                    .iter()
                    .find(|e| e.key.as_deref() == Some("character-head"))
                    .unwrap();
                let mut parts = 0;
                for part in elements.iter().filter(|e| {
                    e.key.as_deref().is_some_and(|key| {
                        matches!(key, "character-head" | "character-mask" | "character-smile")
                            || key.starts_with("character-antenna-")
                            || key.starts_with("character-shape_")
                    })
                }) {
                    // Gear's plate is the head's grown by ROOM on every side; the rest match it.
                    let key = part.key.as_deref().unwrap();
                    let room = if key.starts_with("character-shape_") && key.ends_with("-None") {
                        ROOM * size / 56.0
                    } else {
                        0.0
                    };
                    let [x, y, w, h] = head.rect;
                    let cell = [x - room, y - room, w + 2.0 * room, h + 2.0 * room];
                    assert!(
                        part.rect.iter().zip(cell).all(|(a, b)| (a - b).abs() < 0.1),
                        "{shape} at {size}px placed {} in a different layout cell: {:?} vs head {:?}",
                        part.path,
                        part.rect,
                        head.rect
                    );
                    parts += 1;
                }
                assert!(parts >= 3);
            }
        }
    }

    fn assert_registered_eyes(rt: &rune::Runtime<State>) -> Vec<rune::ElementInfo> {
        let elements = rt.elements();
        let eyes: Vec<_> = elements
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("character-eye-"))
            })
            .cloned()
            .collect();
        assert!(
            eyes.len() >= 4,
            "the real workbench must contain multiple complete avatars"
        );
        for eye in &eyes {
            let avatar = elements
                .iter()
                .find(|e| {
                    e.key.as_deref().is_some_and(|key| {
                        key.starts_with("character-")
                            && key[10..].chars().all(|c| c.is_ascii_digit())
                    }) && eye.path.starts_with(&format!("{}/", e.path))
                })
                .unwrap();
            let head = elements
                .iter()
                .find(|e| {
                    e.key.as_deref() == Some("character-head")
                        && e.path.starts_with(&format!("{}/", avatar.path))
                })
                .unwrap();
            let [x, y] = [
                eye.rect[0] + eye.rect[2] / 2.0,
                eye.rect[1] + eye.rect[3] / 2.0,
            ];
            assert!(
                x >= head.rect[0]
                    && y >= head.rect[1]
                    && x <= head.rect[0] + head.rect[2]
                    && y <= head.rect[1] + head.rect[3],
                "eye escaped its actual head image after cached/scroll layout: head {:?}, eye {:?}: {}",
                head.rect,
                eye.rect,
                eye.path
            );
        }
        eyes
    }

    #[test]
    fn workbench_avatar_parts_stay_registered_through_scroll_pose_and_cached_layout() {
        let blink_seed = (0..10_000)
            .map(|i| format!("First blink {i}"))
            .find(|name| {
                let pose = frames::sample(
                    0.0,
                    frames::phase(name),
                    frames::Activity {
                        idle: true,
                        blink: true,
                        ..Default::default()
                    },
                    None,
                    (None, false),
                    None,
                    false,
                );
                pose.eyes[0][1] < 0.1 && pose.scale != [1.0; 2]
            })
            .unwrap();
        for (width, scale, reduced, name, shape) in [
            (1280.0, 2.0, false, "genmubot", "shape_05"),
            (390.0, 2.0, false, blink_seed.as_str(), "shape_05"),
            (1280.0, 1.0, false, blink_seed.as_str(), "shape_05"),
            (390.0, 1.0, true, blink_seed.as_str(), "shape_05"),
            (1280.0, 2.0, false, "Cat artwork", "shape_13"),
            (390.0, 2.0, true, "Cat artwork", "shape_13"),
        ] {
            let mut rt = alignment_runtime(width, scale, reduced, name, shape);
            for frame in 0..180 {
                if frame == 30 || frame == 90 {
                    let (x, y) = rt.find("chat-scroll").unwrap();
                    rt.wheel(x, y, if frame == 30 { -220.0 } else { 140.0 });
                }
                if frame == 45 {
                    let eye = assert_registered_eyes(&rt)
                        .into_iter()
                        .find(|e| e.visible[2] > 0.0 && e.visible[3] > 0.0)
                        .unwrap();
                    rt.state
                        .characters
                        .pointer(Some([eye.rect[0], eye.rect[1]]), true);
                }
                if frame == 75 {
                    rt.state.characters.pointer(None, false);
                }
                if frame == 110 || frame == 145 {
                    rt.update(|s, _| s.bots[0]["can_change_provider"] = (frame == 145).into());
                }
                rt.frame(1.0 / 60.0);
                assert_registered_eyes(&rt);
            }
        }
    }

    fn render_art_pixels(
        rt: &mut rune::Runtime<State>,
        gpu: &rune::render::Gpu,
    ) -> (Vec<u8>, (u32, u32)) {
        use rune::{
            compose::{Compositor, Frame},
            render::{Offscreen, Renderer},
        };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let size = (
            (rt.viewport().0 * rt.env().scale) as u32,
            (rt.viewport().1 * rt.env().scale) as u32,
        );
        let target = Offscreen::with_format(&gpu.device, size.0, size.1, format);
        let mut renderer = Renderer::new(&gpu.device, format);
        renderer.set_srgb_blend(true);
        renderer.upload_images(&gpu.device, &gpu.queue, &mut rt.images);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        crate::liquid::Liquid::default().render(&mut Frame {
            device: &gpu.device,
            queue: &gpu.queue,
            encoder: &mut encoder,
            target: &target.view,
            format,
            size,
            dt: 0.0,
            update_ms: 0.0,
            rt,
            ui: &mut renderer,
        });
        target.copy(&mut encoder);
        renderer.submit(&gpu.queue, encoder);
        (target.read(&gpu.device), size)
    }

    #[test]
    fn gpu_workbench_draws_both_original_eyes_on_the_mask_after_live_scroll_frames() {
        use rune::render::Gpu;
        let gpu = Gpu::try_new(Gpu::instance(), None).unwrap();
        for (width, scale, reduced) in [
            (1280.0, 1.0, false),
            (1280.0, 2.0, false),
            (390.0, 2.0, true),
        ] {
            let mut rt = alignment_runtime(width, scale, reduced, "genmubot", "shape_05");
            for frame in 0..90 {
                if frame == 30 {
                    let (x, y) = rt.find("chat-scroll").unwrap();
                    rt.wheel(x, y, -220.0);
                }
                rt.frame(1.0 / 60.0);
            }
            let eyes = assert_registered_eyes(&rt);
            let (pixels, size) = render_art_pixels(&mut rt, &gpu);
            let mut checked = 0;
            // An eye under 4 pixels across is all edge: smoothing leaves it no solid dark pixel
            // to find, as on a reply's 20pt face at 1x.
            for eye in eyes.into_iter().filter(|e| {
                e.opacity > 0.9
                    && e.rect[2] * scale >= 4.0
                    && e.rect[3] * scale >= 4.0
                    && e.visible[2] > 2.0
                    && e.visible[3] > 2.0
            }) {
                let (x, y) = (
                    ((eye.rect[0] + eye.rect[2] / 2.0) * scale).round() as i32,
                    ((eye.rect[1] + eye.rect[3] / 2.0) * scale).round() as i32,
                );
                let radius = scale.ceil() as i32;
                let visible_eye = (-radius..=radius).any(|dy| {
                    (-radius..=radius).any(|dx| {
                        let (x, y) = (x + dx, y + dy);
                        if x < 0 || y < 0 || x >= size.0 as i32 || y >= size.1 as i32 {
                            return false;
                        }
                        let i = ((y as u32 * size.0 + x as u32) * 4) as usize;
                        pixels[i..i + 3].iter().all(|c| *c < 80) && pixels[i + 3] > 230
                    })
                });
                if !visible_eye {
                    let file = std::env::temp_dir()
                        .join(format!("genmubot-avatar-gpu-{width}-{scale}-{reduced}.png"));
                    image::save_buffer(&file, &pixels, size.0, size.1, image::ColorType::Rgba8)
                        .unwrap();
                    panic!(
                        "GPU omitted the original eye at {:?}: {}; image {}",
                        eye.rect,
                        eye.path,
                        file.display()
                    );
                }
                checked += 1;
            }
            assert!(
                checked >= 4,
                "GPU proof must include both eyes on more than one real avatar"
            );
        }
    }

    #[test]
    fn gpu_cat_ears_and_halo_match_the_original_unsplit_artwork() {
        fn view(s: &State, cx: &mut rune::Cx<State>) -> El {
            observe(s, cx.is_reduced_motion(), [240.0, 140.0]);
            let size = s.boot["size"].as_f64().unwrap() as f32;
            el().size(240.0, 140.0)
                .fill(rune::Color::WHITE)
                .child(avatar(s, &s.bots[0], size, false).absolute(20.0, 20.0))
                .child(
                    plate(s, "original-reference".into(), size, || {
                        svg(&s.bots[0], false)
                    })
                    .absolute(110.0, 20.0),
                )
        }
        let gpu = rune::render::Gpu::try_new(rune::render::Gpu::instance(), None).unwrap();
        for shape in ["shape_13", "shape_14"] {
            for (size, scale) in [(32.0, 1.0), (56.0, 2.0), (70.0, 2.0)] {
                let s = State {
                    fixture: true,
                    boot: json!({"size":size}),
                    bots: vec![
                        json!({"id":"bot","avatar_shape":shape,"avatar_angle":0,"avatar_body":"#00ff00"}),
                    ],
                    images: Some(rune::ImageCache::new(Arc::new(|| {}))),
                    ..State::default()
                };
                let mut rt =
                    rune::Runtime::new(s, view, (240.0, 140.0), rune::Env::new(false, scale));
                rt.set_system_reduced_motion(true);
                rt.set_srgb_blend(true);
                rt.track_marks = true;
                for _ in 0..4 {
                    rt.frame(0.0);
                }
                for image in rt.state.artwork.borrow().values() {
                    image.wait().unwrap();
                }
                rt.frame(0.0);
                let (pixels, (width, _)) = render_art_pixels(&mut rt, &gpu);
                let feature = |x: i32, y: i32| {
                    let i = ((y as u32 * width + x as u32) * 4) as usize;
                    let p = &pixels[i..i + 4];
                    if shape == "shape_13" {
                        p[0] > 180 && p[1] < 190 && p[2] > 90 && p[2] > p[1] && p[3] > 230
                    } else {
                        p[0] > 150 && p[1] > 75 && p[2] < 100 && p[3] > 230
                    }
                };
                let mut checked = 0;
                for y in 1..(size * scale) as i32 - 1 {
                    for x in 1..(size * scale) as i32 - 1 {
                        if feature((110.0 * scale) as i32 + x, (20.0 * scale) as i32 + y) {
                            let radius = scale as i32;
                            assert!(
                                (-radius..=radius).any(|dy| (-radius..=radius).any(|dx| feature(
                                    (20.0 * scale) as i32 + x + dx,
                                    (20.0 * scale) as i32 + y + dy
                                ))),
                                "{shape} {size}px at DPI{scale} lost an original decorative pixel at ({x},{y})"
                            );
                            checked += 1;
                        }
                    }
                }
                assert!(
                    checked > 4,
                    "reference must actually contain the colored ear/halo artwork"
                );
            }
        }
    }

    #[test]
    fn gpu_claim_arrival_is_visible_over_the_real_workbench_at_the_second_hop() {
        let gpu = rune::render::Gpu::try_new(rune::render::Gpu::instance(), None).unwrap();
        let mut rt = alignment_runtime(1280.0, 2.0, false, "genmubot", "shape_05");
        rt.update(|s, _| {
            s.characters.arrive(
                json!({"id":"cat","name":"Cat","avatar_shape":"shape_13","avatar_body":"#00ff00"}),
            )
        });
        for _ in 0..72 {
            rt.frame(1.0 / 60.0);
        }
        let scene = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("cat-arrival"))
            .unwrap();
        let (pixels, (width, height)) = render_art_pixels(&mut rt, &gpu);
        let mut green = 0;
        for y in (scene.rect[1] * 2.0).max(0.0) as u32
            ..((scene.rect[1] + scene.rect[3]) * 2.0).min(height as f32) as u32
        {
            for x in (scene.rect[0] * 2.0).max(0.0) as u32
                ..((scene.rect[0] + scene.rect[2]) * 2.0).min(width as f32) as u32
            {
                let i = ((y * width + x) * 4) as usize;
                if pixels[i] < 80
                    && pixels[i + 1] > 170
                    && pixels[i + 2] < 100
                    && pixels[i + 3] > 230
                {
                    green += 1;
                }
            }
        }
        assert!(
            green > 100,
            "the mounted arrival must paint its original cat body over the workbench, not only exist in the element tree"
        );
    }

    /// Points along one of the art's paths (absolute M, L, C and Z only), curves sampled.
    fn outline(path: &str) -> Vec<[f64; 2]> {
        let spaced: String = path
            .chars()
            .map(|c| {
                if c.is_ascii_alphabetic() {
                    format!(" {c} ")
                } else {
                    c.to_string()
                }
            })
            .collect();
        let (mut points, mut numbers, mut command) = (vec![], vec![], ' ');
        let mut at = [0.0; 2];
        for token in spaced.split_whitespace().chain(["Z"]) {
            if let Ok(number) = token.parse::<f64>() {
                numbers.push(number);
                continue;
            }
            match command {
                'M' | 'L' => {
                    for pair in numbers.as_chunks::<2>().0 {
                        at = *pair;
                        points.push(at);
                    }
                }
                'C' => {
                    for c in numbers.as_chunks::<6>().0 {
                        for step in 1..=12 {
                            let (t, u) = (step as f64 / 12.0, 1.0 - step as f64 / 12.0);
                            points.push([0, 1].map(|i| {
                                u * u * u * at[i]
                                    + 3.0 * u * u * t * c[i]
                                    + 3.0 * u * t * t * c[2 + i]
                                    + t * t * t * c[4 + i]
                            }));
                        }
                        at = [c[4], c[5]];
                    }
                }
                ' ' | 'Z' => {}
                other => panic!("the art uses a command this check does not read: {other}"),
            }
            numbers.clear();
            command = token.chars().next().unwrap();
        }
        points
    }

    fn hat(shape: &str) -> Vec<[f64; 2]> {
        data()["gear"][shape]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|layer| outline(layer["d"].as_str().unwrap()))
            .collect()
    }

    #[test]
    fn plates_are_drawn_for_the_pixels_they_land_on() {
        let s = State {
            images: Some(rune::ImageCache::new(Arc::new(|| {}))),
            ..State::default()
        };
        let square = || {
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"20\"><rect width=\"20\" height=\"20\"/></svg>".to_owned()
        };
        // Unset, a 1x and a 2x display, 2x at 130% interface size, a 3x phone.
        for (pixels, side) in [(0.0, 40), (1.0, 40), (2.0, 40), (2.6, 60), (3.0, 60)] {
            s.characters.pixels.set(pixels);
            plate(&s, "sharp".into(), 20.0, square);
            let key = format!("sharp@{}", side as f32 / 20.0);
            let drawn = s.artwork.borrow()[&key].wait().unwrap();
            assert_eq!(drawn, [side, side], "at {pixels} pixels a point");
        }
    }

    #[test]
    fn every_hat_fits_the_plate_it_is_drawn_on() {
        // Past the plate a hat is cut in a straight line, as 20 of them were at the canvas edge.
        let room = f64::from(ROOM);
        for shape in data()["gear"].as_object().unwrap().keys() {
            for [x, y] in hat(shape) {
                assert!(
                    (4.0 - room..=60.0 + room).contains(&x)
                        && (6.0 - room..=62.0 + room).contains(&y),
                    "{shape} reaches {x:.1}, {y:.1}: past its plate"
                );
            }
        }
    }

    #[test]
    fn no_hat_outgrows_the_avatar_at_any_tilt() {
        // A hat may stand 6 units past the avatar's box, the padding a pinned Bot's tile keeps
        // above it, and stays in the circle Telegram crops the portrait to (36 about 32, 34).
        // Six hats stood up to 16.6 past the box before they were drawn smaller.
        for shape in data()["gear"].as_object().unwrap().keys() {
            for angle in -45..=45 {
                let (sin, cos) = f64::from(angle).to_radians().sin_cos();
                let scale = 1.0 - f64::from(angle).abs() / 400.0;
                for [x, y] in hat(shape) {
                    // As `svg` and `robot` turn the drawing about (32, 40).
                    let (x, y) = ((x - 32.0) * scale, (y - 40.0) * scale);
                    let (x, y) = (32.0 + x * cos - y * sin, 40.0 + x * sin + y * cos);
                    assert!(
                        (-2.0..=66.0).contains(&x)
                            && y >= 0.0
                            && (x - 32.0).hypot(y - 34.0) <= 36.0,
                        "{shape} reaches {x:.1}, {y:.1} at {angle} degrees"
                    );
                }
            }
        }
    }

    #[test]
    fn every_hat_sits_on_the_head_and_clear_of_the_eyes() {
        // Along the middle of the head a hat's lower edge rests on the forehead: the head's top
        // is at 23.5 and the eyes begin at 36.3. Headphones and the wreath go round the head,
        // the bow sits to one side, and ears, horns, the halo and both antennas have no brim.
        for shape in data()["gear"].as_object().unwrap().keys() {
            if shape.len() != 8
                || matches!(
                    shape.as_str(),
                    "shape_04"
                        | "shape_06"
                        | "shape_07"
                        | "shape_10"
                        | "shape_13"
                        | "shape_14"
                        | "shape_26"
                        | "shape_29"
                )
            {
                continue;
            }
            let brim = hat(shape)
                .into_iter()
                .filter(|point| (point[0] - 32.0).abs() < 2.5)
                .map(|point| point[1])
                .fold(f64::MIN, f64::max);
            assert!(
                (26.0..=33.0).contains(&brim),
                "{shape} rests at {brim:.1} along the middle of the head"
            );
        }
    }

    #[test]
    fn squashed_original_parts_keep_the_whole_image_instead_of_cropping_it() {
        use rune::{Cx, Env, Runtime};
        fn view(s: &State, _: &mut Cx<State>) -> El {
            el().size(100.0, 100.0).child(
                plate(s,"square-part-test".into(),20.0,||"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"20\"><rect width=\"20\" height=\"20\" fill=\"red\"/></svg>".into())
                    .size(60.0,6.0).absolute(0.0, 0.0),
            )
        }
        let s = State {
            images: Some(rune::ImageCache::new(Arc::new(|| {}))),
            ..State::default()
        };
        let mut rt = Runtime::new(s, view, (100.0, 100.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.state.artwork.borrow()["square-part-test@2"]
            .wait()
            .unwrap();
        rt.frame(0.0);
        let image = rt
            .instances
            .iter()
            .find(|i| i.params[1] == rune::render::KIND_IMAGE)
            .unwrap();
        assert_eq!(
            image.uv[2], image.uv[3],
            "square source must keep its full UV rectangle"
        );
        assert!(
            image.rect[2] > image.rect[3] * 5.0,
            "the part must actually squash"
        );
    }

    #[test]
    fn owner_robot_uses_the_same_parts_and_only_recent_message_avatars_blink() {
        use rune::{Cx, Env, Runtime, col};
        fn view(s: &State, cx: &mut Cx<State>) -> El {
            observe(s, cx.is_reduced_motion(), [400.0, 400.0]);
            let k = crate::theme::with_system(s, false);
            let mut list = col()
                .size(400.0, 400.0)
                .child(owner_avatar(s, &k, 32.0).key("owner"));
            for i in 0..s.messages.len() {
                list = list.child(
                    el().key(format!("entry-{i}"))
                        .size(56.0, 56.0)
                        .child(message_avatar(s, &s.bots[0], i, 56.0, false)),
                );
            }
            list
        }
        let s = State {
            fixture: true,
            boot: json!({"owner_avatar":"🤖","_rune_fixture_animation":true}),
            bots: vec![json!({"id":"bot","name":"Robot"})],
            messages: (0..4)
                .map(|id| json!({"id":id,"role":"assistant"}))
                .collect(),
            ..State::default()
        };
        let mut rt = Runtime::new(s, view, (400.0, 400.0), Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("🤖"))
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.path.contains("/owner/") && e.key.as_deref() == Some("character-eye-0"))
        );
        let height = |rt: &Runtime<State>, entry: usize| {
            rt.elements()
                .into_iter()
                .find(|e| {
                    e.path.contains(&format!("/entry-{entry}/"))
                        && e.key.as_deref() == Some("character-eye-0")
                })
                .unwrap()
                .rect[3]
        };
        let old = height(&rt, 0);
        let mut recent_low = height(&rt, 3);
        let recent_open = recent_low;
        for frame in 0..300 {
            rt.update_if(|s, tx| s.characters.poll(frame as f64 / 30.0, true, tx));
            rt.frame(1.0 / 30.0);
            assert!((height(&rt, 0) - old).abs() < 0.01);
            recent_low = recent_low.min(height(&rt, 3));
        }
        assert!(
            recent_low < recent_open * 0.5,
            "a recent face must actually close its eyes"
        );
    }
    #[test]
    fn a_meme_moves_like_the_robot_and_holds_still_for_reduced_motion() {
        use rune::{Cx, Env, Runtime};
        fn view(s: &State, cx: &mut Cx<State>) -> El {
            observe(s, cx.is_reduced_motion(), [200.0, 200.0]);
            el().size(200.0, 200.0).child(thinking_avatar(
                s,
                &json!({"id":"bot","name":"Frog","avatar_material":"milk-frog"}),
                "task",
                56.0,
                false,
            ))
        }
        for reduced in [false, true] {
            let s = State {
                fixture: true,
                boot: json!({"_rune_fixture_animation":true}),
                ..State::default()
            };
            let mut rt = Runtime::new(s, view, (200.0, 200.0), Env::new(false, 1.0));
            rt.set_system_reduced_motion(reduced);
            let rect = |rt: &Runtime<State>| {
                rt.elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some("character-meme"))
                    .expect("the meme picture")
                    .rect
            };
            rt.frame(0.0);
            let first = rect(&rt);
            let mut moved = 0.0_f32;
            for frame in 0..120 {
                rt.update_if(|s, tx| s.characters.poll(frame as f64 / 30.0, true, tx));
                rt.frame(1.0 / 30.0);
                let now = rect(&rt);
                for i in 0..4 {
                    moved = moved.max((now[i] - first[i]).abs());
                }
            }
            if reduced {
                assert!(moved < 0.01, "reduced motion keeps the meme still: {moved}");
            } else {
                assert!(moved > 0.5, "a working meme hops and squashes: {moved}");
            }
        }
    }
    #[test]
    fn a_working_face_sways_without_running_the_view() {
        use rune::{Cx, Env, Runtime};
        thread_local!(static VIEWS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
        fn view(s: &State, cx: &mut Cx<State>) -> El {
            VIEWS.with(|v| v.set(v.get() + 1));
            observe(s, cx.is_reduced_motion(), [200.0, 200.0]);
            el().size(200.0, 200.0).child(thinking_avatar(
                s,
                &json!({"id":"bot","name":"Robot","avatar_shape":"shape_05"}),
                "task",
                56.0,
                false,
            ))
        }
        let s = State {
            fixture: true,
            boot: json!({"_rune_fixture_animation":true}),
            ..State::default()
        };
        let mut rt = Runtime::new(s, view, (200.0, 200.0), Env::new(false, 1.0));
        for _ in 0..4 {
            rt.frame(0.0);
        }
        let turns = |rt: &Runtime<State>| rt.presented_pose("character-head").unwrap().rotation();
        let first = turns(&rt);
        let before = VIEWS.with(|v| v.get());
        let mut turned = false;
        for frame in 0..120 {
            rt.update_if(|s, tx| s.characters.poll(frame as f64 / 60.0, true, tx));
            rt.frame(1.0 / 60.0);
            turned |= turns(&rt) != first;
        }
        assert!(turned, "a working face turns its head");
        let views = VIEWS.with(|v| v.get()) - before;
        // A debug build runs a skipped view now and then to check it was safe to skip; a turn
        // given through the view ran it twenty times a second.
        assert!(
            views < 10,
            "two seconds of swaying ran the view {views} times"
        );
    }
    #[test]
    #[ignore = "requires a desktop GPU"]
    fn telegram_portrait_renders_robot_and_emoji_as_opaque_jpeg() {
        for bot in [
            json!({"avatar_emoji":"🤖","avatar_shape":"shape_05"}),
            json!({"avatar_emoji":"🤖","avatar_shape":"shape_30","avatar_angle":0}),
            json!({"avatar_emoji":"🤖","avatar_shape":"shape_29","avatar_angle":39}),
            json!({"avatar_emoji":"🐈"}),
        ] {
            let jpeg = telegram_photo(&bot).unwrap();
            assert!(jpeg.starts_with(&[0xff, 0xd8]));
            assert!(jpeg.len() < 1024 * 1024);
            let pixels = image::load_from_memory(&jpeg).unwrap().to_rgb8();
            assert_eq!(pixels.dimensions(), (640, 640));
            let background = pixels.get_pixel(0, 0);
            let drawn = |pixel: &image::Rgb<u8>| {
                pixel
                    .0
                    .iter()
                    .zip(background.0)
                    .any(|(left, right)| left.abs_diff(right) > 24)
            };
            assert!(pixels.pixels().any(drawn));
            // Telegram shows the picture in a circle; the tallest hat was cut by it.
            assert!(
                pixels.enumerate_pixels().all(|(x, y, pixel)| {
                    (f64::from(x) - 319.5).hypot(f64::from(y) - 319.5) < 320.0 || !drawn(pixel)
                }),
                "{bot} is drawn past the circle"
            );
        }
    }

    #[test]
    fn untrusted_profile_fields_cannot_inject_markup() {
        let svg = svg(
            &json!({"avatar_body":"\"/><script>bad</script>","avatar_shape":"shape_05\"/><script>","avatar_angle":900}),
            false,
        );
        assert!(!svg.contains("script"));
        assert!(svg.contains("rotate(45)"));
        assert!(svg.contains("#17171c"));
    }
    #[test]
    fn all_web_shapes_have_valid_standalone_documents() {
        for shape in data()["gear"].as_object().unwrap().keys() {
            let svg = svg(&json!({"avatar_shape":shape}), false);
            assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
            assert!(!svg.contains("var("));
        }
    }

    #[test]
    fn material_picture_decodes_off_ui_thread_and_wakes_on_completion() {
        let ui_thread = std::thread::current().id();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let (done_tx, done_rx) = mpsc::channel();
        set_wake(Some(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::AcqRel);
            let current = std::thread::current();
            let _ = done_tx.send((current.id(), current.name().unwrap_or_default().to_owned()));
        })));
        clear_sprite_cache();

        let s = State {
            images: Some(rune::ImageCache::new(Arc::new(|| {}))),
            ..State::default()
        };
        let layers = material::Material::Glass
            .layers("head", "#2f7bf6", "#fbfaf7", "#17171c")
            .unwrap();

        let t0 = std::time::Instant::now();
        let _el = picture(&s, 56.0, material::Material::Glass, &layers);
        let miss_elapsed = t0.elapsed();
        assert!(
            miss_elapsed < std::time::Duration::from_millis(100),
            "cache miss must not decode synchronously on UI thread (took {miss_elapsed:?})"
        );

        let (wake_thread, wake_name) = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("background sprite decode must fire wake");
        assert_ne!(
            wake_thread, ui_thread,
            "sprite decode wake must run off the UI thread"
        );
        assert!(
            wake_name.starts_with("rune-art-"),
            "expected rune-art worker thread, got {wake_name:?}"
        );
        assert!(wakes.load(Ordering::Acquire) >= 1);

        // Drain mips and verify it reports readiness and populates cached Pixels immediately.
        assert!(drain_ready_mips(&s));
        assert!(!drain_ready_mips(&s));
        let cached = sprite_cache()
            .lock()
            .unwrap()
            .entries
            .values()
            .next()
            .map(|entry| entry.pixels.clone())
            .expect("cached entry must exist");
        let (w, h) = cached.size();
        assert!(w > 0 && h > 0, "decoded plate must have non-zero size");
        assert!(w <= material::MAX_PLATE_SIDE && h <= material::MAX_PLATE_SIDE);

        // Clearing while a decode is in flight and requesting the same sprite again must still
        // populate the new cache entry (no stale pending suppression or blank placeholder).
        clear_sprite_cache();
        let _el1 = picture(&s, 56.0, material::Material::Glass, &layers);
        clear_sprite_cache();
        let _el2 = picture(&s, 56.0, material::Material::Glass, &layers);
        let _ = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("re-requested sprite after clear must wake");
        assert!(drain_ready_mips(&s));
        let repopulated = sprite_cache()
            .lock()
            .unwrap()
            .entries
            .values()
            .next()
            .map(|entry| entry.pixels.clone())
            .expect("repopulated entry must exist");
        let (rw, rh) = repopulated.size();
        assert!(rw > 0 && rh > 0, "repopulated plate must not stay blank");

        clear_sprite_cache();
        set_wake(None);
    }
}
