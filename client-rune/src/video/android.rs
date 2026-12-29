//! Android NDK `AMediaCodec` hardware video decoder (H.264 & HEVC Annex B -> NV12).
use super::{Codec, Decoded, Nv12Frame, units};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null_mut;

#[repr(C)]
struct AMediaCodec {
    _private: [u8; 0],
}

#[repr(C)]
struct AMediaFormat {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Default)]
struct AMediaCodecBufferInfo {
    offset: i32,
    size: i32,
    presentation_time_us: i64,
    flags: u32,
}

const AMEDIACODEC_INFO_TRY_AGAIN_LATER: isize = -1;
const AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED: isize = -2;
const AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED: isize = -3;

const COLOR_FORMAT_YUV420_PLANAR: i32 = 19;
const COLOR_FORMAT_YUV420_SEMIPLANAR: i32 = 21;
const COLOR_FORMAT_YUV420_FLEXIBLE: i32 = 0x7F42_0888;
const COLOR_RANGE_FULL: i32 = 1;

#[link(name = "mediandk")]
unsafe extern "C" {
    fn AMediaCodec_createDecoderByType(mime_type: *const c_char) -> *mut AMediaCodec;
    fn AMediaCodec_configure(
        codec: *mut AMediaCodec,
        format: *const AMediaFormat,
        surface: *mut c_void,
        crypto: *mut c_void,
        flags: u32,
    ) -> i32;
    fn AMediaCodec_start(codec: *mut AMediaCodec) -> i32;
    fn AMediaCodec_stop(codec: *mut AMediaCodec) -> i32;
    fn AMediaCodec_delete(codec: *mut AMediaCodec) -> i32;
    fn AMediaCodec_dequeueInputBuffer(codec: *mut AMediaCodec, timeout_us: i64) -> isize;
    fn AMediaCodec_getInputBuffer(
        codec: *mut AMediaCodec,
        idx: usize,
        out_size: *mut usize,
    ) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(
        codec: *mut AMediaCodec,
        idx: usize,
        offset: usize,
        size: usize,
        time: u64,
        flags: u32,
    ) -> i32;
    fn AMediaCodec_dequeueOutputBuffer(
        codec: *mut AMediaCodec,
        info: *mut AMediaCodecBufferInfo,
        timeout_us: i64,
    ) -> isize;
    fn AMediaCodec_getOutputBuffer(
        codec: *mut AMediaCodec,
        idx: usize,
        out_size: *mut usize,
    ) -> *mut u8;
    fn AMediaCodec_releaseOutputBuffer(codec: *mut AMediaCodec, idx: usize, render: bool) -> i32;
    fn AMediaCodec_getOutputFormat(codec: *mut AMediaCodec) -> *mut AMediaFormat;

    fn AMediaFormat_new() -> *mut AMediaFormat;
    fn AMediaFormat_delete(format: *mut AMediaFormat) -> i32;
    fn AMediaFormat_setString(format: *mut AMediaFormat, name: *const c_char, value: *const c_char);
    fn AMediaFormat_setInt32(format: *mut AMediaFormat, name: *const c_char, value: i32);
    fn AMediaFormat_setBuffer(
        format: *mut AMediaFormat,
        name: *const c_char,
        data: *const c_void,
        size: usize,
    );
    fn AMediaFormat_getInt32(format: *mut AMediaFormat, name: *const c_char, out: *mut i32)
    -> bool;
}

struct OutputFormat {
    width: usize,
    height: usize,
    stride: usize,
    slice_height: usize,
    crop_left: usize,
    crop_top: usize,
    crop_right: usize,
    crop_bottom: usize,
    color_format: i32,
    full_range: bool,
}

impl Default for OutputFormat {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            stride: 0,
            slice_height: 0,
            crop_left: 0,
            crop_top: 0,
            crop_right: 0,
            crop_bottom: 0,
            color_format: COLOR_FORMAT_YUV420_SEMIPLANAR,
            full_range: false,
        }
    }
}

pub(super) struct Decoder {
    codec: Codec,
    media_codec: *mut AMediaCodec,
    started: bool,
    format: OutputFormat,
}

// SAFETY: AMediaCodec may be driven from any thread as long as calls are not concurrent; the
// Decoder owns its codec exclusively and only uses it through &mut self or Drop.
unsafe impl Send for Decoder {}

impl Decoder {
    pub(super) fn new(codec: Codec) -> Result<Self, String> {
        let mime = Self::mime(codec);
        // SAFETY: `mime` is a 'static NUL-terminated C string; the result is null-checked.
        let media_codec = unsafe { AMediaCodec_createDecoderByType(mime.as_ptr()) };
        if media_codec.is_null() {
            return Err(format!("AMediaCodec unavailable for {codec:?}"));
        }
        Ok(Self {
            codec,
            media_codec,
            started: false,
            format: OutputFormat::default(),
        })
    }

