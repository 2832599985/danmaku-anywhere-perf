use ai_pipeline::{ModelsManifest, OrtRuntime};
use cuda_core::{CudaDevice, NvrtcCompiler};
use cuda_types::{assets_root, models_dir, runtime_dir};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeCheckResult {
    pub cuda_ready: bool,
    pub nvdec_ready: bool,
    pub nvrtc_ready: bool,
    pub ort_ready: bool,
    pub tensorrt_ready: bool,
    pub sr_model_ready: bool,
    pub rife_model_ready: bool,
    pub gpu_name: Option<String>,
    pub ort_version: Option<String>,
    pub available_eps: Vec<String>,
    pub assets_dir: String,
    pub runtime_dir: String,
    pub models_dir: String,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchArgs {
    pub video_path: Option<String>,
    pub danmaku_path: Option<String>,
    pub muted: bool,
}

#[derive(Default)]
pub struct LaunchArgsState(Mutex<Option<LaunchArgs>>);

impl LaunchArgsState {
    pub fn new(args: LaunchArgs) -> Self {
        Self(Mutex::new(Some(args)))
    }

    pub fn take(&self) -> LaunchArgs {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotResult {
    pub width: u32,
    pub height: u32,
    pub saved_path: Option<String>,
    pub copied_to_clipboard: bool,
}

fn resolve_path(raw: &str, cwd: &Path) -> String {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p.to_string_lossy().into_owned()
    } else {
        cwd.join(p).to_string_lossy().into_owned()
    }
}

pub fn env_flag_enabled(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Parses `--video <path>`, `--danmaku <path>`, and `--muted` (or a single positional video path).
pub fn parse_launch_args<I: IntoIterator<Item = String>>(args: I, cwd: &Path) -> LaunchArgs {
    let mut out = LaunchArgs::default();
    let mut iter = args.into_iter().peekable();

    while let Some(arg) = iter.next() {
        if let Some(val) = arg.strip_prefix("--video=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                out.video_path = Some(resolve_path(trimmed, cwd));
            }
            continue;
        }
        if arg == "--video" {
            if let Some(val) = iter.next() {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    out.video_path = Some(resolve_path(trimmed, cwd));
                }
            }
            continue;
        }
        if let Some(val) = arg.strip_prefix("--danmaku=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                out.danmaku_path = Some(resolve_path(trimmed, cwd));
            }
            continue;
        }
        if arg == "--danmaku" {
            if let Some(val) = iter.next() {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    out.danmaku_path = Some(resolve_path(trimmed, cwd));
                }
            }
            continue;
        }
        if arg == "--muted" || arg == "--mute" {
            out.muted = true;
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--muted=")
            .or_else(|| arg.strip_prefix("--mute="))
        {
            out.muted = matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ext = Path::new(trimmed)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase());
        if matches!(ext.as_deref(), Some("xml" | "json")) {
            if out.danmaku_path.is_none() {
                out.danmaku_path = Some(resolve_path(trimmed, cwd));
            }
        } else if out.video_path.is_none() {
            out.video_path = Some(resolve_path(trimmed, cwd));
        }
    }

    out
}

