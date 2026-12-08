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
    pub current_time: f64,
    pub duration: f64,
    pub volume: f32,
    pub muted: bool,
    pub rate: f32,
    pub video_width: u32,
    pub video_height: u32,
    pub file_path: Option<String>,
    pub file_name: Option<String>,
    pub ai_mode: AiMode,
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

pub fn runtime_dir() -> PathBuf {
    assets_root().join("runtime")
}

pub fn models_dir() -> PathBuf {
    assets_root().join("models")
}

pub fn trt_cache_dir() -> PathBuf {
    assets_root().join("trt-cache")
}

pub fn ptx_cache_dir() -> PathBuf {
    assets_root().join("ptx-cache")
}
