#[test]
#[ignore = "run through scripts/compare-rune.py"]
fn compare_rune_offscreen() {
    use crate::fixtures;
    use std::time::Instant;
    let gpu = Gpu::headless();
    let spec = crate::app_spec::workbench(|_, _, _| false);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    for (name, glass, scroll) in [
        ("flow-scroll", "flow", true),
        ("flow-lit-scroll", "flow", true),
        ("solid-scroll", "solid", true),
        ("clay-scroll", "clay", true),
        ("flow-input", "flow", false),
    ] {
        let mut state = State {
            fixture: true,
            ..State::default()
        };
        let lit = name == "flow-lit-scroll";
        if scroll {
            if lit {
                fixtures::animated_long_chat(&mut state);
                state.colour_theme = "#c63535".into();
            } else {
                fixtures::long_chat(&mut state);
            }
            state.chat_ui_fingerprint = Some((1, 1));
        } else {
            fixtures::chat(&mut state);
        }
        state.glass_mode = glass.to_string();
        let size = (1920u32, 1200u32);
        crate::app_spec::register_title_font(&state.language);
        let mut rt = Runtime::new(state, fixtures::window, (1280., 800.), Env::new(false, 1.5));
        for &font in spec.fonts {
            rt.add_static_font(font);
        }
        rt.set_font_families(spec.families.0, spec.families.1);
        rt.set_srgb_blend(true);
        rt.track_marks = true;
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find("chat-scroll").unwrap();
        let visible_messages = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .filter(|e| e.visible[3] > 0.0)
                .filter_map(|e| e.key)
                .filter(|key| key.starts_with("message-fixture-"))
                .collect::<Vec<_>>()
        };
        let mut initial = Vec::new();
        let input = rt.state.composer.text.clone();
        let mut ui = Renderer::new(&gpu.device, format);
        ui.set_srgb_blend(true);
        let target = Offscreen::with_format(&gpu.device, size.0, size.1, format);
        let mut liquid = Liquid::default();
        let mut rows = Vec::new();
        let mut previous = None;
        let mut changes = 0;
        for step in 0..144 {
            let start = Instant::now();
            if scroll {
                rt.wheel(x, y, 40.0);
            } else {
                rt.update(|s, _| {
                    if step % 2 == 0 {
                        s.composer.text.push('a');
                    } else {
                        s.composer.text.pop();
                    }
                });
            }
            if lit {
                rt.update_if(|s, tx| crate::view::poll_motion(s, step as f64 / 120., tx));
            }
            rt.frame(1. / 120.);
            let cpu = start.elapsed().as_secs_f64() * 1e3;
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            ui.set_spatial_nodes(rt.spatial_nodes());
            liquid.render(&mut Frame {
                device: &gpu.device,
                queue: &gpu.queue,
                encoder: &mut encoder,
                target: &target.view,
                format,
                size,
                dt: 1. / 120.,
                update_ms: 0.,
                rt: &mut rt,
                ui: &mut ui,
            });
            target.copy(&mut encoder);
            gpu.queue.submit([encoder.finish()]);
            let submit = start.elapsed().as_secs_f64() * 1e3;
            let bytes = target.read(&gpu.device);
            let total = start.elapsed().as_secs_f64() * 1e3;
            assert_eq!(bytes.len(), size.0 as usize * size.1 as usize * 4);
            if step >= 24 {
                rows.push((cpu, submit, total));
                if step == 24 && scroll {
                    initial = visible_messages(&rt);
                    assert!(!initial.is_empty());
                }
                if !scroll {
                    assert_eq!(
                        rt.state.composer.text.len(),
                        input.len() + usize::from(step % 2 == 0)
                    );
                }
                // Ignore animation in surrounding widgets. The offscreen target uses 1.5x.
                let viewport = if scroll {
                    "chat-scroll"
                } else {
                    "composer-input/scroll"
                };
                let rect = rt.presented(viewport).unwrap().0;
                let [x, y, w, h] = rect.map(|v| (v.max(0.0) * 1.5) as usize);
                let stride = size.0 as usize * 4;
                let sample: Vec<u8> = bytes
                    .chunks_exact(stride)
                    .skip(y)
                    .take(h)
                    .step_by(3)
                    .flat_map(|line| {
                        line.iter()
                            .skip(x * 4)
                            .take(w * 4)
                            .step_by(if scroll { 113 } else { 17 })
                            .copied()
                    })
                    .collect();
                if previous.as_ref().is_some_and(|prev| prev != &sample) {
                    changes += 1;
                }
                previous = Some(sample);
            }
        }
        let n = rt.elements().len();
        println!(
            "verified,{name},{n},{},{},{}",
            changes,
            liquid.fx.is_some(),
            rt.state.chat_away
        );
        assert!(n > 0 && changes >= 110);
        if glass == "flow" {
            assert!(liquid.fx.is_some());
        }
        if scroll {
            assert!(rt.state.chat_away);
            assert_ne!(initial, visible_messages(&rt));
        }
        for (i, (cpu, submit, total)) in rows.iter().enumerate() {
            println!("real,{name},{i},{cpu:.6},{submit:.6},{total:.6}");
        }
    }
}
