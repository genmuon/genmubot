//! Low-latency remote system audio decoder (PCM s16le & 4:1 IMA-ADPCM) and platform playback.
//!
//! Wire header (18 bytes, big-endian, shared with video packets in `super`):
//! - `[0..4]`  `u32` payload length
//! - `[4]`     `u8`  flags (`FLAG_AUDIO = 0x04`)
//! - `[5]`     `u8`  audio format (`0` = PCM s16le interleaved, `1` = IMA-ADPCM 4:1)
//! - `[6..8]`  `u16` `sample_rate / 100` (e.g. `480` => 48,000 Hz)
//! - `[8..10]` `u16` channels (`1` or `2`)
//! - `[10..18]` `u64` presentation timestamp in microseconds
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) const FLAG_AUDIO: u8 = 0x04;
pub(crate) const FORMAT_PCM_S16LE: u8 = 0;
pub(crate) const FORMAT_IMA_ADPCM: u8 = 1;

/// Whether this platform has a live OS audio playback backend.
pub(crate) fn supported() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "windows"
    ))
}

/// Maximum accepted single audio packet payload (512 KiB).
const MAX_AUDIO_PAYLOAD: usize = 512 * 1024;
/// Target ring-buffer ceiling in milliseconds so stale audio is dropped rather than building lag.
const RING_CAPACITY_MS: usize = 150;

const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

const IMA_INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

#[inline]
fn decode_ima_nibble(nibble: u8, predictor: &mut i32, step_index: &mut i32) -> i16 {
    let step = IMA_STEP_TABLE[*step_index as usize];
    let mut diff = step >> 3;
    if nibble & 1 != 0 {
        diff += step >> 2;
    }
    if nibble & 2 != 0 {
        diff += step >> 1;
    }
    if nibble & 4 != 0 {
        diff += step;
    }
    if nibble & 8 != 0 {
        *predictor -= diff;
    } else {
        *predictor += diff;
    }
    *predictor = (*predictor).clamp(i16::MIN as i32, i16::MAX as i32);
    *step_index = (*step_index + IMA_INDEX_TABLE[(nibble & 0x0F) as usize]).clamp(0, 88);
    *predictor as i16
}

/// Decodes one audio packet payload into interleaved signed 16-bit PCM samples in `out`.
///
/// Supports `FORMAT_PCM_S16LE` (`0`) and `FORMAT_IMA_ADPCM` (`1`) for 1 or 2 channels.
/// Returns `false` and leaves `out` empty if the format, channel count, or payload bounds are invalid.
pub(crate) fn decode_audio_packet(
    format: u8,
    channels: u16,
    payload: &[u8],
    out: &mut Vec<i16>,
) -> bool {
    out.clear();
    if !(1..=2).contains(&channels) || payload.is_empty() || payload.len() > MAX_AUDIO_PAYLOAD {
        return false;
    }
    let ch = channels as usize;
    match format {
        FORMAT_PCM_S16LE => {
            let frame_bytes = ch * 2;
            if payload.len() < frame_bytes || !payload.len().is_multiple_of(frame_bytes) {
                return false;
            }
            out.reserve(payload.len() / 2);
            for &chunk in payload.as_chunks::<2>().0 {
                out.push(i16::from_le_bytes(chunk));
            }
            true
        }
        FORMAT_IMA_ADPCM => {
            let header_len = 4 * ch;
            if payload.len() < header_len {
                return false;
            }
            let data = &payload[header_len..];
            if ch == 1 {
                let mut pred = i16::from_le_bytes([payload[0], payload[1]]) as i32;
                let mut idx = (payload[2] as i32).clamp(0, 88);
                out.reserve(1 + data.len() * 2);
                out.push(pred as i16);
                for &byte in data {
                    out.push(decode_ima_nibble(byte & 0x0F, &mut pred, &mut idx));
                    out.push(decode_ima_nibble((byte >> 4) & 0x0F, &mut pred, &mut idx));
                }
            } else {
                let mut pred_l = i16::from_le_bytes([payload[0], payload[1]]) as i32;
                let mut idx_l = (payload[2] as i32).clamp(0, 88);
                let mut pred_r = i16::from_le_bytes([payload[4], payload[5]]) as i32;
                let mut idx_r = (payload[6] as i32).clamp(0, 88);
                out.reserve((1 + data.len()) * 2);
                out.push(pred_l as i16);
                out.push(pred_r as i16);
                for &byte in data {
                    let l = decode_ima_nibble(byte & 0x0F, &mut pred_l, &mut idx_l);
                    let r = decode_ima_nibble((byte >> 4) & 0x0F, &mut pred_r, &mut idx_r);
                    out.push(l);
                    out.push(r);
                }
            }
            true
        }
        _ => false,
    }
}

