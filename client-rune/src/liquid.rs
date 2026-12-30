//! Liquid glass: rune-fx's lens at every glass slot. The whole face is one curved, frosted sheet
//! that bends and blurs what lies behind it, so every glass piece reads as the same material; dark
//! glass dims it so white text reads, light glass lays a thin milk under dark text.
//! Solid and Clay use ordinary surfaces outside the short startup wave.
use crate::model::State;
use rune::{
    Compositor, El, Frame,
    compose::DeviceKey,
    render::{EffectPhase, Instance, KIND_EFFECT, KIND_RADIAL, KIND_RECT},
    wgpu,
};
use rune_fx::{Fx, FxOptions, FxRenderer, FxSlot, LensParams, Shape};

mod backdrop;
use backdrop::Backdrop;

#[path = "liquid/paint.rs"]
mod paint;

#[cfg(test)]
#[path = "liquid/tests.rs"]
mod tests;

// Reserve the high bit for liquid slots and the low two bits for lens weight.
const PREFIX: u32 = 0x8000_0000;
const PAGE: u32 = u32::MAX;
pub(crate) const RIPPLE: u32 = PAGE - 1;
// A capture only, never a glass surface (no PREFIX).
const STARTUP: u32 = 0x424F_5400;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weight {
    // Fixed panels are opaque; keep the old profile only for the refraction tests.
    #[cfg(test)]
    Panel,
    Pill,
    Sheet,
    Composer,
}

/// IDs must be stable and unique among mounted/outgoing surfaces. The last ID is reserved
/// for the page probe.
fn mark(id: u32, weight: Weight) -> u32 {
    assert!(id < surface_id(PAGE), "liquid surface id out of range");
    PREFIX
        | (id << 2)
        | match weight {
            #[cfg(test)]
            Weight::Panel => 0,
            Weight::Pill => 1,
            Weight::Sheet => 2,
            Weight::Composer => 3,
        }
}

/// Points past a glass slot that its lens reads of the page: the frost blur's reach at full frost
/// (an 18pt sigma, up to half again as wide where the pyramid crossfades levels), with room for
/// the filters' edge taps. The lens itself only bends inwards. Each glass then copies that much
/// of the frame instead of all of it, which on a 4K screen is a whole frame's pixels per glass.
const BACKDROP_REACH: f32 = 96.0;
pub(crate) const BOOKMARK_RAIL: u32 = 199;
pub(crate) const BOOKMARK_TAB: u32 = 0x5441_4200;

/// An optical background slot. Add children afterwards; do not put an ordinary blur/fill
/// in front of it. Negative radius follows the final element's top-right corner, as web does.
pub fn slot(e: El, id: u32, weight: Weight, tint: f32) -> El {
    let bezel = match weight {
        #[cfg(test)]
        Weight::Panel => 20.0,
        Weight::Pill => 11.0,
        Weight::Sheet => 14.0,
        Weight::Composer => 12.0,
    };
    e.effect(mark(id, weight))
        .effect_backdrop(true)
        .effect_backdrop_reach(BACKDROP_REACH)
        .effect_data([-1.0, bezel, 0.0, tint])
}

/// Marks where the page is complete: the slot draws nothing, but the backdrop it is handed
/// becomes the page that glass still fading in (drawn in its own layer) refracts. One follows
/// the wallpaper, so every frame has a page even when all its glass is fading in (the window
/// after its start screen); a sheet adds one after its shade.
pub fn page_probe() -> El {
    rune::el()
        .absolute(0.0, 0.0)
        .size(1.0, 1.0)
        .effect(PAGE)
        .effect_backdrop(true)
        // A new element fades in by default, and a faded slot is drawn in its own layer.
        .transition(rune::Transition::none())
        .a11y_hidden()
}

pub(crate) fn startup_probe() -> El {
    page_probe().effect(STARTUP).inert()
}

fn mark_of(i: &Instance) -> u32 {
    (i.border[0] as u32) | ((i.border[1] as u32) << 16)
}

fn surface_id(mark: u32) -> u32 {
    (mark & !PREFIX) >> 2
}

fn is_slot(i: &Instance) -> bool {
    if i.params[1] != KIND_EFFECT {
        return false;
    }
    let mark = mark_of(i);
    mark & PREFIX != 0 && mark != PAGE
}

/// How much of the usual milk (light) or dimming (dark) clear glass keeps, and its frost.
const CLEAR: f32 = 0.45;
const CLEAR_FROST: f32 = 0.3;

/// The deepest a clear lens bends, in pt: the composer's own (about 80pt tall).
const MAX_DEPTH: f32 = 24.0;

