use crate::driver::{CudaBuffer, CudaContext, CudaFunction, CudaModule, CudaStream, CudaTimer};
use crate::error::{CudaError, Result};
use crate::nvrtc::{compile_and_load_module, CompiledPtx};
use crate::vl_weights::{
    A4K_VL_WEIGHTS, VL_OFFSET_CNNSOFT_VL, VL_OFFSET_CNNVL, VL_OFFSET_CNNX2_VL,
    VL_OFFSET_DENOISE_X2_VL,
};
use bytemuck::{Pod, Zeroable};
use cuda_types::{
    ColorMatrix, CuDevicePtr, CuStreamHandle, DecodedGpuFrame, FrameDiffStats, PixelFormat,
    SrMode, SrQuality, TensorDtype,
};
use std::ffi::c_void;

mod fi_details;

pub const VIDEO_OPS_CU: &str = include_str!("../kernels/video_ops.cu");

const BLOCK_X: u32 = 16;
const BLOCK_Y: u32 = 16;
const VEC_BLOCK_X: u32 = 32;
const VEC_BLOCK_Y: u32 = 8;
const REDUCE_BLOCK: u32 = 256;

const NET_CNNM: i32 = 0;
const NET_CNN_SOFTM: i32 = 1;
const NET_CNN_X2M: i32 = 2;

const VL_LAYER0_FLOATS: i32 = 224;
const VL_HIDDEN_LAYER_FLOATS: i32 = 1160;
const VL_RESTORE_OUT_REL_OFFSET: i32 = 8344;
const VL_UPSCALE_HEADS_REL_OFFSET: i32 = 7184;
const VL_SLICE_COUNT: usize = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChannelOrder {
    #[default]
    Rgb,
    Bgr,
}

impl ChannelOrder {
    #[inline]
    pub const fn as_bgr_flag(self) -> i32 {
        match self {
            ChannelOrder::Rgb => 0,
            ChannelOrder::Bgr => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimeSharpenConfig {
    pub sharpen_strength: f32,
    pub line_darken: f32,
}

impl Default for AnimeSharpenConfig {
    fn default() -> Self {
        Self {
            sharpen_strength: 0.75,
            line_darken: 0.15,
        }
    }
}

impl AnimeSharpenConfig {
    /// Maps `(SrQuality, SrMode)` onto balanced perceptual sharpen / line-darken weights.
    #[inline]
    pub const fn from_enhance(quality: SrQuality, mode: SrMode) -> Self {
        let base_sharpen = match mode {
            SrMode::A => 0.85,
            SrMode::B => 0.72,
            SrMode::C => 0.62,
            SrMode::Aa => 0.95,
            SrMode::Bb => 0.82,
            SrMode::Ca => 0.78,
        };
        let base_darken = match mode {
            SrMode::A => 0.28,
            SrMode::B => 0.22,
            SrMode::C => 0.18,
            SrMode::Aa => 0.34,
            SrMode::Bb => 0.26,
            SrMode::Ca => 0.26,
        };
        let scale = match quality {
            SrQuality::Fast => 0.85,
            SrQuality::Balanced => 1.0,
            SrQuality::Quality => 1.05,
            SrQuality::Ultra => 1.1,
        };
        Self {
            sharpen_strength: base_sharpen * scale,
            line_darken: base_darken * scale,
        }
    }
}

/// Configuration for the genuine CUDA Anime4K perceptual & CNN shader pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anime4kConfig {
    pub mode: SrMode,
    pub quality: SrQuality,
    pub sharpen_strength: f32,
    pub line_darken: f32,
    pub denoise_strength: f32,
    pub thin_strength: f32,
    pub clamp_highlights: f32,
}

impl Default for Anime4kConfig {
    fn default() -> Self {
        Self::from_enhance(SrQuality::Balanced, SrMode::B)
    }
}

impl Anime4kConfig {
    /// Constructs a mode-differentiated Anime4K pipeline config from `(SrQuality, SrMode)`.
    pub const fn from_enhance(quality: SrQuality, mode: SrMode) -> Self {
        let (sharpen_strength, line_darken, denoise_strength, thin_strength) = match mode {
            SrMode::A => (0.85, 0.28, 0.22, 0.45),
            SrMode::B => (0.72, 0.22, 0.38, 0.22),
            SrMode::C => (0.60, 0.18, 0.68, 0.12),
            SrMode::Aa => (0.95, 0.34, 0.28, 0.55),
            SrMode::Bb => (0.80, 0.26, 0.44, 0.28),
            SrMode::Ca => (0.76, 0.24, 0.72, 0.28),
        };
        Self {
            mode,
            quality,
            sharpen_strength,
            line_darken,
            denoise_strength,
            thin_strength,
            clamp_highlights: 1.0,
        }
    }

    /// Overrides sharpen / line-darken parameters from `AnimeSharpenConfig`.
    #[inline]
    pub const fn with_sharpen(mut self, cfg: AnimeSharpenConfig) -> Self {
        self.sharpen_strength = cfg.sharpen_strength;
        self.line_darken = cfg.line_darken;
        self
    }
}

/// Reusable GPU scratch workspace for zero-allocation steady-state Anime4K execution.
pub struct Anime4kWorkspace {
    ctx: CudaContext,
    main_f16: CudaBuffer,
    work_a: CudaBuffer,
    work_b: CudaBuffer,
    feats: Vec<CudaBuffer>,
    vl_feat_pool: CudaBuffer,
}

impl std::fmt::Debug for Anime4kWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Anime4kWorkspace")
            .field("vram_bytes", &self.vram_bytes())
            .field("feat_count", &self.feats.len())
            .field("vl_pool_bytes", &self.vl_feat_pool.size_bytes())
            .finish()
    }
}

impl Anime4kWorkspace {
    pub fn new(ctx: &CudaContext) -> Result<Self> {
        Ok(Self {
            ctx: ctx.clone(),
            main_f16: CudaBuffer::alloc(ctx, 0)?,
            work_a: CudaBuffer::alloc(ctx, 0)?,
            work_b: CudaBuffer::alloc(ctx, 0)?,
            feats: Vec::new(),
            vl_feat_pool: CudaBuffer::alloc(ctx, 0)?,
        })
    }

    /// Explicitly frees all GPU scratch buffers, reclaiming 100% of temporary VRAM.
    pub fn release(&mut self) {
        self.main_f16.release();
        self.work_a.release();
        self.work_b.release();
        for buf in &mut self.feats {
            buf.release();
        }
        self.feats.clear();
        self.vl_feat_pool.release();
    }

    /// Total GPU VRAM currently held by this workspace.
    pub fn vram_bytes(&self) -> usize {
        self.main_f16.size_bytes()
            + self.work_a.size_bytes()
            + self.work_b.size_bytes()
            + self.feats.iter().map(|b| b.size_bytes()).sum::<usize>()
            + self.vl_feat_pool.size_bytes()
    }

