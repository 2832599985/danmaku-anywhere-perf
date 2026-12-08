pub mod engine;
pub mod pipeline;
pub mod types;

use cuda_core::CudaContext;
use cuda_types::{AiMode, EnhanceConfig, PipelineTelemetry, PlaybackStateSnapshot};
use d3d11_present::CudaD3D11Presenter;
use engine::PlaybackEngine;
use std::sync::Arc;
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
fn engine_play(engine: State<'_, SharedEngine>) -> Result<PlaybackStateSnapshot, String> {
    engine.play()
}

#[tauri::command]
fn engine_pause(engine: State<'_, SharedEngine>) -> Result<PlaybackStateSnapshot, String> {
    engine.pause()
}

#[tauri::command]
fn engine_toggle_play(engine: State<'_, SharedEngine>) -> Result<PlaybackStateSnapshot, String> {
    engine.toggle_play()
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

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .manage(LaunchArgsState::new(launch_args))
        .setup(move |app| {
            let builder = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .title("Danmaku CUDA Player · Zero-Copy")
            .inner_size(1280.0, 760.0)
            .min_inner_size(880.0, 540.0)
            .resizable(true)
            .decorations(false)
            .shadow(false)
            .transparent(true);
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
                WindowEvent::CloseRequested { .. } => {
                    if let Some(engine) = window.try_state::<SharedEngine>() {
                        engine.shutdown();
                    }
                }
                WindowEvent::Destroyed => {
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
