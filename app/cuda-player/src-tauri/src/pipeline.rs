mod details;
mod roi;
use ai_pipeline::{RifeProfileTier, RifeRunner, SrModelTier, SrRunner};
use cuda_core::{
    align_up, Anime4kConfig, Anime4kWorkspace, AnimeSharpenConfig, ChannelOrder, CudaBuffer,
    CudaContext, CudaEvent, CudaStream, FrameDiffThresholds, VideoCudaKernels,
};
use cuda_types::{
    AiMode, CompareConfig, CuDevicePtr, CuStreamHandle, DecodedGpuFrame, EnhanceConfig,
    FiResolution, FrameDiffStats, SrMode, SrQuality, TensorDtype,
};
use d3d11_present::{CapturedFrame, CudaD3D11Presenter};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FallbackState {
    None,
    SrFallback,
    RifeFallback,
    RifeAndSrFallback,
}

impl FallbackState {
    fn suffix(self) -> &'static str {
        match self {
            FallbackState::None => "",
            FallbackState::SrFallback => " (SR fallback)",
            FallbackState::RifeFallback => " (RIFE fallback)",
            FallbackState::RifeAndSrFallback => " (RIFE fallback, SR fallback)",
        }
    }
}

#[inline]
fn sr_tier_for_quality(cfg: EnhanceConfig) -> Option<SrModelTier> {
    if !cfg.sr_enabled {
        return None;
    }
    match cfg.sr_quality {
        SrQuality::Quality => Some(SrModelTier::Default),
        SrQuality::Ultra => Some(SrModelTier::Ultra),
        SrQuality::Fast | SrQuality::Balanced => None,
    }
}

#[inline]
fn sr_mode_label(mode: SrMode) -> &'static str {
    match mode {
        SrMode::A => "Mode A",
        SrMode::B => "Mode B",
        SrMode::C => "Mode C",
        SrMode::Aa => "Mode A+A",
        SrMode::Bb => "Mode B+B",
        SrMode::Ca => "Mode C+A",
    }
}

#[inline]
fn extended_scale(cfg: EnhanceConfig) -> bool {
    matches!(cfg.target_scale, cuda_types::TargetScale::X16 | cuda_types::TargetScale::X32)
}

fn extra_sr_pass(cfg: EnhanceConfig, content_w: u32, out_w: u32) -> Option<Anime4kConfig> {
    if !extended_scale(cfg) || cfg.fi_enabled || out_w < content_w * 4 {
        return None;
    }
    // SPANF3 already cleaned and sharpened the source. Use the small CNN for
    // the remaining doublings, with a restrained first restoration pass.
    let mut cfg = Anime4kConfig::from_enhance(SrQuality::Balanced, SrMode::A);
    cfg.sharpen_strength *= 0.25;
    cfg.line_darken *= 0.25;
    cfg.thin_strength = 0.0;
    cfg.clamp_highlights = 0.0;
    Some(cfg)
}

fn frame_uses_ai_sr(cfg: EnhanceConfig, frame_dims: Option<(u32, u32)>) -> bool {
    if !cfg.uses_ai_sr() {
        return false;
    }
    let Some((w, h)) = frame_dims else {
        return true;
    };
    // FI resolution must never qualify a downsampled source for native SR.
    w <= 1920 && h <= 1080
}

// Assign each original frame to its nearest output tick. Use absolute PTS rather
// than accumulating rounded durations, so seeking and fractional rates don't drift.
#[derive(Clone, Copy)]
struct TargetGrid {
    hz: i128,
    end: i128,
    count: u8,
}

impl TargetGrid {
    fn new(prev: i64, curr: i64, fps: u16) -> Self {
        let hz = i128::from(fps.max(1));
        let tick = |pts: i64| (i128::from(pts) * hz + 500_000).div_euclid(1_000_000);
        let end = tick(curr);
        // Bound work across PTS gaps (170 fps at the minimum supported 5 fps).
        let count = (end - tick(prev)).clamp(1, 34) as u8;
        Self { hz, end, count }
    }

    fn pts(self, before_end: u8) -> i64 {
        let tick = self.end - i128::from(before_end);
        ((tick * 1_000_000 + self.hz / 2).div_euclid(self.hz))
            .clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }
}

fn overload_plan(
    budget_ms: f32,
    rife_ms: f32,
    sr_ms: f32,
    mult: u8,
    mode: SrMode,
    mma: bool,
    fi_pixel_ratio: f32,
) -> (SrQuality, bool) {
    // RTX 4060 1080p -> 4K with headroom, scaled by actual FI processing pixel area
    // so 480p/720p subframes keep clean 8ch Quality VL instead of dropping to 4ch Balanced.
    let base_quality_ms = match (mma, mode) {
        (true, SrMode::C) => 6.0,
        (true, SrMode::A | SrMode::B) => 11.0,
        (true, _) => 15.0,
        (false, SrMode::C) => 9.0,
        (false, _) => 17.0,
    };
    let area_scale = fi_pixel_ratio.clamp(0.30, 1.0);
    let quality_ms = base_quality_ms * area_scale;
    let balanced_ms = 4.5 * area_scale.max(0.45);
    let remaining = budget_ms * 0.96 - rife_ms;
    let subframes = f32::from(mult.saturating_sub(1));
    if sr_ms + subframes * quality_ms <= remaining {
        (SrQuality::Quality, true)
    } else if sr_ms + subframes * balanced_ms <= remaining {
        (SrQuality::Balanced, true)
    } else if f32::from(mult) * quality_ms <= remaining {
        (SrQuality::Quality, false)
    } else {
        (SrQuality::Balanced, false)
    }
}

fn fi_label(cfg: EnhanceConfig, mult: u8) -> String {
    if cfg.fi_mode == cuda_types::FiMode::TargetFps {
        format!("{} fps target FI", cfg.fi_target_fps)
    } else {
        format!("{mult}× FI")
    }
}

fn playback_config(mut cfg: EnhanceConfig, fps: f32) -> EnhanceConfig {
    cfg = cfg.sanitized();
    cfg.fi_enabled = cfg.resolve_fi_multiplier(fps) > 1;
    cfg
}

#[inline]
fn env_flag_enabled(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let s = v.trim();
            !(s == "0" || s.eq_ignore_ascii_case("false") || s.eq_ignore_ascii_case("off"))
        }
        Err(_) => default,
    }
}

#[inline]
pub(crate) fn fi_occlusion_fix_enabled() -> bool {
    env_flag_enabled("CUDA_PLAYER_FI_OCCLUSION_FIX", true)
}

