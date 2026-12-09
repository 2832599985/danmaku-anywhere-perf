use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::ops::Deref;
use std::sync::Arc;

use cuda_types::{ColorMatrix, CuContextHandle, CuStreamHandle, DecodedGpuFrame, PixelFormat};
use parking_lot::Mutex;

use crate::cuvid_ffi::{
    cudaVideoChromaFormat_420, cudaVideoCodec_AV1, cudaVideoCodec_H264, cudaVideoCodec_HEVC,
    cudaVideoCodec_VP9, cudaVideoCreate_PreferCUVID, cudaVideoDeinterlaceMode_Adaptive,
    cudaVideoDeinterlaceMode_Weave, cudaVideoSurfaceFormat_NV12, cudaVideoSurfaceFormat_P016,
    CUcontext, CUdevice, CUstream, CUvideodecoder, CUvideoparser, CUvideoctxlock, CUDA_MEMCPY2D,
    CUDA_SUCCESS, CUVIDEOFORMAT, CUVIDDECODECAPS, CUVIDDECODECREATEINFO, CUVIDPARSERDISPINFO,
    CUVIDPARSERPARAMS, CUVIDPICPARAMS, CUVIDPROCPARAMS, CUVIDRECONFIGUREDECODERINFO,
    CUVIDSOURCEDATAPACKET, CUVID_PKT_DISCONTINUITY, CUVID_PKT_ENDOFSTREAM, CUVID_PKT_NOTIFY_EOS,
    CUVID_PKT_TIMESTAMP, CU_MEMORYTYPE_DEVICE, CU_STREAM_NON_BLOCKING, CudaApi, CuvidApi,
    DisplayRect16,
};
use crate::demux::{color_matrix_from_cicp, DemuxPacket, VideoCodec};
use crate::error::{NvdecError, Result};

#[derive(Debug, Clone)]
pub struct NvdecConfig {
    pub codec: VideoCodec,
    pub cuda_context: Option<CuContextHandle>,
    pub color_override: Option<ColorMatrix>,
    pub default_duration_us: i64,
    pub pool_capacity: usize,
    pub max_pool_buffers: usize,
    pub max_display_delay: u32,
}

impl NvdecConfig {
    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            cuda_context: None,
            color_override: None,
            default_duration_us: 33_333,
            pool_capacity: 8,
            max_pool_buffers: 24,
            max_display_delay: 4,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DecoderCaps {
    pub supported: bool,
    pub num_nvdecs: u8,
    pub supports_nv12: bool,
    pub supports_p016: bool,
    pub max_width: u32,
    pub max_height: u32,
    pub min_width: u16,
    pub min_height: u16,
}

#[derive(Debug)]
struct VramSlot {
    dev_ptr: u64,
    pitch: usize,
    width: u32,
    height: u32,
    format: PixelFormat,
    generation: u64,
}

struct VramPoolState {
    generation: u64,
    target_width: u32,
    target_height: u32,
    target_format: PixelFormat,
    free: Vec<VramSlot>,
    in_use: usize,
}

pub struct VramPool {
    cuda: Arc<CudaApi>,
    ctx: CUcontext,
    max_idle: usize,
    max_total: usize,
    state: Mutex<VramPoolState>,
}

unsafe impl Send for VramPool {}
unsafe impl Sync for VramPool {}

impl VramPool {
    fn new(cuda: Arc<CudaApi>, ctx: CUcontext, max_idle: usize, max_total: usize) -> Self {
        let max_idle = max_idle.max(2);
        let max_total = max_total.max(max_idle);
        Self {
            cuda,
            ctx,
            max_idle,
            max_total,
            state: Mutex::new(VramPoolState {
                generation: 0,
                target_width: 0,
                target_height: 0,
                target_format: PixelFormat::Nv12,
                free: Vec::with_capacity(max_idle),
                in_use: 0,
            }),
        }
    }

    fn configure(&self, width: u32, height: u32, format: PixelFormat) {
        let mut stale = Vec::new();
        {
            let mut st = self.state.lock();
            if st.target_width != width || st.target_height != height || st.target_format != format {
                st.generation = st.generation.wrapping_add(1);
                st.target_width = width;
                st.target_height = height;
                st.target_format = format;
                stale.append(&mut st.free);
            }
        }
        self.free_slots(stale);
    }

