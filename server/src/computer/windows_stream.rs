//! Remote screen video + system audio framing, IMA-ADPCM codec, NV12 pixel conversion,
//! and Windows hardware capture (DXGI Desktop Duplication with GDI fallback), Media Foundation
//! H.264/HEVC encoding, and WASAPI loopback audio streaming.
//!
//! Wire protocol (18-byte big-endian header, matching macOS helper & client byte-for-byte):
//! - `[0..4]`   `u32` payload_len
//! - `[4]`      `u8`  flags: `0x01` keyframe, `0x02` HEVC, `0x04` audio packet
//! - `[5]`      `u8`  reserved (0 for video) / audio_format (`0` = PCM s16le, `1` = IMA-ADPCM 4:1)
//! - `[6..8]`   `u16` video width  | audio `sample_rate / 100` (e.g. `480` = 48000 Hz)
//! - `[8..10]`  `u16` video height | audio `channels` (`1` or `2`)
//! - `[10..18]` `u64` micros (PTS)
//! - `[18..]`   payload

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const HEADER_LEN: usize = 18;
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const FLAG_KEYFRAME: u8 = 0x01;
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const FLAG_HEVC: u8 = 0x02;
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const FLAG_AUDIO: u8 = 0x04;
#[cfg(test)]
pub(super) const AUDIO_FORMAT_PCM_S16LE: u8 = 0;
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const AUDIO_FORMAT_IMA_ADPCM: u8 = 1;

const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

