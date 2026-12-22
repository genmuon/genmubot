//! Retain at most one stationary background per window. A live video, an effect in
//! an isolated layer, or any change to the inputs goes through the normal full draw.
use super::*;
use rune::render::{KIND_LAYER, KIND_LAYER_END};
use rune_render_core::pass::blit::{BackdropBlit, plan_copy};
use wgpu::{TextureFormat, TextureUsages as Usage};

pub(super) fn copy(
    blitter: &BackdropBlit,
    enc: &mut wgpu::CommandEncoder,
    source: &wgpu::TextureView,
    target: &wgpu::TextureView,
) {
    let src = source.texture();
    let size = [src.width(), src.height()];
    let plan = plan_copy(None, [0.0; 2], size, [0; 2], size);
    blitter.encode(
        enc,
        src,
        src.format(),
        target,
        size,
        false,
        plan,
        [0.0; 2],
        size,
        [0; 2],
    );
}

#[derive(PartialEq)]
struct Inputs {
    resources: (u64, u64, bool),
    size: (u32, u32),
    format: TextureFormat,
    clear: [f32; 4],
    fade: [f32; 2],
    srgb: bool,
    dark: bool,
    tint: f32,
}

pub(super) struct Backdrop {
    inputs: Inputs,
    prefix: Vec<Instance>,
    pixels: Option<wgpu::TextureView>,
    valid: bool,
    blitter: Option<BackdropBlit>,
}

impl Backdrop {
    // The page probe and first lens write into the same Rune backdrop. A single
    // full copy at the lens gives identical pixels if the only intervening paint
    // is already inside the lens's copy window. Keep separate passes for layers.
    pub(super) fn join_page(instances: &mut [Instance], stops: &[u32]) {
        let &[page, lens, ..] = stops else { return };
        let (page, lens) = (page as usize, lens as usize);
        let slot = &instances[lens];
        let reach = slot.params[0] - 1.0;
        if mark_of(&instances[page]) != PAGE
            || instances[page].params[0] != 1.0
            || !is_slot(slot)
            || reach <= 0.0
            || instances[..page].iter().any(|i| i.params[1] == KIND_LAYER)
        {
            return;
        }
        let [x, y, w, h] = slot.rect;
        if instances[page + 1..lens].iter().all(|i| {
            i.params[1] == rune::render::KIND_SHADOW
                && i.quad_bounds().is_some_and(|[l, t, r, b]| {
                    l >= x - reach && t >= y - reach && r <= x + w + reach && b <= y + h + reach
                })
        }) {
            instances[page].params[0] = 0.0;
            instances[lens].params[0] = 1.0;
        }
    }

    // Prefer the shaded background under a modal. Keep the page behind the
    // composer while typing, or just the first pane while scrolling.
    pub(super) fn cut(instances: &mut [Instance], stops: &[u32], scrolling: bool) -> Option<u32> {
        let mut depth = 0;
        let mut page = None;
        let mut composer = None;
        let mut shade = None;
        for (n, i) in instances.iter().enumerate() {
            match i.params[1] {
                KIND_LAYER => depth += 1,
                KIND_LAYER_END => depth -= 1,
                KIND_EFFECT if depth != 0 || mark_of(i) & PREFIX == 0 => return None,
                KIND_EFFECT if mark_of(i) == PAGE => {
                    if let Some(first) = page {
                        shade = Some((first, n));
                    }
                    page = Some(n);
                }
                KIND_EFFECT if mark_of(i) & 3 == 3 => composer = Some(n),
                _ => {}
            }
        }
        if let Some((first, last)) = shade {
            // No fading layer needs the earlier probe. The second full-window
            // copy overwrites the first in Rune's single pooled backdrop.
            instances[first].params[0] = 0.0;
            return Some(last as u32);
        }
        if scrolling {
            // The Bot pane lens precedes both its live rows and the moving chat.
            // Keep only the wallpaper, shadows and lens, never the text under the composer.
            let &[first, lens, ..] = stops else {
                return None;
            };
            let panel = &instances[lens as usize];
            return (page == Some(first as usize)
                && is_slot(panel)
                && surface_id(mark_of(panel)) == 1)
                .then_some(lens + 1);
        }
        composer.map(|n| n as u32)
    }

    pub(super) fn prepare(
        saved: &mut Option<Self>,
        f: &Frame<'_, State>,
        prefix: &[Instance],
        paint: &Paint,
    ) -> bool {
        if prefix.is_empty() {
            // Motion invalidates the contents, not the allocation. Never replay a
            // snapshot across a scroll, even if the old prefix returns unchanged.
            if let Some(previous) = saved
                && f.rt.core().scrolling()
                && previous.inputs.size == f.size
                && previous.inputs.format == f.format
            {
                previous.prefix.clear();
                previous.valid = false;
            } else {
                *saved = None;
            }
            return false;
        }
        let tex = f.target.texture();
        let Some(resources) = f.ui.prefix_resources(prefix.len() as u32).filter(|_| {
            matches!(
                f.format,
                TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm
            ) && tex.format() == f.format
                && (tex.width(), tex.height()) == f.size
                && f.rt.surfaces.is_empty()
        }) else {
            *saved = None;
            return false;
        };
        let inputs = Inputs {
            resources,
            size: f.size,
            format: f.format,
            clear: f.rt.clear_color(),
            fade: f.fade_stops(),
            srgb: f.srgb_blend(),
            dark: paint.dark,
            tint: paint.tint,
        };
        if let Some(previous) = saved {
            if previous.inputs == inputs
                && bytemuck::cast_slice::<_, u8>(&previous.prefix)
                    == bytemuck::cast_slice::<_, u8>(prefix)
            {
                return true;
            }
            previous.valid = false;
            if previous.inputs.size != inputs.size || previous.inputs.format != inputs.format {
                previous.pixels = None;
            }
            if previous.inputs.format != inputs.format {
                previous.blitter = None;
            }
            previous.inputs = inputs;
            previous.prefix.clear();
            previous.prefix.extend_from_slice(prefix);
            // A lighting tick changes the pane once every several scroll frames.
            // Refresh an existing target on that tick to avoid drawing it again
            // on the very next frame. Moving modal contents still have to settle.
            return previous.pixels.is_some()
                && f.rt.core().scrolling()
                && prefix.last().is_some_and(is_slot);
        }
        *saved = Some(Self {
            inputs,
            prefix: prefix.to_vec(),
            pixels: None,
            valid: false,
            blitter: None,
        });
        false
    }

    // Render a repeated prefix directly into its retained target. Repaint it in
    // place after an input change, including transitions between scrolling and typing.
    pub(super) fn target(
        &mut self,
        device: &wgpu::Device,
        from: &wgpu::Texture,
    ) -> (&wgpu::TextureView, &BackdropBlit) {
        let blitter = self
            .blitter
            .get_or_insert_with(|| BackdropBlit::new(device, from.format()));
        let view = self.pixels.get_or_insert_with(|| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("stationary background"),
                    size: from.size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: from.format(),
                    usage: Usage::TEXTURE_BINDING | Usage::COPY_SRC | Usage::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        });
        self.valid = true;
        (view, blitter)
    }

    pub(super) fn pixels(&self) -> Option<(&wgpu::TextureView, &BackdropBlit)> {
        self.pixels
            .as_ref()
            .zip(self.blitter.as_ref())
            .filter(|_| self.valid)
    }
}
