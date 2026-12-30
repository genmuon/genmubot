use super::*;
use rune::{
    Cx, Env, Runtime, el,
    render::{Gpu, Offscreen, Renderer},
};

include!("frame_probe.rs");

fn rgb(value: u32) -> rune::Color {
    let channel = |shift: u32| {
        let encoded = ((value >> shift) & 255u32) as f32 / 255.0;
        if encoded <= 0.04045 {
            encoded / 12.92
        } else {
            ((encoded + 0.055) / 1.055).powf(2.4)
        }
    };
    rune::Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
}

fn checker(_: &State, _: &mut Cx<State>) -> El {
    let mut root = el().size(160.0, 110.0).fill(rgb(0xeff0f4));
    for y in 0..14 {
        for x in 0..20 {
            root = root.child(
                el().absolute(x as f32 * 8.0, y as f32 * 8.0)
                    .size(8.0, 8.0)
                    .fill(if (x + y) % 2 == 0 {
                        rgb(0x102050)
                    } else {
                        rgb(0xf8d088)
                    }),
            );
        }
    }
    root.child(slot(
        el().absolute(12.0, 12.0).size(112.0, 80.0).radius(16.0),
        1,
        Weight::Panel,
        0.0,
    ))
    .child(
        el().absolute(145.0, 0.0)
            .size(15.0, 110.0)
            .fill(rgb(0xff0000)),
    )
}
fn empty(_: &State, _: &mut Cx<State>) -> El {
    el().size(160.0, 110.0).fill(rgb(0xeff0f4))
}
fn isolated(_: &State, _: &mut Cx<State>) -> El {
    el().size(160.0, 110.0).fill(rgb(0x0000ff)).child(
        slot(
            el().absolute(12.0, 12.0).size(100.0, 70.0).radius(10.0),
            2,
            Weight::Panel,
            1.0,
        )
        .opacity(0.5),
    )
}

fn render(
    gpu: &Gpu,
    liquid: &mut Liquid,
    view: fn(&State, &mut Cx<State>) -> El,
    srgb: bool,
    scale: f32,
) -> Vec<u8> {
    render_size(
        gpu,
        liquid,
        view,
        State::default(),
        srgb,
        scale,
        (160.0, 110.0),
    )
}

fn render_size(
    gpu: &Gpu,
    liquid: &mut Liquid,
    view: fn(&State, &mut Cx<State>) -> El,
    state: State,
    srgb: bool,
    scale: f32,
    points: (f32, f32),
) -> Vec<u8> {
    let mut rt = Runtime::new(state, view, points, Env::new(false, scale));
    rt.set_srgb_blend(srgb);
    rt.track_marks = true;
    rt.frame(0.0);
    let format = if srgb {
        wgpu::TextureFormat::Rgba8Unorm
    } else {
        wgpu::TextureFormat::Rgba8UnormSrgb
    };
    let size = ((points.0 * scale) as u32, (points.1 * scale) as u32);
    let target = Offscreen::with_format(&gpu.device, size.0, size.1, format);
    let mut renderer = Renderer::new(&gpu.device, format);
    renderer.set_srgb_blend(srgb);
    draw(gpu, liquid, &mut rt, &mut renderer, &target)
}

fn draw(
    gpu: &Gpu,
    liquid: &mut Liquid,
    rt: &mut Runtime<State>,
    renderer: &mut Renderer,
    target: &Offscreen,
) -> Vec<u8> {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    liquid.render(&mut Frame {
        device: &gpu.device,
        queue: &gpu.queue,
        encoder: &mut encoder,
        target: &target.view,
        format: target.format(),
        size: (target.width, target.height),
        dt: 0.0,
        update_ms: 0.0,
        rt,
        ui: renderer,
    });
    target.copy(&mut encoder);
    gpu.queue.submit([encoder.finish()]);
    target.read(&gpu.device)
}

fn pixel(bytes: &[u8], width: usize, x: usize, y: usize) -> &[u8] {
    &bytes[(y * width + x) * 4..][..4]
}