    fn acquire(&self, width: u32, height: u32, format: PixelFormat) -> Result<VramSlot> {
        let mut stale = Vec::new();
        let gen = {
            let mut st = self.state.lock();
            if st.target_width != width || st.target_height != height || st.target_format != format {
                st.generation = st.generation.wrapping_add(1);
                st.target_width = width;
                st.target_height = height;
                st.target_format = format;
                stale.append(&mut st.free);
            }
            let cur_gen = st.generation;
            while let Some(slot) = st.free.pop() {
                if slot.generation == cur_gen
                    && slot.width == width
                    && slot.height == height
                    && slot.format == format
                {
                    st.in_use += 1;
                    drop(st);
                    self.free_slots(stale);
                    return Ok(slot);
                }
                stale.push(slot);
            }
            if st.in_use >= self.max_total {
                drop(st);
                self.free_slots(stale);
                return Err(NvdecError::PoolExhausted {
                    capacity: self.max_total,
                });
            }
            st.in_use += 1;
            cur_gen
        };

        self.free_slots(stale);

        let bytes_per_sample = match format {
            PixelFormat::P016 => 2usize,
            _ => 1usize,
        };
        let row_bytes = (width as usize) * bytes_per_sample;
        let total_rows = (height as usize) + (height as usize).div_ceil(2);

        let _ctx_guard = CudaCtxGuard::push(&self.cuda, self.ctx)?;
        let mut dev_ptr = 0u64;
        let mut pitch = 0usize;
        let res = unsafe {
            (self.cuda.cuMemAllocPitch_v2)(&mut dev_ptr, &mut pitch, row_bytes, total_rows, 16)
        };
        if let Err(err) = self.cuda.check("cuMemAllocPitch_v2", res) {
            let mut st = self.state.lock();
            st.in_use = st.in_use.saturating_sub(1);
            return Err(err);
        }

        Ok(VramSlot {
            dev_ptr,
            pitch,
            width,
            height,
            format,
            generation: gen,
        })
    }

    fn release(&self, slot: VramSlot) {
        let mut to_free = None;
        {
            let mut st = self.state.lock();
            st.in_use = st.in_use.saturating_sub(1);
            if slot.generation == st.generation && st.free.len() < self.max_idle {
                st.free.push(slot);
            } else {
                to_free = Some(slot);
            }
        }
        if let Some(s) = to_free {
            self.free_slots(vec![s]);
        }
    }

    pub fn stats(&self) -> (usize, usize) {
        let st = self.state.lock();
        (st.in_use, st.free.len())
    }

    fn free_slots(&self, slots: Vec<VramSlot>) {
        if slots.is_empty() {
            return;
        }
        let _guard = CudaCtxGuard::push(&self.cuda, self.ctx);
        for s in slots {
            if s.dev_ptr != 0 {
                unsafe {
                    (self.cuda.cuMemFree_v2)(s.dev_ptr);
                }
            }
        }
    }
}

impl Drop for VramPool {
    fn drop(&mut self) {
        let remaining = {
            let mut st = self.state.lock();
            std::mem::take(&mut st.free)
        };
        self.free_slots(remaining);
    }
}

/// Owned GPU decoded video frame backed by a pooled CUDA VRAM allocation.
/// Dropping this value automatically returns the VRAM buffer to the decoder pool.
pub struct GpuFrame {
    frame: DecodedGpuFrame,
    slot: Option<VramSlot>,
    pool: Arc<VramPool>,
}

unsafe impl Send for GpuFrame {}
unsafe impl Sync for GpuFrame {}

impl GpuFrame {
    #[inline]
    pub fn as_decoded_frame(&self) -> DecodedGpuFrame {
        self.frame
    }

    #[inline]
    pub fn into_parts(self) -> DecodedGpuFrame {
        self.frame
    }
}

impl Deref for GpuFrame {
    type Target = DecodedGpuFrame;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.frame
    }
}

impl AsRef<DecodedGpuFrame> for GpuFrame {
    #[inline]
    fn as_ref(&self) -> &DecodedGpuFrame {
        &self.frame
    }
}

impl Drop for GpuFrame {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            self.pool.release(slot);
        }
    }
}

struct CudaCtxGuard<'a> {
    cuda: &'a CudaApi,
    pushed: bool,
}

impl<'a> CudaCtxGuard<'a> {
    fn push(cuda: &'a CudaApi, ctx: CUcontext) -> Result<Self> {
        let mut current: CUcontext = std::ptr::null_mut();
        let _ = unsafe { (cuda.cuCtxGetCurrent)(&mut current) };
        if current == ctx {
            return Ok(Self { cuda, pushed: false });
        }
        let res = unsafe { (cuda.cuCtxPushCurrent_v2)(ctx) };
        cuda.check("cuCtxPushCurrent_v2", res)?;
        Ok(Self { cuda, pushed: true })
    }
}