/// Probes CUDA, NVDEC, NVRTC, ORT GPU, TensorRT, and local ONNX model assets.
pub fn check_runtime() -> RuntimeCheckResult {
    let assets_dir_path = assets_root();
    let runtime_dir_path = runtime_dir();
    let models_dir_path = models_dir();

    let mut missing = Vec::new();

    let (cuda_ready, gpu_name) = match CudaDevice::get(0) {
        Ok(dev) => (true, Some(dev.name().to_string())),
        Err(_) => {
            missing.push("nvcuda.dll / CUDA device 0".to_string());
            (false, None)
        }
    };

    let nvdec_ready = Path::new(r"C:\Windows\System32\nvcuvid.dll").exists() && cuda_ready;
    if !nvdec_ready {
        missing.push("nvcuvid.dll (NVDEC)".to_string());
    }

    let nvrtc_ready = NvrtcCompiler::load().is_ok();
    if !nvrtc_ready {
        missing.push("nvrtc64_120_0.dll".to_string());
    }

    let ort_dll = runtime_dir_path.join("onnxruntime.dll");
    let (ort_ready, tensorrt_ready, ort_version, available_eps) = if ort_dll.exists() {
        match OrtRuntime::global() {
            Ok(rt) => {
                let eps = rt.available_providers().unwrap_or_default();
                let has_cuda = eps.iter().any(|p| p == "CUDAExecutionProvider");
                let has_trt = eps.iter().any(|p| p == "TensorrtExecutionProvider")
                    && runtime_dir_path.join("nvinfer_10.dll").exists();
                if !has_cuda {
                    missing.push("CUDAExecutionProvider".to_string());
                }
                if !has_trt {
                    missing.push("TensorrtExecutionProvider / nvinfer_10.dll".to_string());
                }
                (has_cuda, has_trt, Some(rt.ort_version().to_string()), eps)
            }
            Err(_) => {
                missing.push("onnxruntime.dll (failed to load)".to_string());
                (false, false, None, Vec::new())
            }
        }
    } else {
        missing.push("onnxruntime.dll".to_string());
        (false, false, None, Vec::new())
    };

    let manifest = ModelsManifest::load_default().unwrap_or_default();
    let sr_path = manifest.resolve_sr_path();
    let rife_path = manifest.resolve_rife_path();

    let sr_model_ready = sr_path.is_file();
    if !sr_model_ready {
        missing.push(sr_path.display().to_string());
    }

    let rife_model_ready = rife_path.is_file();
    if !rife_model_ready {
        missing.push(rife_path.display().to_string());
    }

    RuntimeCheckResult {
        cuda_ready,
        nvdec_ready,
        nvrtc_ready,
        ort_ready,
        tensorrt_ready,
        sr_model_ready,
        rife_model_ready,
        gpu_name,
        ort_version,
        available_eps,
        assets_dir: assets_dir_path.display().to_string(),
        runtime_dir: runtime_dir_path.display().to_string(),
        models_dir: models_dir_path.display().to_string(),
        missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flags_and_positional_args() {
        let cwd = Path::new(r"D:\videos");
        let a = parse_launch_args(
            [
                "--video".into(),
                "ep1.mp4".into(),
                "--danmaku".into(),
                "ep1.xml".into(),
                "--muted".into(),
            ],
            cwd,
        );
        assert_eq!(a.video_path.as_deref(), Some(r"D:\videos\ep1.mp4"));
        assert_eq!(a.danmaku_path.as_deref(), Some(r"D:\videos\ep1.xml"));
        assert!(a.muted);

        let b = parse_launch_args(["--unknown".into(), r"C:\clip.mkv".into()], cwd);
        assert_eq!(b.video_path.as_deref(), Some(r"C:\clip.mkv"));
        assert_eq!(b.danmaku_path, None);
        assert!(!b.muted);

        let c = parse_launch_args(
            [
                "--video=sub\\test.mp4".into(),
                "--danmaku=sub\\d.json".into(),
                "--mute=true".into(),
            ],
            cwd,
        );
        assert_eq!(c.video_path.as_deref(), Some(r"D:\videos\sub\test.mp4"));
        assert_eq!(c.danmaku_path.as_deref(), Some(r"D:\videos\sub\d.json"));
        assert!(c.muted);

        let d = parse_launch_args(
            [
                "《魔法使借贷公司》第01集.mp4".into(),
                "《魔法使借贷公司》第01集.xml".into(),
            ],
            cwd,
        );
        assert_eq!(
            d.video_path.as_deref(),
            Some(r"D:\videos\《魔法使借贷公司》第01集.mp4")
        );
        assert_eq!(
            d.danmaku_path.as_deref(),
            Some(r"D:\videos\《魔法使借贷公司》第01集.xml")
        );
    }
}
