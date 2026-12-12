//! Media Foundation hardware/MFT video decoder (H.264 & HEVC Annex B -> NV12) for Windows.
//!
//! Dynamically loads `mfplat.dll` so machines without the Media Feature Pack still start cleanly
//! and cross-compilation on `x86_64-pc-windows-gnu` needs no extra Cargo crates or import libs.
use super::{Codec, Decoded, Nv12Frame};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::core::{GUID, HRESULT};

const S_OK: HRESULT = 0;
const S_FALSE: HRESULT = 1;
const MF_E_TRANSFORM_NEED_MORE_INPUT: HRESULT = 0xC00D_6D72_u32 as i32;
const MF_E_TRANSFORM_STREAM_CHANGE: HRESULT = 0xC00D_6D61_u32 as i32;
const MF_E_NOTACCEPTING: HRESULT = 0xC00D_36B5_u32 as i32;
const MF_E_NO_MORE_TYPES: HRESULT = 0xC00D_36B9_u32 as i32;

const MF_VERSION: u32 = (0x0002 << 16) | 0x0070;
const MFSTARTUP_LITE: u32 = 1;

const MFT_ENUM_FLAG_SYNCMFT: u32 = 0x0000_0001;
const MFT_ENUM_FLAG_LOCALMFT: u32 = 0x0000_0010;
const MFT_ENUM_FLAG_SORTANDFILTER: u32 = 0x0000_0040;

const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x0000_0100;
const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES: u32 = 0x0000_0200;

const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0x0000_0000;
const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_END_OF_STREAM: u32 = 0x1000_0002;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;

const MF_NOMINAL_RANGE_0_255: u32 = 1;

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
    GUID {
        data1: d1,
        data2: d2,
        data3: d3,
        data4: d4,
    }
}

const CLSID_CMS_H264_DECODER_MFT: GUID = guid(
    0x62CE_7E72,
    0x4C71,
    0x4D20,
    [0xB1, 0x5D, 0x45, 0x28, 0x31, 0xA8, 0x7D, 0x9D],
);
const IID_IMF_TRANSFORM: GUID = guid(
    0xBF94_C121,
    0x5B05,
    0x4E6F,
    [0x80, 0x00, 0xBA, 0x59, 0x89, 0x61, 0x41, 0x4D],
);
const IID_IMF_2D_BUFFER: GUID = guid(
    0x7DC9_D5F9,
    0x9ED9,
    0x44EC,
    [0x9B, 0xBF, 0x06, 0x00, 0xBB, 0x58, 0x9F, 0xBB],
);
const MFT_CATEGORY_VIDEO_DECODER: GUID = guid(
    0xD6C0_2D4B,
    0x6833,
    0x45B4,
    [0x97, 0x1A, 0x05, 0xA4, 0xB0, 0x4B, 0xAB, 0x91],
);
const MF_MEDIA_TYPE_VIDEO: GUID = guid(
    0x7364_6976,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);
const MF_VIDEO_FORMAT_H264: GUID = guid(
    0x3436_3248,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);
const MF_VIDEO_FORMAT_HEVC: GUID = guid(
    0x4356_4548,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);
const MF_VIDEO_FORMAT_NV12: GUID = guid(
    0x3231_564E,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);
const MF_MT_MAJOR_TYPE: GUID = guid(
    0x48EB_A18E,
    0xF8C9,
    0x4687,
    [0xBF, 0x11, 0x0A, 0x74, 0xC9, 0xF9, 0x6A, 0x8F],
);
const MF_MT_SUBTYPE: GUID = guid(
    0xF7E3_4C9A,
    0x42E8,
    0x4714,
    [0xB7, 0x4B, 0xCB, 0x29, 0xD7, 0x2C, 0x35, 0xE5],
);
const MF_MT_FRAME_SIZE: GUID = guid(
    0x1652_C33D,
    0xD6B2,
    0x4012,
    [0xB8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xA3, 0x7D],
);
const MF_MT_DEFAULT_STRIDE: GUID = guid(
    0x644B_4E48,
    0x1E02,
    0x4516,
    [0xB0, 0xEB, 0xC0, 0x1C, 0xA9, 0xD4, 0x9A, 0xC6],
);
const MF_MT_VIDEO_NOMINAL_RANGE: GUID = guid(
    0xC21B_8EE5,
    0xB956,
    0x4071,
    [0x8D, 0xAF, 0x32, 0x5E, 0xDF, 0x5C, 0xAB, 0x11],
);
const CODECAPI_AV_LOW_LATENCY_MODE: GUID = guid(
    0x9C27_891A,
    0xED7A,
    0x40E1,
    [0x88, 0xE8, 0xB2, 0x27, 0x27, 0xA0, 0x24, 0xEE],
);
const MF_SAMPLE_EXTENSION_CLEAN_POINT: GUID = guid(
    0x9CDF_01D8,
    0xA0F0,
    0x43BA,
    [0xB0, 0x77, 0xEA, 0xA0, 0x6C, 0xBD, 0x72, 0x8A],
);
const MF_TRANSFORM_ASYNC: GUID = guid(
    0xF81A_699A,
    0x649A,
    0x497D,
    [0x8C, 0x73, 0x29, 0xF8, 0xFE, 0xD6, 0xAD, 0x7A],
);

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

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
    p_sample: *mut ComObj,
    dw_status: u32,
    p_events: *mut ComObj,
}

/// Opaque COM object pointer whose first field is a pointer to an array of method pointers.
#[repr(C)]
struct ComObj {
    vtable: *const *const c_void,
}

struct ComPtr(*mut ComObj);

impl ComPtr {
    fn from_raw(ptr: *mut ComObj) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn as_ptr(&self) -> *mut ComObj {
        self.0
    }

    /// # Safety
    ///
    /// `self` must point to a live COM object whose vtable has more than `slot` entries.
    unsafe fn vtable_fn(&self, slot: usize) -> *const c_void {
        // SAFETY: `self.0` is non-null and live (ComPtr invariant) and the caller keeps `slot`
        // inside the vtable, so both the object header and the vtable entry are readable.
        unsafe { *((*self.0).vtable.add(slot)) }
    }