#[test]
fn ripple_reveals_the_workspace_from_the_last_dancing_frame() {
    let gpu = Gpu::headless();
    for (material, width, dark) in [
        ("flow", 860, false),
        ("solid", 390, true),
        ("clay", 860, true),
    ] {
        let mut s = State {
            fixture: true,
            ..State::default()
        };
        crate::fixtures::startup_update_downloading(&mut s);
        s.glass_mode = material.into();
        if width == 390 {
            s.selected = None; // Include the narrow window's bottom navigation.
        }
        let mut rt = Runtime::new(
            s,
            crate::view::view,
            (width as f32, 520.),
            Env::new(dark, 1.),
        );
        rt.set_srgb_blend(true);
        rt.track_marks = true;
        let target = Offscreen::new(&gpu.device, width, 520);
        let mut ui = Renderer::new(&gpu.device, target.format());
        ui.set_srgb_blend(true);
        let mut liquid = Liquid::default();
        let mut render = |rt: &mut Runtime<State>| draw(&gpu, &mut liquid, rt, &mut ui, &target);
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let _ = render(&mut rt);
        rt.update(|s, _| s.update_percent = 100);
        rt.frame(0.1);
        let dancing = render(&mut rt);
        assert!(rt.find("startup-bots").is_some());
        rt.update(|s, _| {
            s.startup_update = false;
            s.update_notice = None;
            s.onboarding = Default::default();
        });
        rt.frame(0.);
        let first = render(&mut rt);
        // Allow for rounding when a backdrop is sampled in linear light.
        assert!(
            dancing.iter().zip(&first).all(|(a, b)| a.abs_diff(*b) <= 3),
            "{material}"
        );
        let changed = |frame: &[u8], region: &dyn Fn(u32, u32) -> bool| {
            dancing
                .as_chunks::<4>()
                .0
                .iter()
                .zip(frame.as_chunks::<4>().0)
                .enumerate()
                .filter(|(i, (a, b))| {
                    region(*i as u32 % width, *i as u32 / width)
                        && a.iter().zip(*b).any(|(old, new)| old.abs_diff(*new) > 3)
                })
                .count()
        };
        let centre = |x: u32, y: u32| x.abs_diff(width / 2) < 70 && y.abs_diff(260) < 45;
        let corners = |x, y| (x < 65 || x >= width - 65) && !(65..455).contains(&y);
        // A slow first workspace submission must not use up the beginning of the wave.
        rt.frame(0.35);
        rt.update(|s, tx| {
            crate::view::poll_motion(s, tx.clock(), tx);
        });
        assert_eq!(rt.state.motion.wave(rt.clock()), Some(0.));
        for _ in 0..4 {
            rt.frame(0.1);
        }
        let middle = render(&mut rt);
        assert!(changed(&middle, &centre) > 200, "{material}");
        assert_eq!(changed(&middle, &corners), 0, "{material}");
        for _ in 0..12 {
            rt.frame(0.1);
            rt.update(|s, tx| {
                crate::view::poll_motion(s, tx.clock(), tx);
            });
        }
        rt.frame(0.);
        let end = render(&mut rt);
        assert!(changed(&end, &corners) > 200, "{material}");
        assert!(liquid.last_startup.is_none() && liquid.departure.is_none());
    }
}

#[test]
fn ids_are_stable_weighted_and_do_not_collide() {
    assert_ne!(mark(1, Weight::Panel), mark(2, Weight::Panel));
    assert_ne!(mark(1, Weight::Panel), mark(1, Weight::Pill));
    assert_ne!(mark(1, Weight::Panel), mark(1, Weight::Sheet));
    assert_ne!(mark(1, Weight::Sheet), mark(1, Weight::Composer));
    // Large shelves need IDs beyond the old 14-bit encoding.
    let id = 16384;
    let bookmark = mark(id, Weight::Pill);
    assert_eq!(surface_id(bookmark), id);
    assert_eq!(bookmark & 3, 1);
    assert_ne!(bookmark, mark(0, Weight::Pill));
    assert_ne!(mark(surface_id(PAGE) - 1, Weight::Composer), PAGE);
}