#[inline]
pub(crate) fn fi_ink_match_enabled() -> bool {
    env_flag_enabled("CUDA_PLAYER_FI_INK_MATCH", true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CachedNchwBuf {
    SrOut,
    SrSubOut,
    RifeMid,
    RifePrev,
    RifeQ1,
    RifeQ3,
    RifeBlend,
    RifeClean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SrKfInputSource {
    SrInBuf,
    RifePrevBuf { gen: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SrCacheKey {
    sr_tier: Option<SrModelTier>,
    sr_quality: SrQuality,
    sr_mode: SrMode,
    in_dtype: TensorDtype,
    out_dtype: TensorDtype,
    order: ChannelOrder,
    scale: u32,
    pad_w: u32,
    pad_h: u32,
    content_w: u32,
    content_h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SrKfCache {
    key: SrCacheKey,
    input_source: SrKfInputSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SrSubCache {
    key: SrCacheKey,
}

#[derive(Debug, Default)]
struct FiStepSrState {
    dup_skipped: bool,
    sr_ran: bool,
    kf_rife_sr_key: Option<SrCacheKey>,
    active_ep_sr: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SrRoiStats {
    pub kf_total: u64,
    pub kf_held: u64,
    pub kf_patch: u64,
    pub kf_full: u64,
    pub kf_patch_area_sum: f64,
    pub sub_total: u64,
    pub sub_held: u64,
    pub sub_patch: u64,
    pub sub_full: u64,
    pub sub_patch_area_sum: f64,
}

fn env_truthy(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|v| {
        let trimmed = v.trim();
        trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
    })
}

fn env_u32(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.trim().parse::<u32>().ok()
}

#[derive(Debug, Clone)]
struct CachedNchwRender {
    src_pts_us: i64,
    src_luma_ptr: u64,
    src_chroma_ptr: u64,
    src_w: u32,
    src_h: u32,
    is_subframe: bool,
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
    a4k_cfg: Option<Anime4kConfig>,
    active_ep: String,
}

impl CachedNchwRender {
    #[inline]
    fn matches_source(&self, decoded: &DecodedGpuFrame) -> bool {
        !self.is_subframe
            && self.src_pts_us == decoded.pts_us
            && self.src_luma_ptr == decoded.luma_ptr
            && self.src_chroma_ptr == decoded.chroma_ptr
            && self.src_w == decoded.width
            && self.src_h == decoded.height
    }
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
            sharpen_strength: 0.24,
            line_darken: 0.08,
        },
        SrQuality::Ultra => AnimeSharpenConfig {
            sharpen_strength: 0.42,
            line_darken: 0.14,
        },
    };
    let (s_mul, d_mul) = match mode {
        SrMode::A => (1.0, 1.0),
        SrMode::B => (0.78, 0.68),
        SrMode::C => (0.58, 0.42),
        SrMode::Aa => (1.24, 1.28),
        SrMode::Bb => (0.90, 0.82),
        SrMode::Ca => (1.14, 1.18),
    };
    AnimeSharpenConfig {
        sharpen_strength: (base.sharpen_strength * s_mul).clamp(0.0, 1.5),
        line_darken: (base.line_darken * d_mul).clamp(0.0, 0.6),
    }
}

#[inline]
fn nchw_conditioning_for_enhance(quality: SrQuality, mode: SrMode) -> (f32, f32, f32, f32) {
    let scale = if quality == SrQuality::Ultra {
        1.15f32
    } else {
        0.90f32
    };
    match mode {
        SrMode::A => (0.0, 0.0, (0.65 * scale).min(1.0), (0.14 * scale).min(0.45)),
        SrMode::Aa => (0.25, 0.0, (0.80 * scale).min(1.0), (0.28 * scale).min(0.45)),
        SrMode::B => (0.48, 0.18, (0.55 * scale).min(1.0), 0.0),
        SrMode::Bb => (0.65, 0.30, (0.65 * scale).min(1.0), (0.10 * scale).min(0.45)),
        SrMode::C => (0.80, 0.58, (0.50 * scale).min(1.0), 0.0),
        SrMode::Ca => (0.72, 0.45, (0.65 * scale).min(1.0), (0.24 * scale).min(0.45)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimingKind {
    CudaPrePost,
    Rife,
    Sr,
}

struct TimingSpan {
    start: CudaEvent,
    end: CudaEvent,
    kind: TimingKind,
}

struct TimingSlot {
    spans: Vec<TimingSpan>,
    used: usize,
    generation: u64,
    sr_epoch: u64,
    in_flight: bool,
}

impl TimingSlot {
    fn new() -> Self {
        Self {
            spans: Vec::with_capacity(8),
            used: 0,
            generation: 0,
            sr_epoch: 0,
            in_flight: false,
        }
    }
}

const TIMING_RING_LEN: usize = 8;

#[inline]
fn ema_ms(prev: f32, sample: f32) -> f32 {
    if !sample.is_finite() || sample <= 0.0 {
        prev
    } else if prev <= 0.0001 {
        sample
    } else {
        prev * 0.70 + sample * 0.30
    }
}

/// Non-blocking GPU event ring that harvests completed frame timings 1+ frames behind
/// without stalling CUDA stream submission mid-frame.
struct TimingRing {
    slots: Vec<TimingSlot>,
    head: usize,
    tail: usize,
    generation: u64,
    sr_epoch: u64,
    last_pre_ms: f32,
    last_rife_ms: f32,
    last_sr_ms: f32,
    ema_rife_call_ms: f32,
    ema_sr_call_ms: f32,
    ema_post_call_ms: f32,
}

impl TimingRing {
    fn new() -> Self {
        let mut slots = Vec::with_capacity(TIMING_RING_LEN);
        for _ in 0..TIMING_RING_LEN {
            slots.push(TimingSlot::new());
        }
        Self {
            slots,
            head: 0,
            tail: 0,
            generation: 0,
            sr_epoch: 0,
            last_pre_ms: 0.0,
            last_rife_ms: 0.0,
            last_sr_ms: 0.0,
            ema_rife_call_ms: 0.0,
            ema_sr_call_ms: 0.0,
            ema_post_call_ms: 0.0,
        }
    }

    fn harvest_completed(&mut self) {
        loop {
            let slot = &mut self.slots[self.tail];
            if !slot.in_flight || slot.used == 0 {
                break;
            }
            let last_idx = slot.used - 1;
            let last_span = &slot.spans[last_idx];
            let Ok(last_ms) = CudaEvent::elapsed_ms(&last_span.start, &last_span.end) else {
                // Still executing on GPU; return immediately without blocking.
                break;
            };
            if slot.generation == self.generation {
                let mut pre_ms = 0.0f32;
                let mut pre_calls = 0u32;
                let mut rife_ms = 0.0f32;
                let mut rife_calls = 0u32;
                let mut sr_ms = 0.0f32;
                let mut sr_calls = 0u32;
                for i in 0..slot.used {
                    let sp = &slot.spans[i];
                    let ms = if i == last_idx {
                        last_ms
                    } else {
                        CudaEvent::elapsed_ms(&sp.start, &sp.end).unwrap_or(0.0)
                    };
                    match sp.kind {
                        TimingKind::CudaPrePost => {
                            pre_ms += ms.max(0.0);
                            pre_calls += 1;
                        }
                        TimingKind::Rife => {
                            rife_ms += ms.max(0.0);
                            rife_calls += 1;
                        }
                        TimingKind::Sr => {
                            sr_ms += ms.max(0.0);
                            sr_calls += 1;
                        }
                    }
                }
                self.last_pre_ms = pre_ms;
                self.last_rife_ms = if rife_calls > 0 { rife_ms } else { 0.0 };
                self.last_sr_ms = if sr_calls > 0 { sr_ms } else { 0.0 };
                if rife_calls > 0 {
                    self.ema_rife_call_ms =
                        ema_ms(self.ema_rife_call_ms, rife_ms / (rife_calls as f32));
                }
                if sr_calls > 0 && slot.sr_epoch == self.sr_epoch {
                    self.ema_sr_call_ms = ema_ms(self.ema_sr_call_ms, sr_ms / (sr_calls as f32));
                }
                if pre_calls > 0 {
                    self.ema_post_call_ms =
                        ema_ms(self.ema_post_call_ms, pre_ms / (pre_calls as f32));
                }
            }
            slot.in_flight = false;
            slot.used = 0;
            self.tail = (self.tail + 1) % self.slots.len();
            if self.tail == self.head {
                break;
            }
        }
    }

    fn begin_frame(&mut self) -> Option<usize> {
        self.harvest_completed();
        let slot = &mut self.slots[self.head];
        if slot.in_flight {
            return None;
        }
        slot.used = 0;
        slot.generation = self.generation;
        slot.sr_epoch = self.sr_epoch;
        Some(self.head)
    }

    fn start_span(
        &mut self,
        ctx: &CudaContext,
        slot_idx: Option<usize>,
        kind: TimingKind,
        stream: CuStreamHandle,
    ) -> Result<Option<usize>, String> {
        let Some(idx) = slot_idx else {
            return Ok(None);
        };
        let slot = &mut self.slots[idx];
        let sidx = slot.used;
        if sidx >= slot.spans.len() {
            let start = ctx.create_event().map_err(|e| e.to_string())?;
            let end = ctx.create_event().map_err(|e| e.to_string())?;
            slot.spans.push(TimingSpan { start, end, kind });
        } else {
            slot.spans[sidx].kind = kind;
        }
        slot.spans[sidx]
            .start
            .record(stream)
            .map_err(|e| e.to_string())?;
        Ok(Some(sidx))
    }

    fn end_span(
        &mut self,
        slot_idx: Option<usize>,
        span_idx: Option<usize>,
        stream: CuStreamHandle,
    ) -> Result<(), String> {
        if let (Some(idx), Some(sidx)) = (slot_idx, span_idx) {
            let slot = &mut self.slots[idx];
            slot.spans[sidx]
                .end
                .record(stream)
                .map_err(|e| e.to_string())?;
            slot.used = sidx + 1;
        }
        Ok(())
    }

    fn commit_frame(&mut self, slot_idx: Option<usize>) {
        let Some(idx) = slot_idx else {
            return;
        };
        if self.slots[idx].used == 0 {
            return;
        }
        self.slots[idx].in_flight = true;
        self.head = (self.head + 1) % self.slots.len();
    }

    fn invalidate_sr_estimates(&mut self) {
        self.sr_epoch = self.sr_epoch.wrapping_add(1);
        self.last_sr_ms = 0.0;
        self.ema_sr_call_ms = 0.0;
    }

    fn invalidate_all_estimates(&mut self) {
        self.invalidate_sr_estimates();
        self.last_pre_ms = 0.0;
        self.last_rife_ms = 0.0;
        self.ema_rife_call_ms = 0.0;
        self.ema_post_call_ms = 0.0;
    }

    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.last_pre_ms = 0.0;
        self.last_rife_ms = 0.0;
        self.last_sr_ms = 0.0;
    }
}

fn release_cuda_buffer(ctx: &CudaContext, buf: &mut CudaBuffer) {
    if buf.size_bytes() > 0 {
        if let Ok(empty) = CudaBuffer::alloc(ctx, 0) {
            *buf = empty;
        }
    }
}

fn ensure_buf_size(
    stream: &CudaStream,
    buf: &mut CudaBuffer,
    required_bytes: usize,
) -> Result<(), String> {
    if buf.size_bytes() >= required_bytes {
        return Ok(());
    }
    if buf.size_bytes() > 0 {
        stream.synchronize().map_err(|e| e.to_string())?;
    }
    buf.ensure_size(required_bytes).map_err(|e| e.to_string())
}

fn ensure_rgba_out_size(
    ctx: &CudaContext,
    stream: &CudaStream,
    buf: &mut CudaBuffer,
    needed_bytes: usize,
) -> Result<(), String> {
    let cur = buf.size_bytes();
    if cur > needed_bytes.saturating_mul(2) && cur.saturating_sub(needed_bytes) >= 4 * 1024 * 1024 {
        stream.synchronize().map_err(|e| e.to_string())?;
        release_cuda_buffer(ctx, buf);
    }
    ensure_buf_size(stream, buf, needed_bytes)
}

/// Shared zero-copy CUDA + ORT (TensorRT FP16 / CUDA EP) + D3D11 video pipeline.
/// Used by both `PlaybackEngine` (DirectComposition) and `cuda-player-bench` (OffscreenHost).
pub struct GpuVideoPipeline {
    // Drop ORT sessions and CUDA interop presenter BEFORE raw CUDA buffers, stream, and context.
    sr_runner: Option<SrRunner>,
    loaded_sr_tier: Option<SrModelTier>,
    sr_roi_enabled: bool,
    fi_sr_roi_enabled: bool,
    sr_roi_tolerance: u32,
    sr_init_attempted_tier: Option<SrModelTier>,
    sr_init_error: Option<String>,

    rife_runner: Option<RifeRunner>,
    rife_init_attempted: bool,
    rife_init_error: Option<String>,
    rife_uhd_unsupported: bool,

    presenter: CudaD3D11Presenter,

    rgba_out_buf: CudaBuffer,
    rgba_orig_buf: CudaBuffer,
    sr_in_buf: CudaBuffer,
    sr_cond_buf: CudaBuffer,
    sr_out_buf: CudaBuffer,
    sr_sub_out_buf: CudaBuffer,
    sr_sub_prev_in_buf: CudaBuffer,
    rife_prev_buf: CudaBuffer,
    rife_curr_buf: CudaBuffer,
    rife_mid_buf: CudaBuffer,
    rife_q1_buf: CudaBuffer,
    rife_q3_buf: CudaBuffer,
    rife_blend_buf: CudaBuffer,
    rife_clean_buf: CudaBuffer,
    diff_scratch_16b: CudaBuffer,
    fi_details: Option<details::History>,
    a4k_workspace: Anime4kWorkspace,

    ev0: CudaEvent,
    ev1: CudaEvent,
    timing_ring: TimingRing,

    kernels: VideoCudaKernels,

    stream: CudaStream,
    ctx: CudaContext,

    gpu_name: String,
    has_prev_rife: bool,
    rife_prev_gen: u64,
    prev_rife_dims: Option<(u32, u32, u32, u32, TensorDtype, ChannelOrder)>,
    prev_pts_us: Option<i64>,
    cached_render: Option<CachedNchwRender>,
    sr_kf_cache: Option<SrKfCache>,
    sr_sub_cache: Option<SrSubCache>,
    sr_roi_stats: SrRoiStats,
    perf_sr_key: Option<(u32, u32, Option<SrModelTier>)>,
    sr_overload_cooldown: u32,
    sr_overload_tier: SrQuality,
    sr_overload_keyframe_ai: bool,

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
        let a4k_workspace = Anime4kWorkspace::new(&ctx)
            .map_err(|e| format!("Anime4kWorkspace init failed: {e}"))?;

        let ev0 = ctx.create_event().map_err(|e| e.to_string())?;
        let ev1 = ctx.create_event().map_err(|e| e.to_string())?;

        // Lazily allocate large frame / SR / RIFE VRAM buffers only when enabled.
        let rgba_out_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let rgba_orig_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let sr_in_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let sr_cond_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let sr_out_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let sr_sub_out_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let sr_sub_prev_in_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let rife_prev_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let rife_curr_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let rife_mid_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let rife_q1_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let rife_q3_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let rife_blend_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let rife_clean_buf = ctx.alloc(0).map_err(|e| e.to_string())?;
        let diff_scratch_16b = ctx.alloc(0).map_err(|e| e.to_string())?;

        let gpu_name = ctx.device().name().to_string();
        let fi_sr_roi_enabled = !env_truthy("CUDA_PLAYER_DISABLE_FI_SR_ROI");
        let sr_roi_tolerance = env_u32("CUDA_PLAYER_SR_ROI_TOLERANCE").unwrap_or(0).min(16);

        Ok(Self {
            sr_runner: None,
            loaded_sr_tier: None,
            sr_roi_enabled: false,
            fi_sr_roi_enabled,
            sr_roi_tolerance,
            sr_init_attempted_tier: None,
            sr_init_error: None,
            rife_runner: None,
            rife_init_attempted: false,
            rife_init_error: None,
            rife_uhd_unsupported: false,
            presenter,
            rgba_out_buf,
            rgba_orig_buf,
            sr_in_buf,
            sr_cond_buf,
            sr_out_buf,
            sr_sub_out_buf,
            sr_sub_prev_in_buf,
            rife_prev_buf,
            rife_curr_buf,
            rife_mid_buf,
            rife_q1_buf,
            rife_q3_buf,
            rife_blend_buf,
            rife_clean_buf,
            diff_scratch_16b,
            fi_details: None,
            a4k_workspace,
            ev0,
            ev1,
            timing_ring: TimingRing::new(),
            kernels,
            stream,
            ctx,
            gpu_name,
            has_prev_rife: false,
            rife_prev_gen: 0,
            prev_rife_dims: None,
            prev_pts_us: None,
            cached_render: None,
            sr_kf_cache: None,
            sr_sub_cache: None,
            sr_roi_stats: SrRoiStats::default(),
            perf_sr_key: None,
            sr_overload_cooldown: 0,
            sr_overload_tier: SrQuality::Balanced,
            sr_overload_keyframe_ai: false,
            last_output_width: 0,
            last_output_height: 0,
            last_active_ep: "CUDA Native".to_string(),
        })
    }

    pub fn cuda_context(&self) -> &CudaContext {
        &self.ctx
    }

    pub fn synchronize_stream(&self) -> Result<(), String> {
        self.stream.synchronize().map_err(|e| e.to_string())
    }

    pub fn create_stream_event(&self) -> Result<CudaEvent, String> {
        self.ctx.create_event().map_err(|e| e.to_string())
    }

    pub fn record_stream_event(&self, event: &CudaEvent) -> Result<(), String> {
        event
            .record(self.stream.handle())
            .map_err(|e| e.to_string())
    }

    /// Total GPU VRAM bytes currently held across pipeline scratch/intermediate buffers.
    pub fn allocated_buffer_bytes(&self) -> usize {
        self.rgba_out_buf.size_bytes()
            + self.rgba_orig_buf.size_bytes()
            + self.sr_in_buf.size_bytes()
            + self.sr_cond_buf.size_bytes()
            + self.sr_out_buf.size_bytes()
            + self.sr_sub_out_buf.size_bytes()
            + self.sr_sub_prev_in_buf.size_bytes()
            + self.rife_prev_buf.size_bytes()
            + self.rife_curr_buf.size_bytes()
            + self.rife_mid_buf.size_bytes()
            + self.rife_q1_buf.size_bytes()
            + self.rife_q3_buf.size_bytes()
            + self.rife_blend_buf.size_bytes()
            + self.rife_clean_buf.size_bytes()
            + self.diff_scratch_16b.size_bytes()
            + self.fi_details.as_ref().map_or(0, details::History::bytes)
            + self.a4k_workspace.vram_bytes()
    }

    pub fn sr_roi_enabled(&self) -> bool {
        self.sr_roi_enabled
    }

    pub fn fi_sr_roi_enabled(&self) -> bool {
        self.fi_sr_roi_enabled
    }

    pub fn set_fi_sr_roi_enabled(&mut self, enabled: bool) {
        self.fi_sr_roi_enabled = enabled;
        self.sr_kf_cache = None;
        self.sr_sub_cache = None;
    }

    pub fn sr_roi_tolerance(&self) -> u32 {
        self.sr_roi_tolerance
    }

    pub fn set_sr_roi_tolerance(&mut self, tol_levels: u32) {
        self.sr_roi_tolerance = tol_levels.min(16);
        self.sr_kf_cache = None;
        self.sr_sub_cache = None;
    }

    pub fn sr_roi_stats(&self) -> SrRoiStats {
        self.sr_roi_stats
    }

    pub fn sr_overload_tier(&self) -> SrQuality {
        self.sr_overload_tier
    }

    pub fn reset_sr_roi_stats(&mut self) {
        self.sr_roi_stats = SrRoiStats::default();
    }

    pub fn sr_runner_io_binding_stats(&self) -> Option<(u64, u64, usize)> {
        self.sr_runner.as_ref().map(|s| {
            (
                s.session().io_binding_hits(),
                s.session().io_binding_misses(),
                s.session().cached_binding_count(),
            )
        })
    }

    /// Test/benchmark hook for deterministic overload-policy validation.
    /// Production playback never calls this; values are replaced by timing EMAs.
    pub fn timing_ring_for_test_set(&mut self, rife_ms: f32, sr_ms: f32, post_ms: f32) {
        self.timing_ring.ema_rife_call_ms = rife_ms;
        self.timing_ring.ema_sr_call_ms = sr_ms;
        self.timing_ring.ema_post_call_ms = post_ms;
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
        let _ = self.stream.synchronize();
        let _ = self.presenter.clear_black(0);
        self.reset_temporal();
        self.release_frame_buffers();
        self.last_output_width = 0;
        self.last_output_height = 0;
        self.last_active_ep = "CUDA Native".to_string();
    }

    pub fn release_frame_buffers(&mut self) {
        let _ = self.stream.synchronize();
        self.fi_details = None;
        self.cached_render = None;
        self.sr_kf_cache = None;
        self.sr_sub_cache = None;
        self.rife_prev_gen = self.rife_prev_gen.wrapping_add(1);
        release_cuda_buffer(&self.ctx, &mut self.rgba_out_buf);
        release_cuda_buffer(&self.ctx, &mut self.rgba_orig_buf);
        release_cuda_buffer(&self.ctx, &mut self.sr_in_buf);
        release_cuda_buffer(&self.ctx, &mut self.sr_cond_buf);
        release_cuda_buffer(&self.ctx, &mut self.sr_out_buf);
        release_cuda_buffer(&self.ctx, &mut self.sr_sub_out_buf);
        release_cuda_buffer(&self.ctx, &mut self.sr_sub_prev_in_buf);
        release_cuda_buffer(&self.ctx, &mut self.rife_prev_buf);
        release_cuda_buffer(&self.ctx, &mut self.rife_curr_buf);
        release_cuda_buffer(&self.ctx, &mut self.rife_mid_buf);
        release_cuda_buffer(&self.ctx, &mut self.rife_q1_buf);
        release_cuda_buffer(&self.ctx, &mut self.rife_q3_buf);
        release_cuda_buffer(&self.ctx, &mut self.rife_blend_buf);
        release_cuda_buffer(&self.ctx, &mut self.rife_clean_buf);
        release_cuda_buffer(&self.ctx, &mut self.diff_scratch_16b);
        self.a4k_workspace.release();
    }

    /// Drops AI sessions and VRAM buffers no longer required by `cfg` to reclaim RAM/VRAM
    /// immediately when switching tiers or turning enhancement off.
    pub fn trim_enhance_resources(&mut self, cfg: EnhanceConfig) {
        let need_ai_sr = cfg.uses_ai_sr();
        let desired_sr_tier = sr_tier_for_quality(cfg);
        let need_fi = cfg.fi_enabled;
        let need_a4k = cfg.sr_enabled && !need_ai_sr;
        let need_sr_drop =
            self.sr_runner.is_some() && (!need_ai_sr || self.loaded_sr_tier != desired_sr_tier);
        let need_rife_drop = !need_fi && self.rife_runner.is_some();
        let need_sr_bufs = !need_ai_sr
            && (self.sr_in_buf.size_bytes() > 0
                || self.sr_cond_buf.size_bytes() > 0
                || self.sr_out_buf.size_bytes() > 0);
        let need_sr_sub_bufs = (!need_ai_sr || !need_fi)
            && (self.sr_sub_out_buf.size_bytes() > 0 || self.sr_sub_prev_in_buf.size_bytes() > 0);
        let need_rife_bufs = !need_fi
            && (self.rife_prev_buf.size_bytes() > 0
                || self.rife_curr_buf.size_bytes() > 0
                || self.rife_mid_buf.size_bytes() > 0
                || self.rife_q1_buf.size_bytes() > 0
                || self.rife_q3_buf.size_bytes() > 0
                || self.rife_blend_buf.size_bytes() > 0
                || self.rife_clean_buf.size_bytes() > 0
                || self.diff_scratch_16b.size_bytes() > 0);
        let need_a4k_drop = !need_a4k && self.a4k_workspace.vram_bytes() > 0;
        let need_orig_buf = self.rgba_orig_buf.size_bytes() > 0;

        if need_sr_drop
            || need_rife_drop
            || need_sr_bufs
            || need_sr_sub_bufs
            || need_rife_bufs
            || need_a4k_drop
            || need_orig_buf
        {
            let _ = self.stream.synchronize();
            self.cached_render = None;
        }
        if need_sr_drop || !need_ai_sr {
            self.sr_runner = None;
            self.loaded_sr_tier = None;
            self.sr_roi_enabled = false;
            self.sr_kf_cache = None;
            self.sr_sub_cache = None;
            self.sr_init_attempted_tier = None;
            self.sr_init_error = None;
        }
        if need_sr_bufs {
            self.sr_kf_cache = None;
            release_cuda_buffer(&self.ctx, &mut self.sr_in_buf);
            release_cuda_buffer(&self.ctx, &mut self.sr_cond_buf);
            release_cuda_buffer(&self.ctx, &mut self.sr_out_buf);
        }
        if need_sr_sub_bufs {
            self.sr_sub_cache = None;
            release_cuda_buffer(&self.ctx, &mut self.sr_sub_out_buf);
            release_cuda_buffer(&self.ctx, &mut self.sr_sub_prev_in_buf);
        }
        if need_rife_drop {
            self.sr_sub_cache = None;
            self.rife_runner = None;
            self.rife_init_attempted = false;
            self.rife_init_error = None;
        }
        if need_rife_bufs {
            self.fi_details = None;
            self.has_prev_rife = false;
            self.rife_prev_gen = self.rife_prev_gen.wrapping_add(1);
            self.prev_rife_dims = None;
            self.prev_pts_us = None;
            self.sr_sub_cache = None;
            if self.sr_kf_cache.is_some_and(|c| matches!(c.input_source, SrKfInputSource::RifePrevBuf { .. })) {
                self.sr_kf_cache = None;
            }
            release_cuda_buffer(&self.ctx, &mut self.rife_prev_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_curr_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_mid_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_q1_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_q3_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_blend_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_clean_buf);
            release_cuda_buffer(&self.ctx, &mut self.diff_scratch_16b);
        }
        if need_a4k_drop {
            self.a4k_workspace.release();
        }
        if need_orig_buf {
            release_cuda_buffer(&self.ctx, &mut self.rgba_orig_buf);
        }
    }

    pub fn release_all_enhance_sessions(&mut self) {
        self.trim_enhance_resources(EnhanceConfig::default());
    }

    fn release_unused_buffers(&mut self, eff: EnhanceConfig, fi_mult: u8, native_ai: bool) -> Result<(), String> {
        let drop_sr_in = !native_ai && self.sr_in_buf.size_bytes() > 0;
        let drop_sr_cond = !native_ai && self.sr_cond_buf.size_bytes() > 0;
        let drop_sr_out = !native_ai && self.sr_out_buf.size_bytes() > 0;
        let drop_sr_sub = (!native_ai || !eff.fi_enabled)
            && (self.sr_sub_out_buf.size_bytes() > 0 || self.sr_sub_prev_in_buf.size_bytes() > 0);
        let drop_rife_all = !eff.fi_enabled
            && (self.rife_prev_buf.size_bytes() > 0
                || self.rife_curr_buf.size_bytes() > 0
                || self.rife_mid_buf.size_bytes() > 0
                || self.rife_clean_buf.size_bytes() > 0
                || (!native_ai && self.diff_scratch_16b.size_bytes() > 0));
        let drop_rife_q = (!eff.fi_enabled || fi_mult < 3)
            && (self.rife_q1_buf.size_bytes() > 0 || self.rife_q3_buf.size_bytes() > 0);
        let drop_rife_blend =
            (!eff.fi_enabled || fi_mult < 3) && self.rife_blend_buf.size_bytes() > 0;
        let keep_a4k_for_overload = eff.sr_enabled && eff.fi_enabled && self.sr_overload_cooldown > 0;
        let keep_cascade = native_ai && !eff.fi_enabled && extended_scale(eff);
        let drop_a4k = !(eff.sr_enabled && !native_ai) && !keep_cascade
            && !keep_a4k_for_overload
            && self.a4k_workspace.vram_bytes() > 0;
        let drop_orig = self.rgba_orig_buf.size_bytes() > 0;

        if !(drop_sr_in
            || drop_sr_cond
            || drop_sr_out
            || drop_sr_sub
            || drop_rife_all
            || drop_rife_q
            || drop_rife_blend
            || drop_a4k
            || drop_orig)
        {
            return Ok(());
        }

        self.stream.synchronize().map_err(|e| e.to_string())?;
        if drop_sr_out || drop_sr_sub || drop_rife_all || drop_rife_q || drop_rife_blend {
            self.cached_render = None;
        }
        if drop_sr_in {
            self.sr_kf_cache = None;
            release_cuda_buffer(&self.ctx, &mut self.sr_in_buf);
        }
        if drop_sr_cond {
            release_cuda_buffer(&self.ctx, &mut self.sr_cond_buf);
        }
        if drop_sr_out {
            self.sr_kf_cache = None;
            release_cuda_buffer(&self.ctx, &mut self.sr_out_buf);
        }
        if drop_sr_sub {
            self.sr_sub_cache = None;
            release_cuda_buffer(&self.ctx, &mut self.sr_sub_out_buf);
            release_cuda_buffer(&self.ctx, &mut self.sr_sub_prev_in_buf);
        }
        if drop_rife_all {
            self.fi_details = None;
            self.has_prev_rife = false;
            self.rife_prev_gen = self.rife_prev_gen.wrapping_add(1);
            self.prev_rife_dims = None;
            self.prev_pts_us = None;
            self.sr_sub_cache = None;
            if self.sr_kf_cache.is_some_and(|c| matches!(c.input_source, SrKfInputSource::RifePrevBuf { .. })) {
                self.sr_kf_cache = None;
            }
            release_cuda_buffer(&self.ctx, &mut self.rife_prev_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_curr_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_mid_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_clean_buf);
            release_cuda_buffer(&self.ctx, &mut self.diff_scratch_16b);
        }
        if drop_rife_q {
            release_cuda_buffer(&self.ctx, &mut self.rife_q1_buf);
            release_cuda_buffer(&self.ctx, &mut self.rife_q3_buf);
        }
        if drop_rife_blend {
            release_cuda_buffer(&self.ctx, &mut self.rife_blend_buf);
        }
        if drop_a4k {
            self.a4k_workspace.release();
        }
        if drop_orig {
            release_cuda_buffer(&self.ctx, &mut self.rgba_orig_buf);
        }
        Ok(())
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
            match self.presenter.re_present_last(0) {
                Ok(true) => {}
                Ok(false) => {
                    let _ = self.presenter.clear_black(0);
                }
                Err(err) => {
                    if err.is_device_lost() {
                        tracing::warn!(error = %err, "DXGI device lost during re_present_last; recovering presenter");
                        let _ = self.presenter.recover_after_device_lost();
                    }
                }
            }
        } else if !self.presenter.has_interop_frame() {
            let _ = self.presenter.clear_black(0);
        }
        Ok(())
    }

    pub fn capture_screenshot(&self) -> Result<CapturedFrame, String> {
        self.presenter
            .capture_video_screenshot()
            .map_err(|e| format!("GPU screenshot failed: {e}"))
    }

    /// Captures the clean, un-split video frame even while A/B Compare is enabled, without
    /// modifying or flickering the on-screen DirectComposition swapchain.
    pub fn capture_clean_screenshot(
        &mut self,
        current_frame: Option<&DecodedGpuFrame>,
        enhance: EnhanceConfig,
        compare: CompareConfig,
    ) -> Result<CapturedFrame, String> {
        if !compare.enabled {
            return self.capture_screenshot();
        }
        let Some(decoded) = current_frame else {
            return Err("no active video frame".to_string());
        };
        let (out_w, out_h) = self.render_clean_rgba_out_for_screenshot(decoded, enhance)?;
        self.presenter
            .capture_cuda_rgba8(
                self.rgba_out_buf.ptr(),
                out_w,
                out_h,
                (out_w as usize) * 4,
                self.stream.handle(),
            )
            .map_err(|e| format!("GPU screenshot failed: {e}"))
    }

    fn render_clean_rgba_out_for_screenshot(
        &mut self,
        decoded: &DecodedGpuFrame,
        enhance: EnhanceConfig,
    ) -> Result<(u32, u32), String> {
        let (eff, _) =
            self.resolve_effective_enhance_for_frame(enhance, Some((decoded.width, decoded.height)));
        let (out_w, out_h) = eff.resolve_output_dims(decoded.width, decoded.height);

        if let Some(cached) = self.cached_render.clone() {
            if cached.matches_source(decoded)
                && cached.sr_enabled == eff.sr_enabled
                && cached.sr_mode == eff.sr_mode
                && cached.sr_quality == eff.sr_quality
                && cached.out_w == out_w
                && cached.out_h == out_h
            {
                let src_ptr = match cached.buf {
                    CachedNchwBuf::SrOut => self.sr_out_buf.ptr(),
                    CachedNchwBuf::SrSubOut => self.sr_sub_out_buf.ptr(),
                    CachedNchwBuf::RifeMid => self.rife_mid_buf.ptr(),
                    CachedNchwBuf::RifePrev => self.rife_prev_buf.ptr(),
                    CachedNchwBuf::RifeQ1 => self.rife_q1_buf.ptr(),
                    CachedNchwBuf::RifeQ3 => self.rife_q3_buf.ptr(),
                    CachedNchwBuf::RifeBlend => self.rife_blend_buf.ptr(),
                    CachedNchwBuf::RifeClean => self.rife_clean_buf.ptr(),
                };
                if !src_ptr.is_null() {
                    self.ctx.make_current().map_err(|e| e.to_string())?;
                    self.postprocess_nchw_to_rgba_scaled(
                        decoded,
                        src_ptr,
                        cached.dtype,
                        cached.tensor_w,
                        cached.tensor_h,
                        cached.content_w,
                        cached.content_h,
                        cached.order,
                        out_w,
                        out_h,
                        cached.sharpen,
                        cached.a4k_cfg,
                        CompareConfig::default(),
                    )?;
                    return Ok((out_w, out_h));
                }
            }
        }

        // An uncached screenshot may overwrite the native SR input and output.
        self.cached_render = None;
        self.sr_kf_cache = None;
        self.ctx.make_current().map_err(|e| e.to_string())?;
        let stream = self.stream.handle();
        let pitch = out_w * 4;
        let needed = (pitch as usize) * (out_h as usize);
        ensure_rgba_out_size(&self.ctx, &self.stream, &mut self.rgba_out_buf, needed)?;

        if !eff.sr_enabled {
            self.kernels
                .decoded_to_rgba8(decoded, self.rgba_out_buf.ptr(), pitch, out_w, out_h, stream)
                .map_err(|e| e.to_string())?;
            return Ok((out_w, out_h));
        }

        let use_ai_sr = eff.uses_ai_sr() && decoded.width <= 1920 && decoded.height <= 1080;
        if !use_ai_sr {
            let a4k_cfg = Anime4kConfig::from_enhance(eff.sr_quality, eff.sr_mode);
            self.kernels
                .anime4k_decoded_to_rgba8(
                    decoded,
                    self.rgba_out_buf.ptr(),
                    pitch,
                    out_w,
                    out_h,
                    a4k_cfg,
                    &mut self.a4k_workspace,
                    stream,
                )
                .map_err(|e| e.to_string())?;
            return Ok((out_w, out_h));
        }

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
        ensure_buf_size(
            &self.stream,
            &mut self.sr_in_buf,
            3usize * pad_w as usize * pad_h as usize * dtype_bytes(in_dtype),
        )?;
        ensure_buf_size(
            &self.stream,
            &mut self.sr_out_buf,
            3usize * out_pad_w as usize * out_pad_h as usize * dtype_bytes(out_dtype),
        )?;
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
        let cond_in_ptr = self.prepare_conditioned_sr_input(
            self.sr_in_buf.ptr(),
            in_dtype,
            pad_w,
            pad_h,
            decoded.width,
            decoded.height,
            order,
            eff,
            stream,
        )?;
        {
            let sr = self.sr_runner.as_mut().unwrap();
            sr.run_with_ptrs(
                cond_in_ptr,
                self.sr_out_buf.ptr(),
                pad_w,
                pad_h,
                stream,
                false,
            )
            .map_err(|e| format!("SR inference failed: {e}"))?;
        }
        let sharpen = if eff.sr_quality == SrQuality::Quality
            && (sr_content_w < out_w || sr_content_h < out_h)
        {
            cuda_sharpen_for_enhance(SrQuality::Ultra, eff.sr_mode)
        } else {
            cuda_sharpen_for_enhance(eff.sr_quality, eff.sr_mode)
        };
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
            extra_sr_pass(eff, sr_content_w, out_w),
            CompareConfig::default(),
        )?;
        Ok((out_w, out_h))
    }

    /// Captures either the currently presented (possibly upscaled) video frame or the clean
    /// original decoded NV12/P016 frame directly from CUDA VRAM into tightly packed RGBA8 bytes.
    pub fn capture_frame_rgba(
        &mut self,
        want_original: bool,
        current_frame: Option<&DecodedGpuFrame>,
        sr_enabled: bool,
    ) -> Result<(u32, u32, bool, Vec<u8>), String> {
        self.capture_frame_rgba_clean(
            want_original,
            current_frame,
            EnhanceConfig {
                sr_enabled,
                ..EnhanceConfig::default()
            },
            CompareConfig::default(),
        )
    }

    pub fn capture_frame_rgba_clean(
        &mut self,
        want_original: bool,
        current_frame: Option<&DecodedGpuFrame>,
        enhance: EnhanceConfig,
        compare: CompareConfig,
    ) -> Result<(u32, u32, bool, Vec<u8>), String> {
        let Some(decoded) = current_frame else {
            return Err("no active video frame".to_string());
        };
        if want_original {
            let w = decoded.width.max(1);
            let h = decoded.height.max(1);
            let pitch = w * 4;
            let needed = (pitch as usize) * (h as usize);
            let mut bytes = vec![0u8; needed];
            self.download_original_rgba_into(decoded, w, h, pitch, &mut bytes)?;
            return Ok((w, h, false, bytes));
        }
        let frame = self.capture_clean_screenshot(Some(decoded), enhance, compare)?;
        let upscaled =
            enhance.sr_enabled || frame.width > decoded.width || frame.height > decoded.height;
        Ok((frame.width, frame.height, upscaled, frame.rgba))
    }

    /// Captures the current CUDA video frame into the exact IPC payload layout
    /// `[width: u32 LE][height: u32 LE][upscaled: u32 LE][RGBA8 pixels...]` without redundant Vec copies.
    pub fn capture_frame_rgba_ipc(
        &mut self,
        want_original: bool,
        current_frame: Option<&DecodedGpuFrame>,
        sr_enabled: bool,
    ) -> Result<Vec<u8>, String> {
        self.capture_frame_rgba_ipc_clean(
            want_original,
            current_frame,
            EnhanceConfig {
                sr_enabled,
                ..EnhanceConfig::default()
            },
            CompareConfig::default(),
        )
    }

    pub fn capture_frame_rgba_ipc_clean(
        &mut self,
        want_original: bool,
        current_frame: Option<&DecodedGpuFrame>,
        enhance: EnhanceConfig,
        compare: CompareConfig,
    ) -> Result<Vec<u8>, String> {
        let Some(decoded) = current_frame else {
            return Err("no active video frame".to_string());
        };
        if want_original {
            let w = decoded.width.max(1);
            let h = decoded.height.max(1);
            let pitch = w * 4;
            let needed = (pitch as usize) * (h as usize);
            let mut payload = vec![0u8; 12 + needed];
            payload[0..4].copy_from_slice(&w.to_le_bytes());
            payload[4..8].copy_from_slice(&h.to_le_bytes());
            payload[8..12].copy_from_slice(&0u32.to_le_bytes());
            self.download_original_rgba_into(decoded, w, h, pitch, &mut payload[12..])?;
            return Ok(payload);
        }
        let frame = self.capture_clean_screenshot(Some(decoded), enhance, compare)?;
        let upscaled =
            enhance.sr_enabled || frame.width > decoded.width || frame.height > decoded.height;
        let mut payload = Vec::with_capacity(12 + frame.rgba.len());
        payload.extend_from_slice(&frame.width.to_le_bytes());
        payload.extend_from_slice(&frame.height.to_le_bytes());
        payload.extend_from_slice(&(u32::from(upscaled)).to_le_bytes());
        payload.extend_from_slice(&frame.rgba);
        Ok(payload)
    }

    fn download_original_rgba_into(
        &mut self,
        decoded: &DecodedGpuFrame,
        w: u32,
        h: u32,
        pitch: u32,
        dst: &mut [u8],
    ) -> Result<(), String> {
        let needed = (pitch as usize) * (h as usize);
        self.ctx.make_current().map_err(|e| e.to_string())?;
        ensure_buf_size(&self.stream, &mut self.rgba_orig_buf, needed)?;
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
        self.rgba_orig_buf
            .download_async(&mut dst[..needed], self.stream.handle())
            .map_err(|e| e.to_string())?;
        self.stream.synchronize().map_err(|e| e.to_string())?;
        release_cuda_buffer(&self.ctx, &mut self.rgba_orig_buf);
        Ok(())
    }

    pub fn reset_temporal(&mut self) {
        if let Some(history) = &mut self.fi_details {
            history.invalidate();
        }
        self.has_prev_rife = false;
        self.rife_prev_gen = self.rife_prev_gen.wrapping_add(1);
        self.prev_rife_dims = None;
        self.prev_pts_us = None;
        self.cached_render = None;
        self.sr_kf_cache = None;
        self.sr_sub_cache = None;
        self.sr_overload_cooldown = 0;
        self.sr_overload_keyframe_ai = false;
        self.timing_ring.reset();
    }

    /// Resets both temporal state and historical per-pass timing EMAs when the user
    /// hot-switches enhancement settings so old tier/resolution latencies cannot trigger
    /// false overload fallback or wrong subframe predictions.
    pub fn reset_for_enhance_change(&mut self) {
        self.reset_temporal();
        self.sr_overload_tier = SrQuality::Balanced;
        self.timing_ring.invalidate_all_estimates();
    }

    /// Pre-warms ONNX sessions for a requested `EnhanceConfig` and frees unused sessions/buffers.
    pub fn ensure_enhance_ready(&mut self, cfg: EnhanceConfig) {
        self.ensure_enhance_ready_for_frame(cfg, None);
    }

    pub fn ensure_enhance_ready_for_frame(
        &mut self,
        cfg: EnhanceConfig,
        frame_dims: Option<(u32, u32)>,
    ) {
        let cfg = cfg.sanitized();
        self.trim_enhance_resources(cfg);
        if frame_uses_ai_sr(cfg, frame_dims) {
            if let Some(tier) = sr_tier_for_quality(cfg) {
                let _ = self.ensure_sr(tier);
            }
        }
        if cfg.fi_enabled {
            let want_uhd = frame_dims.is_some_and(|(_, h)| {
                h > 1080 && matches!(cfg.fi_resolution, FiResolution::P1440 | FiResolution::P2160)
            });
            let _ = if want_uhd {
                self.ensure_rife_for_profile(RifeProfileTier::Uhd4k, false)
            } else {
                self.ensure_rife(cfg, frame_dims)
            };
        }
    }

    /// Pre-warms ONNX sessions for a legacy `AiMode` (used by `cuda-player-bench`).
    pub fn ensure_mode_ready(&mut self, mode: AiMode) {
        self.ensure_enhance_ready(EnhanceConfig::from_legacy_ai_mode(mode));
    }

    fn ensure_sr(&mut self, tier: SrModelTier) -> Result<(), String> {
        if self.sr_runner.is_some() && self.loaded_sr_tier == Some(tier) {
            return Ok(());
        }
        if self.sr_runner.is_some() {
            let _ = self.stream.synchronize();
            self.cached_render = None;
            self.sr_kf_cache = None;
            self.sr_sub_cache = None;
            self.sr_roi_enabled = false;
            self.sr_runner = None;
            self.loaded_sr_tier = None;
            self.sr_init_attempted_tier = None;
            self.sr_init_error = None;
        }
        if self.sr_init_attempted_tier == Some(tier) {
            return Err(self
                .sr_init_error
                .clone()
                .unwrap_or_else(|| "SR runner unavailable".to_string()));
        }
        self.sr_init_attempted_tier = Some(tier);
        let _ = self.ctx.make_current();
        match SrRunner::load_for_tier(tier, self.stream.handle()) {
            Ok(sr) => {
                tracing::info!(tier = ?tier, active_ep = sr.active_ep(), "Initialized SrRunner");
                self.sr_roi_enabled = roi::supported(tier, &sr);
                self.sr_runner = Some(sr);
                self.loaded_sr_tier = Some(tier);
                self.sr_init_error = None;
                Ok(())
            }
            Err(err) => {
                let msg = format!("{err}");
                tracing::warn!(
                    tier = ?tier,
                    error = %msg,
                    "SrRunner unavailable; falling back to CUDA Anime4K"
                );
                self.sr_init_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    fn ensure_rife(&mut self, cfg: EnhanceConfig, dims: Option<(u32,u32)>) -> Result<(), String> {
        // Capture only the tested 16:9 720p profile on initial session load.
        // A later shape change retires the graph rather than replaying old bindings.
        let graph = cfg.fi_resolution == FiResolution::P720
            && dims.is_some_and(|(w,h)| h >= 720 && u64::from(w)*9 == u64::from(h)*16);
        self.ensure_rife_for_profile(RifeProfileTier::Fhd1080, graph)
    }

    fn ensure_rife_for_profile(&mut self, desired_tier: RifeProfileTier, graph: bool) -> Result<(), String> {
        let effective_tier = if desired_tier == RifeProfileTier::Uhd4k && self.rife_uhd_unsupported {
            RifeProfileTier::Fhd1080
        } else {
            desired_tier
        };
        if let Some(existing) = self.rife_runner.as_ref() {
            if existing.profile_tier() == effective_tier
                || (effective_tier == RifeProfileTier::Fhd1080
                    && existing.profile_tier() == RifeProfileTier::Uhd4k)
            {
                return Ok(());
            }
            // Upgrading Fhd1080 -> Uhd4k for 2K/4K source interpolation.
            let _ = self.stream.synchronize();
            self.cached_render = None;
            self.rife_runner = None;
            self.rife_init_attempted = false;
        }
        if self.rife_init_attempted {
            return Err(self
                .rife_init_error
                .clone()
                .unwrap_or_else(|| "RifeRunner unavailable".to_string()));
        }
        self.rife_init_attempted = true;
        let _ = self.ctx.make_current();
        let stream = self.stream.handle();
        let runner = if graph {
            let mut config = ai_pipeline::SessionConfig::with_stream(stream);
            config.trt_cuda_graph_enable = true;
            match RifeRunner::load_with_config_for_profile(effective_tier, config) {
                Ok(r) if r.schema() == ai_pipeline::RifeSchemaKind::Packed11Ch
                    && r.input_dtype() == TensorDtype::Fp16 && r.output_dtype() == TensorDtype::Fp16
                    && r.session().uses_trt_graph() => Ok(r),
                _ => RifeRunner::load_for_profile(effective_tier, stream),
            }
        } else {
            RifeRunner::load_for_profile(effective_tier, stream)
        };
        match runner {
            Ok(rife) => {
                tracing::info!(
                    active_ep = rife.active_ep(),
                    profile = ?effective_tier,
                    "Initialized RifeRunner"
                );
                self.rife_runner = Some(rife);
                self.rife_init_error = None;
                Ok(())
            }
            Err(err) if effective_tier == RifeProfileTier::Uhd4k => {
                tracing::warn!(
                    error = %err,
                    "UHD 2K/4K RIFE profile unavailable; falling back to 1080p profile"
                );
                self.rife_uhd_unsupported = true;
                match RifeRunner::load_for_profile(RifeProfileTier::Fhd1080, self.stream.handle()) {
                    Ok(rife) => {
                        self.rife_runner = Some(rife);
                        self.rife_init_error = None;
                        Ok(())
                    }
                    Err(fhd_err) => {
                        let msg = format!("{fhd_err}");
                        self.rife_init_error = Some(msg.clone());
                        Err(msg)
                    }
                }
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
    fn resolve_effective_enhance_for_frame(
        &mut self,
        requested: EnhanceConfig,
        frame_dims: Option<(u32, u32)>,
    ) -> (EnhanceConfig, FallbackState) {
        let mut eff = requested.sanitized();
        let mut sr_fell_back = false;
        let mut rife_fell_back = false;
        let need_ai_sr = frame_uses_ai_sr(eff, frame_dims);

        if need_ai_sr {
            if let Some(tier) = sr_tier_for_quality(eff) {
                if self.ensure_sr(tier).is_err() {
                    eff.sr_quality = SrQuality::Balanced;
                    sr_fell_back = true;
                }
            }
        }
        if eff.fi_enabled && self.ensure_rife(eff, frame_dims).is_err() {
            eff.fi_enabled = false;
            rife_fell_back = true;
        }
        if eff.fi_enabled && need_ai_sr && eff.uses_ai_sr() {
            let compatible = match (&self.rife_runner, &self.sr_runner) {
                (Some(r), Some(s)) => {
                    r.input_dtype() == s.input_dtype() && r.output_dtype() == s.input_dtype()
                        && r.channel_order() == s.channel_order()
                }
                _ => false,
            };
            if !compatible {
                tracing::warn!("RIFE and SR tensor specs differ; keeping AI SR only");
                eff.fi_enabled = false;
                rife_fell_back = true;
            }
        }
        let fallback = match (rife_fell_back, sr_fell_back) {
            (true, true) => FallbackState::RifeAndSrFallback,
            (true, false) => FallbackState::RifeFallback,
            (false, true) => FallbackState::SrFallback,
            (false, false) => FallbackState::None,
        };
        (eff, fallback)
    }

    /// Re-renders the cached frame when paused (compare drag, quality tier, or resolution change).
    pub fn redraw_paused_enhance(
        &mut self,
        decoded: &DecodedGpuFrame,
        cfg: EnhanceConfig,
        compare: CompareConfig,
        sync_interval: u32,
    ) -> Result<FrameStepMetrics, String> {
        let fps = 1_000_000.0 / decoded.duration_us as f32;
        self.redraw_paused_at_fps(decoded, cfg, compare, sync_interval, fps)
    }

    pub fn redraw_paused_at_fps(
        &mut self,
        decoded: &DecodedGpuFrame,
        cfg: EnhanceConfig,
        compare: CompareConfig,
        sync_interval: u32,
        fps: f32,
    ) -> Result<FrameStepMetrics, String> {
        let cfg = playback_config(cfg, fps);
        let (eff, fallback) =
            self.resolve_effective_enhance_for_frame(cfg, Some((decoded.width, decoded.height)));
        let (out_w, out_h) = eff.resolve_output_dims(decoded.width, decoded.height);

        if let Some(mut cached) = self.cached_render.clone() {
            if cached.matches_source(decoded)
                && cached.sr_enabled == eff.sr_enabled
                && cached.sr_mode == eff.sr_mode
                && cached.sr_quality == eff.sr_quality
                && cached.fi_enabled == eff.fi_enabled
                && cached.fi_resolution == eff.fi_resolution
                && cached.out_w == out_w
                && cached.out_h == out_h
            {
                let src_ptr = match cached.buf {
                    CachedNchwBuf::SrOut => self.sr_out_buf.ptr(),
                    CachedNchwBuf::SrSubOut => self.sr_sub_out_buf.ptr(),
                    CachedNchwBuf::RifeMid => self.rife_mid_buf.ptr(),
                    CachedNchwBuf::RifePrev => self.rife_prev_buf.ptr(),
                    CachedNchwBuf::RifeQ1 => self.rife_q1_buf.ptr(),
                    CachedNchwBuf::RifeQ3 => self.rife_q3_buf.ptr(),
                    CachedNchwBuf::RifeBlend => self.rife_blend_buf.ptr(),
                    CachedNchwBuf::RifeClean => self.rife_clean_buf.ptr(),
                };
                if !src_ptr.is_null() {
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
                        cached.a4k_cfg,
                        compare,
                    )?;
                    self.ev1
                        .record(self.stream.handle())
                        .map_err(|e| e.to_string())?;
                    self.ev1.synchronize().map_err(|e| e.to_string())?;
                    let post_ms = CudaEvent::elapsed_ms(&self.ev0, &self.ev1).unwrap_or(0.0);

                    let present_ms =
                        self.present_rgba_out(cached.out_w, cached.out_h, sync_interval)?;
                    self.last_output_width = cached.out_w;
                    self.last_output_height = cached.out_h;
                    cached.active_ep = format_enhance_ep(
                        eff, eff.resolve_fi_multiplier(fps),
                        self.rife_runner.as_ref().map(|r| r.active_ep()),
                        self.sr_runner.as_ref().map(|s| s.active_ep()), fallback,
                    );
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
        }

        let mut single_cfg = EnhanceConfig {
            fi_enabled: false,
            ..eff
        };
        // Pausing disables interpolation, but must not suddenly resize to 8K.
        if extended_scale(eff) && eff.fi_enabled
            && single_cfg.resolve_output_dims(decoded.width, decoded.height) != (out_w, out_h)
        {
            single_cfg.target_scale = cuda_types::TargetScale::P2160;
        }
        let mut metrics = self.process_and_present_enhance_inner(
            decoded,
            single_cfg,
            fps,
            fallback,
            compare,
            sync_interval,
            false,
            None,
            |_, _, _| PaceAction::Present,
        )?;
        self.stream.synchronize().map_err(|e| e.to_string())?;
        self.timing_ring.harvest_completed();
        metrics.cuda_pre_ms = self.timing_ring.last_pre_ms;
        metrics.sr_ms = if frame_uses_ai_sr(single_cfg, Some((decoded.width, decoded.height))) {
            self.timing_ring.last_sr_ms
        } else {
            0.0
        };
        metrics.total_gpu_ms = metrics.cuda_pre_ms + metrics.sr_ms + metrics.present_ms;
        metrics.frames_presented = 1;
        if eff.fi_enabled {
            let fi_mult = eff.resolve_fi_multiplier(fps);
            let fi_ep = format_enhance_ep(
                eff,
                fi_mult,
                self.rife_runner.as_ref().map(|r| r.active_ep()),
                self.sr_runner.as_ref().filter(|_| decoded.width <= 1920 && decoded.height <= 1080)
                    .map(|s| s.active_ep()),
                fallback,
            );
            self.last_active_ep = fi_ep.clone();
            metrics.active_ep = fi_ep;
        }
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
        self.process_and_present_enhance_budgeted(
            decoded,
            cfg,
            source_fps,
            compare,
            sync_interval,
            allow_rife,
            None,
            pace_fn,
        )
    }

    /// Real-time budgeted variant allowing the pipeline to shed heavy AI-SR subframes or adapt
    /// overloaded `AI SR + FI` steps to high-FPS CUDA Anime4K CNN to preserve full target FPS and
    /// full-resolution source clarity.
    #[allow(clippy::too_many_arguments)]
    pub fn process_and_present_enhance_budgeted<F>(
        &mut self,
        decoded: &DecodedGpuFrame,
        cfg: EnhanceConfig,
        source_fps: f32,
        compare: CompareConfig,
        sync_interval: u32,
        allow_rife: bool,
        frame_budget_us: Option<i64>,
        pace_fn: F,
    ) -> Result<FrameStepMetrics, String>
    where
        F: FnMut(i64, bool, bool) -> PaceAction,
    {
        let cfg = playback_config(cfg, source_fps);
        let (eff, fallback) =
            self.resolve_effective_enhance_for_frame(cfg, Some((decoded.width, decoded.height)));
        self.process_and_present_enhance_inner(
            decoded,
            eff,
            source_fps,
            fallback,
            compare,
            sync_interval,
            allow_rife,
            frame_budget_us,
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
        fallback: FallbackState,
        compare: CompareConfig,
        sync_interval: u32,
        allow_rife: bool,
        frame_budget_us: Option<i64>,
        mut pace_fn: F,
    ) -> Result<FrameStepMetrics, String>
    where
        F: FnMut(i64, bool, bool) -> PaceAction,
    {
        self.ctx.make_current().map_err(|e| e.to_string())?;
        let stream = self.stream.handle();
        let (out_w, out_h) = eff.resolve_output_dims(decoded.width, decoded.height);
        let peak = eff.resolve_fi_multiplier(source_fps);
        let native_ai = frame_uses_ai_sr(eff, Some((decoded.width, decoded.height)));
        let target_mode = eff.fi_enabled && eff.fi_mode == cuda_types::FiMode::TargetFps;
        // Direct timesteps only read prev/curr; the same stream consumes each
        // result before the next inference. Only recursive models need quarters.
        let direct = eff.fi_enabled && self.rife_runner.as_ref()
            .is_some_and(|r| r.supports_continuous_timestep());
        let buffers_mult = if direct { 2 } else if target_mode { 4 } else { peak };
        self.release_unused_buffers(eff, buffers_mult, native_ai)?;
        let fi_mult = peak;
        let timing_slot = self.timing_ring.begin_frame();

        // -------------------------------------------------------------------
        // Path A: No Frame Interpolation (Off / CUDA Anime4K / AI SR)
        // -------------------------------------------------------------------
        if !eff.fi_enabled {
            self.has_prev_rife = false;

            if !eff.sr_enabled {
                let pitch = out_w * 4;
                let needed = (pitch as usize) * (out_h as usize);
                ensure_rgba_out_size(&self.ctx, &self.stream, &mut self.rgba_out_buf, needed)?;

                let span = self.timing_ring.start_span(
                    &self.ctx,
                    timing_slot,
                    TimingKind::CudaPrePost,
                    stream,
                )?;
                self.kernels
                    .decoded_to_rgba8(decoded, self.rgba_out_buf.ptr(), pitch, out_w, out_h, stream)
                    .map_err(|e| e.to_string())?;
                if compare.enabled {
                    let split_x =
                        ((out_w as f32) * compare.split_ratio.clamp(0.0, 1.0)).round() as u32;
                    self.kernels
                        .compare_overlay_decoded_to_rgba8(
                            decoded,
                            self.rgba_out_buf.ptr(),
                            pitch,
                            out_w,
                            out_h,
                            split_x,
                            stream,
                        )
                        .map_err(|e| e.to_string())?;
                }
                self.timing_ring.end_span(timing_slot, span, stream)?;
                self.timing_ring.commit_frame(timing_slot);

                let ep = format_enhance_ep(eff, fi_mult, None, None, fallback);
                if matches!(pace_fn(decoded.pts_us, false, true), PaceAction::Interrupt) {
                    self.timing_ring.harvest_completed();
                    let cuda_pre_ms = self.timing_ring.last_pre_ms;
                    return Ok(FrameStepMetrics {
                        cuda_pre_ms,
                        rife_ms: 0.0,
                        sr_ms: 0.0,
                        present_ms: 0.0,
                        total_gpu_ms: cuda_pre_ms,
                        output_width: out_w,
                        output_height: out_h,
                        active_ep: ep,
                        frames_presented: 0,
                        dup_skipped: false,
                        scene_cut_bypassed: false,
                        interrupted: true,
                    });
                }

                let present_ms = self.present_rgba_out(out_w, out_h, sync_interval)?;
                self.timing_ring.harvest_completed();
                let cuda_pre_ms = self.timing_ring.last_pre_ms;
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

            // TensorRT SR profiles cap inputs at 1088x1920; native >1080p frames use multi-CNN CUDA Anime4K cleanly.
            let use_ai_sr_path_a =
                eff.uses_ai_sr() && decoded.width <= 1920 && decoded.height <= 1080;

            if !use_ai_sr_path_a {
                // Fast / Balanced / >1080p Quality+Ultra: NVRTC CUDA Anime4K perceptual & CNN shader pipeline directly to (out_w, out_h).
                let pitch = out_w * 4;
                let needed = (pitch as usize) * (out_h as usize);
                ensure_rgba_out_size(&self.ctx, &self.stream, &mut self.rgba_out_buf, needed)?;

                let span = self.timing_ring.start_span(
                    &self.ctx,
                    timing_slot,
                    TimingKind::CudaPrePost,
                    stream,
                )?;
                let a4k_cfg = Anime4kConfig::from_enhance(eff.sr_quality, eff.sr_mode);
                self.kernels
                    .anime4k_decoded_to_rgba8(
                        decoded,
                        self.rgba_out_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        a4k_cfg,
                        &mut self.a4k_workspace,
                        stream,
                    )
                    .map_err(|e| e.to_string())?;

                if compare.enabled {
                    let split_x =
                        ((out_w as f32) * compare.split_ratio.clamp(0.0, 1.0)).round() as u32;
                    self.kernels
                        .compare_overlay_decoded_to_rgba8(
                            decoded,
                            self.rgba_out_buf.ptr(),
                            pitch,
                            out_w,
                            out_h,
                            split_x,
                            stream,
                        )
                        .map_err(|e| e.to_string())?;
                }
                self.timing_ring.end_span(timing_slot, span, stream)?;
                self.timing_ring.commit_frame(timing_slot);

                let ep_eff = if eff.uses_ai_sr() {
                    EnhanceConfig {
                        sr_quality: SrQuality::Balanced,
                        ..eff
                    }
                } else {
                    eff
                };
                let ep = format_enhance_ep(ep_eff, fi_mult, None, None, fallback);
                if matches!(pace_fn(decoded.pts_us, false, true), PaceAction::Interrupt) {
                    self.timing_ring.harvest_completed();
                    let cuda_pre_ms = self.timing_ring.last_pre_ms;
                    return Ok(FrameStepMetrics {
                        cuda_pre_ms,
                        rife_ms: 0.0,
                        sr_ms: 0.0,
                        present_ms: 0.0,
                        total_gpu_ms: cuda_pre_ms,
                        output_width: out_w,
                        output_height: out_h,
                        active_ep: ep,
                        frames_presented: 0,
                        dup_skipped: false,
                        scene_cut_bypassed: false,
                        interrupted: true,
                    });
                }

                let present_ms = self.present_rgba_out(out_w, out_h, sync_interval)?;
                self.timing_ring.harvest_completed();
                let cuda_pre_ms = self.timing_ring.last_pre_ms;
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

            let cur_key = SrCacheKey {
                sr_tier: self.loaded_sr_tier,
                sr_quality: eff.sr_quality,
                sr_mode: eff.sr_mode,
                in_dtype,
                out_dtype,
                order,
                scale,
                pad_w,
                pad_h,
                content_w: decoded.width,
                content_h: decoded.height,
            };
            // Keep the preceding raw input intact until comparison. The two
            // existing buffers exchange roles; no extra full-frame allocation.
            let compare_input = self.sr_kf_cache.is_some_and(|c| {
                c.input_source == SrKfInputSource::SrInBuf && c.key == cur_key
            }) && self.sr_in_buf.size_bytes() >= in_bytes
                && self.sr_out_buf.size_bytes() >= out_bytes;
            self.cached_render = None;
            self.sr_kf_cache = None;

            ensure_buf_size(&self.stream, &mut self.sr_in_buf, in_bytes)?;
            ensure_buf_size(&self.stream, &mut self.sr_out_buf, out_bytes)?;
            if compare_input {
                ensure_buf_size(&self.stream, &mut self.sr_cond_buf, in_bytes)?;
                ensure_buf_size(&self.stream, &mut self.diff_scratch_16b, 16)?;
                std::mem::swap(&mut self.sr_cond_buf, &mut self.sr_in_buf);
            }
            ensure_rgba_out_size(
                &self.ctx,
                &self.stream,
                &mut self.rgba_out_buf,
                (out_w as usize) * (out_h as usize) * 4,
            )?;

            let pre_span = self.timing_ring.start_span(
                &self.ctx,
                timing_slot,
                TimingKind::CudaPrePost,
                stream,
            )?;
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
            let (held, patch) = if compare_input && self.sr_roi_enabled && in_dtype == TensorDtype::Fp16 {
                let changed = self.kernels.sr_changed_bounds_ptrs(
                    self.sr_in_buf.ptr(),
                    self.sr_cond_buf.ptr(),
                    pad_w,
                    pad_h,
                    self.sr_roi_tolerance,
                    &self.diff_scratch_16b,
                    &self.stream,
                ).map_err(|e| e.to_string())?;
                (changed.is_none(), changed.and_then(|rect| roi::Patch::plan([pad_w, pad_h], rect)))
            } else {
                let same = compare_input && self.kernels.tensors_identical(
                    &self.sr_in_buf, &self.sr_cond_buf, in_bytes, &self.diff_scratch_16b, &self.stream,
                ).map_err(|e| e.to_string())?;
                (same, None)
            };
            if held && self.sr_roi_tolerance > 0 {
                // Keep the original raw tensor that produced `sr_out_buf` to prevent temporal drift.
                std::mem::swap(&mut self.sr_cond_buf, &mut self.sr_in_buf);
            }
            let conditioned = if held {
                None
            } else {
                Some(self.prepare_conditioned_sr_input(
                    self.sr_in_buf.ptr(), in_dtype, pad_w, pad_h,
                    decoded.width, decoded.height, order, eff, stream,
                )?)
            };
            self.timing_ring.end_span(timing_slot, pre_span, stream)?;

            self.sr_roi_stats.kf_total += 1;
            let sr_ep_raw = if let Some(cond_in_ptr) = conditioned {
                let sr_span = self.timing_ring.start_span(
                    &self.ctx, timing_slot, TimingKind::Sr, stream,
                )?;
                let sr = self.sr_runner.as_mut().unwrap();
                let mut used_patch: Option<roi::Patch> = None;
                let partial = patch.and_then(|region| {
                    match region.render(sr, &self.ctx, &self.stream, cond_in_ptr, self.sr_out_buf.ptr()) {
                        Ok(ep) => {
                            used_patch = Some(region);
                            Some(ep)
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Disabling partial SR and restoring the entire output");
                            self.sr_roi_enabled = false;
                            None
                        }
                    }
                });
                let active_ep = match partial {
                    Some(ep) => {
                        self.sr_roi_stats.kf_patch += 1;
                        self.sr_roi_stats.kf_patch_area_sum += used_patch.unwrap().area_fraction();
                        ep
                    }
                    None => {
                        self.sr_roi_stats.kf_full += 1;
                        sr.run_with_ptrs(
                            cond_in_ptr, self.sr_out_buf.ptr(), pad_w, pad_h, stream, false,
                        ).map_err(|e| format!("SR inference failed: {e}"))?.active_ep
                    }
                };
                self.timing_ring.end_span(timing_slot, sr_span, stream)?;
                active_ep
            } else {
                self.sr_roi_stats.kf_held += 1;
                self.sr_runner.as_ref().unwrap().active_ep()
            };
            let sharpen = if eff.sr_quality == SrQuality::Quality
                && (sr_content_w < out_w || sr_content_h < out_h)
            {
                cuda_sharpen_for_enhance(SrQuality::Ultra, eff.sr_mode)
            } else {
                cuda_sharpen_for_enhance(eff.sr_quality, eff.sr_mode)
            };
            let sr_ep = format_enhance_ep(eff, fi_mult, None, Some(sr_ep_raw), fallback);
            let cascade = extra_sr_pass(eff, sr_content_w, out_w);

            let post_span = self.timing_ring.start_span(
                &self.ctx,
                timing_slot,
                TimingKind::CudaPrePost,
                stream,
            )?;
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
                cascade,
                compare,
            )?;
            self.timing_ring.end_span(timing_slot, post_span, stream)?;
            self.timing_ring.commit_frame(timing_slot);

            if matches!(pace_fn(decoded.pts_us, false, true), PaceAction::Interrupt) {
                self.cached_render = None;
                self.sr_kf_cache = None;
                self.timing_ring.harvest_completed();
                let cuda_pre_ms = self.timing_ring.last_pre_ms;
                let sr_ms = if held { 0.0 } else { self.timing_ring.last_sr_ms };
                return Ok(FrameStepMetrics {
                    cuda_pre_ms,
                    rife_ms: 0.0,
                    sr_ms,
                    present_ms: 0.0,
                    total_gpu_ms: cuda_pre_ms + sr_ms,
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
            self.timing_ring.harvest_completed();
            let cuda_pre_ms = self.timing_ring.last_pre_ms;
            let sr_ms = if held { 0.0 } else { self.timing_ring.last_sr_ms };
            self.sr_kf_cache = Some(SrKfCache {
                key: cur_key,
                input_source: SrKfInputSource::SrInBuf,
            });
            self.cached_render = Some(CachedNchwRender {
                src_pts_us: decoded.pts_us,
                src_luma_ptr: decoded.luma_ptr,
                src_chroma_ptr: decoded.chroma_ptr,
                src_w: decoded.width,
                src_h: decoded.height,
                is_subframe: false,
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
                a4k_cfg: cascade,
                active_ep: sr_ep.clone(),
            });
            self.last_output_width = out_w;
            self.last_output_height = out_h;
            self.last_active_ep = sr_ep.clone();

            return Ok(FrameStepMetrics {
                cuda_pre_ms,
                rife_ms: 0.0,
                sr_ms,
                present_ms,
                total_gpu_ms: cuda_pre_ms + sr_ms + present_ms,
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
        // Honor user's interpolation resolution choice (480p / 720p / 1080p / 2K / 4K) up to native source dims.
        let requested_max_rife_h = match eff.fi_resolution {
            FiResolution::P480 => 480u32,
            FiResolution::P720 => 720u32,
            FiResolution::P1080 => 1080u32,
            FiResolution::P1440 => 1440u32,
            FiResolution::P2160 => 2160u32,
        };
        let target_pw_content = if decoded.height > requested_max_rife_h {
            ((decoded.width as f64 * (requested_max_rife_h as f64) / decoded.height as f64).round()
                as u32)
                .max(2)
                & !1
        } else {
            decoded.width
        };
        let target_ph_content = decoded.height.min(requested_max_rife_h);
        if (target_pw_content > 1920 || target_ph_content > 1080) && !self.rife_uhd_unsupported {
            self.ensure_rife_for_profile(RifeProfileTier::Uhd4k, false)?;
        }
        let max_rife_h = if self.rife_uhd_unsupported {
            requested_max_rife_h.min(1080)
        } else {
            requested_max_rife_h
        };
        let (pw_content, ph_content) = if decoded.height > max_rife_h {
            let scaled_w = ((decoded.width as f64 * (max_rife_h as f64) / decoded.height as f64)
                .round() as u32)
                .max(2)
                & !1;
            (scaled_w, max_rife_h)
        } else {
            (decoded.width, decoded.height)
        };
        // TensorRT SR profiles cap inputs at 1088x1920; native >1080p frames use CUDA Anime4K CNN cleanly.
        let use_ai_sr = native_ai;

        let (
            proc_w,
            proc_h,
            pad_w,
            pad_h,
            rife_in_dtype,
            rife_out_dtype,
            rife_order,
            supports_continuous_fi,
            sr_scale,
            sr_out_dtype,
            sr_order,
        ) = {
            let rife = self
                .rife_runner
                .as_ref()
                .ok_or_else(|| "RifeRunner not initialized".to_string())?;
            let (mut pw, mut ph) = rife
                .padded_dims(pw_content, ph_content)
                .map_err(|e| e.to_string())?;
            let continuous_fi = rife.supports_continuous_timestep();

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
                    continuous_fi,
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
                    continuous_fi,
                    1u32,
                    rife.output_dtype(),
                    map_channel_order(rife.channel_order()),
                )
            }
        };

        let single_in_bytes = 3usize * pad_w as usize * pad_h as usize * dtype_bytes(rife_in_dtype);
        let single_out_bytes =
            3usize * pad_w as usize * pad_h as usize * dtype_bytes(rife_out_dtype);
        ensure_buf_size(&self.stream, &mut self.rife_prev_buf, single_in_bytes)?;
        ensure_buf_size(&self.stream, &mut self.rife_curr_buf, single_in_bytes)?;
        ensure_buf_size(&self.stream, &mut self.rife_mid_buf, single_out_bytes)?;
        ensure_buf_size(&self.stream, &mut self.diff_scratch_16b, 16)?;
        if buffers_mult >= 3 {
            ensure_buf_size(&self.stream, &mut self.rife_q1_buf, single_out_bytes)?;
            ensure_buf_size(&self.stream, &mut self.rife_q3_buf, single_out_bytes)?;
            if target_mode || buffers_mult == 3 {
                ensure_buf_size(&self.stream, &mut self.rife_blend_buf, single_out_bytes)?;
            }
        }

        let out_pad_w = pad_w * sr_scale;
        let out_pad_h = pad_h * sr_scale;
        let content_scaled_w = proc_w * sr_scale;
        let content_scaled_h = proc_h * sr_scale;
        ensure_rgba_out_size(
            &self.ctx,
            &self.stream,
            &mut self.rgba_out_buf,
            (out_w as usize) * (out_h as usize) * 4,
        )?;

        let dims_key = (proc_w, proc_h, pad_w, pad_h, rife_in_dtype, rife_order);
        if self.prev_rife_dims != Some(dims_key) {
            self.has_prev_rife = false;
            self.rife_prev_gen = self.rife_prev_gen.wrapping_add(1);
            self.sr_sub_cache = None;
            self.prev_rife_dims = Some(dims_key);
        }

        // 1. Convert current decoded NV12/P016 frame -> rife_curr_buf (aligned NCHW) asynchronously.
        let pre_span =
            self.timing_ring
                .start_span(&self.ctx, timing_slot, TimingKind::CudaPrePost, stream)?;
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
        self.timing_ring.end_span(timing_slot, pre_span, stream)?;

        let mut present_ms = 0.0f32;
        let mut frames_presented = 0u32;
        let mut dup_skipped = false;
        let mut scene_cut_bypassed = false;
        let mut interrupted = false;
        let mut diff_host_ms = 0.0f32;

        let mut active_ep_rife: Option<&'static str> = None;
        let mut sr_step = FiStepSrState::default();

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
            diff_host_ms = t_diff.elapsed().as_secs_f32() * 1000.0;

            if diff.is_duplicate {
                dup_skipped = true;
            } else if diff.is_scene_cut {
                scene_cut_bypassed = true;
            } else {
                should_interpolate = true;
            }
        }
        sr_step.dup_skipped = dup_skipped;

        let grid = target_mode.then(|| TargetGrid::new(
            self.prev_pts_us.unwrap_or(decoded.pts_us), decoded.pts_us, eff.fi_target_fps,
        ));
        let fi_mult = match grid {
            Some(g) if supports_continuous_fi => g.count,
            Some(g) => g.count.min(4),
            None => fi_mult,
        };
        should_interpolate &= fi_mult > 1;
        self.begin_fi_details(decoded, eff, compare, (out_w, out_h), should_interpolate)?;
        let mut pace_fn = |pts, subframe: bool, wait| {
            let due = if subframe { pts } else { grid.map_or(pts, |g| g.pts(0)) };
            pace_fn(due, subframe, wait)
        };

        let cur_sr_key = (pad_w, pad_h, self.loaded_sr_tier);
        if use_ai_sr && self.perf_sr_key != Some(cur_sr_key) {
            self.perf_sr_key = Some(cur_sr_key);
            self.sr_overload_cooldown = 0;
            self.sr_overload_keyframe_ai = false;
            self.timing_ring.invalidate_sr_estimates();
        }

        let mut keyframe_use_ai_sr = use_ai_sr;
        let mut subframe_use_ai_sr = use_ai_sr;
        let mut sr_overload_auto = false;
        if let (true, true, Some(budget_us)) = (use_ai_sr, allow_rife, frame_budget_us) {
            let budget_ms = (budget_us.max(4_000) as f32) / 1000.0;
            let rife_passes = if fi_mult == 3 && !supports_continuous_fi {
                3.0
            } else {
                f32::from(fi_mult - 1)
            };
            let rife_est = rife_passes * self.timing_ring.ema_rife_call_ms.max(2.0);
            if self.sr_overload_cooldown > 0 {
                self.sr_overload_cooldown -= 1;
                subframe_use_ai_sr = false;
                keyframe_use_ai_sr = self.sr_overload_keyframe_ai;
                sr_overload_auto = true;
                // Full fallback produces no SR samples. Retire the stale epoch so
                // the next frame probes current performance instead of locking out AI.
                if self.sr_overload_cooldown == 0 && !keyframe_use_ai_sr {
                    self.timing_ring.invalidate_sr_estimates();
                }
            } else if self.timing_ring.ema_sr_call_ms > 0.5 {
                let per_sr_call =
                    self.timing_ring.ema_sr_call_ms + self.timing_ring.ema_post_call_ms.max(0.5);
                let est_total_ms = rife_est + (fi_mult as f32) * per_sr_call;
                if est_total_ms > budget_ms * 0.92 {
                    // Keyframe-Priority Hybrid SR: keep real keyframes on TensorRT AI SR whenever
                    // offloading only transient RIFE subframes to fast CUDA Anime4K fits frame budget.
                    let super_4x_extra = if (out_w as u64) * 10 > (proc_w as u64) * 24
                        && (out_h as u64) * 10 > (proc_h as u64) * 24
                    {
                        0.22f32
                    } else {
                        0.0f32
                    };
                    let fi_pixel_ratio =
                        ((proc_w as f32) * (proc_h as f32)) / (1920.0f32 * 1080.0f32)
                            + super_4x_extra;
                    let (preferred_a4k_tier, can_keep_keyframe_ai) = overload_plan(
                        budget_ms, rife_est, per_sr_call, fi_mult, eff.sr_mode,
                        self.ctx.device().compute_capability().0 >= 8,
                        fi_pixel_ratio,
                    );
                    self.sr_overload_cooldown = 48;
                    self.sr_overload_tier = preferred_a4k_tier;
                    self.sr_overload_keyframe_ai = can_keep_keyframe_ai;
                    subframe_use_ai_sr = false;
                    keyframe_use_ai_sr = can_keep_keyframe_ai;
                    sr_overload_auto = true;
                }
            }
        } else if !use_ai_sr {
            self.sr_overload_cooldown = 0;
            self.sr_overload_tier = SrQuality::Balanced;
            self.sr_overload_keyframe_ai = false;
        }

        let step_eff = if sr_overload_auto {
            EnhanceConfig {
                sr_quality: self.sr_overload_tier,
                ..eff
            }
        } else {
            eff
        };
        let subframe_a4k_cfg = if subframe_use_ai_sr || !eff.sr_enabled {
            None
        } else {
            let mut cfg = Anime4kConfig::from_enhance(step_eff.sr_quality, step_eff.sr_mode);
            // Match keyframe stroke thickness on interpolated frames: avoid thinning/bloating
            // bold cel contours while letting the anti-ringing clamped restore keep crisp edges.
            if out_w > proc_w || out_h > proc_h {
                cfg.sharpen_strength *= 0.65;
                cfg.line_darken *= 0.55;
                cfg.thin_strength = 0.0;
            }
            Some(cfg)
        };
        let keyframe_a4k_cfg = if keyframe_use_ai_sr || !eff.sr_enabled {
            None
        } else {
            Some(Anime4kConfig::from_enhance(
                step_eff.sr_quality,
                step_eff.sr_mode,
            ))
        };
        let resolve_sharpen = |is_ai: bool| -> AnimeSharpenConfig {
            if !eff.sr_enabled {
                AnimeSharpenConfig {
                    sharpen_strength: 0.0,
                    line_darken: 0.0,
                }
            } else if !is_ai {
                cuda_sharpen_for_enhance(step_eff.sr_quality, eff.sr_mode)
            } else if eff.sr_quality == SrQuality::Quality
                && (content_scaled_w < out_w || content_scaled_h < out_h)
            {
                cuda_sharpen_for_enhance(SrQuality::Ultra, eff.sr_mode)
            } else {
                cuda_sharpen_for_enhance(eff.sr_quality, eff.sr_mode)
            }
        };
        let mut post_sharpen = resolve_sharpen(subframe_use_ai_sr);
        if subframe_use_ai_sr && (out_w > content_scaled_w || out_h > content_scaled_h) {
            post_sharpen.sharpen_strength *= 0.72;
            post_sharpen.line_darken *= 0.65;
        }
        let kf_post_sharpen = resolve_sharpen(keyframe_use_ai_sr);
        let (eff_pad_w, eff_pad_h, eff_content_w, eff_content_h) = if subframe_use_ai_sr {
            (out_pad_w, out_pad_h, content_scaled_w, content_scaled_h)
        } else {
            (pad_w, pad_h, proc_w, proc_h)
        };
        let (kf_eff_pad_w, kf_eff_pad_h, kf_eff_content_w, kf_eff_content_h) = if keyframe_use_ai_sr
        {
            (out_pad_w, out_pad_h, content_scaled_w, content_scaled_h)
        } else {
            (pad_w, pad_h, proc_w, proc_h)
        };
        let subframe_pred_us = if frame_budget_us.is_some() {
            let sr_est = if subframe_use_ai_sr {
                self.timing_ring.ema_sr_call_ms.max(8.0)
            } else {
                0.0
            };
            let post_est = self.timing_ring.ema_post_call_ms.max(1.0);
            ((self.timing_ring.ema_rife_call_ms.max(3.0) + sr_est + post_est) * 700.0) as i64
        } else {
            0
        };
        let sr_only_pred_us = if frame_budget_us.is_some() && subframe_use_ai_sr {
            ((self.timing_ring.ema_sr_call_ms.max(8.0) + self.timing_ring.ema_post_call_ms.max(1.0))
                * 750.0) as i64
        } else {
            0
        };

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
            // Local to this source pair. If pacing skips the first timestep,
            // the first actual inference still stages both external images.
            let mut direct_inputs = (prev_ptr, curr_ptr);

            if fi_mult == 3 && supports_continuous_fi && !target_mode {
                // Direct continuous-timestep 3x FI (t = 1/3, t = 2/3) with zero alpha-blend ghosting
                // and 33% fewer RIFE passes (2 passes instead of 3 recursive passes).
                let pts1 = prev_pts + dt / 3;
                match pace_fn(pts1.saturating_sub(subframe_pred_us), true, false) {
                    PaceAction::Interrupt => {
                        interrupted = true;
                    }
                    PaceAction::SkipSubframe => {}
                    PaceAction::Present => {
                        {
                            let rife_span = self.timing_ring.start_span(
                                &self.ctx,
                                timing_slot,
                                TimingKind::Rife,
                                stream,
                            )?;
                            let rife = self.rife_runner.as_mut().unwrap();
                            let r_stats = rife
                                .run_with_ptrs(
                                    prev_ptr,
                                    curr_ptr,
                                    mid_ptr,
                                    pad_w,
                                    pad_h,
                                    1.0 / 3.0,
                                    stream,
                                    false,
                                )
                                .map_err(|e| format!("RIFE t=1/3 failed: {e}"))?;
                            direct_inputs = rife.staged_pair(pad_w, pad_h).unwrap_or(direct_inputs);
                            active_ep_rife = Some(r_stats.active_ep);
                            self.timing_ring.end_span(timing_slot, rife_span, stream)?;
                        }
                        let act1 = self.emit_rife_tensor(
                            decoded,
                            mid_ptr,
                            CachedNchwBuf::RifeMid,
                            rife_out_dtype,
                            rife_order,
                            pad_w,
                            pad_h,
                            eff_pad_w,
                            eff_pad_h,
                            eff_content_w,
                            eff_content_h,
                            subframe_use_ai_sr,
                            sr_overload_auto,
                            subframe_a4k_cfg,
                            sr_out_dtype,
                            sr_order,
                            out_w,
                            out_h,
                            post_sharpen,
                            step_eff,
                            fi_mult,
                            compare,
                            pts1,
                            true,
                            sr_only_pred_us,
                            sync_interval,
                            timing_slot,
                            &mut present_ms,
                            &mut frames_presented,
                            active_ep_rife,
                            &mut sr_step,
                            &mut pace_fn,
                        )?;
                        if act1 == PaceAction::Interrupt {
                            interrupted = true;
                        }
                    }
                }
                if !interrupted {
                    let pts2 = prev_pts + (dt * 2) / 3;
                    match pace_fn(pts2.saturating_sub(subframe_pred_us), true, false) {
                        PaceAction::Interrupt => {
                            interrupted = true;
                        }
                        PaceAction::SkipSubframe => {}
                        PaceAction::Present => {
                            {
                                let rife_span = self.timing_ring.start_span(
                                    &self.ctx,
                                    timing_slot,
                                    TimingKind::Rife,
                                    stream,
                                )?;
                                let rife = self.rife_runner.as_mut().unwrap();
                                let r_stats = rife
                                    .run_with_ptrs(
                                        direct_inputs.0,
                                        direct_inputs.1,
                                        mid_ptr,
                                        pad_w,
                                        pad_h,
                                        2.0 / 3.0,
                                        stream,
                                        false,
                                    )
                                    .map_err(|e| format!("RIFE t=2/3 failed: {e}"))?;
                                if active_ep_rife.is_none() {
                                    active_ep_rife = Some(r_stats.active_ep);
                                }
                                self.timing_ring.end_span(timing_slot, rife_span, stream)?;
                            }
                            let act2 = self.emit_rife_tensor(
                                decoded,
                                mid_ptr,
                                CachedNchwBuf::RifeMid,
                                rife_out_dtype,
                                rife_order,
                                pad_w,
                                pad_h,
                                eff_pad_w,
                                eff_pad_h,
                                eff_content_w,
                                eff_content_h,
                                subframe_use_ai_sr,
                                sr_overload_auto,
                                subframe_a4k_cfg,
                                sr_out_dtype,
                                sr_order,
                                out_w,
                                out_h,
                                post_sharpen,
                                step_eff,
                                fi_mult,
                                compare,
                                pts2,
                                true,
                                sr_only_pred_us,
                                sync_interval,
                                timing_slot,
                                &mut present_ms,
                                &mut frames_presented,
                                active_ep_rife,
                                &mut sr_step,
                                &mut pace_fn,
                            )?;
                            if act2 == PaceAction::Interrupt {
                                interrupted = true;
                            }
                        }
                    }
                }
            } else if supports_continuous_fi {
                // Each prediction reads only the two originals. The CUDA stream
                // consumes the previous result before reusing the midpoint buffer.
                // Preflight 2x here too: don't spend a full inference on a late midpoint.
                for i in 1..fi_mult {
                    let (pts_t, t_val) = if let Some(g) = grid {
                        let pts = g.pts(fi_mult - i);
                        (pts, (pts - prev_pts) as f32 / dt as f32)
                    } else {
                        (prev_pts + dt * i64::from(i) / i64::from(fi_mult),
                         f32::from(i) / f32::from(fi_mult))
                    };
                    if interrupted {
                        break;
                    }
                    match pace_fn(pts_t.saturating_sub(subframe_pred_us), true, false) {
                        PaceAction::Interrupt => {
                            interrupted = true;
                        }
                        PaceAction::SkipSubframe => {}
                        PaceAction::Present => {
                            {
                                let rife_span = self.timing_ring.start_span(
                                    &self.ctx,
                                    timing_slot,
                                    TimingKind::Rife,
                                    stream,
                                )?;
                                let rife = self.rife_runner.as_mut().unwrap();
                                let r_stats = rife
                                    .run_with_ptrs(
                                        direct_inputs.0, direct_inputs.1, mid_ptr, pad_w, pad_h,
                                        t_val, stream, false,
                                    )
                                    .map_err(|e| format!("RIFE t={t_val} failed: {e}"))?;
                                if active_ep_rife.is_none() {
                                    direct_inputs = rife.staged_pair(pad_w, pad_h).unwrap_or(direct_inputs);
                                    active_ep_rife = Some(r_stats.active_ep);
                                }
                                self.timing_ring.end_span(timing_slot, rife_span, stream)?;
                            }
                            let act = self.emit_rife_tensor(
                                decoded,
                                mid_ptr,
                                CachedNchwBuf::RifeMid,
                                rife_out_dtype,
                                rife_order,
                                pad_w,
                                pad_h,
                                eff_pad_w,
                                eff_pad_h,
                                eff_content_w,
                                eff_content_h,
                                subframe_use_ai_sr,
                                sr_overload_auto,
                                subframe_a4k_cfg,
                                sr_out_dtype,
                                sr_order,
                                out_w,
                                out_h,
                                post_sharpen,
                                step_eff,
                                fi_mult,
                                compare,
                                pts_t,
                                true,
                                sr_only_pred_us,
                                sync_interval,
                                timing_slot,
                                &mut present_ms,
                                &mut frames_presented,
                                active_ep_rife,
                                &mut sr_step,
                                &mut pace_fn,
                            )?;
                            if act == PaceAction::Interrupt {
                                interrupted = true;
                            }
                        }
                    }
                }
            } else {
                // Midpoint t = 0.50: RIFE(prev, curr -> mid) without mid-frame sync.
                {
                    let rife_span =
                        self.timing_ring
                            .start_span(&self.ctx, timing_slot, TimingKind::Rife, stream)?;
                    let rife = self.rife_runner.as_mut().unwrap();
                    let r_stats = rife
                        .run_with_ptrs(prev_ptr, curr_ptr, mid_ptr, pad_w, pad_h, 0.5, stream, false)
                        .map_err(|e| format!("RIFE midpoint failed: {e}"))?;
                    active_ep_rife = Some(r_stats.active_ep);
                    self.timing_ring.end_span(timing_slot, rife_span, stream)?;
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
                        eff_pad_w,
                        eff_pad_h,
                        eff_content_w,
                        eff_content_h,
                        subframe_use_ai_sr,
                        sr_overload_auto,
                        subframe_a4k_cfg,
                        sr_out_dtype,
                        sr_order,
                        out_w,
                        out_h,
                        post_sharpen,
                        step_eff,
                        fi_mult,
                        compare,
                        prev_pts + dt / 2,
                        true,
                        sr_only_pred_us,
                        sync_interval,
                        timing_slot,
                        &mut present_ms,
                        &mut frames_presented,
                        active_ep_rife,
                        &mut sr_step,
                        &mut pace_fn,
                    )?;
                    if act == PaceAction::Interrupt {
                        interrupted = true;
                    }
                }
                3 => {
                    // Sub-frame 1 (t = 1/3): q1 = RIFE(prev, mid), blend(q1, mid, 1/3)
                    let pts1 = prev_pts + dt / 3;
                    match pace_fn(pts1.saturating_sub(subframe_pred_us), true, false) {
                        PaceAction::Interrupt => {
                            interrupted = true;
                        }
                        PaceAction::SkipSubframe => {}
                        PaceAction::Present => {
                            {
                                let rife_span = self.timing_ring.start_span(
                                    &self.ctx,
                                    timing_slot,
                                    TimingKind::Rife,
                                    stream,
                                )?;
                                let rife = self.rife_runner.as_mut().unwrap();
                                rife.run_with_ptrs(
                                    prev_ptr, mid_ptr, q1_ptr, pad_w, pad_h, 0.5, stream, false,
                                )
                                .map_err(|e| format!("RIFE q1 failed: {e}"))?;
                                self.timing_ring.end_span(timing_slot, rife_span, stream)?;
                            }
                            let blend_span = self.timing_ring.start_span(
                                &self.ctx,
                                timing_slot,
                                TimingKind::CudaPrePost,
                                stream,
                            )?;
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
                            self.timing_ring.end_span(timing_slot, blend_span, stream)?;
                            let act1 = self.emit_rife_tensor(
                                decoded,
                                blend_ptr,
                                CachedNchwBuf::RifeBlend,
                                rife_out_dtype,
                                rife_order,
                                pad_w,
                                pad_h,
                                eff_pad_w,
                                eff_pad_h,
                                eff_content_w,
                                eff_content_h,
                                subframe_use_ai_sr,
                                sr_overload_auto,
                                subframe_a4k_cfg,
                                sr_out_dtype,
                                sr_order,
                                out_w,
                                out_h,
                                post_sharpen,
                                step_eff,
                                fi_mult,
                                compare,
                                pts1,
                                true,
                                sr_only_pred_us,
                                sync_interval,
                                timing_slot,
                                &mut present_ms,
                                &mut frames_presented,
                                active_ep_rife,
                                &mut sr_step,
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
                        match pace_fn(pts2.saturating_sub(subframe_pred_us), true, false) {
                            PaceAction::Interrupt => {
                                interrupted = true;
                            }
                            PaceAction::SkipSubframe => {}
                            PaceAction::Present => {
                                {
                                    let rife_span = self.timing_ring.start_span(
                                        &self.ctx,
                                        timing_slot,
                                        TimingKind::Rife,
                                        stream,
                                    )?;
                                    let rife = self.rife_runner.as_mut().unwrap();
                                    rife.run_with_ptrs(
                                        mid_ptr, curr_ptr, q3_ptr, pad_w, pad_h, 0.5, stream, false,
                                    )
                                    .map_err(|e| format!("RIFE q3 failed: {e}"))?;
                                    self.timing_ring.end_span(timing_slot, rife_span, stream)?;
                                }
                                let blend_span = self.timing_ring.start_span(
                                    &self.ctx,
                                    timing_slot,
                                    TimingKind::CudaPrePost,
                                    stream,
                                )?;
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
                                self.timing_ring.end_span(timing_slot, blend_span, stream)?;
                                let act2 = self.emit_rife_tensor(
                                    decoded,
                                    blend_ptr,
                                    CachedNchwBuf::RifeBlend,
                                    rife_out_dtype,
                                    rife_order,
                                    pad_w,
                                    pad_h,
                                    eff_pad_w,
                                    eff_pad_h,
                                    eff_content_w,
                                    eff_content_h,
                                    subframe_use_ai_sr,
                                    sr_overload_auto,
                                    subframe_a4k_cfg,
                                    sr_out_dtype,
                                    sr_order,
                                    out_w,
                                    out_h,
                                    post_sharpen,
                                    step_eff,
                                    fi_mult,
                                    compare,
                                    pts2,
                                    true,
                                    sr_only_pred_us,
                                    sync_interval,
                                    timing_slot,
                                    &mut present_ms,
                                    &mut frames_presented,
                                    active_ep_rife,
                                    &mut sr_step,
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
                    // 4x Recursive Bisection fallback for models without continuous timestep support
                    let pts_q1 = prev_pts + dt / 4;
                    match pace_fn(pts_q1.saturating_sub(subframe_pred_us), true, false) {
                        PaceAction::Interrupt => {
                            interrupted = true;
                        }
                        PaceAction::SkipSubframe => {}
                        PaceAction::Present => {
                            {
                                let rife_span = self.timing_ring.start_span(
                                    &self.ctx,
                                    timing_slot,
                                    TimingKind::Rife,
                                    stream,
                                )?;
                                let rife = self.rife_runner.as_mut().unwrap();
                                rife.run_with_ptrs(
                                    prev_ptr, mid_ptr, q1_ptr, pad_w, pad_h, 0.5, stream, false,
                                )
                                .map_err(|e| format!("RIFE 4x q1 failed: {e}"))?;
                                self.timing_ring.end_span(timing_slot, rife_span, stream)?;
                            }
                            let act1 = self.emit_rife_tensor(
                                decoded,
                                q1_ptr,
                                CachedNchwBuf::RifeQ1,
                                rife_out_dtype,
                                rife_order,
                                pad_w,
                                pad_h,
                                eff_pad_w,
                                eff_pad_h,
                                eff_content_w,
                                eff_content_h,
                                subframe_use_ai_sr,
                                sr_overload_auto,
                                subframe_a4k_cfg,
                                sr_out_dtype,
                                sr_order,
                                out_w,
                                out_h,
                                post_sharpen,
                                step_eff,
                                fi_mult,
                                compare,
                                pts_q1,
                                true,
                                sr_only_pred_us,
                                sync_interval,
                                timing_slot,
                                &mut present_ms,
                                &mut frames_presented,
                                active_ep_rife,
                                &mut sr_step,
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
                            eff_pad_w,
                            eff_pad_h,
                            eff_content_w,
                            eff_content_h,
                            subframe_use_ai_sr,
                            sr_overload_auto,
                            subframe_a4k_cfg,
                            sr_out_dtype,
                            sr_order,
                            out_w,
                            out_h,
                            post_sharpen,
                            step_eff,
                            fi_mult,
                            compare,
                            pts_mid,
                            true,
                            sr_only_pred_us,
                            sync_interval,
                            timing_slot,
                            &mut present_ms,
                            &mut frames_presented,
                            active_ep_rife,
                            &mut sr_step,
                            &mut pace_fn,
                        )?;
                        if act2 == PaceAction::Interrupt {
                            interrupted = true;
                        }
                    }
                    if !interrupted {
                        let pts_q3 = prev_pts + (dt * 3) / 4;
                        match pace_fn(pts_q3.saturating_sub(subframe_pred_us), true, false) {
                            PaceAction::Interrupt => {
                                interrupted = true;
                            }
                            PaceAction::SkipSubframe => {}
                            PaceAction::Present => {
                                {
                                    let rife_span = self.timing_ring.start_span(
                                        &self.ctx,
                                        timing_slot,
                                        TimingKind::Rife,
                                        stream,
                                    )?;
                                    let rife = self.rife_runner.as_mut().unwrap();
                                    rife.run_with_ptrs(
                                        mid_ptr, curr_ptr, q3_ptr, pad_w, pad_h, 0.5, stream, false,
                                    )
                                    .map_err(|e| format!("RIFE 4x q3 failed: {e}"))?;
                                    self.timing_ring.end_span(timing_slot, rife_span, stream)?;
                                }
                                let act3 = self.emit_rife_tensor(
                                    decoded,
                                    q3_ptr,
                                    CachedNchwBuf::RifeQ3,
                                    rife_out_dtype,
                                    rife_order,
                                    pad_w,
                                    pad_h,
                                    eff_pad_w,
                                    eff_pad_h,
                                    eff_content_w,
                                    eff_content_h,
                                    subframe_use_ai_sr,
                                    sr_overload_auto,
                                    subframe_a4k_cfg,
                                    sr_out_dtype,
                                    sr_order,
                                    out_w,
                                    out_h,
                                    post_sharpen,
                                    step_eff,
                                    fi_mult,
                                    compare,
                                    pts_q3,
                                    true,
                                    sr_only_pred_us,
                                    sync_interval,
                                    timing_slot,
                                    &mut present_ms,
                                    &mut frames_presented,
                                    active_ep_rife,
                                    &mut sr_step,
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
        }

        // 4. Emit source keyframe at decoded.pts_us:
        //    - When `keyframe_use_ai_sr` is active and RIFE processed at lower FI resolution (`480p`/`720p`),
        //      run TensorRT AI SR (with unified held-frame & ROI partial update) on full native decoded resolution.
        //    - When `keyframe_use_ai_sr` is active at native FI resolution, run ROI/held-frame AI SR directly on `rife_curr_buf`.
        //    - When `keyframe_use_ai_sr` is false, use full native decoded frame through Anime4K/NV12 path.
        if !interrupted {
            let act_curr = if keyframe_use_ai_sr {
                if (proc_w < decoded.width || proc_h < decoded.height)
                    && decoded.width <= 1920
                    && decoded.height <= 1080
                {
                    self.emit_native_keyframe_ai_sr(
                        decoded,
                        out_w,
                        out_h,
                        eff,
                        step_eff,
                        fi_mult,
                        sr_overload_auto,
                        compare,
                        sync_interval,
                        timing_slot,
                        &mut present_ms,
                        &mut frames_presented,
                        active_ep_rife,
                        &mut sr_step,
                        &mut pace_fn,
                    )?
                } else {
                    let curr_ptr = self.rife_curr_buf.ptr();
                    self.emit_rife_tensor(
                        decoded,
                        curr_ptr,
                        CachedNchwBuf::RifePrev,
                        rife_in_dtype,
                        rife_order,
                        pad_w,
                        pad_h,
                        kf_eff_pad_w,
                        kf_eff_pad_h,
                        kf_eff_content_w,
                        kf_eff_content_h,
                        true,
                        sr_overload_auto,
                        None,
                        sr_out_dtype,
                        sr_order,
                        out_w,
                        out_h,
                        kf_post_sharpen,
                        eff,
                        fi_mult,
                        compare,
                        decoded.pts_us,
                        false,
                        0,
                        sync_interval,
                        timing_slot,
                        &mut present_ms,
                        &mut frames_presented,
                        active_ep_rife,
                        &mut sr_step,
                        &mut pace_fn,
                    )?
                }
            } else {
                self.emit_decoded_source_frame(
                    decoded,
                    keyframe_a4k_cfg,
                    out_w,
                    out_h,
                    compare,
                    sync_interval,
                    timing_slot,
                    &mut present_ms,
                    &mut frames_presented,
                    &mut pace_fn,
                )?
            };
            if act_curr == PaceAction::Interrupt {
                interrupted = true;
            }
        }

        if !interrupted {
            if let Some(history) = &mut self.fi_details {
                history.commit(&mut self.rgba_out_buf, compare);
            }
        }
        self.timing_ring.commit_frame(timing_slot);
        self.timing_ring.harvest_completed();
        let cuda_pre_ms = self.timing_ring.last_pre_ms + diff_host_ms;
        let rife_ms = if should_interpolate {
            self.timing_ring.last_rife_ms
        } else {
            0.0
        };
        let sr_ms = if sr_step.sr_ran {
            self.timing_ring.last_sr_ms
        } else {
            self.timing_ring.last_sr_ms = 0.0;
            0.0
        };

        if !interrupted {
            // 5. Swap curr -> prev only once the decoded source frame was presented.
            std::mem::swap(&mut self.rife_prev_buf, &mut self.rife_curr_buf);
            self.rife_prev_gen = self.rife_prev_gen.wrapping_add(1);
            self.has_prev_rife = true;
            self.prev_pts_us = Some(decoded.pts_us);
            if let Some(key) = sr_step.kf_rife_sr_key {
                self.sr_kf_cache = Some(SrKfCache {
                    key,
                    input_source: SrKfInputSource::RifePrevBuf {
                        gen: self.rife_prev_gen,
                    },
                });
            }
        } else if frames_presented > 0 {
            self.has_prev_rife = false;
            self.rife_prev_gen = self.rife_prev_gen.wrapping_add(1);
            self.prev_pts_us = None;
            self.cached_render = None;
            self.sr_kf_cache = None;
            self.sr_sub_cache = None;
        } else if self
            .cached_render
            .as_ref()
            .is_some_and(|c| c.buf != CachedNchwBuf::RifePrev)
        {
            self.cached_render = None;
        }

        let ep_final = format_enhance_ep_with_overload(
            step_eff,
            fi_mult,
            active_ep_rife.or_else(|| self.rife_runner.as_ref().map(|r| r.active_ep())),
            sr_step
                .active_ep_sr
                .or_else(|| self.sr_runner.as_ref().filter(|_| native_ai).map(|s| s.active_ep())),
            fallback,
            sr_overload_auto,
            keyframe_use_ai_sr,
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
    fn prepare_conditioned_sr_input(
        &mut self,
        src_nchw: CuDevicePtr,
        dtype: TensorDtype,
        pad_w: u32,
        pad_h: u32,
        content_w: u32,
        content_h: u32,
        order: ChannelOrder,
        eff: EnhanceConfig,
        stream: CuStreamHandle,
    ) -> Result<CuDevicePtr, String> {
        let (deband_s, bilat_s, clamp_s, sharpen_pre) =
            nchw_conditioning_for_enhance(eff.sr_quality, eff.sr_mode);
        let needed_bytes = 3usize * (pad_w as usize) * (pad_h as usize) * dtype_bytes(dtype);
        ensure_buf_size(&self.stream, &mut self.sr_cond_buf, needed_bytes)?;
        self.kernels
            .nchw_condition(
                src_nchw,
                self.sr_cond_buf.ptr(),
                dtype,
                pad_w,
                pad_h,
                content_w.min(pad_w).max(1),
                content_h.min(pad_h).max(1),
                order,
                deband_s,
                bilat_s,
                clamp_s,
                sharpen_pre,
                stream,
            )
            .map_err(|e| format!("nchw_condition failed: {e}"))?;
        Ok(self.sr_cond_buf.ptr())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_native_keyframe_ai_sr<F>(
        &mut self,
        decoded: &DecodedGpuFrame,
        out_w: u32,
        out_h: u32,
        eff: EnhanceConfig,
        step_eff: EnhanceConfig,
        fi_mult: u8,
        sr_overload_auto: bool,
        compare: CompareConfig,
        sync_interval: u32,
        timing_slot: Option<usize>,
        present_ms: &mut f32,
        frames_presented: &mut u32,
        active_ep_rife: Option<&'static str>,
        sr_step: &mut FiStepSrState,
        pace_fn: &mut F,
    ) -> Result<PaceAction, String>
    where
        F: FnMut(i64, bool, bool) -> PaceAction,
    {
        let stream = self.stream.handle();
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
        let in_bytes = 3usize * (pad_w as usize) * (pad_h as usize) * dtype_bytes(in_dtype);
        let out_bytes =
            3usize * (out_pad_w as usize) * (out_pad_h as usize) * dtype_bytes(out_dtype);

        let cur_key = SrCacheKey {
            sr_tier: self.loaded_sr_tier,
            sr_quality: eff.sr_quality,
            sr_mode: eff.sr_mode,
            in_dtype,
            out_dtype,
            order,
            scale,
            pad_w,
            pad_h,
            content_w: decoded.width,
            content_h: decoded.height,
        };
        // Keep the preceding keyframe's raw NCHW intact until comparison.
        // Subframes write to `sr_sub_out_buf` and only use `sr_cond_buf` as scratch.
        let compare_input = self.sr_kf_cache.is_some_and(|c| {
            c.input_source == SrKfInputSource::SrInBuf && c.key == cur_key
        }) && self.sr_in_buf.size_bytes() >= in_bytes
            && self.sr_out_buf.size_bytes() >= out_bytes;
        self.sr_kf_cache = None;

        ensure_buf_size(&self.stream, &mut self.sr_in_buf, in_bytes)?;
        ensure_buf_size(&self.stream, &mut self.sr_out_buf, out_bytes)?;
        if compare_input {
            ensure_buf_size(&self.stream, &mut self.sr_cond_buf, in_bytes)?;
            ensure_buf_size(&self.stream, &mut self.diff_scratch_16b, 16)?;
            std::mem::swap(&mut self.sr_cond_buf, &mut self.sr_in_buf);
        }

        let pre_span =
            self.timing_ring
                .start_span(&self.ctx, timing_slot, TimingKind::CudaPrePost, stream)?;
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
        let use_roi = compare_input
            && self.sr_roi_enabled
            && self.fi_sr_roi_enabled
            && in_dtype == TensorDtype::Fp16;
        let (held, patch) = if use_roi {
            let changed = self
                .kernels
                .sr_changed_bounds_ptrs(
                    self.sr_in_buf.ptr(),
                    self.sr_cond_buf.ptr(),
                    pad_w,
                    pad_h,
                    self.sr_roi_tolerance,
                    &self.diff_scratch_16b,
                    &self.stream,
                )
                .map_err(|e| e.to_string())?;
            (
                changed.is_none(),
                changed.and_then(|rect| roi::Patch::plan([pad_w, pad_h], rect)),
            )
        } else if compare_input && sr_step.dup_skipped {
            let same = self
                .kernels
                .tensors_identical(
                    &self.sr_in_buf,
                    &self.sr_cond_buf,
                    in_bytes,
                    &self.diff_scratch_16b,
                    &self.stream,
                )
                .map_err(|e| e.to_string())?;
            (same, None)
        } else {
            (false, None)
        };
        if held && self.sr_roi_tolerance > 0 {
            std::mem::swap(&mut self.sr_cond_buf, &mut self.sr_in_buf);
        }
        let conditioned = if held {
            None
        } else {
            Some(self.prepare_conditioned_sr_input(
                self.sr_in_buf.ptr(),
                in_dtype,
                pad_w,
                pad_h,
                decoded.width,
                decoded.height,
                order,
                eff,
                stream,
            )?)
        };
        self.timing_ring.end_span(timing_slot, pre_span, stream)?;

        self.sr_roi_stats.kf_total += 1;
        if let Some(cond_in_ptr) = conditioned {
            let sr_span =
                self.timing_ring
                    .start_span(&self.ctx, timing_slot, TimingKind::Sr, stream)?;
            let sr = self.sr_runner.as_mut().unwrap();
            let mut used_patch: Option<roi::Patch> = None;
            let partial = patch.and_then(|region| {
                match region.render(
                    sr,
                    &self.ctx,
                    &self.stream,
                    cond_in_ptr,
                    self.sr_out_buf.ptr(),
                ) {
                    Ok(ep) => {
                        used_patch = Some(region);
                        Some(ep)
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Disabling partial SR and restoring the entire keyframe output");
                        self.sr_roi_enabled = false;
                        None
                    }
                }
            });
            let active_ep = match partial {
                Some(ep) => {
                    self.sr_roi_stats.kf_patch += 1;
                    self.sr_roi_stats.kf_patch_area_sum += used_patch.unwrap().area_fraction();
                    ep
                }
                None => {
                    self.sr_roi_stats.kf_full += 1;
                    sr.run_with_ptrs(cond_in_ptr, self.sr_out_buf.ptr(), pad_w, pad_h, stream, false)
                        .map_err(|e| format!("Native keyframe SR failed: {e}"))?
                        .active_ep
                }
            };
            sr_step.sr_ran = true;
            sr_step.active_ep_sr = Some(active_ep);
            self.timing_ring.end_span(timing_slot, sr_span, stream)?;
        } else {
            self.sr_roi_stats.kf_held += 1;
            sr_step.active_ep_sr = Some(self.sr_runner.as_ref().unwrap().active_ep());
        }

        let sharpen = if eff.sr_quality == SrQuality::Quality
            && (sr_content_w < out_w || sr_content_h < out_h)
        {
            cuda_sharpen_for_enhance(SrQuality::Ultra, eff.sr_mode)
        } else {
            cuda_sharpen_for_enhance(eff.sr_quality, eff.sr_mode)
        };

        let post_span =
            self.timing_ring
                .start_span(&self.ctx, timing_slot, TimingKind::CudaPrePost, stream)?;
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
            None,
            compare,
        )?;
        self.timing_ring.end_span(timing_slot, post_span, stream)?;

        match pace_fn(decoded.pts_us, false, true) {
            PaceAction::Present => {}
            other => {
                self.cached_render = None;
                self.sr_kf_cache = None;
                return Ok(other);
            }
        }

        *present_ms += self.present_rgba_out(out_w, out_h, sync_interval)?;
        *frames_presented += 1;

        self.sr_kf_cache = Some(SrKfCache {
            key: cur_key,
            input_source: SrKfInputSource::SrInBuf,
        });
        let ep_now = format_enhance_ep_with_overload(
            step_eff,
            fi_mult,
            active_ep_rife.or_else(|| self.rife_runner.as_ref().map(|r| r.active_ep())),
            sr_step
                .active_ep_sr
                .or_else(|| self.sr_runner.as_ref().map(|s| s.active_ep())),
            FallbackState::None,
            sr_overload_auto,
            true,
        );
        self.cached_render = Some(CachedNchwRender {
            src_pts_us: decoded.pts_us,
            src_luma_ptr: decoded.luma_ptr,
            src_chroma_ptr: decoded.chroma_ptr,
            src_w: decoded.width,
            src_h: decoded.height,
            is_subframe: false,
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
            a4k_cfg: None,
            active_ep: ep_now,
        });
        Ok(PaceAction::Present)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_decoded_source_frame<F>(
        &mut self,
        decoded: &DecodedGpuFrame,
        a4k_cfg: Option<Anime4kConfig>,
        out_w: u32,
        out_h: u32,
        compare: CompareConfig,
        sync_interval: u32,
        timing_slot: Option<usize>,
        present_ms: &mut f32,
        frames_presented: &mut u32,
        pace_fn: &mut F,
    ) -> Result<PaceAction, String>
    where
        F: FnMut(i64, bool, bool) -> PaceAction,
    {
        let stream = self.stream.handle();
        let pitch = out_w * 4;
        let needed = (pitch as usize) * (out_h as usize);
        ensure_rgba_out_size(&self.ctx, &self.stream, &mut self.rgba_out_buf, needed)?;

        let post_span = self.timing_ring.start_span(
            &self.ctx,
            timing_slot,
            TimingKind::CudaPrePost,
            stream,
        )?;
        if let Some(a4k) = a4k_cfg {
            self.kernels
                .anime4k_decoded_to_rgba8(
                    decoded,
                    self.rgba_out_buf.ptr(),
                    pitch,
                    out_w,
                    out_h,
                    a4k,
                    &mut self.a4k_workspace,
                    stream,
                )
                .map_err(|e| e.to_string())?;
        } else {
            self.kernels
                .decoded_to_rgba8(decoded, self.rgba_out_buf.ptr(), pitch, out_w, out_h, stream)
                .map_err(|e| e.to_string())?;
        }
        if compare.enabled {
            let split_x = ((out_w as f32) * compare.split_ratio.clamp(0.0, 1.0)).round() as u32;
            self.kernels
                .compare_overlay_decoded_to_rgba8(
                    decoded,
                    self.rgba_out_buf.ptr(),
                    pitch,
                    out_w,
                    out_h,
                    split_x,
                    stream,
                )
                .map_err(|e| e.to_string())?;
        }
        self.timing_ring.end_span(timing_slot, post_span, stream)?;

        match pace_fn(decoded.pts_us, false, true) {
            PaceAction::Present => {}
            other => {
                self.cached_render = None;
                return Ok(other);
            }
        }

        *present_ms += self.present_rgba_out(out_w, out_h, sync_interval)?;
        *frames_presented += 1;
        // Decoded direct renders at full native source resolution; recomputing directly on pause
        // drag matches SR-only clarity cleanly without holding an extra cached tensor.
        self.cached_render = None;
        Ok(PaceAction::Present)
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
        sr_overload_auto: bool,
        a4k_cfg: Option<Anime4kConfig>,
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
        precheck_pred_us: i64,
        sync_interval: u32,
        timing_slot: Option<usize>,
        present_ms: &mut f32,
        frames_presented: &mut u32,
        active_ep_rife: Option<&'static str>,
        sr_step: &mut FiStepSrState,
        pace_fn: &mut F,
    ) -> Result<PaceAction, String>
    where
        F: FnMut(i64, bool, bool) -> PaceAction,
    {
        if is_subframe {
            match pace_fn(target_pts_us.saturating_sub(precheck_pred_us), true, false) {
                PaceAction::Present => {}
                other => return Ok(other),
            }
        }

        let stream = self.stream.handle();
        let occ_fix = fi_occlusion_fix_enabled();
        let (src_ptr, fallback_cache_tag) = if is_subframe && occ_fix && self.has_prev_rife {
            if let Some((rw, rh, rpw, rph, rdtype, rorder)) = self.prev_rife_dims {
                if (rpw, rph, rdtype, rorder) == (pad_w, pad_h, src_dtype, src_order) {
                    let clean_bytes =
                        3usize * (pad_w as usize) * (pad_h as usize) * dtype_bytes(src_dtype);
                    ensure_buf_size(&self.stream, &mut self.rife_clean_buf, clean_bytes)?;
                    let clean_span = self.timing_ring.start_span(
                        &self.ctx,
                        timing_slot,
                        TimingKind::CudaPrePost,
                        stream,
                    )?;
                    self.kernels
                        .fi_occlusion_clean(
                            self.rife_prev_buf.ptr(),
                            self.rife_curr_buf.ptr(),
                            src_ptr,
                            self.rife_clean_buf.ptr(),
                            src_dtype,
                            src_order,
                            pad_w,
                            pad_h,
                            rw,
                            rh,
                            stream,
                        )
                        .map_err(|e| format!("fi_occlusion_clean failed: {e}"))?;
                    self.timing_ring.end_span(timing_slot, clean_span, stream)?;
                    (self.rife_clean_buf.ptr(), CachedNchwBuf::RifeClean)
                } else {
                    (src_ptr, fallback_cache_tag)
                }
            } else {
                (src_ptr, fallback_cache_tag)
            }
        } else {
            (src_ptr, fallback_cache_tag)
        };
        let in_bytes = 3usize * (pad_w as usize) * (pad_h as usize) * dtype_bytes(src_dtype);
        let mut sub_prev_update: Option<Option<roi::Patch>> = None;
        let mut sub_cache_commit: Option<SrCacheKey> = None;
        let mut kf_cache_commit: Option<SrCacheKey> = None;

        let (tensor_ptr, dtype, order, cache_tag) = if use_ai_sr {
            let (sr_in_dtype, sr_in_order, sr_scale) = {
                let sr = self.sr_runner.as_ref().unwrap();
                (
                    sr.input_dtype(),
                    map_channel_order(sr.channel_order()),
                    sr.scale().max(1),
                )
            };
            let content_w = content_scaled_w / sr_scale;
            let content_h = content_scaled_h / sr_scale;
            let out_bytes =
                3usize * (out_pad_w as usize) * (out_pad_h as usize) * dtype_bytes(sr_out_dtype);
            let cache_key = SrCacheKey {
                sr_tier: self.loaded_sr_tier,
                sr_quality: eff.sr_quality,
                sr_mode: eff.sr_mode,
                in_dtype: sr_in_dtype,
                out_dtype: sr_out_dtype,
                order: sr_order,
                scale: sr_scale,
                pad_w,
                pad_h,
                content_w,
                content_h,
            };
            let specs_match = src_dtype == sr_in_dtype && src_order == sr_in_order;

            if is_subframe {
                let can_sub_roi = self.sr_roi_enabled
                    && self.fi_sr_roi_enabled
                    && specs_match
                    && src_dtype == TensorDtype::Fp16;
                let compare_sub = can_sub_roi
                    && self.sr_sub_cache.is_some_and(|c| c.key == cache_key)
                    && self.sr_sub_prev_in_buf.size_bytes() >= in_bytes
                    && self.sr_sub_out_buf.size_bytes() >= out_bytes;
                self.sr_sub_cache = None;

                ensure_buf_size(&self.stream, &mut self.sr_sub_out_buf, out_bytes)?;
                if can_sub_roi {
                    ensure_buf_size(&self.stream, &mut self.sr_sub_prev_in_buf, in_bytes)?;
                    ensure_buf_size(&self.stream, &mut self.diff_scratch_16b, 16)?;
                }

                let pre_span = self.timing_ring.start_span(
                    &self.ctx,
                    timing_slot,
                    TimingKind::CudaPrePost,
                    stream,
                )?;
                let (held, patch) = if compare_sub {
                    let changed = self
                        .kernels
                        .sr_changed_bounds_ptrs(
                            src_ptr,
                            self.sr_sub_prev_in_buf.ptr(),
                            pad_w,
                            pad_h,
                            self.sr_roi_tolerance,
                            &self.diff_scratch_16b,
                            &self.stream,
                        )
                        .map_err(|e| e.to_string())?;
                    (
                        changed.is_none(),
                        changed.and_then(|rect| roi::Patch::plan([pad_w, pad_h], rect)),
                    )
                } else {
                    (false, None)
                };
                let conditioned = if held {
                    None
                } else if specs_match {
                    Some(self.prepare_conditioned_sr_input(
                        src_ptr,
                        src_dtype,
                        pad_w,
                        pad_h,
                        content_w,
                        content_h,
                        src_order,
                        eff,
                        stream,
                    )?)
                } else {
                    Some(src_ptr)
                };
                self.timing_ring.end_span(timing_slot, pre_span, stream)?;

                self.sr_roi_stats.sub_total += 1;
                if let Some(cond_in_ptr) = conditioned {
                    let sr_span = self.timing_ring.start_span(
                        &self.ctx,
                        timing_slot,
                        TimingKind::Sr,
                        stream,
                    )?;
                    let sr = self.sr_runner.as_mut().unwrap();
                    let mut used_patch: Option<roi::Patch> = None;
                    let partial = patch.and_then(|region| {
                        match region.render(
                            sr,
                            &self.ctx,
                            &self.stream,
                            cond_in_ptr,
                            self.sr_sub_out_buf.ptr(),
                        ) {
                            Ok(ep) => {
                                used_patch = Some(region);
                                Some(ep)
                            }
                            Err(error) => {
                                tracing::warn!(%error, "Disabling partial SR and restoring the entire subframe output");
                                self.sr_roi_enabled = false;
                                None
                            }
                        }
                    });
                    let active_ep = match partial {
                        Some(ep) => {
                            self.sr_roi_stats.sub_patch += 1;
                            self.sr_roi_stats.sub_patch_area_sum +=
                                used_patch.unwrap().area_fraction();
                            ep
                        }
                        None => {
                            self.sr_roi_stats.sub_full += 1;
                            sr.run_with_ptrs(
                                cond_in_ptr,
                                self.sr_sub_out_buf.ptr(),
                                pad_w,
                                pad_h,
                                stream,
                                false,
                            )
                            .map_err(|e| format!("Subframe SR inference failed: {e}"))?
                            .active_ep
                        }
                    };
                    sr_step.sr_ran = true;
                    sr_step.active_ep_sr = Some(active_ep);
                    self.timing_ring.end_span(timing_slot, sr_span, stream)?;
                    if can_sub_roi && self.sr_roi_enabled {
                        sub_prev_update = Some(used_patch);
                    }
                } else {
                    self.sr_roi_stats.sub_held += 1;
                    sr_step.active_ep_sr = Some(self.sr_runner.as_ref().unwrap().active_ep());
                }
                if can_sub_roi && self.sr_roi_enabled {
                    sub_cache_commit = Some(cache_key);
                }
                (
                    self.sr_sub_out_buf.ptr(),
                    sr_out_dtype,
                    sr_order,
                    CachedNchwBuf::SrSubOut,
                )
            } else {
                let compare_kf = self.has_prev_rife
                    && specs_match
                    && self.sr_kf_cache.is_some_and(|c| {
                        c.input_source
                            == SrKfInputSource::RifePrevBuf {
                                gen: self.rife_prev_gen,
                            }
                            && c.key == cache_key
                    })
                    && self.rife_prev_buf.size_bytes() >= in_bytes
                    && self.sr_out_buf.size_bytes() >= out_bytes;
                self.sr_kf_cache = None;

                ensure_buf_size(&self.stream, &mut self.sr_out_buf, out_bytes)?;
                if compare_kf {
                    ensure_buf_size(&self.stream, &mut self.diff_scratch_16b, 16)?;
                }

                let pre_span = self.timing_ring.start_span(
                    &self.ctx,
                    timing_slot,
                    TimingKind::CudaPrePost,
                    stream,
                )?;
                let use_roi = compare_kf
                    && self.sr_roi_enabled
                    && self.fi_sr_roi_enabled
                    && src_dtype == TensorDtype::Fp16;
                let (held, patch) = if use_roi {
                    let changed = self
                        .kernels
                        .sr_changed_bounds_ptrs(
                            src_ptr,
                            self.rife_prev_buf.ptr(),
                            pad_w,
                            pad_h,
                            self.sr_roi_tolerance,
                            &self.diff_scratch_16b,
                            &self.stream,
                        )
                        .map_err(|e| e.to_string())?;
                    (
                        changed.is_none(),
                        changed.and_then(|rect| roi::Patch::plan([pad_w, pad_h], rect)),
                    )
                } else if compare_kf && sr_step.dup_skipped {
                    let same = self
                        .kernels
                        .tensors_identical_ptrs(
                            src_ptr,
                            self.rife_prev_buf.ptr(),
                            in_bytes,
                            &self.diff_scratch_16b,
                            &self.stream,
                        )
                        .map_err(|e| e.to_string())?;
                    (same, None)
                } else {
                    (false, None)
                };
                let conditioned = if held {
                    None
                } else if specs_match {
                    Some(self.prepare_conditioned_sr_input(
                        src_ptr,
                        src_dtype,
                        pad_w,
                        pad_h,
                        content_w,
                        content_h,
                        src_order,
                        eff,
                        stream,
                    )?)
                } else {
                    Some(src_ptr)
                };
                self.timing_ring.end_span(timing_slot, pre_span, stream)?;

                self.sr_roi_stats.kf_total += 1;
                if let Some(cond_in_ptr) = conditioned {
                    let sr_span = self.timing_ring.start_span(
                        &self.ctx,
                        timing_slot,
                        TimingKind::Sr,
                        stream,
                    )?;
                    let sr = self.sr_runner.as_mut().unwrap();
                    let mut used_patch: Option<roi::Patch> = None;
                    let partial = patch.and_then(|region| {
                        match region.render(
                            sr,
                            &self.ctx,
                            &self.stream,
                            cond_in_ptr,
                            self.sr_out_buf.ptr(),
                        ) {
                            Ok(ep) => {
                                used_patch = Some(region);
                                Some(ep)
                            }
                            Err(error) => {
                                tracing::warn!(%error, "Disabling partial SR and restoring the entire keyframe output");
                                self.sr_roi_enabled = false;
                                None
                            }
                        }
                    });
                    let active_ep = match partial {
                        Some(ep) => {
                            self.sr_roi_stats.kf_patch += 1;
                            self.sr_roi_stats.kf_patch_area_sum +=
                                used_patch.unwrap().area_fraction();
                            ep
                        }
                        None => {
                            self.sr_roi_stats.kf_full += 1;
                            sr.run_with_ptrs(
                                cond_in_ptr,
                                self.sr_out_buf.ptr(),
                                pad_w,
                                pad_h,
                                stream,
                                false,
                            )
                            .map_err(|e| format!("SR inference failed: {e}"))?
                            .active_ep
                        }
                    };
                    sr_step.sr_ran = true;
                    sr_step.active_ep_sr = Some(active_ep);
                    self.timing_ring.end_span(timing_slot, sr_span, stream)?;
                } else {
                    self.sr_roi_stats.kf_held += 1;
                    sr_step.active_ep_sr = Some(self.sr_runner.as_ref().unwrap().active_ep());
                }
                if specs_match {
                    kf_cache_commit = Some(cache_key);
                }
                (
                    self.sr_out_buf.ptr(),
                    sr_out_dtype,
                    sr_order,
                    CachedNchwBuf::SrOut,
                )
            }
        } else {
            (src_ptr, src_dtype, src_order, fallback_cache_tag)
        };

        let post_span = self.timing_ring.start_span(
            &self.ctx,
            timing_slot,
            TimingKind::CudaPrePost,
            stream,
        )?;
        if let Some(patch_opt) = sub_prev_update {
            match patch_opt {
                Some(region) => region.copy_interior_input(
                    &self.ctx,
                    &self.stream,
                    self.sr_sub_prev_in_buf.ptr(),
                    src_ptr,
                )?,
                None => self
                    .ctx
                    .copy_dtod_raw(self.sr_sub_prev_in_buf.ptr(), src_ptr, in_bytes, stream)
                    .map_err(|e| e.to_string())?,
            }
        }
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
            a4k_cfg,
            compare,
        )?;
        if is_subframe {
            let ink_strength = if fi_ink_match_enabled() {
                if let Some((_, rh, _, _, _, _)) = self.prev_rife_dims {
                    let deficit =
                        (1.0f32 - rh as f32 / decoded.height.max(1) as f32).clamp(0.0, 0.65);
                    if deficit > 0.05 {
                        (deficit * 1.50).clamp(0.0, 0.85)
                    } else {
                        0.0
                    }
                } else {
                    0.0
                }
            } else {
                0.0
            };
            if let Some(history) = &mut self.fi_details {
                history.restore(
                    &self.kernels,
                    &mut self.rgba_out_buf,
                    ink_strength,
                    occ_fix,
                    stream,
                )?;
            }
        }
        self.timing_ring.end_span(timing_slot, post_span, stream)?;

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

        if let Some(key) = sub_cache_commit {
            self.sr_sub_cache = Some(SrSubCache { key });
        }
        if let Some(key) = kf_cache_commit {
            sr_step.kf_rife_sr_key = Some(key);
        }

        let ep_eff = if !use_ai_sr && eff.uses_ai_sr() {
            EnhanceConfig {
                sr_quality: SrQuality::Balanced,
                ..eff
            }
        } else {
            eff
        };
        let ep_now = format_enhance_ep_with_overload(
            ep_eff,
            fi_mult,
            active_ep_rife.or_else(|| self.rife_runner.as_ref().map(|r| r.active_ep())),
            sr_step.active_ep_sr.or_else(|| {
                if use_ai_sr {
                    self.sr_runner.as_ref().map(|s| s.active_ep())
                } else {
                    None
                }
            }),
            FallbackState::None,
            sr_overload_auto,
            use_ai_sr,
        );
        self.cached_render = Some(CachedNchwRender {
            src_pts_us: decoded.pts_us,
            src_luma_ptr: decoded.luma_ptr,
            src_chroma_ptr: decoded.chroma_ptr,
            src_w: decoded.width,
            src_h: decoded.height,
            is_subframe,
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
            a4k_cfg,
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
        a4k_cfg: Option<Anime4kConfig>,
        compare: CompareConfig,
    ) -> Result<(), String> {
        let stream = self.stream.handle();
        let pitch = out_w * 4;
        let needed = (pitch as usize) * (out_h as usize);
        ensure_rgba_out_size(&self.ctx, &self.stream, &mut self.rgba_out_buf, needed)?;

        if let Some(a4k) = a4k_cfg {
            self.kernels
                .anime4k_nchw_to_rgba8(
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
                    a4k,
                    &mut self.a4k_workspace,
                    stream,
                )
                .map_err(|e| e.to_string())?;
            if compare.enabled {
                let split_x =
                    ((out_w as f32) * compare.split_ratio.clamp(0.0, 1.0)).round() as u32;
                self.kernels
                    .compare_overlay_decoded_to_rgba8(
                        original,
                        self.rgba_out_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        split_x,
                        stream,
                    )
                    .map_err(|e| e.to_string())?;
            }
            return Ok(());
        }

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
                let split_x =
                    ((out_w as f32) * compare.split_ratio.clamp(0.0, 1.0)).round() as u32;
                self.kernels
                    .compare_overlay_decoded_to_rgba8(
                        original,
                        self.rgba_out_buf.ptr(),
                        pitch,
                        out_w,
                        out_h,
                        split_x,
                        stream,
                    )
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
    }
}

fn format_enhance_ep_with_overload(
    eff: EnhanceConfig,
    fi_mult: u8,
    rife_ep: Option<&str>,
    sr_ep: Option<&str>,
    fallback: FallbackState,
    sr_overload_auto: bool,
    keyframe_ai_sr: bool,
) -> String {
    if sr_overload_auto {
        let fi = fi_label(eff, fi_mult);
        let base = if keyframe_ai_sr {
            format!(
                "{} · Hybrid AI+Anime4K {} · {fi} (SR auto)",
                rife_ep.unwrap_or("TensorRT FP16"),
                sr_mode_label(eff.sr_mode)
            )
        } else {
            format!(
                "{} · Anime4K {} · {fi} (SR auto)",
                rife_ep.unwrap_or("TensorRT FP16"),
                sr_mode_label(eff.sr_mode)
            )
        };
        let suffix = fallback.suffix();
        return if suffix.is_empty() {
            base
        } else {
            format!("{base}{suffix}")
        };
    }
    format_enhance_ep(eff, fi_mult, rife_ep, sr_ep, fallback)
}

fn format_enhance_ep(
    eff: EnhanceConfig,
    fi_mult: u8,
    rife_ep: Option<&str>,
    sr_ep: Option<&str>,
    fallback: FallbackState,
) -> String {
    let fi = fi_label(eff, fi_mult);
    let base = match (eff.sr_enabled, eff.uses_ai_sr(), eff.fi_enabled) {
        (false, _, false) => "CUDA Native".to_string(),
        (true, false, false) => format!("CUDA Anime4K · {}", sr_mode_label(eff.sr_mode)),
        (_, true, false) => sr_ep.unwrap_or("TensorRT FP16").to_string(),
        (false, _, true) => {
            let r = rife_ep.unwrap_or("TensorRT FP16");
            format!("{r} · {fi}")
        }
        (true, _, true) if sr_ep.is_none() || !eff.uses_ai_sr() => match rife_ep {
            Some(r) => format!("{r} · Anime4K {} · {fi}", sr_mode_label(eff.sr_mode)),
            None => format!("CUDA Anime4K · {} · {fi}", sr_mode_label(eff.sr_mode)),
        },
        (_, _, true) => {
            let engine = match (rife_ep, sr_ep) {
                (Some(r), Some(s)) if r.contains("TensorRT") || s.contains("TensorRT") => {
                    "TensorRT FP16"
                }
                (_, Some(s)) => s,
                (Some(r), None) => r,
                (None, None) => "CUDA Native",
            };
            format!("{engine} · {fi}")
        }
    };
    let suffix = fallback.suffix();
    if suffix.is_empty() {
        base
    } else {
        format!("{base}{suffix}")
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

    #[test]
    fn target_grid_preserves_sources_and_uniform_output_without_drift() {
        for (src, target) in [(24, 60), (24, 120), (24, 144), (24, 170), (30, 60), (50, 60)] {
            let mut last = 0;
            let mut count = 0;
            for i in 1..=src {
                let prev = ((i - 1) * 1_000_000 + src / 2) / src;
                let curr = (i * 1_000_000 + src / 2) / src;
                let grid = TargetGrid::new(prev, curr, target);
                for before in (0..grid.count).rev() {
                    let pts = grid.pts(before);
                    assert!(((pts - last) * i64::from(target) - 1_000_000).abs() < i64::from(target));
                    if before != 0 {
                        assert!(prev < pts && pts < curr);
                    }
                    last = pts;
                    count += 1;
                }
            }
            assert_eq!(count, target);
            assert_eq!(last, 1_000_000);
        }
        let cfg = EnhanceConfig {
            fi_enabled: true, fi_mode: FiMode::TargetFps, fi_target_fps: 60,
            ..EnhanceConfig::default()
        };
        assert!(!playback_config(cfg, 60.0).fi_enabled);
        assert!(playback_config(cfg, 30.0).fi_enabled);
    }

    #[test]
    fn hybrid_selects_the_tier_that_fits_the_budget() {
        assert_eq!(overload_plan(41.667, 5.0, 24.5, 2, SrMode::A, true, 1.0), (SrQuality::Balanced, true));
        assert_eq!(overload_plan(41.667, 5.0, 24.5, 2, SrMode::C, true, 1.0), (SrQuality::Quality, true));
        assert_eq!(overload_plan(41.667, 12.4, 24.5, 3, SrMode::A, true, 1.0), (SrQuality::Balanced, false));
        assert_eq!(overload_plan(41.667, 5.0, 22.0, 2, SrMode::A, true, 1.0), (SrQuality::Quality, true));
        assert_eq!(overload_plan(41.667, 5.0, 22.0, 2, SrMode::A, false, 1.0), (SrQuality::Balanced, true));
        // 720p FI (~44% pixels of 1080p) keeps 8ch Quality VL subframes alongside SPANF3 keyframes.
        assert_eq!(overload_plan(41.667, 5.0, 24.5, 2, SrMode::A, true, 0.444), (SrQuality::Quality, true));
    }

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
                match quality {
                    SrQuality::Fast | SrQuality::Balanced => {
                        assert!(
                            step.active_ep.starts_with("CUDA Anime4K · "),
                            "expected CUDA Anime4K active_ep for {quality:?}, got {}",
                            step.active_ep
                        );
                    }
                    SrQuality::Quality => {
                        if pipeline.sr_runner.is_some() {
                            assert_eq!(pipeline.loaded_sr_tier, Some(SrModelTier::Default));
                        } else {
                            assert!(step.active_ep.contains("SR fallback"));
                        }
                    }
                    SrQuality::Ultra => {
                        if pipeline.sr_runner.is_some() {
                            assert_eq!(pipeline.loaded_sr_tier, Some(SrModelTier::Ultra));
                        } else {
                            assert!(step.active_ep.contains("SR fallback"));
                        }
                    }
                }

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
            TargetScale::X16,
            TargetScale::X32,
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
        assert_eq!(pipeline.allocated_buffer_bytes(), 0);
        drop(frames);
    }

    #[test]
    fn lazy_vram_allocation_and_shrink_on_mode_off() {
        let Ok(mut pipeline) = GpuVideoPipeline::new_offscreen(1280, 720) else {
            return;
        };
        // Cold pipeline must allocate 0 VRAM bytes for large SR / RIFE / RGBA scratch buffers.
        assert_eq!(pipeline.allocated_buffer_bytes(), 0);

        let Some((w, h, fps, _decoder, frames)) =
            decode_sample_frames(pipeline.cuda_context().handle(), 3)
        else {
            return;
        };
        let f0 = &frames[0];

        // Off mode only allocates rgba_out_buf (w*h*4).
        let off_cfg = EnhanceConfig::default();
        let _ = pipeline
            .process_and_present_enhance(f0, off_cfg, fps, CompareConfig::default(), 0, false, |_| true)
            .expect("off frame");
        let off_bytes = pipeline.allocated_buffer_bytes();
        assert_eq!(off_bytes, (w as usize) * (h as usize) * 4);

        // Enable Quality SR + X4 -> allocates SR + larger RGBA buffers.
        let sr_cfg = EnhanceConfig {
            sr_enabled: true,
            sr_mode: SrMode::A,
            sr_quality: SrQuality::Quality,
            target_scale: TargetScale::X4,
            fi_enabled: false,
            fi_resolution: FiResolution::P720,
            fi_mode: FiMode::Multiplier,
            fi_multiplier: 2,
            fi_target_fps: 60,
        };
        let _ = pipeline
            .process_and_present_enhance(f0, sr_cfg, fps, CompareConfig::default(), 0, false, |_| true)
            .expect("sr frame");
        let sr_bytes = pipeline.allocated_buffer_bytes();
        assert!(sr_bytes > off_bytes, "expected SR buffers > off ({sr_bytes} vs {off_bytes})");

        // Switching back to Off via trim_enhance_resources + frame step must shrink/release buffers & SR session.
        pipeline.trim_enhance_resources(off_cfg);
        assert!(pipeline.sr_runner.is_none());
        assert_eq!(pipeline.loaded_sr_tier, None);
        assert_eq!(pipeline.a4k_workspace.vram_bytes(), 0);
        let _ = pipeline
            .process_and_present_enhance(f0, off_cfg, fps, CompareConfig::default(), 0, false, |_| true)
            .expect("off frame after shrink");
        let shrunk_bytes = pipeline.allocated_buffer_bytes();
        assert!(
            shrunk_bytes <= off_bytes,
            "expected buffers to shrink back to <= {off_bytes}, got {shrunk_bytes}"
        );

        // Anime4K Balanced allocates a4k_workspace lazily and releases it immediately when switching to Quality/Off.
        let a4k_cfg = EnhanceConfig {
            sr_enabled: true,
            sr_mode: SrMode::Ca,
            sr_quality: SrQuality::Balanced,
            ..EnhanceConfig::default()
        };
        let a4k_step = pipeline
            .process_and_present_enhance(
                f0,
                a4k_cfg,
                fps,
                CompareConfig {
                    enabled: true,
                    split_ratio: 0.5,
                },
                0,
                false,
                |_| true,
            )
            .expect("anime4k frame");
        assert_eq!(a4k_step.active_ep, "CUDA Anime4K · Mode C+A");
        assert!(pipeline.a4k_workspace.vram_bytes() > 0);
        pipeline.trim_enhance_resources(off_cfg);
        assert_eq!(pipeline.a4k_workspace.vram_bytes(), 0);

        // capture_frame_rgba_ipc header & length sanity.
        let ipc = pipeline
            .capture_frame_rgba_ipc(true, Some(f0), false)
            .expect("ipc original");
        assert_eq!(ipc.len(), 12 + (w as usize) * (h as usize) * 4);
        assert_eq!(u32::from_le_bytes(ipc[0..4].try_into().unwrap()), w);
        assert_eq!(u32::from_le_bytes(ipc[4..8].try_into().unwrap()), h);
        assert_eq!(u32::from_le_bytes(ipc[8..12].try_into().unwrap()), 0);

        pipeline.clear_black();
        pipeline.release_all_enhance_sessions();
        assert_eq!(pipeline.allocated_buffer_bytes(), 0);
        drop(frames);
    }

    #[test]
    fn timing_ring_invalidates_stale_sr_timing_without_leak() {
        let mut ring = TimingRing::new();
        ring.last_pre_ms = 3.5;
        ring.last_rife_ms = 6.2;
        ring.last_sr_ms = 22.5;
        ring.ema_rife_call_ms = 6.2;
        ring.ema_sr_call_ms = 22.5;
        ring.ema_post_call_ms = 4.0;
        ring.invalidate_sr_estimates();
        assert_eq!(ring.last_sr_ms, 0.0);
        assert_eq!(ring.ema_sr_call_ms, 0.0);
        assert_eq!(ring.last_pre_ms, 3.5);
        assert_eq!(ring.last_rife_ms, 6.2);

        ring.last_sr_ms = 12.0;
        ring.ema_sr_call_ms = 12.0;
        ring.invalidate_all_estimates();
        assert_eq!(ring.last_pre_ms, 0.0);
        assert_eq!(ring.last_rife_ms, 0.0);
        assert_eq!(ring.last_sr_ms, 0.0);
        assert_eq!(ring.ema_rife_call_ms, 0.0);
        assert_eq!(ring.ema_sr_call_ms, 0.0);
        assert_eq!(ring.ema_post_call_ms, 0.0);
    }

    #[test]
    fn budgeted_enhance_preserves_source_res_and_adapts_on_overload() {
        let Ok(mut pipeline) = GpuVideoPipeline::new_offscreen(1280, 720) else {
            return;
        };
        let Some((w, h, fps, _decoder, frames)) =
            decode_sample_frames(pipeline.cuda_context().handle(), 3)
        else {
            return;
        };
        if frames.len() < 3 {
            return;
        }

        // 1. Anime4K Balanced + FI + P480: decoded source frame must still render full native resolution
        // with zero stale TensorRT SR cost.
        let balanced_fi = EnhanceConfig {
            sr_enabled: true,
            sr_mode: SrMode::A,
            sr_quality: SrQuality::Balanced,
            target_scale: TargetScale::X2,
            fi_enabled: true,
            fi_resolution: FiResolution::P480,
            fi_mode: FiMode::Multiplier,
            fi_multiplier: 3,
            fi_target_fps: 60,
        };
        let (ew, eh) = balanced_fi.resolve_output_dims(w, h);
        pipeline.timing_ring.last_sr_ms = 19.5;
        let step0 = pipeline
            .process_and_present_enhance_budgeted(
                &frames[0],
                balanced_fi,
                fps,
                CompareConfig::default(),
                0,
                true,
                Some(41_667),
                |_, _, _| PaceAction::Present,
            )
            .expect("balanced FI step0");
        assert_eq!((step0.output_width, step0.output_height), (ew, eh));
        assert_eq!(step0.sr_ms, 0.0);
        assert!(
            step0.active_ep.contains("Anime4K"),
            "expected Anime4K ep, got {}",
            step0.active_ep
        );

        let step1 = pipeline
            .process_and_present_enhance_budgeted(
                &frames[1],
                balanced_fi,
                fps,
                CompareConfig::default(),
                0,
                true,
                Some(41_667),
                |_, is_sub, _| {
                    if is_sub {
                        PaceAction::SkipSubframe
                    } else {
                        PaceAction::Present
                    }
                },
            )
            .expect("balanced FI pre-skip step1");
        assert_eq!(step1.frames_presented, 1);
        assert_eq!(step1.sr_ms, 0.0);

        // 2. AI SR Quality + 3x FI exceeding a 41.67ms frame budget must automatically adapt
        // to Anime4K Balanced (SR auto) instead of dropping FPS to 1x.
        let ai_fi = EnhanceConfig {
            sr_quality: SrQuality::Quality,
            ..balanced_fi
        };
        let warm = pipeline
            .process_and_present_enhance_budgeted(
                &frames[0],
                ai_fi,
                fps,
                CompareConfig::default(),
                0,
                true,
                Some(41_667),
                |_, _, _| PaceAction::Present,
            )
            .expect("ai FI warm step");
        if pipeline.sr_runner.is_some() {
            assert!(warm.active_ep.contains("TensorRT") || warm.active_ep.contains("CUDA"));
            pipeline.timing_ring.ema_rife_call_ms = 6.2;
            pipeline.timing_ring.ema_sr_call_ms = 22.5;
            pipeline.timing_ring.ema_post_call_ms = 2.0;

            let adapted = pipeline
                .process_and_present_enhance_budgeted(
                    &frames[1],
                    ai_fi,
                    fps,
                    CompareConfig::default(),
                    0,
                    true,
                    Some(41_667),
                    |_, _, _| PaceAction::Present,
                )
                .expect("ai FI overload adapt step");
            assert!(pipeline.sr_overload_cooldown > 0);
            // Overload adaptation offloads subframes to the highest CUDA Anime4K tier that fits
            // the current FI resolution budget (on 360p test media Quality VL fits; 1080p 3x steps
            // down to Balanced, covered explicitly by `hybrid_selects_the_tier_that_fits_the_budget`).
            // Direct continuous timestep must skip allocating q3/blend buffers.
            assert!(matches!(
                pipeline.sr_overload_tier,
                SrQuality::Quality | SrQuality::Balanced
            ));
            if pipeline
                .rife_runner
                .as_ref()
                .is_some_and(|r| r.supports_continuous_timestep())
            {
                assert_eq!(pipeline.rife_blend_buf.size_bytes(), 0);
                assert_eq!(pipeline.rife_q1_buf.size_bytes(), 0);
                assert_eq!(pipeline.rife_q3_buf.size_bytes(), 0);
            }
            assert!(
                adapted.active_ep.contains("(SR auto)"),
                "expected (SR auto) ep, got {}",
                adapted.active_ep
            );
            assert!(
                adapted.active_ep.contains("Anime4K"),
                "expected Anime4K fallback ep, got {}",
                adapted.active_ep
            );
            assert_eq!(adapted.sr_ms, 0.0);
            assert_eq!(pipeline.timing_ring.last_sr_ms, 0.0);
            pipeline.stream.synchronize().expect("sync adapted GPU spans");
            pipeline.timing_ring.harvest_completed();
            assert_eq!(pipeline.timing_ring.last_sr_ms, 0.0);

            pipeline.sr_overload_cooldown = 1;
            for (index, auto) in [(1, true), (2, false)] {
                let step = pipeline.process_and_present_enhance_budgeted(
                    &frames[index], ai_fi, fps, CompareConfig::default(), 0,
                    true, Some(41_667), |_, _, _| PaceAction::Present,
                ).expect("AI recovery probe");
                assert_eq!(step.active_ep.contains("(SR auto)"), auto);
            }
            pipeline.stream.synchronize().expect("sync AI probe");
            pipeline.timing_ring.harvest_completed();

            // 2x FI can keep AI keyframes only with Balanced subframes.
            let ai_fi_2x = EnhanceConfig {
                fi_multiplier: 2,
                fi_resolution: FiResolution::P1440,
                ..ai_fi
            };
            pipeline.sr_overload_cooldown = 0;
            pipeline.timing_ring.ema_rife_call_ms = 5.0;
            pipeline.timing_ring.ema_sr_call_ms = 22.5;
            pipeline.timing_ring.ema_post_call_ms = 2.0;
            let adapted_2x = pipeline
                .process_and_present_enhance_budgeted(
                    &frames[2],
                    ai_fi_2x,
                    fps,
                    CompareConfig::default(),
                    0,
                    true,
                    Some(41_667),
                    |_, _, _| PaceAction::Present,
                )
                .expect("ai 2x FI overload Quality step");
            assert!(matches!(
                pipeline.sr_overload_tier,
                SrQuality::Quality | SrQuality::Balanced
            ));
            assert!(pipeline.sr_overload_keyframe_ai);
            assert!(adapted_2x.active_ep.contains("(SR auto)"));
        }

        // Verify 2K and 4K FI resolution configs (including serde aliases) execute cleanly on <=1080p clips too.
        assert_eq!(
            serde_json::from_str::<FiResolution>("\"2k\"").unwrap(),
            FiResolution::P1440
        );
        assert_eq!(
            serde_json::from_str::<FiResolution>("\"1440p\"").unwrap(),
            FiResolution::P1440
        );
        assert_eq!(
            serde_json::from_str::<FiResolution>("\"4k\"").unwrap(),
            FiResolution::P2160
        );
        assert_eq!(
            serde_json::from_str::<FiResolution>("\"2160p\"").unwrap(),
            FiResolution::P2160
        );
        for fi_res in [FiResolution::P1440, FiResolution::P2160] {
            let uhd_cfg = EnhanceConfig {
                fi_resolution: fi_res,
                fi_multiplier: 2,
                ..balanced_fi
            };
            let s = pipeline
                .process_and_present_enhance_budgeted(
                    &frames[0],
                    uhd_cfg,
                    fps,
                    CompareConfig::default(),
                    0,
                    true,
                    Some(41_667),
                    |_, _, _| PaceAction::Present,
                )
                .expect("2K/4K fi_resolution step");
            assert_eq!(s.output_width, ew);
            assert_eq!(s.output_height, eh);
        }

        pipeline.clear_black();
        pipeline.release_all_enhance_sessions();
        drop(frames);
    }

    #[test]
    fn span_partial_updates_match_full_renders_including_edges() {
        let Ok(mut p) = GpuVideoPipeline::new_offscreen(1280,720) else { return };
        let cfg = EnhanceConfig {
            sr_enabled:true, sr_quality:SrQuality::Quality, sr_mode:SrMode::Bb,
            target_scale:TargetScale::X2, fi_enabled:false, ..EnhanceConfig::default()
        };
        p.ensure_enhance_ready(cfg);
        if !p.sr_roi_enabled { return; }
        let (w,h) = (1280usize,720usize);
        let ctx = p.cuda_context().clone();
        let y = ctx.alloc(w*h).unwrap();
        let uv = ctx.alloc(w*h/2).unwrap();
        let mut pixels: Vec<u8> = (0..w*h).map(|i| (32 + (i*7 + i/w*13) % 185) as u8).collect();
        uv.upload_sync(&vec![128u8;w*h/2]).unwrap();
        let mut frame = DecodedGpuFrame {
            luma_ptr:y.raw_ptr(), chroma_ptr:uv.raw_ptr(), pitch:w,
            width:w as u32,height:h as u32,format:cuda_core::types::PixelFormat::Nv12,
            color:cuda_core::types::ColorMatrix::Bt709Limited,pts_us:0,duration_us:41_667,
        };
        let render = |p: &mut GpuVideoPipeline, f: &DecodedGpuFrame| {
            let start = Instant::now();
            p.process_and_present_enhance(f,cfg,24.0,CompareConfig::default(),0,false,|_|true).unwrap();
            p.stream.synchronize().unwrap();
            start.elapsed().as_secs_f64()*1000.0
        };
        y.upload_sync(&pixels).unwrap();
        render(&mut p,&frame);
        let mut results = Vec::new();
        for (x,y0,dx,dy) in [(0,0,48,60),(500,270,140,82),(568,300,80,80),
            (1200,640,80,80),(35,632,4,3),(400,0,420,210),(0,0,1280,720)] {
            for row in y0..y0+dy {
                for col in x..x+dx { pixels[row*w+col] ^= 127; }
            }
            frame.pts_us += 41_667;
            y.upload_sync(&pixels).unwrap();
            let ms = render(&mut p,&frame);
            assert!(p.sr_roi_enabled);
            assert!(p.sr_runner.as_ref().unwrap().current_layout().is_some());
            results.push((pixels.clone(),p.capture_screenshot().unwrap().rgba,ms));
        }
        for (bytes,actual,ms) in results {
            y.upload_sync(&bytes).unwrap();
            p.reset_temporal();
            let full = render(&mut p,&frame);
            let expected = p.capture_screenshot().unwrap().rgba;
            let max = actual.iter().zip(expected).map(|(a,b)|a.abs_diff(b)).max().unwrap();
            println!("ROI full={full:.3}ms incremental={ms:.3}ms peak={max}");
            assert!(max <= 1, "stale pixels or seam after incremental updates");
        }
    }

    #[test]
    fn held_frames_reuse_only_identical_native_sr_inputs() {
        let Ok(mut pipeline) = GpuVideoPipeline::new_offscreen(1280, 720) else {
            return;
        };
        let ctx = pipeline.cuda_context().clone();
        let y_pitch = 1280;
        let mut y_bytes = vec![128u8; y_pitch * 720];
        let y_buf0 = ctx.alloc(y_bytes.len()).unwrap();
        let uv = ctx.alloc(y_bytes.len() / 2).unwrap();
        y_buf0.upload_sync(&y_bytes).unwrap();
        uv.upload_sync(&y_bytes[..y_bytes.len() / 2]).unwrap();
        let df0 = DecodedGpuFrame {
            luma_ptr: y_buf0.raw_ptr(), chroma_ptr: uv.raw_ptr(), pitch: y_pitch,
            width: 1280, height: 720, format: cuda_core::types::PixelFormat::Nv12,
            color: cuda_core::types::ColorMatrix::Bt709Limited, pts_us: 0, duration_us: 41_667,
        };
        let low_fi_cfg = EnhanceConfig {
            sr_enabled: true, sr_quality: SrQuality::Quality, fi_enabled: true,
            target_scale: TargetScale::X2, ..EnhanceConfig::default()
        };
        pipeline.ensure_enhance_ready(low_fi_cfg);
        if pipeline.sr_runner.is_some() && pipeline.rife_runner.is_some() {
            for (fi_enabled, resolution) in [
                (false, FiResolution::P720),
                (true, FiResolution::P480),
                (true, FiResolution::P720),
            ] {
                pipeline.reset_temporal();
                let cfg = EnhanceConfig { fi_enabled, fi_resolution: resolution, ..low_fi_cfg };
                let render = |pipe: &mut GpuVideoPipeline, frame: &DecodedGpuFrame| {
                    let step = pipe.process_and_present_enhance(
                        frame, cfg, 24.0, CompareConfig::default(), 0, true, |_| true,
                    ).unwrap();
                    pipe.stream.synchronize().unwrap();
                    pipe.timing_ring.harvest_completed();
                    step
                };
                render(&mut pipeline, &df0);
                let original = pipeline.capture_screenshot().unwrap();
                let held = DecodedGpuFrame { pts_us: 41_667, ..df0 };
                let start = Instant::now();
                let step = render(&mut pipeline, &held);
                let reuse_ms = start.elapsed().as_secs_f32() * 1000.0;
                assert_eq!(step.dup_skipped, fi_enabled);
                assert_eq!(step.frames_presented, 1);
                assert_eq!(pipeline.timing_ring.last_sr_ms, 0.0);
                assert!(pipeline.capture_screenshot().unwrap().rgba == original.rgba);
                assert!(pipeline.cached_render.as_ref().unwrap().matches_source(&held));

                // A change too small for the FI threshold must still invalidate SR,
                // even if NVDEC reuses exactly the same device pointers.
                y_bytes[300 * y_pitch + 300] -= 2;
                y_buf0.upload_sync(&y_bytes).unwrap();
                let changed = DecodedGpuFrame { pts_us: 83_333, ..df0 };
                let start = Instant::now();
                render(&mut pipeline, &changed);
                let miss_ms = start.elapsed().as_secs_f32() * 1000.0;
                assert!(pipeline.timing_ring.last_sr_ms > 0.0);
                println!("SR hold FI={fi_enabled} {resolution:?}: reuse={reuse_ms:.3} ms, changed={miss_ms:.3} ms");
            }
        }
        pipeline.clear_black();
        pipeline.release_all_enhance_sessions();
    }

    #[test]
    fn frame_uses_ai_sr_gates_above_1080p_and_clean_screenshot_ignores_compare() {
        let ai_only = EnhanceConfig {
            sr_enabled: true,
            sr_quality: SrQuality::Quality,
            fi_enabled: false,
            ..EnhanceConfig::default()
        };
        assert!(frame_uses_ai_sr(ai_only, Some((1920, 1080))));
        assert!(!frame_uses_ai_sr(ai_only, Some((2560, 1080))));
        assert!(!frame_uses_ai_sr(ai_only, Some((3840, 2160))));

        let ai_fi_1080 = EnhanceConfig {
            fi_enabled: true,
            fi_resolution: FiResolution::P1080,
            ..ai_only
        };
        assert!(!frame_uses_ai_sr(ai_fi_1080, Some((3840, 2160))));

        let ai_fi_4k = EnhanceConfig {
            fi_enabled: true,
            fi_resolution: FiResolution::P2160,
            ..ai_only
        };
        assert!(!frame_uses_ai_sr(ai_fi_4k, Some((3840, 2160))));

        let Ok(mut pipeline) = GpuVideoPipeline::new_offscreen(1280, 720) else {
            return;
        };
        let Some((_w, _h, fps, _decoder, frames)) =
            decode_sample_frames(pipeline.cuda_context().handle(), 1)
        else {
            return;
        };
        let f0 = &frames[0];
        let a4k_cfg = EnhanceConfig {
            sr_enabled: true,
            sr_mode: SrMode::A,
            sr_quality: SrQuality::Balanced,
            target_scale: TargetScale::X2,
            ..EnhanceConfig::default()
        };
        let cmp = CompareConfig {
            enabled: true,
            split_ratio: 0.5,
        };
        let _ = pipeline
            .process_and_present_enhance(f0, a4k_cfg, fps, cmp, 0, false, |_| true)
            .expect("present compare");
        let clean = pipeline
            .capture_clean_screenshot(Some(f0), a4k_cfg, cmp)
            .expect("clean screenshot");
        let _ = pipeline
            .process_and_present_enhance(
                f0,
                a4k_cfg,
                fps,
                CompareConfig::default(),
                0,
                false,
                |_| true,
            )
            .expect("present unsplit");
        let expected = pipeline.capture_screenshot().expect("unsplit screenshot");
        assert_eq!(clean.width, expected.width);
        assert_eq!(clean.height, expected.height);
        assert_eq!(clean.rgba, expected.rgba);
        pipeline.clear_black();
        assert!(pipeline.capture_screenshot().is_err());
        drop(frames);
    }

    #[test]
    fn quality_ai_sr_modes_differ_and_native_kf_preserved_under_low_fi_res() {
        let Ok(mut pipeline) = GpuVideoPipeline::new_offscreen(1280, 720) else {
            return;
        };
        let Some((_w, _h, fps, _decoder, frames)) =
            decode_sample_frames(pipeline.cuda_context().handle(), 2)
        else {
            return;
        };
        let f0 = &frames[0];

        // 1. All 6 modes (A, B, C, A+A, B+B, C+A) under Quality (AI SR) must produce distinct outputs.
        let mut renders = Vec::new();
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
                sr_quality: SrQuality::Quality,
                target_scale: TargetScale::X2,
                ..EnhanceConfig::default()
            };
            let _ = pipeline
                .process_and_present_enhance(
                    f0,
                    cfg,
                    fps,
                    CompareConfig::default(),
                    0,
                    false,
                    |_| true,
                )
                .expect("process Quality mode");
            let shot = pipeline.capture_screenshot().expect("capture Quality shot");
            renders.push((mode, shot.rgba));
        }
        for i in 0..renders.len() {
            for j in (i + 1)..renders.len() {
                let diff_px = renders[i]
                    .1
                    .chunks_exact(4)
                    .zip(renders[j].1.chunks_exact(4))
                    .filter(|(a, b)| {
                        a[0].abs_diff(b[0]) > 1 || a[1].abs_diff(b[1]) > 1 || a[2].abs_diff(b[2]) > 1
                    })
                    .count();
                assert!(
                    diff_px > 100,
                    "AI SR Quality modes {:?} and {:?} must be visually distinct (diff_px={diff_px})",
                    renders[i].0,
                    renders[j].0
                );
            }
        }

        // 2. Construct two crisp 1280x720 NV12 GPU frames and test 480p FI + Quality AI SR + 4x FI:
        //    real decoded keyframes must keep native 1280x720 -> 2560x1440 resolution instead of 480p RIFE downscale.
        let ctx = pipeline.cuda_context().clone();
        let w = 1280u32;
        let h = 720u32;
        let y_pitch = w as usize;
        let uv_h = (h / 2) as usize;
        // Smooth gradient background + crisp moving anime-style character block shifted by 16px
        // so GPU motion diff stays well above duplicate (0.25) and below scene-cut (25.0).
        let mut y_bytes = vec![48u8; y_pitch * h as usize];
        let mut y_bytes1 = vec![48u8; y_pitch * h as usize];
        for yy in 0..h as usize {
            for xx in 0..w as usize {
                let bg = (40 + ((xx + yy) * 40 / (w as usize + h as usize))) as u8;
                let in_b0 = (200..440).contains(&xx) && (180..420).contains(&yy);
                let in_b1 = (224..464).contains(&xx) && (180..420).contains(&yy);
                y_bytes[yy * y_pitch + xx] = if in_b0 { 200 } else { bg };
                y_bytes1[yy * y_pitch + xx] = if in_b1 { 200 } else { bg };
            }
        }
        let mut uv_bytes = vec![128u8; y_pitch * uv_h];
        for cy in 0..uv_h {
            for cx in 0..(w as usize / 2) {
                uv_bytes[cy * y_pitch + cx * 2] = 104;
                uv_bytes[cy * y_pitch + cx * 2 + 1] = 180;
            }
        }
        let y_buf0 = ctx.alloc(y_bytes.len()).expect("y0");
        let uv_buf0 = ctx.alloc(uv_bytes.len()).expect("uv0");
        y_buf0.upload_sync(&y_bytes).expect("up y0");
        uv_buf0.upload_sync(&uv_bytes).expect("up uv0");
        let y_buf1 = ctx.alloc(y_bytes1.len()).expect("y1");
        let uv_buf1 = ctx.alloc(uv_bytes.len()).expect("uv1");
        y_buf1.upload_sync(&y_bytes1).expect("up y1");
        uv_buf1.upload_sync(&uv_bytes).expect("up uv1");

        let df0 = DecodedGpuFrame {
            luma_ptr: y_buf0.raw_ptr(),
            chroma_ptr: uv_buf0.raw_ptr(),
            pitch: y_pitch,
            width: w,
            height: h,
            format: cuda_core::types::PixelFormat::Nv12,
            color: cuda_core::types::ColorMatrix::Bt709Limited,
            pts_us: 0,
            duration_us: 41_667,
        };
        let df1 = DecodedGpuFrame {
            luma_ptr: y_buf1.raw_ptr(),
            chroma_ptr: uv_buf1.raw_ptr(),
            pitch: y_pitch,
            width: w,
            height: h,
            format: cuda_core::types::PixelFormat::Nv12,
            color: cuda_core::types::ColorMatrix::Bt709Limited,
            pts_us: 41_667,
            duration_us: 41_667,
        };
        let low_fi_cfg = EnhanceConfig {
            sr_enabled: true,
            sr_mode: SrMode::A,
            sr_quality: SrQuality::Quality,
            target_scale: TargetScale::X2,
            fi_enabled: true,
            fi_resolution: FiResolution::P480,
            fi_mode: FiMode::Multiplier,
            fi_multiplier: 4,
            fi_target_fps: 96,
        };
        let s0 = pipeline
            .process_and_present_enhance(&df0, low_fi_cfg, fps, CompareConfig::default(), 0, true, |_| true)
            .expect("step0 720p w/ 480p FI");
        assert_eq!((s0.output_width, s0.output_height), (2560, 1440));
        let s1 = pipeline
            .process_and_present_enhance(&df1, low_fi_cfg, fps, CompareConfig::default(), 0, true, |_| true)
            .expect("step1 720p w/ 480p FI 4x");
        assert_eq!(s1.frames_presented, 4);
        if pipeline.sr_runner.is_some() {
            let cached = pipeline.cached_render.as_ref().expect("cached keyframe render");
            assert_eq!(
                (cached.content_w, cached.content_h),
                (2560, 1440),
                "decoded keyframe must run SR at full native 1280x720->2560x1440 despite 480p FI"
            );
        }

        if pipeline.rife_runner.as_ref().is_some_and(|r| r.supports_continuous_timestep()) {
            assert_eq!(pipeline.rife_q1_buf.size_bytes(), 0);
            assert_eq!(pipeline.rife_q3_buf.size_bytes(), 0);
            pipeline.stream.synchronize().unwrap();
            pipeline.timing_ring.harvest_completed();
            pipeline.timing_ring.ema_rife_call_ms = 0.0;
            let next = DecodedGpuFrame { pts_us: 83_333, ..df0 };
            let mut skipped = 0;
            let step = pipeline.process_and_present_enhance_budgeted(
                &next, EnhanceConfig { fi_multiplier: 2, ..low_fi_cfg }, 24.0,
                CompareConfig::default(), 0, true, Some(41_667),
                |_, subframe, _| {
                    if subframe {
                        skipped += 1;
                        PaceAction::SkipSubframe
                    } else {
                        PaceAction::Present
                    }
                },
            ).unwrap();
            pipeline.stream.synchronize().unwrap();
            pipeline.timing_ring.harvest_completed();
            assert_eq!(skipped, 1);
            assert_eq!(step.frames_presented, 1);
            assert_eq!(pipeline.timing_ring.ema_rife_call_ms, 0.0);
            for (target, expected) in [
                (60, vec![0, 16_667, 33_333, 50_000, 66_667, 83_333]),
                (120, vec![0, 8_333, 16_667, 25_000, 33_333, 41_667, 50_000,
                           58_333, 66_667, 75_000, 83_333]),
            ] {
                pipeline.reset_temporal();
                let cfg = EnhanceConfig {
                    sr_enabled: false,
                    fi_mode: FiMode::TargetFps,
                    fi_target_fps: target,
                    ..low_fi_cfg
                };
                let df2 = DecodedGpuFrame { pts_us: 83_333, ..df0 };
                let mut pts = Vec::new();
                for frame in [&df0, &df1, &df2] {
                    pipeline.process_and_present_enhance(
                        frame, cfg, 24.0, CompareConfig::default(), 0, true,
                        |t| { pts.push(t); true },
                    ).expect("target FPS render");
                }
                assert_eq!(pts, expected);
            }
        }
        pipeline.clear_black();
        pipeline.release_all_enhance_sessions();
        drop(frames);
    }

    #[test]
    fn extended_scales_round_trip_and_preserve_fi_cap_while_paused() {
        let mut p = GpuVideoPipeline::new_offscreen(960, 540).unwrap();
        let Some((_, _, fps, _decoder, frames)) = decode_sample_frames(p.cuda_context().handle(), 1)
        else { return };
        let frame = &frames[0];
        for (name, scale) in [("x16", TargetScale::X16), ("x32", TargetScale::X32)] {
            assert_eq!(serde_json::to_value(scale).unwrap(), name);
            let cfg = EnhanceConfig {
                sr_enabled: true, sr_quality: SrQuality::Balanced,
                target_scale: serde_json::from_value(name.into()).unwrap(),
                fi_enabled: true, ..EnhanceConfig::default()
            };
            let played = p.process_and_present_enhance(
                frame, cfg, fps, CompareConfig::default(), 0, true, |_| true,
            ).unwrap();
            let paused = p.redraw_paused_at_fps(frame, cfg, CompareConfig::default(), 0, fps).unwrap();
            assert_eq!((played.output_width, played.output_height), (3840,2160));
            assert_eq!((paused.output_width, paused.output_height), (3840,2160));
        }
    }

    #[test]
    fn uhd_source_pixels_survive_downscaled_fi_and_workspace_cleanup() {
        let Ok(mut pipeline) = GpuVideoPipeline::new_offscreen(1280, 720) else {
            return;
        };
        let ctx = pipeline.cuda_context().clone();
        let pixels = 3840 * 2160;
        let y = ctx.alloc(pixels).unwrap();
        let uv = ctx.alloc(pixels / 2).unwrap();
        // One-pixel lines would disappear in a 1080p round trip.
        y.upload_sync(&[40u8, 200, 40, 40].repeat(pixels / 4)).unwrap();
        uv.upload_sync(&vec![128u8; pixels / 2]).unwrap();
        let frame = DecodedGpuFrame {
            luma_ptr: y.raw_ptr(), chroma_ptr: uv.raw_ptr(), pitch: 3840,
            width: 3840, height: 2160,
            format: cuda_core::types::PixelFormat::Nv12,
            color: cuda_core::types::ColorMatrix::Bt709Limited,
            pts_us: 0, duration_us: 41_667,
        };
        let mut cfg = EnhanceConfig {
            sr_enabled: true, sr_quality: SrQuality::Quality,
            target_scale: TargetScale::Native, fi_enabled: false,
            fi_resolution: FiResolution::P1080, ..EnhanceConfig::default()
        };
        pipeline.process_and_present_enhance(
            &frame, cfg, 24.0, CompareConfig::default(), 0, false, |_| true,
        ).unwrap();
        let original = pipeline.capture_screenshot().unwrap();
        let bytes = pipeline.a4k_workspace.vram_bytes();
        assert!(bytes > 0);
        pipeline.release_unused_buffers(cfg, 1, false).unwrap();
        assert_eq!(pipeline.a4k_workspace.vram_bytes(), bytes);
        cfg.fi_enabled = true;
        let step = pipeline.process_and_present_enhance(
            &frame, cfg, 24.0, CompareConfig::default(), 0, true, |_| true,
        ).unwrap();
        assert!(step.active_ep.contains("Anime4K"));
        assert!(!step.active_ep.contains("RIFE fallback"));
        let with_fi = pipeline.capture_screenshot().unwrap();
        assert!(original.rgba == with_fi.rgba, "FI changed UHD source pixels");
    }
}

