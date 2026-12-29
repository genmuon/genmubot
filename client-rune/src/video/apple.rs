//! VideoToolbox: Annex B pictures in, the decoder's own NV12 buffers out, no copy on the way.
use super::{Codec, Decoded, Planes};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

type Ref = *const c_void;
type Status = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct Time {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

#[repr(C)]
struct Callback {
    output: extern "C" fn(*mut c_void, *mut c_void, Status, u32, Ref, Time, Time),
    refcon: *mut c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: Ref);
    fn CFRetain(cf: Ref) -> Ref;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        allocator: Ref,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        header: i32,
        extensions: Ref,
        out: *mut Ref,
    ) -> Status;
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: Ref,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        header: i32,
        out: *mut Ref,
    ) -> Status;
    fn CMBlockBufferCreateWithMemoryBlock(
        allocator: Ref,
        memory: *mut c_void,
        length: usize,
        block_allocator: Ref,
        custom: *const c_void,
        offset: usize,
        data_length: usize,
        flags: u32,
        out: *mut Ref,
    ) -> Status;
    fn CMBlockBufferReplaceDataBytes(
        source: *const c_void,
        block: Ref,
        offset: usize,
        length: usize,
    ) -> Status;
    fn CMSampleBufferCreateReady(
        allocator: Ref,
        data: Ref,
        format: Ref,
        samples: isize,
        timings: isize,
        timing: *const c_void,
        sizes_count: isize,
        sizes: *const usize,
        out: *mut Ref,
    ) -> Status;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTDecompressionSessionCreate(
        allocator: Ref,
        format: Ref,
        decoder: Ref,
        attributes: Ref,
        callback: *const Callback,
        out: *mut Ref,
    ) -> Status;
    fn VTDecompressionSessionDecodeFrame(
        session: Ref,
        sample: Ref,
        flags: u32,
        frame: *mut c_void,
        info: *mut u32,
    ) -> Status;
    fn VTDecompressionSessionCanAcceptFormatDescription(session: Ref, format: Ref) -> u8;
    fn VTDecompressionSessionInvalidate(session: Ref);
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferLockBaseAddress(buffer: Ref, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: Ref, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddressOfPlane(buffer: Ref, plane: usize) -> *const u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(buffer: Ref, plane: usize) -> usize;
    fn CVPixelBufferGetWidthOfPlane(buffer: Ref, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(buffer: Ref, plane: usize) -> usize;
    fn CVPixelBufferGetPixelFormatType(buffer: Ref) -> u32;
}

const READ_ONLY: u64 = 1;
/// '420v' and '420f': 8-bit 4:2:0, video and full range.
const VIDEO_RANGE: u32 = u32::from_be_bytes(*b"420v");
const FULL_RANGE: u32 = u32::from_be_bytes(*b"420f");

/// A decoded picture the decoder hands over; released when dropped.
struct Buffer(Ref);
// SAFETY: the CVPixelBuffer is a CoreFoundation object with thread-safe retain/release; it is only
// read under a read-only lock and released by whichever thread owns the Buffer.
unsafe impl Send for Buffer {}
impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: self.0 holds the +1 reference CFRetain took in `decoded`; released exactly once.
        unsafe { CFRelease(self.0) }
    }
}

impl Decoded for Buffer {
    fn planes(&self, read: &mut dyn FnMut(Planes<'_>)) {
        let b = self.0;
        // SAFETY: `b` is a retained, live CVPixelBuffer. Its base address is locked read-only
        // before any plane pointer is read, each slice spans bytes-per-row * height of its plane,
        // and the slices are only lent to `read` before the matching unlock.
        unsafe {
            let format = CVPixelBufferGetPixelFormatType(b);
            if (format != VIDEO_RANGE && format != FULL_RANGE)
                || CVPixelBufferLockBaseAddress(b, READ_ONLY) != 0
            {
                return;
            }
            let plane = |n: usize| -> Option<(&[u8], usize, [u32; 2])> {
                let ptr = CVPixelBufferGetBaseAddressOfPlane(b, n);
                if ptr.is_null() {
                    return None;
                }
                let (w, h, row) = (
                    CVPixelBufferGetWidthOfPlane(b, n),
                    CVPixelBufferGetHeightOfPlane(b, n),
                    CVPixelBufferGetBytesPerRowOfPlane(b, n),
                );
                let len = row.checked_mul(h)?;
                if w == 0 || h == 0 || len == 0 {
                    return None;
                }
                Some((
                    std::slice::from_raw_parts(ptr, len),
                    row,
                    [w as u32, h as u32],
                ))
            };
            if let (Some(luma), Some(chroma)) = (plane(0), plane(1)) {
                let expected_chroma = [luma.2[0].div_ceil(2), luma.2[1].div_ceil(2)];
                if luma.1 >= luma.2[0] as usize
                    && chroma.2 == expected_chroma
                    && chroma.1 >= (chroma.2[0] as usize).saturating_mul(2)
                {
                    read(Planes {
                        luma: luma.0,
                        luma_row: luma.1,
                        size: luma.2,
                        chroma: chroma.0,
                        chroma_row: chroma.1,
                        full_range: format == FULL_RANGE,
                    });
                }
            }
            CVPixelBufferUnlockBaseAddress(b, READ_ONLY);
        }
    }
}

type Out = Arc<Mutex<Option<Box<dyn Decoded>>>>;

extern "C" fn decoded(
    refcon: *mut c_void,
    _: *mut c_void,
    status: Status,
    _: u32,
    image: Ref,
    _: Time,
    _: Time,
) {
    if status != 0 || image.is_null() {
        return;
    }
    // SAFETY: refcon is `Arc::as_ptr(&self.out)` from `describe`; the Decoder keeps that Arc alive
    // and invalidates the session in `close` before dropping it, so the Mutex outlives every call.
    let out = unsafe { &*(refcon as *const Mutex<Option<Box<dyn Decoded>>>) };
    // Latest wins: a picture the screen hasn't drawn yet goes back to the decoder's pool.
    if let Ok(mut slot) = out.lock() {
        // SAFETY: `image` is a non-null CVImageBuffer valid for this callback; the +1 reference
        // taken here is released by `Buffer::drop`.
        *slot = Some(Box::new(Buffer(unsafe { CFRetain(image) })));
    }
}

pub(super) struct Decoder {
    out: Out,
    session: Option<Ref>,
    format: Option<Ref>,
    sets: Vec<Vec<u8>>,
    codec: Codec,
    /// Length-prefixed units, reused from picture to picture.
    sample: Vec<u8>,
}
// SAFETY: the session and format description are CoreFoundation objects usable from any thread; the
// Decoder owns them exclusively and only touches them through &mut self.
unsafe impl Send for Decoder {}

impl Decoder {
    pub(super) fn new(out: Out) -> Self {
        Decoder {
            out,
            session: None,
            format: None,
            sets: Vec::new(),
            codec: Codec::Hevc,
            sample: Vec::new(),
        }
    }