#[test]
fn the_opacity_setting_changes_what_shows_through_and_not_only_how_light_the_glass_is() {
    for dark in [false, true] {
        let at = |tint: f32| {
            let lens = lens(tint, dark, false, [200.0, 200.0]);
            (lens.frost, milk(tint, dark), lens.tint_amount)
        };
        let (clear, usual, opaque) = (at(0.0), at(USUAL), at(1.0));
        // The default is the frosted sheet it has always been.
        let was = if dark {
            (0.7, 0.12, 0.715)
        } else {
            (0.7, 0.38, 0.0)
        };
        for (now, was) in [(usual.0, was.0), (usual.1, was.1), (usual.2, was.2)] {
            assert!((now - was).abs() < 1e-5, "dark {dark}: {now} was {was}");
        }
        // Clear: what is behind comes into focus under almost no milk.
        assert!(
            clear.0 < usual.0 * 0.2 && clear.1 < usual.1 * 0.3,
            "dark {dark}"
        );
        // Opaque: the sheet closes over it.
        assert!(opaque.1 >= 0.8 && opaque.0 >= usual.0, "dark {dark}");
    }
}

#[test]
fn the_tint_setting_dims_dark_glass_and_milks_light_glass() {
    let size = [300.0, 200.0];
    assert!(lens(1.0, true, false, size).tint_amount > lens(0.0, true, false, size).tint_amount);
    assert!(
        milk(USUAL, true) < milk(USUAL, false),
        "dark glass has only a veil until it is made opaque"
    );
    assert!(milk(1.0, false) > milk(0.0, false));
    assert_eq!(
        lens(0.3, false, false, size).bevel,
        100.0,
        "the whole face bends"
    );
    assert_eq!(lens(0.3, false, false, [600.0, 80.0]).depth, 24.0);
    assert_eq!(lens(0.3, false, false, [300.0, 40.0]).depth, 12.0);
    assert_eq!(
        lens(0.3, false, false, [300.0, 360.0]).depth,
        24.0,
        "a tall menu bends no deeper than the composer"
    );
    let glass = lens(0.3, false, false, size);
    assert!(
        glass.frost > 0.5 && glass.dispersion == 0.0,
        "every glass piece is frosted"
    );
    assert!(crate::theme::clear(crate::theme::MESSAGE_TOOLS + 7));
    assert!(!crate::theme::clear(10) && !crate::theme::clear(12));
    assert!(!crate::theme::clear(4) && !crate::theme::clear(200));
    let clear = lens(0.3, true, true, size);
    assert!(clear.frost > 0.0 && clear.frost < glass.frost && clear.dispersion == 0.0);
    assert!(clear.tint_amount < lens(0.3, true, false, size).tint_amount);
}

fn paint(tint: f32, colors: bool) -> Paint {
    Paint {
        neutral: rune::Color::WHITE,
        sheet: rune::Color::WHITE,
        srgb: true,
        tint,
        dark: false,
        colors: colors.then_some([rgb(0xff0000), rgb(0x0000ff)]),
        dim: rgb(0x4a5878),
        accent: rgb(0x6f50f2),
    }
}