    /// # Safety
    ///
    /// `self` must point to a live COM object.
    unsafe fn query_interface(&self, riid: &GUID) -> Option<ComPtr> {
        type QueryInterfaceFn =
            unsafe extern "system" fn(*mut ComObj, *const GUID, *mut *mut c_void) -> HRESULT;
        // SAFETY: slot 0 of every COM vtable is IUnknown::QueryInterface with this signature.
        let f: QueryInterfaceFn = unsafe { std::mem::transmute(self.vtable_fn(0)) };
        let mut out: *mut c_void = null_mut();
        // SAFETY: `self.0` is live, `riid` is a valid GUID and `out` a valid out-pointer; on
        // success `out` holds an AddRef'd reference that the new ComPtr takes ownership of.
        if unsafe { f(self.0, riid, &mut out) } >= 0 {
            ComPtr::from_raw(out as *mut ComObj)
        } else {
            None
        }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            type ReleaseFn = unsafe extern "system" fn(*mut ComObj) -> u32;
            // SAFETY: every ComPtr here wraps an owned reference returned by a COM/MF API, so
            // the object is live; slot 2 is IUnknown::Release, giving back exactly that reference.
            unsafe {
                let f: ReleaseFn = std::mem::transmute(self.vtable_fn(2));
                f(self.0);
            }
        }
    }
}

// IMFAttributes helpers (slots 7, 8, 10, 21, 24).
/// # Safety
///
/// `obj` must be a live interface pointer whose interface derives from IMFAttributes.
unsafe fn attr_get_u32(obj: &ComPtr, key: &GUID) -> Option<u32> {
    type Fn = unsafe extern "system" fn(*mut ComObj, *const GUID, *mut u32) -> HRESULT;
    // SAFETY: IMFAttributes slot 7 is GetUINT32 with this signature, and the
    // caller guarantees the object implements IMFAttributes.
    let f: Fn = unsafe { std::mem::transmute(obj.vtable_fn(7)) };
    let mut val = 0u32;
    // SAFETY: `obj` is live and `key` and `&mut val` are valid for the duration of the call.
    (unsafe { f(obj.as_ptr(), key, &mut val) } >= 0).then_some(val)
}

/// # Safety
///
/// `obj` must be a live interface pointer whose interface derives from IMFAttributes.
unsafe fn attr_get_u64(obj: &ComPtr, key: &GUID) -> Option<u64> {
    type Fn = unsafe extern "system" fn(*mut ComObj, *const GUID, *mut u64) -> HRESULT;
    // SAFETY: IMFAttributes slot 8 is GetUINT64 with this signature, and the
    // caller guarantees the object implements IMFAttributes.
    let f: Fn = unsafe { std::mem::transmute(obj.vtable_fn(8)) };
    let mut val = 0u64;
    // SAFETY: `obj` is live and `key` and `&mut val` are valid for the duration of the call.
    (unsafe { f(obj.as_ptr(), key, &mut val) } >= 0).then_some(val)
}

/// # Safety
///
/// `obj` must be a live interface pointer whose interface derives from IMFAttributes.
unsafe fn attr_get_guid(obj: &ComPtr, key: &GUID) -> Option<GUID> {
    type Fn = unsafe extern "system" fn(*mut ComObj, *const GUID, *mut GUID) -> HRESULT;
    // SAFETY: IMFAttributes slot 10 is GetGUID with this signature, and the
    // caller guarantees the object implements IMFAttributes.
    let f: Fn = unsafe { std::mem::transmute(obj.vtable_fn(10)) };
    let mut val = guid(0, 0, 0, [0; 8]);
    // SAFETY: `obj` is live and `key` and `&mut val` are valid for the duration of the call.
    (unsafe { f(obj.as_ptr(), key, &mut val) } >= 0).then_some(val)
}

/// # Safety
///
/// `obj` must be a live interface pointer whose interface derives from IMFAttributes.
unsafe fn attr_set_u32(obj: &ComPtr, key: &GUID, val: u32) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, *const GUID, u32) -> HRESULT;
    // SAFETY: IMFAttributes slot 21 is SetUINT32 with this signature, and the
    // caller guarantees the object implements IMFAttributes.
    let f: Fn = unsafe { std::mem::transmute(obj.vtable_fn(21)) };
    // SAFETY: `obj` is live and `key` is a valid GUID reference for the call.
    unsafe { f(obj.as_ptr(), key, val) }
}

/// # Safety
///
/// `obj` must be a live interface pointer whose interface derives from IMFAttributes.
unsafe fn attr_set_guid(obj: &ComPtr, key: &GUID, val: &GUID) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, *const GUID, *const GUID) -> HRESULT;
    // SAFETY: IMFAttributes slot 24 is SetGUID with this signature, and the
    // caller guarantees the object implements IMFAttributes.
    let f: Fn = unsafe { std::mem::transmute(obj.vtable_fn(24)) };
    // SAFETY: `obj` is live and `key` and `val` are valid GUID references for the call.
    unsafe { f(obj.as_ptr(), key, val) }
}

// IMFActivate (slot 33: ActivateObject).
/// # Safety
///
/// `activate` must be a live IMFActivate interface pointer.
unsafe fn activate_object(activate: &ComPtr, riid: &GUID) -> Option<ComPtr> {
    type Fn = unsafe extern "system" fn(*mut ComObj, *const GUID, *mut *mut c_void) -> HRESULT;
    // SAFETY: IMFActivate slot 33 is ActivateObject with this signature, and the
    // caller guarantees the object implements IMFActivate.
    let f: Fn = unsafe { std::mem::transmute(activate.vtable_fn(33)) };
    let mut out: *mut c_void = null_mut();
    // SAFETY: `activate` is live, `riid` and `&mut out` are valid; a returned object is an
    // AddRef'd reference that the new ComPtr owns.
    if unsafe { f(activate.as_ptr(), riid, &mut out) } >= 0 {
        ComPtr::from_raw(out as *mut ComObj)
    } else {
        None
    }
}

// IMFMediaBuffer (slots 3: Lock, 4: Unlock, 6: SetCurrentLength).
struct BufferLock<'a> {
    buf: &'a ComPtr,
    ptr: *mut u8,
    max_len: u32,
    cur_len: u32,
}