/// The opacity a new profile starts with, as a share: where the glass is the usual frosted sheet.
const USUAL: f32 = 0.3;

/// The glass opacity setting (0..1) as `from` at clear, `usual` at the default and `to` at
/// opaque. Glass that is seen through shows what is behind it in focus, so below the default
/// the frost thins with the milk; above it the milk closes over the lens.
fn opacity(tint: f32, from: f32, usual: f32, to: f32) -> f32 {
    if tint < USUAL {
        from + (usual - from) * (tint / USUAL).max(0.0)
    } else {
        usual + (to - usual) * ((tint - USUAL) / (1.0 - USUAL)).min(1.0)
    }
}

/// The lens for one slot of `size` pt. `tint` is the glass opacity setting (0..1); `clear` glass
/// (`theme::clear`) blurs and dims less.
fn lens(tint: f32, dark: bool, clear: bool, size: [f32; 2]) -> LensParams {
    // The bevel reaches the middle, so the whole face is curved, not a flat sheet with a bent
    // edge (which reads as a ring). The vendored lens bends along a smoothed depth, so a long
    // panel shows no fold where its edges meet.
    let bevel = 0.5 * size[0].min(size[1]);
    LensParams {
        bevel,
        // As deep as the composer's at most: a menu or card several times its height would
        // otherwise bend as deep again, magnifying and splitting the text behind it.
        depth: (bevel * 0.6).min(MAX_DEPTH),
        magnification: 1.12,
        // Frosted: it blurs what is behind and splits no colour, so text on it reads.
        dispersion: 0.0,
        // A trace stays at clear, so words passing under a key do not read as its own.
        frost: if clear { CLEAR_FROST } else { 0.7 } * opacity(tint, 0.12, 1.0, 1.0),
        shadow: 0.0,
        rim: rim(dark),
        // Light from the upper left, so only that corner and its opposite catch it.
        light_angle: -2.36,
        // Dark glass dims what it shows, as iOS's clear glass does, so white text needs no milk.
        tint_amount: if dark {
            // Clear dark glass still dims: white text over a bright picture has nothing else.
            opacity(tint, 0.42, 0.715, 1.0) * if clear { CLEAR } else { 1.0 }
        } else {
            0.0
        },
        ..Default::default()
    }
}

/// How bright the light catching the glass's edge is. On dark glass the same white glints
/// and pulls the eye off what the glass holds, so there it is only a hint of an edge.
fn rim(dark: bool) -> f32 {
    if dark { 0.45 } else { 1.0 }
}

/// The glass a held tab lifts into (`view::lens`): clear, no milk or frost, deep enough to
/// magnify the tabs under it, and its edge splits light into a thin rainbow.
fn drop(dark: bool, size: [f32; 2], column: bool) -> LensParams {
    // Keep the bend within a page's padding. Scaling a full sidebar row
    // around its centre would pull the leading glyph into the curved rim.
    let bevel = size[0].min(size[1]) * if column { 0.2 } else { 0.5 };
    LensParams {
        bevel,
        depth: (bevel * 0.5).min(MAX_DEPTH),
        magnification: if column { 1.0 } else { 1.08 },
        dispersion: 0.12,
        frost: 0.0,
        shadow: 0.0,
        rim: rim(dark),
        light_angle: -2.36,
        ..Default::default()
    }
}

/// The paper-white body above a lens. Dark glass dims the backdrop in the lens itself, and a
/// thin veil then lifts it off the page.
fn milk(tint: f32, dark: bool) -> f32 {
    if dark {
        opacity(tint, 0.03, 0.12, 0.8)
    } else {
        opacity(tint, 0.05, 0.38, 0.92)
    }
}

/// What the frame paints over each glass slot, under its content.
struct Paint {
    neutral: rune::Color,
    /// Opaque theme sheet used when a slot cannot sample a backdrop.
    sheet: rune::Color,
    srgb: bool,
    tint: f32,
    dark: bool,
    /// The flow colours (Glass.css --liquid-tint), none where the glass cannot be drawn.
    colors: Option<[rune::Color; 2]>,
    /// What dark glass multiplies the page by.
    dim: rune::Color,
    accent: rune::Color,
}

impl Paint {
    fn dimmed(&self, mut glass: LensParams) -> LensParams {
        if self.dark {
            glass.tint = rune_fx::Rgb([self.dim.r, self.dim.g, self.dim.b]);
        }
        glass
    }

