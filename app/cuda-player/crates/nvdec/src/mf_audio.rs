use std::ffi::{c_void, CString};
use std::ptr;

use libloading::Library;

use crate::audio::DecodedAudio;
use crate::demux::{AudioCodec, AudioTrackInfo, DemuxPacket};
use crate::error::{NvdecError, Result};

const MF_VERSION: u32 = 0x0002_0070;
const MFSTARTUP_NOSOCKET: u32 = 1;
const MFT_ENUM_FLAG_ALL: u32 = 0x73;
const COINIT_MULTITHREADED: u32 = 0;
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

const MF_E_TRANSFORM_NEED_MORE_INPUT: i32 = 0xC00D_6D72u32 as i32;
const MF_E_TRANSFORM_STREAM_CHANGE: i32 = 0xC00D_6D61u32 as i32;
const MF_E_NOTACCEPTING: i32 = 0xC00D_36B5u32 as i32;

const MFT_MESSAGE_COMMAND_FLUSH: i32 = 0;
const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: i32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: i32 = 0x1000_0003;
const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x0000_0100;
const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES: u32 = 0x0000_0200;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

impl Guid {
    const fn from_u128(v: u128) -> Self {
        Self {
            data1: (v >> 96) as u32,
            data2: (v >> 80) as u16,
            data3: (v >> 64) as u16,
            data4: (v as u64).to_be_bytes(),
        }
    }
}

#[repr(C)]
struct MftRegisterTypeInfo {
    guid_major_type: Guid,
    guid_subtype: Guid,
}

#[repr(C)]
#[derive(Default)]
struct MftInputStreamInfo {
    hns_max_latency: i64,
    dw_flags: u32,
    cb_size: u32,
    cb_max_lookahead: u32,
    cb_alignment: u32,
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

const IID_IMF_TRANSFORM: Guid = Guid::from_u128(0xbf94c121_5b05_4e6f_8000_ba598961414d);
const MFT_CATEGORY_AUDIO_DECODER: Guid = Guid::from_u128(0x9ea73fb4_ef7a_4559_8d5d_719d8f0426c7);
const MF_MEDIA_TYPE_AUDIO: Guid = Guid::from_u128(0x73647561_0000_0010_8000_00aa00389b71);
const MF_AUDIO_FORMAT_AC3: Guid = Guid::from_u128(0xe06d802c_db46_11cf_b4d1_00805f6cbbea);
const MF_AUDIO_FORMAT_EAC3: Guid = Guid::from_u128(0xa7fb87af_2d02_42fb_a4d4_05cd93843bdd);
const MF_AUDIO_FORMAT_FLOAT: Guid = Guid::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

const MF_MT_MAJOR_TYPE: Guid = Guid::from_u128(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
const MF_MT_SUBTYPE: Guid = Guid::from_u128(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
const MF_MT_AUDIO_NUM_CHANNELS: Guid = Guid::from_u128(0x37e48bf5_645e_4c5b_89de_ada9e29b696a);
const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid =
    Guid::from_u128(0x5faeeae7_0290_4c31_9e8a_c534f68d9dba);
const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = Guid::from_u128(0xf2deb57f_40fa_4764_aa33_ed4f2d1ff669);
const MF_MT_AUDIO_BLOCK_ALIGNMENT: Guid = Guid::from_u128(0x322de230_9eeb_43bd_ab7a_ff412251541d);
const MF_MT_AUDIO_AVG_BYTES_PER_SECOND: Guid =
    Guid::from_u128(0x1aab75c8_bef2_4028_a500_06ef82a70cf7);

#[inline]
unsafe fn vtable_slot<F: Copy>(obj: *mut c_void, slot: usize) -> F {
    let vtbl = *(obj as *const *const *const c_void);
    let func_ptr = *vtbl.add(slot);
    std::mem::transmute_copy(&func_ptr)
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = vtable_slot(obj, 2);
        let _ = release(obj);
    }
}

struct ComPtr(*mut c_void);

impl ComPtr {
    #[inline]
    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        unsafe {
            com_release(self.0);
        }
        self.0 = ptr::null_mut();
    }
}

type FnCoInitEx = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type FnCoTaskMemFree = unsafe extern "system" fn(*mut c_void);
type FnMfStartup = unsafe extern "system" fn(u32, u32) -> i32;
type FnMfShutdown = unsafe extern "system" fn() -> i32;
type FnMfTEnumEx = unsafe extern "system" fn(
    Guid,
    u32,
    *const MftRegisterTypeInfo,
    *const MftRegisterTypeInfo,
    *mut *mut *mut c_void,
    *mut u32,
) -> i32;
type FnMfCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> i32;
type FnMfCreateSample = unsafe extern "system" fn(*mut *mut c_void) -> i32;
type FnMfCreateMemoryBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> i32;

struct MfFns {
    _ole32: Library,
    _mfplat: Library,
    co_task_mem_free: FnCoTaskMemFree,
    mf_shutdown: FnMfShutdown,
    mf_enum_ex: FnMfTEnumEx,
    mf_create_media_type: FnMfCreateMediaType,
    mf_create_sample: FnMfCreateSample,
    mf_create_memory_buffer: FnMfCreateMemoryBuffer,
}

unsafe fn load_sym<T: Copy>(lib: &Library, name: &str) -> Result<T> {
    let cname = CString::new(name).map_err(|e| NvdecError::Audio(e.to_string()))?;
    let sym = lib
        .get::<T>(cname.as_bytes_with_nul())
        .map_err(|e| NvdecError::Audio(format!("missing symbol {name}: {e}")))?;
    Ok(*sym)
}

unsafe fn attr_set_guid(obj: *mut c_void, key: &Guid, val: &Guid) -> i32 {
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid) -> i32 =
        vtable_slot(obj, 24);
    f(obj, key, val)
}

