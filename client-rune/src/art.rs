//! The web's BotFace drawing, composed from its original path data. Never fetches an avatar.
use crate::model::State;
use rune::{El, SurfaceFit, el, text, wgpu};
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
    let always_active = cfg!(any(target_os = "ios", target_os = "android"))
        || (s.fixture && s.boot["_rune_fixture_animation"] == true);
    sprites_ready
        | s.characters.poll_with_focus(
            now,
            // A phone host draws frames only while its view is on screen; without this the clock
            // stays at 0 and every idle face is frozen mid-pose (one name lands mid-spin, upside down).
            always_active || crate::desktop::visible(),
            always_active || crate::desktop::focused(),
            tx,
        )
}

/// How far gear is drawn past the head's 56-unit canvas on every side, in art units. Hats stand
/// a little taller than the canvas (BotFace.css: `overflow: visible`), 6 units at the most.
pub(crate) const ROOM: f32 = 8.0;

fn data() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(&genmubot_client_core::packed!("bot-art.json"))
            .expect("exported web art")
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

pub(crate) fn thinking_avatar(
    s: &State,
    bot: &Value,
    task: &str,
    run: Option<&Value>,
    size: f32,
    dark: bool,
) -> El {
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
        run.map_or(PortraitSource::Current, PortraitSource::Recorded),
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
            // Idle routines include a full spin. Keep previews at the chosen angle.
            blink: true,
            mood: if glad {
                behavior::Mood::Glad
            } else {
                behavior::Mood::None
            },
            ..Default::default()
        },
        false,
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
    if activity.cat {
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
mod tests;