#[test]
fn milk_covers_the_bezel_and_hover_draws_a_flowing_accent_edge() {
    let slot = Instance {
        rect: [10.0, 10.0, 200.0, 100.0],
        radii: [12.0; 4],
        params: [0.0, KIND_EFFECT, 0.0, 1.0],
        uv: [-1.0, 20.0, 0.0, 0.3],
        clip: [0.0, 0.0, 1000.0, 1000.0],
        ..<Instance as bytemuck::Zeroable>::zeroed()
    };
    let layers = |colors, edge, fallback| {
        let mut out = Vec::new();
        paint(0.3, colors).over(&slot, edge, fallback, &mut out);
        out
    };
    let resting = layers(false, [0.0, 0.0], false);
    assert_eq!(resting.len(), 1, "only the milk at rest");
    assert_eq!(
        (resting[0].rect, resting[0].radii),
        (slot.rect, slot.radii),
        "no clear ring around the sheet"
    );
    let fallback = layers(false, [0.0, 0.0], true);
    assert!(
        fallback[0].fill[3] == 1.0,
        "missing backdrop falls back to an opaque readable sheet"
    );
    let washed = layers(true, [0.0, 0.0], false);
    assert_eq!(
        washed[1].params[1], KIND_RADIAL,
        "the flow colours wash the glass"
    );
    let hovered = layers(false, [0.25, 1.0], false);
    let ring = &hovered[1];
    assert_eq!(ring.params[0], 1.0, "a 1pt ring");
    assert!((ring.border[3] - 0.35).abs() < 1e-4);
    for id in [9, 10, 12] {
        let effect = mark(id, Weight::Sheet);
        let menu = Instance {
            border: [(effect & 0xffff) as f32, (effect >> 16) as f32, 0., 0.],
            ..slot
        };
        let mut out = Vec::new();
        paint(0.3, true).over(&menu, [0.0, 0.0], false, &mut out);
        assert_eq!(out[0].fill[3], crate::theme::overlay_opacity(0.3));
        assert_eq!(out.len(), 1, "a menu is one colour");
    }
    let lit = |edge: &[Instance]| edge.iter().skip(2).map(|i| i.clip[2]).fold(0.0, f32::max);
    assert!(
        lit(&layers(false, [0.5, 1.0], false)) > lit(&hovered),
        "the light runs left to right"
    );
}

#[test]
fn gpu_lens_shows_its_backdrop_and_leaves_its_sibling_alone() {
    let gpu = Gpu::headless();
    let glass = render(&gpu, &mut Liquid::default(), checker, true, 1.0);
    let plain = render(&gpu, &mut Liquid::default(), empty, true, 1.0);
    // The red strip beside the glass is untouched.
    assert_eq!(&pixel(&glass, 160, 152, 50)[..3], &[255, 0, 0]);
    // Frosted glass: the 8pt checkerboard blurs to a soft grey, lifted by light glass's thin milk.
    let row = |from: usize, to: usize| {
        let v: Vec<u8> = (from..to).map(|x| pixel(&glass, 160, x, 52)[0]).collect();
        (*v.iter().min().unwrap(), *v.iter().max().unwrap())
    };
    let (lo, hi) = row(40, 100);
    assert!(hi - lo < 60 && lo > 90, "frosted, milked: {lo}..{hi}");
    let (lo, hi) = row(128, 144);
    assert!(hi - lo > 150, "the page beside the glass: {lo}..{hi}");
    // Half-faded glass in an isolated layer, at 2x and linear blending, still draws over blue.
    let faded = render(&gpu, &mut Liquid::default(), isolated, false, 2.0);
    assert!(pixel(&faded, 320, 120, 90)[2] > 150);
    // A frame without glass allocates nothing optical.
    let mut idle = Liquid::default();
    render(&gpu, &mut idle, empty, true, 1.0);
    assert!(idle.fx.is_none());
    assert_eq!(pixel(&plain, 160, 80, 50)[3], 255);
}

