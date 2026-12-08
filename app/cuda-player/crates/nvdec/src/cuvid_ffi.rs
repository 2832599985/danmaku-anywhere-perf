#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]

use std::ffi::{c_char, c_int, c_void, CStr};
use std::mem::{offset_of, size_of};
use std::sync::Arc;

use libloading::Library;

use crate::error::{NvdecError, Result};

pub type CUresult = i32;
pub type CUdevice = i32;
pub type CUdeviceptr = u64;
pub type CUcontext = *mut c_void;
pub type CUstream = *mut c_void;
pub type CUarray = *mut c_void;
pub type CUvideodecoder = *mut c_void;
pub type CUvideoparser = *mut c_void;
pub type CUvideoctxlock = *mut c_void;
pub type CUvideotimestamp = i64;
/// Windows x64 MSVC LLP64 `unsigned long` is strictly 32 bits (`u32`).
pub type tcu_ulong = u32;

pub const CUDA_SUCCESS: CUresult = 0;

pub const CU_CTX_SCHED_AUTO: u32 = 0;
pub const CU_STREAM_DEFAULT: u32 = 0;
pub const CU_STREAM_NON_BLOCKING: u32 = 1;

pub const CU_MEMORYTYPE_HOST: u32 = 1;
pub const CU_MEMORYTYPE_DEVICE: u32 = 2;
pub const CU_MEMORYTYPE_ARRAY: u32 = 3;

pub const cudaVideoCodec_H264: u32 = 4;
pub const cudaVideoCodec_HEVC: u32 = 8;
pub const cudaVideoCodec_VP8: u32 = 9;
pub const cudaVideoCodec_VP9: u32 = 10;
pub const cudaVideoCodec_AV1: u32 = 11;

pub const cudaVideoSurfaceFormat_NV12: u32 = 0;
pub const cudaVideoSurfaceFormat_P016: u32 = 1;
pub const cudaVideoSurfaceFormat_YUV444: u32 = 2;
pub const cudaVideoSurfaceFormat_YUV444_16Bit: u32 = 3;

pub const cudaVideoDeinterlaceMode_Weave: u32 = 0;
pub const cudaVideoDeinterlaceMode_Bob: u32 = 1;
pub const cudaVideoDeinterlaceMode_Adaptive: u32 = 2;

pub const cudaVideoChromaFormat_Monochrome: u32 = 0;
pub const cudaVideoChromaFormat_420: u32 = 1;
pub const cudaVideoChromaFormat_422: u32 = 2;
pub const cudaVideoChromaFormat_444: u32 = 3;

pub const cudaVideoCreate_Default: u32 = 0x00;
pub const cudaVideoCreate_PreferCUDA: u32 = 0x01;
pub const cudaVideoCreate_PreferDXVA: u32 = 0x02;
pub const cudaVideoCreate_PreferCUVID: u32 = 0x04;

pub const CUVID_PKT_ENDOFSTREAM: u32 = 0x01;
pub const CUVID_PKT_TIMESTAMP: u32 = 0x02;
pub const CUVID_PKT_DISCONTINUITY: u32 = 0x04;
pub const CUVID_PKT_ENDOFPICTURE: u32 = 0x08;
pub const CUVID_PKT_NOTIFY_EOS: u32 = 0x10;

