use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Raw CUDA device pointer (`CUdeviceptr`), keeping FFI types out of interface crates.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct CuDevicePtr(pub u64);

impl CuDevicePtr {
    #[inline]
    pub const fn is_null(self) -> bool {
        self.0 == 0
    }
}

/// Opaque CUDA stream handle (`CUstream` cast to `usize`).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CuStreamHandle(pub usize);

impl CuStreamHandle {
    #[inline]
    pub fn as_ptr(self) -> *mut std::ffi::c_void {
        self.0 as *mut std::ffi::c_void
    }
}

/// Opaque CUDA primary context handle (`CUcontext` cast to `usize`).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CuContextHandle(pub usize);

impl CuContextHandle {
    #[inline]
    pub fn as_ptr(self) -> *mut std::ffi::c_void {
        self.0 as *mut std::ffi::c_void
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PixelFormat {
    Nv12,
    P016,
    Fp16Nchw,
    Fp32Nchw,
    Rgba8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TensorDtype {
    Fp16,
    Fp32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorMatrix {
    #[default]
    Bt709Limited,
    Bt709Full,
    Bt601Limited,
    Bt601Full,
    Bt2020Limited,
    Bt2020Full,
    Bt2020PqLimited,
    Bt2020PqFull,
    Bt2020HlgLimited,
    Bt2020HlgFull,
}

impl ColorMatrix {
    #[inline]
    pub const fn is_full_range(self) -> bool {
        matches!(
            self,
            Self::Bt709Full
                | Self::Bt601Full
                | Self::Bt2020Full
                | Self::Bt2020PqFull
                | Self::Bt2020HlgFull
        )
    }

    #[inline]
    pub const fn is_bt2020(self) -> bool {
        matches!(
            self,
            Self::Bt2020Limited
                | Self::Bt2020Full
                | Self::Bt2020PqLimited
                | Self::Bt2020PqFull
                | Self::Bt2020HlgLimited
                | Self::Bt2020HlgFull
        )
    }

    #[inline]
    pub const fn is_hdr(self) -> bool {
        matches!(
            self,
            Self::Bt2020PqLimited
                | Self::Bt2020PqFull
                | Self::Bt2020HlgLimited
                | Self::Bt2020HlgFull
        )
    }

    #[inline]
    pub const fn hdr_transfer(self) -> Option<&'static str> {
        match self {
            Self::Bt2020PqLimited | Self::Bt2020PqFull => Some("pq"),
            Self::Bt2020HlgLimited | Self::Bt2020HlgFull => Some("hlg"),
            _ => None,
        }
    }
}

/// Decoded video frame living strictly in GPU CUDA device memory (no CPU pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodedGpuFrame {
    pub luma_ptr: u64,
    pub chroma_ptr: u64,
    pub pitch: usize,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub pts_us: i64,
    pub duration_us: i64,
    pub color: ColorMatrix,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameDiffStats {
    pub max_diff: u32,
    pub mean_diff: f32,
    pub is_duplicate: bool,
    pub is_scene_cut: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiMode {
    #[default]
    Off,
    CudaSharpen2x,
    Span2x,
    Rife2x,
    RifePlusSpan2x,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SrMode {
    #[default]
    #[serde(rename = "builtin-mode-a")]
    A,
    #[serde(rename = "builtin-mode-b")]
    B,
    #[serde(rename = "builtin-mode-c")]
    C,
    #[serde(rename = "builtin-mode-aa")]
    Aa,
    #[serde(rename = "builtin-mode-bb")]
    Bb,
    #[serde(rename = "builtin-mode-ca")]
    Ca,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SrQuality {
    /// NVRTC CUDA Catmull-Rom + light anime edge sharpen.
    #[serde(alias = "performance")]
    Fast,
    /// NVRTC CUDA Catmull-Rom + strong anime line restoration & sharpen.
    Balanced,
    /// TensorRT FP16 AI 2x super-resolution + CUDA Catmull-Rom scaling to target resolution.
    #[default]
    Quality,
    /// TensorRT FP16 AI 2x super-resolution + CUDA Catmull-Rom target scaling & crisp edge sharpen.
    Ultra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TargetScale {
    Native,
    #[default]
    X2,
    X4,
    X8,
    X16,
    X32,
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "2k")]
    P1440,
    #[serde(rename = "4k")]
    P2160,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum FiResolution {
    #[serde(rename = "480p")]
    P480,
    #[serde(rename = "720p")]
    P720,
    #[default]
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "2k", alias = "1440p")]
    P1440,
    #[serde(rename = "4k", alias = "2160p")]
    P2160,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FiMode {
    #[default]
    Multiplier,
    TargetFps,
}

/// Full CUDA/TensorRT super-resolution & frame-interpolation configuration matching `app/player`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhanceConfig {
    pub sr_enabled: bool,
    #[serde(default)]
    pub sr_mode: SrMode,
    pub sr_quality: SrQuality,
    pub target_scale: TargetScale,
    pub fi_enabled: bool,
    #[serde(default)]
    pub fi_resolution: FiResolution,
    pub fi_mode: FiMode,
    /// Fixed multiplier when `fi_mode == FiMode::Multiplier` (`2`, `3`, or `4`).
    pub fi_multiplier: u8,
    /// Target output FPS when `fi_mode == FiMode::TargetFps` (`60`, `90`, `120`, `144`, or `170`).
    pub fi_target_fps: u16,
}

impl Default for EnhanceConfig {
    fn default() -> Self {
        Self {
            sr_enabled: false,
            sr_mode: SrMode::A,
            sr_quality: SrQuality::Balanced,
            target_scale: TargetScale::X2,
            fi_enabled: false,
            fi_resolution: FiResolution::P1080,
            fi_mode: FiMode::Multiplier,
            fi_multiplier: 2,
            fi_target_fps: 60,
        }
    }
}

impl EnhanceConfig {
    pub fn sanitized(mut self) -> Self {
        self.fi_multiplier = self.fi_multiplier.clamp(2, 4);
        self.fi_target_fps = match self.fi_target_fps {
            0..=75 => 60,
            76..=105 => 90,
            106..=132 => 120,
            133..=156 => 144,
            _ => 170,
        };
        self
    }

    pub fn uses_ai_sr(self) -> bool {
        self.sr_enabled && matches!(self.sr_quality, SrQuality::Quality | SrQuality::Ultra)
    }

    /// High multipliers allow 8K supersampling for low-resolution sources.
    /// FI needs extra render surfaces and a much shorter frame budget.
    pub fn resolve_output_dims(self, src_w: u32, src_h: u32) -> (u32, u32) {
        let sw = src_w.max(2);
        let sh = src_h.max(2);
        if !self.sr_enabled {
            return (sw, sh);
        }
        let (raw_w, raw_h) = match self.target_scale {
            TargetScale::Native => (sw, sh),
            TargetScale::X2 => (sw.saturating_mul(2), sh.saturating_mul(2)),
            TargetScale::X4 => (sw.saturating_mul(4), sh.saturating_mul(4)),
            TargetScale::X8 => (sw.saturating_mul(8), sh.saturating_mul(8)),
            TargetScale::X16 => (sw.saturating_mul(16), sh.saturating_mul(16)),
            TargetScale::X32 => (sw.saturating_mul(32), sh.saturating_mul(32)),
            TargetScale::P720 => {
                let h = 720u32;
                let w = ((sw as f64) * (h as f64) / (sh as f64)).round() as u32;
                (w, h)
            }
            TargetScale::P1080 => {
                let h = 1080u32;
                let w = ((sw as f64) * (h as f64) / (sh as f64)).round() as u32;
                (w, h)
            }
            TargetScale::P1440 => {
                let h = 1440u32;
                let w = ((sw as f64) * (h as f64) / (sh as f64)).round() as u32;
                (w, h)
            }
            TargetScale::P2160 => {
                let h = 2160u32;
                let w = ((sw as f64) * (h as f64) / (sh as f64)).round() as u32;
                (w, h)
            }
        };

        let extended = matches!(self.target_scale, TargetScale::X16 | TargetScale::X32)
            && !self.fi_enabled && sw <= 1920 && sh <= 1080;
        let (max_w, max_h) = if extended { (7680.0, 4320.0) } else { (3840.0, 2160.0) };
        let scale_down = (max_w / (raw_w.max(2) as f64))
            .min(max_h / (raw_h.max(2) as f64))
            .min(1.0);
        let w = (((raw_w as f64) * scale_down).round() as u32).max(2) & !1;
        let h = (((raw_h as f64) * scale_down).round() as u32).max(2) & !1;
        (w.max(2), h.max(2))
    }

    /// Peak frames per source interval. Target mode schedules individual ticks by PTS.
    pub fn resolve_fi_multiplier(self, source_fps: f32) -> u8 {
        if !self.fi_enabled {
            return 1;
        }
        match self.fi_mode {
            FiMode::Multiplier => self.fi_multiplier.clamp(2, 4),
            FiMode::TargetFps => {
                let src = if source_fps.is_finite() && source_fps > 5.0 {
                    source_fps
                } else {
                    24.0
                };
                ((self.fi_target_fps as f32) / src).ceil().clamp(1.0, 34.0) as u8
            }
        }
    }

    pub fn from_legacy_ai_mode(mode: AiMode) -> Self {
        match mode {
            AiMode::Off => Self::default(),
            AiMode::CudaSharpen2x => Self {
                sr_enabled: true,
                sr_quality: SrQuality::Balanced,
                target_scale: TargetScale::X2,
                ..Self::default()
            },
            AiMode::Span2x => Self {
                sr_enabled: true,
                sr_quality: SrQuality::Quality,
                target_scale: TargetScale::X2,
                ..Self::default()
            },
            AiMode::Rife2x => Self {
                sr_enabled: false,
                fi_enabled: true,
                fi_resolution: FiResolution::P720,
                fi_mode: FiMode::Multiplier,
                fi_multiplier: 2,
                ..Self::default()
            },
            AiMode::RifePlusSpan2x => Self {
                sr_enabled: true,
                sr_quality: SrQuality::Quality,
                target_scale: TargetScale::X2,
                fi_enabled: true,
                fi_resolution: FiResolution::P720,
                fi_mode: FiMode::Multiplier,
                fi_multiplier: 2,
                ..Self::default()
            },
        }
    }

    pub fn to_legacy_ai_mode(self) -> AiMode {
        match (self.sr_enabled, self.fi_enabled) {
            (false, false) => AiMode::Off,
            (false, true) => AiMode::Rife2x,
            (true, false) => {
                if self.uses_ai_sr() {
                    AiMode::Span2x
                } else {
                    AiMode::CudaSharpen2x
                }
            }
            (true, true) => AiMode::RifePlusSpan2x,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareConfig {
    pub enabled: bool,
    pub split_ratio: f32,
}

impl Default for CompareConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            split_ratio: 0.5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineTelemetry {
    pub fps: f32,
    pub source_fps: f32,
    pub nvdec_ms: f32,
    pub cuda_pre_ms: f32,
    pub rife_ms: f32,
    pub sr_ms: f32,
    pub present_ms: f32,
    pub dup_skip_pct: f32,
    pub vram_used_mb: u32,
    pub vram_total_mb: u32,
    pub gpu_name: String,
    pub active_ep: String,
    pub zero_copy: bool,
    pub output_width: u32,
    pub output_height: u32,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackStateSnapshot {
    pub playing: bool,
    pub ended: bool,
    pub current_time: f64,
    pub duration: f64,
    pub volume: f32,
    pub muted: bool,
    pub rate: f32,
    pub video_width: u32,
    pub video_height: u32,
    pub is_hdr: bool,
    pub hdr_transfer: Option<String>,
    pub file_path: Option<String>,
    pub file_name: Option<String>,
    pub ai_mode: AiMode,
    pub enhance: EnhanceConfig,
    pub compare: CompareConfig,
    pub error: Option<String>,
}

/// Resolves the machine-local asset root outside git (`%LOCALAPPDATA%\danmaku-cuda-player`
/// or `CUDA_PLAYER_ASSETS_DIR` override).
pub fn assets_root() -> PathBuf {
    if let Ok(custom) = std::env::var("CUDA_PLAYER_ASSETS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        if !local_app_data.trim().is_empty() {
            return PathBuf::from(local_app_data).join("danmaku-cuda-player");
        }
    }
    std::env::temp_dir().join("danmaku-cuda-player")
}

/// Resolves ordered candidate directories that may contain CUDA/TensorRT/ORT runtime DLLs
/// (explicit overrides -> executable-adjacent dirs -> `%LOCALAPPDATA%\danmaku-cuda-player\runtime`).
pub fn runtime_dir_candidates() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.iter().any(|existing| existing == &p) {
            dirs.push(p);
        }
    };
    if let Ok(custom) = std::env::var("CUDA_PLAYER_RUNTIME_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            push_unique(PathBuf::from(trimmed));
        }
    }
    if let Ok(custom) = std::env::var("CUDA_PLAYER_ASSETS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            push_unique(PathBuf::from(trimmed).join("runtime"));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            push_unique(exe_dir.join("runtime"));
            push_unique(exe_dir.join("resources").join("runtime"));
            push_unique(exe_dir.to_path_buf());
        }
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        if !local_app_data.trim().is_empty() {
            push_unique(
                PathBuf::from(local_app_data)
                    .join("danmaku-cuda-player")
                    .join("runtime"),
            );
        }
    }
    push_unique(std::env::temp_dir().join("danmaku-cuda-player").join("runtime"));
    dirs
}

/// Resolves ordered candidate directories that may contain AI `.onnx` models and `manifest.json`.
pub fn models_dir_candidates() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.iter().any(|existing| existing == &p) {
            dirs.push(p);
        }
    };
    if let Ok(custom) = std::env::var("CUDA_PLAYER_MODELS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            push_unique(PathBuf::from(trimmed));
        }
    }
    if let Ok(custom) = std::env::var("CUDA_PLAYER_ASSETS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            push_unique(PathBuf::from(trimmed).join("models"));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            push_unique(exe_dir.join("models"));
            push_unique(exe_dir.join("resources").join("models"));
        }
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        if !local_app_data.trim().is_empty() {
            push_unique(
                PathBuf::from(local_app_data)
                    .join("danmaku-cuda-player")
                    .join("models"),
            );
        }
    }
    push_unique(std::env::temp_dir().join("danmaku-cuda-player").join("models"));
    dirs
}

