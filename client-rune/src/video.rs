//! A computer's screen as video (Remote screen): read off one reply as it comes, decoded by the
//! hardware, and drawn straight from the decoder's buffers by the compositor at an effect
//! slot. Only the latest picture is kept, so a slow screen drops pictures instead of piling
//! them up, and nothing touches the disk. The wire format is in docs/computer-use.md.
#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
pub(crate) mod audio;
#[cfg(target_os = "windows")]
mod windows;

use genmubot_client_core::StreamResponse;
use rune::wgpu;
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The effect slot's tag. Liquid glass tags its own with the top bit set.
pub(crate) const MARK: u32 = 0x5649_4400;
const HEADER: usize = 18;
/// No picture is this large: past it the stream is broken.
const LARGEST: usize = 64 << 20;

/// What this device decodes in hardware, best first. Elsewhere the page keeps asking for
/// pictures.
pub(crate) fn codecs() -> &'static [&'static str] {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        &["hevc", "h264"]
    } else if cfg!(target_os = "windows") {
        &["h264"]
    } else if cfg!(target_os = "android") {
        &["h264", "hevc"]
    } else {
        &[]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
    Hevc,
    H264,
}

impl Codec {
    fn label(self) -> &'static str {
        match self {
            Codec::Hevc => "HEVC",
            Codec::H264 => "H.264",
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android", test))]
    fn parameter_set(self, unit: &[u8]) -> bool {
        match (self, unit.first()) {
            (Codec::Hevc, Some(b)) => matches!((b >> 1) & 0x3f, 32..=34),
            (Codec::H264, Some(b)) => matches!(b & 0x1f, 7 | 8),
            _ => false,
        }
    }
}

/// The units of an Annex B picture, start codes dropped.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "android", test))]
fn units(picture: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 3 <= picture.len() {
        if picture[at] == 0 && picture[at + 1] == 0 && picture[at + 2] == 1 {
            starts.push((at, at + 3));
            at += 3;
        } else {
            at += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &(_, from))| {
            let mut to = starts.get(n + 1).map_or(picture.len(), |&(start, _)| start);
            // A four-byte start code leaves its leading zero on the unit before.
            while to > from && picture[to - 1] == 0 && n + 1 < starts.len() {
                to -= 1;
            }
            &picture[from..to]
        })
        .filter(|unit| !unit.is_empty())
        .collect()
}

/// One decoded picture as the decoder laid it out: full-size luma, half-size interleaved chroma.
pub(crate) struct Planes<'a> {
    pub luma: &'a [u8],
    pub luma_row: usize,
    pub size: [u32; 2],
    pub chroma: &'a [u8],
    pub chroma_row: usize,
    pub full_range: bool,
}