#[test]
fn scrolling_shares_only_covered_backdrops_and_keeps_modal_caching() {
    use bytemuck::Zeroable;
    use rune::render::{KIND_LAYER, KIND_SHADOW};

    let effect = |id: u32, reach: f32| Instance {
        rect: [15.0, 15.0, 414.0, 1170.0],
        params: [1.0 + reach, KIND_EFFECT, 0.0, 1.5],
        border: [(id & 65535) as f32, (id >> 16) as f32, 0.0, 0.0],
        ..Instance::zeroed()
    };
    let page = effect(PAGE, 0.0);
    let panel = effect(mark(1, Weight::Sheet), BACKDROP_REACH * 1.5);
    let shadow = Instance {
        rect: [51.0, 87.0, 342.0, 1098.0],
        params: [0.0, KIND_SHADOW, 42.0, 1.0],
        ..Instance::zeroed()
    };
    let mut draw = [page, shadow, panel];
    Backdrop::join_page(&mut draw, &[0, 2]);
    assert_eq!((draw[0].params[0], draw[2].params[0]), (0.0, 1.0));

    let mut outside = shadow;
    outside.rect[0] += 500.0;
    for middle in [
        outside,
        Instance::zeroed(),
        Instance {
            params: [0.0, KIND_LAYER, 0.0, 1.0],
            ..Instance::zeroed()
        },
    ] {
        let mut draw = [page, middle, panel];
        Backdrop::join_page(&mut draw, &[0, 2]);
        assert_eq!(draw[0].params[0], 1.0);
        assert_eq!(draw[2].params[0], panel.params[0]);
    }

    let composer = effect(mark(4, Weight::Composer), BACKDROP_REACH);
    let mut draw = [page, panel, shadow, composer, page];
    let stops = [0, 1, 3, 4];
    assert_eq!(Backdrop::cut(&mut draw[..4], &stops[..3], false), Some(3));
    assert_eq!(Backdrop::cut(&mut draw[..4], &stops[..3], true), Some(2));
    assert_eq!(Backdrop::cut(&mut draw, &stops, true), Some(4));
    assert_eq!(Backdrop::cut(&mut [page, composer], &[0, 1], true), None);
}

#[test]
fn bookmark_and_rail_share_one_unbroken_lens() {
    fn rail(_: &State, _: &mut Cx<State>) -> El {
        el().size(160.0, 110.0)
            .fill(rgb(0x101828))
            .child(slot(
                el().absolute(12.0, 8.0).size(48.0, 94.0).radius(12.0),
                BOOKMARK_RAIL,
                Weight::Pill,
                0.0,
            ))
            .child(
                el().absolute(42.0, 39.0)
                    .size(82.0, 32.0)
                    .radius(12.0)
                    .mark(BOOKMARK_TAB)
                    .fill(rgb(0xff0000)),
            )
            // A later row is still retracting while the pointer moves back up.
            .child(
                el().absolute(42.0, 71.0)
                    .size(24.0, 32.0)
                    .radius(12.0)
                    .mark(BOOKMARK_TAB)
                    .fill(rgb(0xff0000)),
            )
    }
    let gpu = Gpu::headless();
    for scale in [1, 2] {
        let frame = render(&gpu, &mut Liquid::default(), rail, true, scale as f32);
        let sample = |x, y| pixel(&frame, 160 * scale, x * scale, y * scale)[1];
        let inside = sample(34, 55);
        // A second card paints its red fallback or a vertical rim at x=60.
        for x in 46..105 {
            assert!(
                inside.abs_diff(sample(x, 55)) < 16,
                "seam at {x} on {scale}x"
            );
        }
        assert!(
            inside > sample(100, 15) + 20,
            "only the active row should extend"
        );
    }
}

#[test]
fn glass_without_backdrop_falls_back_to_light_sheet_instead_of_dark_charcoal() {
    const SIZE: (u32, u32) = (240, 160);
    let gpu = Gpu::headless();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    fn menu(_: &State, _: &mut Cx<State>) -> El {
        el().size(SIZE.0 as f32, SIZE.1 as f32)
            .fill(rgb(0xf4f3ef))
            .child(page_probe())
            .child(slot(
                el().absolute(30.0, 20.0).size(180.0, 120.0).radius(12.0),
                10,
                Weight::Sheet,
                0.3,
            ))
    }
    let mut rt = Runtime::new(
        State::default(),
        menu,
        (SIZE.0 as f32, SIZE.1 as f32),
        Env::new(false, 1.0),
    );
    rt.set_srgb_blend(true);
    rt.frame(0.0);
    // Simulate a pass where `EffectPhase::Backdrop` never runs (no backdrop copy).
    for inst in &mut rt.instances {
        if is_slot(inst) {
            inst.params[0] = 0.0;
        }
    }
    let target = Offscreen::with_format(&gpu.device, SIZE.0, SIZE.1, format);
    let mut renderer = Renderer::new(&gpu.device, format);
    renderer.set_srgb_blend(true);
    let mut liquid = Liquid::default();
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    liquid.render(&mut Frame {
        device: &gpu.device,
        queue: &gpu.queue,
        encoder: &mut encoder,
        target: &target.view,
        format,
        size: SIZE,
        dt: 0.0,
        update_ms: 0.0,
        rt: &mut rt,
        ui: &mut renderer,
    });
    target.copy(&mut encoder);
    gpu.queue.submit([encoder.finish()]);
    let bytes = target.read(&gpu.device);
    let center = pixel(&bytes, SIZE.0 as usize, 120, 80);
    assert!(
        center[0] > 215 && center[1] > 215 && center[2] > 210,
        "missing backdrop must render a light readable sheet, not dark charcoal: {center:?}"
    );
}

