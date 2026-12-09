pub mod engine;
mod launch;
pub mod pipeline;
mod screenshot;
mod source_bridge;
pub mod subtitle;
mod thumbs;
pub mod types;

use cuda_core::CudaContext;
use cuda_types::{AiMode, EnhanceConfig, PipelineTelemetry, PlaybackStateSnapshot};
use d3d11_present::CudaD3D11Presenter;
use engine::PlaybackEngine;
use std::sync::Arc;
use subtitle::commands::{
    subtitle_asset_download, subtitle_assets, subtitle_cache_load, subtitle_cache_save,
    subtitle_cancel, subtitle_gpu_info, subtitle_log, subtitle_release, subtitle_save_srt,
    subtitle_set_data_dir, subtitle_transcribe, subtitle_translate, TaskRegistry,
};
use subtitle::tracks::{subtitle_extract_focus, subtitle_extract_track, subtitle_list_tracks};
use tauri::{Manager, State, WebviewWindow, WindowEvent};
use types::{
    check_runtime, env_flag_enabled, parse_launch_args, LaunchArgs, LaunchArgsState,
    RuntimeCheckResult, ScreenshotResult,
};

pub type SharedEngine = Arc<PlaybackEngine>;

#[tauri::command]
async fn engine_open(
    engine: State<'_, SharedEngine>,
    path: String,
) -> Result<PlaybackStateSnapshot, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.open(path))
        .await
        .map_err(|e| format!("open task failed: {e}"))?
}

#[tauri::command]
async fn engine_close(engine: State<'_, SharedEngine>) -> Result<PlaybackStateSnapshot, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.close())
        .await
        .map_err(|e| format!("close task failed: {e}"))?
}

#[tauri::command]
async fn engine_play(engine: State<'_, SharedEngine>) -> Result<PlaybackStateSnapshot, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.play())
        .await
        .map_err(|e| format!("play task failed: {e}"))?
}

#[tauri::command]
async fn engine_pause(engine: State<'_, SharedEngine>) -> Result<PlaybackStateSnapshot, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.pause())
        .await
        .map_err(|e| format!("pause task failed: {e}"))?
}

#[tauri::command]
async fn engine_toggle_play(
    engine: State<'_, SharedEngine>,
) -> Result<PlaybackStateSnapshot, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.toggle_play())
        .await
        .map_err(|e| format!("toggle_play task failed: {e}"))?
}

#[tauri::command]
async fn engine_seek(
    engine: State<'_, SharedEngine>,
    seconds: f64,
) -> Result<PlaybackStateSnapshot, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.seek(seconds))
        .await
        .map_err(|e| format!("seek task failed: {e}"))?
}

#[tauri::command]
fn engine_set_volume(
    engine: State<'_, SharedEngine>,
    volume: f32,
) -> PlaybackStateSnapshot {
    engine.set_volume(volume)
}

#[tauri::command]
fn engine_set_muted(engine: State<'_, SharedEngine>, muted: bool) -> PlaybackStateSnapshot {
    engine.set_muted(muted)
}

#[tauri::command]
fn engine_set_rate(engine: State<'_, SharedEngine>, rate: f32) -> PlaybackStateSnapshot {
    engine.set_rate(rate)
}

#[tauri::command]
async fn engine_set_ai_mode(
    engine: State<'_, SharedEngine>,
    mode: AiMode,
) -> Result<PlaybackStateSnapshot, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.set_ai_mode(mode))
        .await
        .map_err(|e| format!("set_ai_mode task failed: {e}"))?
}

#[tauri::command]
async fn engine_set_enhance(
    engine: State<'_, SharedEngine>,
    enhance: EnhanceConfig,
) -> Result<PlaybackStateSnapshot, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.set_enhance(enhance))
        .await
        .map_err(|e| format!("set_enhance task failed: {e}"))?
}

#[tauri::command]
fn engine_set_compare(
    engine: State<'_, SharedEngine>,
    enabled: bool,
    split_ratio: f32,
) -> PlaybackStateSnapshot {
    engine.set_compare(enabled, split_ratio)
}

