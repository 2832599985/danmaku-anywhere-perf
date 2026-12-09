use ai_pipeline::{RifeRunner, SrRunner};
use cuda_core::{
    align_up, compile_and_load_module, AnimeSharpenConfig, ChannelOrder, CudaBuffer, CudaContext,
    CudaEvent, CudaFunction, CudaModule, CudaStream, FrameDiffThresholds, VideoCudaKernels,
};
use cuda_types::{
    AiMode, CompareConfig, CuDevicePtr, DecodedGpuFrame, EnhanceConfig, FiResolution,
    FrameDiffStats, SrMode, SrQuality, TensorDtype,
};
use d3d11_present::{CapturedFrame, CudaD3D11Presenter};
use std::ffi::c_void;
use std::time::Instant;

const COMPARE_RGBA8_CU: &str = r#"
extern "C" __global__ void compare_split_rgba8(
    const unsigned char* orig_rgba,
    unsigned char* dst_rgba,
    unsigned int pitch_bytes,
    unsigned int out_w,
    unsigned int out_h,
    unsigned int split_x
) {
    unsigned int dx = blockIdx.x * blockDim.x + threadIdx.x;
    unsigned int dy = blockIdx.y * blockDim.y + threadIdx.y;
    if (dx >= out_w || dy >= out_h) return;

    uchar4* row = (uchar4*)(dst_rgba + (size_t)dy * pitch_bytes);
    if (split_x > 0 && split_x < out_w && (dx + 1u == split_x || dx == split_x)) {
        uchar4 white;
        white.x = 255;
        white.y = 255;
        white.z = 255;
        white.w = 255;
        row[dx] = white;
        return;
    }
    if (dx >= split_x && orig_rgba != dst_rgba) {
        const uchar4* orig_row = (const uchar4*)(orig_rgba + (size_t)dy * pitch_bytes);
        row[dx] = orig_row[dx];
    }
}
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CachedNchwBuf {
    SrOut,
    RifeMid,
    RifePrev,
    RifeQ1,
    RifeQ3,
    RifeBlend,
}

#[derive(Debug, Clone)]
struct CachedNchwRender {
    sr_enabled: bool,
    sr_mode: SrMode,
    sr_quality: SrQuality,
    fi_enabled: bool,
    fi_resolution: FiResolution,
    out_w: u32,
    out_h: u32,
    buf: CachedNchwBuf,
    dtype: TensorDtype,
    order: ChannelOrder,
    tensor_w: u32,
    tensor_h: u32,
    content_w: u32,
    content_h: u32,
    sharpen: AnimeSharpenConfig,
    active_ep: String,
}

#[derive(Debug, Clone)]
pub struct FrameStepMetrics {
    pub cuda_pre_ms: f32,
    pub rife_ms: f32,
    pub sr_ms: f32,
    pub present_ms: f32,
    pub total_gpu_ms: f32,
    pub output_width: u32,
    pub output_height: u32,
    pub active_ep: String,
    pub frames_presented: u32,
    pub dup_skipped: bool,
    pub scene_cut_bypassed: bool,
    pub interrupted: bool,
}

/// Decision returned by the playback pacer before/after GPU frame work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaceAction {
    /// Proceed with computing or presenting this frame/sub-frame.
    Present,
    /// Skip this expired interpolated RIFE sub-frame before wasting GPU inference/present time.
    SkipSubframe,
    /// Interrupt the current step (pause, seek, mode switch, close, shutdown).
    Interrupt,
}

fn cuda_sharpen_for_enhance(quality: SrQuality, mode: SrMode) -> AnimeSharpenConfig {
    let base = match quality {
        SrQuality::Fast => AnimeSharpenConfig {
            sharpen_strength: 0.38,
            line_darken: 0.14,
        },
        SrQuality::Balanced => AnimeSharpenConfig {
            sharpen_strength: 0.78,
            line_darken: 0.28,
        },
        SrQuality::Quality => AnimeSharpenConfig {
            sharpen_strength: 0.0,
            line_darken: 0.0,
        },
        SrQuality::Ultra => AnimeSharpenConfig {
            sharpen_strength: 0.36,
            line_darken: 0.14,
        },
    };
    let (s_mul, d_mul) = match mode {
        SrMode::A => (1.0, 1.0),
        SrMode::B => (0.82, 0.72),
        SrMode::C => (0.65, 0.45),
        SrMode::Aa => (1.22, 1.25),
        SrMode::Bb => (0.92, 0.85),
        SrMode::Ca => (1.12, 1.18),
    };
    AnimeSharpenConfig {
        sharpen_strength: (base.sharpen_strength * s_mul).clamp(0.0, 1.5),
        line_darken: (base.line_darken * d_mul).clamp(0.0, 0.6),
    }
}

/// Shared zero-copy CUDA + ORT (TensorRT FP16 / CUDA EP) + D3D11 video pipeline.
/// Used by both `PlaybackEngine` (DirectComposition) and `cuda-player-bench` (OffscreenHost).
pub struct GpuVideoPipeline {
    // Drop ORT sessions and CUDA interop presenter BEFORE raw CUDA buffers, stream, and context.
    sr_runner: Option<SrRunner>,
    sr_init_attempted: bool,
    sr_init_error: Option<String>,

    rife_runner: Option<RifeRunner>,
    rife_init_attempted: bool,
    rife_init_error: Option<String>,

    presenter: CudaD3D11Presenter,

    rgba_out_buf: CudaBuffer,
    rgba_orig_buf: CudaBuffer,
    sr_in_buf: CudaBuffer,
    sr_out_buf: CudaBuffer,
    rife_prev_buf: CudaBuffer,
    rife_curr_buf: CudaBuffer,
    rife_mid_buf: CudaBuffer,
    rife_q1_buf: CudaBuffer,
    rife_q3_buf: CudaBuffer,
    rife_blend_buf: CudaBuffer,
    diff_scratch_16b: CudaBuffer,

    ev0: CudaEvent,
    ev1: CudaEvent,
    ev2: CudaEvent,
    ev3: CudaEvent,

    kernels: VideoCudaKernels,
    _compare_module: CudaModule,
    compare_rgba_fn: CudaFunction,

    stream: CudaStream,
    ctx: CudaContext,

    gpu_name: String,
    has_prev_rife: bool,
    prev_rife_dims: Option<(u32, u32, u32, u32, TensorDtype, ChannelOrder)>,
    prev_pts_us: Option<i64>,
    cached_render: Option<CachedNchwRender>,

    last_output_width: u32,
    last_output_height: u32,
    last_active_ep: String,
}

impl GpuVideoPipeline {
    pub fn new_offscreen(width: u32, height: u32) -> Result<Self, String> {
        let ctx = CudaContext::retain_primary(0).map_err(|e| format!("CUDA init failed: {e}"))?;
        let presenter = CudaD3D11Presenter::new_offscreen(width, height, Some(ctx.handle()))
            .map_err(|e| format!("Offscreen D3D11 presenter failed: {e}"))?;
        Self::new_with_presenter(ctx, presenter)
    }

    pub fn new_with_presenter(
        ctx: CudaContext,
        presenter: CudaD3D11Presenter,
    ) -> Result<Self, String> {
        ctx.make_current()
            .map_err(|e| format!("cuCtxSetCurrent failed: {e}"))?;
        let stream = ctx
            .create_non_blocking_stream()
            .map_err(|e| format!("cuStreamCreate failed: {e}"))?;
        let kernels = VideoCudaKernels::compile(&ctx)
            .map_err(|e| format!("NVRTC compile video_ops.cu failed: {e}"))?;
        let (compare_module, _) =
            compile_and_load_module(&ctx, "player_compare.cu", COMPARE_RGBA8_CU)
                .map_err(|e| format!("NVRTC compile player_compare.cu failed: {e}"))?;
        let compare_rgba_fn = compare_module
            .get_function("compare_split_rgba8")
            .map_err(|e| format!("missing compare_split_rgba8 kernel: {e}"))?;

        let ev0 = ctx.create_event().map_err(|e| e.to_string())?;
        let ev1 = ctx.create_event().map_err(|e| e.to_string())?;
        let ev2 = ctx.create_event().map_err(|e| e.to_string())?;
        let ev3 = ctx.create_event().map_err(|e| e.to_string())?;

        let rgba_out_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let rgba_orig_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let sr_in_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let sr_out_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let rife_prev_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let rife_curr_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let rife_mid_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let rife_q1_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let rife_q3_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let rife_blend_buf = ctx.alloc(64).map_err(|e| e.to_string())?;
        let diff_scratch_16b = ctx
            .alloc_zeroed(16, stream.handle())
            .map_err(|e| e.to_string())?;
        stream.synchronize().map_err(|e| e.to_string())?;

        let gpu_name = ctx.device().name().to_string();

        Ok(Self {
            sr_runner: None,
            sr_init_attempted: false,
            sr_init_error: None,
            rife_runner: None,
            rife_init_attempted: false,
            rife_init_error: None,
            presenter,
            rgba_out_buf,
            rgba_orig_buf,
            sr_in_buf,
            sr_out_buf,
            rife_prev_buf,
            rife_curr_buf,
            rife_mid_buf,
            rife_q1_buf,
            rife_q3_buf,
            rife_blend_buf,
            diff_scratch_16b,
            ev0,
            ev1,
            ev2,
            ev3,
            kernels,
            _compare_module: compare_module,
            compare_rgba_fn,
            stream,
            ctx,
            gpu_name,
            has_prev_rife: false,
            prev_rife_dims: None,
            prev_pts_us: None,
            cached_render: None,
            last_output_width: 0,
            last_output_height: 0,
            last_active_ep: "CUDA Native".to_string(),
        })
    }