pub(crate) trait Decoded: Send {
    /// Calls `read` with the planes while they can be read, or not at all.
    fn planes(&self, read: &mut dyn FnMut(Planes<'_>));
}

/// Owned NV12 frame produced by Windows Media Foundation and Android MediaCodec decoders.
#[cfg(any(target_os = "windows", target_os = "android", test))]
pub(super) struct Nv12Frame {
    pub(super) data: Vec<u8>,
    pub(super) luma_row: usize,
    pub(super) chroma_offset: usize,
    pub(super) chroma_row: usize,
    pub(super) size: [u32; 2],
    pub(super) full_range: bool,
}

#[cfg(any(target_os = "windows", target_os = "android", test))]
impl Decoded for Nv12Frame {
    fn planes(&self, read: &mut dyn FnMut(Planes<'_>)) {
        let [w, h] = self.size;
        if w == 0 || h == 0 {
            return;
        }
        let chroma_w = w.div_ceil(2) as usize;
        let chroma_h = h.div_ceil(2) as usize;
        let Some(luma_len) = self.luma_row.checked_mul(h as usize) else {
            return;
        };
        let Some(chroma_len) = self.chroma_row.checked_mul(chroma_h) else {
            return;
        };
        let Some(chroma_end) = self.chroma_offset.checked_add(chroma_len) else {
            return;
        };
        if self.luma_row < w as usize
            || self.chroma_row < chroma_w.saturating_mul(2)
            || luma_len > self.data.len()
            || chroma_end > self.data.len()
        {
            return;
        }
        read(Planes {
            luma: &self.data[..luma_len],
            luma_row: self.luma_row,
            size: self.size,
            chroma: &self.data[self.chroma_offset..chroma_end],
            chroma_row: self.chroma_row,
            full_range: self.full_range,
        });
    }
}

/// Live transport, codec, resolution, frame rate, and audio state of an active video feed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct VideoStats {
    pub(crate) transport: String,
    pub(crate) codec: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: f32,
    pub(crate) audio_active: bool,
}

/// Rolling 1-second decoded-frame FPS tracker.
#[derive(Default)]
struct FpsWindow {
    stamps: VecDeque<Instant>,
}

impl FpsWindow {
    fn record(&mut self, now: Instant) -> f32 {
        self.stamps.push_back(now);
        self.prune(now);
        self.fps(now)
    }

    fn prune(&mut self, now: Instant) {
        while let Some(&front) = self.stamps.front() {
            if now.saturating_duration_since(front) > Duration::from_secs(1) {
                self.stamps.pop_front();
            } else {
                break;
            }
        }
    }

    fn fps(&self, now: Instant) -> f32 {
        let count = self.stamps.len();
        if count == 0 {
            return 0.0;
        }
        let Some(&first) = self.stamps.front() else {
            return 0.0;
        };
        let span = now.saturating_duration_since(first).as_secs_f32();
        if count >= 2 && span >= 0.05 {
            ((count - 1) as f32 / span).clamp(0.0, 240.0)
        } else {
            count as f32
        }
    }
}

/// One watch of one computer: its latest picture and how it stands.
pub(crate) struct Feed {
    latest: Arc<Mutex<Option<Box<dyn Decoded>>>>,
    /// Width and height of the last picture, `w << 32 | h`; zero before the first.
    size: AtomicU64,
    stop: Arc<AtomicBool>,
    /// Atomic remote audio mute state.
    audio_muted: Arc<AtomicBool>,
    /// Why it ended, once it has.
    ended: Mutex<Option<String>>,
    /// Live transport, codec, resolution, and rolling FPS.
    stats: Mutex<VideoStats>,
    /// Bumped with each picture, so the windows showing it draw again without a rebuild.
    pub(crate) wake: rune::Live<[f32; 2]>,
}

impl std::fmt::Debug for Feed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Feed({:?}, {:?})", self.ratio(), self.ended())
    }
}

impl Feed {
    pub(crate) fn ratio(&self) -> Option<f32> {
        let size = self.size.load(Ordering::Acquire);
        let (w, h) = ((size >> 32) as f32, (size & 0xffff_ffff) as f32);
        (w > 0.0 && h > 0.0).then_some(w / h)
    }

    pub(crate) fn stats(&self) -> VideoStats {
        self.stats.lock().unwrap().clone()
    }