#[tauri::command]
async fn engine_screenshot(
    engine: State<'_, SharedEngine>,
    save_path: Option<String>,
) -> Result<ScreenshotResult, String> {
    let eng = Arc::clone(&engine);
    tauri::async_runtime::spawn_blocking(move || eng.screenshot(save_path))
        .await
        .map_err(|e| format!("screenshot task failed: {e}"))?
}

/// Captures the current CUDA video frame (enhanced or original) as a compact raw binary payload:
/// `[width: u32 LE][height: u32 LE][upscaled: u32 LE][RGBA8 pixels...]`.
#[tauri::command]
async fn engine_capture_rgba(
    engine: State<'_, SharedEngine>,
    want_original: Option<bool>,
) -> Result<tauri::ipc::Response, String> {
    let eng = Arc::clone(&engine);
    let orig = want_original.unwrap_or(false);
    let payload = tauri::async_runtime::spawn_blocking(move || eng.capture_rgba_ipc(orig))
        .await
        .map_err(|e| format!("capture_rgba task failed: {e}"))??;
    Ok(tauri::ipc::Response::new(payload))
}

#[tauri::command]
fn engine_get_state(engine: State<'_, SharedEngine>) -> PlaybackStateSnapshot {
    engine.get_state()
}

#[tauri::command]
fn engine_get_telemetry(engine: State<'_, SharedEngine>) -> PipelineTelemetry {
    engine.get_telemetry()
}

#[tauri::command]
async fn engine_check_runtime() -> Result<RuntimeCheckResult, String> {
    tauri::async_runtime::spawn_blocking(check_runtime)
        .await
        .map_err(|e| format!("runtime check task failed: {e}"))
}

#[tauri::command]
fn engine_take_launch_args(state: State<'_, LaunchArgsState>) -> LaunchArgs {
    state.take()
}

#[tauri::command]
fn engine_window_minimize(window: WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
fn engine_window_toggle_maximize(window: WebviewWindow) -> Result<(), String> {
    if window.is_maximized().map_err(|e| e.to_string())? {
        window.unmaximize().map_err(|e| e.to_string())
    } else {
        window.maximize().map_err(|e| e.to_string())
    }
}

#[tauri::command]
fn engine_window_close(window: WebviewWindow) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

#[tauri::command]
fn engine_window_start_dragging(window: WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
fn engine_window_set_fullscreen(window: WebviewWindow, fullscreen: bool) -> Result<(), String> {
    window.set_fullscreen(fullscreen).map_err(|e| e.to_string())
}

#[tauri::command]
async fn engine_read_file_bytes(path: String) -> Result<Vec<u8>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        const MAX_DANMAKU_BYTES: u64 = 64 * 1024 * 1024;
        let meta = std::fs::metadata(&path)
            .map_err(|e| format!("failed to inspect `{path}`: {e}"))?;
        if meta.len() > MAX_DANMAKU_BYTES {
            return Err(format!("file `{path}` exceeds 64 MB limit"));
        }
        std::fs::read(&path).map_err(|e| format!("failed to read `{path}`: {e}"))
    })
    .await
    .map_err(|e| format!("read task failed: {e}"))?
}

#[cfg(target_os = "windows")]
fn configure_transparent_webview(window: &WebviewWindow) -> Result<(), String> {
    window
        .with_webview(|webview| {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2Controller2, COREWEBVIEW2_COLOR,
            };
            use windows::core::Interface;

            // SAFETY: controller() is a valid ICoreWebView2Controller on the UI thread.
            unsafe {
                if let Ok(controller2) = webview.controller().cast::<ICoreWebView2Controller2>() {
                    if let Err(err) = controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                        A: 0,
                        R: 0,
                        G: 0,
                        B: 0,
                    }) {
                        tracing::warn!(error = ?err, "SetDefaultBackgroundColor(0,0,0,0) failed");
                    }
                }
            }
        })
        .map_err(|e| format!("with_webview failed: {e}"))
}