pub fn runtime_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("CUDA_PLAYER_RUNTIME_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(custom) = std::env::var("CUDA_PLAYER_ASSETS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("runtime");
        }
    }
    for dir in runtime_dir_candidates() {
        if dir.join("onnxruntime.dll").is_file() || dir.join("nvrtc64_120_0.dll").is_file() {
            return dir;
        }
    }
    assets_root().join("runtime")
}

pub fn models_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("CUDA_PLAYER_MODELS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(custom) = std::env::var("CUDA_PLAYER_ASSETS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("models");
        }
    }
    for dir in models_dir_candidates() {
        if dir.join("manifest.json").is_file()
            || dir.join("sr_2x.onnx").is_file()
            || dir.join("rife_2x.onnx").is_file()
        {
            return dir;
        }
    }
    assets_root().join("models")
}

pub fn trt_cache_dir() -> PathBuf {
    assets_root().join("trt-cache")
}

pub fn ptx_cache_dir() -> PathBuf {
    assets_root().join("ptx-cache")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_target_dims_and_fi_multiplier() {
        let mut cfg = EnhanceConfig {
            sr_enabled: true,
            sr_mode: SrMode::Ca,
            sr_quality: SrQuality::Quality,
            target_scale: TargetScale::X4,
            fi_enabled: true,
            fi_resolution: FiResolution::P720,
            fi_mode: FiMode::Multiplier,
            fi_multiplier: 4,
            fi_target_fps: 120,
        };
        assert_eq!(cfg.resolve_output_dims(640, 360), (2560, 1440));
        assert_eq!(cfg.resolve_output_dims(1920, 1080), (3840, 2160));
        cfg.target_scale = TargetScale::X8;
        assert_eq!(cfg.resolve_output_dims(480, 270), (3840, 2160));
        for (scale, factor) in [(TargetScale::X16, 16), (TargetScale::X32, 32)] {
            cfg.target_scale = scale;
            assert_eq!(cfg.resolve_output_dims(120, 66), (120 * factor, 66 * factor));
            assert_eq!(cfg.resolve_output_dims(1920, 1080), (3840, 2160));
            let solo = EnhanceConfig { fi_enabled: false, ..cfg };
            assert_eq!(solo.resolve_output_dims(1920, 1080), (7680, 4320));
            assert_eq!(solo.resolve_output_dims(1440, 1080), (5760, 4320));
            assert_eq!(solo.resolve_output_dims(3840, 2160), (3840, 2160));
        }
        cfg.target_scale = TargetScale::P720;
        assert_eq!(cfg.resolve_output_dims(640, 360), (1280, 720));
        cfg.target_scale = TargetScale::P1080;
        assert_eq!(cfg.resolve_output_dims(640, 360), (1920, 1080));
        cfg.target_scale = TargetScale::P1440;
        assert_eq!(cfg.resolve_output_dims(640, 360), (2560, 1440));
        cfg.target_scale = TargetScale::P2160;
        assert_eq!(cfg.resolve_output_dims(640, 360), (3840, 2160));
        cfg.fi_resolution = FiResolution::P1440;
        assert_ne!(cfg.fi_resolution, FiResolution::P2160);
        assert_eq!(cfg.resolve_fi_multiplier(24.0), 4);
        cfg.fi_mode = FiMode::TargetFps;
        assert_eq!(cfg.resolve_fi_multiplier(24.0), 5);
        cfg.fi_target_fps = 60;
        assert_eq!(cfg.resolve_fi_multiplier(24.0), 3);
        assert_eq!(cfg.resolve_fi_multiplier(30.0), 2);
        assert_eq!(cfg.resolve_fi_multiplier(60.0), 1);
        assert_eq!(cfg.resolve_fi_multiplier(120.0), 1);
        cfg.fi_target_fps = 120;
        assert_eq!(cfg.resolve_fi_multiplier(30.0), 4);
        cfg.fi_target_fps = 170;
        assert_eq!(cfg.sanitized().fi_target_fps, 170);
    }
}