    /// Let the lens shade the whole silhouette. A rectangular veil, inset or
    /// shadow over either half would draw a seam through the extended label.
    fn rail_lens(
        &self,
        mut glass: LensParams,
        rail: &Instance,
        tab: Option<&Instance>,
    ) -> LensParams {
        let k = rail.params[3];
        let [left, top, width, height] = rail.rect;
        glass.second = tab.and_then(|arm| {
            let [x, y, w, h] = arm.rect;
            let start = y.max(top);
            // The preview grows past the rail, even from the final row.
            let end = y + h;
            let tip = x + w;
            let x = x.max(left + width - crate::view::island_dock::TAB_OVERLAP * k);
            let reach = (tip - left - width) / k;
            // The first and last tabs have only a few points to blend into.
            // Ease out the join as the tip disappears into the rail.
            let margin = (start - top).min((top + height - end).abs()) / k;
            glass.union_k = 13.0_f32.min(margin + 2.0).min(reach * 1.25);
            (end > start && reach > 0.0).then(|| {
                Shape::rounded(
                    x / k,
                    start / k,
                    (tip - x) / k,
                    (end - start) / k,
                    arm.radii[1] / k,
                )
            })
        });
        glass.rim *= 0.65;
        glass.shadow = if self.dark { 0.28 } else { 0.16 };
        if !self.dark {
            glass.tint = rune_fx::Rgb([self.sheet.r, self.sheet.g, self.sheet.b]);
            glass.veil = milk(self.tint, false);
        }
        glass
    }

    fn premul(&self, color: rune::Color, alpha: f32) -> [f32; 4] {
        if self.srgb {
            color.premul_srgb(alpha)
        } else {
            color.premul(alpha)
        }
    }

    /// The milk, the colour wash and, under the pointer, the accent edge, in paint order.
    fn over(
        &self,
        slot: &Instance,
        edge: [f32; 2],
        opaque_fallback: bool,
        out: &mut Vec<Instance>,
    ) {
        let k = slot.params[3].max(0.01);
        let base = Instance {
            border: [0.0; 4],
            params: [0.0, KIND_RECT, 0.0, 1.0],
            uv: [0.0; 4],
            ..*slot
        };
        // The milk covers the whole sheet, bezel included, as iOS's material does: clearing
        // the bezel showed the lens's refraction band as a ring around every panel.
        let [x, _, w, h] = slot.rect;
        let id = surface_id(mark_of(slot));
        let menu = matches!(id, 9 | 10 | 12 | 128 | 132);
        let (color, alpha) = if opaque_fallback {
            (self.sheet, 1.0)
        } else if menu {
            // Menu and hover text sits on top of other text. Keep the glass edge but
            // veil the content underneath, as on the detached widget's status strip.
            (self.neutral, crate::theme::overlay_opacity(self.tint))
        } else {
            let strength = if crate::theme::clear(id) { CLEAR } else { 1.0 };
            (self.neutral, milk(self.tint, self.dark) * strength)
        };
        out.push(Instance {
            fill: self.premul(color, alpha),
            ..base
        });
        let gradient = |fill: [f32; 4], uv: [f32; 4], t1: f32| Instance {
            fill,
            border: [0.0; 4],
            params: [0.0, KIND_RADIAL, 0.0, t1],
            uv,
            ..base
        };
        // A menu is a short list to choose from: one colour, so nothing competes with its rows.
        if let Some([a, b]) = self.colors.filter(|_| !menu && !crate::theme::clear(id)) {
            // Light caught in two corners, the middle left clear: spread over the whole sheet a
            // colour hides the glass and reads as painted card.
            // Clear glass has little to catch it on.
            let caught = opacity(self.tint, 0.35, 1.0, 1.0);
            let (near, far) = if self.dark {
                (0.22 * caught, 0.16 * caught)
            } else {
                (0.30 * caught, 0.24 * caught)
            };
            let reach = [w * 1.2, h * 0.7];
            out.push(gradient(
                self.premul(a, near),
                [0.0, 0.0, reach[0], reach[1]],
                0.8,
            ));
            out.push(gradient(
                self.premul(b, far),
                [w, h, reach[0], reach[1]],
                0.8,
            ));
        }
        // Glass.css: the module under the pointer draws a 1pt accent edge (0.35)
        // whose light runs left to right, one loop in six seconds.
        let [phase, shown] = edge;
        if shown > 0.0 {
            let alpha = 0.35 * shown;
            let ring = |color: [f32; 4]| Instance {
                fill: [0.0; 4],
                border: color,
                params: [k, KIND_RECT, 0.0, 1.0],
                ..base
            };
            out.push(ring(self.premul(self.accent, alpha)));
            let light = crate::theme::mix_oklab(self.accent, rune::Color::WHITE, 0.7);
            let peak = x + (phase * 2.0 - 0.5) * w;
            const STRIPS: usize = 8;
            let step = 2.0 * w / STRIPS as f32;
            for n in 0..STRIPS {
                let from = peak - w + n as f32 * step;
                let lit = 1.0 - ((from + step * 0.5 - peak).abs() / w).min(1.0);
                let [cx0, cy0, cx1, cy1] = slot.clip;
                let (x0, x1) = (from.max(cx0), (from + step).min(cx1));
                if x1 <= x0 || lit <= 0.0 {
                    continue;
                }
                out.push(Instance {
                    clip: [x0, cy0, x1, cy1],
                    fade: [0; 4],
                    ..ring(self.premul(light, alpha * lit))
                });
            }
        }
    }
}