/// Bounded PCM ring buffer that drops the oldest frames on overflow to cap latency.
pub(crate) struct AudioRingBuffer {
    samples: VecDeque<i16>,
    capacity: usize,
    channels: usize,
}

impl AudioRingBuffer {
    pub(crate) fn new(sample_rate: u32, channels: u16) -> Self {
        let ch = (channels as usize).clamp(1, 2);
        let frames = (sample_rate as usize)
            .saturating_mul(RING_CAPACITY_MS)
            .div_ceil(1000)
            .clamp(512, 48_000);
        let capacity = frames * ch;
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
            channels: ch,
        }
    }

    #[cfg(test)]
    fn with_capacity(capacity_frames: usize, channels: u16) -> Self {
        let ch = (channels as usize).clamp(1, 2);
        let capacity = capacity_frames.max(1) * ch;
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
            channels: ch,
        }
    }

    pub(crate) fn push(&mut self, incoming: &[i16]) {
        if incoming.is_empty() {
            return;
        }
        if incoming.len() >= self.capacity {
            self.samples.clear();
            let keep = self.capacity - (self.capacity % self.channels);
            let start = incoming.len() - keep;
            let aligned = start + ((incoming.len() - start) % self.channels);
            self.samples.extend(&incoming[aligned..]);
            return;
        }
        let needed = self
            .samples
            .len()
            .saturating_add(incoming.len())
            .saturating_sub(self.capacity);
        if needed > 0 {
            let drop_count = needed.div_ceil(self.channels) * self.channels;
            let drop_count = drop_count.min(self.samples.len());
            self.samples.drain(..drop_count);
        }
        self.samples.extend(incoming);
    }

    pub(crate) fn drain(&mut self, dst: &mut [i16], muted: bool, volume: f32) -> usize {
        let vol = volume.clamp(0.0, 1.0);
        let silent = muted || vol <= 0.0;
        let available = self.samples.len().min(dst.len());
        if silent {
            self.samples.drain(..available);
            dst.fill(0);
            return available;
        }
        let unity = (vol - 1.0).abs() <= f32::EPSILON;
        for slot in dst.iter_mut().take(available) {
            let sample = self.samples.pop_front().unwrap_or(0);
            *slot = if unity {
                sample
            } else {
                ((sample as f32) * vol)
                    .round()
                    .clamp(i16::MIN as f32, i16::MAX as f32) as i16
            };
        }
        dst[available..].fill(0);
        available
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.samples.len()
    }
}

struct AudioShared {
    ring: Mutex<AudioRingBuffer>,
    muted: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    stopped: Arc<AtomicBool>,
}

impl AudioShared {
    fn new(
        sample_rate: u32,
        channels: u16,
        muted: Arc<AtomicBool>,
        volume: Arc<AtomicU32>,
        stopped: Arc<AtomicBool>,
    ) -> Self {
        Self {
            ring: Mutex::new(AudioRingBuffer::new(sample_rate, channels)),
            muted,
            volume,
            stopped,
        }
    }

    fn drain_nonblocking(&self, dst: &mut [i16]) {
        let muted = self.muted.load(Ordering::Relaxed) || self.stopped.load(Ordering::Acquire);
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        if let Ok(mut ring) = self.ring.try_lock() {
            ring.drain(dst, muted, volume);
        } else {
            dst.fill(0);
        }
    }
}

/// Lazy-initialized remote audio player driven by the video stream reader thread.
///
/// No OS audio device is opened until the first valid audio packet arrives; dropping the player
/// stops and disposes the platform audio queue cleanly.
pub(crate) struct AudioPlayer {
    muted: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    stopped: Arc<AtomicBool>,
    shared: Option<Arc<AudioShared>>,
    sample_rate: u32,
    channels: u16,
    decode_buf: Vec<i16>,
    backend: Option<Backend>,
    /// True once opening the OS device failed for the current format, avoiding repeated open loops.
    backend_failed: bool,
}