    pub fn cuda_context(&self) -> &CudaContext {
        &self.ctx
    }

    pub fn gpu_name(&self) -> &str {
        &self.gpu_name
    }

    pub fn vram_mb(&self) -> (u32, u32) {
        match self.ctx.mem_info() {
            Ok((free, total)) => {
                let total_mb = (total / (1024 * 1024)) as u32;
                let used_mb = (total.saturating_sub(free) / (1024 * 1024)) as u32;
                (used_mb, total_mb)
            }
            Err(_) => (0, 0),
        }
    }

    pub fn last_output_dims(&self) -> (u32, u32) {
        (self.last_output_width, self.last_output_height)
    }

    pub fn last_active_ep(&self) -> &str {
        &self.last_active_ep
    }

    pub fn clear_black(&mut self) {
        let _ = self.presenter.clear_black(0);
        self.cached_render = None;
        self.last_output_width = 0;
        self.last_output_height = 0;
        self.last_active_ep = "CUDA Native".to_string();
    }

    fn present_rgba_out(&mut self, out_w: u32, out_h: u32, sync_interval: u32) -> Result<f32, String> {
        let t_pres = Instant::now();
        let ptr = self.rgba_out_buf.ptr();
        let pitch = (out_w * 4) as usize;
        let stream = self.stream.handle();
        if let Err(err) = self
            .presenter
            .present_cuda_rgba8(ptr, out_w, out_h, pitch, stream, sync_interval)
        {
            if err.is_device_lost() {
                tracing::warn!(error = %err, "DXGI device lost during present; recovering presenter");
                self.presenter
                    .recover_after_device_lost()
                    .map_err(|re| format!("D3D11 device recovery failed: {re}"))?;
                self.presenter
                    .present_cuda_rgba8(ptr, out_w, out_h, pitch, stream, sync_interval)
                    .map_err(|re| re.to_string())?;
            } else {
                return Err(err.to_string());
            }
        }
        Ok(t_pres.elapsed().as_secs_f32() * 1000.0)
    }

    pub fn resize_presenter(&mut self, width: u32, height: u32, re_present: bool) -> Result<(), String> {
        if let Err(err) = self.presenter.resize(width, height) {
            if err.is_device_lost() {
                tracing::warn!(error = %err, "DXGI device lost during resize; recovering presenter");
                self.presenter
                    .recover_after_device_lost()
                    .map_err(|re| format!("D3D11 device recovery failed: {re}"))?;
                self.presenter.resize(width, height).map_err(|re| re.to_string())?;
            } else {
                return Err(err.to_string());
            }
        }
        if re_present {
            if let Err(err) = self.presenter.re_present_last(0) {
                if err.is_device_lost() {
                    tracing::warn!(error = %err, "DXGI device lost during re_present_last; recovering presenter");
                    let _ = self.presenter.recover_after_device_lost();
                }
            }
        }
        Ok(())
    }

    pub fn capture_screenshot(&self) -> Result<CapturedFrame, String> {
        self.presenter
            .capture_video_screenshot()
            .map_err(|e| format!("GPU screenshot failed: {e}"))
    }

    /// Captures either the currently presented (possibly upscaled) video frame or the clean
    /// original decoded NV12/P016 frame directly from CUDA VRAM into tightly packed RGBA8 bytes.
    pub fn capture_frame_rgba(
        &mut self,
        want_original: bool,
        current_frame: Option<&DecodedGpuFrame>,
        sr_enabled: bool,
    ) -> Result<(u32, u32, bool, Vec<u8>), String> {
        let Some(decoded) = current_frame else {
            return Err("no active video frame".to_string());
        };
        if want_original {
            let w = decoded.width.max(1);
            let h = decoded.height.max(1);
            let pitch = w * 4;
            let needed = (pitch as usize) * (h as usize);
            self.ctx.make_current().map_err(|e| e.to_string())?;
            self.rgba_orig_buf
                .ensure_size(needed)
                .map_err(|e| e.to_string())?;
            self.kernels
                .decoded_to_rgba8(
                    decoded,
                    self.rgba_orig_buf.ptr(),
                    pitch,
                    w,
                    h,
                    self.stream.handle(),
                )
                .map_err(|e| e.to_string())?;
            self.stream.synchronize().map_err(|e| e.to_string())?;
            let bytes = self
                .rgba_orig_buf
                .download_to_vec()
                .map_err(|e| e.to_string())?;
            return Ok((w, h, false, bytes[..needed].to_vec()));
        }
        let frame = self.capture_screenshot()?;
        let upscaled = sr_enabled || frame.width > decoded.width || frame.height > decoded.height;
        Ok((frame.width, frame.height, upscaled, frame.rgba))
    }

    pub fn reset_temporal(&mut self) {
        self.has_prev_rife = false;
        self.prev_rife_dims = None;
        self.prev_pts_us = None;
        self.cached_render = None;
    }

    /// Pre-warms ONNX sessions for a requested `EnhanceConfig` (non-fatal on missing runtime/models).
    pub fn ensure_enhance_ready(&mut self, cfg: EnhanceConfig) {
        if cfg.uses_ai_sr() {
            let _ = self.ensure_sr();
        }
        if cfg.fi_enabled {
            let _ = self.ensure_rife();
        }
    }

    /// Pre-warms ONNX sessions for a legacy `AiMode` (used by `cuda-player-bench`).
    pub fn ensure_mode_ready(&mut self, mode: AiMode) {
        self.ensure_enhance_ready(EnhanceConfig::from_legacy_ai_mode(mode));
    }