impl<'a> BufferLock<'a> {
    /// # Safety
    ///
    /// `buf` must be a live IMFMediaBuffer interface pointer.
    unsafe fn lock(buf: &'a ComPtr) -> Option<Self> {
        type Fn =
            unsafe extern "system" fn(*mut ComObj, *mut *mut u8, *mut u32, *mut u32) -> HRESULT;
        // SAFETY: IMFMediaBuffer slot 3 is Lock with this signature, and the
        // caller guarantees the object implements IMFMediaBuffer.
        let f: Fn = unsafe { std::mem::transmute(buf.vtable_fn(3)) };
        let mut ptr: *mut u8 = null_mut();
        let mut max_len = 0u32;
        let mut cur_len = 0u32;
        // SAFETY: `buf` is live and all three out-pointers refer to locals valid for the call.
        if unsafe { f(buf.as_ptr(), &mut ptr, &mut max_len, &mut cur_len) } < 0 {
            return None;
        }
        let guard = Self {
            buf,
            ptr,
            max_len,
            cur_len,
        };
        if ptr.is_null() {
            // Dropping `guard` calls `buffer_unlock` so a null-pointer lock is never leaked.
            return None;
        }
        Some(guard)
    }
}

impl Drop for BufferLock<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.buf` is the IMFMediaBuffer that `lock` locked and still borrows, so it is
        // live and owes exactly one Unlock.
        unsafe { buffer_unlock(self.buf) };
    }
}

/// # Safety
///
/// `buf` must be a live IMFMediaBuffer that the caller currently holds locked.
unsafe fn buffer_unlock(buf: &ComPtr) {
    type Fn = unsafe extern "system" fn(*mut ComObj) -> HRESULT;
    // SAFETY: IMFMediaBuffer slot 4 is Unlock with this signature, and the
    // caller guarantees the object implements IMFMediaBuffer.
    let f: Fn = unsafe { std::mem::transmute(buf.vtable_fn(4)) };
    // SAFETY: `buf` is live and locked, so this Unlock pairs with the caller's Lock.
    unsafe {
        let _ = f(buf.as_ptr());
    }
}

/// # Safety
///
/// `buf` must be a live IMFMediaBuffer interface pointer.
unsafe fn buffer_set_current_length(buf: &ComPtr, len: u32) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, u32) -> HRESULT;
    // SAFETY: IMFMediaBuffer slot 6 is SetCurrentLength with this signature, and the
    // caller guarantees the object implements IMFMediaBuffer.
    let f: Fn = unsafe { std::mem::transmute(buf.vtable_fn(6)) };
    // SAFETY: `buf` is live; SetCurrentLength takes a plain value and rejects lengths past
    // the buffer's maximum.
    unsafe { f(buf.as_ptr(), len) }
}

// IMF2DBuffer (slots 7: GetContiguousLength, 8: ContiguousCopyTo).
/// # Safety
///
/// `buf2d` must be a live IMF2DBuffer interface pointer.
unsafe fn buffer2d_contiguous_copy(buf2d: &ComPtr) -> Option<Vec<u8>> {
    type GetLenFn = unsafe extern "system" fn(*mut ComObj, *mut u32) -> HRESULT;
    type CopyToFn = unsafe extern "system" fn(*mut ComObj, *mut u8, u32) -> HRESULT;
    // SAFETY: IMF2DBuffer slot 7 is GetContiguousLength with this signature, and the
    // caller guarantees the object implements IMF2DBuffer.
    let get_len: GetLenFn = unsafe { std::mem::transmute(buf2d.vtable_fn(7)) };
    // SAFETY: IMF2DBuffer slot 8 is ContiguousCopyTo with this signature, and the
    // caller guarantees the object implements IMF2DBuffer.
    let copy_to: CopyToFn = unsafe { std::mem::transmute(buf2d.vtable_fn(8)) };
    let mut len = 0u32;
    // SAFETY: `buf2d` is live and `&mut len` is a valid out-pointer.
    if unsafe { get_len(buf2d.as_ptr(), &mut len) } < 0 || len == 0 {
        return None;
    }
    let mut data = vec![0u8; len as usize];
    // SAFETY: `buf2d` is live and `data` is exactly `len` bytes, the destination size passed.
    if unsafe { copy_to(buf2d.as_ptr(), data.as_mut_ptr(), len) } >= 0 {
        Some(data)
    } else {
        None
    }
}

// IMFSample (slots 36: SetSampleTime, 41: ConvertToContiguousBuffer, 42: AddBuffer).
/// # Safety
///
/// `sample` must be a live IMFSample interface pointer.
unsafe fn sample_set_time(sample: &ComPtr, hns: i64) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, i64) -> HRESULT;
    // SAFETY: IMFSample slot 36 is SetSampleTime with this signature, and the
    // caller guarantees the object implements IMFSample.
    let f: Fn = unsafe { std::mem::transmute(sample.vtable_fn(36)) };
    // SAFETY: `sample` is live and the call takes only a value argument.
    unsafe { f(sample.as_ptr(), hns) }
}

/// # Safety
///
/// `sample` must be a live IMFSample interface pointer.
unsafe fn sample_convert_to_contiguous_buffer(sample: &ComPtr) -> Option<ComPtr> {
    type Fn = unsafe extern "system" fn(*mut ComObj, *mut *mut ComObj) -> HRESULT;
    // SAFETY: IMFSample slot 41 is ConvertToContiguousBuffer with this signature, and the
    // caller guarantees the object implements IMFSample.
    let f: Fn = unsafe { std::mem::transmute(sample.vtable_fn(41)) };
    let mut out: *mut ComObj = null_mut();
    // SAFETY: `sample` is live and `&mut out` is valid; a returned buffer is an AddRef'd
    // reference that the new ComPtr owns.
    if unsafe { f(sample.as_ptr(), &mut out) } >= 0 {
        ComPtr::from_raw(out)
    } else {
        None
    }
}

/// # Safety
///
/// `sample` must be a live IMFSample and `buf` a live IMFMediaBuffer.
unsafe fn sample_add_buffer(sample: &ComPtr, buf: &ComPtr) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, *mut ComObj) -> HRESULT;
    // SAFETY: IMFSample slot 42 is AddBuffer with this signature, and the
    // caller guarantees the object implements IMFSample.
    let f: Fn = unsafe { std::mem::transmute(sample.vtable_fn(42)) };
    // SAFETY: both pointers are live; AddBuffer takes its own reference to `buf`.
    unsafe { f(sample.as_ptr(), buf.as_ptr()) }
}

// IMFTransform (slots 7, 8, 14, 15, 16, 18, 23, 24, 25).
/// # Safety
///
/// `mft` must be a live IMFTransform interface pointer.
unsafe fn mft_get_output_stream_info(mft: &ComPtr) -> Result<MftOutputStreamInfo, HRESULT> {
    type Fn = unsafe extern "system" fn(*mut ComObj, u32, *mut MftOutputStreamInfo) -> HRESULT;
    // SAFETY: IMFTransform slot 7 is GetOutputStreamInfo with this signature (caller
    // guarantees an IMFTransform); MftOutputStreamInfo is repr(C) like MFT_OUTPUT_STREAM_INFO.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(7)) };
    let mut info = MftOutputStreamInfo::default();
    // SAFETY: `mft` is live and `&mut info` points to a correctly laid-out local.
    let hr = unsafe { f(mft.as_ptr(), 0, &mut info) };
    if hr >= 0 { Ok(info) } else { Err(hr) }
}

/// # Safety
///
/// `mft` must be a live IMFTransform interface pointer.
unsafe fn mft_get_attributes(mft: &ComPtr) -> Option<ComPtr> {
    type Fn = unsafe extern "system" fn(*mut ComObj, *mut *mut ComObj) -> HRESULT;
    // SAFETY: IMFTransform slot 8 is GetAttributes with this signature, and the
    // caller guarantees the object implements IMFTransform.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(8)) };
    let mut out: *mut ComObj = null_mut();
    // SAFETY: `mft` is live and `&mut out` is valid; a returned store is an AddRef'd
    // reference that the new ComPtr owns.
    if unsafe { f(mft.as_ptr(), &mut out) } >= 0 {
        ComPtr::from_raw(out)
    } else {
        None
    }
}

/// # Safety
///
/// `mft` must be a live IMFTransform interface pointer.
unsafe fn mft_get_output_available_type(mft: &ComPtr, idx: u32) -> Result<ComPtr, HRESULT> {
    type Fn = unsafe extern "system" fn(*mut ComObj, u32, u32, *mut *mut ComObj) -> HRESULT;
    // SAFETY: IMFTransform slot 14 is GetOutputAvailableType with this signature, and the
    // caller guarantees the object implements IMFTransform.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(14)) };
    let mut out: *mut ComObj = null_mut();
    // SAFETY: `mft` is live and `&mut out` is valid; a returned type is owned by the ComPtr.
    let hr = unsafe { f(mft.as_ptr(), 0, idx, &mut out) };
    if hr >= 0 {
        ComPtr::from_raw(out).ok_or(MF_E_NO_MORE_TYPES)
    } else {
        Err(hr)
    }
}

/// # Safety
///
/// `mft` must be a live IMFTransform and `ty` a live IMFMediaType.
unsafe fn mft_set_input_type(mft: &ComPtr, ty: &ComPtr) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, u32, *mut ComObj, u32) -> HRESULT;
    // SAFETY: IMFTransform slot 15 is SetInputType with this signature, and the
    // caller guarantees the object implements IMFTransform.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(15)) };
    // SAFETY: both pointers are live; the MFT takes its own reference if it keeps `ty`.
    unsafe { f(mft.as_ptr(), 0, ty.as_ptr(), 0) }
}

/// # Safety
///
/// `mft` must be a live IMFTransform and `ty` a live IMFMediaType.
unsafe fn mft_set_output_type(mft: &ComPtr, ty: &ComPtr) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, u32, *mut ComObj, u32) -> HRESULT;
    // SAFETY: IMFTransform slot 16 is SetOutputType with this signature, and the
    // caller guarantees the object implements IMFTransform.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(16)) };
    // SAFETY: both pointers are live; the MFT takes its own reference if it keeps `ty`.
    unsafe { f(mft.as_ptr(), 0, ty.as_ptr(), 0) }
}

/// # Safety
///
/// `mft` must be a live IMFTransform interface pointer.
unsafe fn mft_get_output_current_type(mft: &ComPtr) -> Option<ComPtr> {
    type Fn = unsafe extern "system" fn(*mut ComObj, u32, *mut *mut ComObj) -> HRESULT;
    // SAFETY: IMFTransform slot 18 is GetOutputCurrentType with this signature, and the
    // caller guarantees the object implements IMFTransform.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(18)) };
    let mut out: *mut ComObj = null_mut();
    // SAFETY: `mft` is live and `&mut out` is valid; a returned type is owned by the ComPtr.
    if unsafe { f(mft.as_ptr(), 0, &mut out) } >= 0 {
        ComPtr::from_raw(out)
    } else {
        None
    }
}

/// # Safety
///
/// `mft` must be a live IMFTransform interface pointer.
/// `msg` must be a message whose `ulParam` may be 0.
unsafe fn mft_process_message(mft: &ComPtr, msg: u32) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, u32, usize) -> HRESULT;
    // SAFETY: IMFTransform slot 23 is ProcessMessage with this signature, and the
    // caller guarantees the object implements IMFTransform.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(23)) };
    // SAFETY: `mft` is live and the caller only sends messages that take no parameter.
    unsafe { f(mft.as_ptr(), msg, 0) }
}

/// # Safety
///
/// `mft` must be a live IMFTransform and `sample` a live IMFSample.
unsafe fn mft_process_input(mft: &ComPtr, sample: &ComPtr) -> HRESULT {
    type Fn = unsafe extern "system" fn(*mut ComObj, u32, *mut ComObj, u32) -> HRESULT;
    // SAFETY: IMFTransform slot 24 is ProcessInput with this signature, and the
    // caller guarantees the object implements IMFTransform.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(24)) };
    // SAFETY: both pointers are live; the MFT takes its own reference if it keeps `sample`.
    unsafe { f(mft.as_ptr(), 0, sample.as_ptr(), 0) }
}

/// # Safety
///
/// `mft` must be a live IMFTransform interface pointer.
/// `buf.p_sample` must be null or a live IMFSample, and `buf.p_events` must be null.
unsafe fn mft_process_output(
    mft: &ComPtr,
    buf: &mut MftOutputDataBuffer,
    status: &mut u32,
) -> HRESULT {
    type Fn = unsafe extern "system" fn(
        *mut ComObj,
        u32,
        u32,
        *mut MftOutputDataBuffer,
        *mut u32,
    ) -> HRESULT;
    // SAFETY: IMFTransform slot 25 is ProcessOutput with this signature (caller guarantees an
    // IMFTransform); MftOutputDataBuffer is repr(C) like MFT_OUTPUT_DATA_BUFFER.
    let f: Fn = unsafe { std::mem::transmute(mft.vtable_fn(25)) };
    // SAFETY: `mft` is live, the count of 1 matches the single `buf`, and `buf` and `status`
    // are valid for the call.
    unsafe { f(mft.as_ptr(), 0, 1, buf, status) }
}

type MFStartupFn = unsafe extern "system" fn(u32, u32) -> HRESULT;
type MFShutdownFn = unsafe extern "system" fn() -> HRESULT;
type MFCreateMediaTypeFn = unsafe extern "system" fn(*mut *mut ComObj) -> HRESULT;
type MFCreateSampleFn = unsafe extern "system" fn(*mut *mut ComObj) -> HRESULT;
type MFCreateMemoryBufferFn = unsafe extern "system" fn(u32, *mut *mut ComObj) -> HRESULT;
type MFTEnumExFn = unsafe extern "system" fn(
    GUID,
    u32,
    *const MftRegisterTypeInfo,
    *const MftRegisterTypeInfo,
    *mut *mut *mut ComObj,
    *mut u32,
) -> HRESULT;

struct MfPlat {
    module: HMODULE,
    shutdown: MFShutdownFn,
    create_media_type: MFCreateMediaTypeFn,
    create_sample: MFCreateSampleFn,
    create_memory_buffer: MFCreateMemoryBufferFn,
    mft_enum_ex: MFTEnumExFn,
}

impl MfPlat {
    fn load() -> Result<Self, String> {
        struct ModuleGuard(HMODULE);
        impl Drop for ModuleGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` is the LoadLibraryA handle this guard still owns (it is
                    // nulled once ownership moves into MfPlat), so it is freed exactly once.
                    unsafe { FreeLibrary(self.0) };
                }
            }
        }
        // SAFETY: the argument is a NUL-terminated C string literal.
        let module = unsafe { LoadLibraryA(c"mfplat.dll".as_ptr().cast()) };
        if module.is_null() {
            return Err("mfplat.dll unavailable".into());
        }
        let mut guard = ModuleGuard(module);
        /// # Safety
        ///
        /// `module` must be a loaded module, and `T` must be a function pointer type whose
        /// signature and ABI match the export named `name`.
        unsafe fn sym<T>(module: HMODULE, name: &std::ffi::CStr) -> Option<T> {
            // SAFETY: `module` is loaded (caller contract) and `name` is NUL-terminated.
            let addr = unsafe { GetProcAddress(module, name.as_ptr().cast()) }?;
            // SAFETY: `addr` is a non-null function pointer and the caller guarantees `T` is a fn
            // pointer type with the export's real signature, so the bit copy yields a callable `T`.
            Some(unsafe { std::mem::transmute_copy(&addr) })
        }
        // SAFETY: `guard.0` is the loaded mfplat.dll, and each target type below mirrors that
        // export's documented signature; this one is MFStartup(ULONG, DWORD).
        let startup: MFStartupFn =
            unsafe { sym(guard.0, c"MFStartup") }.ok_or_else(|| "MFStartup missing".to_owned())?;
        // SAFETY: same module; MFShutdownFn matches `HRESULT MFShutdown(void)`.
        let shutdown: MFShutdownFn = unsafe { sym(guard.0, c"MFShutdown") }
            .ok_or_else(|| "MFShutdown missing".to_owned())?;
        // SAFETY: same module; matches `MFCreateMediaType(IMFMediaType**)`.
        let create_media_type: MFCreateMediaTypeFn = unsafe { sym(guard.0, c"MFCreateMediaType") }
            .ok_or_else(|| "MFCreateMediaType missing".to_owned())?;
        // SAFETY: same module; matches `MFCreateSample(IMFSample**)`.
        let create_sample: MFCreateSampleFn = unsafe { sym(guard.0, c"MFCreateSample") }
            .ok_or_else(|| "MFCreateSample missing".to_owned())?;
        // SAFETY: same module; matches `MFCreateMemoryBuffer(DWORD, IMFMediaBuffer**)`.
        let create_memory_buffer: MFCreateMemoryBufferFn =
            unsafe { sym(guard.0, c"MFCreateMemoryBuffer") }
                .ok_or_else(|| "MFCreateMemoryBuffer missing".to_owned())?;
        // SAFETY: same module; matches the six-argument MFTEnumEx signature.
        let mft_enum_ex: MFTEnumExFn =
            unsafe { sym(guard.0, c"MFTEnumEx") }.ok_or_else(|| "MFTEnumEx missing".to_owned())?;

        // SAFETY: `startup` is MFStartup from mfplat.dll, still loaded via `guard`; it takes
        // only value arguments.
        let hr = unsafe { startup(MF_VERSION, MFSTARTUP_LITE) };
        if hr < 0 {
            return Err(format!("MFStartup failed: 0x{:08x}", hr as u32));
        }
        let module = std::mem::replace(&mut guard.0, null_mut());
        Ok(Self {
            module,
            shutdown,
            create_media_type,
            create_sample,
            create_memory_buffer,
            mft_enum_ex,
        })
    }

    fn create_media_type(&self) -> Result<ComPtr, String> {
        let mut out: *mut ComObj = null_mut();
        // SAFETY: MFCreateMediaType comes from mfplat.dll, which stays loaded while `self` lives;
        // `&mut out` is a valid out-pointer.
        let hr = unsafe { (self.create_media_type)(&mut out) };
        if hr >= 0 {
            ComPtr::from_raw(out).ok_or_else(|| "MFCreateMediaType returned null".into())
        } else {
            Err(format!("MFCreateMediaType failed: 0x{:08x}", hr as u32))
        }
    }

    fn create_sample(&self) -> Result<ComPtr, String> {
        let mut out: *mut ComObj = null_mut();
        // SAFETY: MFCreateSample comes from mfplat.dll, which stays loaded while `self` lives;
        // `&mut out` is a valid out-pointer.
        let hr = unsafe { (self.create_sample)(&mut out) };
        if hr >= 0 {
            ComPtr::from_raw(out).ok_or_else(|| "MFCreateSample returned null".into())
        } else {
            Err(format!("MFCreateSample failed: 0x{:08x}", hr as u32))
        }
    }

    fn create_memory_buffer(&self, size: u32) -> Result<ComPtr, String> {
        let mut out: *mut ComObj = null_mut();
        // SAFETY: MFCreateMemoryBuffer comes from mfplat.dll, which stays loaded while `self`
        // lives; `&mut out` is a valid out-pointer.
        let hr = unsafe { (self.create_memory_buffer)(size, &mut out) };
        if hr >= 0 {
            ComPtr::from_raw(out).ok_or_else(|| "MFCreateMemoryBuffer returned null".into())
        } else {
            Err(format!("MFCreateMemoryBuffer failed: 0x{:08x}", hr as u32))
        }
    }
}