unsafe fn attr_set_u32(obj: *mut c_void, key: &Guid, val: u32) -> i32 {
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, u32) -> i32 = vtable_slot(obj, 21);
    f(obj, key, val)
}

unsafe fn attr_get_guid(obj: *mut c_void, key: &Guid) -> Option<Guid> {
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut Guid) -> i32 =
        vtable_slot(obj, 10);
    let mut out = Guid::from_u128(0);
    if f(obj, key, &mut out) >= 0 {
        Some(out)
    } else {
        None
    }
}

unsafe fn attr_get_u32(obj: *mut c_void, key: &Guid) -> Option<u32> {
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut u32) -> i32 =
        vtable_slot(obj, 7);
    let mut out = 0u32;
    if f(obj, key, &mut out) >= 0 {
        Some(out)
    } else {
        None
    }
}

pub struct MfDolbyDecoder {
    fns: MfFns,
    mft: ComPtr,
    sample_rate: u32,
    channels: u16,
    provides_samples: bool,
    min_output_buf_bytes: u32,
}

unsafe impl Send for MfDolbyDecoder {}
unsafe impl Sync for MfDolbyDecoder {}

impl MfDolbyDecoder {
    pub fn new(track: &AudioTrackInfo) -> Result<Self> {
        let subtype = match track.codec {
            AudioCodec::Ac3 => MF_AUDIO_FORMAT_AC3,
            AudioCodec::Eac3 => MF_AUDIO_FORMAT_EAC3,
            other => {
                return Err(NvdecError::Audio(format!(
                    "MfDolbyDecoder only supports AC3/EAC3, got {other:?}"
                )));
            }
        };

        let ole32 = unsafe { Library::new("ole32.dll") }
            .map_err(|e| NvdecError::Audio(format!("failed to load ole32.dll: {e}")))?;
        let mfplat = unsafe { Library::new("mfplat.dll") }
            .map_err(|e| NvdecError::Audio(format!("failed to load mfplat.dll: {e}")))?;

        let fns = unsafe {
            let co_init: FnCoInitEx = load_sym(&ole32, "CoInitializeEx")?;
            let hr_co = co_init(ptr::null_mut(), COINIT_MULTITHREADED);
            if hr_co < 0 && hr_co != RPC_E_CHANGED_MODE {
                return Err(NvdecError::Audio(format!(
                    "CoInitializeEx failed: {hr_co:#010x}"
                )));
            }
            let mf_startup: FnMfStartup = load_sym(&mfplat, "MFStartup")?;
            let hr_mf = mf_startup(MF_VERSION, MFSTARTUP_NOSOCKET);
            if hr_mf < 0 {
                return Err(NvdecError::Audio(format!("MFStartup failed: {hr_mf:#010x}")));
            }
            MfFns {
                co_task_mem_free: load_sym(&ole32, "CoTaskMemFree")?,
                mf_shutdown: load_sym(&mfplat, "MFShutdown")?,
                mf_enum_ex: load_sym(&mfplat, "MFTEnumEx")?,
                mf_create_media_type: load_sym(&mfplat, "MFCreateMediaType")?,
                mf_create_sample: load_sym(&mfplat, "MFCreateSample")?,
                mf_create_memory_buffer: load_sym(&mfplat, "MFCreateMemoryBuffer")?,
                _ole32: ole32,
                _mfplat: mfplat,
            }
        };

        let in_info = MftRegisterTypeInfo {
            guid_major_type: MF_MEDIA_TYPE_AUDIO,
            guid_subtype: subtype,
        };
        let mut activates: *mut *mut c_void = ptr::null_mut();
        let mut count: u32 = 0;
        let hr_enum = unsafe {
            (fns.mf_enum_ex)(
                MFT_CATEGORY_AUDIO_DECODER,
                MFT_ENUM_FLAG_ALL,
                &in_info,
                ptr::null(),
                &mut activates,
                &mut count,
            )
        };
        if hr_enum < 0 || count == 0 || activates.is_null() {
            return Err(NvdecError::Unsupported(format!(
                "no Windows Media Foundation decoder found for {:?} (hr={hr_enum:#010x})",
                track.codec
            )));
        }

        let mut activated_mft: Option<ComPtr> = None;
        unsafe {
            for idx in 0..count as usize {
                let act = *activates.add(idx);
                if act.is_null() {
                    continue;
                }
                if activated_mft.is_none() {
                    let act_obj: unsafe extern "system" fn(
                        *mut c_void,
                        *const Guid,
                        *mut *mut c_void,
                    ) -> i32 = vtable_slot(act, 33);
                    let mut mft_raw: *mut c_void = ptr::null_mut();
                    if act_obj(act, &IID_IMF_TRANSFORM, &mut mft_raw) >= 0 && !mft_raw.is_null() {
                        activated_mft = Some(ComPtr(mft_raw));
                    }
                }
                com_release(act);
            }
            (fns.co_task_mem_free)(activates.cast::<c_void>());
        }

        let mft = activated_mft.ok_or_else(|| {
            NvdecError::Unsupported(format!(
                "failed to activate Media Foundation {:?} decoder",
                track.codec
            ))
        })?;

        let sample_rate = track.sample_rate.max(8_000);
        let channels = track.channels.max(1);

        unsafe {
            let mut in_type_raw: *mut c_void = ptr::null_mut();
            let hr = (fns.mf_create_media_type)(&mut in_type_raw);
            if hr < 0 || in_type_raw.is_null() {
                return Err(NvdecError::Audio(format!(
                    "MFCreateMediaType(in) failed: {hr:#010x}"
                )));
            }
            let in_type = ComPtr(in_type_raw);
            attr_set_guid(in_type.raw(), &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
            attr_set_guid(in_type.raw(), &MF_MT_SUBTYPE, &subtype);
            attr_set_u32(in_type.raw(), &MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels));
            attr_set_u32(in_type.raw(), &MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate);

            let set_in: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32 =
                vtable_slot(mft.raw(), 15);
            let hr_in = set_in(mft.raw(), 0, in_type.raw(), 0);
            if hr_in < 0 {
                return Err(NvdecError::Audio(format!(
                    "IMFTransform::SetInputType({:?}) failed: {hr_in:#010x}",
                    track.codec
                )));
            }
        }

        let (resolved_sr, resolved_ch) =
            Self::configure_float_output_type(&fns, mft.raw(), sample_rate, channels)?;

        let out_info = unsafe {
            let get_out_info: unsafe extern "system" fn(
                *mut c_void,
                u32,
                *mut MftOutputStreamInfo,
            ) -> i32 = vtable_slot(mft.raw(), 7);
            let mut info = MftOutputStreamInfo::default();
            let _ = get_out_info(mft.raw(), 0, &mut info);
            let mut in_s = MftInputStreamInfo::default();
            let get_in_info: unsafe extern "system" fn(
                *mut c_void,
                u32,
                *mut MftInputStreamInfo,
            ) -> i32 = vtable_slot(mft.raw(), 6);
            let _ = get_in_info(mft.raw(), 0, &mut in_s);
            let proc_msg: unsafe extern "system" fn(*mut c_void, i32, usize) -> i32 =
                vtable_slot(mft.raw(), 23);
            let _ = proc_msg(mft.raw(), MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = proc_msg(mft.raw(), MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            info
        };

        let provides_samples = (out_info.dw_flags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES))
            != 0;
        let min_output_buf_bytes = out_info.cb_size.max(65_536);

        Ok(Self {
            fns,
            mft,
            sample_rate: resolved_sr,
            channels: resolved_ch,
            provides_samples,
            min_output_buf_bytes,
        })
    }

    fn configure_float_output_type(
        fns: &MfFns,
        mft: *mut c_void,
        hint_sr: u32,
        hint_ch: u16,
    ) -> Result<(u32, u16)> {
        unsafe {
            let get_avail: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> i32 = vtable_slot(mft, 14);
            let set_out: unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32 =
                vtable_slot(mft, 16);

            let mut idx = 0u32;
            loop {
                let mut avail_raw: *mut c_void = ptr::null_mut();
                let hr = get_avail(mft, 0, idx, &mut avail_raw);
                if hr < 0 || avail_raw.is_null() {
                    break;
                }
                let avail = ComPtr(avail_raw);
                if attr_get_guid(avail.raw(), &MF_MT_SUBTYPE) == Some(MF_AUDIO_FORMAT_FLOAT) {
                    if set_out(mft, 0, avail.raw(), 0) >= 0 {
                        let sr = attr_get_u32(avail.raw(), &MF_MT_AUDIO_SAMPLES_PER_SECOND)
                            .unwrap_or(hint_sr);
                        let ch = attr_get_u32(avail.raw(), &MF_MT_AUDIO_NUM_CHANNELS)
                            .unwrap_or(u32::from(hint_ch)) as u16;
                        return Ok((sr, ch));
                    }
                }
                idx += 1;
            }

            // Explicit IEEE Float PCM fallback type.
            let mut out_raw: *mut c_void = ptr::null_mut();
            let hr = (fns.mf_create_media_type)(&mut out_raw);
            if hr < 0 || out_raw.is_null() {
                return Err(NvdecError::Audio(format!(
                    "MFCreateMediaType(out) failed: {hr:#010x}"
                )));
            }
            let out_type = ComPtr(out_raw);
            let block_align = u32::from(hint_ch) * 4;
            attr_set_guid(out_type.raw(), &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
            attr_set_guid(out_type.raw(), &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_FLOAT);
            attr_set_u32(out_type.raw(), &MF_MT_AUDIO_NUM_CHANNELS, u32::from(hint_ch));
            attr_set_u32(out_type.raw(), &MF_MT_AUDIO_SAMPLES_PER_SECOND, hint_sr);
            attr_set_u32(out_type.raw(), &MF_MT_AUDIO_BITS_PER_SAMPLE, 32);
            attr_set_u32(out_type.raw(), &MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align);
            attr_set_u32(
                out_type.raw(),
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                hint_sr * block_align,
            );
            let hr_set = set_out(mft, 0, out_type.raw(), 0);
            if hr_set < 0 {
                return Err(NvdecError::Unsupported(format!(
                    "Windows Media Foundation decoder lacks PCM Float output on this host (hr={hr_set:#010x})"
                )));
            }
            Ok((hint_sr, hint_ch))
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn reset(&mut self) {
        unsafe {
            let proc_msg: unsafe extern "system" fn(*mut c_void, i32, usize) -> i32 =
                vtable_slot(self.mft.raw(), 23);
            let _ = proc_msg(self.mft.raw(), MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = proc_msg(self.mft.raw(), MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
    }

    fn create_sample_with_bytes(&self, bytes: &[u8], pts_us: i64) -> Result<ComPtr> {
        unsafe {
            let mut sample_raw: *mut c_void = ptr::null_mut();
            let hr_s = (self.fns.mf_create_sample)(&mut sample_raw);
            if hr_s < 0 || sample_raw.is_null() {
                return Err(NvdecError::Audio(format!(
                    "MFCreateSample failed: {hr_s:#010x}"
                )));
            }
            let sample = ComPtr(sample_raw);

            let mut buf_raw: *mut c_void = ptr::null_mut();
            let hr_b = (self.fns.mf_create_memory_buffer)(bytes.len() as u32, &mut buf_raw);
            if hr_b < 0 || buf_raw.is_null() {
                return Err(NvdecError::Audio(format!(
                    "MFCreateMemoryBuffer failed: {hr_b:#010x}"
                )));
            }
            let buf = ComPtr(buf_raw);

            let lock_fn: unsafe extern "system" fn(
                *mut c_void,
                *mut *mut u8,
                *mut u32,
                *mut u32,
            ) -> i32 = vtable_slot(buf.raw(), 3);
            let unlock_fn: unsafe extern "system" fn(*mut c_void) -> i32 = vtable_slot(buf.raw(), 4);
            let set_len_fn: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                vtable_slot(buf.raw(), 6);

            let mut dst_ptr: *mut u8 = ptr::null_mut();
            let mut max_len = 0u32;
            let hr_l = lock_fn(buf.raw(), &mut dst_ptr, &mut max_len, ptr::null_mut());
            if hr_l < 0 || dst_ptr.is_null() {
                return Err(NvdecError::Audio(format!(
                    "IMFMediaBuffer::Lock failed: {hr_l:#010x}"
                )));
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst_ptr, bytes.len());
            let _ = unlock_fn(buf.raw());
            let _ = set_len_fn(buf.raw(), bytes.len() as u32);

            let add_buf: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                vtable_slot(sample.raw(), 42);
            let set_time: unsafe extern "system" fn(*mut c_void, i64) -> i32 =
                vtable_slot(sample.raw(), 36);
            let _ = add_buf(sample.raw(), buf.raw());
            let _ = set_time(sample.raw(), pts_us.max(0) * 10);
            Ok(sample)
        }
    }

    fn drain_output(
        &mut self,
        samples_out: &mut Vec<f32>,
        first_pts_us: &mut Option<i64>,
    ) -> Result<()> {
        unsafe {
            let proc_output: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut MftOutputDataBuffer,
                *mut u32,
            ) -> i32 = vtable_slot(self.mft.raw(), 25);

            loop {
                let mut owned_sample: Option<ComPtr> = None;
                let sample_ptr = if self.provides_samples {
                    ptr::null_mut()
                } else {
                    let mut s_raw: *mut c_void = ptr::null_mut();
                    let hr_s = (self.fns.mf_create_sample)(&mut s_raw);
                    if hr_s < 0 || s_raw.is_null() {
                        break;
                    }
                    let s = ComPtr(s_raw);
                    let mut b_raw: *mut c_void = ptr::null_mut();
                    let hr_b =
                        (self.fns.mf_create_memory_buffer)(self.min_output_buf_bytes, &mut b_raw);
                    if hr_b < 0 || b_raw.is_null() {
                        break;
                    }
                    let b = ComPtr(b_raw);
                    let add_buf: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                        vtable_slot(s.raw(), 42);
                    let _ = add_buf(s.raw(), b.raw());
                    let ptr = s.raw();
                    owned_sample = Some(s);
                    ptr
                };

                let mut odb = MftOutputDataBuffer {
                    dw_stream_id: 0,
                    p_sample: sample_ptr,
                    dw_status: 0,
                    p_events: ptr::null_mut(),
                };
                let mut status = 0u32;
                let hr = proc_output(self.mft.raw(), 0, 1, &mut odb, &mut status);
                if !odb.p_events.is_null() {
                    com_release(odb.p_events);
                }

                if hr == MF_E_TRANSFORM_NEED_MORE_INPUT {
                    break;
                }
                if hr == MF_E_TRANSFORM_STREAM_CHANGE {
                    if !odb.p_sample.is_null() && owned_sample.is_none() {
                        com_release(odb.p_sample);
                    }
                    if let Ok((sr, ch)) = Self::configure_float_output_type(
                        &self.fns,
                        self.mft.raw(),
                        self.sample_rate,
                        self.channels,
                    ) {
                        self.sample_rate = sr;
                        self.channels = ch;
                    }
                    continue;
                }
                if hr < 0 {
                    if !odb.p_sample.is_null() && owned_sample.is_none() {
                        com_release(odb.p_sample);
                    }
                    return Err(NvdecError::Audio(format!(
                        "IMFTransform::ProcessOutput failed: {hr:#010x}"
                    )));
                }

                let out_sample = if owned_sample.is_some() {
                    owned_sample.take()
                } else if !odb.p_sample.is_null() {
                    Some(ComPtr(odb.p_sample))
                } else {
                    None
                };

                if let Some(sample) = out_sample {
                    let conv_fn: unsafe extern "system" fn(
                        *mut c_void,
                        *mut *mut c_void,
                    ) -> i32 = vtable_slot(sample.raw(), 41);
                    let mut buf_raw: *mut c_void = ptr::null_mut();
                    if conv_fn(sample.raw(), &mut buf_raw) >= 0 && !buf_raw.is_null() {
                        let buf = ComPtr(buf_raw);
                        let lock_fn: unsafe extern "system" fn(
                            *mut c_void,
                            *mut *mut u8,
                            *mut u32,
                            *mut u32,
                        ) -> i32 = vtable_slot(buf.raw(), 3);
                        let unlock_fn: unsafe extern "system" fn(*mut c_void) -> i32 =
                            vtable_slot(buf.raw(), 4);
                        let mut ptr_u8: *mut u8 = ptr::null_mut();
                        let mut cur_len = 0u32;
                        if lock_fn(buf.raw(), &mut ptr_u8, ptr::null_mut(), &mut cur_len) >= 0
                            && !ptr_u8.is_null()
                            && cur_len >= 4
                        {
                            if first_pts_us.is_none() {
                                let get_time: unsafe extern "system" fn(
                                    *mut c_void,
                                    *mut i64,
                                ) -> i32 = vtable_slot(sample.raw(), 35);
                                let mut hns_time: i64 = 0;
                                if get_time(sample.raw(), &mut hns_time) >= 0 {
                                    *first_pts_us = Some(hns_time / 10);
                                }
                            }
                            let raw_slice = std::slice::from_raw_parts(ptr_u8, cur_len as usize);
                            for chunk in raw_slice.chunks_exact(4) {
                                samples_out.push(f32::from_le_bytes([
                                    chunk[0], chunk[1], chunk[2], chunk[3],
                                ]));
                            }
                            let _ = unlock_fn(buf.raw());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn decode_packet(&mut self, packet: &DemuxPacket) -> Result<Option<DecodedAudio>> {
        if packet.data.is_empty() {
            return Ok(None);
        }
        let sample = self.create_sample_with_bytes(&packet.data, packet.pts_us)?;
        let mut samples_f32 = Vec::new();
        let mut first_pts_us: Option<i64> = None;

        unsafe {
            let proc_input: unsafe extern "system" fn(
                *mut c_void,
                u32,
                *mut c_void,
                u32,
            ) -> i32 = vtable_slot(self.mft.raw(), 24);
            let mut hr = proc_input(self.mft.raw(), 0, sample.raw(), 0);
            if hr == MF_E_NOTACCEPTING {
                self.drain_output(&mut samples_f32, &mut first_pts_us)?;
                hr = proc_input(self.mft.raw(), 0, sample.raw(), 0);
            }
            if hr < 0 {
                tracing::debug!(hr = format_args!("{hr:#010x}"), "skipping corrupt Dolby audio packet");
                return Ok(None);
            }
        }
        self.drain_output(&mut samples_f32, &mut first_pts_us)?;

        let ch = usize::from(self.channels.max(1));
        let frames = samples_f32.len() / ch;
        if frames == 0 {
            return Ok(None);
        }
        samples_f32.truncate(frames * ch);
        Ok(Some(DecodedAudio {
            samples_f32,
            sample_rate: self.sample_rate,
            channels: self.channels,
            pts_us: first_pts_us.unwrap_or(packet.pts_us),
            frames,
        }))
    }
}

impl Drop for MfDolbyDecoder {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fns.mf_shutdown)();
        }
    }
}