    fn ensure_capacity(
        &mut self,
        main_pixels: usize,
        work_pixels: usize,
        feat_pixels: usize,
        vl_feat_pixels: usize,
    ) -> Result<()> {
        let main_bytes = main_pixels
            .checked_mul(8)
            .ok_or_else(|| CudaError::InvalidArgument("main_f16 size overflow".to_owned()))?;
        let work_bytes = work_pixels
            .checked_mul(8)
            .ok_or_else(|| CudaError::InvalidArgument("work_f16 size overflow".to_owned()))?;

        self.main_f16.ensure_size(main_bytes)?;
        self.work_a.ensure_size(work_bytes)?;
        self.work_b.ensure_size(work_bytes)?;

        if feat_pixels > 0 {
            let feat_bytes = feat_pixels
                .checked_mul(8)
                .ok_or_else(|| CudaError::InvalidArgument("feat_f16 size overflow".to_owned()))?;
            while self.feats.len() < 7 {
                self.feats.push(CudaBuffer::alloc(&self.ctx, 0)?);
            }
            for buf in &mut self.feats[..7] {
                buf.ensure_size(feat_bytes)?;
            }
        }
        if vl_feat_pixels > 0 {
            let vl_bytes = vl_feat_pixels
                .checked_mul(VL_SLICE_COUNT * 8)
                .ok_or_else(|| CudaError::InvalidArgument("vl_feat_pool size overflow".to_owned()))?;
            self.vl_feat_pool.ensure_size(vl_bytes)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameDiffThresholds {
    pub dup_max_diff: u32,
    pub dup_mean_diff: f32,
    pub scene_cut_mean_diff: f32,
    pub scene_cut_max_diff: u32,
}

impl Default for FrameDiffThresholds {
    fn default() -> Self {
        Self {
            dup_max_diff: 2,
            dup_mean_diff: 0.25,
            scene_cut_mean_diff: 25.0,
            scene_cut_max_diff: 64,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct GpuFrameDiffRaw {
    pub max_abs_u32: u32,
    pub _pad: u32,
    pub sum_abs_u64: u64,
}

const _: () = assert!(std::mem::size_of::<GpuFrameDiffRaw>() == 16);

#[inline]
pub const fn align_up(value: u32, alignment: u32) -> u32 {
    if alignment <= 1 {
        value
    } else {
        value.div_ceil(alignment) * alignment
    }
}

#[inline]
pub const fn color_matrix_id(color: ColorMatrix) -> i32 {
    match color {
        ColorMatrix::Bt709Limited => 0,
        ColorMatrix::Bt709Full => 1,
        ColorMatrix::Bt601Limited => 2,
        ColorMatrix::Bt601Full => 3,
        ColorMatrix::Bt2020Limited => 4,
        ColorMatrix::Bt2020Full => 5,
        ColorMatrix::Bt2020PqLimited => 6,
        ColorMatrix::Bt2020PqFull => 7,
        ColorMatrix::Bt2020HlgLimited => 8,
        ColorMatrix::Bt2020HlgFull => 9,
    }
}

#[inline]
fn grid_2d(width: u32, height: u32) -> [u32; 3] {
    [width.div_ceil(BLOCK_X), height.div_ceil(BLOCK_Y), 1]
}

#[inline]
fn grid_vec_px(width: u32, height: u32, px_per_thread_x: u32) -> [u32; 3] {
    [
        width.div_ceil(VEC_BLOCK_X * px_per_thread_x),
        height.div_ceil(VEC_BLOCK_Y),
        1,
    ]
}

#[inline]
fn check_nonzero_dims(label: &str, w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 {
        return Err(CudaError::InvalidArgument(format!(
            "{label} dimensions must be non-zero, got {w}x{h}"
        )));
    }
    Ok(())
}

#[inline]
fn check_frame_pointers(frame: &DecodedGpuFrame) -> Result<i32> {
    if frame.luma_ptr == 0 || frame.chroma_ptr == 0 {
        return Err(CudaError::InvalidArgument(
            "DecodedGpuFrame has null luma or chroma device pointer".to_owned(),
        ));
    }
    check_nonzero_dims("DecodedGpuFrame", frame.width, frame.height)?;
    match frame.format {
        PixelFormat::Nv12 => Ok(0),
        PixelFormat::P016 => Ok(1),
        other => Err(CudaError::InvalidArgument(format!(
            "expected NV12 or P016 planar frame, got {other:?}"
        ))),
    }
}

#[inline]
fn check_ptr(label: &str, ptr: CuDevicePtr) -> Result<()> {
    if ptr.is_null() {
        return Err(CudaError::InvalidArgument(format!(
            "{label} device pointer is null"
        )));
    }
    Ok(())
}

/// High-level GPU wrapper around all compiled `kernels/video_ops.cu` kernels.
pub struct VideoCudaKernels {
    ctx: CudaContext,
    _module: CudaModule,
    ptx_info: CompiledPtx,
    vl_weights_buf: CudaBuffer,
    fn_nv12_to_nchw_f32: CudaFunction,
    fn_nv12_to_nchw_f16: CudaFunction,
    fn_p016_to_nchw_f32: CudaFunction,
    fn_p016_to_nchw_f16: CudaFunction,
    fn_nchw_f32_to_rgba8: CudaFunction,
    fn_nchw_f16_to_rgba8: CudaFunction,
    fn_nv12_to_rgba8: CudaFunction,
    fn_p016_to_rgba8: CudaFunction,
    fn_compare_split_f32: CudaFunction,
    fn_compare_split_f16: CudaFunction,
    fn_compare_split_rgba8: CudaFunction,
    fn_compare_overlay_decoded: CudaFunction,
    fn_anime_sharpen_2x: CudaFunction,
    fn_frame_diff_reduce: CudaFunction,
    fn_tensor_mismatch: CudaFunction,
    fn_fi_history: CudaFunction,
    fn_fi_mask: CudaFunction,
    fn_fi_restore: CudaFunction,
    fn_fi_contour: CudaFunction,
    fn_fi_ink_match: CudaFunction,
    fn_fi_occlusion_clean: CudaFunction,
    fn_sr_changed_bounds: CudaFunction,
    fn_nchw_resize_sharpen: CudaFunction,
    fn_nchw_native_sharpen: CudaFunction,
    fn_nchw_downsample: CudaFunction,
    fn_nchw_blend_lerp: CudaFunction,
    fn_nchw_condition: CudaFunction,
    fn_a4k_yuv_clamp_f16: CudaFunction,
    fn_a4k_nchw_clamp_f16: CudaFunction,
    fn_a4k_deband_f16: CudaFunction,
    fn_a4k_half4_resample_f16: CudaFunction,
    fn_a4k_fast_restore_f16: CudaFunction,
    fn_a4k_bilateral_mean_f16: CudaFunction,
    fn_a4k_cnn_layer0_f16: CudaFunction,
    fn_a4k_cnn_hidden_f16: CudaFunction,
    fn_a4k_cnn_restore_out_f16: CudaFunction,
    fn_a4k_cnn_upscale_x2_rgba8: CudaFunction,
    fn_a4k_cnn_upscale_x2_f16: CudaFunction,
    fn_a4k_cnn_vl_layer0_f16: CudaFunction,
    fn_a4k_cnn_vl_hidden_f16: CudaFunction,
    fn_vl_reference: CudaFunction,
    fn_a4k_cnn_vl_restore_out_f16: CudaFunction,
    fn_a4k_cnn_vl_upscale_x2_rgba8: CudaFunction,
    fn_a4k_cnn_vl_upscale_x2_f16: CudaFunction,
    fn_a4k_half4_upscale_rgba8: CudaFunction,
}

impl VideoCudaKernels {
    /// Compiles (or loads cached PTX for) `kernels/video_ops.cu` targeting `ctx.device().compute_arch()`.
    pub fn compile(ctx: &CudaContext) -> Result<Self> {
        Self::compile_with_vl_mma(ctx, true)
    }

    /// Select the scalar reference for parity tests, or Tensor Cores on Ampere and newer.
    pub fn compile_with_vl_mma(ctx: &CudaContext, enable: bool) -> Result<Self> {
        let (module, ptx_info) = compile_and_load_module(ctx, "video_ops.cu", VIDEO_OPS_CU)?;
        let vl_weights_bytes = std::mem::size_of_val(&A4K_VL_WEIGHTS);
        let vl_weights_buf = CudaBuffer::alloc(ctx, vl_weights_bytes)?;
        vl_weights_buf.upload_sync(bytemuck::cast_slice(&A4K_VL_WEIGHTS))?;
        Ok(Self {
            vl_weights_buf,
            fn_nv12_to_nchw_f32: module.get_function("nv12_to_nchw_f32")?,
            fn_nv12_to_nchw_f16: module.get_function("nv12_to_nchw_f16")?,
            fn_p016_to_nchw_f32: module.get_function("p016_to_nchw_f32")?,
            fn_p016_to_nchw_f16: module.get_function("p016_to_nchw_f16")?,
            fn_nchw_f32_to_rgba8: module.get_function("nchw_f32_to_rgba8")?,
            fn_nchw_f16_to_rgba8: module.get_function("nchw_f16_to_rgba8")?,
            fn_nv12_to_rgba8: module.get_function("nv12_to_rgba8")?,
            fn_p016_to_rgba8: module.get_function("p016_to_rgba8")?,
            fn_compare_split_f32: module.get_function("compare_split_nchw_f32_rgba8")?,
            fn_compare_split_f16: module.get_function("compare_split_nchw_f16_rgba8")?,
            fn_compare_split_rgba8: module.get_function("compare_split_rgba8")?,
            fn_compare_overlay_decoded: module.get_function("compare_overlay_decoded_to_rgba8")?,
            fn_anime_sharpen_2x: module.get_function("cuda_anime_sharpen_2x_rgba8")?,
            fn_frame_diff_reduce: module.get_function("gpu_frame_diff_reduce")?,
            fn_tensor_mismatch: module.get_function("gpu_tensor_mismatch")?,
            fn_fi_history: module.get_function("fi_native_history")?,
            fn_fi_mask: module.get_function("fi_detail_mask")?,
            fn_fi_restore: module.get_function("fi_restore_details")?,
            fn_fi_contour: module.get_function("fi_contour_aa")?,
            fn_fi_ink_match: module.get_function("fi_ink_match")?,
            fn_fi_occlusion_clean: module.get_function("fi_occlusion_clean")?,
            fn_sr_changed_bounds: module.get_function("sr_changed_bounds")?,
            fn_nchw_resize_sharpen: module.get_function("nchw_resize_sharpen_rgba8")?,
            fn_nchw_native_sharpen: module.get_function("nchw_native_sharpen_rgba8")?,
            fn_nchw_downsample: module.get_function("nchw_downsample_rgba8")?,
            fn_nchw_blend_lerp: module.get_function("nchw_blend_lerp")?,
            fn_nchw_condition: module.get_function("nchw_condition")?,
            fn_a4k_yuv_clamp_f16: module.get_function("a4k_yuv_clamp_highlights_f16")?,
            fn_a4k_nchw_clamp_f16: module.get_function("a4k_nchw_clamp_highlights_f16")?,
            fn_a4k_deband_f16: module.get_function("a4k_deband_f16")?,
            fn_a4k_half4_resample_f16: module.get_function("a4k_half4_resample_f16")?,
            fn_a4k_fast_restore_f16: module.get_function("a4k_fast_perceptual_restore_f16")?,
            fn_a4k_bilateral_mean_f16: module.get_function("a4k_bilateral_mean_5x5_f16")?,
            fn_a4k_cnn_layer0_f16: module.get_function("a4k_cnn_layer0_f16")?,
            fn_a4k_cnn_hidden_f16: module.get_function("a4k_cnn_hidden_f16")?,
            fn_a4k_cnn_restore_out_f16: module.get_function("a4k_cnn_restore_out_f16")?,
            fn_a4k_cnn_upscale_x2_rgba8: module.get_function("a4k_cnn_upscale_x2_to_rgba8")?,
            fn_a4k_cnn_upscale_x2_f16: module.get_function("a4k_cnn_upscale_x2_to_f16")?,
            fn_a4k_cnn_vl_layer0_f16: module.get_function("a4k_cnn_vl_layer0_f16")?,
            fn_vl_reference: module.get_function("a4k_cnn_vl_hidden_f16")?,
            fn_a4k_cnn_vl_hidden_f16: module.get_function(
                if enable && ctx.device().compute_capability().0 >= 8 {
                    "a4k_cnn_vl_hidden_mma"
                } else {
                    "a4k_cnn_vl_hidden_f16"
                }
            )?,
            fn_a4k_cnn_vl_restore_out_f16: module.get_function("a4k_cnn_vl_restore_out_f16")?,
            fn_a4k_cnn_vl_upscale_x2_rgba8: module.get_function("a4k_cnn_vl_upscale_x2_to_rgba8")?,
            fn_a4k_cnn_vl_upscale_x2_f16: module.get_function("a4k_cnn_vl_upscale_x2_to_f16")?,
            fn_a4k_half4_upscale_rgba8: module.get_function("a4k_half4_upscale_rgba8")?,
            ctx: ctx.clone(),
            _module: module,
            ptx_info,
        })
    }

    #[inline]
    pub fn context(&self) -> &CudaContext {
        &self.ctx
    }

    #[inline]
    pub fn ptx_info(&self) -> &CompiledPtx {
        &self.ptx_info
    }

    pub fn create_timer(&self) -> Result<CudaTimer> {
        self.ctx.create_timer()
    }

    /// Converts a `DecodedGpuFrame` (`Nv12` or `P016`) to `[1, 3, dst_h, dst_w]` `Fp16` or `Fp32` NCHW tensor (`0.0..1.0`).
    ///
    /// - If `content_w != frame.width || content_h != frame.height`, bilinear-resizes to `(content_w, content_h)`.
    /// - If `dst_w > content_w || dst_h > content_h` (e.g. 16px alignment padding), clamps edge pixels cleanly.
    #[allow(clippy::too_many_arguments)]
    pub fn decoded_to_nchw(
        &self,
        frame: &DecodedGpuFrame,
        dst_nchw: CuDevicePtr,
        dtype: TensorDtype,
        dst_w: u32,
        dst_h: u32,
        content_w: u32,
        content_h: u32,
        order: ChannelOrder,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let is_p016 = check_frame_pointers(frame)?;
        let func = match (is_p016, dtype) {
            (0, TensorDtype::Fp32) => &self.fn_nv12_to_nchw_f32,
            (0, TensorDtype::Fp16) => &self.fn_nv12_to_nchw_f16,
            (_, TensorDtype::Fp32) => &self.fn_p016_to_nchw_f32,
            (_, TensorDtype::Fp16) => &self.fn_p016_to_nchw_f16,
        };
        let pitch = u32::try_from(frame.pitch).map_err(|_| {
            CudaError::InvalidArgument(format!("frame pitch {} exceeds u32", frame.pitch))
        })?;
        self.launch_yuv_to_nchw(
            func,
            CuDevicePtr(frame.luma_ptr),
            CuDevicePtr(frame.chroma_ptr),
            pitch,
            pitch,
            frame.width,
            frame.height,
            dst_nchw,
            dst_w,
            dst_h,
            content_w,
            content_h,
            frame.color,
            order,
            stream,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn nv12_to_nchw_f32(
        &self,
        y_ptr: CuDevicePtr,
        uv_ptr: CuDevicePtr,
        y_pitch: u32,
        uv_pitch: u32,
        src_w: u32,
        src_h: u32,
        dst_nchw: CuDevicePtr,
        dst_w: u32,
        dst_h: u32,
        content_w: u32,
        content_h: u32,
        color: ColorMatrix,
        order: ChannelOrder,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_yuv_to_nchw(
            &self.fn_nv12_to_nchw_f32,
            y_ptr,
            uv_ptr,
            y_pitch,
            uv_pitch,
            src_w,
            src_h,
            dst_nchw,
            dst_w,
            dst_h,
            content_w,
            content_h,
            color,
            order,
            stream,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn nv12_to_nchw_f16(
        &self,
        y_ptr: CuDevicePtr,
        uv_ptr: CuDevicePtr,
        y_pitch: u32,
        uv_pitch: u32,
        src_w: u32,
        src_h: u32,
        dst_nchw: CuDevicePtr,
        dst_w: u32,
        dst_h: u32,
        content_w: u32,
        content_h: u32,
        color: ColorMatrix,
        order: ChannelOrder,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_yuv_to_nchw(
            &self.fn_nv12_to_nchw_f16,
            y_ptr,
            uv_ptr,
            y_pitch,
            uv_pitch,
            src_w,
            src_h,
            dst_nchw,
            dst_w,
            dst_h,
            content_w,
            content_h,
            color,
            order,
            stream,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn p016_to_nchw_f32(
        &self,
        y_ptr: CuDevicePtr,
        uv_ptr: CuDevicePtr,
        y_pitch: u32,
        uv_pitch: u32,
        src_w: u32,
        src_h: u32,
        dst_nchw: CuDevicePtr,
        dst_w: u32,
        dst_h: u32,
        content_w: u32,
        content_h: u32,
        color: ColorMatrix,
        order: ChannelOrder,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_yuv_to_nchw(
            &self.fn_p016_to_nchw_f32,
            y_ptr,
            uv_ptr,
            y_pitch,
            uv_pitch,
            src_w,
            src_h,
            dst_nchw,
            dst_w,
            dst_h,
            content_w,
            content_h,
            color,
            order,
            stream,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn p016_to_nchw_f16(
        &self,
        y_ptr: CuDevicePtr,
        uv_ptr: CuDevicePtr,
        y_pitch: u32,
        uv_pitch: u32,
        src_w: u32,
        src_h: u32,
        dst_nchw: CuDevicePtr,
        dst_w: u32,
        dst_h: u32,
        content_w: u32,
        content_h: u32,
        color: ColorMatrix,
        order: ChannelOrder,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_yuv_to_nchw(
            &self.fn_p016_to_nchw_f16,
            y_ptr,
            uv_ptr,
            y_pitch,
            uv_pitch,
            src_w,
            src_h,
            dst_nchw,
            dst_w,
            dst_h,
            content_w,
            content_h,
            color,
            order,
            stream,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_yuv_to_nchw(
        &self,
        func: &CudaFunction,
        y_ptr: CuDevicePtr,
        uv_ptr: CuDevicePtr,
        mut y_pitch: u32,
        mut uv_pitch: u32,
        mut src_w: u32,
        mut src_h: u32,
        dst_nchw: CuDevicePtr,
        mut dst_w: u32,
        mut dst_h: u32,
        mut content_w: u32,
        mut content_h: u32,
        color: ColorMatrix,
        order: ChannelOrder,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("y_plane", y_ptr)?;
        check_ptr("uv_plane", uv_ptr)?;
        check_ptr("dst_nchw", dst_nchw)?;
        check_nonzero_dims("src", src_w, src_h)?;
        check_nonzero_dims("dst", dst_w, dst_h)?;
        check_nonzero_dims("content", content_w, content_h)?;
        if content_w > dst_w || content_h > dst_h {
            return Err(CudaError::InvalidArgument(format!(
                "content dims ({content_w}x{content_h}) exceed dst tensor dims ({dst_w}x{dst_h})"
            )));
        }

        let mut y_addr = y_ptr.0;
        let mut uv_addr = uv_ptr.0;
        let mut dst_addr = dst_nchw.0;
        let mut color_id = color_matrix_id(color);
        let mut bgr_flag = order.as_bgr_flag();

        let mut params: [*mut c_void; 13] = [
            &mut y_addr as *mut u64 as *mut c_void,
            &mut uv_addr as *mut u64 as *mut c_void,
            &mut y_pitch as *mut u32 as *mut c_void,
            &mut uv_pitch as *mut u32 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut dst_addr as *mut u64 as *mut c_void,
            &mut dst_w as *mut u32 as *mut c_void,
            &mut dst_h as *mut u32 as *mut c_void,
            &mut content_w as *mut u32 as *mut c_void,
            &mut content_h as *mut u32 as *mut c_void,
            &mut color_id as *mut i32 as *mut c_void,
            &mut bgr_flag as *mut i32 as *mut c_void,
        ];

        unsafe {
            func.launch(
                grid_vec_px(dst_w, dst_h, 2),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Converts an NCHW `[1, 3, src_h, src_w]` (`Fp16` or `Fp32`) tensor to packed `RGBA8`,
    /// cropping back to `(out_w, out_h)` if the tensor was alignment-padded.
    #[allow(clippy::too_many_arguments)]
    pub fn nchw_to_rgba8(
        &self,
        src_nchw: CuDevicePtr,
        dtype: TensorDtype,
        mut src_w: u32,
        mut src_h: u32,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut out_w: u32,
        mut out_h: u32,
        order: ChannelOrder,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("src_nchw", src_nchw)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("src_nchw", src_w, src_h)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if out_w > src_w || out_h > src_h {
            return Err(CudaError::InvalidArgument(format!(
                "crop out ({out_w}x{out_h}) exceeds NCHW tensor dims ({src_w}x{src_h})"
            )));
        }
        if dst_pitch < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "dst_pitch ({dst_pitch}) < out_w * 4 ({})",
                out_w * 4
            )));
        }

        let func = match dtype {
            TensorDtype::Fp32 => &self.fn_nchw_f32_to_rgba8,
            TensorDtype::Fp16 => &self.fn_nchw_f16_to_rgba8,
        };
        let mut src_addr = src_nchw.0;
        let mut dst_addr = dst_rgba.0;
        let mut bgr_flag = order.as_bgr_flag();

        let mut params: [*mut c_void; 8] = [
            &mut src_addr as *mut u64 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut dst_addr as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
            &mut bgr_flag as *mut i32 as *mut c_void,
        ];

        unsafe {
            func.launch(
                grid_vec_px(out_w, out_h, 4),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Direct zero-AI conversion from `DecodedGpuFrame` (`Nv12` or `P016`) to packed `RGBA8`.
    pub fn decoded_to_rgba8(
        &self,
        frame: &DecodedGpuFrame,
        dst_rgba: CuDevicePtr,
        dst_pitch: u32,
        out_w: u32,
        out_h: u32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let is_p016 = check_frame_pointers(frame)?;
        let pitch = u32::try_from(frame.pitch).map_err(|_| {
            CudaError::InvalidArgument(format!("frame pitch {} exceeds u32", frame.pitch))
        })?;
        let func = if is_p016 == 0 {
            &self.fn_nv12_to_rgba8
        } else {
            &self.fn_p016_to_rgba8
        };
        self.launch_yuv_to_rgba8(
            func,
            CuDevicePtr(frame.luma_ptr),
            CuDevicePtr(frame.chroma_ptr),
            pitch,
            pitch,
            frame.width,
            frame.height,
            dst_rgba,
            dst_pitch,
            out_w,
            out_h,
            frame.color,
            stream,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn nv12_to_rgba8(
        &self,
        y_ptr: CuDevicePtr,
        uv_ptr: CuDevicePtr,
        y_pitch: u32,
        uv_pitch: u32,
        src_w: u32,
        src_h: u32,
        dst_rgba: CuDevicePtr,
        dst_pitch: u32,
        out_w: u32,
        out_h: u32,
        color: ColorMatrix,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_yuv_to_rgba8(
            &self.fn_nv12_to_rgba8,
            y_ptr,
            uv_ptr,
            y_pitch,
            uv_pitch,
            src_w,
            src_h,
            dst_rgba,
            dst_pitch,
            out_w,
            out_h,
            color,
            stream,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn p016_to_rgba8(
        &self,
        y_ptr: CuDevicePtr,
        uv_ptr: CuDevicePtr,
        y_pitch: u32,
        uv_pitch: u32,
        src_w: u32,
        src_h: u32,
        dst_rgba: CuDevicePtr,
        dst_pitch: u32,
        out_w: u32,
        out_h: u32,
        color: ColorMatrix,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_yuv_to_rgba8(
            &self.fn_p016_to_rgba8,
            y_ptr,
            uv_ptr,
            y_pitch,
            uv_pitch,
            src_w,
            src_h,
            dst_rgba,
            dst_pitch,
            out_w,
            out_h,
            color,
            stream,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_yuv_to_rgba8(
        &self,
        func: &CudaFunction,
        y_ptr: CuDevicePtr,
        uv_ptr: CuDevicePtr,
        mut y_pitch: u32,
        mut uv_pitch: u32,
        mut src_w: u32,
        mut src_h: u32,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut out_w: u32,
        mut out_h: u32,
        color: ColorMatrix,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("y_plane", y_ptr)?;
        check_ptr("uv_plane", uv_ptr)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("src", src_w, src_h)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if dst_pitch < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "dst_pitch ({dst_pitch}) < out_w * 4 ({})",
                out_w * 4
            )));
        }

        let mut y_addr = y_ptr.0;
        let mut uv_addr = uv_ptr.0;
        let mut dst_addr = dst_rgba.0;
        let mut color_id = color_matrix_id(color);

        let mut params: [*mut c_void; 11] = [
            &mut y_addr as *mut u64 as *mut c_void,
            &mut uv_addr as *mut u64 as *mut c_void,
            &mut y_pitch as *mut u32 as *mut c_void,
            &mut uv_pitch as *mut u32 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut dst_addr as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
            &mut color_id as *mut i32 as *mut c_void,
        ];

        unsafe {
            func.launch(
                grid_vec_px(out_w, out_h, 2),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Renders a GPU split-screen comparison into packed `RGBA8`:
    /// - Left of `split_x` (`dx < split_x`): enhanced NCHW tensor (`Fp16`/`Fp32`) cropped to `(out_w, out_h)`
    /// - Right of `split_x` (`dx >= split_x`): original `DecodedGpuFrame` (`Nv12`/`P016`) sampled to `(out_w, out_h)`
    /// - Crisp 2px pure white divider at `[split_x - 1, split_x]` when `0 < split_x < out_w`.
    #[allow(clippy::too_many_arguments)]
    pub fn compare_split_nchw_to_rgba8(
        &self,
        original: &DecodedGpuFrame,
        enhanced_nchw: CuDevicePtr,
        dtype: TensorDtype,
        mut tensor_w: u32,
        mut tensor_h: u32,
        order: ChannelOrder,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut out_w: u32,
        mut out_h: u32,
        mut split_x: u32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut is_p016 = check_frame_pointers(original)?;
        check_ptr("enhanced_nchw", enhanced_nchw)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("tensor", tensor_w, tensor_h)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if out_w > tensor_w || out_h > tensor_h {
            return Err(CudaError::InvalidArgument(format!(
                "out ({out_w}x{out_h}) exceeds enhanced tensor dims ({tensor_w}x{tensor_h})"
            )));
        }
        if dst_pitch < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "dst_pitch ({dst_pitch}) < out_w * 4 ({})",
                out_w * 4
            )));
        }
        let pitch = u32::try_from(original.pitch).map_err(|_| {
            CudaError::InvalidArgument(format!("frame pitch {} exceeds u32", original.pitch))
        })?;

        let func = match dtype {
            TensorDtype::Fp32 => &self.fn_compare_split_f32,
            TensorDtype::Fp16 => &self.fn_compare_split_f16,
        };

        let mut y_addr = original.luma_ptr;
        let mut uv_addr = original.chroma_ptr;
        let mut y_pitch = pitch;
        let mut uv_pitch = pitch;
        let mut src_w = original.width;
        let mut src_h = original.height;
        let mut color_id = color_matrix_id(original.color);
        let mut enh_addr = enhanced_nchw.0;
        let mut bgr_flag = order.as_bgr_flag();
        let mut dst_addr = dst_rgba.0;

        let mut params: [*mut c_void; 17] = [
            &mut y_addr as *mut u64 as *mut c_void,
            &mut uv_addr as *mut u64 as *mut c_void,
            &mut y_pitch as *mut u32 as *mut c_void,
            &mut uv_pitch as *mut u32 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut is_p016 as *mut i32 as *mut c_void,
            &mut color_id as *mut i32 as *mut c_void,
            &mut enh_addr as *mut u64 as *mut c_void,
            &mut tensor_w as *mut u32 as *mut c_void,
            &mut tensor_h as *mut u32 as *mut c_void,
            &mut bgr_flag as *mut i32 as *mut c_void,
            &mut dst_addr as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
            &mut split_x as *mut u32 as *mut c_void,
        ];

        unsafe {
            func.launch(
                grid_2d(out_w, out_h),
                [BLOCK_X, BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compare_split_by_ratio(
        &self,
        original: &DecodedGpuFrame,
        enhanced_nchw: CuDevicePtr,
        dtype: TensorDtype,
        tensor_w: u32,
        tensor_h: u32,
        order: ChannelOrder,
        dst_rgba: CuDevicePtr,
        dst_pitch: u32,
        out_w: u32,
        out_h: u32,
        split_ratio: f32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let clamped = split_ratio.clamp(0.0, 1.0);
        let split_x = ((out_w as f32) * clamped).round() as u32;
        self.compare_split_nchw_to_rgba8(
            original,
            enhanced_nchw,
            dtype,
            tensor_w,
            tensor_h,
            order,
            dst_rgba,
            dst_pitch,
            out_w,
            out_h,
            split_x,
            stream,
        )
    }

    /// Built-in 2x anime restoration directly from `DecodedGpuFrame` (`Nv12`/`P016`) to `RGBA8`:
    /// Catmull-Rom 4x4 bicubic + anti-ringing + adaptive luminance sharpening & line darkening.
    #[allow(clippy::too_many_arguments)]
    pub fn anime_sharpen_2x_rgba8(
        &self,
        frame: &DecodedGpuFrame,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut out_w: u32,
        mut out_h: u32,
        mut config: AnimeSharpenConfig,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut is_p016 = check_frame_pointers(frame)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if dst_pitch < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "dst_pitch ({dst_pitch}) < out_w * 4 ({})",
                out_w * 4
            )));
        }
        let pitch = u32::try_from(frame.pitch).map_err(|_| {
            CudaError::InvalidArgument(format!("frame pitch {} exceeds u32", frame.pitch))
        })?;

        let mut y_addr = frame.luma_ptr;
        let mut uv_addr = frame.chroma_ptr;
        let mut y_pitch = pitch;
        let mut uv_pitch = pitch;
        let mut src_w = frame.width;
        let mut src_h = frame.height;
        let mut color_id = color_matrix_id(frame.color);
        let mut dst_addr = dst_rgba.0;

        let mut params: [*mut c_void; 14] = [
            &mut y_addr as *mut u64 as *mut c_void,
            &mut uv_addr as *mut u64 as *mut c_void,
            &mut y_pitch as *mut u32 as *mut c_void,
            &mut uv_pitch as *mut u32 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut is_p016 as *mut i32 as *mut c_void,
            &mut color_id as *mut i32 as *mut c_void,
            &mut dst_addr as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
            &mut config.sharpen_strength as *mut f32 as *mut c_void,
            &mut config.line_darken as *mut f32 as *mut c_void,
        ];

        unsafe {
            self.fn_anime_sharpen_2x.launch(
                grid_2d(out_w, out_h),
                [BLOCK_X, BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Launches parallel block reduction comparing two NCHW tensors (`tensor_a` vs `tensor_b`, `num_elements` elements)
    /// into a 16-byte device scratch buffer (`[max_abs_u32, _pad, sum_abs_u64]`).
    pub fn frame_diff_reduce_async(
        &self,
        tensor_a: CuDevicePtr,
        tensor_b: CuDevicePtr,
        mut num_elements: u32,
        dtype: TensorDtype,
        out_stats_16b: &CudaBuffer,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("tensor_a", tensor_a)?;
        check_ptr("tensor_b", tensor_b)?;
        if out_stats_16b.size_bytes() < std::mem::size_of::<GpuFrameDiffRaw>() {
            return Err(CudaError::InvalidArgument(format!(
                "out_stats_16b must be at least 16 bytes, got {}",
                out_stats_16b.size_bytes()
            )));
        }
        out_stats_16b.memset_u8_async(0, stream)?;
        if num_elements == 0 {
            return Ok(());
        }

        let mut a_addr = tensor_a.0;
        let mut b_addr = tensor_b.0;
        let mut is_f16 = match dtype {
            TensorDtype::Fp32 => 0i32,
            TensorDtype::Fp16 => 1i32,
        };
        let mut out_addr = out_stats_16b.raw_ptr();

        // Each thread processes ~8 elements in grid-stride loop; cap grid at 1024 blocks for microsecond atomics.
        let blocks = num_elements.div_ceil(REDUCE_BLOCK * 8).clamp(1, 1024);

        let mut params: [*mut c_void; 5] = [
            &mut a_addr as *mut u64 as *mut c_void,
            &mut b_addr as *mut u64 as *mut c_void,
            &mut num_elements as *mut u32 as *mut c_void,
            &mut is_f16 as *mut i32 as *mut c_void,
            &mut out_addr as *mut u64 as *mut c_void,
        ];

        unsafe {
            self.fn_frame_diff_reduce.launch(
                [blocks, 1, 1],
                [REDUCE_BLOCK, 1, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Bounds of changed FP16 NCHW tiles, [left, top, right, bottom), or None for identical frames.
    pub fn sr_changed_bounds(
        &self, a: &CudaBuffer, b: &CudaBuffer, width: u32, height: u32,
        scratch: &CudaBuffer, stream: &CudaStream,
    ) -> Result<Option<[u32; 4]>> {
        self.sr_changed_bounds_tol(a, b, width, height, 0, scratch, stream)
    }

    /// Bounds of changed FP16 NCHW tiles with optional 8-bit channel tolerance (0 = exact bitwise).
    pub fn sr_changed_bounds_tol(
        &self, a: &CudaBuffer, b: &CudaBuffer, width: u32, height: u32, tol_levels: u32,
        scratch: &CudaBuffer, stream: &CudaStream,
    ) -> Result<Option<[u32; 4]>> {
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || pixels > u64::from(u32::MAX) / 3
            || a.size_bytes().min(b.size_bytes()) < pixels as usize * 6 || scratch.size_bytes() < 16
        {
            return Err(CudaError::InvalidArgument("invalid SR bounds buffers".into()));
        }
        self.sr_changed_bounds_ptrs(a.ptr(), b.ptr(), width, height, tol_levels, scratch, stream)
    }

    /// Pointer variant of [`sr_changed_bounds_tol`]. Caller guarantees both tensors hold at least
    /// `3 * width * height * 2` bytes of planar FP16 data.
    pub fn sr_changed_bounds_ptrs(
        &self, a: CuDevicePtr, b: CuDevicePtr, mut width: u32, mut height: u32, mut tol_levels: u32,
        scratch: &CudaBuffer, stream: &CudaStream,
    ) -> Result<Option<[u32; 4]>> {
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || pixels > u64::from(u32::MAX) / 3
            || a.is_null() || b.is_null() || scratch.size_bytes() < 16
        {
            return Err(CudaError::InvalidArgument("invalid SR bounds buffers".into()));
        }
        let mut left = a.0;
        let mut right = b.0;
        let mut output = scratch.raw_ptr();
        let mut args = [
            std::ptr::from_mut(&mut left).cast(), std::ptr::from_mut(&mut right).cast(),
            std::ptr::from_mut(&mut width).cast(), std::ptr::from_mut(&mut height).cast(),
            std::ptr::from_mut(&mut tol_levels).cast(),
            std::ptr::from_mut(&mut output).cast(),
        ];
        scratch.memset_u8_async(0, stream.handle())?;
        unsafe {
            self.fn_sr_changed_bounds.launch(
                [width.div_ceil(16), height.div_ceil(16), 1], [16, 16, 1], 0, stream.handle(), &mut args,
            )?;
        }
        let mut rect = [0u32; 4];
        scratch.download_async(bytemuck::bytes_of_mut(&mut rect), stream.handle())?;
        stream.synchronize()?;
        let [x, y, r, b] = rect;
        Ok((r != 0).then(|| [width - x, height - y, r.min(width), b.min(height)]))
    }

    /// An unaligned or incomplete input is never a cache hit.
    pub fn tensors_identical(
        &self,
        a: &CudaBuffer,
        b: &CudaBuffer,
        bytes: usize,
        scratch: &CudaBuffer,
        stream: &CudaStream,
    ) -> Result<bool> {
        if bytes > a.size_bytes() || bytes > b.size_bytes() {
            return Ok(false);
        }
        self.tensors_identical_ptrs(a.ptr(), b.ptr(), bytes, scratch, stream)
    }

    /// Pointer variant of [`tensors_identical`]. Caller guarantees both pointers cover `bytes`.
    pub fn tensors_identical_ptrs(
        &self,
        a: CuDevicePtr,
        b: CuDevicePtr,
        bytes: usize,
        scratch: &CudaBuffer,
        stream: &CudaStream,
    ) -> Result<bool> {
        if bytes == 0 || bytes % 16 != 0 || a.is_null() || b.is_null()
            || bytes / 16 > u32::MAX as usize || scratch.size_bytes() < 4
            || (a.0 | b.0) & 15 != 0
        {
            return Ok(false);
        }
        let mut left = a.0;
        let mut right = b.0;
        let mut vectors = (bytes / 16) as u32;
        let mut flag = scratch.raw_ptr();
        let mut params = [
            &mut left as *mut u64 as *mut c_void,
            &mut right as *mut u64 as *mut c_void,
            &mut vectors as *mut u32 as *mut c_void,
            &mut flag as *mut u64 as *mut c_void,
        ];
        scratch.memset_u8_async(0, stream.handle())?;
        unsafe {
            self.fn_tensor_mismatch.launch(
                [vectors.div_ceil(256).min(512), 1, 1], [256, 1, 1], 0,
                stream.handle(), &mut params,
            )?;
        }
        let mut result = [0u8; 4];
        scratch.download_async(&mut result, stream.handle())?;
        stream.synchronize()?;
        Ok(result == [0; 4])
    }

    /// Synchronizes `stream`, downloads the 16-byte reduction output, and evaluates `FrameDiffStats`.
    pub fn read_frame_diff_stats(
        &self,
        out_stats_16b: &CudaBuffer,
        num_elements: u32,
        thresholds: FrameDiffThresholds,
        stream: CuStreamHandle,
    ) -> Result<FrameDiffStats> {
        let mut raw = GpuFrameDiffRaw::zeroed();
        self.ctx
            .copy_dtoh_raw(bytemuck::bytes_of_mut(&mut raw), out_stats_16b.ptr(), stream)?;
        self.ctx.inner().ensure_current()?;
        let rc = unsafe { (self.ctx.driver().api.cu_stream_synchronize)(stream.as_ptr()) };
        self.ctx.driver().check(rc, "cuStreamSynchronize")?;

        let mean_diff = if num_elements == 0 {
            0.0
        } else {
            (raw.sum_abs_u64 as f64 / num_elements as f64) as f32
        };
        let is_duplicate =
            raw.max_abs_u32 <= thresholds.dup_max_diff && mean_diff <= thresholds.dup_mean_diff;
        let is_scene_cut = mean_diff >= thresholds.scene_cut_mean_diff
            && raw.max_abs_u32 >= thresholds.scene_cut_max_diff;

        Ok(FrameDiffStats {
            max_diff: raw.max_abs_u32,
            mean_diff,
            is_duplicate,
            is_scene_cut,
        })
    }

    /// Convenience synchronous wrapper running `frame_diff_reduce_async` + `read_frame_diff_stats`.
    pub fn compute_frame_diff(
        &self,
        tensor_a: CuDevicePtr,
        tensor_b: CuDevicePtr,
        num_elements: u32,
        dtype: TensorDtype,
        scratch_16b: &CudaBuffer,
        thresholds: FrameDiffThresholds,
        stream: CuStreamHandle,
    ) -> Result<FrameDiffStats> {
        self.frame_diff_reduce_async(tensor_a, tensor_b, num_elements, dtype, scratch_16b, stream)?;
        self.read_frame_diff_stats(scratch_16b, num_elements, thresholds, stream)
    }

    /// Resizes an NCHW `[1, 3, tensor_h, tensor_w]` tensor (active area `content_w x content_h`)
    /// to packed `RGBA8` (`out_w x out_h`) via Catmull-Rom 4x4 bicubic + optional anime sharpen.
    #[allow(clippy::too_many_arguments)]
    pub fn nchw_resize_sharpen_to_rgba8(
        &self,
        src_nchw: CuDevicePtr,
        dtype: TensorDtype,
        mut tensor_w: u32,
        mut tensor_h: u32,
        mut content_w: u32,
        mut content_h: u32,
        order: ChannelOrder,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut out_w: u32,
        mut out_h: u32,
        cfg: AnimeSharpenConfig,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("src_nchw", src_nchw)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("tensor", tensor_w, tensor_h)?;
        check_nonzero_dims("content", content_w, content_h)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if content_w > tensor_w || content_h > tensor_h {
            return Err(CudaError::InvalidArgument(format!(
                "content ({content_w}x{content_h}) exceeds tensor ({tensor_w}x{tensor_h})"
            )));
        }
        if dst_pitch < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "dst_pitch ({dst_pitch}) < out_w * 4 ({})",
                out_w * 4
            )));
        }

        let mut src_addr = src_nchw.0;
        let mut is_f16 = match dtype {
            TensorDtype::Fp32 => 0i32,
            TensorDtype::Fp16 => 1i32,
        };
        let mut is_bgr = order.as_bgr_flag();
        let mut dst_addr = dst_rgba.0;
        let mut sharpen = cfg.sharpen_strength.max(0.0);
        let mut darken = cfg.line_darken.max(0.0);

        let mut params: [*mut c_void; 13] = [
            &mut src_addr as *mut u64 as *mut c_void,
            &mut is_f16 as *mut i32 as *mut c_void,
            &mut tensor_w as *mut u32 as *mut c_void,
            &mut tensor_h as *mut u32 as *mut c_void,
            &mut content_w as *mut u32 as *mut c_void,
            &mut content_h as *mut u32 as *mut c_void,
            &mut is_bgr as *mut i32 as *mut c_void,
            &mut dst_addr as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
            &mut sharpen as *mut f32 as *mut c_void,
            &mut darken as *mut f32 as *mut c_void,
        ];

        let kernel = if content_w == out_w && content_h == out_h
            && (sharpen > 1e-5 || darken > 1e-5)
        {
            &self.fn_nchw_native_sharpen
        } else if 2 * u64::from(content_w) == 3 * u64::from(out_w)
            && 2 * u64::from(content_h) == 3 * u64::from(out_h)
        {
            &self.fn_nchw_downsample
        } else {
            &self.fn_nchw_resize_sharpen
        };
        unsafe {
            kernel.launch(
                grid_vec_px(out_w, out_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Blends two same-shaped NCHW GPU tensors (`out = (1 - alpha) * a + alpha * b`).
    #[allow(clippy::too_many_arguments)]
    pub fn nchw_blend_lerp(
        &self,
        tensor_a: CuDevicePtr,
        tensor_b: CuDevicePtr,
        tensor_out: CuDevicePtr,
        mut num_elements: u32,
        dtype: TensorDtype,
        mut alpha: f32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("tensor_a", tensor_a)?;
        check_ptr("tensor_b", tensor_b)?;
        check_ptr("tensor_out", tensor_out)?;
        if num_elements == 0 {
            return Ok(());
        }
        alpha = alpha.clamp(0.0, 1.0);
        let mut a_addr = tensor_a.0;
        let mut b_addr = tensor_b.0;
        let mut out_addr = tensor_out.0;
        let mut is_f16 = match dtype {
            TensorDtype::Fp32 => 0i32,
            TensorDtype::Fp16 => 1i32,
        };
        let blocks = num_elements.div_ceil(REDUCE_BLOCK * 4).clamp(1, 2048);

        let mut params: [*mut c_void; 6] = [
            &mut a_addr as *mut u64 as *mut c_void,
            &mut b_addr as *mut u64 as *mut c_void,
            &mut out_addr as *mut u64 as *mut c_void,
            &mut num_elements as *mut u32 as *mut c_void,
            &mut is_f16 as *mut i32 as *mut c_void,
            &mut alpha as *mut f32 as *mut c_void,
        ];

        unsafe {
            self.fn_nchw_blend_lerp.launch(
                [blocks, 1, 1],
                [REDUCE_BLOCK, 1, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Runs GPU SMEM mode-conditioned preprocessing on an NCHW (`Fp16`/`Fp32`) tensor
    /// (`deband`, edge-preserving `bilateral` denoise, `ClampHighlights`, and micro-clarity)
    /// before AI super-resolution inference. `src_nchw` and `dst_nchw` must not alias.
    #[allow(clippy::too_many_arguments)]
    pub fn nchw_condition(
        &self,
        src_nchw: CuDevicePtr,
        dst_nchw: CuDevicePtr,
        dtype: TensorDtype,
        mut tensor_w: u32,
        mut tensor_h: u32,
        mut content_w: u32,
        mut content_h: u32,
        order: ChannelOrder,
        mut deband_strength: f32,
        mut bilateral_strength: f32,
        mut clamp_strength: f32,
        mut sharpen_pre: f32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("src_nchw", src_nchw)?;
        check_ptr("dst_nchw", dst_nchw)?;
        if src_nchw == dst_nchw {
            return Err(CudaError::InvalidArgument(
                "nchw_condition requires non-aliasing src_nchw and dst_nchw".to_owned(),
            ));
        }
        check_nonzero_dims("tensor", tensor_w, tensor_h)?;
        check_nonzero_dims("content", content_w, content_h)?;
        if content_w > tensor_w || content_h > tensor_h {
            return Err(CudaError::InvalidArgument(format!(
                "content ({content_w}x{content_h}) exceeds tensor ({tensor_w}x{tensor_h})"
            )));
        }

        let mut s = src_nchw.0;
        let mut d = dst_nchw.0;
        let mut is_f16 = match dtype {
            TensorDtype::Fp32 => 0i32,
            TensorDtype::Fp16 => 1i32,
        };
        let mut is_bgr = order.as_bgr_flag();
        deband_strength = deband_strength.clamp(0.0, 1.0);
        bilateral_strength = bilateral_strength.clamp(0.0, 1.0);
        clamp_strength = clamp_strength.clamp(0.0, 2.0);
        sharpen_pre = sharpen_pre.clamp(0.0, 1.0);

        let mut params: [*mut c_void; 12] = [
            &mut s as *mut u64 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut is_f16 as *mut i32 as *mut c_void,
            &mut tensor_w as *mut u32 as *mut c_void,
            &mut tensor_h as *mut u32 as *mut c_void,
            &mut content_w as *mut u32 as *mut c_void,
            &mut content_h as *mut u32 as *mut c_void,
            &mut is_bgr as *mut i32 as *mut c_void,
            &mut deband_strength as *mut f32 as *mut c_void,
            &mut bilateral_strength as *mut f32 as *mut c_void,
            &mut clamp_strength as *mut f32 as *mut c_void,
            &mut sharpen_pre as *mut f32 as *mut c_void,
        ];

        unsafe {
            self.fn_nchw_condition.launch(
                grid_vec_px(tensor_w, tensor_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Blends an enhanced `dst_rgba` buffer (kept for `dx < split_x`) with `orig_rgba`
    /// (copied for `dx >= split_x`) and draws a 2px white divider at `[split_x - 1, split_x]`.
    #[allow(clippy::too_many_arguments)]
    pub fn compare_split_rgba8(
        &self,
        orig_rgba: CuDevicePtr,
        dst_rgba: CuDevicePtr,
        mut pitch_bytes: u32,
        mut out_w: u32,
        mut out_h: u32,
        mut split_x: u32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("orig_rgba", orig_rgba)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if pitch_bytes < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "pitch_bytes ({pitch_bytes}) < out_w * 4 ({})",
                out_w * 4
            )));
        }

        let mut orig_addr = orig_rgba.0;
        let mut dst_addr = dst_rgba.0;
        let mut params: [*mut c_void; 6] = [
            &mut orig_addr as *mut u64 as *mut c_void,
            &mut dst_addr as *mut u64 as *mut c_void,
            &mut pitch_bytes as *mut u32 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
            &mut split_x as *mut u32 as *mut c_void,
        ];

        unsafe {
            self.fn_compare_split_rgba8.launch(
                grid_vec_px(out_w, out_h, 4),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compare_split_rgba8_by_ratio(
        &self,
        orig_rgba: CuDevicePtr,
        dst_rgba: CuDevicePtr,
        pitch_bytes: u32,
        out_w: u32,
        out_h: u32,
        split_ratio: f32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let clamped = split_ratio.clamp(0.0, 1.0);
        let split_x = ((out_w as f32) * clamped).round() as u32;
        self.compare_split_rgba8(
            orig_rgba,
            dst_rgba,
            pitch_bytes,
            out_w,
            out_h,
            split_x,
            stream,
        )
    }

    /// Directly overlays original `DecodedGpuFrame` onto the right side (`dx >= split_x`)
    /// of an already-rendered enhanced `dst_rgba` buffer plus a 2px white divider.
    #[allow(clippy::too_many_arguments)]
    pub fn compare_overlay_decoded_to_rgba8(
        &self,
        original: &DecodedGpuFrame,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut out_w: u32,
        mut out_h: u32,
        mut split_x: u32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut is_p016 = check_frame_pointers(original)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if dst_pitch < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "dst_pitch ({dst_pitch}) < out_w * 4 ({})",
                out_w * 4
            )));
        }
        let pitch = u32::try_from(original.pitch).map_err(|_| {
            CudaError::InvalidArgument(format!("frame pitch {} exceeds u32", original.pitch))
        })?;

        let mut y_addr = original.luma_ptr;
        let mut uv_addr = original.chroma_ptr;
        let mut y_pitch = pitch;
        let mut uv_pitch = pitch;
        let mut src_w = original.width;
        let mut src_h = original.height;
        let mut color_id = color_matrix_id(original.color);
        let mut dst_addr = dst_rgba.0;

        let mut params: [*mut c_void; 13] = [
            &mut y_addr as *mut u64 as *mut c_void,
            &mut uv_addr as *mut u64 as *mut c_void,
            &mut y_pitch as *mut u32 as *mut c_void,
            &mut uv_pitch as *mut u32 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut is_p016 as *mut i32 as *mut c_void,
            &mut color_id as *mut i32 as *mut c_void,
            &mut dst_addr as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
            &mut split_x as *mut u32 as *mut c_void,
        ];

        unsafe {
            self.fn_compare_overlay_decoded.launch(
                grid_2d(out_w, out_h),
                [BLOCK_X, BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    /// Runs the NVRTC Anime4K perceptual/CNN pipeline from a `DecodedGpuFrame` (`Nv12`/`P016`)
    /// directly to packed `RGBA8` at `(out_w, out_h)`. Zero host synchronizations.
    #[allow(clippy::too_many_arguments)]
    pub fn anime4k_decoded_to_rgba8(
        &self,
        frame: &DecodedGpuFrame,
        dst_rgba: CuDevicePtr,
        dst_pitch: u32,
        out_w: u32,
        out_h: u32,
        cfg: Anime4kConfig,
        workspace: &mut Anime4kWorkspace,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut is_p016 = check_frame_pointers(frame)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if dst_pitch < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "dst_pitch ({dst_pitch}) < out_w * 4 ({})",
                out_w * 4
            )));
        }
        let pitch = u32::try_from(frame.pitch).map_err(|_| {
            CudaError::InvalidArgument(format!("frame pitch {} exceeds u32", frame.pitch))
        })?;

        let src_w = frame.width;
        let src_h = frame.height;
        self.prepare_a4k_workspace(src_w, src_h, out_w, out_h, cfg, workspace)?;

        let mut y_addr = frame.luma_ptr;
        let mut uv_addr = frame.chroma_ptr;
        let mut y_pitch = pitch;
        let mut uv_pitch = pitch;
        let mut w_param = src_w;
        let mut h_param = src_h;
        let mut color_id = color_matrix_id(frame.color);
        let mut main_addr = workspace.main_f16.raw_ptr();
        let mut clamp_s = cfg.clamp_highlights.clamp(0.0, 2.0);

        let mut params: [*mut c_void; 10] = [
            &mut y_addr as *mut u64 as *mut c_void,
            &mut uv_addr as *mut u64 as *mut c_void,
            &mut y_pitch as *mut u32 as *mut c_void,
            &mut uv_pitch as *mut u32 as *mut c_void,
            &mut w_param as *mut u32 as *mut c_void,
            &mut h_param as *mut u32 as *mut c_void,
            &mut is_p016 as *mut i32 as *mut c_void,
            &mut color_id as *mut i32 as *mut c_void,
            &mut main_addr as *mut u64 as *mut c_void,
            &mut clamp_s as *mut f32 as *mut c_void,
        ];

        unsafe {
            self.fn_a4k_yuv_clamp_f16.launch(
                grid_vec_px(src_w, src_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )?;
        }

        self.run_anime4k_pipeline(
            src_w,
            src_h,
            dst_rgba,
            dst_pitch,
            out_w,
            out_h,
            cfg,
            workspace,
            stream,
        )
    }

    /// Runs the NVRTC Anime4K perceptual/CNN pipeline from an NCHW (`Fp16`/`Fp32`) tensor
    /// to packed `RGBA8` at `(out_w, out_h)`. Ideal for post-AI sharpening/upscaling.
    #[allow(clippy::too_many_arguments)]
    pub fn anime4k_nchw_to_rgba8(
        &self,
        src_nchw: CuDevicePtr,
        dtype: TensorDtype,
        mut tensor_w: u32,
        mut tensor_h: u32,
        mut content_w: u32,
        mut content_h: u32,
        order: ChannelOrder,
        dst_rgba: CuDevicePtr,
        dst_pitch: u32,
        out_w: u32,
        out_h: u32,
        cfg: Anime4kConfig,
        workspace: &mut Anime4kWorkspace,
        stream: CuStreamHandle,
    ) -> Result<()> {
        check_ptr("src_nchw", src_nchw)?;
        check_ptr("dst_rgba", dst_rgba)?;
        check_nonzero_dims("tensor", tensor_w, tensor_h)?;
        check_nonzero_dims("content", content_w, content_h)?;
        check_nonzero_dims("out_rgba8", out_w, out_h)?;
        if content_w > tensor_w || content_h > tensor_h {
            return Err(CudaError::InvalidArgument(format!(
                "content ({content_w}x{content_h}) exceeds tensor ({tensor_w}x{tensor_h})"
            )));
        }
        if dst_pitch < out_w * 4 {
            return Err(CudaError::InvalidArgument(format!(
                "dst_pitch ({dst_pitch}) < out_w * 4 ({})",
                out_w * 4
            )));
        }

        self.prepare_a4k_workspace(content_w, content_h, out_w, out_h, cfg, workspace)?;

        let mut src_addr = src_nchw.0;
        let mut is_f16 = match dtype {
            TensorDtype::Fp32 => 0i32,
            TensorDtype::Fp16 => 1i32,
        };
        let mut is_bgr = order.as_bgr_flag();
        let mut main_addr = workspace.main_f16.raw_ptr();
        let mut clamp_s = cfg.clamp_highlights.clamp(0.0, 2.0);

        let mut params: [*mut c_void; 9] = [
            &mut src_addr as *mut u64 as *mut c_void,
            &mut is_f16 as *mut i32 as *mut c_void,
            &mut tensor_w as *mut u32 as *mut c_void,
            &mut tensor_h as *mut u32 as *mut c_void,
            &mut content_w as *mut u32 as *mut c_void,
            &mut content_h as *mut u32 as *mut c_void,
            &mut is_bgr as *mut i32 as *mut c_void,
            &mut main_addr as *mut u64 as *mut c_void,
            &mut clamp_s as *mut f32 as *mut c_void,
        ];

        unsafe {
            self.fn_a4k_nchw_clamp_f16.launch(
                grid_vec_px(content_w, content_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )?;
        }

        self.run_anime4k_pipeline(
            content_w,
            content_h,
            dst_rgba,
            dst_pitch,
            out_w,
            out_h,
            cfg,
            workspace,
            stream,
        )
    }

    fn prepare_a4k_workspace(
        &self,
        src_w: u32,
        src_h: u32,
        out_w: u32,
        out_h: u32,
        cfg: Anime4kConfig,
        workspace: &mut Anime4kWorkspace,
    ) -> Result<()> {
        let src_pixels = (src_w as usize)
            .checked_mul(src_h as usize)
            .ok_or_else(|| CudaError::InvalidArgument("src pixel count overflow".to_owned()))?;
        let upscaling = out_w > src_w || out_h > src_h;
        let super_4x = upscaling
            && ((out_w as u64) * 10 > (src_w as u64) * 24)
            && ((out_h as u64) * 10 > (src_h as u64) * 24);
        let double_res = upscaling
            && matches!(cfg.quality, SrQuality::Ultra)
            && matches!(cfg.mode, SrMode::Aa | SrMode::Bb | SrMode::Ca);

        let mid2_pixels = if super_4x {
            ((out_w / 2).max(1) as usize).saturating_mul((out_h / 2).max(1) as usize)
        } else {
            0
        };
        let x2_pixels = if upscaling && (super_4x || out_w != src_w * 2 || out_h != src_h * 2 || double_res) {
            src_pixels.saturating_mul(4)
        } else {
            src_pixels
        };
        let work_pixels = src_pixels.max(x2_pixels).max(mid2_pixels);
        let feat_pixels = match cfg.quality {
            SrQuality::Fast => 0,
            SrQuality::Balanced => {
                if super_4x {
                    x2_pixels.max(mid2_pixels)
                } else {
                    src_pixels
                }
            }
            SrQuality::Quality | SrQuality::Ultra => {
                if upscaling && (super_4x || double_res) {
                    x2_pixels.max(mid2_pixels)
                } else {
                    src_pixels
                }
            }
        };
        let vl_feat_pixels = match cfg.quality {
            SrQuality::Fast | SrQuality::Balanced => 0,
            SrQuality::Quality | SrQuality::Ultra => src_pixels,
        };
        workspace.ensure_capacity(src_pixels, work_pixels, feat_pixels, vl_feat_pixels)
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_a4k_deband_f16(
        &self,
        src_f16: u64,
        dst_f16: u64,
        mut width: u32,
        mut height: u32,
        mut strength: f32,
        mut threshold: f32,
        mut range_px: f32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut s = src_f16;
        let mut d = dst_f16;
        let mut params: [*mut c_void; 7] = [
            &mut s as *mut u64 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut width as *mut u32 as *mut c_void,
            &mut height as *mut u32 as *mut c_void,
            &mut strength as *mut f32 as *mut c_void,
            &mut threshold as *mut f32 as *mut c_void,
            &mut range_px as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_deband_f16.launch(
                grid_vec_px(width, height, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_a4k_half4_resample_f16(
        &self,
        src_f16: u64,
        mut src_w: u32,
        mut src_h: u32,
        dst_f16: u64,
        mut out_w: u32,
        mut out_h: u32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut s = src_f16;
        let mut d = dst_f16;
        let mut params: [*mut c_void; 6] = [
            &mut s as *mut u64 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_half4_resample_f16.launch(
                grid_vec_px(out_w, out_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_fast_restore_f16(
        &self,
        src_f16: u64,
        dst_f16: u64,
        mut width: u32,
        mut height: u32,
        mut sharpen: f32,
        mut darken: f32,
        mut denoise: f32,
        mut thin: f32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut s = src_f16;
        let mut d = dst_f16;
        let mut params: [*mut c_void; 8] = [
            &mut s as *mut u64 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut width as *mut u32 as *mut c_void,
            &mut height as *mut u32 as *mut c_void,
            &mut sharpen as *mut f32 as *mut c_void,
            &mut darken as *mut f32 as *mut c_void,
            &mut denoise as *mut f32 as *mut c_void,
            &mut thin as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_fast_restore_f16.launch(
                grid_vec_px(width, height, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_bilateral_mean_f16(
        &self,
        src_f16: u64,
        dst_f16: u64,
        mut width: u32,
        mut height: u32,
        mut intensity_sigma: f32,
        mut spatial_sigma: f32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut s = src_f16;
        let mut d = dst_f16;
        let mut params: [*mut c_void; 6] = [
            &mut s as *mut u64 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut width as *mut u32 as *mut c_void,
            &mut height as *mut u32 as *mut c_void,
            &mut intensity_sigma as *mut f32 as *mut c_void,
            &mut spatial_sigma as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_bilateral_mean_f16.launch(
                grid_vec_px(width, height, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_cnn_trunk(
        &self,
        main_f16: u64,
        mut width: u32,
        mut height: u32,
        mut net_id: i32,
        feats: &[CudaBuffer],
        stream: CuStreamHandle,
    ) -> Result<()> {
        let grid = grid_vec_px(width, height, 1);
        let block = [VEC_BLOCK_X, VEC_BLOCK_Y, 1];

        let mut src = main_f16;
        let mut f0 = feats[0].raw_ptr();
        let mut p0: [*mut c_void; 5] = [
            &mut src as *mut u64 as *mut c_void,
            &mut f0 as *mut u64 as *mut c_void,
            &mut width as *mut u32 as *mut c_void,
            &mut height as *mut u32 as *mut c_void,
            &mut net_id as *mut i32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_layer0_f16
                .launch(grid, block, 0, stream, &mut p0)?;
        }

        for h_idx in 0..6 {
            let mut fin = feats[h_idx].raw_ptr();
            let mut fout = feats[h_idx + 1].raw_ptr();
            let mut hidden_id = h_idx as i32;
            let mut ph: [*mut c_void; 6] = [
                &mut fin as *mut u64 as *mut c_void,
                &mut fout as *mut u64 as *mut c_void,
                &mut width as *mut u32 as *mut c_void,
                &mut height as *mut u32 as *mut c_void,
                &mut net_id as *mut i32 as *mut c_void,
                &mut hidden_id as *mut i32 as *mut c_void,
            ];
            unsafe {
                self.fn_a4k_cnn_hidden_f16
                    .launch(grid, block, 0, stream, &mut ph)?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_cnn_restore(
        &self,
        main_f16: u64,
        dst_f16: u64,
        mut width: u32,
        mut height: u32,
        mut net_id: i32,
        mut residual_scale: f32,
        feats: &[CudaBuffer],
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_cnn_trunk(main_f16, width, height, net_id, feats, stream)?;

        let mut m = main_f16;
        let mut f0 = feats[0].raw_ptr();
        let mut f1 = feats[1].raw_ptr();
        let mut f2 = feats[2].raw_ptr();
        let mut f3 = feats[3].raw_ptr();
        let mut f4 = feats[4].raw_ptr();
        let mut f5 = feats[5].raw_ptr();
        let mut f6 = feats[6].raw_ptr();
        let mut d = dst_f16;
        let mut p_out: [*mut c_void; 13] = [
            &mut m as *mut u64 as *mut c_void,
            &mut f0 as *mut u64 as *mut c_void,
            &mut f1 as *mut u64 as *mut c_void,
            &mut f2 as *mut u64 as *mut c_void,
            &mut f3 as *mut u64 as *mut c_void,
            &mut f4 as *mut u64 as *mut c_void,
            &mut f5 as *mut u64 as *mut c_void,
            &mut f6 as *mut u64 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut width as *mut u32 as *mut c_void,
            &mut height as *mut u32 as *mut c_void,
            &mut net_id as *mut i32 as *mut c_void,
            &mut residual_scale as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_restore_out_f16.launch(
                grid_vec_px(width, height, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut p_out,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_cnn_upscale_x2_rgba8(
        &self,
        main_f16: u64,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut src_w: u32,
        mut src_h: u32,
        mut polish_darklines: f32,
        feats: &[CudaBuffer],
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut net_id = NET_CNN_X2M;
        self.launch_cnn_trunk(main_f16, src_w, src_h, net_id, feats, stream)?;

        let mut m = main_f16;
        let mut f0 = feats[0].raw_ptr();
        let mut f1 = feats[1].raw_ptr();
        let mut f2 = feats[2].raw_ptr();
        let mut f3 = feats[3].raw_ptr();
        let mut f4 = feats[4].raw_ptr();
        let mut f5 = feats[5].raw_ptr();
        let mut f6 = feats[6].raw_ptr();
        let mut d = dst_rgba.0;
        let mut params: [*mut c_void; 14] = [
            &mut m as *mut u64 as *mut c_void,
            &mut f0 as *mut u64 as *mut c_void,
            &mut f1 as *mut u64 as *mut c_void,
            &mut f2 as *mut u64 as *mut c_void,
            &mut f3 as *mut u64 as *mut c_void,
            &mut f4 as *mut u64 as *mut c_void,
            &mut f5 as *mut u64 as *mut c_void,
            &mut f6 as *mut u64 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut net_id as *mut i32 as *mut c_void,
            &mut polish_darklines as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_upscale_x2_rgba8.launch(
                grid_vec_px(src_w, src_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_cnn_upscale_x2_f16(
        &self,
        main_f16: u64,
        dst_2x_f16: u64,
        mut src_w: u32,
        mut src_h: u32,
        mut polish_darklines: f32,
        feats: &[CudaBuffer],
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut net_id = NET_CNN_X2M;
        self.launch_cnn_trunk(main_f16, src_w, src_h, net_id, feats, stream)?;

        let mut m = main_f16;
        let mut f0 = feats[0].raw_ptr();
        let mut f1 = feats[1].raw_ptr();
        let mut f2 = feats[2].raw_ptr();
        let mut f3 = feats[3].raw_ptr();
        let mut f4 = feats[4].raw_ptr();
        let mut f5 = feats[5].raw_ptr();
        let mut f6 = feats[6].raw_ptr();
        let mut d = dst_2x_f16;
        let mut params: [*mut c_void; 13] = [
            &mut m as *mut u64 as *mut c_void,
            &mut f0 as *mut u64 as *mut c_void,
            &mut f1 as *mut u64 as *mut c_void,
            &mut f2 as *mut u64 as *mut c_void,
            &mut f3 as *mut u64 as *mut c_void,
            &mut f4 as *mut u64 as *mut c_void,
            &mut f5 as *mut u64 as *mut c_void,
            &mut f6 as *mut u64 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut net_id as *mut i32 as *mut c_void,
            &mut polish_darklines as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_upscale_x2_f16.launch(
                grid_vec_px(src_w, src_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_half4_upscale_rgba8(
        &self,
        src_f16: u64,
        mut src_w: u32,
        mut src_h: u32,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut out_w: u32,
        mut out_h: u32,
        mut polish_darklines: f32,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let mut s = src_f16;
        let mut d = dst_rgba.0;
        let mut params: [*mut c_void; 8] = [
            &mut s as *mut u64 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut out_w as *mut u32 as *mut c_void,
            &mut out_h as *mut u32 as *mut c_void,
            &mut polish_darklines as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_half4_upscale_rgba8.launch(
                grid_vec_px(out_w, out_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[inline]
    fn vl_slice_ptr(pool_base: u64, slice_idx: usize, feat_stride: u32) -> u64 {
        pool_base + (slice_idx as u64) * (feat_stride as u64) * 8
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_cnn_vl_restore(
        &self,
        main_f16: u64,
        dst_f16: u64,
        mut width: u32,
        mut height: u32,
        net_offset: usize,
        mut residual_scale: f32,
        preserve_thresholds: bool,
        feats: &[CudaBuffer],
        vl_pool: &CudaBuffer,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let grid = grid_vec_px(width, height, 1);
        let block = [VEC_BLOCK_X, VEC_BLOCK_Y, 1];
        let mut w_ptr = self.vl_weights_buf.raw_ptr();
        let mut feat_stride = width.saturating_mul(height);
        let pool_base = vl_pool.raw_ptr();

        // Layer 0 writes temporarily into feats[0..2]; Layers 1..7 write into vl_pool[0..14]
        let mut src = main_f16;
        let mut tmp0 = feats[0].raw_ptr();
        let mut tmp1 = feats[1].raw_ptr();
        let mut net_off_i32 = net_offset as i32;
        let mut p0: [*mut c_void; 7] = [
            &mut src as *mut u64 as *mut c_void,
            &mut tmp0 as *mut u64 as *mut c_void,
            &mut tmp1 as *mut u64 as *mut c_void,
            &mut width as *mut u32 as *mut c_void,
            &mut height as *mut u32 as *mut c_void,
            &mut w_ptr as *mut u64 as *mut c_void,
            &mut net_off_i32 as *mut i32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_vl_layer0_f16
                .launch(grid, block, 0, stream, &mut p0)?;
        }

        for h_idx in 0..7usize {
            let mut in0 = if h_idx == 0 {
                tmp0
            } else {
                Self::vl_slice_ptr(pool_base, (h_idx - 1) * 2, feat_stride)
            };
            let mut in1 = if h_idx == 0 {
                tmp1
            } else {
                Self::vl_slice_ptr(pool_base, (h_idx - 1) * 2 + 1, feat_stride)
            };
            let mut out0 = Self::vl_slice_ptr(pool_base, h_idx * 2, feat_stride);
            let mut out1 = Self::vl_slice_ptr(pool_base, h_idx * 2 + 1, feat_stride);
            let mut layer_off =
                (net_offset as i32) + VL_LAYER0_FLOATS + (h_idx as i32) * VL_HIDDEN_LAYER_FLOATS;
            let mut ph: [*mut c_void; 8] = [
                &mut in0 as *mut u64 as *mut c_void,
                &mut in1 as *mut u64 as *mut c_void,
                &mut out0 as *mut u64 as *mut c_void,
                &mut out1 as *mut u64 as *mut c_void,
                &mut width as *mut u32 as *mut c_void,
                &mut height as *mut u32 as *mut c_void,
                &mut w_ptr as *mut u64 as *mut c_void,
                &mut layer_off as *mut i32 as *mut c_void,
            ];
            unsafe {
                let kernel = if preserve_thresholds {
                    &self.fn_vl_reference
                } else {
                    &self.fn_a4k_cnn_vl_hidden_f16
                };
                kernel.launch([grid[0], grid[1].div_ceil(2), 1], [32, 4, 1], 0, stream, &mut ph)?;
            }
        }

        let mut pool_ptr = pool_base;
        let mut dst = dst_f16;
        let mut out_off = (net_offset as i32) + VL_RESTORE_OUT_REL_OFFSET;
        let mut p_out: [*mut c_void; 9] = [
            &mut src as *mut u64 as *mut c_void,
            &mut pool_ptr as *mut u64 as *mut c_void,
            &mut feat_stride as *mut u32 as *mut c_void,
            &mut dst as *mut u64 as *mut c_void,
            &mut width as *mut u32 as *mut c_void,
            &mut height as *mut u32 as *mut c_void,
            &mut w_ptr as *mut u64 as *mut c_void,
            &mut out_off as *mut i32 as *mut c_void,
            &mut residual_scale as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_vl_restore_out_f16
                .launch(grid, block, 0, stream, &mut p_out)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_cnn_vl_upscale_trunk(
        &self,
        main_f16: u64,
        mut width: u32,
        mut height: u32,
        net_offset: usize,
        vl_pool: &CudaBuffer,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let grid = grid_vec_px(width, height, 1);
        let block = [VEC_BLOCK_X, VEC_BLOCK_Y, 1];
        let mut w_ptr = self.vl_weights_buf.raw_ptr();
        let feat_stride = width.saturating_mul(height);
        let pool_base = vl_pool.raw_ptr();

        // Layer 0 writes directly to vl_pool[0..2]; Layers 1..6 write to vl_pool[2..14]
        let mut src = main_f16;
        let mut f0 = Self::vl_slice_ptr(pool_base, 0, feat_stride);
        let mut f1 = Self::vl_slice_ptr(pool_base, 1, feat_stride);
        let mut net_off_i32 = net_offset as i32;
        let mut p0: [*mut c_void; 7] = [
            &mut src as *mut u64 as *mut c_void,
            &mut f0 as *mut u64 as *mut c_void,
            &mut f1 as *mut u64 as *mut c_void,
            &mut width as *mut u32 as *mut c_void,
            &mut height as *mut u32 as *mut c_void,
            &mut w_ptr as *mut u64 as *mut c_void,
            &mut net_off_i32 as *mut i32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_vl_layer0_f16
                .launch(grid, block, 0, stream, &mut p0)?;
        }

        for h_idx in 0..6usize {
            let mut in0 = Self::vl_slice_ptr(pool_base, h_idx * 2, feat_stride);
            let mut in1 = Self::vl_slice_ptr(pool_base, h_idx * 2 + 1, feat_stride);
            let mut out0 = Self::vl_slice_ptr(pool_base, (h_idx + 1) * 2, feat_stride);
            let mut out1 = Self::vl_slice_ptr(pool_base, (h_idx + 1) * 2 + 1, feat_stride);
            let mut layer_off =
                (net_offset as i32) + VL_LAYER0_FLOATS + (h_idx as i32) * VL_HIDDEN_LAYER_FLOATS;
            let mut ph: [*mut c_void; 8] = [
                &mut in0 as *mut u64 as *mut c_void,
                &mut in1 as *mut u64 as *mut c_void,
                &mut out0 as *mut u64 as *mut c_void,
                &mut out1 as *mut u64 as *mut c_void,
                &mut width as *mut u32 as *mut c_void,
                &mut height as *mut u32 as *mut c_void,
                &mut w_ptr as *mut u64 as *mut c_void,
                &mut layer_off as *mut i32 as *mut c_void,
            ];
            unsafe {
                self.fn_a4k_cnn_vl_hidden_f16
                    .launch([grid[0], grid[1].div_ceil(2), 1], [32, 4, 1], 0, stream, &mut ph)?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_cnn_vl_upscale_x2_rgba8(
        &self,
        main_f16: u64,
        dst_rgba: CuDevicePtr,
        mut dst_pitch: u32,
        mut src_w: u32,
        mut src_h: u32,
        net_offset: usize,
        mut polish_darklines: f32,
        vl_pool: &CudaBuffer,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_cnn_vl_upscale_trunk(main_f16, src_w, src_h, net_offset, vl_pool, stream)?;
        let mut m = main_f16;
        let mut pool_ptr = vl_pool.raw_ptr();
        let mut feat_stride = src_w.saturating_mul(src_h);
        let mut d = dst_rgba.0;
        let mut w_ptr = self.vl_weights_buf.raw_ptr();
        let mut heads_off = (net_offset as i32) + VL_UPSCALE_HEADS_REL_OFFSET;
        let mut params: [*mut c_void; 10] = [
            &mut m as *mut u64 as *mut c_void,
            &mut pool_ptr as *mut u64 as *mut c_void,
            &mut feat_stride as *mut u32 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut dst_pitch as *mut u32 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut w_ptr as *mut u64 as *mut c_void,
            &mut heads_off as *mut i32 as *mut c_void,
            &mut polish_darklines as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_vl_upscale_x2_rgba8.launch(
                grid_vec_px(src_w, src_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_cnn_vl_upscale_x2_f16(
        &self,
        main_f16: u64,
        dst_2x_f16: u64,
        mut src_w: u32,
        mut src_h: u32,
        net_offset: usize,
        mut polish_darklines: f32,
        vl_pool: &CudaBuffer,
        stream: CuStreamHandle,
    ) -> Result<()> {
        self.launch_cnn_vl_upscale_trunk(main_f16, src_w, src_h, net_offset, vl_pool, stream)?;
        let mut m = main_f16;
        let mut pool_ptr = vl_pool.raw_ptr();
        let mut feat_stride = src_w.saturating_mul(src_h);
        let mut d = dst_2x_f16;
        let mut w_ptr = self.vl_weights_buf.raw_ptr();
        let mut heads_off = (net_offset as i32) + VL_UPSCALE_HEADS_REL_OFFSET;
        let mut params: [*mut c_void; 9] = [
            &mut m as *mut u64 as *mut c_void,
            &mut pool_ptr as *mut u64 as *mut c_void,
            &mut feat_stride as *mut u32 as *mut c_void,
            &mut d as *mut u64 as *mut c_void,
            &mut src_w as *mut u32 as *mut c_void,
            &mut src_h as *mut u32 as *mut c_void,
            &mut w_ptr as *mut u64 as *mut c_void,
            &mut heads_off as *mut i32 as *mut c_void,
            &mut polish_darklines as *mut f32 as *mut c_void,
        ];
        unsafe {
            self.fn_a4k_cnn_vl_upscale_x2_f16.launch(
                grid_vec_px(src_w, src_h, 1),
                [VEC_BLOCK_X, VEC_BLOCK_Y, 1],
                0,
                stream,
                &mut params,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn cascade_to_half_output(
        &self,
        mut src: u64,
        (mut width, mut height): (u32, u32),
        (target_w, target_h): (u32, u32),
        workspace: &Anime4kWorkspace,
        stream: CuStreamHandle,
    ) -> Result<u64> {
        // Reuse the existing two FP16 surfaces. Only resample a fractional
        // remainder; don't stretch a 2x network result straight to 8x or 16x.
        let a = workspace.work_a.raw_ptr();
        let b = workspace.work_b.raw_ptr();
        while width <= target_w / 2 && height <= target_h / 2 {
            let next = if src == a { b } else { a };
            self.launch_cnn_upscale_x2_f16(
                src, next, width, height, 0.0, &workspace.feats, stream,
            )?;
            src = next;
            width *= 2;
            height *= 2;
        }
        if (width, height) != (target_w, target_h) {
            let next = if src == a { b } else { a };
            self.launch_a4k_half4_resample_f16(src, width, height, next, target_w, target_h, stream)?;
            src = next;
        }
        Ok(src)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_anime4k_pipeline(
        &self,
        src_w: u32,
        src_h: u32,
        dst_rgba: CuDevicePtr,
        dst_pitch: u32,
        out_w: u32,
        out_h: u32,
        cfg: Anime4kConfig,
        workspace: &Anime4kWorkspace,
        stream: CuStreamHandle,
    ) -> Result<()> {
        let main = workspace.main_f16.raw_ptr();
        let work_a = workspace.work_a.raw_ptr();
        let work_b = workspace.work_b.raw_ptr();
        let upscaling = out_w > src_w || out_h > src_h;
        let exact_2x = out_w == src_w.saturating_mul(2) && out_h == src_h.saturating_mul(2);
        let super_4x = upscaling
            && ((out_w as u64) * 10 > (src_w as u64) * 24)
            && ((out_h as u64) * 10 > (src_h as u64) * 24);
        let polish_dl = (cfg.line_darken * 0.45).clamp(0.0, 0.5);
        let deband_s = match cfg.mode {
            SrMode::A | SrMode::Aa => 0.25f32,
            SrMode::B | SrMode::Bb => 0.48f32,
            SrMode::C => 0.72f32,
            SrMode::Ca => 0.68f32,
        };

        match cfg.quality {
            SrQuality::Fast => {
                let mut cur = main;
                if matches!(cfg.mode, SrMode::B | SrMode::Bb | SrMode::C | SrMode::Ca) {
                    self.launch_a4k_deband_f16(cur, work_a, src_w, src_h, deband_s, 0.022, 8.0, stream)?;
                    cur = work_a;
                }
                if matches!(cfg.mode, SrMode::C | SrMode::Ca) {
                    let sigma = (0.03 + 0.045 * cfg.denoise_strength).clamp(0.02, 0.12);
                    let dst_b = if cur == work_a { work_b } else { work_a };
                    self.launch_bilateral_mean_f16(cur, dst_b, src_w, src_h, sigma, 1.5, stream)?;
                    cur = dst_b;
                }
                let mid = if cur == work_a { work_b } else { work_a };
                self.launch_fast_restore_f16(
                    cur,
                    mid,
                    src_w,
                    src_h,
                    cfg.sharpen_strength,
                    cfg.line_darken,
                    if matches!(cfg.mode, SrMode::C | SrMode::Ca) {
                        cfg.denoise_strength * 0.35
                    } else {
                        cfg.denoise_strength
                    },
                    cfg.thin_strength,
                    stream,
                )?;
                cur = mid;
                if matches!(cfg.mode, SrMode::Aa | SrMode::Bb | SrMode::Ca) {
                    let next = if cur == work_a { work_b } else { work_a };
                    self.launch_fast_restore_f16(
                        cur,
                        next,
                        src_w,
                        src_h,
                        cfg.sharpen_strength * 0.45,
                        cfg.line_darken * 0.55,
                        0.0,
                        cfg.thin_strength * 0.5,
                        stream,
                    )?;
                    cur = next;
                }
                return self.launch_half4_upscale_rgba8(
                    cur,
                    src_w,
                    src_h,
                    dst_rgba,
                    dst_pitch,
                    out_w,
                    out_h,
                    polish_dl * 0.5,
                    stream,
                );
            }
            SrQuality::Balanced => {
                // High-FPS perceptual + 4ch M CNN tier (plus 2nd CNNx2M cascade when >2.4x):
                let mut src_clean = main;
                if deband_s > 0.30 {
                    self.launch_a4k_deband_f16(main, work_b, src_w, src_h, deband_s, 0.022, 8.0, stream)?;
                    src_clean = work_b;
                }
                if !upscaling {
                    let mut cur = src_clean;
                    if matches!(cfg.mode, SrMode::C | SrMode::Ca) {
                        let dst_b = if cur == work_a { work_b } else { work_a };
                        self.launch_bilateral_mean_f16(cur, dst_b, src_w, src_h, 0.055, 1.4, stream)?;
                        cur = dst_b;
                    }
                    let (net, res_scale) = match cfg.mode {
                        SrMode::A | SrMode::Aa | SrMode::Ca => (NET_CNNM, 1.0 + 0.15 * matches!(cfg.mode, SrMode::Aa) as u8 as f32),
                        SrMode::B | SrMode::Bb | SrMode::C => (NET_CNN_SOFTM, 0.95 + 0.15 * matches!(cfg.mode, SrMode::Bb) as u8 as f32),
                    };
                    let restored = if cur == work_b { work_a } else { work_b };
                    self.launch_cnn_restore(cur, restored, src_w, src_h, net, res_scale, &workspace.feats, stream)?;
                    return self.launch_half4_upscale_rgba8(
                        restored,
                        src_w,
                        src_h,
                        dst_rgba,
                        dst_pitch,
                        out_w,
                        out_h,
                        polish_dl,
                        stream,
                    );
                }

                let pre: u64 = match cfg.mode {
                    SrMode::A | SrMode::Aa => {
                        let gain = if matches!(cfg.mode, SrMode::Aa) { 1.12 } else { 0.85 };
                        self.launch_fast_restore_f16(
                            src_clean,
                            work_a,
                            src_w,
                            src_h,
                            cfg.sharpen_strength * gain,
                            cfg.line_darken * gain,
                            cfg.denoise_strength,
                            cfg.thin_strength * gain,
                            stream,
                        )?;
                        work_a
                    }
                    SrMode::B | SrMode::Bb => {
                        let gain = if matches!(cfg.mode, SrMode::Bb) { 1.0 } else { 0.72 };
                        self.launch_fast_restore_f16(
                            src_clean,
                            work_a,
                            src_w,
                            src_h,
                            cfg.sharpen_strength * gain,
                            cfg.line_darken * gain,
                            cfg.denoise_strength * 1.15,
                            cfg.thin_strength * gain,
                            stream,
                        )?;
                        work_a
                    }
                    SrMode::C => {
                        self.launch_bilateral_mean_f16(src_clean, work_a, src_w, src_h, 0.06, 1.5, stream)?;
                        work_a
                    }
                    SrMode::Ca => {
                        self.launch_bilateral_mean_f16(src_clean, work_b, src_w, src_h, 0.055, 1.4, stream)?;
                        self.launch_fast_restore_f16(
                            work_b,
                            work_a,
                            src_w,
                            src_h,
                            cfg.sharpen_strength * 0.9,
                            cfg.line_darken * 0.85,
                            0.15,
                            cfg.thin_strength * 0.9,
                            stream,
                        )?;
                        work_a
                    }
                };

                if exact_2x {
                    return self.launch_cnn_upscale_x2_rgba8(
                        pre,
                        dst_rgba,
                        dst_pitch,
                        src_w,
                        src_h,
                        polish_dl,
                        &workspace.feats,
                        stream,
                    );
                }

                // Output 2x intermediate in work_b (pre is strictly in work_a)
                self.launch_cnn_upscale_x2_f16(
                    pre,
                    work_b,
                    src_w,
                    src_h,
                    polish_dl * 0.75,
                    &workspace.feats,
                    stream,
                )?;
                if super_4x && (out_w % 2 == 0) && (out_h % 2 == 0) {
                    let mid2_w = out_w / 2;
                    let mid2_h = out_h / 2;
                    let stage2_in = self.cascade_to_half_output(
                        work_b, (src_w * 2, src_h * 2), (mid2_w, mid2_h), workspace, stream,
                    )?;
                    return self.launch_cnn_upscale_x2_rgba8(
                        stage2_in,
                        dst_rgba,
                        dst_pitch,
                        mid2_w,
                        mid2_h,
                        polish_dl * 0.45,
                        &workspace.feats,
                        stream,
                    );
                }
                return self.launch_half4_upscale_rgba8(
                    work_b,
                    src_w * 2,
                    src_h * 2,
                    dst_rgba,
                    dst_pitch,
                    out_w,
                    out_h,
                    polish_dl * 0.35,
                    stream,
                );
            }
            SrQuality::Quality | SrQuality::Ultra => {
                // Genuine Anime4K 8-channel RGB VL neural graph (`CNNVL`, `CNNSoftVL`, `CNNx2VL`, `DenoiseCNNx2VL`)
                // matching `anime4k-webgpu` HQ modes + 2nd `CNNx2M` cascade for >2.4x upscaling.
                self.launch_a4k_deband_f16(main, work_a, src_w, src_h, deband_s, 0.022, 8.0, stream)?;
                let mut cur = work_a;
                if matches!(cfg.mode, SrMode::C | SrMode::Ca) {
                    self.launch_bilateral_mean_f16(work_a, work_b, src_w, src_h, 0.052, 1.4, stream)?;
                    cur = work_b;
                }

                // Step 1: 8-channel Restore VL when mode asks for restore (or when 1:1 non-upscale)
                let (restore_vl_off, res_scale, upscale_vl_off) = match cfg.mode {
                    SrMode::A | SrMode::Aa => (VL_OFFSET_CNNVL, 1.0f32, VL_OFFSET_CNNX2_VL),
                    SrMode::B | SrMode::Bb => (VL_OFFSET_CNNSOFT_VL, 1.0f32, VL_OFFSET_CNNX2_VL),
                    SrMode::C => (VL_OFFSET_CNNSOFT_VL, 0.85f32, VL_OFFSET_DENOISE_X2_VL),
                    SrMode::Ca => (VL_OFFSET_CNNVL, 0.90f32, VL_OFFSET_DENOISE_X2_VL),
                };
                let restored = if cur == work_b { work_a } else { work_b };
                // A tiny FP16 weight rounding can flip a hard decision in the
                // following fast restore filter. Keep its input on the reference path.
                let preserve_thresholds = upscaling && cfg.quality == SrQuality::Quality
                    && matches!(cfg.mode, SrMode::Aa | SrMode::Bb | SrMode::Ca);
                if !upscaling || !matches!(cfg.mode, SrMode::C | SrMode::Ca) {
                    self.launch_cnn_vl_restore(
                        cur,
                        restored,
                        src_w,
                        src_h,
                        restore_vl_off,
                        res_scale,
                        preserve_thresholds,
                        &workspace.feats,
                        &workspace.vl_feat_pool,
                        stream,
                    )?;
                } else if matches!(cfg.mode, SrMode::Ca) {
                    // For C+A when upscaling: bilateral -> CNNSoftVL subtle clean before DenoiseCNNx2VL
                    self.launch_cnn_vl_restore(
                        cur,
                        restored,
                        src_w,
                        src_h,
                        VL_OFFSET_CNNSOFT_VL,
                        0.75,
                        preserve_thresholds,
                        &workspace.feats,
                        &workspace.vl_feat_pool,
                        stream,
                    )?;
                } else {
                    // Mode C upscaling: feed denoised image directly into DenoiseCNNx2VL
                    cur = work_b;
                }
                let vl_in = if !upscaling || !matches!(cfg.mode, SrMode::C) {
                    restored
                } else {
                    cur
                };

                if !upscaling {
                    return self.launch_half4_upscale_rgba8(
                        vl_in,
                        src_w,
                        src_h,
                        dst_rgba,
                        dst_pitch,
                        out_w,
                        out_h,
                        polish_dl,
                        stream,
                    );
                }

                // Ultra A+A / B+B / C+A runs a full 2nd Restore CNN (`M` 4ch) at 2x resolution
                let double_2x = matches!(cfg.quality, SrQuality::Ultra)
                    && matches!(cfg.mode, SrMode::Aa | SrMode::Bb | SrMode::Ca);

                let x2_in = if !double_2x && matches!(cfg.mode, SrMode::Aa | SrMode::Bb | SrMode::Ca) {
                    let refined = if vl_in == work_a { work_b } else { work_a };
                    self.launch_fast_restore_f16(
                        vl_in,
                        refined,
                        src_w,
                        src_h,
                        cfg.sharpen_strength * 0.45,
                        cfg.line_darken * 0.50,
                        0.0,
                        cfg.thin_strength * 0.50,
                        stream,
                    )?;
                    refined
                } else {
                    vl_in
                };

                if exact_2x && !double_2x {
                    return self.launch_cnn_vl_upscale_x2_rgba8(
                        x2_in,
                        dst_rgba,
                        dst_pitch,
                        src_w,
                        src_h,
                        upscale_vl_off,
                        polish_dl,
                        &workspace.vl_feat_pool,
                        stream,
                    );
                }

                let buf_2x = if x2_in == work_a { work_b } else { work_a };
                self.launch_cnn_vl_upscale_x2_f16(
                    x2_in,
                    buf_2x,
                    src_w,
                    src_h,
                    upscale_vl_off,
                    polish_dl * 0.70,
                    &workspace.vl_feat_pool,
                    stream,
                )?;

                let mut active_2x = buf_2x;
                let mut cur_w = src_w * 2;
                let mut cur_h = src_h * 2;

                if super_4x && (out_w % 2 == 0) && (out_h % 2 == 0) {
                    let mid2_w = out_w / 2;
                    let mid2_h = out_h / 2;
                    active_2x = self.cascade_to_half_output(
                        active_2x, (cur_w, cur_h), (mid2_w, mid2_h), workspace, stream,
                    )?;
                    cur_w = mid2_w;
                    cur_h = mid2_h;
                    if double_2x {
                        let net2 = match cfg.mode {
                            SrMode::Aa | SrMode::Ca => NET_CNNM,
                            _ => NET_CNN_SOFTM,
                        };
                        let ref_out = if active_2x == work_a { work_b } else { work_a };
                        self.launch_cnn_restore(
                            active_2x,
                            ref_out,
                            cur_w,
                            cur_h,
                            net2,
                            0.85,
                            &workspace.feats,
                            stream,
                        )?;
                        active_2x = ref_out;
                    }
                    return self.launch_cnn_upscale_x2_rgba8(
                        active_2x,
                        dst_rgba,
                        dst_pitch,
                        cur_w,
                        cur_h,
                        polish_dl * 0.40,
                        &workspace.feats,
                        stream,
                    );
                }

                if double_2x {
                    let net2 = match cfg.mode {
                        SrMode::Aa | SrMode::Ca => NET_CNNM,
                        _ => NET_CNN_SOFTM,
                    };
                    let ref_out = if active_2x == work_a { work_b } else { work_a };
                    self.launch_cnn_restore(
                        active_2x,
                        ref_out,
                        cur_w,
                        cur_h,
                        net2,
                        0.90,
                        &workspace.feats,
                        stream,
                    )?;
                    active_2x = ref_out;
                }

                self.launch_half4_upscale_rgba8(
                    active_2x,
                    cur_w,
                    cur_h,
                    dst_rgba,
                    dst_pitch,
                    out_w,
                    out_h,
                    polish_dl * 0.35,
                    stream,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_and_color_helpers() {
        assert_eq!(align_up(360, 16), 368);
        assert_eq!(align_up(1080, 16), 1088);
        assert_eq!(align_up(1920, 16), 1920);
        assert_eq!(align_up(100, 1), 100);
        assert_eq!(color_matrix_id(ColorMatrix::Bt709Limited), 0);
        assert_eq!(color_matrix_id(ColorMatrix::Bt709Full), 1);
        assert_eq!(color_matrix_id(ColorMatrix::Bt601Limited), 2);
        assert_eq!(color_matrix_id(ColorMatrix::Bt601Full), 3);
        assert_eq!(color_matrix_id(ColorMatrix::Bt2020Limited), 4);
        assert_eq!(color_matrix_id(ColorMatrix::Bt2020Full), 5);
        assert_eq!(color_matrix_id(ColorMatrix::Bt2020PqLimited), 6);
        assert_eq!(color_matrix_id(ColorMatrix::Bt2020PqFull), 7);
        assert_eq!(color_matrix_id(ColorMatrix::Bt2020HlgLimited), 8);
        assert_eq!(color_matrix_id(ColorMatrix::Bt2020HlgFull), 9);
        assert_eq!(ChannelOrder::Rgb.as_bgr_flag(), 0);
        assert_eq!(ChannelOrder::Bgr.as_bgr_flag(), 1);
    }
}
