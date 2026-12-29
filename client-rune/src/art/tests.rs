use super::*;
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc,
};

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
            thinking: vec![("live".into(), "bot".into(), String::new())],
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
            let mut rt = rune::Runtime::new(s, view, (180.0, 160.0), rune::Env::new(false, 1.0));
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
    // Scrolling back can unmount the thinking row. The header stays in view.
    let eye_count = |slot: &str| eyes.iter().filter(|eye| eye.path.contains(slot)).count();
    assert_eq!(eye_count("chat-bot-avatar/"), 2, "chat header");
    if elements
        .iter()
        .any(|e| e.key.as_deref() == Some("thinking-avatar"))
    {
        assert_eq!(eye_count("thinking-avatar/"), 2, "working Bot");
    }
    for eye in &eyes {
        let avatar = elements
            .iter()
            .find(|e| {
                e.key.as_deref().is_some_and(|key| {
                    key.starts_with("character-") && key[10..].chars().all(|c| c.is_ascii_digit())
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
        // to find, as on the thinking row's 20pt face at 1x.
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
            let mut rt = rune::Runtime::new(s, view, (240.0, 140.0), rune::Env::new(false, scale));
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
            if pixels[i] < 80 && pixels[i + 1] > 170 && pixels[i + 2] < 100 && pixels[i + 3] > 230 {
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
                (4.0 - room..=60.0 + room).contains(&x) && (6.0 - room..=62.0 + room).contains(&y),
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
                    (-2.0..=66.0).contains(&x) && y >= 0.0 && (x - 32.0).hypot(y - 34.0) <= 36.0,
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
            None,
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
            None,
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
    // populate the new cache entry (no blank placeholder).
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
