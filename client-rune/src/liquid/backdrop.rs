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
    blitter: Option<BackdropBlit>,
}

impl Backdrop {
    // Prefer the shaded background under a modal. Otherwise keep the page
    // behind the composer while the user types. Neither cut splits a layer.
    pub(super) fn cut(instances: &mut [Instance]) -> Option<u32> {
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
        composer.map(|n| n as u32)
    }

    pub(super) fn prepare(
        saved: &mut Option<Self>,
        f: &Frame<'_, State>,
        prefix: &[Instance],
        paint: &Paint,
    ) -> bool {
        let tex = f.target.texture();
        let Some(resources) = f.ui.prefix_resources(prefix.len() as u32).filter(|_| {
            !prefix.is_empty()
                && matches!(
                    f.format,
                    TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm
                )
                && tex.format() == f.format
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
            previous.pixels = None;
            if previous.inputs.format != inputs.format {
                previous.blitter = None;
            }
            previous.inputs = inputs;
            previous.prefix.clear();
            previous.prefix.extend_from_slice(prefix);
        } else {
            *saved = Some(Self {
                inputs,
                prefix: prefix.to_vec(),
                pixels: None,
                blitter: None,
            });
        }
        false
    }

    // Only allocate after the prefix has repeated. A scrolling background
    // therefore never needs an extra full-window texture or copy.
    pub(super) fn capture(
        &mut self,
        device: &wgpu::Device,
        enc: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
    ) {
        let from = target.texture();
        let kept = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("stationary background"),
            size: from.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: from.format(),
            usage: Usage::TEXTURE_BINDING | Usage::COPY_DST | Usage::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = kept.create_view(&Default::default());
        let blitter = self
            .blitter
            .get_or_insert_with(|| BackdropBlit::new(device, from.format()));
        if from.usage().contains(Usage::TEXTURE_BINDING) {
            // Keep the copy on Metal's render path, as Rune does for its backdrop.
            copy(blitter, enc, target, &view);
        } else {
            enc.copy_texture_to_texture(from.as_image_copy(), kept.as_image_copy(), from.size());
        }
        self.pixels = Some(view);
    }

    pub(super) fn pixels(&self) -> Option<(&wgpu::TextureView, &BackdropBlit)> {
        self.pixels.as_ref().zip(self.blitter.as_ref())
    }
}