#[test]
fn stationary_sheet_keeps_pixels_but_tracks_live_images_and_foreground() {
    thread_local! { static IMAGE: rune::Pixels = rune::Pixels::new(); }
    fn sheet(s: &State, _: &mut Cx<State>) -> El {
        let page = el()
            .size(160., 110.)
            .fill(rgb(0xeff0f4))
            .child(page_probe())
            .child(IMAGE.with(|p| el().absolute(0., 0.).size(80., 80.).pixels(p)))
            .child(slot(
                el().absolute(90., 0.).size(45., 50.),
                3,
                Weight::Pill,
                1.,
            ));
        if s.composer.text == "closed" {
            return page;
        }
        page.child(el().absolute(0., 0.).size(160., 110.).backdrop_blur(4.))
            .child(page_probe())
            .child(slot(
                el().absolute(50., 30.).size(100., 70.),
                2,
                Weight::Sheet,
                1.,
            ))
            .child(
                el().absolute(100., 90.)
                    .size(10., 10.)
                    .fill(if s.composer.text.is_empty() {
                        rgb(0xff0000)
                    } else {
                        rgb(0x0000ff)
                    }),
            )
    }
    let gpu = Gpu::headless();
    let mut rt = Runtime::new(State::default(), sheet, (160., 110.), Env::new(false, 1.));
    rt.set_srgb_blend(true);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut ui = Renderer::new(&gpu.device, format);
    ui.set_srgb_blend(true);
    let mut liquid = Liquid::default();
    let mut frame = |liquid: &mut Liquid, value: &str| {
        rt.update(|s, _| s.composer.text = value.into());
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        draw_frame(&gpu, &mut ui, liquid, &mut rt)
    };
    IMAGE.with(|p| p.set(16, 16, [255, 0, 0, 255].repeat(256)));
    let first = frame(&mut liquid, "");
    assert_eq!(first, frame(&mut liquid, ""));
    let kept = liquid
        .backdrop
        .as_ref()
        .unwrap()
        .pixels()
        .unwrap()
        .0
        .clone();
    let changed = frame(&mut liquid, "blue");
    assert_ne!(pixel(&changed, 160, 105, 95), pixel(&first, 160, 105, 95));
    assert_eq!(changed, frame(&mut Liquid::default(), "blue"));
    IMAGE.with(|p| p.set(16, 16, [0, 255, 0, 255].repeat(256)));
    let updated = frame(&mut liquid, "blue");
    assert_ne!(pixel(&updated, 160, 10, 10), pixel(&changed, 160, 10, 10));
    assert!(liquid.backdrop.as_ref().unwrap().pixels().is_none());
    assert_eq!(updated, frame(&mut Liquid::default(), "blue"));
    assert_eq!(updated, frame(&mut liquid, "blue"));
    assert_eq!(&kept, liquid.backdrop.as_ref().unwrap().pixels().unwrap().0);
    assert_eq!(updated, frame(&mut liquid, "blue"));
    frame(&mut liquid, "closed");
    assert!(liquid.backdrop.is_none());
}