impl AudioPlayer {
    pub(crate) fn new(
        muted: Arc<AtomicBool>,
        volume: Arc<AtomicU32>,
        stopped: Arc<AtomicBool>,
    ) -> Self {
        Self {
            muted,
            volume,
            stopped,
            shared: None,
            sample_rate: 0,
            channels: 0,
            decode_buf: Vec::new(),
            backend: None,
            backend_failed: false,
        }
    }

    /// Decodes one incoming wire audio packet and queues its PCM samples for playback.
    /// Returns `true` when the packet was valid and accepted.
    pub(crate) fn push_packet(
        &mut self,
        format: u8,
        sample_rate: u32,
        channels: u16,
        payload: &[u8],
    ) -> bool {
        if !(8_000..=192_000).contains(&sample_rate) || !(1..=2).contains(&channels) {
            return false;
        }
        if !decode_audio_packet(format, channels, payload, &mut self.decode_buf) {
            return false;
        }
        self.ensure_initialized(sample_rate, channels);
        if let Some(shared) = &self.shared
            && let Ok(mut ring) = shared.ring.lock()
        {
            ring.push(&self.decode_buf);
            #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "windows")))]
            {
                let mut sink = [0i16; 256];
                let muted = self.muted.load(Ordering::Relaxed);
                let vol = f32::from_bits(self.volume.load(Ordering::Relaxed));
                while ring.samples.len() > ring.capacity / 2 {
                    let take = sink.len().min(ring.samples.len());
                    ring.drain(&mut sink[..take], muted, vol);
                }
            }
        }
        true
    }