    fn mime(codec: Codec) -> &'static CStr {
        match codec {
            Codec::H264 => c"video/avc",
            Codec::Hevc => c"video/hevc",
        }
    }

    fn recreate_codec(&mut self) -> Result<(), String> {
        if !self.media_codec.is_null() {
            // SAFETY: media_codec is non-null and owned by self; it is stopped only if started,
            // deleted once, then nulled below.
            unsafe {
                if self.started {
                    let _ = AMediaCodec_stop(self.media_codec);
                }
                let _ = AMediaCodec_delete(self.media_codec);
            }
            self.media_codec = null_mut();
            self.started = false;
        }
        let mime = Self::mime(self.codec);
        // SAFETY: `mime` is a 'static NUL-terminated C string; the result is null-checked.
        let media_codec = unsafe { AMediaCodec_createDecoderByType(mime.as_ptr()) };
        if media_codec.is_null() {
            return Err(format!("AMediaCodec unavailable for {:?}", self.codec));
        }
        self.media_codec = media_codec;
        Ok(())
    }

    fn start_with_csd(&mut self, picture: &[u8], size: [u32; 2]) -> Result<bool, String> {
        let nal_units = units(picture);
        let mut csd0 = Vec::new();
        let mut csd1 = Vec::new();
        for unit in nal_units {
            if !self.codec.parameter_set(unit) {
                continue;
            }
            match self.codec {
                Codec::H264 => {
                    let nal_type = unit[0] & 0x1F;
                    let target = if nal_type == 8 { &mut csd1 } else { &mut csd0 };
                    target.extend_from_slice(&[0, 0, 0, 1]);
                    target.extend_from_slice(unit);
                }
                Codec::Hevc => {
                    csd0.extend_from_slice(&[0, 0, 0, 1]);
                    csd0.extend_from_slice(unit);
                }
            }
        }
        if csd0.is_empty() || (self.codec == Codec::H264 && csd1.is_empty()) {
            return Ok(false);
        }
        let width = i32::try_from(size[0])
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(1920);
        let height = i32::try_from(size[1])
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(1080);
        let mut configured = false;
        for color_format in [COLOR_FORMAT_YUV420_SEMIPLANAR, COLOR_FORMAT_YUV420_FLEXIBLE] {
            if self.media_codec.is_null() {
                self.recreate_codec()?;
            }
            if self.try_configure(&csd0, &csd1, width, height, color_format) {
                configured = true;
                break;
            }
            let _ = self.recreate_codec();
        }
        if !configured {
            return Err("AMediaCodec_configure failed".into());
        }
        // SAFETY: media_codec is the non-null codec owned by self, configured just above.
        if unsafe { AMediaCodec_start(self.media_codec) } != 0 {
            let _ = self.recreate_codec();
            return Err("AMediaCodec_start failed".into());
        }
        self.started = true;
        Ok(true)
    }

    fn try_configure(
        &self,
        csd0: &[u8],
        csd1: &[u8],
        width: i32,
        height: i32,
        color_format: i32,
    ) -> bool {
        // SAFETY: no preconditions; the result is null-checked.
        let fmt = unsafe { AMediaFormat_new() };
        if fmt.is_null() {
            return false;
        }
        // SAFETY: fmt is non-null and freed only at the end of this block; keys are 'static C
        // strings, the csd slices outlive the calls (the NDK copies them), and the caller ensured
        // media_codec is non-null.
        unsafe {
            AMediaFormat_setString(fmt, c"mime".as_ptr(), Self::mime(self.codec).as_ptr());
            AMediaFormat_setInt32(fmt, c"width".as_ptr(), width);
            AMediaFormat_setInt32(fmt, c"height".as_ptr(), height);
            AMediaFormat_setInt32(fmt, c"color-format".as_ptr(), color_format);
            AMediaFormat_setInt32(fmt, c"low-latency".as_ptr(), 1);
            if !csd0.is_empty() {
                AMediaFormat_setBuffer(fmt, c"csd-0".as_ptr(), csd0.as_ptr().cast(), csd0.len());
            }
            if !csd1.is_empty() {
                AMediaFormat_setBuffer(fmt, c"csd-1".as_ptr(), csd1.as_ptr().cast(), csd1.len());
            }
            let status = AMediaCodec_configure(self.media_codec, fmt, null_mut(), null_mut(), 0);
            AMediaFormat_delete(fmt);
            status == 0
        }
    }

    fn update_output_format(&mut self) {
        // SAFETY: media_codec is the started, non-null codec owned by self; the result is
        // null-checked.
        let fmt = unsafe { AMediaCodec_getOutputFormat(self.media_codec) };
        if fmt.is_null() {
            return;
        }
        let get_i32 = |key: &CStr| -> Option<i32> {
            let mut val = 0i32;
            // SAFETY: fmt stays valid until AMediaFormat_delete below; `key` is a C string, `val` a
            // local.
            unsafe { AMediaFormat_getInt32(fmt, key.as_ptr(), &mut val) }.then_some(val)
        };
        let width = get_i32(c"width").unwrap_or(0).max(0) as usize;
        let height = get_i32(c"height").unwrap_or(0).max(0) as usize;
        let stride = get_i32(c"stride").unwrap_or(width as i32).max(width as i32) as usize;
        let slice_height = get_i32(c"slice-height")
            .unwrap_or(height as i32)
            .max(height as i32) as usize;
        let crop_left = get_i32(c"crop-left").unwrap_or(0).max(0) as usize;
        let crop_top = get_i32(c"crop-top").unwrap_or(0).max(0) as usize;
        let crop_right = get_i32(c"crop-right")
            .filter(|&r| r >= crop_left as i32)
            .map_or(width.saturating_sub(1), |r| r as usize);
        let crop_bottom = get_i32(c"crop-bottom")
            .filter(|&b| b >= crop_top as i32)
            .map_or(height.saturating_sub(1), |b| b as usize);
        let color_format = get_i32(c"color-format").unwrap_or(COLOR_FORMAT_YUV420_SEMIPLANAR);
        let full_range = get_i32(c"color-range") == Some(COLOR_RANGE_FULL);
        // SAFETY: fmt came from AMediaCodec_getOutputFormat, which leaves deletion to us; deleted
        // once.
        unsafe { AMediaFormat_delete(fmt) };

        self.format = OutputFormat {
            width,
            height,
            stride,
            slice_height,
            crop_left,
            crop_top,
            crop_right,
            crop_bottom,
            color_format,
            full_range,
        };
    }

    pub(super) fn decode(
        &mut self,
        picture: &[u8],
        _key: bool,
        micros: u64,
        size: [u32; 2],
    ) -> Result<Option<Box<dyn Decoded>>, String> {
        if picture.is_empty() {
            return Ok(None);
        }
        if !self.started && !self.start_with_csd(picture, size)? {
            return Ok(None);
        }

        // SAFETY: media_codec is non-null and started (ensured just above).
        let in_idx = unsafe { AMediaCodec_dequeueInputBuffer(self.media_codec, 10_000) };
        if in_idx >= 0 {
            let mut cap = 0usize;
            // SAFETY: in_idx is a non-negative index just dequeued from this codec; `cap` is a
            // local.
            let ptr =
                unsafe { AMediaCodec_getInputBuffer(self.media_codec, in_idx as usize, &mut cap) };
            if !ptr.is_null() && cap >= picture.len() {
                // SAFETY: ptr is this codec's input buffer of `cap` >= picture.len() bytes,
                // distinct from `picture`; the index is queued back exactly once.
                unsafe {
                    std::ptr::copy_nonoverlapping(picture.as_ptr(), ptr, picture.len());
                    let _ = AMediaCodec_queueInputBuffer(
                        self.media_codec,
                        in_idx as usize,
                        0,
                        picture.len(),
                        micros,
                        0,
                    );
                }
            } else {
                // SAFETY: hands the dequeued input index back empty, exactly once.
                unsafe {
                    let _ = AMediaCodec_queueInputBuffer(
                        self.media_codec,
                        in_idx as usize,
                        0,
                        0,
                        micros,
                        0,
                    );
                }
            }
        }

        let mut latest: Option<Box<dyn Decoded>> = None;
        let mut timeout_us = 5_000i64;
        for _ in 0..8 {
            let mut info = AMediaCodecBufferInfo::default();
            // SAFETY: media_codec is started and non-null; `info` is a local out-parameter.
            let out_idx =
                unsafe { AMediaCodec_dequeueOutputBuffer(self.media_codec, &mut info, timeout_us) };
            timeout_us = 0;
            if out_idx == AMEDIACODEC_INFO_TRY_AGAIN_LATER {
                break;
            }
            if out_idx == AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED {
                self.update_output_format();
                continue;
            }
            if out_idx == AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED {
                continue;
            }
            if out_idx < 0 {
                break;
            }
            let mut buf_cap = 0usize;
            // SAFETY: out_idx is a non-negative index just dequeued from this codec.
            let ptr = unsafe {
                AMediaCodec_getOutputBuffer(self.media_codec, out_idx as usize, &mut buf_cap)
            };
            if !ptr.is_null() && info.offset >= 0 && info.size > 0 {
                let start = info.offset as usize;
                let end = start.saturating_add(info.size as usize).min(buf_cap);
                if end > start {
                    // SAFETY: ptr is the output buffer of `buf_cap` bytes and start < end <=
                    // buf_cap; the slice is gone before the buffer is released below.
                    let bytes = unsafe { std::slice::from_raw_parts(ptr.add(start), end - start) };
                    if let Some(frame) = self.extract_nv12(bytes) {
                        latest = Some(Box::new(frame));
                    }
                }
            }
            // SAFETY: releases the output index dequeued above exactly once; no slice into it
            // remains.
            unsafe {
                let _ = AMediaCodec_releaseOutputBuffer(self.media_codec, out_idx as usize, false);
            }
        }
        Ok(latest)
    }

    fn extract_nv12(&self, src: &[u8]) -> Option<Nv12Frame> {
        let f = &self.format;
        if f.width == 0 || f.height == 0 {
            return None;
        }
        let crop_w = f
            .crop_right
            .checked_sub(f.crop_left)?
            .saturating_add(1)
            .min(f.width);
        let crop_h = f
            .crop_bottom
            .checked_sub(f.crop_top)?
            .saturating_add(1)
            .min(f.height);
        if crop_w == 0 || crop_h == 0 {
            return None;
        }
        let stride = f.stride.max(f.width);
        let slice_h = f.slice_height.max(f.height);
        let chroma_w = crop_w.div_ceil(2);
        let chroma_h = crop_h.div_ceil(2);
        let out_chroma_row = chroma_w.checked_mul(2)?;
        let out_luma_len = crop_w.checked_mul(crop_h)?;
        let out_chroma_len = out_chroma_row.checked_mul(chroma_h)?;
        let mut out = vec![0u8; out_luma_len.checked_add(out_chroma_len)?];

        // Copy cropped luma plane.
        for row in 0..crop_h {
            let src_off = f
                .crop_top
                .checked_add(row)?
                .checked_mul(stride)?
                .checked_add(f.crop_left)?;
            let src_end = src_off.checked_add(crop_w)?;
            if src_end > src.len() {
                return None;
            }
            let dst_off = row * crop_w;
            out[dst_off..dst_off + crop_w].copy_from_slice(&src[src_off..src_end]);
        }

        let uv_base = stride.checked_mul(slice_h)?;
        if f.color_format == COLOR_FORMAT_YUV420_PLANAR {
            // I420 planar: interleave U and V into NV12 chroma.
            let uv_stride = stride.div_ceil(2);
            let uv_slice_h = slice_h.div_ceil(2);
            let v_base = uv_base.checked_add(uv_stride.checked_mul(uv_slice_h)?)?;
            let c_top = f.crop_top / 2;
            let c_left = f.crop_left / 2;
            for row in 0..chroma_h {
                let c_row = c_top.checked_add(row)?;
                let u_off = uv_base
                    .checked_add(c_row.checked_mul(uv_stride)?)?
                    .checked_add(c_left)?;
                let v_off = v_base
                    .checked_add(c_row.checked_mul(uv_stride)?)?
                    .checked_add(c_left)?;
                if u_off.checked_add(chroma_w)? > src.len()
                    || v_off.checked_add(chroma_w)? > src.len()
                {
                    return None;
                }
                let dst_row = out_luma_len + row * out_chroma_row;
                for col in 0..chroma_w {
                    out[dst_row + col * 2] = src[u_off + col];
                    out[dst_row + col * 2 + 1] = src[v_off + col];
                }
            }
        } else {
            // NV12 semi-planar: copy interleaved UV rows directly.
            let c_top = f.crop_top / 2;
            let c_left_bytes = (f.crop_left / 2) * 2;
            for row in 0..chroma_h {
                let src_off = uv_base
                    .checked_add(c_top.checked_add(row)?.checked_mul(stride)?)?
                    .checked_add(c_left_bytes)?;
                let src_end = src_off.checked_add(out_chroma_row)?;
                if src_end > src.len() {
                    return None;
                }
                let dst_off = out_luma_len + row * out_chroma_row;
                out[dst_off..dst_off + out_chroma_row].copy_from_slice(&src[src_off..src_end]);
            }
        }

        Some(Nv12Frame {
            data: out,
            luma_row: crop_w,
            chroma_offset: out_luma_len,
            chroma_row: out_chroma_row,
            size: [crop_w as u32, crop_h as u32],
            full_range: f.full_range,
        })
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if !self.media_codec.is_null() {
            // SAFETY: non-null codec owned by self; stopped only if started, deleted exactly once.
            unsafe {
                if self.started {
                    let _ = AMediaCodec_stop(self.media_codec);
                }
                let _ = AMediaCodec_delete(self.media_codec);
            }
        }
    }
}