impl Drop for CudaCtxGuard<'_> {
    fn drop(&mut self) {
        if self.pushed {
            let mut popped: CUcontext = std::ptr::null_mut();
            unsafe {
                (self.cuda.cuCtxPopCurrent_v2)(&mut popped);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ActiveDecoderParams {
    codec: u32,
    chroma_format: u32,
    bit_depth_minus8: u8,
    progressive_sequence: u8,
    coded_width: u32,
    coded_height: u32,
    max_coded_width: u32,
    max_coded_height: u32,
    target_width: u32,
    target_height: u32,
    display_rect: (i32, i32, i32, i32),
    max_decode_surfaces: u32,
    output_format: u32,
    pixel_format: PixelFormat,
    color: ColorMatrix,
    frame_duration_us: i64,
}

struct ParserInner {
    cuda: Arc<CudaApi>,
    cuvid: Arc<CuvidApi>,
    ctx: CUcontext,
    ctx_lock: CUvideoctxlock,
    stream: CUstream,
    pool: Arc<VramPool>,
    color_override: Option<ColorMatrix>,
    default_duration_us: i64,

    decoder: CUvideodecoder,
    active_params: Option<ActiveDecoderParams>,
    output_frames: VecDeque<GpuFrame>,
    discard_display: bool,
    eos_received: bool,
    last_error: Option<NvdecError>,
}

impl Drop for ParserInner {
    fn drop(&mut self) {
        self.output_frames.clear();
        if !self.decoder.is_null() {
            let _guard = CudaCtxGuard::push(&self.cuda, self.ctx);
            unsafe {
                (self.cuvid.cuvidDestroyDecoder)(self.decoder);
            }
            self.decoder = std::ptr::null_mut();
        }
    }
}

pub struct NvdecDecoder {
    cuda: Arc<CudaApi>,
    cuvid: Arc<CuvidApi>,
    ctx: CUcontext,
    owns_primary_ctx: bool,
    primary_device: CUdevice,
    ctx_lock: CUvideoctxlock,
    stream: CUstream,
    pool: Arc<VramPool>,
    parser: CUvideoparser,
    parser_params: CUVIDPARSERPARAMS,
    inner: Box<ParserInner>,
}

unsafe impl Send for NvdecDecoder {}

impl NvdecDecoder {
    pub fn new(config: NvdecConfig) -> Result<Self> {
        let cuda = CudaApi::load()?;
        let cuvid = CuvidApi::load()?;

        let mut primary_device: CUdevice = 0;
        let (ctx, owns_primary_ctx) = match config.cuda_context {
            Some(handle) if !handle.as_ptr().is_null() => (handle.as_ptr(), false),
            _ => {
                cuda.check("cuInit", unsafe { (cuda.cuInit)(0) })?;
                cuda.check("cuDeviceGet", unsafe { (cuda.cuDeviceGet)(&mut primary_device, 0) })?;
                let mut retained: CUcontext = std::ptr::null_mut();
                cuda.check("cuDevicePrimaryCtxRetain", unsafe {
                    (cuda.cuDevicePrimaryCtxRetain)(&mut retained, primary_device)
                })?;
                (retained, true)
            }
        };

        let _ctx_guard = CudaCtxGuard::push(&cuda, ctx)?;

        let mut ctx_lock: CUvideoctxlock = std::ptr::null_mut();
        if let Err(err) = cuda.check_cuvid("cuvidCtxLockCreate", unsafe {
            (cuvid.cuvidCtxLockCreate)(&mut ctx_lock, ctx)
        }) {
            drop(_ctx_guard);
            if owns_primary_ctx {
                unsafe {
                    (cuda.cuDevicePrimaryCtxRelease)(primary_device);
                }
            }
            return Err(err);
        }

        let mut stream: CUstream = std::ptr::null_mut();
        if let Err(err) = cuda.check("cuStreamCreate", unsafe {
            (cuda.cuStreamCreate)(&mut stream, CU_STREAM_NON_BLOCKING)
        }) {
            unsafe {
                (cuvid.cuvidCtxLockDestroy)(ctx_lock);
            }
            drop(_ctx_guard);
            if owns_primary_ctx {
                unsafe {
                    (cuda.cuDevicePrimaryCtxRelease)(primary_device);
                }
            }
            return Err(err);
        }

        let pool = Arc::new(VramPool::new(
            Arc::clone(&cuda),
            ctx,
            config.pool_capacity,
            config.max_pool_buffers,
        ));

        let mut inner = Box::new(ParserInner {
            cuda: Arc::clone(&cuda),
            cuvid: Arc::clone(&cuvid),
            ctx,
            ctx_lock,
            stream,
            pool: Arc::clone(&pool),
            color_override: config.color_override,
            default_duration_us: config.default_duration_us.max(1),
            decoder: std::ptr::null_mut(),
            active_params: None,
            output_frames: VecDeque::with_capacity(8),
            discard_display: false,
            eos_received: false,
            last_error: None,
        });

        let parser_params = CUVIDPARSERPARAMS {
            CodecType: video_codec_to_cuvid(config.codec)?,
            ulMaxNumDecodeSurfaces: 1, // Overridden dynamically by pfnSequenceCallback
            ulClockRate: 1_000_000,    // Microseconds
            ulErrorThreshold: 100,
            ulMaxDisplayDelay: config.max_display_delay,
            flags: 0, // bAnnexb = 0 (OBU stream for AV1, Annex-B for H264/HEVC)
            uReserved1: [0; 4],
            pUserData: (&mut *inner as *mut ParserInner).cast::<c_void>(),
            pfnSequenceCallback: Some(on_sequence_callback),
            pfnDecodePicture: Some(on_decode_picture),
            pfnDisplayPicture: Some(on_display_picture),
            pfnGetOperatingPoint: None,
            pfnGetSEIMsg: None,
            pvReserved2: [std::ptr::null_mut(); 5],
            pExtVideoInfo: std::ptr::null_mut(),
        };

        let mut parser: CUvideoparser = std::ptr::null_mut();
        let mut params_copy = parser_params;
        if let Err(err) = cuda.check_cuvid("cuvidCreateVideoParser", unsafe {
            (cuvid.cuvidCreateVideoParser)(&mut parser, &mut params_copy)
        }) {
            unsafe {
                (cuda.cuStreamDestroy_v2)(stream);
                (cuvid.cuvidCtxLockDestroy)(ctx_lock);
            }
            drop(_ctx_guard);
            if owns_primary_ctx {
                unsafe {
                    (cuda.cuDevicePrimaryCtxRelease)(primary_device);
                }
            }
            return Err(err);
        }
        drop(_ctx_guard);

        Ok(Self {
            cuda,
            cuvid,
            ctx,
            owns_primary_ctx,
            primary_device,
            ctx_lock,
            stream,
            pool,
            parser,
            parser_params,
            inner,
        })
    }

    pub fn context_handle(&self) -> CuContextHandle {
        CuContextHandle(self.ctx as usize)
    }

    pub fn stream_handle(&self) -> CuStreamHandle {
        CuStreamHandle(self.stream as usize)
    }

    pub fn pool_stats(&self) -> (usize, usize) {
        self.pool.stats()
    }

    pub fn query_caps(&self, codec: VideoCodec, bit_depth: u8) -> Result<DecoderCaps> {
        let _ctx_guard = CudaCtxGuard::push(&self.cuda, self.ctx)?;
        let mut caps = CUVIDDECODECAPS {
            eCodecType: video_codec_to_cuvid(codec)?,
            eChromaFormat: cudaVideoChromaFormat_420,
            nBitDepthMinus8: u32::from(bit_depth.saturating_sub(8)),
            ..Default::default()
        };
        self.cuda.check_cuvid("cuvidGetDecoderCaps", unsafe {
            (self.cuvid.cuvidGetDecoderCaps)(&mut caps)
        })?;
        Ok(DecoderCaps {
            supported: caps.bIsSupported != 0,
            num_nvdecs: caps.nNumNVDECs,
            supports_nv12: (caps.nOutputFormatMask & (1 << cudaVideoSurfaceFormat_NV12)) != 0,
            supports_p016: (caps.nOutputFormatMask & (1 << cudaVideoSurfaceFormat_P016)) != 0,
            max_width: caps.nMaxWidth,
            max_height: caps.nMaxHeight,
            min_width: caps.nMinWidth,
            min_height: caps.nMinHeight,
        })
    }

    /// Feeds one demuxed video packet to NVDEC and returns any newly ready GPU frames.
    pub fn decode_packet(&mut self, packet: &DemuxPacket) -> Result<Vec<GpuFrame>> {
        if packet.data.is_empty() {
            return Ok(Vec::new());
        }
        let _ctx_guard = CudaCtxGuard::push(&self.cuda, self.ctx)?;
        self.inner.last_error = None;
        self.inner.discard_display = false;

        let mut flags = CUVID_PKT_TIMESTAMP;
        if packet.is_discontinuity {
            flags |= CUVID_PKT_DISCONTINUITY;
        }
        let mut cu_pkt = CUVIDSOURCEDATAPACKET {
            flags,
            payload_size: packet.data.len() as u32,
            payload: packet.data.as_ptr(),
            timestamp: packet.pts_us,
        };

        let res = unsafe { (self.cuvid.cuvidParseVideoData)(self.parser, &mut cu_pkt) };
        if let Some(err) = self.inner.last_error.take() {
            self.inner.output_frames.clear();
            return Err(err);
        }
        if let Err(err) = self.cuda.check_cuvid("cuvidParseVideoData", res) {
            self.inner.output_frames.clear();
            return Err(err);
        }

        Ok(self.inner.output_frames.drain(..).collect())
    }

    /// Sends raw Annex-B / OBU bytes directly into NVDEC with an explicit `pts_us`.
    pub fn decode_raw(&mut self, bytes: &[u8], pts_us: i64, discontinuity: bool) -> Result<Vec<GpuFrame>> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        let _ctx_guard = CudaCtxGuard::push(&self.cuda, self.ctx)?;
        self.inner.last_error = None;
        self.inner.discard_display = false;

        let mut flags = CUVID_PKT_TIMESTAMP;
        if discontinuity {
            flags |= CUVID_PKT_DISCONTINUITY;
        }
        let mut cu_pkt = CUVIDSOURCEDATAPACKET {
            flags,
            payload_size: bytes.len() as u32,
            payload: bytes.as_ptr(),
            timestamp: pts_us,
        };
        let res = unsafe { (self.cuvid.cuvidParseVideoData)(self.parser, &mut cu_pkt) };
        if let Some(err) = self.inner.last_error.take() {
            self.inner.output_frames.clear();
            return Err(err);
        }
        if let Err(err) = self.cuda.check_cuvid("cuvidParseVideoData", res) {
            self.inner.output_frames.clear();
            return Err(err);
        }
        Ok(self.inner.output_frames.drain(..).collect())
    }

    /// Flushes remaining delayed/B-frame pictures from NVDEC at end-of-stream and returns them.
    pub fn drain(&mut self) -> Result<Vec<GpuFrame>> {
        let _ctx_guard = CudaCtxGuard::push(&self.cuda, self.ctx)?;
        self.inner.last_error = None;
        self.inner.discard_display = false;
        self.inner.eos_received = false;

        let mut cu_pkt = CUVIDSOURCEDATAPACKET {
            flags: CUVID_PKT_ENDOFSTREAM | CUVID_PKT_NOTIFY_EOS,
            payload_size: 0,
            payload: std::ptr::null(),
            timestamp: 0,
        };
        let res = unsafe { (self.cuvid.cuvidParseVideoData)(self.parser, &mut cu_pkt) };
        if let Some(err) = self.inner.last_error.take() {
            self.inner.output_frames.clear();
            return Err(err);
        }
        if let Err(err) = self.cuda.check_cuvid("cuvidParseVideoData(EOS)", res) {
            self.inner.output_frames.clear();
            return Err(err);
        }
        Ok(self.inner.output_frames.drain(..).collect())
    }

    /// Discards buffered frames and resets the NVDEC parser state on seek while retaining the
    /// hardware decoder instance for fast resume.
    pub fn flush(&mut self) -> Result<()> {
        let _ctx_guard = CudaCtxGuard::push(&self.cuda, self.ctx)?;
        self.inner.output_frames.clear();
        self.inner.last_error = None;
        self.inner.eos_received = false;

        if !self.parser.is_null() {
            self.inner.discard_display = true;
            let mut eos = CUVIDSOURCEDATAPACKET {
                flags: CUVID_PKT_ENDOFSTREAM | CUVID_PKT_DISCONTINUITY,
                payload_size: 0,
                payload: std::ptr::null(),
                timestamp: 0,
            };
            let _ = unsafe { (self.cuvid.cuvidParseVideoData)(self.parser, &mut eos) };
            self.inner.discard_display = false;
            self.inner.output_frames.clear();
            self.inner.last_error = None;

            let _ = unsafe { (self.cuvid.cuvidDestroyVideoParser)(self.parser) };
            self.parser = std::ptr::null_mut();
        }

        let mut new_parser: CUvideoparser = std::ptr::null_mut();
        let mut params_copy = self.parser_params;
        params_copy.pUserData = (&mut *self.inner as *mut ParserInner).cast::<c_void>();
        self.cuda.check_cuvid("cuvidCreateVideoParser(flush)", unsafe {
            (self.cuvid.cuvidCreateVideoParser)(&mut new_parser, &mut params_copy)
        })?;
        self.parser = new_parser;
        Ok(())
    }

    /// Copies a `DecodedGpuFrame` (luma + chroma) back to host memory for testing/diagnostics.
    pub fn debug_download_frame_planes(&self, frame: &DecodedGpuFrame) -> Result<(Vec<u8>, Vec<u8>)> {
        let _ctx_guard = CudaCtxGuard::push(&self.cuda, self.ctx)?;
        let bytes_per_sample = match frame.format {
            PixelFormat::P016 => 2usize,
            _ => 1usize,
        };
        let row_bytes = (frame.width as usize) * bytes_per_sample;
        let luma_h = frame.height as usize;
        let chroma_h = luma_h.div_ceil(2);

        let mut luma_pitched = vec![0u8; frame.pitch * luma_h];
        self.cuda.check("cuMemcpyDtoH_v2(luma)", unsafe {
            (self.cuda.cuMemcpyDtoH_v2)(
                luma_pitched.as_mut_ptr().cast::<c_void>(),
                frame.luma_ptr,
                luma_pitched.len(),
            )
        })?;
        let mut chroma_pitched = vec![0u8; frame.pitch * chroma_h];
        self.cuda.check("cuMemcpyDtoH_v2(chroma)", unsafe {
            (self.cuda.cuMemcpyDtoH_v2)(
                chroma_pitched.as_mut_ptr().cast::<c_void>(),
                frame.chroma_ptr,
                chroma_pitched.len(),
            )
        })?;

        let mut luma = Vec::with_capacity(row_bytes * luma_h);
        for r in 0..luma_h {
            let start = r * frame.pitch;
            luma.extend_from_slice(&luma_pitched[start..start + row_bytes]);
        }
        let mut chroma = Vec::with_capacity(row_bytes * chroma_h);
        for r in 0..chroma_h {
            let start = r * frame.pitch;
            chroma.extend_from_slice(&chroma_pitched[start..start + row_bytes]);
        }
        Ok((luma, chroma))
    }
}

impl Drop for NvdecDecoder {
    fn drop(&mut self) {
        let _ctx_guard = CudaCtxGuard::push(&self.cuda, self.ctx);
        if !self.parser.is_null() {
            unsafe {
                (self.cuvid.cuvidDestroyVideoParser)(self.parser);
            }
            self.parser = std::ptr::null_mut();
        }
        self.inner.output_frames.clear();
        if !self.inner.decoder.is_null() {
            unsafe {
                (self.cuvid.cuvidDestroyDecoder)(self.inner.decoder);
            }
            self.inner.decoder = std::ptr::null_mut();
        }
        drop(_ctx_guard);

        let _ = CudaCtxGuard::push(&self.cuda, self.ctx);
        if !self.stream.is_null() {
            unsafe {
                (self.cuda.cuStreamDestroy_v2)(self.stream);
            }
            self.stream = std::ptr::null_mut();
        }
        if !self.ctx_lock.is_null() {
            unsafe {
                (self.cuvid.cuvidCtxLockDestroy)(self.ctx_lock);
            }
            self.ctx_lock = std::ptr::null_mut();
        }
        if self.owns_primary_ctx {
            unsafe {
                (self.cuda.cuDevicePrimaryCtxRelease)(self.primary_device);
            }
        }
    }
}

fn video_codec_to_cuvid(codec: VideoCodec) -> Result<u32> {
    match codec {
        VideoCodec::H264 => Ok(cudaVideoCodec_H264),
        VideoCodec::Hevc => Ok(cudaVideoCodec_HEVC),
        VideoCodec::Av1 => Ok(cudaVideoCodec_AV1),
        VideoCodec::Vp9 => Ok(cudaVideoCodec_VP9),
    }
}

fn format_color_matrix(fmt: &CUVIDEOFORMAT, override_color: Option<ColorMatrix>, height: u32) -> ColorMatrix {
    if let Some(c) = override_color {
        return c;
    }
    let vsd = &fmt.video_signal_description;
    let full = vsd.full_range();
    if fmt.bit_depth_luma_minus8 > 0
        && vsd.color_primaries == 0
        && vsd.transfer_characteristics == 0
        && vsd.matrix_coefficients == 0
    {
        return if full {
            ColorMatrix::Bt709Full
        } else {
            ColorMatrix::Bt709Limited
        };
    }
    color_matrix_from_cicp(
        u16::from(vsd.color_primaries),
        u16::from(vsd.transfer_characteristics),
        u16::from(vsd.matrix_coefficients),
        full,
        height,
    )
}

unsafe extern "system" fn on_sequence_callback(
    user_data: *mut c_void,
    fmt_ptr: *mut CUVIDEOFORMAT,
) -> c_int {
    if user_data.is_null() || fmt_ptr.is_null() {
        return 0;
    }
    let inner = unsafe { &mut *user_data.cast::<ParserInner>() };
    let fmt = unsafe { &*fmt_ptr };

    let disp_w = (fmt.display_area.right - fmt.display_area.left).max(0) as u32;
    let disp_h = (fmt.display_area.bottom - fmt.display_area.top).max(0) as u32;
    let raw_w = if disp_w > 0 { disp_w } else { fmt.coded_width };
    let raw_h = if disp_h > 0 { disp_h } else { fmt.coded_height };
    let max_even_w = (fmt.coded_width & !1).max(2);
    let max_even_h = (fmt.coded_height & !1).max(2);
    let target_w = ((raw_w + 1) & !1).min(max_even_w).max(2);
    let target_h = ((raw_h + 1) & !1).min(max_even_h).max(2);

    let bit_depth_minus8 = fmt.bit_depth_luma_minus8;
    let (output_format, pixel_format) = if bit_depth_minus8 > 0 {
        (cudaVideoSurfaceFormat_P016, PixelFormat::P016)
    } else {
        (cudaVideoSurfaceFormat_NV12, PixelFormat::Nv12)
    };

    let num_decode_surfaces = u32::from(fmt.min_num_decode_surfaces).max(4).saturating_add(4).min(32);
    let color = format_color_matrix(fmt, inner.color_override, target_h);
    let frame_duration_us = if fmt.frame_rate.numerator > 0 && fmt.frame_rate.denominator > 0 {
        ((i128::from(fmt.frame_rate.denominator) * 1_000_000) / i128::from(fmt.frame_rate.numerator)) as i64
    } else {
        inner.default_duration_us
    };

    let mut caps = CUVIDDECODECAPS {
        eCodecType: fmt.codec,
        eChromaFormat: fmt.chroma_format,
        nBitDepthMinus8: u32::from(bit_depth_minus8),
        ..Default::default()
    };
    let caps_res = unsafe { (inner.cuvid.cuvidGetDecoderCaps)(&mut caps) };
    if let Err(err) = inner.cuda.check_cuvid("cuvidGetDecoderCaps", caps_res) {
        inner.last_error = Some(err);
        return 0;
    }
    if caps.bIsSupported == 0 {
        inner.last_error = Some(NvdecError::Unsupported(format!(
            "NVDEC does not support codec={} chroma={} bit_depth={}",
            fmt.codec,
            fmt.chroma_format,
            8 + bit_depth_minus8
        )));
        return 0;
    }

    let can_reuse_or_reconfig = if !inner.decoder.is_null() {
        inner.active_params.is_some_and(|prev| {
            prev.codec == fmt.codec
                && prev.chroma_format == fmt.chroma_format
                && prev.bit_depth_minus8 == bit_depth_minus8
                && prev.progressive_sequence == fmt.progressive_sequence
                && prev.output_format == output_format
                && fmt.coded_width <= prev.max_coded_width
                && fmt.coded_height <= prev.max_coded_height
                && num_decode_surfaces <= prev.max_decode_surfaces
        })
    } else {
        false
    };

    let disp_left = if disp_w > 0 { fmt.display_area.left as i16 } else { 0 };
    let disp_top = if disp_h > 0 { fmt.display_area.top as i16 } else { 0 };
    let disp_right = if disp_w > 0 {
        fmt.display_area.right as i16
    } else {
        target_w as i16
    };
    let disp_bottom = if disp_h > 0 {
        fmt.display_area.bottom as i16
    } else {
        target_h as i16
    };
    let disp_tuple = (
        i32::from(disp_left),
        i32::from(disp_top),
        i32::from(disp_right),
        i32::from(disp_bottom),
    );

    let mut reconfigured_ok = false;
    let mut max_coded_w = fmt.coded_width;
    let mut max_coded_h = fmt.coded_height;
    let mut max_surfs = num_decode_surfaces;

    if can_reuse_or_reconfig {
        let prev = inner.active_params.unwrap();
        max_coded_w = prev.max_coded_width;
        max_coded_h = prev.max_coded_height;
        max_surfs = prev.max_decode_surfaces;
        if prev.coded_width != fmt.coded_width
            || prev.coded_height != fmt.coded_height
            || prev.target_width != target_w
            || prev.target_height != target_h
            || prev.display_rect != disp_tuple
        {
            let mut reconfig = CUVIDRECONFIGUREDECODERINFO {
                ulWidth: fmt.coded_width,
                ulHeight: fmt.coded_height,
                ulTargetWidth: target_w,
                ulTargetHeight: target_h,
                ulNumDecodeSurfaces: num_decode_surfaces,
                display_area: DisplayRect16 {
                    left: disp_left,
                    top: disp_top,
                    right: disp_right,
                    bottom: disp_bottom,
                },
                target_rect: DisplayRect16 {
                    left: 0,
                    top: 0,
                    right: target_w as i16,
                    bottom: target_h as i16,
                },
                ..Default::default()
            };
            let r = unsafe { (inner.cuvid.cuvidReconfigureDecoder)(inner.decoder, &mut reconfig) };
            if inner.cuda.check_cuvid("cuvidReconfigureDecoder", r).is_ok() {
                reconfigured_ok = true;
            }
        } else {
            reconfigured_ok = true;
        }
    }

    if !reconfigured_ok {
        if !inner.decoder.is_null() {
            unsafe {
                (inner.cuvid.cuvidDestroyDecoder)(inner.decoder);
            }
            inner.decoder = std::ptr::null_mut();
        }
        max_coded_w = fmt.coded_width;
        max_coded_h = fmt.coded_height;
        max_surfs = num_decode_surfaces;

        let deinterlace = if fmt.progressive_sequence != 0 {
            cudaVideoDeinterlaceMode_Weave
        } else {
            cudaVideoDeinterlaceMode_Adaptive
        };

        let mut create_info = CUVIDDECODECREATEINFO {
            ulWidth: fmt.coded_width,
            ulHeight: fmt.coded_height,
            ulNumDecodeSurfaces: num_decode_surfaces,
            CodecType: fmt.codec,
            ChromaFormat: fmt.chroma_format,
            ulCreationFlags: cudaVideoCreate_PreferCUVID,
            bitDepthMinus8: u32::from(bit_depth_minus8),
            ulIntraDecodeOnly: 0,
            ulMaxWidth: fmt.coded_width,
            ulMaxHeight: fmt.coded_height,
            Reserved1: 0,
            display_area: DisplayRect16 {
                left: disp_left,
                top: disp_top,
                right: disp_right,
                bottom: disp_bottom,
            },
            OutputFormat: output_format,
            DeinterlaceMode: deinterlace,
            ulTargetWidth: target_w,
            ulTargetHeight: target_h,
            ulNumOutputSurfaces: 2,
            vidLock: inner.ctx_lock,
            target_rect: DisplayRect16 {
                left: 0,
                top: 0,
                right: target_w as i16,
                bottom: target_h as i16,
            },
            enableHistogram: 0,
            enableDecodeFeatures: 0,
            Reserved2: [0; 3],
        };

        let mut decoder: CUvideodecoder = std::ptr::null_mut();
        let res = unsafe { (inner.cuvid.cuvidCreateDecoder)(&mut decoder, &mut create_info) };
        if let Err(err) = inner.cuda.check_cuvid("cuvidCreateDecoder", res) {
            inner.last_error = Some(err);
            return 0;
        }
        inner.decoder = decoder;
    }

    inner.pool.configure(target_w, target_h, pixel_format);
    inner.active_params = Some(ActiveDecoderParams {
        codec: fmt.codec,
        chroma_format: fmt.chroma_format,
        bit_depth_minus8,
        progressive_sequence: fmt.progressive_sequence,
        coded_width: fmt.coded_width,
        coded_height: fmt.coded_height,
        max_coded_width: max_coded_w,
        max_coded_height: max_coded_h,
        target_width: target_w,
        target_height: target_h,
        display_rect: disp_tuple,
        max_decode_surfaces: max_surfs,
        output_format,
        pixel_format,
        color,
        frame_duration_us,
    });

    num_decode_surfaces as c_int
}

unsafe extern "system" fn on_decode_picture(
    user_data: *mut c_void,
    pic_params: *mut CUVIDPICPARAMS,
) -> c_int {
    if user_data.is_null() || pic_params.is_null() {
        return 0;
    }
    let inner = unsafe { &mut *user_data.cast::<ParserInner>() };
    if inner.decoder.is_null() {
        inner.last_error = Some(NvdecError::InvalidState(
            "cuvidDecodePicture called before decoder initialized".into(),
        ));
        return 0;
    }
    let res = unsafe { (inner.cuvid.cuvidDecodePicture)(inner.decoder, pic_params) };
    if let Err(err) = inner.cuda.check_cuvid("cuvidDecodePicture", res) {
        inner.last_error = Some(err);
        return 0;
    }
    1
}

unsafe extern "system" fn on_display_picture(
    user_data: *mut c_void,
    disp_info: *mut CUVIDPARSERDISPINFO,
) -> c_int {
    if user_data.is_null() {
        return 0;
    }
    let inner = unsafe { &mut *user_data.cast::<ParserInner>() };
    if disp_info.is_null() {
        inner.eos_received = true;
        return 1;
    }
    if inner.discard_display {
        return 1;
    }
    let Some(params) = inner.active_params else {
        return 1;
    };
    if inner.decoder.is_null() {
        return 0;
    }

    let disp = unsafe { *disp_info };
    let mut vpp = CUVIDPROCPARAMS {
        progressive_frame: disp.progressive_frame,
        second_field: 0,
        top_field_first: disp.top_field_first,
        unpaired_field: if disp.repeat_first_field < 0 { 1 } else { 0 },
        output_stream: inner.stream,
        ..Default::default()
    };

    let mut src_dev_ptr = 0u64;
    let mut src_pitch = 0u32;
    let map_res = unsafe {
        (inner.cuvid.cuvidMapVideoFrame64)(
            inner.decoder,
            disp.picture_index,
            &mut src_dev_ptr,
            &mut src_pitch,
            &mut vpp,
        )
    };
    if let Err(err) = inner.cuda.check_cuvid("cuvidMapVideoFrame64", map_res) {
        inner.last_error = Some(err);
        return 0;
    }

    let copy_result = (|| -> Result<GpuFrame> {
        let slot = inner
            .pool
            .acquire(params.target_width, params.target_height, params.pixel_format)?;
        let bytes_per_sample = match params.pixel_format {
            PixelFormat::P016 => 2usize,
            _ => 1usize,
        };
        let width_in_bytes = (params.target_width as usize) * bytes_per_sample;
        let total_height =
            (params.target_height as usize) + (params.target_height as usize).div_ceil(2);

        let cpy = CUDA_MEMCPY2D {
            srcXInBytes: 0,
            srcY: 0,
            srcMemoryType: CU_MEMORYTYPE_DEVICE,
            srcHost: std::ptr::null(),
            srcDevice: src_dev_ptr,
            srcArray: std::ptr::null_mut(),
            srcPitch: src_pitch as usize,
            dstXInBytes: 0,
            dstY: 0,
            dstMemoryType: CU_MEMORYTYPE_DEVICE,
            dstHost: std::ptr::null_mut(),
            dstDevice: slot.dev_ptr,
            dstArray: std::ptr::null_mut(),
            dstPitch: slot.pitch,
            WidthInBytes: width_in_bytes,
            Height: total_height,
        };

        let copy_res = unsafe { (inner.cuda.cuMemcpy2DAsync_v2)(&cpy, inner.stream) };
        if let Err(err) = inner.cuda.check("cuMemcpy2DAsync_v2", copy_res) {
            inner.pool.release(slot);
            return Err(err);
        }
        let sync_res = unsafe { (inner.cuda.cuStreamSynchronize)(inner.stream) };
        if let Err(err) = inner.cuda.check("cuStreamSynchronize", sync_res) {
            inner.pool.release(slot);
            return Err(err);
        }

        let luma_ptr = slot.dev_ptr;
        let chroma_ptr = slot.dev_ptr + (slot.pitch as u64) * (params.target_height as u64);
        let decoded = DecodedGpuFrame {
            luma_ptr,
            chroma_ptr,
            pitch: slot.pitch,
            width: params.target_width,
            height: params.target_height,
            format: params.pixel_format,
            pts_us: disp.timestamp,
            duration_us: params.frame_duration_us,
            color: params.color,
        };

        Ok(GpuFrame {
            frame: decoded,
            slot: Some(slot),
            pool: Arc::clone(&inner.pool),
        })
    })();

    let unmap_res = unsafe { (inner.cuvid.cuvidUnmapVideoFrame64)(inner.decoder, src_dev_ptr) };
    if unmap_res != CUDA_SUCCESS && copy_result.is_ok() {
        inner.last_error = inner.cuda.check_cuvid("cuvidUnmapVideoFrame64", unmap_res).err();
        return 0;
    }

    match copy_result {
        Ok(frame) => {
            inner.output_frames.push_back(frame);
            1
        }
        Err(err) => {
            inner.last_error = Some(err);
            0
        }
    }
}