    pub(crate) fn set_audio_muted(&self, muted: bool) {
        self.audio_muted.store(muted, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn audio_muted(&self) -> bool {
        self.audio_muted.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn set_audio_active_for_test(&self, active: bool) {
        self.stats.lock().unwrap().audio_active = active;
    }

    pub(crate) fn ended(&self) -> Option<String> {
        self.ended.lock().unwrap().clone()
    }

    #[cfg(test)]
    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// A feed as the page sees it, for tests: showing pictures this wide over high, or not yet.
    #[cfg(test)]
    pub(crate) fn fixture(ratio: Option<(u64, u64)>) -> Arc<Feed> {
        let feed = watch(|| Err(String::new()));
        while feed.ended().is_none() {
            std::thread::yield_now();
        }
        *feed.ended.lock().unwrap() = None;
        if let Some((w, h)) = ratio {
            feed.size.store(w << 32 | h, Ordering::Release);
            let mut stats = feed.stats.lock().unwrap();
            stats.transport = "direct".into();
            stats.codec = "HEVC".into();
            stats.width = w as u32;
            stats.height = h as u32;
            stats.fps = 60.0;
        }
        feed
    }

    #[cfg(test)]
    pub(crate) fn end(&self) {
        *self.ended.lock().unwrap() = Some(String::new());
    }

    fn take(&self) -> Option<Box<dyn Decoded>> {
        self.latest.lock().unwrap().take()
    }
}

/// Starts reading `open`'s reply on a thread of its own, until `Feed::stop` or the end.
pub(crate) fn watch(
    open: impl FnOnce() -> Result<StreamResponse, String> + Send + 'static,
) -> Arc<Feed> {
    let feed = Arc::new(Feed {
        latest: Arc::default(),
        size: AtomicU64::new(0),
        stop: Arc::new(AtomicBool::new(false)),
        audio_muted: Arc::new(AtomicBool::new(false)),
        ended: Mutex::new(None),
        stats: Mutex::new(VideoStats::default()),
        wake: rune::Live::new([0.0, 0.0]),
    });
    let reading = feed.clone();
    std::thread::spawn(move || {
        let ended = open().and_then(|reply| {
            if let Some(transport) = reply.transport {
                reading.stats.lock().unwrap().transport = transport;
            }
            read(&reading, reply.reader)
        });
        *reading.ended.lock().unwrap() = Some(
            ended
                .err()
                .unwrap_or_else(|| genmubot_client_core::i18n::t("画面已断开", &[])),
        );
        reading.wake.set([0.0, 0.0]);
    });
    feed
}

fn read(feed: &Feed, mut reply: impl Read) -> Result<(), String> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let mut decoder = apple::Decoder::new(feed.latest.clone());
    #[cfg(target_os = "windows")]
    let mut decoder: Option<(Codec, windows::Decoder)> = None;
    #[cfg(target_os = "android")]
    let mut decoder: Option<(Codec, android::Decoder)> = None;
    let mut audio_player = audio::AudioPlayer::new(feed.audio_muted.clone(), feed.stop.clone());
    let broken = || genmubot_client_core::i18n::t("画面已断开", &[]);
    let mut header = [0u8; HEADER];
    let mut picture = Vec::new();
    let mut tick = 0u32;
    let mut fps_window = FpsWindow::default();
    while !feed.stop.load(Ordering::Acquire) {
        reply.read_exact(&mut header).map_err(|_| broken())?;
        let length = u32::from_be_bytes(header[0..4].try_into().unwrap()) as usize;
        if length > LARGEST {
            return Err(broken());
        }
        picture.resize(length, 0);
        reply.read_exact(&mut picture).map_err(|_| broken())?;
        // An empty one says the screen is still and the line alive.
        if length == 0 {
            continue;
        }
        let flags = header[4];
        let w = u16::from_be_bytes([header[6], header[7]]);
        let h = u16::from_be_bytes([header[8], header[9]]);
        if flags & audio::FLAG_AUDIO != 0 {
            let format = header[5];
            let sample_rate = (w as u32).saturating_mul(100);
            let channels = h;
            if audio_player.push_packet(format, sample_rate, channels, &picture) {
                let mut stats = feed.stats.lock().unwrap();
                if !stats.audio_active {
                    stats.audio_active = true;
                }
            }
            continue;
        }
        let codec = if flags & 2 != 0 {
            Codec::Hevc
        } else {
            Codec::H264
        };
        let (w, h) = (w as u64, h as u64);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let shown = decoder.decode(codec, &units(&picture));
        #[cfg(any(target_os = "windows", target_os = "android"))]
        let shown = {
            let key = flags & 1 != 0;
            let micros = u64::from_be_bytes(header[10..18].try_into().unwrap());
            let need_new = decoder.as_ref().is_none_or(|(c, _)| *c != codec);
            if need_new {
                drop(decoder.take());
                #[cfg(target_os = "windows")]
                let dec = windows::Decoder::new(codec)?;
                #[cfg(target_os = "android")]
                let dec = android::Decoder::new(codec)?;
                decoder = Some((codec, dec));
            }
            match decoder.as_mut() {
                Some((_, dec)) => match dec.decode(&picture, key, micros, [w as u32, h as u32]) {
                    Ok(Some(frame)) => {
                        *feed.latest.lock().unwrap() = Some(frame);
                        true
                    }
                    Ok(None) | Err(_) => false,
                },
                None => false,
            }
        };
        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "windows",
            target_os = "android"
        )))]
        let shown = {
            let _ = codec;
            false
        };
        if shown {
            feed.size.store(w << 32 | h, Ordering::Release);
            let fps = fps_window.record(Instant::now());
            {
                let mut stats = feed.stats.lock().unwrap();
                stats.codec = codec.label().to_owned();
                stats.width = w as u32;
                stats.height = h as u32;
                stats.fps = fps;
            }
            tick = tick.wrapping_add(1);
            // A shift no screen can show, only to say there is a new picture.
            feed.wake.set([0.0, (tick & 1) as f32 * 1e-4]);
        }
    }
    Ok(())
}