/// Whether Rune can snapshot `tex` into a backdrop texture for frosted glass.
/// Targets lacking `COPY_SRC` (or `TEXTURE_BINDING` on Apple Metal's blit path) skip
/// `EffectPhase::Backdrop`; running `FxRenderer::draw_layer_in` without a blurred backdrop
/// samples its 1×1 transparent-black dummy texture and turns every frosted glass dark charcoal.
fn target_supports_backdrop(tex: &wgpu::Texture) -> bool {
    // Apple can also sample the target directly; elsewhere it must be copyable.
    let readable = if cfg!(target_vendor = "apple") {
        wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING
    } else {
        wgpu::TextureUsages::COPY_SRC
    };
    tex.usage().intersects(readable)
}

// Both a fading sheet and the startup reveal need pixels from before the
// renderer overwrites a shared backdrop. Reuse a matching sheet allocation.
fn copy_for_effect(
    device: &wgpu::Device,
    enc: &mut wgpu::CommandEncoder,
    from: &wgpu::Texture,
    like: &wgpu::Texture,
    reuse: Option<wgpu::TextureView>,
) -> wgpu::TextureView {
    let kept = reuse
        .filter(|v| v.texture().size() == like.size() && v.texture().format() == like.format())
        .unwrap_or_else(|| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("page behind transition"),
                    size: like.size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: like.format(),
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        });
    enc.copy_texture_to_texture(
        from.as_image_copy(),
        kept.texture().as_image_copy(),
        wgpu::Extent3d {
            width: from.width().min(like.width()),
            height: from.height().min(like.height()),
            depth_or_array_layers: 1,
        },
    );
    kept
}

#[derive(Default)]
pub struct Liquid {
    device: Option<DeviceKey>,
    fx: Option<FxRenderer>,
    backdrop: Option<Backdrop>,
    /// The last unlayered slot's backdrop: the page as the previous frame left it (around each
    /// glass as that glass saw it, elsewhere as the page probe did; see `BACKDROP_REACH`).
    page: Option<wgpu::TextureView>,
    // The final startup probe borrows Rune's backdrop until the next draw.
    // Only a direct handoff needs a private copy while the workbench repaints.
    last_startup: Option<wgpu::TextureView>,
    departure: Option<wgpu::TextureView>,
    /// The frame as it stood under its first glass still fading in, in a texture of our own.
    /// `page` is the renderer's one backdrop, which every later slot copies over: by the end
    /// of the frame it shows the fading glass itself, and bending that again the next frame
    /// deepens its colour with each one.
    under: Option<wgpu::TextureView>,
    /// `under` was written by the previous frame.
    under_fresh: bool,
    video: crate::video::Video,
}

impl Compositor<State> for Liquid {
    // All custom passes are marked effects. Let Rune reuse undamaged pixels
    // and scroll its copy ring when the window has no compositor markers.
    fn draws_own(&self) -> bool {
        false
    }

    fn release_gpu(&mut self) {
        *self = Self::default();
    }