    fn ensure_sr(&mut self) -> Result<(), String> {
        if self.sr_runner.is_some() {
            return Ok(());
        }
        if self.sr_init_attempted {
            return Err(self
                .sr_init_error
                .clone()
                .unwrap_or_else(|| "SR runner unavailable".to_string()));
        }
        self.sr_init_attempted = true;
        let _ = self.ctx.make_current();
        match SrRunner::load_default(self.stream.handle()) {
            Ok(sr) => {
                tracing::info!(active_ep = sr.active_ep(), "Initialized SrRunner");
                self.sr_runner = Some(sr);
                self.sr_init_error = None;
                Ok(())
            }
            Err(err) => {
                let msg = format!("{err}");
                tracing::warn!(error = %msg, "SrRunner unavailable; falling back to CUDA kernels");
                self.sr_init_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    fn ensure_rife(&mut self) -> Result<(), String> {
        if self.rife_runner.is_some() {
            return Ok(());
        }
        if self.rife_init_attempted {
            return Err(self
                .rife_init_error
                .clone()
                .unwrap_or_else(|| "RifeRunner unavailable".to_string()));
        }
        self.rife_init_attempted = true;
        let _ = self.ctx.make_current();
        match RifeRunner::load_default(self.stream.handle()) {
            Ok(rife) => {
                tracing::info!(active_ep = rife.active_ep(), "Initialized RifeRunner");
                self.rife_runner = Some(rife);
                self.rife_init_error = None;
                Ok(())
            }
            Err(err) => {
                let msg = format!("{err}");
                tracing::warn!(error = %msg, "RifeRunner unavailable; falling back");
                self.rife_init_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    /// Resolves effective enhance capabilities when ONNX runtime / models are unavailable.
    fn resolve_effective_enhance(
        &mut self,
        requested: EnhanceConfig,
    ) -> (EnhanceConfig, Option<&'static str>) {
        let mut eff = requested.sanitized();
        let mut fallback_label: Option<&'static str> = None;

        if eff.uses_ai_sr() && self.ensure_sr().is_err() {
            eff.sr_quality = SrQuality::Balanced;
            fallback_label = Some("CUDA Native (SR fallback)");
        }
        if eff.fi_enabled && self.ensure_rife().is_err() {
            eff.fi_enabled = false;
            fallback_label = Some(if fallback_label.is_some() {
                "CUDA Native (RIFE+SR fallback)"
            } else {
                "CUDA Native (RIFE fallback)"
            });
        }
        if eff.fi_enabled && eff.uses_ai_sr() {
            let compatible = match (&self.rife_runner, &self.sr_runner) {
                (Some(r), Some(s)) => {
                    r.output_dtype() == s.input_dtype() && r.channel_order() == s.channel_order()
                }
                _ => false,
            };
            if !compatible {
                tracing::warn!("RIFE and SR tensor specs differ; keeping AI SR only");
                eff.fi_enabled = false;
            }
        }
        (eff, fallback_label)
    }

    /// Re-renders the cached frame when paused (compare drag, quality tier, or resolution change).
    pub fn redraw_paused_enhance(
        &mut self,
        decoded: &DecodedGpuFrame,
        cfg: EnhanceConfig,
        compare: CompareConfig,
        sync_interval: u32,
    ) -> Result<FrameStepMetrics, String> {
        let (eff, fallback_label) = self.resolve_effective_enhance(cfg);
        let (out_w, out_h) = eff.resolve_output_dims(decoded.width, decoded.height);

        if let Some(cached) = self.cached_render.clone() {
            if cached.sr_enabled == eff.sr_enabled
                && cached.sr_mode == eff.sr_mode
                && cached.sr_quality == eff.sr_quality
                && cached.fi_enabled == eff.fi_enabled
                && cached.fi_resolution == eff.fi_resolution
                && cached.out_w == out_w
                && cached.out_h == out_h
            {
                let src_ptr = match cached.buf {
                    CachedNchwBuf::SrOut => self.sr_out_buf.ptr(),
                    CachedNchwBuf::RifeMid => self.rife_mid_buf.ptr(),
                    CachedNchwBuf::RifePrev => self.rife_prev_buf.ptr(),
                    CachedNchwBuf::RifeQ1 => self.rife_q1_buf.ptr(),
                    CachedNchwBuf::RifeQ3 => self.rife_q3_buf.ptr(),
                    CachedNchwBuf::RifeBlend => self.rife_blend_buf.ptr(),
                };
                self.ctx.make_current().map_err(|e| e.to_string())?;
                self.ev0
                    .record(self.stream.handle())
                    .map_err(|e| e.to_string())?;
                self.postprocess_nchw_to_rgba_scaled(
                    decoded,
                    src_ptr,
                    cached.dtype,
                    cached.tensor_w,
                    cached.tensor_h,
                    cached.content_w,
                    cached.content_h,
                    cached.order,
                    cached.out_w,
                    cached.out_h,
                    cached.sharpen,
                    compare,
                )?;
                self.ev1
                    .record(self.stream.handle())
                    .map_err(|e| e.to_string())?;
                self.ev1.synchronize().map_err(|e| e.to_string())?;
                let post_ms = CudaEvent::elapsed_ms(&self.ev0, &self.ev1).unwrap_or(0.0);

                let present_ms = self.present_rgba_out(cached.out_w, cached.out_h, sync_interval)?;
                self.last_output_width = cached.out_w;
                self.last_output_height = cached.out_h;
                self.last_active_ep = cached.active_ep.clone();
                return Ok(FrameStepMetrics {
                    cuda_pre_ms: post_ms,
                    rife_ms: 0.0,
                    sr_ms: 0.0,
                    present_ms,
                    total_gpu_ms: post_ms + present_ms,
                    output_width: cached.out_w,
                    output_height: cached.out_h,
                    active_ep: cached.active_ep,
                    frames_presented: 1,
                    dup_skipped: false,
                    scene_cut_bypassed: false,
                    interrupted: false,
                });
            }
        }

        let single_cfg = EnhanceConfig {
            fi_enabled: false,
            ..eff
        };
        let mut metrics = self.process_and_present_enhance_inner(
            decoded,
            single_cfg,
            24.0,
            fallback_label,
            compare,
            sync_interval,
            false,
            |_, _, _| PaceAction::Present,
        )?;
        metrics.frames_presented = 1;
        Ok(metrics)
    }

    pub fn redraw_paused(
        &mut self,
        decoded: &DecodedGpuFrame,
        mode: AiMode,
        compare: CompareConfig,
        sync_interval: u32,
    ) -> Result<FrameStepMetrics, String> {
        self.redraw_paused_enhance(
            decoded,
            EnhanceConfig::from_legacy_ai_mode(mode),
            compare,
            sync_interval,
        )
    }

    /// Processes a newly decoded VRAM frame through the full zero-copy GPU pipeline using `EnhanceConfig`
    /// (4 SR quality tiers, 6 target scales, and independent 2x/3x/4x or Target-FPS RIFE interpolation).
    #[allow(clippy::too_many_arguments)]
    pub fn process_and_present_enhance<F>(
        &mut self,
        decoded: &DecodedGpuFrame,
        cfg: EnhanceConfig,
        source_fps: f32,
        compare: CompareConfig,
        sync_interval: u32,
        allow_rife: bool,
        mut pace_fn: F,
    ) -> Result<FrameStepMetrics, String>
    where
        F: FnMut(i64) -> bool,
    {
        self.process_and_present_enhance_paced(
            decoded,
            cfg,
            source_fps,
            compare,
            sync_interval,
            allow_rife,
            |pts_us, _is_subframe, wait_until_due| {
                if !wait_until_due || pace_fn(pts_us) {
                    PaceAction::Present
                } else {
                    PaceAction::Interrupt
                }
            },
        )
    }

    /// Variant of [`process_and_present_enhance`] allowing the engine to skip expired RIFE
    /// sub-frames prior to expensive GPU SR/RIFE work while preserving source frame delivery.
    #[allow(clippy::too_many_arguments)]
    pub fn process_and_present_enhance_paced<F>(
        &mut self,
        decoded: &DecodedGpuFrame,
        cfg: EnhanceConfig,
        source_fps: f32,
        compare: CompareConfig,
        sync_interval: u32,
        allow_rife: bool,
        pace_fn: F,
    ) -> Result<FrameStepMetrics, String>
    where
        F: FnMut(i64, bool, bool) -> PaceAction,
    {
        let (eff, fallback_label) = self.resolve_effective_enhance(cfg);
        self.process_and_present_enhance_inner(
            decoded,
            eff,
            source_fps,
            fallback_label,
            compare,
            sync_interval,
            allow_rife,
            pace_fn,
        )
    }

    /// Legacy `AiMode` entry point kept for `cuda-player-bench` compatibility.
    pub fn process_and_present_frame<F>(
        &mut self,
        decoded: &DecodedGpuFrame,
        mode: AiMode,
        compare: CompareConfig,
        sync_interval: u32,
        allow_rife: bool,
        pace_fn: F,
    ) -> Result<FrameStepMetrics, String>
    where
        F: FnMut(i64) -> bool,
    {
        self.process_and_present_enhance(
            decoded,
            EnhanceConfig::from_legacy_ai_mode(mode),
            24.0,
            compare,
            sync_interval,
            allow_rife,
            pace_fn,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn process_and_present_enhance_inner<F>(
        &mut self,
        decoded: &DecodedGpuFrame,
        eff: EnhanceConfig,
        source_fps: f32,
        fallback_label: Option<&'static str>,
        compare: CompareConfig,
        sync_interval: u32,
        allow_rife: bool,
        mut pace_fn: F,
    ) -> Result<FrameStepMetrics, String>
    where
        F: FnMut(i64, bool, bool) -> PaceAction,
    {
        self.ctx.make_current().map_err(|e| e.to_string())?;
        let stream = self.stream.handle();
        let (out_w, out_h) = eff.resolve_output_dims(decoded.width, decoded.height);
        let fi_mult = eff.resolve_fi_multiplier(source_fps);

        // -------------------------------------------------------------------
        // Path A: No Frame Interpolation (Off / CUDA Sharpen / AI SR)
        // -------------------------------------------------------------------
        if !eff.fi_enabled {
            self.has_prev_rife = false;

            if !eff.sr_enabled {
                let pitch = out_w * 4;
                self.rgba_out_buf
                    .ensure_size((pitch as usize) * (out_h as usize))
                    .map_err(|e| e.to_string())?;

                self.ev0.record(stream).map_err(|e| e.to_string())?;
                self.kernels
                    .decoded_to_rgba8(decoded, self.rgba_out_buf.ptr(), pitch, out_w, out_h, stream)
                    .map_err(|e| e.to_string())?;
                if compare.enabled {
                    let split_x =
                        ((out_w as f32) * compare.split_ratio.clamp(0.0, 1.0)).round() as u32;
                    self.launch_compare_rgba8(
                        self.rgba_out_buf.ptr(),
                        self.rgba_out_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        split_x,
                        stream,
                    )?;
                }
                self.ev1.record(stream).map_err(|e| e.to_string())?;
                self.ev1.synchronize().map_err(|e| e.to_string())?;
                let cuda_pre_ms = CudaEvent::elapsed_ms(&self.ev0, &self.ev1).unwrap_or(0.0);

                if matches!(pace_fn(decoded.pts_us, false, true), PaceAction::Interrupt) {
                    return Ok(FrameStepMetrics {
                        cuda_pre_ms,
                        rife_ms: 0.0,
                        sr_ms: 0.0,
                        present_ms: 0.0,
                        total_gpu_ms: cuda_pre_ms,
                        output_width: out_w,
                        output_height: out_h,
                        active_ep: fallback_label.unwrap_or("CUDA Native").to_string(),
                        frames_presented: 0,
                        dup_skipped: false,
                        scene_cut_bypassed: false,
                        interrupted: true,
                    });
                }

                let present_ms = self.present_rgba_out(out_w, out_h, sync_interval)?;
                let ep = fallback_label.unwrap_or("CUDA Native").to_string();
                self.cached_render = None;
                self.last_output_width = out_w;
                self.last_output_height = out_h;
                self.last_active_ep = ep.clone();
                return Ok(FrameStepMetrics {
                    cuda_pre_ms,
                    rife_ms: 0.0,
                    sr_ms: 0.0,
                    present_ms,
                    total_gpu_ms: cuda_pre_ms + present_ms,
                    output_width: out_w,
                    output_height: out_h,
                    active_ep: ep,
                    frames_presented: 1,
                    dup_skipped: false,
                    scene_cut_bypassed: false,
                    interrupted: false,
                });
            }

            if !eff.uses_ai_sr() {
                // Fast / Balanced: NVRTC CUDA Catmull-Rom + anime edge restoration directly to target (out_w, out_h).
                let pitch = out_w * 4;
                let needed = (pitch as usize) * (out_h as usize);
                self.rgba_out_buf
                    .ensure_size(needed)
                    .map_err(|e| e.to_string())?;

                self.ev0.record(stream).map_err(|e| e.to_string())?;
                self.kernels
                    .anime_sharpen_2x_rgba8(
                        decoded,
                        self.rgba_out_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        cuda_sharpen_for_enhance(eff.sr_quality, eff.sr_mode),
                        stream,
                    )
                    .map_err(|e| e.to_string())?;

                if compare.enabled {
                    self.rgba_orig_buf
                        .ensure_size(needed)
                        .map_err(|e| e.to_string())?;
                    self.kernels
                        .decoded_to_rgba8(
                            decoded,
                            self.rgba_orig_buf.ptr(),
                            pitch,
                            out_w,
                            out_h,
                            stream,
                        )
                        .map_err(|e| e.to_string())?;
                    let split_x =
                        ((out_w as f32) * compare.split_ratio.clamp(0.0, 1.0)).round() as u32;
                    self.launch_compare_rgba8(
                        self.rgba_orig_buf.ptr(),
                        self.rgba_out_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        split_x,
                        stream,
                    )?;
                }

                self.ev1.record(stream).map_err(|e| e.to_string())?;
                self.ev1.synchronize().map_err(|e| e.to_string())?;
                let cuda_pre_ms = CudaEvent::elapsed_ms(&self.ev0, &self.ev1).unwrap_or(0.0);

                if matches!(pace_fn(decoded.pts_us, false, true), PaceAction::Interrupt) {
                    return Ok(FrameStepMetrics {
                        cuda_pre_ms,
                        rife_ms: 0.0,
                        sr_ms: 0.0,
                        present_ms: 0.0,
                        total_gpu_ms: cuda_pre_ms,
                        output_width: out_w,
                        output_height: out_h,
                        active_ep: fallback_label.unwrap_or("CUDA Native").to_string(),
                        frames_presented: 0,
                        dup_skipped: false,
                        scene_cut_bypassed: false,
                        interrupted: true,
                    });
                }

                let present_ms = self.present_rgba_out(out_w, out_h, sync_interval)?;
                let ep = fallback_label.unwrap_or("CUDA Native").to_string();
                self.cached_render = None;
                self.last_output_width = out_w;
                self.last_output_height = out_h;
                self.last_active_ep = ep.clone();
                return Ok(FrameStepMetrics {
                    cuda_pre_ms,
                    rife_ms: 0.0,
                    sr_ms: 0.0,
                    present_ms,
                    total_gpu_ms: cuda_pre_ms + present_ms,
                    output_width: out_w,
                    output_height: out_h,
                    active_ep: ep,
                    frames_presented: 1,
                    dup_skipped: false,
                    scene_cut_bypassed: false,
                    interrupted: false,
                });
            }

            // Quality / Ultra: TensorRT FP16 AI 2x SR + CUDA Catmull-Rom scale & optional edge sharpen to target (out_w, out_h).
            let (pad_w, pad_h, in_dtype, out_dtype, order, scale) = {
                let sr = self
                    .sr_runner
                    .as_ref()
                    .ok_or_else(|| "SrRunner not initialized".to_string())?;
                let (pw, ph) = sr
                    .padded_dims(decoded.width, decoded.height)
                    .map_err(|e| e.to_string())?;
                (
                    pw,
                    ph,
                    sr.input_dtype(),
                    sr.output_dtype(),
                    map_channel_order(sr.channel_order()),
                    sr.scale(),
                )
            };

            let sr_content_w = decoded.width * scale;
            let sr_content_h = decoded.height * scale;
            let out_pad_w = pad_w * scale;
            let out_pad_h = pad_h * scale;
            let in_bytes = 3usize * pad_w as usize * pad_h as usize * dtype_bytes(in_dtype);
            let out_bytes =
                3usize * out_pad_w as usize * out_pad_h as usize * dtype_bytes(out_dtype);

            self.sr_in_buf
                .ensure_size(in_bytes)
                .map_err(|e| e.to_string())?;
            self.sr_out_buf
                .ensure_size(out_bytes)
                .map_err(|e| e.to_string())?;
            self.rgba_out_buf
                .ensure_size((out_w as usize) * (out_h as usize) * 4)
                .map_err(|e| e.to_string())?;

            self.ev0.record(stream).map_err(|e| e.to_string())?;
            self.kernels
                .decoded_to_nchw(
                    decoded,
                    self.sr_in_buf.ptr(),
                    in_dtype,
                    pad_w,
                    pad_h,
                    decoded.width,
                    decoded.height,
                    order,
                    stream,
                )
                .map_err(|e| e.to_string())?;
            self.ev1.record(stream).map_err(|e| e.to_string())?;

            let sr = self.sr_runner.as_mut().unwrap();
            let sr_stats = sr
                .run_with_ptrs(
                    self.sr_in_buf.ptr(),
                    self.sr_out_buf.ptr(),
                    pad_w,
                    pad_h,
                    stream,
                    true,
                )
                .map_err(|e| format!("SR inference failed: {e}"))?;
            let sr_ep = sr_stats.active_ep.to_string();
            let sharpen = cuda_sharpen_for_enhance(eff.sr_quality, eff.sr_mode);

            self.ev2.record(stream).map_err(|e| e.to_string())?;
            self.postprocess_nchw_to_rgba_scaled(
                decoded,
                self.sr_out_buf.ptr(),
                out_dtype,
                out_pad_w,
                out_pad_h,
                sr_content_w,
                sr_content_h,
                order,
                out_w,
                out_h,
                sharpen,
                compare,
            )?;
            self.ev3.record(stream).map_err(|e| e.to_string())?;
            self.ev3.synchronize().map_err(|e| e.to_string())?;
            let pre_ms = CudaEvent::elapsed_ms(&self.ev0, &self.ev1).unwrap_or(0.0);
            let post_ms = CudaEvent::elapsed_ms(&self.ev2, &self.ev3).unwrap_or(0.0);
            let cuda_pre_ms = pre_ms + post_ms;

            if matches!(pace_fn(decoded.pts_us, false, true), PaceAction::Interrupt) {
                self.cached_render = None;
                return Ok(FrameStepMetrics {
                    cuda_pre_ms,
                    rife_ms: 0.0,
                    sr_ms: sr_stats.gpu_ms,
                    present_ms: 0.0,
                    total_gpu_ms: cuda_pre_ms + sr_stats.gpu_ms,
                    output_width: out_w,
                    output_height: out_h,
                    active_ep: sr_ep,
                    frames_presented: 0,
                    dup_skipped: false,
                    scene_cut_bypassed: false,
                    interrupted: true,
                });
            }

            let present_ms = self.present_rgba_out(out_w, out_h, sync_interval)?;
            self.cached_render = Some(CachedNchwRender {
                sr_enabled: eff.sr_enabled,
                sr_mode: eff.sr_mode,
                sr_quality: eff.sr_quality,
                fi_enabled: eff.fi_enabled,
                fi_resolution: eff.fi_resolution,
                out_w,
                out_h,
                buf: CachedNchwBuf::SrOut,
                dtype: out_dtype,
                order,
                tensor_w: out_pad_w,
                tensor_h: out_pad_h,
                content_w: sr_content_w,
                content_h: sr_content_h,
                sharpen,
                active_ep: sr_ep.clone(),
            });
            self.last_output_width = out_w;
            self.last_output_height = out_h;
            self.last_active_ep = sr_ep.clone();

            return Ok(FrameStepMetrics {
                cuda_pre_ms,
                rife_ms: 0.0,
                sr_ms: sr_stats.gpu_ms,
                present_ms,
                total_gpu_ms: cuda_pre_ms + sr_stats.gpu_ms + present_ms,
                output_width: out_w,
                output_height: out_h,
                active_ep: sr_ep,
                frames_presented: 1,
                dup_skipped: false,
                scene_cut_bypassed: false,
                interrupted: false,
            });
        }

        // -------------------------------------------------------------------
        // Path B: Zero-Copy RIFE Interpolation (2x / 3x / 4x / Target FPS)
        // Optionally combined with CUDA Sharpen (Fast/Balanced) OR TensorRT AI SR (Quality/Ultra)
        // -------------------------------------------------------------------
        let use_ai_sr = eff.uses_ai_sr();
        let post_sharpen = if eff.sr_enabled {
            cuda_sharpen_for_enhance(eff.sr_quality, eff.sr_mode)
        } else {
            AnimeSharpenConfig {
                sharpen_strength: 0.0,
                line_darken: 0.0,
            }
        };

        let (
            proc_w,
            proc_h,
            pad_w,
            pad_h,
            rife_in_dtype,
            rife_out_dtype,
            rife_order,
            sr_scale,
            sr_out_dtype,
            sr_order,
        ) = {
            let rife = self
                .rife_runner
                .as_ref()
                .ok_or_else(|| "RifeRunner not initialized".to_string())?;
            // Honor user's interpolation resolution cap (480p / 720p / 1080p); when chaining
            // TensorRT AI SR on 8 GB VRAM, keep RIFE optical flow <= 720p to prevent OOM.
            let requested_rife_h = match eff.fi_resolution {
                FiResolution::P480 => 480u32,
                FiResolution::P720 => 720u32,
                FiResolution::P1080 => 1080u32,
            };
            let max_rife_h = if use_ai_sr {
                requested_rife_h.min(720)
            } else {
                requested_rife_h
            };
            let (pw_content, ph_content) = if decoded.height > max_rife_h {
                let scaled_w =
                    ((decoded.width as f64 * (max_rife_h as f64) / decoded.height as f64).round()
                        as u32)
                        .max(2)
                        & !1;
                (scaled_w, max_rife_h)
            } else {
                (decoded.width, decoded.height)
            };
            let (mut pw, mut ph) = rife
                .padded_dims(pw_content, ph_content)
                .map_err(|e| e.to_string())?;

            if use_ai_sr {
                let sr = self
                    .sr_runner
                    .as_ref()
                    .ok_or_else(|| "SrRunner not initialized".to_string())?;
                let sr_align = sr.align_multiple().max(1);
                let rife_align = rife.align_multiple().max(1);
                let combined_align = lcm_u32(rife_align, sr_align);
                pw = align_up(pw, combined_align);
                ph = align_up(ph, combined_align);
                (
                    pw_content,
                    ph_content,
                    pw,
                    ph,
                    rife.input_dtype(),
                    rife.output_dtype(),
                    map_channel_order(rife.channel_order()),
                    sr.scale(),
                    sr.output_dtype(),
                    map_channel_order(sr.channel_order()),
                )
            } else {
                (
                    pw_content,
                    ph_content,
                    pw,
                    ph,
                    rife.input_dtype(),
                    rife.output_dtype(),
                    map_channel_order(rife.channel_order()),
                    1u32,
                    rife.output_dtype(),
                    map_channel_order(rife.channel_order()),
                )
            }
        };

        let single_in_bytes = 3usize * pad_w as usize * pad_h as usize * dtype_bytes(rife_in_dtype);
        let single_out_bytes =
            3usize * pad_w as usize * pad_h as usize * dtype_bytes(rife_out_dtype);
        self.rife_prev_buf
            .ensure_size(single_in_bytes)
            .map_err(|e| e.to_string())?;
        self.rife_curr_buf
            .ensure_size(single_in_bytes)
            .map_err(|e| e.to_string())?;
        self.rife_mid_buf
            .ensure_size(single_out_bytes)
            .map_err(|e| e.to_string())?;
        if fi_mult >= 3 {
            self.rife_q1_buf
                .ensure_size(single_out_bytes)
                .map_err(|e| e.to_string())?;
            self.rife_q3_buf
                .ensure_size(single_out_bytes)
                .map_err(|e| e.to_string())?;
            if fi_mult == 3 {
                self.rife_blend_buf
                    .ensure_size(single_out_bytes)
                    .map_err(|e| e.to_string())?;
            }
        }

        let out_pad_w = pad_w * sr_scale;
        let out_pad_h = pad_h * sr_scale;
        let content_scaled_w = proc_w * sr_scale;
        let content_scaled_h = proc_h * sr_scale;
        if use_ai_sr {
            let sr_out_bytes =
                3usize * out_pad_w as usize * out_pad_h as usize * dtype_bytes(sr_out_dtype);
            self.sr_out_buf
                .ensure_size(sr_out_bytes)
                .map_err(|e| e.to_string())?;
        }
        self.rgba_out_buf
            .ensure_size((out_w as usize) * (out_h as usize) * 4)
            .map_err(|e| e.to_string())?;

        let dims_key = (proc_w, proc_h, pad_w, pad_h, rife_in_dtype, rife_order);
        if self.prev_rife_dims != Some(dims_key) {
            self.has_prev_rife = false;
            self.prev_rife_dims = Some(dims_key);
        }

        // 1. Convert current decoded NV12/P016 frame -> rife_curr_buf (aligned NCHW).
        self.ev0.record(stream).map_err(|e| e.to_string())?;
        self.kernels
            .decoded_to_nchw(
                decoded,
                self.rife_curr_buf.ptr(),
                rife_in_dtype,
                pad_w,
                pad_h,
                proc_w,
                proc_h,
                rife_order,
                stream,
            )
            .map_err(|e| e.to_string())?;
        self.ev1.record(stream).map_err(|e| e.to_string())?;
        self.ev1.synchronize().map_err(|e| e.to_string())?;
        let mut cuda_pre_ms = CudaEvent::elapsed_ms(&self.ev0, &self.ev1).unwrap_or(0.0);

        let mut rife_ms = 0.0f32;
        let mut sr_ms = 0.0f32;
        let mut present_ms = 0.0f32;
        let mut frames_presented = 0u32;
        let mut dup_skipped = false;
        let mut scene_cut_bypassed = false;
        let mut interrupted = false;

        let mut active_ep_rife: Option<&'static str> = None;
        let mut active_ep_sr: Option<&'static str> = None;

        // 2. Skip anime duplicate frames & bypass scene cuts on GPU.
        let mut should_interpolate = false;
        let num_elems = 3u32 * pad_w * pad_h;
        if self.has_prev_rife && allow_rife {
            let t_diff = Instant::now();
            let diff: FrameDiffStats = self
                .kernels
                .compute_frame_diff(
                    self.rife_prev_buf.ptr(),
                    self.rife_curr_buf.ptr(),
                    num_elems,
                    rife_in_dtype,
                    &self.diff_scratch_16b,
                    FrameDiffThresholds::default(),
                    stream,
                )
                .map_err(|e| e.to_string())?;
            cuda_pre_ms += t_diff.elapsed().as_secs_f32() * 1000.0;

            if diff.is_duplicate {
                dup_skipped = true;
            } else if diff.is_scene_cut {
                scene_cut_bypassed = true;
            } else {
                should_interpolate = true;
            }
        }

        // 3. Emit interpolated sub-frames cleanly paced across [prev_pts, curr_pts].
        if should_interpolate {
            let prev_pts = self.prev_pts_us.unwrap_or(decoded.pts_us);
            let dt = if decoded.pts_us > prev_pts {
                decoded.pts_us - prev_pts
            } else {
                decoded.duration_us.max(1)
            };

            let prev_ptr = self.rife_prev_buf.ptr();
            let curr_ptr = self.rife_curr_buf.ptr();
            let mid_ptr = self.rife_mid_buf.ptr();
            let q1_ptr = self.rife_q1_buf.ptr();
            let q3_ptr = self.rife_q3_buf.ptr();
            let blend_ptr = self.rife_blend_buf.ptr();

            // Always compute exact midpoint t = 0.50: RIFE(prev, curr -> mid).
            {
                let rife = self.rife_runner.as_mut().unwrap();
                let r_stats = rife
                    .run_with_ptrs(prev_ptr, curr_ptr, mid_ptr, pad_w, pad_h, 0.5, stream, true)
                    .map_err(|e| format!("RIFE midpoint failed: {e}"))?;
                rife_ms += r_stats.gpu_ms;
                active_ep_rife = Some(r_stats.active_ep);
            }

            match fi_mult {
                2 => {
                    let act = self.emit_rife_tensor(
                        decoded,
                        mid_ptr,
                        CachedNchwBuf::RifeMid,
                        rife_out_dtype,
                        rife_order,
                        pad_w,
                        pad_h,
                        out_pad_w,
                        out_pad_h,
                        content_scaled_w,
                        content_scaled_h,
                        use_ai_sr,
                        sr_out_dtype,
                        sr_order,
                        out_w,
                        out_h,
                        post_sharpen,
                        eff,
                        fi_mult,
                        compare,
                        prev_pts + dt / 2,
                        true,
                        sync_interval,
                        &mut cuda_pre_ms,
                        &mut sr_ms,
                        &mut present_ms,
                        &mut frames_presented,
                        active_ep_rife,
                        &mut active_ep_sr,
                        &mut pace_fn,
                    )?;
                    if act == PaceAction::Interrupt {
                        interrupted = true;
                    }
                }
                3 => {
                    // Sub-frame 1 (t = 1/3): q1 = RIFE(prev, mid), blend(q1, mid, 1/3)
                    let pts1 = prev_pts + dt / 3;
                    match pace_fn(pts1, true, false) {
                        PaceAction::Interrupt => {
                            interrupted = true;
                        }
                        PaceAction::SkipSubframe => {}
                        PaceAction::Present => {
                            {
                                let rife = self.rife_runner.as_mut().unwrap();
                                let r_stats = rife
                                    .run_with_ptrs(
                                        prev_ptr, mid_ptr, q1_ptr, pad_w, pad_h, 0.5, stream, true,
                                    )
                                    .map_err(|e| format!("RIFE q1 failed: {e}"))?;
                                rife_ms += r_stats.gpu_ms;
                            }
                            self.kernels
                                .nchw_blend_lerp(
                                    q1_ptr,
                                    mid_ptr,
                                    blend_ptr,
                                    num_elems,
                                    rife_out_dtype,
                                    1.0 / 3.0,
                                    stream,
                                )
                                .map_err(|e| e.to_string())?;
                            let act1 = self.emit_rife_tensor(
                                decoded,
                                blend_ptr,
                                CachedNchwBuf::RifeBlend,
                                rife_out_dtype,
                                rife_order,
                                pad_w,
                                pad_h,
                                out_pad_w,
                                out_pad_h,
                                content_scaled_w,
                                content_scaled_h,
                                use_ai_sr,
                                sr_out_dtype,
                                sr_order,
                                out_w,
                                out_h,
                                post_sharpen,
                                eff,
                                fi_mult,
                                compare,
                                pts1,
                                true,
                                sync_interval,
                                &mut cuda_pre_ms,
                                &mut sr_ms,
                                &mut present_ms,
                                &mut frames_presented,
                                active_ep_rife,
                                &mut active_ep_sr,
                                &mut pace_fn,
                            )?;
                            if act1 == PaceAction::Interrupt {
                                interrupted = true;
                            }
                        }
                    }
                    if !interrupted {
                        // Sub-frame 2 (t = 2/3): q3 = RIFE(mid, curr), blend(mid, q3, 2/3)
                        let pts2 = prev_pts + (dt * 2) / 3;
                        match pace_fn(pts2, true, false) {
                            PaceAction::Interrupt => {
                                interrupted = true;
                            }
                            PaceAction::SkipSubframe => {}
                            PaceAction::Present => {
                                {
                                    let rife = self.rife_runner.as_mut().unwrap();
                                    let r_stats = rife
                                        .run_with_ptrs(
                                            mid_ptr, curr_ptr, q3_ptr, pad_w, pad_h, 0.5, stream,
                                            true,
                                        )
                                        .map_err(|e| format!("RIFE q3 failed: {e}"))?;
                                    rife_ms += r_stats.gpu_ms;
                                }
                                self.kernels
                                    .nchw_blend_lerp(
                                        mid_ptr,
                                        q3_ptr,
                                        blend_ptr,
                                        num_elems,
                                        rife_out_dtype,
                                        2.0 / 3.0,
                                        stream,
                                    )
                                    .map_err(|e| e.to_string())?;
                                let act2 = self.emit_rife_tensor(
                                    decoded,
                                    blend_ptr,
                                    CachedNchwBuf::RifeBlend,
                                    rife_out_dtype,
                                    rife_order,
                                    pad_w,
                                    pad_h,
                                    out_pad_w,
                                    out_pad_h,
                                    content_scaled_w,
                                    content_scaled_h,
                                    use_ai_sr,
                                    sr_out_dtype,
                                    sr_order,
                                    out_w,
                                    out_h,
                                    post_sharpen,
                                    eff,
                                    fi_mult,
                                    compare,
                                    pts2,
                                    true,
                                    sync_interval,
                                    &mut cuda_pre_ms,
                                    &mut sr_ms,
                                    &mut present_ms,
                                    &mut frames_presented,
                                    active_ep_rife,
                                    &mut active_ep_sr,
                                    &mut pace_fn,
                                )?;
                                if act2 == PaceAction::Interrupt {
                                    interrupted = true;
                                }
                            }
                        }
                    }
                }
                _ => {
                    // 4x Recursive Bisection: t = 0.25, 0.50, 0.75
                    let pts_q1 = prev_pts + dt / 4;
                    match pace_fn(pts_q1, true, false) {
                        PaceAction::Interrupt => {
                            interrupted = true;
                        }
                        PaceAction::SkipSubframe => {}
                        PaceAction::Present => {
                            {
                                let rife = self.rife_runner.as_mut().unwrap();
                                let r_stats = rife
                                    .run_with_ptrs(
                                        prev_ptr, mid_ptr, q1_ptr, pad_w, pad_h, 0.5, stream, true,
                                    )
                                    .map_err(|e| format!("RIFE 4x q1 failed: {e}"))?;
                                rife_ms += r_stats.gpu_ms;
                            }
                            let act1 = self.emit_rife_tensor(
                                decoded,
                                q1_ptr,
                                CachedNchwBuf::RifeQ1,
                                rife_out_dtype,
                                rife_order,
                                pad_w,
                                pad_h,
                                out_pad_w,
                                out_pad_h,
                                content_scaled_w,
                                content_scaled_h,
                                use_ai_sr,
                                sr_out_dtype,
                                sr_order,
                                out_w,
                                out_h,
                                post_sharpen,
                                eff,
                                fi_mult,
                                compare,
                                pts_q1,
                                true,
                                sync_interval,
                                &mut cuda_pre_ms,
                                &mut sr_ms,
                                &mut present_ms,
                                &mut frames_presented,
                                active_ep_rife,
                                &mut active_ep_sr,
                                &mut pace_fn,
                            )?;
                            if act1 == PaceAction::Interrupt {
                                interrupted = true;
                            }
                        }
                    }
                    if !interrupted {
                        let pts_mid = prev_pts + dt / 2;
                        let act2 = self.emit_rife_tensor(
                            decoded,
                            mid_ptr,
                            CachedNchwBuf::RifeMid,
                            rife_out_dtype,
                            rife_order,
                            pad_w,
                            pad_h,
                            out_pad_w,
                            out_pad_h,
                            content_scaled_w,
                            content_scaled_h,
                            use_ai_sr,
                            sr_out_dtype,
                            sr_order,
                            out_w,
                            out_h,
                            post_sharpen,
                            eff,
                            fi_mult,
                            compare,
                            pts_mid,
                            true,
                            sync_interval,
                            &mut cuda_pre_ms,
                            &mut sr_ms,
                            &mut present_ms,
                            &mut frames_presented,
                            active_ep_rife,
                            &mut active_ep_sr,
                            &mut pace_fn,
                        )?;
                        if act2 == PaceAction::Interrupt {
                            interrupted = true;
                        }
                    }
                    if !interrupted {
                        let pts_q3 = prev_pts + (dt * 3) / 4;
                        match pace_fn(pts_q3, true, false) {
                            PaceAction::Interrupt => {
                                interrupted = true;
                            }
                            PaceAction::SkipSubframe => {}
                            PaceAction::Present => {
                                {
                                    let rife = self.rife_runner.as_mut().unwrap();
                                    let r_stats = rife
                                        .run_with_ptrs(
                                            mid_ptr, curr_ptr, q3_ptr, pad_w, pad_h, 0.5, stream,
                                            true,
                                        )
                                        .map_err(|e| format!("RIFE 4x q3 failed: {e}"))?;
                                    rife_ms += r_stats.gpu_ms;
                                }
                                let act3 = self.emit_rife_tensor(
                                    decoded,
                                    q3_ptr,
                                    CachedNchwBuf::RifeQ3,
                                    rife_out_dtype,
                                    rife_order,
                                    pad_w,
                                    pad_h,
                                    out_pad_w,
                                    out_pad_h,
                                    content_scaled_w,
                                    content_scaled_h,
                                    use_ai_sr,
                                    sr_out_dtype,
                                    sr_order,
                                    out_w,
                                    out_h,
                                    post_sharpen,
                                    eff,
                                    fi_mult,
                                    compare,
                                    pts_q3,
                                    true,
                                    sync_interval,
                                    &mut cuda_pre_ms,
                                    &mut sr_ms,
                                    &mut present_ms,
                                    &mut frames_presented,
                                    active_ep_rife,
                                    &mut active_ep_sr,
                                    &mut pace_fn,
                                )?;
                                if act3 == PaceAction::Interrupt {
                                    interrupted = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        // 4. Emit source frame at decoded.pts_us.
        if !interrupted {
            let curr_ptr = self.rife_curr_buf.ptr();
            let act_curr = self.emit_rife_tensor(
                decoded,
                curr_ptr,
                CachedNchwBuf::RifePrev,
                rife_in_dtype,
                rife_order,
                pad_w,
                pad_h,
                out_pad_w,
                out_pad_h,
                content_scaled_w,
                content_scaled_h,
                use_ai_sr,
                sr_out_dtype,
                sr_order,
                out_w,
                out_h,
                post_sharpen,
                eff,
                fi_mult,
                compare,
                decoded.pts_us,
                false,
                sync_interval,
                &mut cuda_pre_ms,
                &mut sr_ms,
                &mut present_ms,
                &mut frames_presented,
                active_ep_rife,
                &mut active_ep_sr,
                &mut pace_fn,
            )?;
            if act_curr == PaceAction::Interrupt {
                interrupted = true;
            }
        }

        if !interrupted {
            // 5. Swap curr -> prev only once the decoded source frame was presented.
            std::mem::swap(&mut self.rife_prev_buf, &mut self.rife_curr_buf);
            self.has_prev_rife = true;
            self.prev_pts_us = Some(decoded.pts_us);
        } else if frames_presented > 0 {
            self.has_prev_rife = false;
            self.prev_pts_us = None;
            self.cached_render = None;
        } else if self
            .cached_render
            .as_ref()
            .is_some_and(|c| c.buf != CachedNchwBuf::RifePrev)
        {
            self.cached_render = None;
        }

        let ep_final = format_enhance_ep(
            eff,
            fi_mult,
            active_ep_rife.or_else(|| self.rife_runner.as_ref().map(|r| r.active_ep())),
            active_ep_sr.or_else(|| self.sr_runner.as_ref().map(|s| s.active_ep())),
        );
        self.last_output_width = out_w;
        self.last_output_height = out_h;
        self.last_active_ep = ep_final.clone();

        Ok(FrameStepMetrics {
            cuda_pre_ms,
            rife_ms,
            sr_ms,
            present_ms,
            total_gpu_ms: cuda_pre_ms + rife_ms + sr_ms + present_ms,
            output_width: out_w,
            output_height: out_h,
            active_ep: ep_final,
            frames_presented,
            dup_skipped,
            scene_cut_bypassed,
            interrupted,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_rife_tensor<F>(
        &mut self,
        decoded: &DecodedGpuFrame,
        src_ptr: CuDevicePtr,
        fallback_cache_tag: CachedNchwBuf,
        src_dtype: TensorDtype,
        src_order: ChannelOrder,
        pad_w: u32,
        pad_h: u32,
        out_pad_w: u32,
        out_pad_h: u32,
        content_scaled_w: u32,
        content_scaled_h: u32,
        use_ai_sr: bool,
        sr_out_dtype: TensorDtype,
        sr_order: ChannelOrder,
        out_w: u32,
        out_h: u32,
        sharpen: AnimeSharpenConfig,
        eff: EnhanceConfig,
        fi_mult: u8,
        compare: CompareConfig,
        target_pts_us: i64,
        is_subframe: bool,
        sync_interval: u32,
        cuda_pre_ms: &mut f32,
        sr_ms: &mut f32,
        present_ms: &mut f32,
        frames_presented: &mut u32,
        active_ep_rife: Option<&'static str>,
        active_ep_sr: &mut Option<&'static str>,
        pace_fn: &mut F,
    ) -> Result<PaceAction, String>
    where
        F: FnMut(i64, bool, bool) -> PaceAction,
    {
        if is_subframe {
            match pace_fn(target_pts_us, true, false) {
                PaceAction::Present => {}
                other => return Ok(other),
            }
        }

        let stream = self.stream.handle();
        let (tensor_ptr, dtype, order, cache_tag) = if use_ai_sr {
            let sr = self.sr_runner.as_mut().unwrap();
            let s_stats = sr
                .run_with_ptrs(src_ptr, self.sr_out_buf.ptr(), pad_w, pad_h, stream, true)
                .map_err(|e| format!("SR inference failed: {e}"))?;
            *sr_ms += s_stats.gpu_ms;
            *active_ep_sr = Some(s_stats.active_ep);
            (
                self.sr_out_buf.ptr(),
                sr_out_dtype,
                sr_order,
                CachedNchwBuf::SrOut,
            )
        } else {
            (src_ptr, src_dtype, src_order, fallback_cache_tag)
        };

        self.ev0.record(stream).map_err(|e| e.to_string())?;
        self.postprocess_nchw_to_rgba_scaled(
            decoded,
            tensor_ptr,
            dtype,
            out_pad_w,
            out_pad_h,
            content_scaled_w,
            content_scaled_h,
            order,
            out_w,
            out_h,
            sharpen,
            compare,
        )?;
        self.ev1.record(stream).map_err(|e| e.to_string())?;
        self.ev1.synchronize().map_err(|e| e.to_string())?;
        *cuda_pre_ms += CudaEvent::elapsed_ms(&self.ev0, &self.ev1).unwrap_or(0.0);

        match pace_fn(target_pts_us, is_subframe, true) {
            PaceAction::Present => {}
            other => {
                if use_ai_sr {
                    self.cached_render = None;
                }
                return Ok(other);
            }
        }

        *present_ms += self.present_rgba_out(out_w, out_h, sync_interval)?;
        *frames_presented += 1;

        let ep_now = format_enhance_ep(
            eff,
            fi_mult,
            active_ep_rife.or_else(|| self.rife_runner.as_ref().map(|r| r.active_ep())),
            active_ep_sr.or_else(|| self.sr_runner.as_ref().map(|s| s.active_ep())),
        );
        self.cached_render = Some(CachedNchwRender {
            sr_enabled: eff.sr_enabled,
            sr_mode: eff.sr_mode,
            sr_quality: eff.sr_quality,
            fi_enabled: eff.fi_enabled,
            fi_resolution: eff.fi_resolution,
            out_w,
            out_h,
            buf: cache_tag,
            dtype,
            order,
            tensor_w: out_pad_w,
            tensor_h: out_pad_h,
            content_w: content_scaled_w,
            content_h: content_scaled_h,
            sharpen,
            active_ep: ep_now,
        });

        Ok(PaceAction::Present)
    }

    #[allow(clippy::too_many_arguments)]
    fn postprocess_nchw_to_rgba_scaled(
        &mut self,
        original: &DecodedGpuFrame,
        src_nchw: CuDevicePtr,
        dtype: TensorDtype,
        tensor_w: u32,
        tensor_h: u32,
        content_w: u32,
        content_h: u32,
        order: ChannelOrder,
        out_w: u32,
        out_h: u32,
        sharpen: AnimeSharpenConfig,
        compare: CompareConfig,
    ) -> Result<(), String> {
        let stream = self.stream.handle();
        let pitch = out_w * 4;
        let needed = (pitch as usize) * (out_h as usize);
        self.rgba_out_buf
            .ensure_size(needed)
            .map_err(|e| e.to_string())?;

        let exact_1to1 = content_w == out_w
            && content_h == out_h
            && sharpen.sharpen_strength <= 1e-5
            && sharpen.line_darken <= 1e-5;

        if exact_1to1 {
            if compare.enabled {
                self.kernels
                    .compare_split_by_ratio(
                        original,
                        src_nchw,
                        dtype,
                        tensor_w,
                        tensor_h,
                        order,
                        self.rgba_out_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        compare.split_ratio,
                        stream,
                    )
                    .map_err(|e| e.to_string())
            } else {
                self.kernels
                    .nchw_to_rgba8(
                        src_nchw,
                        dtype,
                        tensor_w,
                        tensor_h,
                        self.rgba_out_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        order,
                        stream,
                    )
                    .map_err(|e| e.to_string())
            }
        } else {
            self.kernels
                .nchw_resize_sharpen_to_rgba8(
                    src_nchw,
                    dtype,
                    tensor_w,
                    tensor_h,
                    content_w,
                    content_h,
                    order,
                    self.rgba_out_buf.ptr(),
                    pitch,
                    out_w,
                    out_h,
                    sharpen,
                    stream,
                )
                .map_err(|e| e.to_string())?;
            if compare.enabled {
                self.rgba_orig_buf
                    .ensure_size(needed)
                    .map_err(|e| e.to_string())?;
                self.kernels
                    .decoded_to_rgba8(
                        original,
                        self.rgba_orig_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        stream,
                    )
                    .map_err(|e| e.to_string())?;
                let split_x =
                    ((out_w as f32) * compare.split_ratio.clamp(0.0, 1.0)).round() as u32;
                self.launch_compare_rgba8(
                    self.rgba_orig_buf.ptr(),
                    self.rgba_out_buf.ptr(),
                    pitch,
                    out_w,
                    out_h,
                    split_x,
                    stream,
                )?;
            }
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_compare_rgba8(
        &self,
        orig_rgba: CuDevicePtr,
        dst_rgba: CuDevicePtr,
        mut pitch_bytes: u32,
        mut out_w: u32,
        mut out_h: u32,
        mut split_x: u32,
        stream: cuda_types::CuStreamHandle,
    ) -> Result<(), String> {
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
            self.compare_rgba_fn
                .launch(
                    [out_w.div_ceil(16), out_h.div_ceil(16), 1],
                    [16, 16, 1],
                    0,
                    stream,
                    &mut params,
                )
                .map_err(|e| e.to_string())
        }
    }
}

fn format_enhance_ep(
    eff: EnhanceConfig,
    fi_mult: u8,
    rife_ep: Option<&'static str>,
    sr_ep: Option<&'static str>,
) -> String {
    let base = match (eff.uses_ai_sr(), eff.fi_enabled) {
        (false, false) => "CUDA Native",
        (true, false) => sr_ep.unwrap_or("TensorRT FP16"),
        (false, true) => rife_ep.unwrap_or("CUDA EP"),
        (true, true) => match (rife_ep, sr_ep) {
            (Some(r), Some(s)) if r.contains("TensorRT") || s.contains("TensorRT") => {
                "TensorRT FP16"
            }
            (_, Some(s)) => s,
            (Some(r), None) => r,
            (None, None) => "CUDA Native",
        },
    };
    if eff.fi_enabled {
        format!("{base} · {fi_mult}× FI")
    } else {
        base.to_string()
    }
}

#[inline]
fn dtype_bytes(dtype: TensorDtype) -> usize {
    match dtype {
        TensorDtype::Fp16 => 2,
        TensorDtype::Fp32 => 4,
    }
}

#[inline]
fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

#[inline]
fn lcm_u32(a: u32, b: u32) -> u32 {
    let a = a.max(1);
    let b = b.max(1);
    (a / gcd_u32(a, b)).saturating_mul(b)
}

#[inline]
fn map_channel_order(order: ai_pipeline::ChannelOrder) -> ChannelOrder {
    match order {
        ai_pipeline::ChannelOrder::Rgb => ChannelOrder::Rgb,
        ai_pipeline::ChannelOrder::Bgr => ChannelOrder::Bgr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cuda_types::{FiMode, TargetScale};
    use nvdec::{Demuxer, GpuFrame, NvdecConfig, NvdecDecoder};
    use std::path::Path;

    fn decode_sample_frames(
        cuda_ctx: cuda_types::CuContextHandle,
        max_frames: usize,
    ) -> Option<(u32, u32, f32, NvdecDecoder, Vec<GpuFrame>)> {
        let test_mp4 = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../player/e2e/fixtures/test.mp4");
        if !test_mp4.is_file() {
            return None;
        }
        let mut demuxer = Demuxer::open(&test_mp4).ok()?;
        let info = demuxer.info().clone();
        let mut cfg = NvdecConfig::new(info.codec);
        cfg.cuda_context = Some(cuda_ctx);
        cfg.color_override = Some(info.color);
        cfg.default_duration_us = (1_000_000.0 / info.fps.max(1.0)).round() as i64;
        let mut decoder = NvdecDecoder::new(cfg).ok()?;
        let mut frames = Vec::new();
        while frames.len() < max_frames {
            match demuxer.next_video_packet().ok()? {
                Some(pkt) => {
                    for f in decoder.decode_packet(&pkt).ok()? {
                        frames.push(f);
                        if frames.len() >= max_frames {
                            break;
                        }
                    }
                }
                None => {
                    frames.extend(decoder.drain().ok()?);
                    break;
                }
            }
        }
        if frames.is_empty() {
            return None;
        }
        Some((info.width, info.height, info.fps as f32, decoder, frames))
    }

    #[test]
    fn lcm_u32_aligns_both_factors() {
        assert_eq!(lcm_u32(64, 16), 64);
        assert_eq!(lcm_u32(64, 48), 192);
        assert_eq!(lcm_u32(16, 24), 48);
    }

    #[test]
    fn offscreen_enhance_matrix_and_rife_cache_and_compare() {
        let Ok(mut pipeline) = GpuVideoPipeline::new_offscreen(1280, 720) else {
            return;
        };
        let Some((w, h, fps, _decoder, frames)) =
            decode_sample_frames(pipeline.cuda_context().handle(), 4)
        else {
            return;
        };

        // Guard against capturing when no active video frame is present.
        assert!(pipeline.capture_frame_rgba(true, None, false).is_err());
        assert!(pipeline.capture_frame_rgba(false, None, false).is_err());

        let f0 = &frames[0];
        let cmp_half = CompareConfig {
            enabled: true,
            split_ratio: 0.5,
        };

        // Test every SrQuality, SrMode, and TargetScale variant during play & paused compare redraw.
        for quality in [
            SrQuality::Fast,
            SrQuality::Balanced,
            SrQuality::Quality,
            SrQuality::Ultra,
        ] {
            for mode in [
                SrMode::A,
                SrMode::B,
                SrMode::C,
                SrMode::Aa,
                SrMode::Bb,
                SrMode::Ca,
            ] {
                let cfg = EnhanceConfig {
                    sr_enabled: true,
                    sr_mode: mode,
                    sr_quality: quality,
                    target_scale: TargetScale::X2,
                    fi_enabled: false,
                    fi_resolution: FiResolution::P720,
                    fi_mode: FiMode::Multiplier,
                    fi_multiplier: 2,
                    fi_target_fps: 60,
                };
                let (ew, eh) = cfg.resolve_output_dims(w, h);
                let step = pipeline
                    .process_and_present_enhance(
                        f0,
                        cfg,
                        fps,
                        CompareConfig::default(),
                        0,
                        false,
                        |_| true,
                    )
                    .unwrap_or_else(|e| panic!("SR step failed at {quality:?}/{mode:?}: {e}"));
                assert_eq!((step.output_width, step.output_height), (ew, eh));
                assert_eq!(pipeline.last_output_dims(), (ew, eh));

                let redraw = pipeline
                    .redraw_paused_enhance(f0, cfg, cmp_half, 0)
                    .unwrap_or_else(|e| panic!("paused redraw failed at {quality:?}/{mode:?}: {e}"));
                assert_eq!((redraw.output_width, redraw.output_height), (ew, eh));
            }
        }

        for scale in [
            TargetScale::Native,
            TargetScale::X2,
            TargetScale::X4,
            TargetScale::X8,
            TargetScale::P720,
            TargetScale::P1080,
            TargetScale::P1440,
            TargetScale::P2160,
        ] {
            let cfg = EnhanceConfig {
                sr_enabled: true,
                sr_mode: SrMode::A,
                sr_quality: SrQuality::Balanced,
                target_scale: scale,
                fi_enabled: false,
                fi_resolution: FiResolution::P720,
                fi_mode: FiMode::Multiplier,
                fi_multiplier: 2,
                fi_target_fps: 60,
            };
            let (ew, eh) = cfg.resolve_output_dims(w, h);
            let step = pipeline
                .process_and_present_enhance(f0, cfg, fps, cmp_half, 0, false, |_| true)
                .expect("scale step");
            assert_eq!((step.output_width, step.output_height), (ew, eh));
        }

        // Original vs upscaled capture_frame_rgba sanity.
        let (orig_w, orig_h, orig_up, orig_rgba) = pipeline
            .capture_frame_rgba(true, Some(f0), true)
            .expect("capture original");
        assert_eq!((orig_w, orig_h, orig_up), (w, h, false));
        assert_eq!(orig_rgba.len(), (w * h * 4) as usize);

        // Present 2x upscaled frame cleanly without compare overlay.
        let up_cfg = EnhanceConfig {
            sr_enabled: true,
            sr_mode: SrMode::Aa,
            sr_quality: SrQuality::Quality,
            target_scale: TargetScale::X2,
            fi_enabled: false,
            fi_resolution: FiResolution::P720,
            fi_mode: FiMode::Multiplier,
            fi_multiplier: 2,
            fi_target_fps: 60,
        };
        let (up_ew, up_eh) = up_cfg.resolve_output_dims(w, h);
        pipeline
            .process_and_present_enhance(f0, up_cfg, fps, CompareConfig::default(), 0, false, |_| {
                true
            })
            .expect("present 2x");
        let (cap_w, cap_h, cap_up, cap_rgba) = pipeline
            .capture_frame_rgba(false, Some(f0), true)
            .expect("capture upscaled");
        assert_eq!((cap_w, cap_h, cap_up), (up_ew, up_eh, true));
        assert!(cap_rgba.chunks_exact(4).any(|px| px[0] > 0 || px[1] > 0 || px[2] > 0));

        // Frame Interpolation modes: Multiplier 2/3/4 + TargetFps 60/120/144/170 + Resolutions 480p/720p/1080p.
        if frames.len() >= 3 {
            let fi_configs = [
                (FiMode::Multiplier, 2, 60, FiResolution::P480),
                (FiMode::Multiplier, 3, 60, FiResolution::P720),
                (FiMode::Multiplier, 4, 60, FiResolution::P1080),
                (FiMode::TargetFps, 2, 60, FiResolution::P720),
                (FiMode::TargetFps, 2, 120, FiResolution::P720),
                (FiMode::TargetFps, 2, 144, FiResolution::P720),
                (FiMode::TargetFps, 2, 170, FiResolution::P720),
            ];
            for (fi_mode, fi_mult, fi_target_fps, fi_res) in fi_configs {
                pipeline.reset_temporal();
                let mut cfg = EnhanceConfig {
                    sr_enabled: true,
                    sr_mode: SrMode::A,
                    sr_quality: SrQuality::Balanced,
                    target_scale: TargetScale::X2,
                    fi_enabled: true,
                    fi_resolution: fi_res,
                    fi_mode,
                    fi_multiplier: fi_mult,
                    fi_target_fps,
                };
                let _ = pipeline
                    .process_and_present_enhance(&frames[0], cfg, fps, CompareConfig::default(), 0, true, |_| true)
                    .expect("FI frame 0");
                let m1 = pipeline
                    .process_and_present_enhance(&frames[1], cfg, fps, CompareConfig::default(), 0, true, |_| true)
                    .expect("FI frame 1");
                assert!(m1.frames_presented >= 1);

                // Paused compare drag + turning FI off while paused must recompute cleanly.
                let cmp = pipeline
                    .redraw_paused_enhance(&frames[1], cfg, cmp_half, 0)
                    .expect("paused FI compare");
                assert_eq!(cmp.frames_presented, 1);

                cfg.fi_enabled = false;
                let off_redraw = pipeline
                    .redraw_paused_enhance(&frames[1], cfg, cmp_half, 0)
                    .expect("paused FI off redraw");
                assert!(!off_redraw.active_ep.contains("FI"));
            }

            // Interrupt before presentation must not leak frames_presented or corrupt state.
            pipeline.reset_temporal();
            let int_cfg = EnhanceConfig {
                sr_enabled: true,
                sr_mode: SrMode::A,
                sr_quality: SrQuality::Balanced,
                target_scale: TargetScale::X2,
                fi_enabled: true,
                fi_resolution: FiResolution::P720,
                fi_mode: FiMode::Multiplier,
                fi_multiplier: 2,
                fi_target_fps: 60,
            };
            let _ = pipeline
                .process_and_present_enhance(&frames[0], int_cfg, fps, CompareConfig::default(), 0, true, |_| true)
                .expect("pre-interrupt frame");
            let int_res = pipeline
                .process_and_present_enhance_paced(
                    &frames[1],
                    int_cfg,
                    fps,
                    CompareConfig::default(),
                    0,
                    true,
                    |_, _, _| PaceAction::Interrupt,
                )
                .expect("interrupted step");
            assert!(int_res.interrupted);
            assert_eq!(int_res.frames_presented, 0);
        }

        pipeline.clear_black();
        assert_eq!(pipeline.last_output_dims(), (0, 0));
        assert_eq!(pipeline.last_active_ep(), "CUDA Native");
        drop(frames);
    }
}