const SHADER: &str = r#"
struct Place { rect: vec4<f32>, view: vec4<f32>, mode: vec4<f32> }
@group(0) @binding(0) var<uniform> place: Place;
@group(0) @binding(1) var luma: texture_2d<f32>;
@group(0) @binding(2) var chroma: texture_2d<f32>;
@group(0) @binding(3) var soft: sampler;
struct Out { @builtin(position) at: vec4<f32>, @location(0) uv: vec2<f32> }
@vertex fn corner(@builtin(vertex_index) i: u32) -> Out {
    let uv = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    let p = place.rect.xy + uv * place.rect.zw;
    var out: Out;
    out.at = vec4<f32>(p.x / place.view.x * 2.0 - 1.0, 1.0 - p.y / place.view.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}
fn expand(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}
@fragment fn pixel(in: Out) -> @location(0) vec4<f32> {
    var y = textureSample(luma, soft, in.uv).r;
    var c = textureSample(chroma, soft, in.uv).rg - vec2<f32>(0.5);
    if place.mode.x == 0.0 {
        y = (y - 16.0 / 255.0) * (255.0 / 219.0);
        c = c * (255.0 / 224.0);
    }
    // BT.709, as the computer encodes it.
    var rgb = clamp(vec3<f32>(
        y + 1.5748 * c.y,
        y - 0.1873 * c.x - 0.4681 * c.y,
        y + 1.8556 * c.x), vec3<f32>(0.0), vec3<f32>(1.0));
    if place.mode.y == 0.0 {
        rgb = expand(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
"#;

/// Draws the feed's latest picture at the video slot.
#[derive(Default)]
pub(crate) struct Video {
    gpu: Option<Gpu>,
    full_range: bool,
}

struct Gpu {
    layout: wgpu::BindGroupLayout,
    module: wgpu::ShaderModule,
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    place: wgpu::Buffer,
    sampler: wgpu::Sampler,
    /// Luma, chroma and their bind group, at the last picture's size.
    planes: Option<([u32; 2], wgpu::Texture, wgpu::Texture, wgpu::BindGroup)>,
}

impl Video {
    /// Uploads the feed's newest picture, if one came since the last frame.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        feed: Option<&Feed>,
    ) {
        let Some(feed) = feed else {
            if let Some(gpu) = &mut self.gpu {
                gpu.planes = None;
            }
            return;
        };
        let Some(picture) = feed.take() else {
            return;
        };
        let gpu = self.gpu.get_or_insert_with(|| Gpu::new(device));
        let full_range = &mut self.full_range;
        picture.planes(&mut |p| {
            if gpu.planes.as_ref().is_none_or(|(size, ..)| *size != p.size) {
                gpu.planes = Some(gpu.textures(device, p.size));
            }
            let (_, luma, chroma, _) = gpu.planes.as_ref().unwrap();
            let write = |texture: &wgpu::Texture, data: &[u8], row: usize, size: [u32; 2]| {
                queue.write_texture(
                    texture.as_image_copy(),
                    data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row as u32),
                        rows_per_image: Some(size[1]),
                    },
                    wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                );
            };
            // Known limit: copies each plane once into the GPU; an IOSurface-backed texture would
            // skip the copy if 4K at 144 Hz ever costs too much.
            write(luma, p.luma, p.luma_row, p.size);
            write(
                chroma,
                p.chroma,
                p.chroma_row,
                [p.size[0].div_ceil(2), p.size[1].div_ceil(2)],
            );
            *full_range = p.full_range;
        });
    }

    /// At the video slot, inside the pass. Known limit: one slot a frame shares one uniform.
    pub(crate) fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        site: &rune::render::EffectSite<'_>,
    ) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        let Some((_, _, _, group)) = gpu.planes.as_ref() else {
            return;
        };
        let [x, y, w, h] = site.instance.rect;
        let place: [f32; 12] = [
            x - site.origin[0],
            y - site.origin[1],
            w,
            h,
            site.size[0] as f32,
            site.size[1] as f32,
            0.0,
            0.0,
            if self.full_range { 1.0 } else { 0.0 },
            if site.srgb_blend { 1.0 } else { 0.0 },
            0.0,
            0.0,
        ];
        queue.write_buffer(&gpu.place, 0, bytemuck::cast_slice(&place));
        let group = group.clone();
        let pipeline = gpu.pipeline(device, site.format);
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..4, 0..1);
    }
}