    fn render(&mut self, f: &mut Frame<'_, State>) {
        let primary = matches!(f.rt.window_key(), None | Some("main"));
        let wave = if primary {
            f.rt.state.motion.wave(f.rt.clock())
        } else {
            None
        };
        let marked = f.rt.core().paint.has_compositor_markers();
        let mounted = if marked {
            f.rt.instances.iter().filter(|i| is_slot(i)).count()
        } else {
            0
        };
        if primary && mounted == 0 {
            f.rt.state.motion.retain_glass(|_| false);
        }
        if !marked {
            self.release_gpu();
            f.draw_ui();
            return;
        }
        let key = f.device_key();
        if self.device != Some(key) {
            self.fx = None;
            self.page = None;
            self.under = None;
            self.last_startup = None;
            self.departure = None;
            self.backdrop = None;
            self.video = Default::default();
            self.device = Some(key);
        }
        let previous = self.last_startup.take();
        if wave.is_none() {
            self.departure = None;
        } else if let Some(last) = previous {
            // Before prepare: the first sheet will overwrite the pooled texture.
            let from = last.texture();
            self.departure = Some(copy_for_effect(f.device, f.encoder, from, from, None));
        }
        let wave = wave.filter(|_| self.departure.is_some());
        if wave.is_some() {
            f.request_redraw();
        }
        // A remote screen is painted only by its host, even with several widget windows.
        let feed = if f
            .rt
            .state
            .popouts
            .panel()
            .map_or(primary, |w| Some(w.key()) == f.rt.window_key())
        {
            crate::view::panels::screen::feed(&f.rt.state)
        } else {
            None
        };
        self.video.prepare(f.device, f.queue, feed.as_deref());
        let video = &mut self.video;
        let under_fresh = std::mem::take(&mut self.under_fresh);
        let optical = crate::theme::uses_glass(&f.rt.state);
        if !optical {
            self.page = None;
        }
        let raw_instances = &f.rt.instances[..];
        let (device, queue, size) = (f.device, f.queue, f.size);
        let clear = f.rt.clear_color();
        // Nothing optical is allocated for a frame without a glass slot, but its page is still
        // kept: the glass that mounts next (the window after its start screen) fades in, inside
        // layers that see nothing of the page.
        if mounted == 0 {
            self.fx = None;
            self.under = None;
            self.backdrop = None;
            f.ui.prepare(device, queue, &mut f.rt.text.atlas, raw_instances, size);
            let page = &mut self.page;
            let last_startup = &mut self.last_startup;
            f.ui.draw_with_backdrop(f.encoder, f.target, clear, &mut |phase, s| {
                if s.mark == crate::video::MARK {
                    if let EffectPhase::Draw(pass) = phase {
                        video.draw(device, queue, pass, s);
                    }
                    return;
                }
                if matches!(phase, EffectPhase::Backdrop(_)) && !s.in_layer {
                    match s.mark {
                        PAGE => *page = s.backdrop.cloned(),
                        STARTUP if primary => *last_startup = s.backdrop.cloned(),
                        _ => {}
                    }
                }
            });
            return;
        }
        let kit = crate::theme::with_system(&f.rt.state, f.rt.env().system_dark);
        // An outgoing Flow layer can still be fading out after a texture switch.
        let can_backdrop =
            (optical || wave.is_some()) && target_supports_backdrop(f.target.texture());
        let dark = kit.dark;
        let tint = (f.rt.state.glass_tint / 100.0).clamp(0.0, 1.0);
        // The fill rides right after its slot, so the frame's content still paints over it.
        let sheet = crate::theme::sheet(&f.rt.state, &kit);
        let neutral = crate::theme::neutral_25(&kit);
        let srgb = f.srgb_blend();
        let paint = Paint {
            neutral,
            sheet,
            srgb,
            tint,
            dark,
            colors: can_backdrop.then(|| crate::theme::flow_light(&f.rt.state)),
            dim: crate::theme::chosen_theme(&f.rt.state).glass_dim(),
            accent: kit.c.bg_accent,
        };
        let mut instances = Vec::with_capacity(raw_instances.len() + mounted * 12);
        // Copy unchanged stretches together. The indices include all the fills inserted
        // before each backdrop stop, including the page probe under a fading layer.
        let mut stops = Vec::with_capacity(mounted + 1);
        let mut slots = Vec::with_capacity(mounted);
        let mut from = 0;
        let mut rail = None;
        let mut tab: Option<Instance> = None;
        for (i, slot) in raw_instances.iter().enumerate() {
            if let Some((_, edge)) = rail
                && slot.params[1] == KIND_RECT
                && f.rt.marks.get(i) == Some(&BOOKMARK_TAB)
                && slot.rect[0] < edge
            {
                // Use the spring's current position, including its scroll and zoom.
                // Solid, clay and non-optical targets keep the original paper fill.
                // On a fast exit and re-entry the old row may still be
                // retracting. Follow the exposed tip in either list order.
                let tip = slot.rect[0] + slot.rect[2];
                if tip > edge
                    && tab
                        .as_ref()
                        .is_none_or(|old| tip > old.rect[0] + old.rect[2])
                {
                    tab = Some(*slot);
                }
                instances.extend_from_slice(&raw_instances[from..i]);
                from = i + 1;
                continue;
            }
            if slot.params[1] != KIND_EFFECT || mark_of(slot) & PREFIX == 0 {
                continue;
            }
            let begin = instances.len();
            instances.extend_from_slice(&raw_instances[from..=i]);
            let insets = if !matches!(mark_of(slot), PAGE | RIPPLE)
                && raw_instances.len() == f.rt.marks.len()
            {
                let end = raw_instances
                    .get(i + 1)
                    .is_some_and(|next| next.params[1] == rune::render::KIND_LAYER_END)
                    && f.rt.marks.get(i + 1) == Some(&mark_of(slot));
                paint::css_shadows(&mut instances[begin..], &f.rt.marks[from..=i], end)
            } else {
                0
            };
            from = i + 1;
            let at = (instances.len() - 1 - insets) as u32;
            stops.push(at);
            if mark_of(slot) == PAGE {
                continue;
            }
            slots.push((at, *slot));
            if mark_of(slot) == RIPPLE {
                continue;
            }
            let id = surface_id(mark_of(slot));
            if !matches!(id, crate::view::lens::GLASS | crate::view::lens::NAV_GLASS) {
                let edge = f.rt.state.motion.glass_edge(id);
                let opaque_fallback = !can_backdrop || slot.params[0] == 0.0;
                if id == BOOKMARK_RAIL && !opaque_fallback {
                    rail = Some((at, slot.rect[0] + slot.rect[2]));
                } else {
                    paint.over(slot, edge, opaque_fallback, &mut instances);
                    if insets > 0 {
                        instances[at as usize + 1..].rotate_left(insets);
                    }
                }
            }
        }
        instances.extend_from_slice(&raw_instances[from..]);
        // Only a hovered edge needs the membership check. Reuse the render slots.
        if primary {
            f.rt.state
                .motion
                .retain_glass(|id| slots.iter().any(|(_, i)| surface_id(mark_of(i)) == id));
        }
        if !can_backdrop {
            self.under = None;
            self.backdrop = None;
            f.ui.prepare(device, queue, &mut f.rt.text.atlas, &instances, size);
            f.ui.draw_with_backdrop(f.encoder, f.target, clear, &mut |phase, s| {
                if s.mark == crate::video::MARK
                    && let EffectPhase::Draw(pass) = phase
                {
                    video.draw(device, queue, pass, s);
                }
            });
            return;
        }
        let mut cut = Backdrop::cut(&mut instances, &stops, f.rt.core().scrolling()).unwrap_or(0);
        if let (Some((at, edge)), Some(arm)) = (rail, &tab) {
            // Rune measures the extra backdrop reach in device pixels. Include the
            // visible tip and any preview extending below the last row.
            let rail = &mut instances[at as usize];
            let [x, y, w, h] = arm.rect;
            rail.params[0] += (x + w - edge).max(y + h - rail.rect[1] - rail.rect[3]);
            // The tab was removed from the instance stream. Its position is
            // therefore absent from the prefix comparison.
            if at < cut {
                cut = 0;
            }
        }
        Backdrop::join_page(&mut instances, &stops);
        f.ui.prepare(device, queue, &mut f.rt.text.atlas, &instances, size);
        let ready_to_cache =
            Backdrop::prepare(&mut self.backdrop, f, &instances[..cut as usize], &paint);
        let background = self.backdrop.as_mut().filter(|_| ready_to_cache);
        let reuse = background.as_ref().is_some_and(|b| b.pixels().is_some());
        let start = if reuse { cut } else { 0 };
        let slots = &slots[slots.partition_point(|(at, _)| *at < start)..];
        let layers: Vec<_> = slots
            .iter()
            .map(|(_, i)| {
                let k = i.params[3];
                let [x, y, w, h] = i.rect.map(|v| v / k);
                let r = i.radii.iter().fold(0.0f32, |a, v| a.max(v.abs())) / k;
                let mark = mark_of(i);
                if mark == RIPPLE {
                    let radius = 0.5 * w.hypot(h);
                    let width = (radius * 0.072).clamp(24., 64.);
                    return Fx::distort(rune_fx::DistortParams::Shockwave {
                        at: [x + w * 0.5, y + h * 0.5],
                        reach: radius + width,
                        width,
                        amount: width * 0.078,
                        chroma: 0.22,
                        t0: 0.,
                        duration: 1.,
                    })
                    .on(Shape::rounded(x, y, w, h, 0.))
                    .source(0, rune_fx::Rect::new(x, y, w, h))
                    .at(wave.unwrap_or(0.).min(0.99999));
                }
                let clear = crate::theme::clear(surface_id(mark));
                Fx::lens(match surface_id(mark) {
                    crate::view::lens::GLASS => drop(dark, [w, h], false),
                    crate::view::lens::NAV_GLASS => drop(dark, [w, h], true),
                    BOOKMARK_RAIL => paint.rail_lens(
                        paint.dimmed(lens(tint, dark, clear, [w, h])),
                        i,
                        tab.as_ref(),
                    ),
                    _ => paint.dimmed(lens(tint, dark, clear, [w, h])),
                })
                .on(Shape::rounded(x, y, w, h, r))
                .at(1.0)
            })
            .collect();
        let fx = self.fx.get_or_insert_with(|| {
            rune::gpu::register_wgsl_compiler();
            FxRenderer::with_distort_shader(
                device,
                f.format,
                FxOptions::default(),
                include_str!("liquid/lens.wgsl"),
            )
        });
        fx.set_srgb_blend(f.srgb_blend());
        fx.add_format(device, f.ui.layer_format());
        let placements: Vec<_> = slots
            .iter()
            .map(|(_, i)| FxSlot::default().scale(i.params[3]).clip(i.clip, i.fade))
            .collect();
        fx.prepare_with_encoder(
            device,
            queue,
            f.encoder,
            &rune_fx::FxFrame {
                viewport: [size.0, size.1],
                scale: 1.0,
                layers: &layers,
                backdrop: None,
                sources: self.departure.as_ref().as_slice(),
            },
            &placements,
        );
        let page = &mut self.page;
        let (under, wrote_under) = (&mut self.under, &mut self.under_fresh);
        let target = f.target;
        // The first glass drawn in a layer this frame; layers are encoded before the frame.
        let mut layered: Option<u32> = None;
        // Fail closed: only draw a slot's optical lens after `blur_backdrop` ran with a real
        // backdrop texture for it this frame (never over `FxRenderer`'s transparent-black dummy).
        let mut ready = vec![false; slots.len()];
        let mut draw = |mut phase: EffectPhase<'_, '_>, s: &rune::render::EffectSite<'_>| {
            if s.mark == crate::video::MARK {
                if let EffectPhase::Draw(pass) = phase {
                    video.draw(device, queue, pass, s);
                }
                return;
            }
            if let EffectPhase::Backdrop(enc) = &mut phase {
                if s.in_layer {
                    layered = Some(layered.map_or(s.index, |first| first.min(s.index)));
                } else if let Some(like) = s.backdrop
                    && layered.is_some_and(|first| {
                        stops.iter().rev().find(|at| **at < first) == Some(&s.index)
                    })
                {
                    let from = target.texture();
                    if from.usage().contains(wgpu::TextureUsages::COPY_SRC) {
                        // The last stop under the fading glass: what it bends next frame.
                        *under = Some(copy_for_effect(
                            device,
                            enc,
                            from,
                            like.texture(),
                            under.take(),
                        ));
                        *wrote_under = true;
                    }
                }
            }
            if s.mark == PAGE {
                if matches!(phase, EffectPhase::Backdrop(_)) && !s.in_layer {
                    *page = s.backdrop.cloned();
                }
                return;
            }
            let Ok(k) = slots.binary_search_by_key(&s.index, |(at, _)| *at) else {
                return;
            };
            if s.mark == RIPPLE && wave.is_none() {
                return;
            }
            match phase {
                EffectPhase::Backdrop(enc) => {
                    // A faded glass (a sheet or menu still springing in) is drawn inside an
                    // isolated layer, whose backdrop holds only the layer: the lens bent
                    // transparent black. Read the page the frame's last unlayered slot saw
                    // instead (window coordinates, like a layer's copy); layers are encoded
                    // before the frame, so that is the previous frame's page. A fade already
                    // under way reads the copy kept from under it, which it is not part of.
                    let seen = if under_fresh {
                        under.as_ref()
                    } else {
                        page.as_ref()
                    };
                    let held = seen.filter(|v| {
                        s.in_layer
                            && s.backdrop
                                .is_some_and(|b| b.texture().size() == v.texture().size())
                    });
                    // With no page of this size yet (the first frame, or the one after a
                    // resize), the layer's own backdrop would bend transparent black: leave the
                    // glass out for that frame rather than draw it dark.
                    if s.in_layer && held.is_none() {
                        ready[k] = false;
                        return;
                    }
                    if let Some(bd) = held.or(s.backdrop) {
                        fx.blur_backdrop(device, queue, enc, bd, k);
                        ready[k] = true;
                    } else {
                        ready[k] = false;
                    }
                    if !s.in_layer {
                        *page = s.backdrop.cloned();
                    }
                }
                EffectPhase::Draw(pass) if ready[k] => {
                    fx.draw_layer_in(pass, s.format, s.origin, k);
                }
                EffectPhase::Draw(_) => {}
            }
        };
        if let Some(background) = background {
            f.ui.encode_layers_with_backdrop(f.encoder, &mut draw);
            let (kept, blitter) = background.target(device, target.texture());
            if !reuse {
                let [r, g, b, a] = clear.map(f64::from);
                f.ui.draw_target_range_with(
                    f.encoder,
                    kept,
                    f.format,
                    wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                    0..cut,
                    &mut draw,
                );
            }
            backdrop::copy(blitter, f.encoder, kept, target);
            f.ui.draw_target_range_with(
                f.encoder,
                target,
                f.format,
                wgpu::LoadOp::Load,
                cut..instances.len() as u32,
                &mut draw,
            );
        } else {
            f.ui.draw_with_backdrop(f.encoder, target, clear, &mut draw);
        }
        // Release the full-window offscreen backdrop texture as soon as no fading glass writes it.
        if !self.under_fresh {
            self.under = None;
        }
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;
    use rune::{
        Cx, Env, Runtime, el,
        render::{Gpu, Offscreen, Renderer},
    };