    fn ensure_initialized(&mut self, sample_rate: u32, channels: u16) {
        let format_changed = self.sample_rate != sample_rate || self.channels != channels;
        if format_changed {
            // Stop and dispose any prior backend before replacing the ring buffer.
            self.backend = None;
            self.backend_failed = false;
            self.sample_rate = sample_rate;
            self.channels = channels;
            self.shared = Some(Arc::new(AudioShared::new(
                sample_rate,
                channels,
                self.muted.clone(),
                self.volume.clone(),
                self.stopped.clone(),
            )));
        }
        if self.backend.is_none()
            && !self.backend_failed
            && let Some(shared) = &self.shared
        {
            match Backend::start(sample_rate, channels, shared.clone()) {
                Some(backend) => self.backend = Some(backend),
                None => self.backend_failed = true,
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod platform {
    use super::AudioShared;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::Arc;

    type AudioQueueRef = *mut c_void;
    type AudioQueueBufferRef = *mut AudioQueueBuffer;
    type OSStatus = i32;

    const AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
    const PCM_FLAG_SIGNED_INTEGER: u32 = 1 << 2;
    const PCM_FLAG_PACKED: u32 = 1 << 3;
    const NUM_BUFFERS: usize = 4;

    #[repr(C)]
    struct AudioStreamBasicDescription {
        sample_rate: f64,
        format_id: u32,
        format_flags: u32,
        bytes_per_packet: u32,
        frames_per_packet: u32,
        bytes_per_frame: u32,
        channels_per_frame: u32,
        bits_per_channel: u32,
        reserved: u32,
    }

    #[repr(C)]
    struct AudioQueueBuffer {
        audio_data_bytes_capacity: u32,
        audio_data: *mut c_void,
        audio_data_byte_size: u32,
        user_data: *mut c_void,
        packet_description_capacity: u32,
        packet_descriptions: *mut c_void,
        packet_description_count: u32,
    }

    type AudioQueueOutputCallback = extern "C" fn(*mut c_void, AudioQueueRef, AudioQueueBufferRef);

    #[link(name = "AudioToolbox", kind = "framework")]
    unsafe extern "C" {
        fn AudioQueueNewOutput(
            format: *const AudioStreamBasicDescription,
            callback: AudioQueueOutputCallback,
            user_data: *mut c_void,
            run_loop: *const c_void,
            run_loop_mode: *const c_void,
            flags: u32,
            out_queue: *mut AudioQueueRef,
        ) -> OSStatus;
        fn AudioQueueAllocateBuffer(
            queue: AudioQueueRef,
            byte_size: u32,
            out_buffer: *mut AudioQueueBufferRef,
        ) -> OSStatus;
        fn AudioQueueEnqueueBuffer(
            queue: AudioQueueRef,
            buffer: AudioQueueBufferRef,
            num_packet_descs: u32,
            packet_descs: *const c_void,
        ) -> OSStatus;
        fn AudioQueueStart(queue: AudioQueueRef, start_time: *const c_void) -> OSStatus;
        fn AudioQueueStop(queue: AudioQueueRef, immediate: u8) -> OSStatus;
        fn AudioQueueDispose(queue: AudioQueueRef, immediate: u8) -> OSStatus;
    }

    extern "C" fn output_callback(
        user_data: *mut c_void,
        queue: AudioQueueRef,
        buffer: AudioQueueBufferRef,
    ) {
        if user_data.is_null() || queue.is_null() || buffer.is_null() {
            return;
        }
        // SAFETY: user_data is the Arc<AudioShared> pointer Backend keeps alive until the queue is
        // disposed; `buffer` belongs to this queue and is ours during the callback, with
        // audio_data_bytes_capacity bytes of allocator-aligned storage.
        unsafe {
            let shared = &*(user_data as *const AudioShared);
            let buf = &mut *buffer;
            let sample_count =
                (buf.audio_data_bytes_capacity as usize) / std::mem::size_of::<i16>();
            if !buf.audio_data.is_null() && sample_count > 0 {
                let dst = std::slice::from_raw_parts_mut(buf.audio_data as *mut i16, sample_count);
                shared.drain_nonblocking(dst);
                buf.audio_data_byte_size = (sample_count * std::mem::size_of::<i16>()) as u32;
            }
            let _ = AudioQueueEnqueueBuffer(queue, buffer, 0, null());
        }
    }

    pub(super) struct Backend {
        queue: AudioQueueRef,
        user_data: *const AudioShared,
    }

    // SAFETY: an AudioQueueRef may be stopped and disposed from any thread, and `user_data` points
    // to an AudioShared, which is Sync (Mutex and atomics).
    unsafe impl Send for Backend {}

    impl Backend {
        pub(super) fn start(
            sample_rate: u32,
            channels: u16,
            shared: Arc<AudioShared>,
        ) -> Option<Self> {
            let ch = channels as u32;
            let bytes_per_frame = ch * 2;
            let asbd = AudioStreamBasicDescription {
                sample_rate: sample_rate as f64,
                format_id: AUDIO_FORMAT_LINEAR_PCM,
                format_flags: PCM_FLAG_SIGNED_INTEGER | PCM_FLAG_PACKED,
                bytes_per_packet: bytes_per_frame,
                frames_per_packet: 1,
                bytes_per_frame,
                channels_per_frame: ch,
                bits_per_channel: 16,
                reserved: 0,
            };
            // 20ms per buffer (960 frames at 48 kHz).
            let frames_per_buf = (sample_rate / 50).clamp(256, 4096);
            let buffer_bytes = frames_per_buf * bytes_per_frame;
            let user_data = Arc::into_raw(shared);
            let mut queue: AudioQueueRef = null_mut();
            // SAFETY: `asbd` and `queue` are locals that outlive the call; `user_data` stays valid
            // until the queue is disposed. A null run loop runs callbacks on the queue's own
            // thread.
            let status = unsafe {
                AudioQueueNewOutput(
                    &asbd,
                    output_callback,
                    user_data as *mut c_void,
                    null(),
                    null(),
                    0,
                    &mut queue,
                )
            };
            if status != 0 || queue.is_null() {
                // SAFETY: no queue was created, so nothing else holds user_data; reclaimed once.
                unsafe { drop(Arc::from_raw(user_data)) };
                return None;
            }
            for _ in 0..NUM_BUFFERS {
                let mut buf: AudioQueueBufferRef = null_mut();
                // SAFETY: queue is the live queue created above; `buf` is a local out-pointer.
                let alloc = unsafe { AudioQueueAllocateBuffer(queue, buffer_bytes, &mut buf) };
                if alloc != 0 || buf.is_null() {
                    // SAFETY: the queue is live and not started; dispose(immediate) runs before
                    // user_data drops.
                    unsafe {
                        AudioQueueDispose(queue, 1);
                        drop(Arc::from_raw(user_data));
                    }
                    return None;
                }
                // SAFETY: buf is a non-null buffer just allocated with buffer_bytes of capacity and
                // not yet enqueued; on failure the queue is disposed before user_data is reclaimed.
                unsafe {
                    if !(*buf).audio_data.is_null() {
                        std::ptr::write_bytes(
                            (*buf).audio_data as *mut u8,
                            0,
                            buffer_bytes as usize,
                        );
                    }
                    (*buf).audio_data_byte_size = buffer_bytes;
                    let enq = AudioQueueEnqueueBuffer(queue, buf, 0, null());
                    if enq != 0 {
                        AudioQueueDispose(queue, 1);
                        drop(Arc::from_raw(user_data));
                        return None;
                    }
                }
            }
            // SAFETY: queue is live and primed; on failure it is stopped and disposed
            // synchronously, so no callback remains when user_data is reclaimed.
            if unsafe { AudioQueueStart(queue, null()) } != 0 {
                unsafe {
                    AudioQueueStop(queue, 1);
                    AudioQueueDispose(queue, 1);
                    drop(Arc::from_raw(user_data));
                }
                return None;
            }
            Some(Self { queue, user_data })
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            // SAFETY: self.queue and self.user_data come from a successful `start`; each is
            // disposed or reclaimed exactly once, after which no callback can run.
            unsafe {
                // Synchronous immediate stop + dispose ensures no callbacks run after this point.
                AudioQueueStop(self.queue, 1);
                AudioQueueDispose(self.queue, 1);
                drop(Arc::from_raw(self.user_data));
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::AudioShared;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

    type HWaveOut = *mut c_void;
    type MMResult = u32;

    const WAVE_MAPPER: u32 = u32::MAX;
    const WAVE_FORMAT_PCM: u16 = 1;
    const CALLBACK_EVENT: u32 = 0x0005_0000;
    const WHDR_DONE: u32 = 0x0000_0001;
    const NUM_BUFFERS: usize = 4;

    #[repr(C, packed)]
    struct WaveFormatEx {
        format_tag: u16,
        channels: u16,
        samples_per_sec: u32,
        avg_bytes_per_sec: u32,
        block_align: u16,
        bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveOutOpen(
            phwo: *mut HWaveOut,
            device_id: u32,
            pwfx: *const WaveFormatEx,
            callback: usize,
            instance: usize,
            fdw_open: u32,
        ) -> MMResult;
        fn waveOutPrepareHeader(hwo: HWaveOut, pwh: *mut WaveHdr, cbwh: u32) -> MMResult;
        fn waveOutUnprepareHeader(hwo: HWaveOut, pwh: *mut WaveHdr, cbwh: u32) -> MMResult;
        fn waveOutWrite(hwo: HWaveOut, pwh: *mut WaveHdr, cbwh: u32) -> MMResult;
        fn waveOutReset(hwo: HWaveOut) -> MMResult;
        fn waveOutClose(hwo: HWaveOut) -> MMResult;
    }

    struct SendHandle(HANDLE);
    // SAFETY: a Win32 event handle is a process-wide kernel handle usable from any thread.
    unsafe impl Send for SendHandle {}
    impl SendHandle {
        fn raw(self) -> HANDLE {
            self.0
        }
    }

    struct SendWaveOut(HWaveOut);
    // SAFETY: the waveOut handle moves to the worker thread, its only user until it closes it.
    unsafe impl Send for SendWaveOut {}
    impl SendWaveOut {
        fn raw(self) -> HWaveOut {
            self.0
        }
    }

    pub(super) struct Backend {
        stop: Arc<AtomicBool>,
        event: SendHandle,
        worker: Option<JoinHandle<()>>,
    }

    impl Backend {
        pub(super) fn start(
            sample_rate: u32,
            channels: u16,
            shared: Arc<AudioShared>,
        ) -> Option<Self> {
            // SAFETY: null security attributes and name are allowed; the result is null-checked.
            let event = unsafe { CreateEventW(null(), 0, 0, null()) };
            if event.is_null() {
                return None;
            }
            let block_align = channels * 2;
            let wfx = WaveFormatEx {
                format_tag: WAVE_FORMAT_PCM,
                channels,
                samples_per_sec: sample_rate,
                avg_bytes_per_sec: sample_rate * (block_align as u32),
                block_align,
                bits_per_sample: 16,
                cb_size: 0,
            };
            let mut hwo: HWaveOut = null_mut();
            // SAFETY: `hwo` and `wfx` are locals that outlive the call; `event` is the live event
            // handle CALLBACK_EVENT signals.
            let res = unsafe {
                waveOutOpen(
                    &mut hwo,
                    WAVE_MAPPER,
                    &wfx,
                    event as usize,
                    0,
                    CALLBACK_EVENT,
                )
            };
            if res != 0 || hwo.is_null() {
                // SAFETY: the event was created above and not shared yet; closed once.
                unsafe { CloseHandle(event) };
                return None;
            }

            let frames_per_buf = (sample_rate / 50).clamp(256, 4096) as usize;
            let samples_per_buf = frames_per_buf * (channels as usize);
            let stop = Arc::new(AtomicBool::new(false));
            let worker_stop = stop.clone();
            let worker_event = SendHandle(event);
            let worker_hwo = SendWaveOut(hwo);

            let worker = std::thread::Builder::new()
                .name("remote-audio-winmm".into())
                .spawn(move || {
                    let hwo = worker_hwo.raw();
                    let ev = worker_event.raw();
                    let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
                    let mut pcm_bufs: Vec<Vec<i16>> = (0..NUM_BUFFERS)
                        .map(|_| vec![0i16; samples_per_buf])
                        .collect();
                    let headers: Vec<*mut WaveHdr> = pcm_bufs
                        .iter_mut()
                        .map(|buf| {
                            Box::into_raw(Box::new(WaveHdr {
                                lp_data: buf.as_mut_ptr() as *mut u8,
                                dw_buffer_length: (buf.len() * std::mem::size_of::<i16>()) as u32,
                                dw_bytes_recorded: 0,
                                dw_user: 0,
                                dw_flags: 0,
                                dw_loops: 0,
                                lp_next: null_mut(),
                                reserved: 0,
                            }))
                        })
                        .collect();
                    let mut prepared = [false; NUM_BUFFERS];
                    for i in 0..NUM_BUFFERS {
                        let hdr = headers[i];
                        // SAFETY: hdr is a live boxed WaveHdr describing pcm_bufs[i]; both outlive
                        // the device, which is reset, unprepared and closed before they are freed;
                        // hwo is open.
                        if unsafe { waveOutPrepareHeader(hwo, hdr, hdr_size) } == 0 {
                            prepared[i] = true;
                            shared.drain_nonblocking(&mut pcm_bufs[i]);
                            // SAFETY: the header was prepared on this open device just above.
                            let _ = unsafe { waveOutWrite(hwo, hdr, hdr_size) };
                        }
                    }
                    while !worker_stop.load(Ordering::Acquire) {
                        // SAFETY: ev stays open until Backend::drop, which joins this thread before
                        // closing it.
                        unsafe { WaitForSingleObject(ev, 25) };
                        if worker_stop.load(Ordering::Acquire) {
                            break;
                        }
                        for i in 0..NUM_BUFFERS {
                            if !prepared[i] {
                                continue;
                            }
                            let hdr = headers[i];
                            // SAFETY: hdr is a live boxed header; the driver sets WHDR_DONE
                            // asynchronously, so read the flag volatile through a raw pointer.
                            let flags =
                                unsafe { std::ptr::read_volatile(&raw const (*hdr).dw_flags) };
                            if (flags & WHDR_DONE) != 0 {
                                shared.drain_nonblocking(&mut pcm_bufs[i]);
                                // SAFETY: WHDR_DONE means the driver handed this prepared header
                                // back, so it may be requeued.
                                let _ = unsafe { waveOutWrite(hwo, hdr, hdr_size) };
                            }
                        }
                    }
                    // SAFETY: reset returns every queued header, so each prepared one can be
                    // unprepared; the device is closed before the headers and pcm_bufs are freed,
                    // and each Box is freed once.
                    unsafe {
                        waveOutReset(hwo);
                        for i in 0..NUM_BUFFERS {
                            if prepared[i] {
                                waveOutUnprepareHeader(hwo, headers[i], hdr_size);
                            }
                        }
                        waveOutClose(hwo);
                        for hdr in headers {
                            drop(Box::from_raw(hdr));
                        }
                    }
                })
                .ok();

            let Some(worker) = worker else {
                // SAFETY: the worker never ran, so hwo and event are still open and owned here
                // alone.
                unsafe {
                    waveOutClose(hwo);
                    CloseHandle(event);
                }
                return None;
            };
            Some(Self {
                stop,
                event: SendHandle(event),
                worker: Some(worker),
            })
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            // SAFETY: the event stays open until the CloseHandle below.
            unsafe { SetEvent(self.event.0) };
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            // SAFETY: the worker has been joined, so nothing else uses the event; closed once.
            unsafe { CloseHandle(self.event.0) };
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "windows")))]
mod platform {
    use super::AudioShared;
    use std::sync::Arc;

    pub(super) struct Backend;

    impl Backend {
        pub(super) fn start(
            _sample_rate: u32,
            _channels: u16,
            _shared: Arc<AudioShared>,
        ) -> Option<Self> {
            Some(Self)
        }
    }
}

use platform::Backend;

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_ima_nibble(sample: i16, predictor: &mut i32, step_index: &mut i32) -> u8 {
        let step = IMA_STEP_TABLE[*step_index as usize];
        let mut diff = sample as i32 - *predictor;
        let mut nibble = 0u8;
        if diff < 0 {
            nibble = 8;
            diff = -diff;
        }
        let mut mask = 4u8;
        let mut temp_step = step;
        for _ in 0..3 {
            if diff >= temp_step {
                nibble |= mask;
                diff -= temp_step;
            }
            temp_step >>= 1;
            mask >>= 1;
        }
        // Update state identically to the decoder so drift cannot accumulate.
        decode_ima_nibble(nibble, predictor, step_index);
        nibble
    }

    fn encode_ima_packet(samples: &[i16], channels: u16, initial_idx: u8) -> Vec<u8> {
        let ch = channels as usize;
        assert!(samples.len() >= ch && samples.len().is_multiple_of(ch));
        let mut out = Vec::new();
        if ch == 1 {
            let mut pred = samples[0] as i32;
            let mut idx = initial_idx as i32;
            out.extend_from_slice(&(pred as i16).to_le_bytes());
            out.push(idx as u8);
            out.push(0);
            let rest = &samples[1..];
            for pair in rest.chunks(2) {
                let lo = encode_ima_nibble(pair[0], &mut pred, &mut idx);
                let hi = if pair.len() > 1 {
                    encode_ima_nibble(pair[1], &mut pred, &mut idx)
                } else {
                    0
                };
                out.push((hi << 4) | (lo & 0x0F));
            }
        } else {
            let mut pred_l = samples[0] as i32;
            let mut idx_l = initial_idx as i32;
            let mut pred_r = samples[1] as i32;
            let mut idx_r = initial_idx as i32;
            out.extend_from_slice(&(pred_l as i16).to_le_bytes());
            out.push(idx_l as u8);
            out.push(0);
            out.extend_from_slice(&(pred_r as i16).to_le_bytes());
            out.push(idx_r as u8);
            out.push(0);
            for frame in samples[2..].as_chunks::<2>().0 {
                let lo = encode_ima_nibble(frame[0], &mut pred_l, &mut idx_l);
                let hi = encode_ima_nibble(frame[1], &mut pred_r, &mut idx_r);
                out.push((hi << 4) | (lo & 0x0F));
            }
        }
        out
    }

    #[test]
    fn ima_adpcm_mono_and_stereo_round_trip() {
        // Exact nibble transition check: predictor = 1000, idx = 10 (step = 19).
        // nibble 0x05 (sign=0, bits=4+1): diff = 19/8 + 19/4 + 19 = 2 + 4 + 19 = 25 -> 1025, idx = 14 (step = 28).
        // nibble 0x0A (sign=1, bits=2):   diff = 28/8 + 28/2 = 3 + 14 = 17 -> 1008, idx = 13.
        let mut exact_pkt = Vec::new();
        exact_pkt.extend_from_slice(&1000i16.to_le_bytes());
        exact_pkt.push(10);
        exact_pkt.push(0);
        exact_pkt.push(0xA5); // lo = 0x05, hi = 0x0A
        let mut decoded = Vec::new();
        assert!(decode_audio_packet(
            FORMAT_IMA_ADPCM,
            1,
            &exact_pkt,
            &mut decoded
        ));
        assert_eq!(decoded, vec![1000, 1025, 1008]);

        // Mono 440 Hz @ 48 kHz sine wave (odd sample count = 1 header sample + 2 * 120 encoded samples).
        let mono: Vec<i16> = (0..241)
            .map(|i| ((i as f32 * 0.058).sin() * 16_000.0) as i16)
            .collect();
        let encoded_mono = encode_ima_packet(&mono, 1, 45);
        assert!(decode_audio_packet(
            FORMAT_IMA_ADPCM,
            1,
            &encoded_mono,
            &mut decoded
        ));
        assert_eq!(decoded.len(), mono.len());
        assert_eq!(decoded[0], mono[0]);
        let max_err_mono = mono
            .iter()
            .zip(&decoded)
            .map(|(&a, &b)| (a as i32 - b as i32).abs())
            .max()
            .unwrap();
        assert!(
            max_err_mono < 1500,
            "mono IMA error too large: {max_err_mono}"
        );

        // Stereo independent left/right waves.
        let mut stereo = Vec::with_capacity(200);
        for i in 0..100 {
            let l = ((i as f32 * 0.058).sin() * 14_000.0) as i16;
            let r = ((i as f32 * 0.082).cos() * 12_000.0) as i16;
            stereo.push(l);
            stereo.push(r);
        }
        let encoded_stereo = encode_ima_packet(&stereo, 2, 45);
        assert!(decode_audio_packet(
            FORMAT_IMA_ADPCM,
            2,
            &encoded_stereo,
            &mut decoded
        ));
        assert_eq!(decoded.len(), stereo.len());
        assert_eq!(decoded[0], stereo[0]);
        assert_eq!(decoded[1], stereo[1]);
        let max_err_stereo = stereo
            .iter()
            .zip(&decoded)
            .map(|(&a, &b)| (a as i32 - b as i32).abs())
            .max()
            .unwrap();
        assert!(
            max_err_stereo < 1500,
            "stereo IMA error too large: {max_err_stereo}"
        );
    }

    #[test]
    fn pcm_s16le_decode_and_corrupt_packet_bounds() {
        let input: Vec<i16> = vec![-32768, -1234, 0, 1234, 32767, 42];
        let bytes: Vec<u8> = input.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = Vec::new();
        assert!(decode_audio_packet(FORMAT_PCM_S16LE, 2, &bytes, &mut out));
        assert_eq!(out, input);

        // Reject invalid channel counts, unknown formats, empty, truncated, or misaligned packets.
        assert!(!decode_audio_packet(FORMAT_PCM_S16LE, 0, &bytes, &mut out));
        assert!(!decode_audio_packet(FORMAT_PCM_S16LE, 3, &bytes, &mut out));
        assert!(!decode_audio_packet(99, 2, &bytes, &mut out));
        assert!(!decode_audio_packet(FORMAT_PCM_S16LE, 2, &[], &mut out));
        assert!(!decode_audio_packet(
            FORMAT_PCM_S16LE,
            2,
            &[1, 2, 3],
            &mut out
        ));
        assert!(!decode_audio_packet(
            FORMAT_IMA_ADPCM,
            1,
            &[0, 0, 0],
            &mut out
        ));
        assert!(!decode_audio_packet(FORMAT_IMA_ADPCM, 2, &[0; 7], &mut out));
        assert!(out.is_empty());

        // Out-of-range step index (> 88) in IMA header is clamped safely without panicking.
        let mut corrupt_idx = vec![0u8; 9];
        corrupt_idx[2] = 255;
        corrupt_idx[6] = 200;
        corrupt_idx[8] = 0xFF;
        assert!(decode_audio_packet(
            FORMAT_IMA_ADPCM,
            2,
            &corrupt_idx,
            &mut out
        ));
        assert_eq!(out.len(), 4);
    }

    #[test]
    fn ring_buffer_drops_oldest_on_overflow_and_mute_silences_output() {
        let mut ring = AudioRingBuffer::with_capacity(4, 2); // 8 samples (4 stereo frames)
        ring.push(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(ring.len(), 6);
        // Pushing 6 more samples overflows capacity 8: oldest 4 samples (2 frames) are dropped.
        ring.push(&[7, 8, 9, 10, 11, 12]);
        assert_eq!(ring.len(), 8);
        let mut dst = [0i16; 8];
        let drained = ring.drain(&mut dst, false, 1.0);
        assert_eq!(drained, 8);
        assert_eq!(dst, [5, 6, 7, 8, 9, 10, 11, 12]);

        // Mute drains buffered samples while outputting silence, and volume scales output.
        ring.push(&[1000, -1000, 2000, -2000]);
        let mut muted_out = [99i16; 4];
        assert_eq!(ring.drain(&mut muted_out, true, 1.0), 4);
        assert_eq!(muted_out, [0, 0, 0, 0]);
        assert_eq!(ring.len(), 0);

        ring.push(&[1000, -1000]);
        let mut half_out = [0i16; 4];
        assert_eq!(ring.drain(&mut half_out, false, 0.5), 2);
        assert_eq!(half_out, [500, -500, 0, 0]);
    }
}