impl Gpu {
    fn new(device: &wgpu::Device) -> Self {
        wgpu::register_wgsl_compiler();
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty,
            count: None,
        };
        let texture = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("video"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(1, texture),
                entry(2, texture),
                entry(
                    3,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        Gpu {
            module: device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("video"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            }),
            layout,
            pipelines: Vec::new(),
            place: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("video place"),
                size: 48,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            planes: None,
        }
    }

    fn textures(
        &self,
        device: &wgpu::Device,
        size: [u32; 2],
    ) -> ([u32; 2], wgpu::Texture, wgpu::Texture, wgpu::BindGroup) {
        let texture = |size: [u32; 2], format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("video plane"),
                size: wgpu::Extent3d {
                    width: size[0].max(1),
                    height: size[1].max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let luma = texture(size, wgpu::TextureFormat::R8Unorm);
        let chroma = texture(
            [size[0].div_ceil(2), size[1].div_ceil(2)],
            wgpu::TextureFormat::Rg8Unorm,
        );
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("video"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.place.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view(&luma)),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&view(&chroma)),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        (size, luma, chroma, group)
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        if let Some((_, pipeline)) = self.pipelines.iter().find(|(f, _)| *f == format) {
            return pipeline.clone();
        }
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("video"),
            bind_group_layouts: &[Some(&self.layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("video"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("corner"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some("pixel"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.push((format, pipeline.clone()));
        pipeline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_splits_into_its_units_whatever_the_start_codes() {
        let picture = [
            0, 0, 0, 1, 0x40, 1, 0, 0, 1, 0x42, 2, 3, 0, 0, 0, 1, 0x26, 9,
        ];
        assert_eq!(
            units(&picture),
            vec![&[0x40, 1][..], &[0x42, 2, 3], &[0x26, 9]]
        );
        assert!(Codec::Hevc.parameter_set(&[0x40, 1]));
        assert!(!Codec::Hevc.parameter_set(&[0x26, 9]));
        assert!(Codec::H264.parameter_set(&[0x67]));
        assert!(!Codec::H264.parameter_set(&[0x65]));
    }

    #[test]
    fn rolling_fps_window_tracks_recent_frames_over_one_second() {
        let mut window = FpsWindow::default();
        let start = Instant::now();
        for i in 0..=30 {
            window.record(start + Duration::from_millis(i * 33));
        }
        let fps = window.fps(start + Duration::from_millis(30 * 33));
        assert!((29.0..=32.0).contains(&fps), "expected ~30 fps, got {fps}");
        // After 2 seconds without frames, old timestamps prune out cleanly.
        window.prune(start + Duration::from_secs(3));
        assert_eq!(window.fps(start + Duration::from_secs(3)), 0.0);
    }

    fn wire_packet(flags: u8, format: u8, w: u16, h: u16, micros: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + payload.len());
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.push(flags);
        out.push(format);
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&micros.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn muxed_stream_routes_audio_packets_without_disturbing_video_state() {
        let feed = Feed {
            latest: Arc::default(),
            size: AtomicU64::new(0),
            stop: Arc::new(AtomicBool::new(false)),
            audio_muted: Arc::new(AtomicBool::new(true)),
            ended: Mutex::new(None),
            stats: Mutex::new(VideoStats::default()),
            wake: rune::Live::new([0.0, 0.0]),
        };

        let mut stream = Vec::new();
        // 1. Keepalive empty packet.
        stream.extend_from_slice(&wire_packet(0, 0, 0, 0, 0, &[]));
        // 2. Valid 48 kHz stereo PCM s16le audio packet (4 stereo frames = 16 bytes).
        let pcm = [0u8; 16];
        stream.extend_from_slice(&wire_packet(
            audio::FLAG_AUDIO,
            audio::FORMAT_PCM_S16LE,
            480,
            2,
            1_000,
            &pcm,
        ));
        // 3. Valid 48 kHz stereo IMA-ADPCM packet (8-byte header + 4 stereo frames).
        let ima = [0u8; 12];
        stream.extend_from_slice(&wire_packet(
            audio::FLAG_AUDIO,
            audio::FORMAT_IMA_ADPCM,
            480,
            2,
            2_000,
            &ima,
        ));
        // 4. Corrupt audio packet (unknown format) is ignored without aborting the stream.
        stream.extend_from_slice(&wire_packet(
            audio::FLAG_AUDIO,
            99,
            480,
            2,
            3_000,
            &[1, 2, 3],
        ));
        // 5. Non-decodable video placeholder packet (not flagged audio) should not crash or overwrite audio_active.
        stream.extend_from_slice(&wire_packet(
            0x01,
            0,
            1920,
            1080,
            4_000,
            &[0, 0, 0, 1, 0x65],
        ));

        // EOF after the final packet ends the stream with the standard disconnect message.
        let res = read(&feed, std::io::Cursor::new(stream));
        assert!(res.is_err());
        let stats = feed.stats();
        assert!(
            stats.audio_active,
            "valid audio packets must mark audio_active"
        );
        assert_eq!(
            feed.ratio(),
            None,
            "audio packets must not mutate video size"
        );
        assert_eq!(stats.width, 0);
        assert_eq!(stats.height, 0);

        // Audio controls remain atomically accessible.
        feed.set_audio_muted(false);
        assert!(!feed.audio_muted());
    }

    #[test]
    fn nv12_frame_exposes_planes_and_rejects_short_buffers() {
        let frame = Nv12Frame {
            data: vec![128u8; 4 * 4 + 4 * 2],
            luma_row: 4,
            chroma_offset: 16,
            chroma_row: 4,
            size: [4, 4],
            full_range: true,
        };
        let mut called = false;
        frame.planes(&mut |p| {
            called = true;
            assert_eq!(p.size, [4, 4]);
            assert_eq!(p.luma.len(), 16);
            assert_eq!(p.chroma.len(), 8);
            assert!(p.full_range);
        });
        assert!(called);

        let truncated = Nv12Frame {
            data: vec![0u8; 10],
            luma_row: 4,
            chroma_offset: 16,
            chroma_row: 4,
            size: [4, 4],
            full_range: false,
        };
        let mut bad_called = false;
        truncated.planes(&mut |_| bad_called = true);
        assert!(!bad_called);
    }

    #[test]
    fn nv12_draws_bt709_colors_in_the_video_slot() {
        use rune::render::{Offscreen, Renderer};

        let gpu = rune::render::Gpu::headless();
        let (device, queue) = (&gpu.device, &gpu.queue);
        let feed = Feed::fixture(Some((3, 3)));
        let mut video = Video::default();
        for (srgb, format) in [
            (true, wgpu::TextureFormat::Rgba8Unorm),
            (false, wgpu::TextureFormat::Rgba8UnormSrgb),
        ] {
            let mut rt = rune::Runtime::new(
                (),
                |_, _| {
                    rune::el()
                        .size(8., 8.)
                        .child(rune::effect(MARK).absolute(1., 1.).size(6., 6.))
                },
                (8., 8.),
                rune::Env::new(false, 1.),
            );
            rt.set_srgb_blend(srgb);
            rt.frame(0.);
            let target = Offscreen::with_format(device, 8, 8, format);
            let mut renderer = Renderer::new(device, format);
            renderer.set_srgb_blend(srgb);
            renderer.prepare(device, queue, &mut rt.text.atlas, &rt.instances, (8, 8));

            // Y=64, Cb=128, Cr=192. Odd width leaves a padding byte in each luma row.
            for (full_range, expected) in [(true, [166, 34, 65]), (false, [172, 21, 57])] {
                *feed.latest.lock().unwrap() = Some(Box::new(Nv12Frame {
                    data: [[64, 64, 64, 0].repeat(3), [128, 192].repeat(4)].concat(),
                    luma_row: 4,
                    chroma_offset: 12,
                    chroma_row: 4,
                    size: [3, 3],
                    full_range,
                }));
                video.prepare(device, queue, Some(&feed));
                let mut encoder = device.create_command_encoder(&Default::default());
                renderer.draw_with(&mut encoder, &target.view, [0.; 4], &mut |pass, site| {
                    assert_eq!(site.mark, MARK);
                    video.draw(device, queue, pass, site);
                });
                target.copy(&mut encoder);
                queue.submit([encoder.finish()]);
                let bytes = target.read(device);
                assert_eq!(bytes.len(), 8 * 8 * 4);
                for (i, pixel) in bytes.as_chunks::<4>().0.iter().enumerate() {
                    if (1..7).contains(&(i % 8)) && (1..7).contains(&(i / 8)) {
                        for (actual, want) in pixel.iter().zip(expected) {
                            assert!(
                                actual.abs_diff(want) <= 2,
                                "{format:?} {full_range} {i} {pixel:?}"
                            );
                        }
                        assert_eq!(pixel[3], 255);
                    } else {
                        assert_eq!(*pixel, [0; 4]);
                    }
                }
            }
        }
    }

    #[test]
    fn video_prepare_releases_gpu_planes_when_feed_closes() {
        let gpu = rune::render::Gpu::headless();
        let feed = Feed {
            latest: Arc::default(),
            size: AtomicU64::new(0),
            stop: Arc::new(AtomicBool::new(false)),
            audio_muted: Arc::new(AtomicBool::new(true)),
            ended: Mutex::new(None),
            stats: Mutex::new(VideoStats::default()),
            wake: rune::Live::new([0.0, 0.0]),
        };
        let frame = Nv12Frame {
            data: vec![128u8; 4 * 4 + 4 * 2],
            luma_row: 4,
            chroma_offset: 16,
            chroma_row: 4,
            size: [4, 4],
            full_range: true,
        };
        *feed.latest.lock().unwrap() = Some(Box::new(frame));

        let mut video = Video::default();
        video.prepare(&gpu.device, &gpu.queue, Some(&feed));
        assert!(
            video.gpu.as_ref().and_then(|g| g.planes.as_ref()).is_some(),
            "active feed uploads GPU plane textures"
        );
        // Same feed with no new frame keeps the latest uploaded planes.
        video.prepare(&gpu.device, &gpu.queue, Some(&feed));
        assert!(
            video.gpu.as_ref().and_then(|g| g.planes.as_ref()).is_some(),
            "open feed without a new frame retains planes"
        );
        // Closing the feed (`None`) releases the GPU plane textures immediately.
        video.prepare(&gpu.device, &gpu.queue, None);
        assert!(
            video.gpu.as_ref().and_then(|g| g.planes.as_ref()).is_none(),
            "closed feed drops GPU plane textures"
        );
    }
}