impl Drop for MfPlat {
    fn drop(&mut self) {
        // SAFETY: `load` only builds MfPlat after MFStartup succeeded, so this is its matching
        // MFShutdown; `self.module` is the owned mfplat.dll handle, freed once after that call.
        // Decoder drops its transform before `mf`, so no MF object outlives the library.
        unsafe {
            let _ = (self.shutdown)();
            FreeLibrary(self.module);
        }
    }
}

struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: the flag is set only when CoInitializeEx succeeded on this thread, and the
            // guard lives in Decoder, which is !Send, so this balances it on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

pub(super) struct Decoder {
    // Field drop order is LIFO relative to initialization: transform -> mf -> _com.
    transform: Option<ComPtr>,
    mf: MfPlat,
    _com: ComGuard,
    width: u32,
    height: u32,
    stride: usize,
    full_range: bool,
    provides_samples: bool,
    output_buf_size: u32,
}

impl Decoder {
    pub(super) fn new(codec: Codec) -> Result<Self, String> {
        // SAFETY: the reserved argument must be null; the result is balanced by ComGuard.
        let com_hr = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) };
        let com = ComGuard(com_hr == S_OK || com_hr == S_FALSE);
        let mf = MfPlat::load()?;
        let mut dec = Self {
            transform: None,
            mf,
            _com: com,
            width: 0,
            height: 0,
            stride: 0,
            full_range: false,
            provides_samples: false,
            output_buf_size: 0,
        };
        let mut last_err = None;
        if codec == Codec::H264 {
            let mut raw: *mut c_void = null_mut();
            // SAFETY: COM is initialized on this thread (otherwise the call just fails); the GUID
            // references and the `raw` out-pointer are valid for the call.
            let hr = unsafe {
                CoCreateInstance(
                    &CLSID_CMS_H264_DECODER_MFT,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IMF_TRANSFORM,
                    &mut raw,
                )
            };
            if hr >= 0
                && let Some(transform) = ComPtr::from_raw(raw as *mut ComObj)
            {
                match dec.try_init_transform(transform, codec) {
                    Ok(()) => return Ok(dec),
                    Err(err) => last_err = Some(err),
                }
            }
        }
        for act in Self::enum_activates(&dec.mf, codec) {
            // SAFETY: `act` came from MFTEnumEx, so it is a live IMFActivate (an IMFAttributes).
            if unsafe { attr_get_u32(&act, &MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
                continue;
            }
            // SAFETY: `act` is a live IMFActivate returned by MFTEnumEx.
            let Some(transform) = (unsafe { activate_object(&act, &IID_IMF_TRANSFORM) }) else {
                continue;
            };
            match dec.try_init_transform(transform, codec) {
                Ok(()) => return Ok(dec),
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| format!("No Media Foundation decoder MFT for {codec:?}")))
    }

    fn transform(&self) -> &ComPtr {
        self.transform.as_ref().expect("transform live until drop")
    }

    fn try_init_transform(&mut self, transform: ComPtr, codec: Codec) -> Result<(), String> {
        // SAFETY: `transform` is a live IMFTransform, and GetAttributes returns an IMFAttributes
        // store, which is what the attribute helpers require.
        unsafe {
            if let Some(attrs) = mft_get_attributes(&transform) {
                if attr_get_u32(&attrs, &MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                    return Err("Async MFT unsupported".into());
                }
                let _ = attr_set_u32(&attrs, &CODECAPI_AV_LOW_LATENCY_MODE, 1);
            }
        }
        self.width = 0;
        self.height = 0;
        self.stride = 0;
        self.full_range = false;
        self.provides_samples = false;
        self.output_buf_size = 0;
        self.transform = Some(transform);
        if let Err(err) = self.configure(codec) {
            self.transform = None;
            return Err(err);
        }
        Ok(())
    }

    fn enum_activates(mf: &MfPlat, codec: Codec) -> Vec<ComPtr> {
        let subtype = match codec {
            Codec::H264 => MF_VIDEO_FORMAT_H264,
            Codec::Hevc => MF_VIDEO_FORMAT_HEVC,
        };
        let input_info = MftRegisterTypeInfo {
            guid_major_type: MF_MEDIA_TYPE_VIDEO,
            guid_subtype: subtype,
        };
        let output_info = MftRegisterTypeInfo {
            guid_major_type: MF_MEDIA_TYPE_VIDEO,
            guid_subtype: MF_VIDEO_FORMAT_NV12,
        };
        let mut activates: *mut *mut ComObj = null_mut();
        let mut count = 0u32;
        // SAFETY: MFTEnumEx comes from mfplat.dll, loaded while `mf` lives; the type-info structs
        // are repr(C) locals and both out-pointers are valid for the call.
        let hr = unsafe {
            (mf.mft_enum_ex)(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                &input_info,
                &output_info,
                &mut activates,
                &mut count,
            )
        };
        if hr < 0 || activates.is_null() || count == 0 {
            if !activates.is_null() {
                // SAFETY: MFTEnumEx allocated this array with CoTaskMemAlloc; freed once here.
                unsafe { CoTaskMemFree(activates.cast()) };
            }
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            // SAFETY: MFTEnumEx returned a non-null array of `count` entries and `i < count`.
            let raw = unsafe { *activates.add(i) };
            if let Some(act) = ComPtr::from_raw(raw) {
                out.push(act);
            }
        }
        // SAFETY: the array came from MFTEnumEx's CoTaskMemAlloc and is freed once; each
        // element's reference was moved into a ComPtr, so only the array itself is released.
        unsafe { CoTaskMemFree(activates.cast()) };
        out
    }

    fn configure(&mut self, codec: Codec) -> Result<(), String> {
        let subtype = match codec {
            Codec::H264 => MF_VIDEO_FORMAT_H264,
            Codec::Hevc => MF_VIDEO_FORMAT_HEVC,
        };
        let in_type = self.mf.create_media_type()?;
        // SAFETY: `in_type` is a live IMFMediaType from MFCreateMediaType, and
        // `self.transform()` is the live IMFTransform installed by `try_init_transform`.
        unsafe {
            let hr1 = attr_set_guid(&in_type, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            let hr2 = attr_set_guid(&in_type, &MF_MT_SUBTYPE, &subtype);
            if hr1 < 0 || hr2 < 0 {
                return Err("Failed to configure MF input media type".into());
            }
            let hr = mft_set_input_type(self.transform(), &in_type);
            if hr < 0 {
                return Err(format!("MFT SetInputType failed: 0x{:08x}", hr as u32));
            }
        }
        self.negotiate_output()?;
        // SAFETY: `self.transform()` is the live IMFTransform; these messages take no parameter.
        unsafe {
            let _ = mft_process_message(self.transform(), MFT_MESSAGE_NOTIFY_BEGIN_STREAMING);
            let _ = mft_process_message(self.transform(), MFT_MESSAGE_NOTIFY_START_OF_STREAM);
        }
        Ok(())
    }

    fn negotiate_output(&mut self) -> Result<(), String> {
        let mut idx = 0u32;
        let mut negotiated = false;
        loop {
            // SAFETY: `self.transform()` is the live IMFTransform.
            match unsafe { mft_get_output_available_type(self.transform(), idx) } {
                Ok(out_type) => {
                    // SAFETY: `out_type` is a live IMFMediaType returned by GetOutputAvailableType.
                    let is_nv12 = unsafe { attr_get_guid(&out_type, &MF_MT_SUBTYPE) }
                        .is_some_and(|g| guid_eq(&g, &MF_VIDEO_FORMAT_NV12));
                    // SAFETY: the transform and `out_type` are both live interface pointers.
                    if is_nv12 && unsafe { mft_set_output_type(self.transform(), &out_type) } >= 0 {
                        negotiated = true;
                        break;
                    }
                    idx += 1;
                }
                Err(hr) if hr == MF_E_NO_MORE_TYPES => break,
                Err(_) => break,
            }
        }
        if !negotiated {
            let out_type = self.mf.create_media_type()?;
            // SAFETY: `out_type` is a fresh live IMFMediaType and `self.transform()` is the live
            // IMFTransform.
            unsafe {
                let _ = attr_set_guid(&out_type, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
                let _ = attr_set_guid(&out_type, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12);
                let hr = mft_set_output_type(self.transform(), &out_type);
                if hr < 0 {
                    return Err(format!(
                        "MFT NV12 SetOutputType failed: 0x{:08x}",
                        hr as u32
                    ));
                }
            }
        }
        self.refresh_output_format();
        Ok(())
    }

    fn refresh_output_format(&mut self) {
        self.stride = 0;
        // SAFETY: `self.transform()` is the live IMFTransform.
        if let Some(current) = unsafe { mft_get_output_current_type(self.transform()) } {
            // SAFETY: `current` is a live IMFMediaType, which derives from IMFAttributes.
            if let Some(packed) = unsafe { attr_get_u64(&current, &MF_MT_FRAME_SIZE) } {
                self.width = (packed >> 32) as u32;
                self.height = (packed & 0xffff_ffff) as u32;
            }
            // SAFETY: `current` is a live IMFMediaType, which derives from IMFAttributes.
            if let Some(raw_stride) = unsafe { attr_get_u32(&current, &MF_MT_DEFAULT_STRIDE) } {
                self.stride = (raw_stride as i32).unsigned_abs() as usize;
            }
            // SAFETY: `current` is a live IMFMediaType, which derives from IMFAttributes.
            if let Some(range) = unsafe { attr_get_u32(&current, &MF_MT_VIDEO_NOMINAL_RANGE) } {
                self.full_range = range == MF_NOMINAL_RANGE_0_255;
            }
        }
        // SAFETY: `self.transform()` is the live IMFTransform.
        if let Ok(info) = unsafe { mft_get_output_stream_info(self.transform()) } {
            let flags = info.dw_flags;
            self.provides_samples = (flags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES) != 0
                || (flags & MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES) != 0;
            self.output_buf_size = info.cb_size;
        }
    }

    pub(super) fn decode(
        &mut self,
        picture: &[u8],
        key: bool,
        micros: u64,
        _size: [u32; 2],
    ) -> Result<Option<Box<dyn Decoded>>, String> {
        if picture.is_empty() {
            return Ok(None);
        }
        let len = u32::try_from(picture.len()).map_err(|_| "picture too large".to_owned())?;
        let in_buf = self.mf.create_memory_buffer(len)?;
        {
            // SAFETY: `in_buf` is a live IMFMediaBuffer from MFCreateMemoryBuffer.
            let lock = unsafe { BufferLock::lock(&in_buf) }
                .ok_or_else(|| "MF input buffer lock failed".to_owned())?;
            if (lock.max_len as usize) < picture.len() {
                return Err("MF input buffer smaller than picture".into());
            }
            // SAFETY: `lock.ptr` is a non-null locked buffer of `max_len` bytes, checked above to
            // fit `picture.len()`; it is MF-owned memory, so it cannot overlap `picture`.
            unsafe {
                std::ptr::copy_nonoverlapping(picture.as_ptr(), lock.ptr, picture.len());
            }
        }
        // SAFETY: `in_buf` is live and already unlocked; `len` is the byte count just written.
        unsafe {
            let _ = buffer_set_current_length(&in_buf, len);
        }
        let in_sample = self.mf.create_sample()?;
        // SAFETY: `in_sample` is a live IMFSample and `in_buf` a live IMFMediaBuffer.
        unsafe {
            let _ = sample_add_buffer(&in_sample, &in_buf);
            let _ = sample_set_time(&in_sample, (micros as i64).saturating_mul(10));
            if key {
                let _ = attr_set_u32(&in_sample, &MF_SAMPLE_EXTENSION_CLEAN_POINT, 1);
            }
        }
        let mut latest: Option<Box<dyn Decoded>> = None;
        // SAFETY: the transform and `in_sample` are live interface pointers.
        let mut hr = unsafe { mft_process_input(self.transform(), &in_sample) };
        if hr == MF_E_NOTACCEPTING {
            if let Some(frame) = self.drain_output()? {
                latest = Some(frame);
            }
            // SAFETY: the transform and `in_sample` are still live.
            hr = unsafe { mft_process_input(self.transform(), &in_sample) };
        }
        if hr < 0 && hr != MF_E_TRANSFORM_NEED_MORE_INPUT {
            return Err(format!("MFT ProcessInput failed: 0x{:08x}", hr as u32));
        }

        if let Some(frame) = self.drain_output()? {
            latest = Some(frame);
        }
        Ok(latest)
    }

    fn drain_output(&mut self) -> Result<Option<Box<dyn Decoded>>, String> {
        let mut latest: Option<Box<dyn Decoded>> = None;
        for _ in 0..8 {
            let alloc_sample = if self.provides_samples {
                None
            } else {
                let sample = self.mf.create_sample()?;
                let needed = self.output_buf_size.max(
                    self.width
                        .max(1920)
                        .saturating_mul(self.height.max(1080))
                        .saturating_mul(3)
                        / 2,
                );
                let buf = self.mf.create_memory_buffer(needed)?;
                // SAFETY: `sample` is a live IMFSample and `buf` the IMFMediaBuffer just created.
                unsafe {
                    let _ = sample_add_buffer(&sample, &buf);
                }
                Some(sample)
            };
            let mut out_data = MftOutputDataBuffer {
                dw_stream_id: 0,
                p_sample: alloc_sample.as_ref().map_or(null_mut(), ComPtr::as_ptr),
                dw_status: 0,
                p_events: null_mut(),
            };
            let mut status = 0u32;
            // SAFETY: the transform is live; `out_data.p_sample` is null or the live
            // `alloc_sample`, `p_events` is null, and `status` is a valid out-pointer.
            let hr = unsafe { mft_process_output(self.transform(), &mut out_data, &mut status) };
            // Release any events returned by the MFT.
            let _events = ComPtr::from_raw(out_data.p_events);
            // If MFT allocated the output sample, own it so it is released on drop.
            let mft_sample = if alloc_sample.is_none() {
                ComPtr::from_raw(out_data.p_sample)
            } else {
                None
            };
            if hr == MF_E_TRANSFORM_STREAM_CHANGE {
                self.negotiate_output()?;
                continue;
            }
            if hr == MF_E_TRANSFORM_NEED_MORE_INPUT {
                break;
            }
            if hr < 0 {
                return Err(format!("MFT ProcessOutput failed: 0x{:08x}", hr as u32));
            }
            let sample = alloc_sample.as_ref().or(mft_sample.as_ref());
            if let Some(sample) = sample
                && let Some(frame) = self.extract_nv12(sample)
            {
                latest = Some(Box::new(frame));
            }
        }
        Ok(latest)
    }

    fn extract_nv12(&self, sample: &ComPtr) -> Option<Nv12Frame> {
        let (w, h) = (self.width as usize, self.height as usize);
        if w == 0 || h == 0 {
            return None;
        }
        // SAFETY: `sample` is a live IMFSample, from ProcessOutput or allocated by us.
        let buf = unsafe { sample_convert_to_contiguous_buffer(sample) }?;
        let chroma_h = h.div_ceil(2);
        let packed_chroma_row = w.div_ceil(2).checked_mul(2)?;

        // Prefer IMF2DBuffer::ContiguousCopyTo for guaranteed packed NV12 stride.
        // SAFETY: `buf` is a live COM object, so QueryInterface is valid, and a successful
        // query for IID_IMF_2D_BUFFER yields a live IMF2DBuffer for the copy.
        if let Some(buf2d) = unsafe { buf.query_interface(&IID_IMF_2D_BUFFER) }
            && let Some(data) = unsafe { buffer2d_contiguous_copy(&buf2d) }
        {
            let chroma_offset = w.checked_mul(h)?;
            let needed = chroma_offset.checked_add(packed_chroma_row.checked_mul(chroma_h)?)?;
            if data.len() >= needed {
                return Some(Nv12Frame {
                    data,
                    luma_row: w,
                    chroma_offset,
                    chroma_row: packed_chroma_row,
                    size: [self.width, self.height],
                    full_range: self.full_range,
                });
            }
        }

        // SAFETY: `buf` is the live IMFMediaBuffer from ConvertToContiguousBuffer.
        let lock = unsafe { BufferLock::lock(&buf) }?;
        let len = lock.cur_len.min(lock.max_len) as usize;
        let stride = self.stride.max(w);
        let chroma_offset = stride.checked_mul(h)?;
        let chroma_bytes = stride.checked_mul(chroma_h)?;
        let needed = chroma_offset.checked_add(chroma_bytes)?;
        if len >= needed && stride >= packed_chroma_row {
            // SAFETY: `lock` keeps the buffer locked, so `lock.ptr` is valid for `len <= max_len`
            // bytes until the guard drops, after `to_vec` has copied them.
            let slice = unsafe { std::slice::from_raw_parts(lock.ptr, len) };
            Some(Nv12Frame {
                data: slice.to_vec(),
                luma_row: stride,
                chroma_offset,
                chroma_row: stride,
                size: [self.width, self.height],
                full_range: self.full_range,
            })
        } else {
            None
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if let Some(transform) = self.transform.take() {
            // SAFETY: `transform` is the live IMFTransform taken from `self`; these messages take
            // no parameter.
            unsafe {
                let _ = mft_process_message(&transform, MFT_MESSAGE_NOTIFY_END_OF_STREAM);
                let _ = mft_process_message(&transform, MFT_MESSAGE_COMMAND_FLUSH);
            }
            drop(transform);
        }
    }
}