#[cfg(not(target_os = "windows"))]
fn configure_transparent_webview(_window: &WebviewWindow) -> Result<(), String> {
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut launch_args = parse_launch_args(std::env::args().skip(1), &cwd);
    if env_flag_enabled("CUDA_PLAYER_MUTE") {
        launch_args.muted = true;
    }
    let initial_muted = launch_args.muted;
    let launch_files = launch::files_from_args(std::env::args().skip(1), &cwd);

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            launch::forward(app, argv, cwd);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_http::init())
        .manage(LaunchArgsState::new(launch_args))
        .manage(launch::LaunchFiles::new(launch_files))
        .manage(TaskRegistry::default())
        .manage(subtitle::sidecar::Engines::default())
        .manage(Arc::new(source_bridge::SourceBridge::new()))
        .setup(move |app| {
            subtitle::logging::init(app.handle());

            let builder = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .title("弹幕播放器 · Danmaku CUDA Player")
            .inner_size(1280.0, 800.0)
            .min_inner_size(880.0, 560.0)
            .resizable(true)
            .decorations(false)
            .shadow(false)
            .transparent(true)
            .theme(Some(tauri::Theme::Dark))
            .additional_browser_args(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required",
            );
            let window = builder.build().map_err(|e| e.to_string())?;

            configure_transparent_webview(&window)?;

            #[cfg(target_os = "windows")]
            let parent_hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
            #[cfg(not(target_os = "windows"))]
            let parent_hwnd: isize = 0;

            let size = window.inner_size().map_err(|e| e.to_string())?;
            let ctx = CudaContext::retain_primary(0)
                .map_err(|e| format!("CUDA primary context init failed: {e}"))?;
            let presenter = CudaD3D11Presenter::new_composition(
                parent_hwnd,
                size.width.max(1),
                size.height.max(1),
                Some(ctx.handle()),
            )
            .map_err(|e| format!("DirectComposition host init failed: {e}"))?;

            let engine = Arc::new(PlaybackEngine::new(
                app.handle().clone(),
                ctx,
                presenter,
                initial_muted,
            )?);
            app.manage(engine);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            engine_open,
            engine_close,
            engine_play,
            engine_pause,
            engine_toggle_play,
            engine_seek,
            engine_set_volume,
            engine_set_muted,
            engine_set_rate,
            engine_set_ai_mode,
            engine_set_enhance,
            engine_set_compare,
            engine_screenshot,
            engine_capture_rgba,
            engine_get_state,
            engine_get_telemetry,
            engine_check_runtime,
            engine_take_launch_args,
            engine_window_minimize,
            engine_window_toggle_maximize,
            engine_window_close,
            engine_window_start_dragging,
            engine_window_set_fullscreen,
            engine_read_file_bytes,
            subtitle_transcribe,
            subtitle_cancel,
            subtitle_translate,
            subtitle_release,
            subtitle_gpu_info,
            subtitle_assets,
            subtitle_set_data_dir,
            subtitle_asset_download,
            subtitle_cache_load,
            subtitle_cache_save,
            subtitle_save_srt,
            subtitle_log,
            subtitle_list_tracks,
            subtitle_extract_track,
            subtitle_extract_focus,
            source_bridge::source_fetch,
            source_bridge::source_login,
            thumbs::thumb_save,
            thumbs::thumb_load,
            thumbs::thumb_delete,
            screenshot::screenshot_copy_clipboard,
            screenshot::screenshot_save,
            launch::launch_files_take,
        ])
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                WindowEvent::Resized(size) => {
                    if let Some(engine) = window.try_state::<SharedEngine>() {
                        engine.resize(size.width, size.height);
                    }
                }
                WindowEvent::ScaleFactorChanged { new_inner_size, .. } => {
                    if let Some(engine) = window.try_state::<SharedEngine>() {
                        engine.resize(new_inner_size.width, new_inner_size.height);
                    }
                }
                WindowEvent::Destroyed => {
                    if let Some(engines) = window.try_state::<subtitle::sidecar::Engines>() {
                        engines.release(false);
                    }
                    if let Some(engine) = window.try_state::<SharedEngine>() {
                        engine.shutdown();
                    }
                    window.app_handle().exit(0);
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Danmaku CUDA Player");
}
