use crate::driver::{CudaBuffer, CudaContext, CudaFunction, CudaModule, CudaTimer};
use crate::error::{CudaError, Result};
use crate::nvrtc::{compile_and_load_module, CompiledPtx};
use bytemuck::{Pod, Zeroable};
use cuda_types::{ColorMatrix, CuDevicePtr, CuStreamHandle, DecodedGpuFrame, FrameDiffStats, PixelFormat, TensorDtype};
use std::ffi::c_void;

pub const VIDEO_OPS_CU: &str = include_str!("../kernels/video_ops.cu");

const BLOCK_X: u32 = 16;
const BLOCK_Y: u32 = 16;
const REDUCE_BLOCK: u32 = 256;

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
    fn_anime_sharpen_2x: CudaFunction,
    fn_frame_diff_reduce: CudaFunction,
    fn_nchw_resize_sharpen: CudaFunction,
    fn_nchw_blend_lerp: CudaFunction,
}

impl VideoCudaKernels {
    /// Compiles (or loads cached PTX for) `kernels/video_ops.cu` targeting `ctx.device().compute_arch()`.
    pub fn compile(ctx: &CudaContext) -> Result<Self> {
        let (module, ptx_info) = compile_and_load_module(ctx, "video_ops.cu", VIDEO_OPS_CU)?;
        Ok(Self {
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
            fn_anime_sharpen_2x: module.get_function("cuda_anime_sharpen_2x_rgba8")?,
            fn_frame_diff_reduce: module.get_function("gpu_frame_diff_reduce")?,
            fn_nchw_resize_sharpen: module.get_function("nchw_resize_sharpen_rgba8")?,
            fn_nchw_blend_lerp: module.get_function("nchw_blend_lerp")?,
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
                grid_2d(dst_w, dst_h),
                [BLOCK_X, BLOCK_Y, 1],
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
                grid_2d(out_w, out_h),
                [BLOCK_X, BLOCK_Y, 1],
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
                grid_2d(out_w, out_h),
                [BLOCK_X, BLOCK_Y, 1],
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

        unsafe {
            self.fn_nchw_resize_sharpen.launch(
                grid_2d(out_w, out_h),
                [BLOCK_X, BLOCK_Y, 1],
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