    fn close(&mut self) {
        self.sets.clear();
        // SAFETY: session and format were created by this Decoder and are taken out of their
        // Options, so each is invalidated/released exactly once.
        unsafe {
            if let Some(session) = self.session.take() {
                VTDecompressionSessionInvalidate(session);
                CFRelease(session);
            }
            if let Some(format) = self.format.take() {
                CFRelease(format);
            }
        }
    }

    /// False when nothing can be shown from this picture: no key picture yet, or the decoder
    /// refused it.
    pub(super) fn decode(&mut self, codec: Codec, units: &[&[u8]]) -> bool {
        let sets: Vec<Vec<u8>> = units
            .iter()
            .filter(|u| codec.parameter_set(u))
            .map(|u| u.to_vec())
            .collect();
        if !sets.is_empty()
            && (sets != self.sets || codec != self.codec)
            && !self.describe(codec, sets)
        {
            return false;
        }
        let (Some(session), Some(format)) = (self.session, self.format) else {
            return false;
        };
        self.sample.clear();
        for unit in units.iter().filter(|u| !codec.parameter_set(u)) {
            self.sample
                .extend_from_slice(&(unit.len() as u32).to_be_bytes());
            self.sample.extend_from_slice(unit);
        }
        if self.sample.is_empty() {
            return true;
        }
        // SAFETY: out-pointers are locals; `block` is created with `length` bytes before
        // `self.sample` (also `length` bytes) is copied in; `session` and `format` are live refs
        // owned by self; each created object is released once. Flags 0 make the decode synchronous.
        unsafe {
            let length = self.sample.len();
            let mut block = std::ptr::null();
            if CMBlockBufferCreateWithMemoryBlock(
                std::ptr::null(),
                std::ptr::null_mut(),
                length,
                std::ptr::null(),
                std::ptr::null(),
                0,
                length,
                0,
                &mut block,
            ) != 0
            {
                return false;
            }
            let mut sample = std::ptr::null();
            let ok = CMBlockBufferReplaceDataBytes(self.sample.as_ptr().cast(), block, 0, length)
                == 0
                && CMSampleBufferCreateReady(
                    std::ptr::null(),
                    block,
                    format,
                    1,
                    0,
                    std::ptr::null(),
                    1,
                    &length,
                    &mut sample,
                ) == 0;
            CFRelease(block);
            if !ok {
                return false;
            }
            let decoded = VTDecompressionSessionDecodeFrame(
                session,
                sample,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            CFRelease(sample);
            decoded == 0
        }
    }

    fn describe(&mut self, codec: Codec, sets: Vec<Vec<u8>>) -> bool {
        let pointers: Vec<*const u8> = sets.iter().map(|s| s.as_ptr()).collect();
        let sizes: Vec<usize> = sets.iter().map(Vec::len).collect();
        let mut format = std::ptr::null();
        // SAFETY: `pointers` and `sizes` hold sets.len() entries into `sets`, which outlives the
        // call; `format` is a local out-pointer; 4 is the length-prefix size `decode` writes.
        let made = unsafe {
            match codec {
                Codec::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    std::ptr::null(),
                    sets.len(),
                    pointers.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    std::ptr::null(),
                    &mut format,
                ),
                Codec::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    std::ptr::null(),
                    sets.len(),
                    pointers.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut format,
                ),
            }
        };
        if made != 0 {
            return false;
        }
        // SAFETY: `s` is the live session owned by self and `format` was just created above.
        let keeps = self.session.is_some_and(|s| {
            codec == self.codec
                && unsafe { VTDecompressionSessionCanAcceptFormatDescription(s, format) } != 0
        });
        if keeps {
            // SAFETY: a session always comes with a format, so the replaced ref exists and is
            // released once.
            unsafe { CFRelease(self.format.replace(format).unwrap()) };
        } else {
            self.close();
            self.format = Some(format);
            let callback = Callback {
                output: decoded,
                refcon: Arc::as_ptr(&self.out) as *mut c_void,
            };
            let mut session = std::ptr::null();
            // SAFETY: `format` is live, and `callback` and `session` are locals that outlive the
            // call (the record is copied); refcon stays valid as argued in `decoded`.
            if unsafe {
                VTDecompressionSessionCreate(
                    std::ptr::null(),
                    format,
                    std::ptr::null(),
                    std::ptr::null(),
                    &callback,
                    &mut session,
                )
            } != 0
            {
                self.close();
                return false;
            }
            self.session = Some(session);
        }
        self.sets = sets;
        self.codec = codec;
        true
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.close();
    }
}