fn draw_frame(
    gpu: &Gpu,
    ui: &mut Renderer,
    liquid: &mut Liquid,
    rt: &mut Runtime<State>,
) -> Vec<u8> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let (w, h) = rt.viewport();
    let size = (w as u32, h as u32);
    ui.set_spatial_nodes(rt.spatial_nodes());
    ui.upload_images(&gpu.device, &gpu.queue, &mut rt.images);
    // A new drawable each frame catches accidental dependence on old surface pixels.
    let target = Offscreen::with_format(&gpu.device, size.0, size.1, format);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    liquid.render(&mut Frame {
        device: &gpu.device,
        queue: &gpu.queue,
        encoder: &mut encoder,
        target: &target.view,
        format,
        size,
        dt: 0.,
        update_ms: 0.,
        rt,
        ui,
    });
    target.copy(&mut encoder);
    gpu.queue.submit([encoder.finish()]);
    target.read(&gpu.device)
}

#[test]
fn scrolling_reuses_only_the_pane_and_refreshes_live_light() {
    let gpu = Gpu::headless();
    let mut state = State {
        fixture: true,
        ..State::default()
    };
    crate::fixtures::animated_long_chat(&mut state);
    state.glass_mode = "flow".into();
    state.colour_theme = "#c63535".into();
    state.chat_ui_fingerprint = Some((1, 1));
    let mut rt = Runtime::new(
        state,
        crate::fixtures::window,
        (1180., 800.),
        Env::new(false, 1.),
    );
    let mut ui = Renderer::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
    rt.track_marks = true;
    rt.set_srgb_blend(true);
    ui.set_srgb_blend(true);
    rt.frame(0.);
    rt.settle_all();
    rt.frame(0.);
    let (x, y) = rt.find("chat-scroll").unwrap();
    // Settle the animated jump-to-latest button before comparing pane pixels.
    for _ in 0..96 {
        rt.wheel(x, y, 40.);
        rt.frame(1. / 120.);
    }
    let mut liquid = Liquid::default();
    let mut reference = Liquid::default();
    let mut hits = 0;
    let mut previous = None;
    let mut first_corner = None;
    for step in 0..6 {
        // Advance the light while the same pane stays mounted.
        let time = if step < 3 { 0. } else { 9. };
        rt.update_if(|s, tx| crate::view::poll_motion(s, time, tx));
        rt.wheel(x, y, 40.);
        rt.frame(1. / 120.);
        assert!(rt.core().scrolling());
        let actual = draw_frame(&gpu, &mut ui, &mut liquid, &mut rt);
        reference.backdrop = None;
        let fresh = draw_frame(&gpu, &mut ui, &mut reference, &mut rt);
        if actual != fresh {
            // Only the translucent rail can round differently when the
            // first blur pass moves. Require exact pixels outside it.
            let [x, y, w, h] = rt
                .instances
                .iter()
                .find(|i| is_slot(i) && surface_id(mark_of(i)) == BOOKMARK_RAIL)
                .expect("expected a bookmark rail")
                .rect;
            for (n, (&a, &b)) in actual
                .iter()
                .zip(&fresh)
                .enumerate()
                .filter(|(_, (a, b))| a != b)
            {
                let px = (n / 4 % 1180) as f32;
                let py = (n / 4 / 1180) as f32;
                assert!(
                    n % 4 != 3
                        && a.abs_diff(b) == 1
                        && (x.floor()..(x + w).ceil()).contains(&px)
                        && (y.floor()..(y + h).ceil()).contains(&py),
                    "step {step} pixel {px},{py}: {a} vs {b}"
                );
            }
        }
        if liquid
            .backdrop
            .as_ref()
            .is_some_and(|b| b.pixels().is_some())
        {
            hits += 1;
        }
        assert!(previous.as_ref() != Some(&actual), "chat did not move");
        let corner = pixel(&actual, 1180, 1, 1).to_vec();
        if step == 0 {
            first_corner = Some(corner);
        } else if step >= 3 {
            assert_ne!(first_corner, Some(corner));
        }
        previous = Some(actual);
    }
    assert!(hits >= 3, "only {hits} frames used the pane");
}