const IMA_INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// Frames an encoded H.264/HEVC Annex B video payload with the 18-byte wire header.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn encode_video_frame(
    payload: &[u8],
    key: bool,
    hevc: bool,
    width: u16,
    height: u16,
    micros: u64,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    let flags = (if key { FLAG_KEYFRAME } else { 0 }) | (if hevc { FLAG_HEVC } else { 0 });
    out.extend_from_slice(&len.to_be_bytes());
    out.push(flags);
    out.push(0);
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&micros.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Frames an audio payload with the 18-byte wire header (`flags = 0x04`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn encode_audio_frame(
    payload: &[u8],
    format: u8,
    sample_rate: u32,
    channels: u16,
    micros: u64,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    let rate_centi = u16::try_from(sample_rate / 100).unwrap_or(u16::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.push(FLAG_AUDIO);
    out.push(format);
    out.extend_from_slice(&rate_centi.to_be_bytes());
    out.extend_from_slice(&channels.to_be_bytes());
    out.extend_from_slice(&micros.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[inline]
#[cfg_attr(not(windows), allow(dead_code))]
fn ima_encode_sample(sample: i16, predictor: &mut i32, index: &mut i32) -> u8 {
    let step = IMA_STEP_TABLE[*index as usize];
    let mut diff = i32::from(sample) - *predictor;
    let mut nibble = 0u8;
    if diff < 0 {
        nibble = 8;
        diff = -diff;
    }
    let mut vpdiff = step >> 3;
    if diff >= step {
        nibble |= 4;
        diff -= step;
        vpdiff += step;
    }
    let step2 = step >> 1;
    if diff >= step2 {
        nibble |= 2;
        diff -= step2;
        vpdiff += step2;
    }
    let step4 = step >> 2;
    if diff >= step4 {
        nibble |= 1;
        vpdiff += step4;
    }
    if (nibble & 8) != 0 {
        *predictor -= vpdiff;
    } else {
        *predictor += vpdiff;
    }
    *predictor = (*predictor).clamp(-32768, 32767);
    *index = (*index + IMA_INDEX_TABLE[nibble as usize]).clamp(0, 88);
    nibble
}

#[inline]
#[cfg(test)]
fn ima_decode_nibble(nibble: u8, predictor: &mut i32, index: &mut i32) -> i16 {
    let nibble = nibble & 0x0F;
    let step = IMA_STEP_TABLE[*index as usize];
    let mut vpdiff = step >> 3;
    if (nibble & 4) != 0 {
        vpdiff += step;
    }
    if (nibble & 2) != 0 {
        vpdiff += step >> 1;
    }
    if (nibble & 1) != 0 {
        vpdiff += step >> 2;
    }
    if (nibble & 8) != 0 {
        *predictor -= vpdiff;
    } else {
        *predictor += vpdiff;
    }
    *predictor = (*predictor).clamp(-32768, 32767);
    *index = (*index + IMA_INDEX_TABLE[nibble as usize]).clamp(0, 88);
    *predictor as i16
}

#[cfg_attr(not(windows), allow(dead_code))]
fn initial_step_index(first: i16, second: Option<i16>) -> i32 {
    let Some(second) = second else {
        return 0;
    };
    let delta = (i32::from(second) - i32::from(first)).abs();
    IMA_STEP_TABLE
        .iter()
        .position(|&step| step >= delta)
        .unwrap_or(88) as i32
}

/// Encodes interleaved 16-bit PCM samples (`channels == 1` or `2`) into IMA-ADPCM (`audio_format == 1`).
///
/// Block layout:
/// - Header (`4 * channels` bytes): per channel `i16le predictor`, `u8 step_index (0..=88)`, `u8 pad (0)`.
/// - Stereo (`ch == 2`): per frame `i >= 1`, 1 byte = `(left_nibble & 0x0F) | ((right_nibble & 0x0F) << 4)`.
/// - Mono (`ch == 1`): pairs of frames `(2k + 1, 2k + 2)` packed `(n0 & 0x0F) | ((n1 & 0x0F) << 4)`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn ima_adpcm_encode(samples: &[i16], channels: usize) -> Vec<u8> {
    if !matches!(channels, 1 | 2) || samples.len() < channels {
        return Vec::new();
    }
    let frames = samples.len() / channels;
    let remaining = frames.saturating_sub(1);
    let data_bytes = if channels == 2 {
        remaining
    } else {
        remaining.div_ceil(2)
    };
    let mut out = Vec::with_capacity(4 * channels + data_bytes);
    let mut predictor = [0i32; 2];
    let mut index = [0i32; 2];
    for ch in 0..channels {
        let first = samples[ch];
        let second = (frames >= 2).then(|| samples[channels + ch]);
        predictor[ch] = i32::from(first);
        index[ch] = initial_step_index(first, second);
        out.extend_from_slice(&first.to_le_bytes());
        out.push(index[ch] as u8);
        out.push(0);
    }
    if channels == 2 {
        for frame in 1..frames {
            let l = ima_encode_sample(samples[frame * 2], &mut predictor[0], &mut index[0]);
            let r = ima_encode_sample(samples[frame * 2 + 1], &mut predictor[1], &mut index[1]);
            out.push((l & 0x0F) | ((r & 0x0F) << 4));
        }
    } else {
        let mut frame = 1;
        while frame < frames {
            let n0 = ima_encode_sample(samples[frame], &mut predictor[0], &mut index[0]);
            let n1 = if frame + 1 < frames {
                ima_encode_sample(samples[frame + 1], &mut predictor[0], &mut index[0])
            } else {
                0
            };
            out.push((n0 & 0x0F) | ((n1 & 0x0F) << 4));
            frame += 2;
        }
    }
    out
}

/// Decodes an IMA-ADPCM block produced by [`ima_adpcm_encode`] back to interleaved `i16` PCM.
#[cfg(test)]
pub(super) fn ima_adpcm_decode(data: &[u8], channels: usize) -> Vec<i16> {
    if !matches!(channels, 1 | 2) || data.len() < 4 * channels {
        return Vec::new();
    }
    let mut predictor = [0i32; 2];
    let mut index = [0i32; 2];
    let payload = &data[4 * channels..];
    let capacity = channels + payload.len() * 2;
    let mut out = Vec::with_capacity(capacity);
    for ch in 0..channels {
        let base = ch * 4;
        let pred = i16::from_le_bytes([data[base], data[base + 1]]);
        predictor[ch] = i32::from(pred);
        index[ch] = i32::from(data[base + 2].min(88));
        out.push(pred);
    }
    if channels == 2 {
        for &byte in payload {
            let l = ima_decode_nibble(byte & 0x0F, &mut predictor[0], &mut index[0]);
            let r = ima_decode_nibble((byte >> 4) & 0x0F, &mut predictor[1], &mut index[1]);
            out.push(l);
            out.push(r);
        }
    } else {
        for &byte in payload {
            let s0 = ima_decode_nibble(byte & 0x0F, &mut predictor[0], &mut index[0]);
            let s1 = ima_decode_nibble((byte >> 4) & 0x0F, &mut predictor[0], &mut index[0]);
            out.push(s0);
            out.push(s1);
        }
    }
    out
}

/// Fast integer BT.601 studio-swing BGRA32 -> NV12 (Y plane + interleaved UV plane at 4:2:0).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn bgra_to_nv12(bgra: &[u8], width: usize, height: usize, dst: &mut Vec<u8>) {
    dst.clear();
    if width == 0 || height == 0 {
        return;
    }
    let Some(pixel_count) = width.checked_mul(height) else {
        return;
    };
    let Some(required) = pixel_count.checked_mul(4) else {
        return;
    };
    if bgra.len() < required {
        return;
    }
    let uv_cols = width / 2;
    let uv_rows = height / 2;
    let uv_stride = uv_cols * 2;
    let total = pixel_count + uv_stride * uv_rows;
    dst.resize(total, 0);

    let (y_plane, uv_plane) = dst.split_at_mut(pixel_count);
    for row in 0..height {
        let src_row = &bgra[row * width * 4..(row + 1) * width * 4];
        let y_row = &mut y_plane[row * width..(row + 1) * width];
        for (y_out, px) in y_row.iter_mut().zip(src_row.as_chunks::<4>().0) {
            let b = i32::from(px[0]);
            let g = i32::from(px[1]);
            let r = i32::from(px[2]);
            let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            *y_out = y.clamp(16, 235) as u8;
        }
    }
    for row in 0..uv_rows {
        let r0 = (row * 2) * width * 4;
        let r1 = (row * 2 + 1) * width * 4;
        let uv_row = &mut uv_plane[row * uv_stride..(row + 1) * uv_stride];
        for col in 0..uv_cols {
            let c0 = col * 8;
            let c1 = c0 + 4;
            let b = (i32::from(bgra[r0 + c0])
                + i32::from(bgra[r0 + c1])
                + i32::from(bgra[r1 + c0])
                + i32::from(bgra[r1 + c1])
                + 2)
                >> 2;
            let g = (i32::from(bgra[r0 + c0 + 1])
                + i32::from(bgra[r0 + c1 + 1])
                + i32::from(bgra[r1 + c0 + 1])
                + i32::from(bgra[r1 + c1 + 1])
                + 2)
                >> 2;
            let r = (i32::from(bgra[r0 + c0 + 2])
                + i32::from(bgra[r0 + c1 + 2])
                + i32::from(bgra[r1 + c0 + 2])
                + i32::from(bgra[r1 + c1 + 2])
                + 2)
                >> 2;
            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            uv_row[col * 2] = u.clamp(16, 240) as u8;
            uv_row[col * 2 + 1] = v.clamp(16, 240) as u8;
        }
    }
}

/// Detects whether an Annex B H.264 or HEVC access unit contains an IDR/keyframe NAL unit.
#[cfg_attr(not(windows), allow(dead_code))]
fn annex_b_is_keyframe(data: &[u8], hevc: bool) -> bool {
    let mut i = 0;
    while i + 3 < data.len() {
        let start_len = if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            3
        } else if i + 4 < data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1
        {
            4
        } else {
            i += 1;
            continue;
        };
        let nal_pos = i + start_len;
        if nal_pos < data.len() {
            let header = data[nal_pos];
            if hevc {
                let nal_type = (header >> 1) & 0x3F;
                if matches!(nal_type, 19..=21 | 32..=34) {
                    return true;
                }
            } else {
                let nal_type = header & 0x1F;
                if matches!(nal_type, 5 | 7 | 8) {
                    return true;
                }
            }
        }
        i = nal_pos + 1;
    }
    false
}

#[cfg(windows)]
pub(super) use imp::start;

#[cfg(windows)]
mod imp {
    use super::*;
    use serde_json::Value;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncWriteExt, DuplexStream};
    use tokio::sync::{mpsc, oneshot};
    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE, RECT};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn guid_eq(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }

    const NO_VIDEO: &str = "这台电脑还不能传视频。";

    // ----- GUIDs -----

    const IID_IDXGI_DEVICE: GUID = GUID::from_u128(0x54ec77fa_1377_44e6_8c32_88fd5f44c84c);
    const IID_IDXGI_OUTPUT1: GUID = GUID::from_u128(0x00cddea8_939b_4b83_a340_a685226666cc);
    const IID_ID3D11_TEXTURE2D: GUID = GUID::from_u128(0x6f15aaf2_d208_4e89_9ab4_489535d34f9c);

    const MFT_CATEGORY_VIDEO_ENCODER: GUID =
        GUID::from_u128(0xf79eac7d_e545_4387_bdee_d647d7bde42a);
    const MF_MEDIA_TYPE_VIDEO: GUID = GUID::from_u128(0x73646976_0000_0010_8000_00aa00389b71);
    const MF_VIDEO_FORMAT_NV12: GUID = GUID::from_u128(0x3231564e_0000_0010_8000_00aa00389b71);
    const MF_VIDEO_FORMAT_H264: GUID = GUID::from_u128(0x34363248_0000_0010_8000_00aa00389b71);
    const MF_VIDEO_FORMAT_HEVC: GUID = GUID::from_u128(0x43564548_0000_0010_8000_00aa00389b71);
    const IID_IMF_TRANSFORM: GUID = GUID::from_u128(0xbf94c121_5b05_4e6f_8000_ba598961414d);
    const IID_ICODEC_API: GUID = GUID::from_u128(0x901db4c7_31ce_41a2_85dc_8fa0bf41b8da);

    const MF_MT_MAJOR_TYPE: GUID = GUID::from_u128(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
    const MF_MT_SUBTYPE: GUID = GUID::from_u128(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
    const MF_MT_AVG_BITRATE: GUID = GUID::from_u128(0x20332624_fb0d_4d9e_bd0d_cbf6786c102e);
    const MF_MT_INTERLACE_MODE: GUID = GUID::from_u128(0xe2724bb8_e676_4806_b4b2_a8d6efb44ccd);
    const MF_MT_FRAME_SIZE: GUID = GUID::from_u128(0x1652c33d_d6b2_4012_b834_72030849a37d);
    const MF_MT_FRAME_RATE: GUID = GUID::from_u128(0xc459a2e8_3d2c_4e44_b132_fee5156c7bb0);
    const MF_MT_PIXEL_ASPECT_RATIO: GUID = GUID::from_u128(0xc6376a1e_8d0a_4027_be45_6d9a0ad39bb6);
    const MF_MT_MPEG2_PROFILE: GUID = GUID::from_u128(0xad76a80b_2d5c_4e0b_b375_64e520137036);
    const MF_TRANSFORM_ASYNC: GUID = GUID::from_u128(0xf81a699a_649a_497d_8c73_29f8fed6ad7a);
    const MF_SAMPLE_EXTENSION_CLEAN_POINT: GUID =
        GUID::from_u128(0x9cdf01d8_a0f0_43ba_b077_eaa06cbd728a);

    const CODECAPI_AV_LOW_LATENCY_MODE: GUID =
        GUID::from_u128(0x9c27891a_ed7a_40e1_88e8_b22727a024ee);
    const CODECAPI_AV_ENC_MPV_GOP_SIZE: GUID =
        GUID::from_u128(0x95f31b26_95a4_41aa_9303_246a7fc6eef1);
    const CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE: GUID =
        GUID::from_u128(0x1c0608e9_370c_4710_8a58_cb6181c42423);

    const CLSID_MM_DEVICE_ENUMERATOR: GUID =
        GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
    const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
    const IID_IAUDIO_CLIENT: GUID = GUID::from_u128(0x1cb9ad4c_dbfa_4c32_b178_c2f568a703b2);
    const IID_IAUDIO_CAPTURE_CLIENT: GUID = GUID::from_u128(0xc8adbd64_e71e_48a0_a4de_185c395cd317);
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
        GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
    const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

    // ----- Constants -----

    const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
    const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
    const D3D11_SDK_VERSION: u32 = 7;
    const D3D11_USAGE_STAGING: u32 = 3;
    const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
    const D3D11_MAP_READ: u32 = 1;
    const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
    const DXGI_ERROR_WAIT_TIMEOUT: HRESULT = 0x887A0027_u32 as i32;
    const DXGI_ERROR_ACCESS_LOST: HRESULT = 0x887A0026_u32 as i32;

    const MF_VERSION: u32 = (0x0002 << 16) | 0x0070;
    const MFSTARTUP_NOSOCKET: u32 = 1;
    const MFT_ENUM_FLAG_SYNCMFT: u32 = 0x00000001;
    const MFT_ENUM_FLAG_HARDWARE: u32 = 0x00000004;
    const MFT_ENUM_FLAG_SORTANDFILTER: u32 = 0x00000040;
    const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x00000100;
    const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x10000000;
    const MFT_MESSAGE_NOTIFY_END_OF_STREAM: u32 = 0x10000002;
    const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x10000003;
    const MF_E_NOTACCEPTING: HRESULT = 0xC00D36B5_u32 as i32;
    const MF_E_TRANSFORM_NEED_MORE_INPUT: HRESULT = 0xC00D6D72_u32 as i32;
    const MF_E_TRANSFORM_STREAM_CHANGE: HRESULT = 0xC00D6D61_u32 as i32;
    const MF_VIDEO_INTERLACE_PROGRESSIVE: u32 = 2;
    const H264_PROFILE_MAIN: u32 = 77;
    const RATE_CONTROL_CBR: u32 = 0;

    const AUDCLNT_SHAREMODE_SHARED: u32 = 0;
    const AUDCLNT_STREAMFLAGS_LOOPBACK: u32 = 0x00020000;
    const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x00000002;
    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

    // ----- RAII COM & DLL wrappers -----

    struct ComInit(bool);
    impl ComInit {
        fn new() -> Self {
            // SAFETY: the reserved argument must be null; a successful init is balanced by Drop.
            let hr = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) };
            Self(hr >= 0)
        }
    }
    impl Drop for ComInit {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: balances the successful CoInitializeEx from new(); ComInit is only
                // held as a local guard, so it drops on the thread that initialized COM.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct Library(HMODULE);
    impl Library {
        fn load(name: &str) -> Option<Self> {
            let mut wide: Vec<u16> = name.encode_utf16().collect();
            wide.push(0);
            // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
            let h = unsafe { LoadLibraryW(wide.as_ptr()) };
            if h.is_null() {
                None
            } else {
                Some(Self(h))
            }
        }

        /// # Safety
        ///
        /// `name` must be NUL-terminated and `T` must be a function pointer type matching the
        /// export's real signature and calling convention.
        unsafe fn sym<T: Copy>(&self, name: &[u8]) -> Option<T> {
            let p = GetProcAddress(self.0, name.as_ptr());
            p.map(|f| std::mem::transmute_copy(&f))
        }
    }
    impl Drop for Library {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: self.0 is the module handle LoadLibraryW returned, freed exactly once;
                // owners drop their COM objects before this Library (see field order notes).
                unsafe { FreeLibrary(self.0) };
            }
        }
    }

    #[repr(C)]
    struct IUnknownVtbl {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    struct ComPtr(*mut c_void);
    impl ComPtr {
        /// # Safety
        ///
        /// `ptr` must be null or a COM interface pointer whose reference the caller hands over;
        /// the returned ComPtr releases it once on drop.
        unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
            (!ptr.is_null()).then_some(Self(ptr))
        }

        fn as_ptr(&self) -> *mut c_void {
            self.0
        }

        /// # Safety
        ///
        /// self.0 must be non-null and `index` must be within the vtable of the interface it
        /// points to; the caller must transmute the entry to that method's exact signature.
        unsafe fn vtable_entry(&self, index: usize) -> *const c_void {
            let vtbl = *(self.0 as *const *const *const c_void);
            *vtbl.add(index)
        }

        /// # Safety
        ///
        /// self.0 must be a live, non-null COM interface pointer usable on this thread.
        unsafe fn query_interface(&self, iid: &GUID) -> Option<ComPtr> {
            let vtbl = *(self.0 as *const *const IUnknownVtbl);
            let mut out: *mut c_void = null_mut();
            let hr = ((*vtbl).query_interface)(self.0, iid, &mut out);
            if hr >= 0 {
                ComPtr::from_raw(out)
            } else {
                None
            }
        }
    }
    impl Drop for ComPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a non-null ComPtr owns one reference to a live COM object (from_raw's
                // contract), and every interface starts with the IUnknown vtable.
                unsafe {
                    let vtbl = *(self.0 as *const *const IUnknownVtbl);
                    ((*vtbl).release)(self.0);
                }
            }
        }
    }

    // ----- Stream options -----

    struct Options {
        hevc: bool,
        h264: bool,
        fps: u32,
        long_edge: Option<u32>,
        bitrate: u32,
        display: Option<String>,
        audio: bool,
    }

    impl Options {
        fn parse(value: &Value) -> Self {
            let codecs: Vec<&str> = value["codecs"]
                .as_array()
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_else(|| vec!["h264"]);
            let hevc = codecs.contains(&"hevc");
            let h264 = codecs.contains(&"h264") || !hevc;
            let fps = value["fps"]
                .as_u64()
                .map(|v| v.clamp(1, 60) as u32)
                .unwrap_or(30);
            let long_edge = value["long_edge"]
                .as_u64()
                .map(|v| v.clamp(256, 4096) as u32);
            let ceiling = value["bitrate_max"]
                .as_u64()
                .map(|v| v.clamp(1_000_000, 100_000_000) as u32)
                .unwrap_or(20_000_000);
            let bitrate = value["bitrate"]
                .as_u64()
                .map(|v| (v as u32).clamp(500_000, ceiling))
                .unwrap_or_else(|| 8_000_000.min(ceiling));
            let display = value["display"].as_str().map(str::to_owned);
            let audio = value["audio"].as_bool().unwrap_or(false);
            Self {
                hevc,
                h264,
                fps,
                long_edge,
                bitrate,
                display,
                audio,
            }
        }
    }

    fn even_dimensions(src_w: u32, src_h: u32, long_edge: Option<u32>) -> (u32, u32) {
        let (mut w, mut h) = (src_w.max(2), src_h.max(2));
        if let Some(limit) = long_edge {
            let longest = w.max(h);
            if longest > limit {
                let scale = f64::from(limit) / f64::from(longest);
                w = ((f64::from(w) * scale).round() as u32).max(2);
                h = ((f64::from(h) * scale).round() as u32).max(2);
            }
        }
        ((w & !1).max(2), (h & !1).max(2))
    }

    // ----- DXGI Desktop Duplication + GDI BitBlt fallback -----

    #[repr(C)]
    #[derive(Default)]
    struct DxgiOutputDesc {
        device_name: [u16; 32],
        desktop_coordinates: RECT,
        attached_to_desktop: i32,
        rotation: u32,
        monitor: isize,
    }

    #[repr(C)]
    #[derive(Default)]
    struct DxgiOutduplPointerPosition {
        position_x: i32,
        position_y: i32,
        visible: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct DxgiOutduplFrameInfo {
        last_present_time: i64,
        last_mouse_update_time: i64,
        accumulated_frames: u32,
        rects_coalesced: i32,
        protected_content_masked_out: i32,
        pointer_position: DxgiOutduplPointerPosition,
        total_metadata_buffer_size: u32,
        pointer_shape_buffer_size: u32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct DxgiSampleDesc {
        count: u32,
        quality: u32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct D3d11Texture2dDesc {
        width: u32,
        height: u32,
        mip_levels: u32,
        array_size: u32,
        format: u32,
        sample_desc: DxgiSampleDesc,
        usage: u32,
        bind_flags: u32,
        cpu_access_flags: u32,
        misc_flags: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct D3d11MappedSubresource {
        p_data: *mut c_void,
        row_pitch: u32,
        depth_pitch: u32,
    }

    type FnD3d11CreateDevice = unsafe extern "system" fn(
        *mut c_void,
        u32,
        HMODULE,
        u32,
        *const u32,
        u32,
        u32,
        *mut *mut c_void,
        *mut u32,
        *mut *mut c_void,
    ) -> HRESULT;

    struct DxgiCapturer {
        staging: Option<ComPtr>,
        duplication: ComPtr,
        context: ComPtr,
        device: ComPtr,
        src_width: u32,
        src_height: u32,
        dst_width: u32,
        dst_height: u32,
        // Drop d3d11.dll last so COM IUnknown::Release() runs before FreeLibrary.
        _d3d11_lib: Library,
    }

    impl DxgiCapturer {
        fn new(monitor: &super::super::windows::Monitor, long_edge: Option<u32>) -> Option<Self> {
            // SAFETY: the caller's thread has COM initialized; D3D11CreateDevice is typed to its
            // real signature; each vtable slot used below matches the documented interface method,
            // and every out-pointer is a live local adopted by ComPtr only when non-null.
            unsafe {
                let d3d11_lib = Library::load("d3d11.dll")?;
                let create_device: FnD3d11CreateDevice = d3d11_lib.sym(b"D3D11CreateDevice\0")?;
                let levels = [0xb100u32, 0xb000, 0xa100, 0xa000];
                let mut dev_raw: *mut c_void = null_mut();
                let mut ctx_raw: *mut c_void = null_mut();
                let mut got_level = 0u32;
                let hr = create_device(
                    null_mut(),
                    D3D_DRIVER_TYPE_HARDWARE,
                    null_mut(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    levels.as_ptr(),
                    levels.len() as u32,
                    D3D11_SDK_VERSION,
                    &mut dev_raw,
                    &mut got_level,
                    &mut ctx_raw,
                );
                if hr < 0 {
                    return None;
                }
                let device = ComPtr::from_raw(dev_raw)?;
                let context = ComPtr::from_raw(ctx_raw)?;
                let dxgi_device = device.query_interface(&IID_IDXGI_DEVICE)?;

                // IDXGIDevice::GetAdapter (slot 7)
                let get_adapter: unsafe extern "system" fn(
                    *mut c_void,
                    *mut *mut c_void,
                ) -> HRESULT = std::mem::transmute(dxgi_device.vtable_entry(7));
                let mut adapter_raw: *mut c_void = null_mut();
                if get_adapter(dxgi_device.as_ptr(), &mut adapter_raw) < 0 {
                    return None;
                }
                let adapter = ComPtr::from_raw(adapter_raw)?;

                // IDXGIAdapter::EnumOutputs (slot 7)
                let enum_outputs: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    *mut *mut c_void,
                ) -> HRESULT = std::mem::transmute(adapter.vtable_entry(7));
                let mut chosen_output: Option<(ComPtr, DxgiOutputDesc)> = None;
                for idx in 0..16u32 {
                    let mut out_raw: *mut c_void = null_mut();
                    if enum_outputs(adapter.as_ptr(), idx, &mut out_raw) < 0 {
                        break;
                    }
                    let Some(output) = ComPtr::from_raw(out_raw) else {
                        break;
                    };
                    // IDXGIOutput::GetDesc (slot 7)
                    let get_desc: unsafe extern "system" fn(
                        *mut c_void,
                        *mut DxgiOutputDesc,
                    ) -> HRESULT = std::mem::transmute(output.vtable_entry(7));
                    let mut desc = DxgiOutputDesc::default();
                    if get_desc(output.as_ptr(), &mut desc) < 0 {
                        continue;
                    }
                    let rc = desc.desktop_coordinates;
                    let matches_rect = rc.left == monitor.left
                        && rc.top == monitor.top
                        && (rc.right - rc.left) == monitor.width
                        && (rc.bottom - rc.top) == monitor.height;
                    if matches_rect {
                        chosen_output = Some((output, desc));
                        break;
                    }
                    if chosen_output.is_none() {
                        chosen_output = Some((output, desc));
                    }
                }
                let (output, desc) = chosen_output?;
                let src_width =
                    (desc.desktop_coordinates.right - desc.desktop_coordinates.left).max(2) as u32;
                let src_height =
                    (desc.desktop_coordinates.bottom - desc.desktop_coordinates.top).max(2) as u32;
                let (dst_width, dst_height) = even_dimensions(src_width, src_height, long_edge);

                let output1 = output.query_interface(&IID_IDXGI_OUTPUT1)?;
                // IDXGIOutput1::DuplicateOutput (slot 22)
                let duplicate_output: unsafe extern "system" fn(
                    *mut c_void,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> HRESULT = std::mem::transmute(output1.vtable_entry(22));
                let mut dupl_raw: *mut c_void = null_mut();
                if duplicate_output(output1.as_ptr(), device.as_ptr(), &mut dupl_raw) < 0 {
                    return None;
                }
                let duplication = ComPtr::from_raw(dupl_raw)?;
                Some(Self {
                    staging: None,
                    duplication,
                    context,
                    device,
                    src_width,
                    src_height,
                    dst_width,
                    dst_height,
                    _d3d11_lib: d3d11_lib,
                })
            }
        }

        fn ensure_staging(&mut self, desc: &D3d11Texture2dDesc) -> Option<&ComPtr> {
            if self.staging.is_some() {
                return self.staging.as_ref();
            }
            // SAFETY: self.device is a live ID3D11Device and slot 5 is CreateTexture2D; the desc
            // and out-pointer are live locals, and a null initial-data pointer is allowed.
            unsafe {
                let mut staging_desc = *desc;
                staging_desc.width = desc.width;
                staging_desc.height = desc.height;
                staging_desc.mip_levels = 1;
                staging_desc.array_size = 1;
                staging_desc.format = DXGI_FORMAT_B8G8R8A8_UNORM;
                staging_desc.sample_desc = DxgiSampleDesc {
                    count: 1,
                    quality: 0,
                };
                staging_desc.usage = D3D11_USAGE_STAGING;
                staging_desc.bind_flags = 0;
                staging_desc.cpu_access_flags = D3D11_CPU_ACCESS_READ;
                staging_desc.misc_flags = 0;
                // ID3D11Device::CreateTexture2D (slot 5)
                let create_tex: unsafe extern "system" fn(
                    *mut c_void,
                    *const D3d11Texture2dDesc,
                    *const c_void,
                    *mut *mut c_void,
                ) -> HRESULT = std::mem::transmute(self.device.vtable_entry(5));
                let mut tex_raw: *mut c_void = null_mut();
                if create_tex(self.device.as_ptr(), &staging_desc, null(), &mut tex_raw) < 0 {
                    return None;
                }
                self.staging = ComPtr::from_raw(tex_raw);
                self.staging.as_ref()
            }
        }

        /// Returns `Ok(true)` if a new frame was written into `bgra`, `Ok(false)` on timeout,
        /// or `Err(())` if DXGI access was lost and caller should switch to GDI fallback.
        fn capture(&mut self, timeout_ms: u32, bgra: &mut Vec<u8>) -> Result<bool, ()> {
            // SAFETY: the COM objects are live and owned by self; slots match the documented
            // methods. Mapped rows are read only within `pitch * height` (pitch >= width * 4 is
            // checked) before Unmap, and the frame is released exactly once after use.
            unsafe {
                // IDXGIOutputDuplication::AcquireNextFrame (slot 8)
                let acquire: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    *mut DxgiOutduplFrameInfo,
                    *mut *mut c_void,
                ) -> HRESULT = std::mem::transmute(self.duplication.vtable_entry(8));
                let release_frame: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                    std::mem::transmute(self.duplication.vtable_entry(14));

                let mut info = DxgiOutduplFrameInfo::default();
                let mut res_raw: *mut c_void = null_mut();
                let hr = acquire(
                    self.duplication.as_ptr(),
                    timeout_ms,
                    &mut info,
                    &mut res_raw,
                );
                if hr == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(false);
                }
                if hr == DXGI_ERROR_ACCESS_LOST || hr < 0 {
                    return Err(());
                }
                let resource = match ComPtr::from_raw(res_raw) {
                    Some(r) => r,
                    None => {
                        let _ = release_frame(self.duplication.as_ptr());
                        return Err(());
                    }
                };
                let outcome = (|| -> Result<bool, ()> {
                    let tex = resource.query_interface(&IID_ID3D11_TEXTURE2D).ok_or(())?;
                    // ID3D11Texture2D::GetDesc (slot 10)
                    let get_desc: unsafe extern "system" fn(*mut c_void, *mut D3d11Texture2dDesc) =
                        std::mem::transmute(tex.vtable_entry(10));
                    let mut desc = D3d11Texture2dDesc::default();
                    get_desc(tex.as_ptr(), &mut desc);
                    if desc.width != self.src_width
                        || desc.height != self.src_height
                        || desc.format != DXGI_FORMAT_B8G8R8A8_UNORM
                    {
                        return Err(());
                    }
                    let staging_ptr = self.ensure_staging(&desc).ok_or(())?.as_ptr();
                    // ID3D11DeviceContext::CopyResource (slot 47)
                    let copy_res: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) =
                        std::mem::transmute(self.context.vtable_entry(47));
                    copy_res(self.context.as_ptr(), staging_ptr, tex.as_ptr());

                    // ID3D11DeviceContext::Map (slot 14) / Unmap (slot 15)
                    let map_fn: unsafe extern "system" fn(
                        *mut c_void,
                        *mut c_void,
                        u32,
                        u32,
                        u32,
                        *mut D3d11MappedSubresource,
                    ) -> HRESULT = std::mem::transmute(self.context.vtable_entry(14));
                    let unmap_fn: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) =
                        std::mem::transmute(self.context.vtable_entry(15));

                    let mut mapped = D3d11MappedSubresource::default();
                    if map_fn(
                        self.context.as_ptr(),
                        staging_ptr,
                        0,
                        D3D11_MAP_READ,
                        0,
                        &mut mapped,
                    ) < 0
                    {
                        return Err(());
                    }
                    let src_w = desc.width as usize;
                    let src_h = desc.height as usize;
                    let dst_w = self.dst_width as usize;
                    let dst_h = self.dst_height as usize;
                    let pitch = mapped.row_pitch as usize;
                    bgra.resize(dst_w * dst_h * 4, 0);
                    let src_base = mapped.p_data as *const u8;
                    if !src_base.is_null() && pitch >= src_w * 4 {
                        if dst_w == src_w && dst_h == src_h {
                            for y in 0..dst_h {
                                let src =
                                    std::slice::from_raw_parts(src_base.add(y * pitch), dst_w * 4);
                                let dst = &mut bgra[y * dst_w * 4..(y + 1) * dst_w * 4];
                                dst.copy_from_slice(src);
                            }
                        } else {
                            // Nearest-neighbor box downsample to target even dimensions.
                            for y in 0..dst_h {
                                let sy = (y * src_h) / dst_h;
                                let src_row =
                                    std::slice::from_raw_parts(src_base.add(sy * pitch), src_w * 4);
                                let dst_row = &mut bgra[y * dst_w * 4..(y + 1) * dst_w * 4];
                                for x in 0..dst_w {
                                    let sx = (x * src_w) / dst_w;
                                    let sp = sx * 4;
                                    let dp = x * 4;
                                    dst_row[dp..dp + 4].copy_from_slice(&src_row[sp..sp + 4]);
                                }
                            }
                        }
                    }
                    unmap_fn(self.context.as_ptr(), staging_ptr, 0);
                    Ok(true)
                })();
                let _ = release_frame(self.duplication.as_ptr());
                outcome
            }
        }
    }

    struct GdiCapturer {
        origin_x: i32,
        origin_y: i32,
        src_width: i32,
        src_height: i32,
        dst_width: u32,
        dst_height: u32,
    }

    impl GdiCapturer {
        fn new(monitor: &super::super::windows::Monitor, long_edge: Option<u32>) -> Self {
            let src_w = monitor.width.max(2) as u32;
            let src_h = monitor.height.max(2) as u32;
            let (dst_width, dst_height) = even_dimensions(src_w, src_h, long_edge);
            Self {
                origin_x: monitor.left,
                origin_y: monitor.top,
                src_width: monitor.width.max(2),
                src_height: monitor.height.max(2),
                dst_width,
                dst_height,
            }
        }

        fn capture(&self, bgra: &mut Vec<u8>) -> bool {
            let tw = self.dst_width as i32;
            let th = self.dst_height as i32;
            bgra.resize(self.dst_width as usize * self.dst_height as usize * 4, 0);
            // SAFETY: each GDI handle is null-checked and released on every path; GetDIBits writes
            // dst_height top-down rows of 32-bit pixels into `bgra`, sized for exactly that above.
            unsafe {
                let screen = GetDC(null_mut());
                if screen.is_null() {
                    return false;
                }
                let memory = CreateCompatibleDC(screen);
                if memory.is_null() {
                    ReleaseDC(null_mut(), screen);
                    return false;
                }
                let bitmap = CreateCompatibleBitmap(screen, tw, th);
                if bitmap.is_null() {
                    DeleteDC(memory);
                    ReleaseDC(null_mut(), screen);
                    return false;
                }
                let old = SelectObject(memory, bitmap);
                SetStretchBltMode(memory, HALFTONE);
                SetBrushOrgEx(memory, 0, 0, null_mut());
                let mut copied = StretchBlt(
                    memory,
                    0,
                    0,
                    tw,
                    th,
                    screen,
                    self.origin_x,
                    self.origin_y,
                    self.src_width,
                    self.src_height,
                    SRCCOPY | CAPTUREBLT,
                ) != 0;
                let mut cursor = CURSORINFO {
                    cbSize: size_of::<CURSORINFO>() as u32,
                    ..Default::default()
                };
                if copied && GetCursorInfo(&mut cursor) != 0 && (cursor.flags & CURSOR_SHOWING) != 0
                {
                    let mut icon_info = ICONINFO::default();
                    let (hot_x, hot_y) = if GetIconInfo(cursor.hCursor, &mut icon_info) != 0 {
                        if !icon_info.hbmMask.is_null() {
                            DeleteObject(icon_info.hbmMask.cast());
                        }
                        if !icon_info.hbmColor.is_null() {
                            DeleteObject(icon_info.hbmColor.cast());
                        }
                        (icon_info.xHotspot as i32, icon_info.yHotspot as i32)
                    } else {
                        (0, 0)
                    };
                    let rel_x = cursor.ptScreenPos.x - self.origin_x - hot_x;
                    let rel_y = cursor.ptScreenPos.y - self.origin_y - hot_y;
                    let scale_x = f64::from(tw) / f64::from(self.src_width);
                    let scale_y = f64::from(th) / f64::from(self.src_height);
                    if rel_x >= -64
                        && rel_x < self.src_width + 64
                        && rel_y >= -64
                        && rel_y < self.src_height + 64
                    {
                        DrawIconEx(
                            memory,
                            (f64::from(rel_x) * scale_x) as i32,
                            (f64::from(rel_y) * scale_y) as i32,
                            cursor.hCursor,
                            0,
                            0,
                            0,
                            null_mut(),
                            DI_NORMAL,
                        );
                    }
                }
                SelectObject(memory, old);
                if copied {
                    let mut info = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: tw,
                            biHeight: -th,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    copied = GetDIBits(
                        memory,
                        bitmap,
                        0,
                        self.dst_height,
                        bgra.as_mut_ptr().cast(),
                        &mut info,
                        DIB_RGB_COLORS,
                    ) != 0;
                }
                DeleteObject(bitmap);
                DeleteDC(memory);
                ReleaseDC(null_mut(), screen);
                copied
            }
        }
    }

    enum Capturer {
        Dxgi {
            dxgi: DxgiCapturer,
            fallback: GdiCapturer,
        },
        Gdi(GdiCapturer),
    }

    impl Capturer {
        fn new(monitor: &super::super::windows::Monitor, long_edge: Option<u32>) -> Self {
            let gdi = GdiCapturer::new(monitor, long_edge);
            match DxgiCapturer::new(monitor, long_edge) {
                Some(dxgi) => Self::Dxgi {
                    dxgi,
                    fallback: gdi,
                },
                None => Self::Gdi(gdi),
            }
        }

        fn dimensions(&self) -> (u32, u32) {
            match self {
                Self::Dxgi { dxgi, .. } => (dxgi.dst_width, dxgi.dst_height),
                Self::Gdi(gdi) => (gdi.dst_width, gdi.dst_height),
            }
        }

        fn capture(&mut self, timeout_ms: u32, bgra: &mut Vec<u8>) -> bool {
            match self {
                Self::Dxgi { dxgi, fallback } => match dxgi.capture(timeout_ms, bgra) {
                    Ok(got) => got,
                    Err(()) => {
                        let gdi = GdiCapturer {
                            origin_x: fallback.origin_x,
                            origin_y: fallback.origin_y,
                            src_width: fallback.src_width,
                            src_height: fallback.src_height,
                            dst_width: dxgi.dst_width,
                            dst_height: dxgi.dst_height,
                        };
                        let ok = gdi.capture(bgra);
                        *self = Self::Gdi(gdi);
                        ok
                    }
                },
                Self::Gdi(gdi) => gdi.capture(bgra),
            }
        }
    }

    // ----- Windows Media Foundation Video Encoder -----

    #[repr(C)]
    struct MftRegisterTypeInfo {
        guid_major_type: GUID,
        guid_subtype: GUID,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MftOutputStreamInfo {
        dw_flags: u32,
        cb_size: u32,
        cb_alignment: u32,
    }

    #[repr(C)]
    struct MftOutputDataBuffer {
        dw_stream_id: u32,
        p_sample: *mut c_void,
        dw_status: u32,
        p_events: *mut c_void,
    }

    #[repr(C, align(8))]
    struct VariantPod {
        vt: u16,
        reserved1: u16,
        reserved2: u16,
        reserved3: u16,
        data: [u8; 16],
    }

    impl VariantPod {
        fn bool_true() -> Self {
            let mut v = Self {
                vt: 11, // VT_BOOL
                reserved1: 0,
                reserved2: 0,
                reserved3: 0,
                data: [0; 16],
            };
            let val: i16 = -1; // VARIANT_TRUE
            v.data[..2].copy_from_slice(&val.to_le_bytes());
            v
        }

        fn ui4(val: u32) -> Self {
            let mut v = Self {
                vt: 19, // VT_UI4
                reserved1: 0,
                reserved2: 0,
                reserved3: 0,
                data: [0; 16],
            };
            v.data[..4].copy_from_slice(&val.to_le_bytes());
            v
        }
    }

    type FnMfStartup = unsafe extern "system" fn(u32, u32) -> HRESULT;
    type FnMfShutdown = unsafe extern "system" fn() -> HRESULT;
    type FnMftEnumEx = unsafe extern "system" fn(
        GUID,
        u32,
        *const MftRegisterTypeInfo,
        *const MftRegisterTypeInfo,
        *mut *mut *mut c_void,
        *mut u32,
    ) -> HRESULT;
    type FnMfCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
    type FnMfCreateSample = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
    type FnMfCreateMemoryBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;
    type FnAttrGetU32 = unsafe extern "system" fn(*mut c_void, *const GUID, *mut u32) -> HRESULT;
    type FnMftGetOutputType =
        unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT;
    type FnMftSetOutputType =
        unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT;

    struct MfEncoder {
        mf_shutdown: FnMfShutdown,
        create_sample: FnMfCreateSample,
        create_memory_buffer: FnMfCreateMemoryBuffer,
        transform: ComPtr,
        activate: ComPtr,
        hevc: bool,
        provides_samples: bool,
        output_buf_size: u32,
        width: u32,
        height: u32,
        fps: u32,
        // Drop mfplat.dll last so COM Release() and MFShutdown() run before FreeLibrary.
        _mfplat: Library,
    }

    impl MfEncoder {
        /// # Safety
        ///
        /// `activate` must be null or a live IMFActivate (slot 34 is ShutdownObject).
        unsafe fn shutdown_activate(activate: &ComPtr) {
            if !activate.as_ptr().is_null() {
                // IMFActivate::ShutdownObject (slot 34)
                let shutdown: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                    std::mem::transmute(activate.vtable_entry(34));
                let _ = shutdown(activate.as_ptr());
            }
        }

        fn new(width: u32, height: u32, opts: &Options) -> Result<Self, String> {
            // SAFETY: called with COM initialized on this thread; each export is typed to its real
            // signature. MFTEnumEx returns `count` owned IMFActivate pointers, each adopted once by
            // ComPtr before the array itself is freed with CoTaskMemFree.
            unsafe {
                let mfplat = Library::load("mfplat.dll").ok_or_else(|| NO_VIDEO.to_owned())?;
                let mf_startup: FnMfStartup = mfplat
                    .sym(b"MFStartup\0")
                    .ok_or_else(|| NO_VIDEO.to_owned())?;
                let mf_shutdown: FnMfShutdown = mfplat
                    .sym(b"MFShutdown\0")
                    .ok_or_else(|| NO_VIDEO.to_owned())?;
                let mft_enum_ex: FnMftEnumEx = mfplat
                    .sym(b"MFTEnumEx\0")
                    .ok_or_else(|| NO_VIDEO.to_owned())?;
                let create_media_type: FnMfCreateMediaType = mfplat
                    .sym(b"MFCreateMediaType\0")
                    .ok_or_else(|| NO_VIDEO.to_owned())?;
                let create_sample: FnMfCreateSample = mfplat
                    .sym(b"MFCreateSample\0")
                    .ok_or_else(|| NO_VIDEO.to_owned())?;
                let create_memory_buffer: FnMfCreateMemoryBuffer = mfplat
                    .sym(b"MFCreateMemoryBuffer\0")
                    .ok_or_else(|| NO_VIDEO.to_owned())?;

                if mf_startup(MF_VERSION, MFSTARTUP_NOSOCKET) < 0 {
                    return Err(NO_VIDEO.into());
                }

                let mut codecs = Vec::new();
                if opts.hevc {
                    codecs.push((true, MF_VIDEO_FORMAT_HEVC));
                }
                if opts.h264 {
                    codecs.push((false, MF_VIDEO_FORMAT_H264));
                }
                let enum_passes = [
                    MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                    MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                ];

                let mut active: Option<(ComPtr, ComPtr, bool, bool, u32)> = None;
                'outer: for (is_hevc, subtype) in codecs {
                    let out_info = MftRegisterTypeInfo {
                        guid_major_type: MF_MEDIA_TYPE_VIDEO,
                        guid_subtype: subtype,
                    };
                    for flags in enum_passes {
                        let mut activates_ptr: *mut *mut c_void = null_mut();
                        let mut count = 0u32;
                        let hr = mft_enum_ex(
                            MFT_CATEGORY_VIDEO_ENCODER,
                            flags,
                            null(),
                            &out_info,
                            &mut activates_ptr,
                            &mut count,
                        );
                        if hr < 0 || activates_ptr.is_null() || count == 0 {
                            if !activates_ptr.is_null() {
                                CoTaskMemFree(activates_ptr.cast());
                            }
                            continue;
                        }
                        let activates: Vec<ComPtr> = (0..count as usize)
                            .filter_map(|i| ComPtr::from_raw(*activates_ptr.add(i)))
                            .collect();
                        CoTaskMemFree(activates_ptr.cast());

                        for act in activates {
                            if let Some(cfg) = Self::try_activate(
                                act,
                                create_media_type,
                                is_hevc,
                                subtype,
                                width,
                                height,
                                opts.fps,
                                opts.bitrate,
                            ) {
                                active = Some(cfg);
                                break 'outer;
                            }
                        }
                    }
                }

                let Some((transform, activate, hevc, provides_samples, output_buf_size)) = active
                else {
                    mf_shutdown();
                    return Err(NO_VIDEO.into());
                };

                Ok(Self {
                    mf_shutdown,
                    create_sample,
                    create_memory_buffer,
                    transform,
                    activate,
                    hevc,
                    provides_samples,
                    output_buf_size,
                    width,
                    height,
                    fps: opts.fps,
                    _mfplat: mfplat,
                })
            }
        }

        #[allow(clippy::too_many_arguments)]
        /// # Safety
        ///
        /// MFStartup must have succeeded with COM initialized on this thread, `activate` must be
        /// an IMFActivate, and `create_media_type` must be mfplat's MFCreateMediaType.
        unsafe fn try_activate(
            activate: ComPtr,
            create_media_type: FnMfCreateMediaType,
            hevc: bool,
            subtype: GUID,
            width: u32,
            height: u32,
            fps: u32,
            bitrate: u32,
        ) -> Option<(ComPtr, ComPtr, bool, bool, u32)> {
            // Skip async MFTs if advertised on IMFActivate (IMFAttributes::GetUINT32, slot 7).
            let act_get_u32: FnAttrGetU32 = std::mem::transmute(activate.vtable_entry(7));
            let mut act_is_async = 0u32;
            if act_get_u32(activate.as_ptr(), &MF_TRANSFORM_ASYNC, &mut act_is_async) >= 0
                && act_is_async != 0
            {
                return None;
            }

            // IMFActivate::ActivateObject (slot 33)
            let activate_obj: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(activate.vtable_entry(33));
            let mut mft_raw: *mut c_void = null_mut();
            if activate_obj(activate.as_ptr(), &IID_IMF_TRANSFORM, &mut mft_raw) < 0 {
                return None;
            }
            let Some(transform) = ComPtr::from_raw(mft_raw) else {
                Self::shutdown_activate(&activate);
                return None;
            };

            let setup = (|| -> Option<(bool, u32)> {
                // Skip asynchronous MFTs: synchronous ProcessInput/ProcessOutput cannot drive
                // an async MFT without an IMFMediaEventGenerator event loop.
                let get_attrs: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                    std::mem::transmute(transform.vtable_entry(8));
                let mut attrs_raw: *mut c_void = null_mut();
                if get_attrs(transform.as_ptr(), &mut attrs_raw) >= 0 {
                    if let Some(attrs) = ComPtr::from_raw(attrs_raw) {
                        let get_u32: FnAttrGetU32 = std::mem::transmute(attrs.vtable_entry(7));
                        let mut is_async = 0u32;
                        if get_u32(attrs.as_ptr(), &MF_TRANSFORM_ASYNC, &mut is_async) >= 0
                            && is_async != 0
                        {
                            return None;
                        }
                    }
                }

                // Configure low-latency encoding via ICodecAPI if supported.
                if let Some(codec_api) = transform.query_interface(&IID_ICODEC_API) {
                    let set_value: unsafe extern "system" fn(
                        *mut c_void,
                        *const GUID,
                        *const VariantPod,
                    ) -> HRESULT = std::mem::transmute(codec_api.vtable_entry(9));
                    let low_lat = VariantPod::bool_true();
                    let _ = set_value(codec_api.as_ptr(), &CODECAPI_AV_LOW_LATENCY_MODE, &low_lat);
                    let gop = VariantPod::ui4(fps.saturating_mul(2).max(1));
                    let _ = set_value(codec_api.as_ptr(), &CODECAPI_AV_ENC_MPV_GOP_SIZE, &gop);
                    let rc = VariantPod::ui4(RATE_CONTROL_CBR);
                    let _ = set_value(
                        codec_api.as_ptr(),
                        &CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE,
                        &rc,
                    );
                }

                let pack_u64 = |hi: u32, lo: u32| -> u64 { (u64::from(hi) << 32) | u64::from(lo) };
                let make_type = |sub: GUID, output: bool| -> Option<ComPtr> {
                    let mut mt_raw: *mut c_void = null_mut();
                    if create_media_type(&mut mt_raw) < 0 {
                        return None;
                    }
                    let mt = ComPtr::from_raw(mt_raw)?;
                    let set_guid: unsafe extern "system" fn(
                        *mut c_void,
                        *const GUID,
                        *const GUID,
                    ) -> HRESULT = std::mem::transmute(mt.vtable_entry(24));
                    let set_u32: unsafe extern "system" fn(
                        *mut c_void,
                        *const GUID,
                        u32,
                    ) -> HRESULT = std::mem::transmute(mt.vtable_entry(21));
                    let set_u64: unsafe extern "system" fn(
                        *mut c_void,
                        *const GUID,
                        u64,
                    ) -> HRESULT = std::mem::transmute(mt.vtable_entry(22));
                    if set_guid(mt.as_ptr(), &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO) < 0 {
                        return None;
                    }
                    if set_guid(mt.as_ptr(), &MF_MT_SUBTYPE, &sub) < 0 {
                        return None;
                    }
                    if set_u32(
                        mt.as_ptr(),
                        &MF_MT_INTERLACE_MODE,
                        MF_VIDEO_INTERLACE_PROGRESSIVE,
                    ) < 0
                    {
                        return None;
                    }
                    if set_u64(mt.as_ptr(), &MF_MT_FRAME_SIZE, pack_u64(width, height)) < 0 {
                        return None;
                    }
                    if set_u64(mt.as_ptr(), &MF_MT_FRAME_RATE, pack_u64(fps, 1)) < 0 {
                        return None;
                    }
                    let _ = set_u64(mt.as_ptr(), &MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1));
                    if output {
                        let _ = set_u32(mt.as_ptr(), &MF_MT_AVG_BITRATE, bitrate);
                        if !hevc {
                            let _ = set_u32(mt.as_ptr(), &MF_MT_MPEG2_PROFILE, H264_PROFILE_MAIN);
                        }
                    }
                    Some(mt)
                };

                let out_type = make_type(subtype, true)?;
                // IMFTransform::SetOutputType (slot 16)
                let set_output_type: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    *mut c_void,
                    u32,
                ) -> HRESULT = std::mem::transmute(transform.vtable_entry(16));
                if set_output_type(transform.as_ptr(), 0, out_type.as_ptr(), 0) < 0 {
                    return None;
                }

                let in_type = make_type(MF_VIDEO_FORMAT_NV12, false)?;
                // IMFTransform::SetInputType (slot 15)
                let set_input_type: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    *mut c_void,
                    u32,
                ) -> HRESULT = std::mem::transmute(transform.vtable_entry(15));
                if set_input_type(transform.as_ptr(), 0, in_type.as_ptr(), 0) < 0 {
                    return None;
                }

                // IMFTransform::GetOutputStreamInfo (slot 7)
                let get_out_info: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    *mut MftOutputStreamInfo,
                ) -> HRESULT = std::mem::transmute(transform.vtable_entry(7));
                let mut stream_info = MftOutputStreamInfo::default();
                let _ = get_out_info(transform.as_ptr(), 0, &mut stream_info);
                let provides_samples =
                    (stream_info.dw_flags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES) != 0;
                let output_buf_size = stream_info.cb_size.max(256 * 1024);

                // IMFTransform::ProcessMessage (slot 23)
                let process_msg: unsafe extern "system" fn(*mut c_void, u32, usize) -> HRESULT =
                    std::mem::transmute(transform.vtable_entry(23));
                let _ = process_msg(transform.as_ptr(), MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                let _ = process_msg(transform.as_ptr(), MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

                Some((provides_samples, output_buf_size))
            })();

            match setup {
                Some((provides_samples, output_buf_size)) => {
                    Some((transform, activate, hevc, provides_samples, output_buf_size))
                }
                None => {
                    drop(transform);
                    Self::shutdown_activate(&activate);
                    None
                }
            }
        }

        fn encode(&mut self, nv12: &[u8], micros: u64) -> Vec<Vec<u8>> {
            let mut packets = Vec::new();
            let Ok(nv12_len) = u32::try_from(nv12.len()) else {
                return packets;
            };
            // SAFETY: self.transform is a live IMFTransform and created samples/buffers are adopted
            // by ComPtr; each slot matches the documented method. Locked buffers are written or
            // read only within their reported lengths and only between Lock and Unlock.
            unsafe {
                let mut sample_raw: *mut c_void = null_mut();
                if (self.create_sample)(&mut sample_raw) < 0 {
                    return packets;
                }
                let Some(sample) = ComPtr::from_raw(sample_raw) else {
                    return packets;
                };
                let mut buf_raw: *mut c_void = null_mut();
                if (self.create_memory_buffer)(nv12_len, &mut buf_raw) < 0 {
                    return packets;
                }
                let Some(buffer) = ComPtr::from_raw(buf_raw) else {
                    return packets;
                };
                // IMFMediaBuffer::Lock (slot 3), Unlock (slot 4), SetCurrentLength (slot 6)
                let lock: unsafe extern "system" fn(
                    *mut c_void,
                    *mut *mut u8,
                    *mut u32,
                    *mut u32,
                ) -> HRESULT = std::mem::transmute(buffer.vtable_entry(3));
                let unlock: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                    std::mem::transmute(buffer.vtable_entry(4));
                let set_len: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
                    std::mem::transmute(buffer.vtable_entry(6));
                let mut dst_ptr: *mut u8 = null_mut();
                let mut max_len = 0u32;
                if lock(buffer.as_ptr(), &mut dst_ptr, &mut max_len, null_mut()) < 0 {
                    return packets;
                }
                if dst_ptr.is_null() || (max_len as usize) < nv12.len() {
                    let _ = unlock(buffer.as_ptr());
                    return packets;
                }
                std::ptr::copy_nonoverlapping(nv12.as_ptr(), dst_ptr, nv12.len());
                let _ = unlock(buffer.as_ptr());
                let _ = set_len(buffer.as_ptr(), nv12_len);

                // IMFSample::AddBuffer (slot 42), SetSampleTime (slot 36), SetSampleDuration (slot 38)
                let add_buf: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT =
                    std::mem::transmute(sample.vtable_entry(42));
                let set_time: unsafe extern "system" fn(*mut c_void, i64) -> HRESULT =
                    std::mem::transmute(sample.vtable_entry(36));
                let set_dur: unsafe extern "system" fn(*mut c_void, i64) -> HRESULT =
                    std::mem::transmute(sample.vtable_entry(38));
                if add_buf(sample.as_ptr(), buffer.as_ptr()) < 0 {
                    return packets;
                }
                let _ = set_time(sample.as_ptr(), (micros * 10) as i64);
                let _ = set_dur(
                    sample.as_ptr(),
                    (10_000_000 / u64::from(self.fps.max(1))) as i64,
                );

                // IMFTransform::ProcessInput (slot 24)
                let process_input: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    *mut c_void,
                    u32,
                ) -> HRESULT = std::mem::transmute(self.transform.vtable_entry(24));
                let hr_in = process_input(self.transform.as_ptr(), 0, sample.as_ptr(), 0);
                if hr_in < 0 && hr_in != MF_E_NOTACCEPTING {
                    return packets;
                }

                // Drain ProcessOutput (slot 25)
                let process_output: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    u32,
                    *mut MftOutputDataBuffer,
                    *mut u32,
                ) -> HRESULT = std::mem::transmute(self.transform.vtable_entry(25));

                let mut stream_changes = 0u32;
                for _ in 0..64 {
                    let allocated = if self.provides_samples {
                        None
                    } else {
                        let mut s_raw: *mut c_void = null_mut();
                        if (self.create_sample)(&mut s_raw) < 0 {
                            break;
                        }
                        let Some(s) = ComPtr::from_raw(s_raw) else {
                            break;
                        };
                        let mut b_raw: *mut c_void = null_mut();
                        if (self.create_memory_buffer)(self.output_buf_size, &mut b_raw) < 0 {
                            break;
                        }
                        let Some(b) = ComPtr::from_raw(b_raw) else {
                            break;
                        };
                        let add_b: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT =
                            std::mem::transmute(s.vtable_entry(42));
                        if add_b(s.as_ptr(), b.as_ptr()) < 0 {
                            break;
                        }
                        Some(s)
                    };

                    let mut out_buf = MftOutputDataBuffer {
                        dw_stream_id: 0,
                        p_sample: allocated.as_ref().map_or(null_mut(), ComPtr::as_ptr),
                        dw_status: 0,
                        p_events: null_mut(),
                    };
                    let mut status = 0u32;
                    let hr =
                        process_output(self.transform.as_ptr(), 0, 1, &mut out_buf, &mut status);
                    if !out_buf.p_events.is_null() {
                        let _ = ComPtr::from_raw(out_buf.p_events);
                    }
                    if hr == MF_E_TRANSFORM_NEED_MORE_INPUT {
                        break;
                    }
                    if hr == MF_E_TRANSFORM_STREAM_CHANGE {
                        stream_changes += 1;
                        if stream_changes > 4 {
                            break;
                        }
                        // IMFTransform::GetOutputAvailableType (slot 14) & SetOutputType (slot 16)
                        let get_out_type: FnMftGetOutputType =
                            std::mem::transmute(self.transform.vtable_entry(14));
                        let set_out_type: FnMftSetOutputType =
                            std::mem::transmute(self.transform.vtable_entry(16));
                        let mut renegotiated = false;
                        for type_idx in 0..16u32 {
                            let mut mt_raw: *mut c_void = null_mut();
                            if get_out_type(self.transform.as_ptr(), 0, type_idx, &mut mt_raw) < 0 {
                                break;
                            }
                            let Some(mt) = ComPtr::from_raw(mt_raw) else {
                                break;
                            };
                            if set_out_type(self.transform.as_ptr(), 0, mt.as_ptr(), 0) >= 0 {
                                renegotiated = true;
                                break;
                            }
                        }
                        if !renegotiated {
                            break;
                        }
                        let get_out_info: unsafe extern "system" fn(
                            *mut c_void,
                            u32,
                            *mut MftOutputStreamInfo,
                        )
                            -> HRESULT = std::mem::transmute(self.transform.vtable_entry(7));
                        let mut si = MftOutputStreamInfo::default();
                        if get_out_info(self.transform.as_ptr(), 0, &mut si) >= 0 {
                            self.provides_samples =
                                (si.dw_flags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES) != 0;
                            self.output_buf_size = si.cb_size.max(256 * 1024);
                        }
                        continue;
                    }
                    if hr < 0 {
                        break;
                    }
                    let out_sample = if self.provides_samples {
                        ComPtr::from_raw(out_buf.p_sample)
                    } else {
                        allocated
                    };
                    let Some(out_sample) = out_sample else {
                        break;
                    };
                    // IMFSample::ConvertToContiguousBuffer (slot 41)
                    let to_contig: unsafe extern "system" fn(
                        *mut c_void,
                        *mut *mut c_void,
                    ) -> HRESULT = std::mem::transmute(out_sample.vtable_entry(41));
                    let mut cb_raw: *mut c_void = null_mut();
                    if to_contig(out_sample.as_ptr(), &mut cb_raw) < 0 {
                        continue;
                    }
                    let Some(cb) = ComPtr::from_raw(cb_raw) else {
                        continue;
                    };
                    let lock_out: unsafe extern "system" fn(
                        *mut c_void,
                        *mut *mut u8,
                        *mut u32,
                        *mut u32,
                    ) -> HRESULT = std::mem::transmute(cb.vtable_entry(3));
                    let unlock_out: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                        std::mem::transmute(cb.vtable_entry(4));
                    let mut ptr: *mut u8 = null_mut();
                    let mut cur_len = 0u32;
                    if lock_out(cb.as_ptr(), &mut ptr, null_mut(), &mut cur_len) >= 0 {
                        if !ptr.is_null() && cur_len > 0 {
                            let bytes = std::slice::from_raw_parts(ptr, cur_len as usize);
                            let get_u32: unsafe extern "system" fn(
                                *mut c_void,
                                *const GUID,
                                *mut u32,
                            )
                                -> HRESULT = std::mem::transmute(out_sample.vtable_entry(7));
                            let mut clean_point = 0u32;
                            let is_key = (get_u32(
                                out_sample.as_ptr(),
                                &MF_SAMPLE_EXTENSION_CLEAN_POINT,
                                &mut clean_point,
                            ) >= 0
                                && clean_point != 0)
                                || annex_b_is_keyframe(bytes, self.hevc);
                            packets.push(encode_video_frame(
                                bytes,
                                is_key,
                                self.hevc,
                                self.width as u16,
                                self.height as u16,
                                micros,
                            ));
                        }
                        let _ = unlock_out(cb.as_ptr());
                    }
                }
            }
            packets
        }
    }

    impl Drop for MfEncoder {
        fn drop(&mut self) {
            // SAFETY: self.transform is still a live IMFTransform (slot 23 is ProcessMessage); the
            // transform and activate are released before MFShutdown, and mfplat is unloaded last.
            unsafe {
                let process_msg: unsafe extern "system" fn(*mut c_void, u32, usize) -> HRESULT =
                    std::mem::transmute(self.transform.vtable_entry(23));
                let _ = process_msg(self.transform.as_ptr(), MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                // Release COM transform and shut down its IMFActivate before MFShutdown.
                self.transform = ComPtr(null_mut());
                Self::shutdown_activate(&self.activate);
                self.activate = ComPtr(null_mut());
                (self.mf_shutdown)();
            }
        }
    }

    // ----- WASAPI Loopback Audio Capture -----

    #[repr(C, packed)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C, packed)]
    struct WaveFormatExtensible {
        format: WaveFormatEx,
        valid_bits_per_sample: u16,
        dw_channel_mask: u32,
        sub_format: GUID,
    }

    fn spawn_wasapi_loopback(
        tx: mpsc::Sender<Vec<u8>>,
        stop: Arc<AtomicBool>,
        started_at: Instant,
    ) {
        std::thread::spawn(move || {
            let _com = ComInit::new();
            let _ = run_wasapi_loopback(&tx, &stop, started_at);
        });
    }

    fn run_wasapi_loopback(
        tx: &mpsc::Sender<Vec<u8>>,
        stop: &AtomicBool,
        started_at: Instant,
    ) -> Option<()> {
        // SAFETY: runs on a thread with COM initialized (spawn_wasapi_loopback); each slot matches
        // the documented WASAPI method. The mix format is read unaligned (packed struct) and as
        // WAVEFORMATEXTENSIBLE only when cbSize >= 22; capture buffers are read before release.
        unsafe {
            let mut enum_raw: *mut c_void = null_mut();
            if CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                null_mut(),
                CLSCTX_ALL,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enum_raw,
            ) < 0
            {
                return None;
            }
            let enumerator = ComPtr::from_raw(enum_raw)?;

            // IMMDeviceEnumerator::GetDefaultAudioEndpoint (slot 4): eRender = 0, eConsole = 0
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(enumerator.vtable_entry(4));
            let mut dev_raw: *mut c_void = null_mut();
            if get_default(enumerator.as_ptr(), 0, 0, &mut dev_raw) < 0 {
                return None;
            }
            let device = ComPtr::from_raw(dev_raw)?;

            // IMMDevice::Activate (slot 3)
            let activate: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                u32,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(device.vtable_entry(3));
            let mut client_raw: *mut c_void = null_mut();
            if activate(
                device.as_ptr(),
                &IID_IAUDIO_CLIENT,
                CLSCTX_ALL,
                null_mut(),
                &mut client_raw,
            ) < 0
            {
                return None;
            }
            let audio_client = ComPtr::from_raw(client_raw)?;

            // IAudioClient::GetMixFormat (slot 8)
            let get_mix: unsafe extern "system" fn(*mut c_void, *mut *mut WaveFormatEx) -> HRESULT =
                std::mem::transmute(audio_client.vtable_entry(8));
            let mut fmt_ptr: *mut WaveFormatEx = null_mut();
            if get_mix(audio_client.as_ptr(), &mut fmt_ptr) < 0 || fmt_ptr.is_null() {
                return None;
            }
            struct CoMem(*mut c_void);
            impl Drop for CoMem {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        // SAFETY: self.0 is the GetMixFormat allocation, freed exactly once here.
                        unsafe { CoTaskMemFree(self.0) };
                    }
                }
            }
            let _fmt_guard = CoMem(fmt_ptr.cast());

            let fmt_tag = std::ptr::addr_of!((*fmt_ptr).w_format_tag).read_unaligned();
            let src_channels =
                usize::from(std::ptr::addr_of!((*fmt_ptr).n_channels).read_unaligned());
            let src_rate = std::ptr::addr_of!((*fmt_ptr).n_samples_per_sec).read_unaligned();
            let bits = std::ptr::addr_of!((*fmt_ptr).w_bits_per_sample).read_unaligned();
            let cb_size = std::ptr::addr_of!((*fmt_ptr).cb_size).read_unaligned();
            let is_float = if fmt_tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
                true
            } else if fmt_tag == WAVE_FORMAT_PCM && bits == 16 {
                false
            } else if fmt_tag == WAVE_FORMAT_EXTENSIBLE && cb_size >= 22 {
                let ext = fmt_ptr as *const WaveFormatExtensible;
                let sub = std::ptr::addr_of!((*ext).sub_format).read_unaligned();
                if guid_eq(&sub, &KSDATAFORMAT_SUBTYPE_IEEE_FLOAT) && bits == 32 {
                    true
                } else if guid_eq(&sub, &KSDATAFORMAT_SUBTYPE_PCM) && bits == 16 {
                    false
                } else {
                    return None;
                }
            } else {
                return None;
            };
            if src_channels == 0 || src_rate == 0 {
                return None;
            }

            // IAudioClient::Initialize (slot 3)
            let init_client: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                i64,
                i64,
                *const WaveFormatEx,
                *const GUID,
            ) -> HRESULT = std::mem::transmute(audio_client.vtable_entry(3));
            if init_client(
                audio_client.as_ptr(),
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                400_000, // 40 ms
                0,
                fmt_ptr,
                null(),
            ) < 0
            {
                return None;
            }

            // IAudioClient::GetService (slot 14)
            let get_service: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(audio_client.vtable_entry(14));
            let mut cap_raw: *mut c_void = null_mut();
            if get_service(
                audio_client.as_ptr(),
                &IID_IAUDIO_CAPTURE_CLIENT,
                &mut cap_raw,
            ) < 0
            {
                return None;
            }
            let capture_client = ComPtr::from_raw(cap_raw)?;

            // IAudioClient::Start (slot 10) / Stop (slot 11)
            let start_fn: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(audio_client.vtable_entry(10));
            let stop_fn: unsafe extern "system" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(audio_client.vtable_entry(11));
            if start_fn(audio_client.as_ptr()) < 0 {
                return None;
            }

            let get_next_size: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
                std::mem::transmute(capture_client.vtable_entry(5));
            let get_buffer: unsafe extern "system" fn(
                *mut c_void,
                *mut *mut u8,
                *mut u32,
                *mut u32,
                *mut u64,
                *mut u64,
            ) -> HRESULT = std::mem::transmute(capture_client.vtable_entry(3));
            let release_buffer: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
                std::mem::transmute(capture_client.vtable_entry(4));

            const TARGET_RATE: u32 = 48_000;
            const CHUNK_SAMPLES: usize = 960 * 2; // 20 ms stereo at 48 kHz
            let mut pcm_accum: Vec<i16> = Vec::with_capacity(CHUNK_SAMPLES * 2);
            let mut stereo_scratch: Vec<i16> = Vec::new();

            while !stop.load(Ordering::Relaxed) {
                let mut packet_frames = 0u32;
                if get_next_size(capture_client.as_ptr(), &mut packet_frames) < 0 {
                    break;
                }
                if packet_frames == 0 {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                }
                while packet_frames > 0 && !stop.load(Ordering::Relaxed) {
                    let mut data_ptr: *mut u8 = null_mut();
                    let mut num_frames = 0u32;
                    let mut flags = 0u32;
                    let hr = get_buffer(
                        capture_client.as_ptr(),
                        &mut data_ptr,
                        &mut num_frames,
                        &mut flags,
                        null_mut(),
                        null_mut(),
                    );
                    if hr < 0 {
                        break;
                    }
                    if num_frames > 0 {
                        let frames = num_frames as usize;
                        if (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || data_ptr.is_null() {
                            let out_frames = if src_rate == TARGET_RATE {
                                frames
                            } else {
                                ((u64::from(num_frames) * u64::from(TARGET_RATE))
                                    / u64::from(src_rate)) as usize
                            };
                            pcm_accum.resize(pcm_accum.len() + out_frames * 2, 0);
                        } else if let Some(total_bytes) = frames
                            .checked_mul(src_channels)
                            .and_then(|n| n.checked_mul(if is_float { 4 } else { 2 }))
                        {
                            let raw = std::slice::from_raw_parts(data_ptr, total_bytes);
                            stereo_scratch.clear();
                            stereo_scratch.reserve(frames.saturating_mul(2));
                            if is_float {
                                let frame_bytes = src_channels * 4;
                                for frame in raw.chunks_exact(frame_bytes) {
                                    let mut ch = frame.as_chunks::<4>().0.iter();
                                    let l =
                                        ch.next().map(|&b| f32::from_le_bytes(b)).unwrap_or(0.0);
                                    let r = if src_channels >= 2 {
                                        ch.next().map(|&b| f32::from_le_bytes(b)).unwrap_or(l)
                                    } else {
                                        l
                                    };
                                    stereo_scratch
                                        .push((l.clamp(-1.0, 1.0) * 32767.0).round() as i16);
                                    stereo_scratch
                                        .push((r.clamp(-1.0, 1.0) * 32767.0).round() as i16);
                                }
                            } else {
                                let frame_bytes = src_channels * 2;
                                for frame in raw.chunks_exact(frame_bytes) {
                                    let mut ch = frame.as_chunks::<2>().0.iter();
                                    let l = ch.next().map(|&b| i16::from_le_bytes(b)).unwrap_or(0);
                                    let r = if src_channels >= 2 {
                                        ch.next().map(|&b| i16::from_le_bytes(b)).unwrap_or(l)
                                    } else {
                                        l
                                    };
                                    stereo_scratch.push(l);
                                    stereo_scratch.push(r);
                                }
                            }
                            if src_rate == TARGET_RATE {
                                pcm_accum.extend_from_slice(&stereo_scratch);
                            } else {
                                let out_frames = ((u64::from(num_frames) * u64::from(TARGET_RATE))
                                    / u64::from(src_rate))
                                .max(1) as usize;
                                for i in 0..out_frames {
                                    let pos =
                                        (i as f64) * (f64::from(src_rate) / f64::from(TARGET_RATE));
                                    let idx0 = (pos as usize).min(frames.saturating_sub(1));
                                    let idx1 = (idx0 + 1).min(frames.saturating_sub(1));
                                    let frac = pos - (idx0 as f64);
                                    let l0 = f64::from(stereo_scratch[idx0 * 2]);
                                    let l1 = f64::from(stereo_scratch[idx1 * 2]);
                                    let r0 = f64::from(stereo_scratch[idx0 * 2 + 1]);
                                    let r1 = f64::from(stereo_scratch[idx1 * 2 + 1]);
                                    pcm_accum.push((l0 + (l1 - l0) * frac).round() as i16);
                                    pcm_accum.push((r0 + (r1 - r0) * frac).round() as i16);
                                }
                            }
                        }
                    }
                    let _ = release_buffer(capture_client.as_ptr(), num_frames);
                    while pcm_accum.len() >= CHUNK_SAMPLES {
                        let block = ima_adpcm_encode(&pcm_accum[..CHUNK_SAMPLES], 2);
                        pcm_accum.drain(..CHUNK_SAMPLES);
                        let micros = started_at.elapsed().as_micros() as u64;
                        let packet = encode_audio_frame(
                            &block,
                            AUDIO_FORMAT_IMA_ADPCM,
                            TARGET_RATE,
                            2,
                            micros,
                        );
                        // Drop audio packets if channel is full so audio never stalls video.
                        let _ = tx.try_send(packet);
                    }
                    if get_next_size(capture_client.as_ptr(), &mut packet_frames) < 0 {
                        packet_frames = 0;
                    }
                }
            }
            let _ = stop_fn(audio_client.as_ptr());
            Some(())
        }
    }

    /// Starts Windows hardware screen capture (DXGI Desktop Duplication with GDI fallback),
    /// Media Foundation H.264/HEVC encoding, and optional WASAPI loopback audio, returning a
    /// `DuplexStream` emitting 18-byte framed packets identical to the macOS helper.
    pub async fn start(options: Value) -> Result<DuplexStream, String> {
        let opts = Options::parse(&options);
        let (init_tx, init_rx) = oneshot::channel::<Result<(), String>>();
        let (pkt_tx, mut pkt_rx) = mpsc::channel::<Vec<u8>>(32);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_video = stop.clone();
        let pkt_tx_for_audio = pkt_tx.clone();
        let stop_for_audio = stop.clone();

        std::thread::spawn(move || {
            // SAFETY: takes a predefined DPI_AWARENESS_CONTEXT constant; affects only this thread.
            let was_dpi =
                unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let _com = ComInit::new();
            let monitor = match super::super::windows::target_monitor(opts.display.as_deref()) {
                Some(m) => m,
                None => {
                    let _ = init_tx.send(Err(NO_VIDEO.into()));
                    // SAFETY: restores the context this same thread saved above.
                    unsafe { SetThreadDpiAwarenessContext(was_dpi) };
                    return;
                }
            };
            let mut capturer = Capturer::new(&monitor, opts.long_edge);
            let (width, height) = capturer.dimensions();
            let mut encoder = match MfEncoder::new(width, height, &opts) {
                Ok(enc) => enc,
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                    // SAFETY: restores the context this same thread saved above.
                    unsafe { SetThreadDpiAwarenessContext(was_dpi) };
                    return;
                }
            };
            let started_at = Instant::now();
            if opts.audio {
                spawn_wasapi_loopback(pkt_tx_for_audio, stop_for_audio, started_at);
            }
            let _ = init_tx.send(Ok(()));

            let frame_interval = Duration::from_nanos(1_000_000_000 / u64::from(opts.fps.max(1)));
            let mut bgra = Vec::new();
            let mut nv12 = Vec::new();
            let mut last_sent = Instant::now();
            while !stop_for_video.load(Ordering::Relaxed) {
                let tick = Instant::now();
                let timeout_ms = frame_interval.as_millis().clamp(1, 100) as u32;
                let captured = capturer.capture(timeout_ms, &mut bgra);
                let micros = started_at.elapsed().as_micros() as u64;
                if captured {
                    bgra_to_nv12(&bgra, width as usize, height as usize, &mut nv12);
                    for packet in encoder.encode(&nv12, micros) {
                        last_sent = Instant::now();
                        // Drop video frame if downstream cannot keep up rather than blocking indefinitely.
                        if pkt_tx.blocking_send(packet).is_err() {
                            stop_for_video.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                } else if last_sent.elapsed() >= Duration::from_secs(1) {
                    let keepalive = encode_video_frame(
                        &[],
                        false,
                        encoder.hevc,
                        width as u16,
                        height as u16,
                        micros,
                    );
                    last_sent = Instant::now();
                    if pkt_tx.blocking_send(keepalive).is_err() {
                        stop_for_video.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                if let Some(rest) = frame_interval.checked_sub(tick.elapsed()) {
                    if matches!(capturer, Capturer::Gdi(_)) {
                        std::thread::sleep(rest);
                    }
                }
            }
            // SAFETY: restores the context this same thread saved above.
            unsafe { SetThreadDpiAwarenessContext(was_dpi) };
        });

        init_rx.await.map_err(|_| NO_VIDEO.to_owned())??;

        let (mut writer, reader) = tokio::io::duplex(512 * 1024);
        tokio::spawn(async move {
            while let Some(packet) = pkt_rx.recv().await {
                if writer.write_all(&packet).await.is_err() {
                    break;
                }
            }
            stop.store(true, Ordering::Relaxed);
        });
        Ok(reader)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_and_audio_headers_match_18_byte_big_endian_protocol() {
        let video = encode_video_frame(&[0, 0, 0, 1, 0x65], true, true, 1920, 1080, 1_234_567);
        assert_eq!(video.len(), HEADER_LEN + 5);
        assert_eq!(u32::from_be_bytes(video[0..4].try_into().unwrap()), 5);
        assert_eq!(video[4], FLAG_KEYFRAME | FLAG_HEVC);
        assert_eq!(video[5], 0);
        assert_eq!(u16::from_be_bytes(video[6..8].try_into().unwrap()), 1920);
        assert_eq!(u16::from_be_bytes(video[8..10].try_into().unwrap()), 1080);
        assert_eq!(
            u64::from_be_bytes(video[10..18].try_into().unwrap()),
            1_234_567
        );
        assert_eq!(&video[18..], &[0, 0, 0, 1, 0x65]);

        let audio = encode_audio_frame(&[1, 2, 3, 4], AUDIO_FORMAT_IMA_ADPCM, 48_000, 2, 9_876_543);
        assert_eq!(audio.len(), HEADER_LEN + 4);
        assert_eq!(u32::from_be_bytes(audio[0..4].try_into().unwrap()), 4);
        assert_eq!(audio[4], FLAG_AUDIO);
        assert_eq!(audio[5], AUDIO_FORMAT_IMA_ADPCM);
        assert_eq!(u16::from_be_bytes(audio[6..8].try_into().unwrap()), 480);
        assert_eq!(u16::from_be_bytes(audio[8..10].try_into().unwrap()), 2);
        assert_eq!(
            u64::from_be_bytes(audio[10..18].try_into().unwrap()),
            9_876_543
        );
        assert_eq!(&audio[18..], &[1, 2, 3, 4]);

        let pcm = encode_audio_frame(&[0, 1], AUDIO_FORMAT_PCM_S16LE, 48_000, 1, 42);
        assert_eq!(pcm[4], FLAG_AUDIO);
        assert_eq!(pcm[5], AUDIO_FORMAT_PCM_S16LE);
        assert_eq!(u16::from_be_bytes(pcm[8..10].try_into().unwrap()), 1);
    }

    #[test]
    fn ima_adpcm_round_trip_mono_and_stereo_preserves_waveform() {
        // Stereo 440 Hz (L) & 880 Hz (R) sine waves over 20 ms at 48 kHz (960 frames).
        let frames = 960usize;
        let mut stereo = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f64 / 48_000.0;
            let l = ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 20_000.0).round() as i16;
            let r = ((2.0 * std::f64::consts::PI * 880.0 * t).sin() * 16_000.0).round() as i16;
            stereo.push(l);
            stereo.push(r);
        }
        let encoded = ima_adpcm_encode(&stereo, 2);
        // Header (8 bytes) + 959 stereo nibble-bytes = 967 bytes (~4:1 compression vs 3840 bytes).
        assert_eq!(encoded.len(), 8 + (frames - 1));
        assert_eq!(encoded[3], 0);
        assert_eq!(encoded[7], 0);
        let decoded = ima_adpcm_decode(&encoded, 2);
        assert_eq!(decoded.len(), stereo.len());
        assert_eq!(decoded[0], stereo[0]);
        assert_eq!(decoded[1], stereo[1]);
        let mse: f64 = stereo
            .iter()
            .zip(&decoded)
            .map(|(&a, &b)| {
                let d = f64::from(a) - f64::from(b);
                d * d
            })
            .sum::<f64>()
            / stereo.len() as f64;
        let rms_err = mse.sqrt();
        assert!(rms_err < 600.0, "stereo RMS error too high: {rms_err}");

        // Mono 660 Hz sine wave over 961 frames (odd frame count -> exact nibble pairs after frame 0).
        let mono_frames = 961usize;
        let mono: Vec<i16> = (0..mono_frames)
            .map(|i| {
                let t = i as f64 / 48_000.0;
                ((2.0 * std::f64::consts::PI * 660.0 * t).sin() * 22_000.0).round() as i16
            })
            .collect();
        let encoded_mono = ima_adpcm_encode(&mono, 1);
        assert_eq!(encoded_mono.len(), 4 + (mono_frames - 1) / 2);
        assert_eq!(encoded_mono[3], 0);
        let decoded_mono = ima_adpcm_decode(&encoded_mono, 1);
        assert_eq!(decoded_mono.len(), mono.len());
        assert_eq!(decoded_mono[0], mono[0]);
        let mono_rms = (mono
            .iter()
            .zip(&decoded_mono)
            .map(|(&a, &b)| {
                let d = f64::from(a) - f64::from(b);
                d * d
            })
            .sum::<f64>()
            / mono.len() as f64)
            .sqrt();
        assert!(mono_rms < 600.0, "mono RMS error too high: {mono_rms}");
    }

    #[test]
    fn bgra_to_nv12_produces_expected_geometry_and_chroma() {
        let (w, h) = (4usize, 4usize);
        // Solid pure red in BGRA = (0, 0, 255, 255).
        let mut bgra = Vec::with_capacity(w * h * 4);
        for _ in 0..(w * h) {
            bgra.extend_from_slice(&[0, 0, 255, 255]);
        }
        let mut nv12 = Vec::new();
        bgra_to_nv12(&bgra, w, h, &mut nv12);
        assert_eq!(nv12.len(), w * h * 3 / 2);
        // BT.601 studio red: Y ≈ 82, U ≈ 90, V ≈ 240.
        for &y in &nv12[..w * h] {
            assert!((y as i32 - 82).abs() <= 2, "unexpected Y={y}");
        }
        let uv = &nv12[w * h..];
        assert_eq!(uv.len(), 8);
        for pair in uv.as_chunks::<2>().0 {
            assert!((pair[0] as i32 - 90).abs() <= 2, "unexpected U={}", pair[0]);
            assert!(
                (pair[1] as i32 - 240).abs() <= 2,
                "unexpected V={}",
                pair[1]
            );
        }

        // Solid white (255, 255, 255, 255): Y = 235, U = 128, V = 128.
        let white = vec![255u8; w * h * 4];
        bgra_to_nv12(&white, w, h, &mut nv12);
        assert!(nv12[..w * h].iter().all(|&y| y == 235));
        assert!(nv12[w * h..]
            .as_chunks::<2>()
            .0
            .iter()
            .all(|p| *p == [128, 128]));
    }
}