pub const cuvidDecodeStatus_Success: u32 = 2;
pub const cuvidDecodeStatus_Error: u32 = 8;
pub const cuvidDecodeStatus_Error_Concealed: u32 = 9;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameRate {
    pub numerator: u32,
    pub denominator: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DisplayRect32 {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DisplayRect16 {
    pub left: i16,
    pub top: i16,
    pub right: i16,
    pub bottom: i16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AspectRatio {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct VideoSignalDescription {
    /// Bit 0..=2: video_format, Bit 3: video_full_range_flag, Bit 4..=7: reserved.
    pub flags: u8,
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
}

impl VideoSignalDescription {
    #[inline]
    pub fn full_range(&self) -> bool {
        (self.flags & 0x08) != 0
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CUVIDEOFORMAT {
    pub codec: u32,
    pub frame_rate: FrameRate,
    pub progressive_sequence: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub min_num_decode_surfaces: u8,
    pub coded_width: u32,
    pub coded_height: u32,
    pub display_area: DisplayRect32,
    pub chroma_format: u32,
    pub bitrate: u32,
    pub display_aspect_ratio: AspectRatio,
    pub video_signal_description: VideoSignalDescription,
    pub seqhdr_data_length: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDEOFORMATEX {
    pub format: CUVIDEOFORMAT,
    pub raw_seqhdr_data: [u8; 1024],
}

impl Default for CUVIDEOFORMATEX {
    fn default() -> Self {
        // SAFETY: all-zero bit pattern is valid for plain C data.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CUVIDDECODECAPS {
    pub eCodecType: u32,
    pub eChromaFormat: u32,
    pub nBitDepthMinus8: u32,
    pub reserved1: [u32; 3],
    pub bIsSupported: u8,
    pub nNumNVDECs: u8,
    pub nOutputFormatMask: u16,
    pub nMaxWidth: u32,
    pub nMaxHeight: u32,
    pub nMaxMBCount: u32,
    pub nMinWidth: u16,
    pub nMinHeight: u16,
    pub bIsHistogramSupported: u8,
    pub nCounterBitDepth: u8,
    pub nMaxHistogramBins: u16,
    pub bIsDecodeStatsSupported: u8,
    pub reserved4: [u8; 3],
    pub reserved3: [u32; 9],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CUVIDDECODECREATEINFO {
    pub ulWidth: tcu_ulong,
    pub ulHeight: tcu_ulong,
    pub ulNumDecodeSurfaces: tcu_ulong,
    pub CodecType: u32,
    pub ChromaFormat: u32,
    pub ulCreationFlags: tcu_ulong,
    pub bitDepthMinus8: tcu_ulong,
    pub ulIntraDecodeOnly: tcu_ulong,
    pub ulMaxWidth: tcu_ulong,
    pub ulMaxHeight: tcu_ulong,
    pub Reserved1: tcu_ulong,
    pub display_area: DisplayRect16,
    pub OutputFormat: u32,
    pub DeinterlaceMode: u32,
    pub ulTargetWidth: tcu_ulong,
    pub ulTargetHeight: tcu_ulong,
    pub ulNumOutputSurfaces: tcu_ulong,
    pub vidLock: CUvideoctxlock,
    pub target_rect: DisplayRect16,
    pub enableHistogram: tcu_ulong,
    pub enableDecodeFeatures: tcu_ulong,
    pub Reserved2: [tcu_ulong; 3],
}

impl Default for CUVIDDECODECREATEINFO {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CUVIDRECONFIGUREDECODERINFO {
    pub ulWidth: u32,
    pub ulHeight: u32,
    pub ulTargetWidth: u32,
    pub ulTargetHeight: u32,
    pub ulNumDecodeSurfaces: u32,
    pub reserved1: [u32; 12],
    pub display_area: DisplayRect16,
    pub target_rect: DisplayRect16,
    pub reserved2: [u32; 11],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDPICPARAMS {
    pub PicWidthInMbs: c_int,
    pub FrameHeightInMbs: c_int,
    pub CurrPicIdx: c_int,
    pub field_pic_flag: c_int,
    pub bottom_field_flag: c_int,
    pub second_field: c_int,
    pub nBitstreamDataLen: u32,
    pub pBitstreamData: *const u8,
    pub nNumSlices: u32,
    pub pSliceDataOffsets: *const u32,
    pub ref_pic_flag: c_int,
    pub intra_pic_flag: c_int,
    pub timestamp: CUvideotimestamp,
    pub Reserved: [u32; 28],
    pub CodecSpecific: [u64; 512],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CUVIDPARSERDISPINFO {
    pub picture_index: c_int,
    pub progressive_frame: c_int,
    pub top_field_first: c_int,
    pub repeat_first_field: c_int,
    pub timestamp: CUvideotimestamp,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CUVIDPROCPARAMS {
    pub progressive_frame: c_int,
    pub second_field: c_int,
    pub top_field_first: c_int,
    pub unpaired_field: c_int,
    pub reserved_flags: u32,
    pub reserved_zero: u32,
    pub raw_input_dptr: u64,
    pub raw_input_pitch: u32,
    pub raw_input_format: u32,
    pub raw_output_dptr: u64,
    pub raw_output_pitch: u32,
    pub Reserved1: u32,
    pub output_stream: CUstream,
    pub Reserved: [u32; 46],
    pub histogram_dptr: *mut u64,
    pub pCuvidProcExt: *mut c_void,
}

impl Default for CUVIDPROCPARAMS {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CUVIDSOURCEDATAPACKET {
    pub flags: tcu_ulong,
    pub payload_size: tcu_ulong,
    pub payload: *const u8,
    pub timestamp: CUvideotimestamp,
}

impl Default for CUVIDSOURCEDATAPACKET {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CUVIDGETDECODESTATUS {
    pub decodeStatus: u32,
    pub reserved: [u32; 31],
    pub pReserved: [*mut c_void; 8],
}

impl Default for CUVIDGETDECODESTATUS {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

pub type PFNVIDSEQUENCECALLBACK = Option<unsafe extern "system" fn(*mut c_void, *mut CUVIDEOFORMAT) -> c_int>;
pub type PFNVIDDECODECALLBACK = Option<unsafe extern "system" fn(*mut c_void, *mut CUVIDPICPARAMS) -> c_int>;
pub type PFNVIDDISPLAYCALLBACK = Option<unsafe extern "system" fn(*mut c_void, *mut CUVIDPARSERDISPINFO) -> c_int>;
pub type PFNVIDOPPOINTCALLBACK = Option<unsafe extern "system" fn(*mut c_void, *mut c_void) -> c_int>;
pub type PFNVIDSEIMSGCALLBACK = Option<unsafe extern "system" fn(*mut c_void, *mut c_void) -> c_int>;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CUVIDPARSERPARAMS {
    pub CodecType: u32,
    pub ulMaxNumDecodeSurfaces: u32,
    pub ulClockRate: u32,
    pub ulErrorThreshold: u32,
    pub ulMaxDisplayDelay: u32,
    /// Bit 0: bAnnexb, Bit 1: bMemoryOptimize, Bits 2..31: uReserved
    pub flags: u32,
    pub uReserved1: [u32; 4],
    pub pUserData: *mut c_void,
    pub pfnSequenceCallback: PFNVIDSEQUENCECALLBACK,
    pub pfnDecodePicture: PFNVIDDECODECALLBACK,
    pub pfnDisplayPicture: PFNVIDDISPLAYCALLBACK,
    pub pfnGetOperatingPoint: PFNVIDOPPOINTCALLBACK,
    pub pfnGetSEIMsg: PFNVIDSEIMSGCALLBACK,
    pub pvReserved2: [*mut c_void; 5],
    pub pExtVideoInfo: *mut CUVIDEOFORMATEX,
}

impl Default for CUVIDPARSERPARAMS {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CUDA_MEMCPY2D {
    pub srcXInBytes: usize,
    pub srcY: usize,
    pub srcMemoryType: u32,
    pub srcHost: *const c_void,
    pub srcDevice: CUdeviceptr,
    pub srcArray: CUarray,
    pub srcPitch: usize,

    pub dstXInBytes: usize,
    pub dstY: usize,
    pub dstMemoryType: u32,
    pub dstHost: *mut c_void,
    pub dstDevice: CUdeviceptr,
    pub dstArray: CUarray,
    pub dstPitch: usize,

    pub WidthInBytes: usize,
    pub Height: usize,
}

impl Default for CUDA_MEMCPY2D {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

// Compile-time Windows x64 MSVC LLP64 ABI assertions (verified against MSVC cl.exe).
const _: () = {
    assert!(size_of::<CUVIDPARSERPARAMS>() == 136);
    assert!(offset_of!(CUVIDPARSERPARAMS, uReserved1) == 24);
    assert!(offset_of!(CUVIDPARSERPARAMS, pUserData) == 40);
    assert!(offset_of!(CUVIDPARSERPARAMS, pfnSequenceCallback) == 48);
    assert!(offset_of!(CUVIDPARSERPARAMS, pfnDecodePicture) == 56);
    assert!(offset_of!(CUVIDPARSERPARAMS, pfnDisplayPicture) == 64);
    assert!(offset_of!(CUVIDPARSERPARAMS, pvReserved2) == 88);
    assert!(offset_of!(CUVIDPARSERPARAMS, pExtVideoInfo) == 128);

    assert!(size_of::<CUVIDEOFORMAT>() == 64);
    assert!(offset_of!(CUVIDEOFORMAT, coded_width) == 16);
    assert!(offset_of!(CUVIDEOFORMAT, display_area) == 24);
    assert!(offset_of!(CUVIDEOFORMAT, chroma_format) == 40);
    assert!(offset_of!(CUVIDEOFORMAT, video_signal_description) == 56);
    assert!(offset_of!(CUVIDEOFORMAT, seqhdr_data_length) == 60);

    assert!(size_of::<CUVIDEOFORMATEX>() == 1088);
    assert!(size_of::<CUVIDDECODECAPS>() == 88);
    assert!(offset_of!(CUVIDDECODECAPS, bIsSupported) == 24);
    assert!(offset_of!(CUVIDDECODECAPS, nMaxWidth) == 28);
    assert!(offset_of!(CUVIDDECODECAPS, reserved3) == 52);

    assert!(size_of::<CUVIDDECODECREATEINFO>() == 112);
    assert!(offset_of!(CUVIDDECODECREATEINFO, display_area) == 44);
    assert!(offset_of!(CUVIDDECODECREATEINFO, OutputFormat) == 52);
    assert!(offset_of!(CUVIDDECODECREATEINFO, ulNumOutputSurfaces) == 68);
    assert!(offset_of!(CUVIDDECODECREATEINFO, vidLock) == 72);
    assert!(offset_of!(CUVIDDECODECREATEINFO, target_rect) == 80);
    assert!(offset_of!(CUVIDDECODECREATEINFO, enableHistogram) == 88);
    assert!(offset_of!(CUVIDDECODECREATEINFO, Reserved2) == 96);

    assert!(size_of::<CUVIDPICPARAMS>() == 4280);
    assert!(offset_of!(CUVIDPICPARAMS, nBitstreamDataLen) == 24);
    assert!(offset_of!(CUVIDPICPARAMS, pBitstreamData) == 32);
    assert!(offset_of!(CUVIDPICPARAMS, pSliceDataOffsets) == 48);
    assert!(offset_of!(CUVIDPICPARAMS, timestamp) == 64);
    assert!(offset_of!(CUVIDPICPARAMS, CodecSpecific) == 184);

    assert!(size_of::<CUVIDPARSERDISPINFO>() == 24);
    assert!(offset_of!(CUVIDPARSERDISPINFO, timestamp) == 16);

    assert!(size_of::<CUVIDPROCPARAMS>() == 264);
    assert!(offset_of!(CUVIDPROCPARAMS, raw_input_dptr) == 24);
    assert!(offset_of!(CUVIDPROCPARAMS, raw_output_dptr) == 40);
    assert!(offset_of!(CUVIDPROCPARAMS, output_stream) == 56);
    assert!(offset_of!(CUVIDPROCPARAMS, histogram_dptr) == 248);
    assert!(offset_of!(CUVIDPROCPARAMS, pCuvidProcExt) == 256);

    assert!(size_of::<CUVIDSOURCEDATAPACKET>() == 24);
    assert!(offset_of!(CUVIDSOURCEDATAPACKET, payload) == 8);
    assert!(offset_of!(CUVIDSOURCEDATAPACKET, timestamp) == 16);

    assert!(size_of::<CUVIDRECONFIGUREDECODERINFO>() == 128);
    assert!(offset_of!(CUVIDRECONFIGUREDECODERINFO, display_area) == 68);
    assert!(offset_of!(CUVIDRECONFIGUREDECODERINFO, target_rect) == 76);

    assert!(size_of::<CUVIDGETDECODESTATUS>() == 192);

    assert!(size_of::<CUDA_MEMCPY2D>() == 128);
    assert!(offset_of!(CUDA_MEMCPY2D, srcDevice) == 32);
    assert!(offset_of!(CUDA_MEMCPY2D, dstDevice) == 88);
    assert!(offset_of!(CUDA_MEMCPY2D, WidthInBytes) == 112);
    assert!(offset_of!(CUDA_MEMCPY2D, Height) == 120);
};

// ============================================================================
// Dynamic Function Tables (nvcuda.dll + nvcuvid.dll)
// ============================================================================

pub struct CudaApi {
    _lib: Library,
    pub cuInit: unsafe extern "system" fn(u32) -> CUresult,
    pub cuDeviceGet: unsafe extern "system" fn(*mut CUdevice, c_int) -> CUresult,
    pub cuDevicePrimaryCtxRetain: unsafe extern "system" fn(*mut CUcontext, CUdevice) -> CUresult,
    pub cuDevicePrimaryCtxRelease: unsafe extern "system" fn(CUdevice) -> CUresult,
    pub cuCtxSetCurrent: unsafe extern "system" fn(CUcontext) -> CUresult,
    pub cuCtxGetCurrent: unsafe extern "system" fn(*mut CUcontext) -> CUresult,
    pub cuCtxPushCurrent_v2: unsafe extern "system" fn(CUcontext) -> CUresult,
    pub cuCtxPopCurrent_v2: unsafe extern "system" fn(*mut CUcontext) -> CUresult,
    pub cuStreamCreate: unsafe extern "system" fn(*mut CUstream, u32) -> CUresult,
    pub cuStreamDestroy_v2: unsafe extern "system" fn(CUstream) -> CUresult,
    pub cuStreamSynchronize: unsafe extern "system" fn(CUstream) -> CUresult,
    pub cuMemAlloc_v2: unsafe extern "system" fn(*mut CUdeviceptr, usize) -> CUresult,
    pub cuMemAllocPitch_v2:
        unsafe extern "system" fn(*mut CUdeviceptr, *mut usize, usize, usize, u32) -> CUresult,
    pub cuMemFree_v2: unsafe extern "system" fn(CUdeviceptr) -> CUresult,
    pub cuMemcpy2DAsync_v2: unsafe extern "system" fn(*const CUDA_MEMCPY2D, CUstream) -> CUresult,
    pub cuMemcpyDtoDAsync_v2:
        unsafe extern "system" fn(CUdeviceptr, CUdeviceptr, usize, CUstream) -> CUresult,
    pub cuMemcpyDtoH_v2: unsafe extern "system" fn(*mut c_void, CUdeviceptr, usize) -> CUresult,
    pub cuGetErrorName: unsafe extern "system" fn(CUresult, *mut *const c_char) -> CUresult,
}

unsafe impl Send for CudaApi {}
unsafe impl Sync for CudaApi {}

impl CudaApi {
    pub fn load() -> Result<Arc<Self>> {
        let path = r"C:\Windows\System32\nvcuda.dll";
        unsafe {
            let lib = Library::new(path).map_err(|source| NvdecError::LibraryLoad {
                library: path.to_string(),
                source,
            })?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get($name).map_err(|source| NvdecError::LibraryLoad {
                        library: format!("{}!{}", path, String::from_utf8_lossy($name)),
                        source,
                    })?
                };
            }
            let api = Self {
                cuInit: sym!(b"cuInit\0"),
                cuDeviceGet: sym!(b"cuDeviceGet\0"),
                cuDevicePrimaryCtxRetain: sym!(b"cuDevicePrimaryCtxRetain\0"),
                cuDevicePrimaryCtxRelease: sym!(b"cuDevicePrimaryCtxRelease\0"),
                cuCtxSetCurrent: sym!(b"cuCtxSetCurrent\0"),
                cuCtxGetCurrent: sym!(b"cuCtxGetCurrent\0"),
                cuCtxPushCurrent_v2: sym!(b"cuCtxPushCurrent_v2\0"),
                cuCtxPopCurrent_v2: sym!(b"cuCtxPopCurrent_v2\0"),
                cuStreamCreate: sym!(b"cuStreamCreate\0"),
                cuStreamDestroy_v2: sym!(b"cuStreamDestroy_v2\0"),
                cuStreamSynchronize: sym!(b"cuStreamSynchronize\0"),
                cuMemAlloc_v2: sym!(b"cuMemAlloc_v2\0"),
                cuMemAllocPitch_v2: sym!(b"cuMemAllocPitch_v2\0"),
                cuMemFree_v2: sym!(b"cuMemFree_v2\0"),
                cuMemcpy2DAsync_v2: sym!(b"cuMemcpy2DAsync_v2\0"),
                cuMemcpyDtoDAsync_v2: sym!(b"cuMemcpyDtoDAsync_v2\0"),
                cuMemcpyDtoH_v2: sym!(b"cuMemcpyDtoH_v2\0"),
                cuGetErrorName: sym!(b"cuGetErrorName\0"),
                _lib: lib,
            };
            Ok(Arc::new(api))
        }
    }

    pub fn check(&self, op: &'static str, code: CUresult) -> Result<()> {
        if code == CUDA_SUCCESS {
            return Ok(());
        }
        Err(NvdecError::Cuda {
            op,
            code,
            name: self.error_name(code),
        })
    }

    pub fn check_cuvid(&self, op: &'static str, code: CUresult) -> Result<()> {
        if code == CUDA_SUCCESS {
            return Ok(());
        }
        Err(NvdecError::Cuvid {
            op,
            code,
            name: self.error_name(code),
        })
    }

    pub fn error_name(&self, code: CUresult) -> String {
        let mut ptr: *const c_char = std::ptr::null();
        let res = unsafe { (self.cuGetErrorName)(code, &mut ptr) };
        if res == CUDA_SUCCESS && !ptr.is_null() {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        } else {
            format!("UNKNOWN({code})")
        }
    }
}

pub struct CuvidApi {
    _lib: Library,
    pub cuvidGetDecoderCaps: unsafe extern "system" fn(*mut CUVIDDECODECAPS) -> CUresult,
    pub cuvidCreateVideoParser:
        unsafe extern "system" fn(*mut CUvideoparser, *mut CUVIDPARSERPARAMS) -> CUresult,
    pub cuvidParseVideoData:
        unsafe extern "system" fn(CUvideoparser, *mut CUVIDSOURCEDATAPACKET) -> CUresult,
    pub cuvidDestroyVideoParser: unsafe extern "system" fn(CUvideoparser) -> CUresult,
    pub cuvidCreateDecoder:
        unsafe extern "system" fn(*mut CUvideodecoder, *mut CUVIDDECODECREATEINFO) -> CUresult,
    pub cuvidDestroyDecoder: unsafe extern "system" fn(CUvideodecoder) -> CUresult,
    pub cuvidDecodePicture:
        unsafe extern "system" fn(CUvideodecoder, *mut CUVIDPICPARAMS) -> CUresult,
    pub cuvidReconfigureDecoder:
        unsafe extern "system" fn(CUvideodecoder, *mut CUVIDRECONFIGUREDECODERINFO) -> CUresult,
    pub cuvidMapVideoFrame64: unsafe extern "system" fn(
        CUvideodecoder,
        c_int,
        *mut u64,
        *mut u32,
        *mut CUVIDPROCPARAMS,
    ) -> CUresult,
    pub cuvidUnmapVideoFrame64: unsafe extern "system" fn(CUvideodecoder, u64) -> CUresult,
    pub cuvidGetDecodeStatus:
        unsafe extern "system" fn(CUvideodecoder, c_int, *mut CUVIDGETDECODESTATUS) -> CUresult,
    pub cuvidCtxLockCreate: unsafe extern "system" fn(*mut CUvideoctxlock, CUcontext) -> CUresult,
    pub cuvidCtxLockDestroy: unsafe extern "system" fn(CUvideoctxlock) -> CUresult,
    pub cuvidCtxLock: unsafe extern "system" fn(CUvideoctxlock, u32) -> CUresult,
    pub cuvidCtxUnlock: unsafe extern "system" fn(CUvideoctxlock, u32) -> CUresult,
}

unsafe impl Send for CuvidApi {}
unsafe impl Sync for CuvidApi {}

impl CuvidApi {
    pub fn load() -> Result<Arc<Self>> {
        let path = r"C:\Windows\System32\nvcuvid.dll";
        unsafe {
            let lib = Library::new(path).map_err(|source| NvdecError::LibraryLoad {
                library: path.to_string(),
                source,
            })?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get($name).map_err(|source| NvdecError::LibraryLoad {
                        library: format!("{}!{}", path, String::from_utf8_lossy($name)),
                        source,
                    })?
                };
            }
            let api = Self {
                cuvidGetDecoderCaps: sym!(b"cuvidGetDecoderCaps\0"),
                cuvidCreateVideoParser: sym!(b"cuvidCreateVideoParser\0"),
                cuvidParseVideoData: sym!(b"cuvidParseVideoData\0"),
                cuvidDestroyVideoParser: sym!(b"cuvidDestroyVideoParser\0"),
                cuvidCreateDecoder: sym!(b"cuvidCreateDecoder\0"),
                cuvidDestroyDecoder: sym!(b"cuvidDestroyDecoder\0"),
                cuvidDecodePicture: sym!(b"cuvidDecodePicture\0"),
                cuvidReconfigureDecoder: sym!(b"cuvidReconfigureDecoder\0"),
                cuvidMapVideoFrame64: sym!(b"cuvidMapVideoFrame64\0"),
                cuvidUnmapVideoFrame64: sym!(b"cuvidUnmapVideoFrame64\0"),
                cuvidGetDecodeStatus: sym!(b"cuvidGetDecodeStatus\0"),
                cuvidCtxLockCreate: sym!(b"cuvidCtxLockCreate\0"),
                cuvidCtxLockDestroy: sym!(b"cuvidCtxLockDestroy\0"),
                cuvidCtxLock: sym!(b"cuvidCtxLock\0"),
                cuvidCtxUnlock: sym!(b"cuvidCtxUnlock\0"),
                _lib: lib,
            };
            Ok(Arc::new(api))
        }
    }
}