    fn page_with_fading_glass(_: &State, _: &mut Cx<State>) -> El {
        el().size(160.0, 110.0)
            .fill(rune::Color::WHITE)
            .child(page_probe())
            .child(
                slot(
                    el().absolute(12.0, 12.0).size(100.0, 70.0).radius(10.0),
                    2,
                    Weight::Panel,
                    1.0,
                )
                .opacity(0.5),
            )
    }

    fn page_with_settled_glass(_: &State, _: &mut Cx<State>) -> El {
        el().size(160.0, 110.0)
            .fill(rune::Color::WHITE)
            .child(page_probe())
            .child(slot(
                el().absolute(12.0, 12.0).size(100.0, 70.0).radius(10.0),
                2,
                Weight::Panel,
                1.0,
            ))
    }

    fn page_without_glass(_: &State, _: &mut Cx<State>) -> El {
        el().size(160.0, 110.0).fill(rune::Color::WHITE)
    }

    fn render_once(gpu: &Gpu, liquid: &mut Liquid, view: fn(&State, &mut Cx<State>) -> El) {
        let points = (160.0, 110.0);
        let mut rt = Runtime::new(State::default(), view, points, Env::new(false, 1.0));
        rt.set_srgb_blend(true);
        rt.track_marks = true;
        rt.frame(0.0);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let size = (160, 110);
        let target = Offscreen::with_format(&gpu.device, size.0, size.1, format);
        let mut renderer = Renderer::new(&gpu.device, format);
        renderer.set_srgb_blend(true);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        liquid.render(&mut Frame {
            device: &gpu.device,
            queue: &gpu.queue,
            encoder: &mut encoder,
            target: &target.view,
            format,
            size,
            dt: 0.0,
            update_ms: 0.0,
            rt: &mut rt,
            ui: &mut renderer,
        });
        gpu.queue.submit([encoder.finish()]);
    }

    #[test]
    fn liquid_releases_under_backdrop_texture_when_fade_finishes() {
        let gpu = Gpu::headless();
        let mut liquid = Liquid::default();

        // While a glass slot is fading inside an isolated layer, `under` is kept.
        render_once(&gpu, &mut liquid, page_with_fading_glass);
        assert!(liquid.under.is_some(), "fading glass allocates `under`");
        assert!(liquid.under_fresh);

        // Once the glass settles (unlayered), `under` is released immediately.
        render_once(&gpu, &mut liquid, page_with_settled_glass);
        assert!(
            liquid.under.is_none(),
            "settled glass releases `under` offscreen texture"
        );
        assert!(!liquid.under_fresh);

        // Also released when no glass slots are mounted at all.
        render_once(&gpu, &mut liquid, page_with_fading_glass);
        assert!(liquid.under.is_some());
        render_once(&gpu, &mut liquid, page_without_glass);
        assert!(liquid.under.is_none());
        assert!(liquid.fx.is_none() && liquid.page.is_none() && liquid.backdrop.is_none());
        assert!(!liquid.draws_own());
        render_once(&gpu, &mut liquid, page_with_settled_glass);
        assert!(liquid.fx.is_some());
    }
}
