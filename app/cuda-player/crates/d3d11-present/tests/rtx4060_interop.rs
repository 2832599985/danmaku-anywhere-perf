use cuda_types::{CuContextHandle, CuDevicePtr};
use d3d11_present::{
    capture_cuda_rgba8, compute_aspect_ndc_scale, rgba_to_dib, CudaD3D11Presenter,
    D3D11DeviceHost, D3d11Error, NvCudaApi, NVIDIA_VENDOR_ID,
};
use std::fs;
use std::io::Cursor;
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetParent, GetWindow, GetWindowLongW,
    GetWindowRect, IsIconic, IsWindowVisible, RegisterClassExW, SendMessageW, SetWindowPos,
    ShowWindow, GWL_EXSTYLE, GWL_STYLE, GW_HWNDNEXT, HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOPMOST,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_MINIMIZE, SW_RESTORE,
    SW_SHOWNA, SW_SHOWNOACTIVATE, WM_NCHITTEST, WNDCLASSEXW, WS_CHILD, WS_CLIPSIBLINGS,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

/// Builds a 4-quadrant RGBA8 test image:
/// - Top-Left: Red `(255, 0, 0, 255)`
/// - Top-Right: Green `(0, 255, 0, 255)`
/// - Bottom-Left: Blue `(0, 0, 255, 255)`
/// - Bottom-Right: White `(255, 255, 255, 0)` (intentionally alpha=0 to verify shader forces opaque alpha=1.0)
fn make_quadrant_rgba(width: u32, height: u32, pitch_bytes: usize) -> Vec<u8> {
    let mut buf = vec![0xAAu8; pitch_bytes * (height as usize)];
    let hw = width / 2;
    let hh = height / 2;
    for y in 0..height {
        let row_off = (y as usize) * pitch_bytes;
        for x in 0..width {
            let px = match (x < hw, y < hh) {
                (true, true) => [255u8, 0, 0, 255],
                (false, true) => [0u8, 255, 0, 255],
                (true, false) => [0u8, 0, 255, 255],
                (false, false) => [255u8, 255, 255, 0],
            };
            let off = row_off + (x as usize) * 4;
            buf[off..off + 4].copy_from_slice(&px);
        }
    }
    buf
}

fn sample_rgba(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let off = ((y as usize) * (width as usize) + (x as usize)) * 4;
    [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]]
}

fn assert_near_rgb(actual: [u8; 4], expected: [u8; 4], tol: u8, label: &str) {
    for i in 0..4 {
        let diff = actual[i].abs_diff(expected[i]);
        assert!(
            diff <= tol,
            "{label}: channel {i} mismatch: actual={actual:?} expected={expected:?} (tol={tol})"
        );
    }
}

#[test]
fn nvidia_adapter_selection_and_d3d11_device_creation() {
    let adapters = D3D11DeviceHost::enumerate_adapters().expect("enumerate DXGI adapters");
    println!("[test] DXGI adapters ({}):", adapters.len());
    for a in &adapters {
        println!(
            "  [{}] {} | vendor={:#06x} device={:#06x} vram={}MB sw={}",
            a.index,
            a.description,
            a.vendor_id,
            a.device_id,
            a.dedicated_vram_bytes / (1024 * 1024),
            a.is_software
        );
    }

    let host = D3D11DeviceHost::new_nvidia().expect("select NVIDIA adapter and create D3D11 device");
    assert_eq!(host.adapter_info.vendor_id, NVIDIA_VENDOR_ID);
    assert!(!host.adapter_info.is_software);
    assert!(
        host.adapter_info.description.to_uppercase().contains("NVIDIA"),
        "expected NVIDIA adapter description, got {}",
        host.adapter_info.description
    );

    let cuda = NvCudaApi::global().expect("load nvcuda.dll");
    let cu_dev = cuda
        .d3d11_get_device(&host.adapter)
        .expect("cuD3D11GetDevice on NVIDIA adapter");
    let cu_name = cuda.device_name(cu_dev).expect("cuDeviceGetName");
    println!(
        "[test] matched D3D11 adapter '{}' -> CUDA device {} ('{}')",
        host.adapter_info.description, cu_dev, cu_name
    );
    assert!(
        cu_name.to_uppercase().contains("NVIDIA") || cu_name.to_uppercase().contains("RTX"),
        "unexpected CUDA device name: {cu_name}"
    );
}

#[test]
fn supersampled_display_retains_thin_strokes() {
    // 4:1 reduction like 8K -> 1080p. A single bilinear fetch at each pixel
    // center would miss the white column completely.
    let mut presenter = CudaD3D11Presenter::new_offscreen(160, 90, None).unwrap();
    let cuda = presenter.cuda_api().clone();
    let stream = cuda.stream_create().unwrap();
    let pattern = [255u8, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255]
        .repeat(160 * 360);
    let ptr = cuda.mem_alloc(pattern.len()).unwrap();
    cuda.memcpy_htod(ptr, &pattern).unwrap();
    presenter.present_cuda_rgba8(ptr, 640, 360, 640 * 4, stream, 0).unwrap();
    let frame = presenter.capture_output_screenshot().unwrap();
    assert_near_rgb(sample_rgba(&frame.rgba, 160, 80, 45), [64, 64, 64, 255], 2, "4x area filter");
    cuda.stream_synchronize(stream).unwrap();
    cuda.mem_free(ptr).unwrap();
    cuda.stream_destroy(stream).unwrap();
}

#[test]
fn zero_copy_cuda_d3d11_offscreen_render_readback_and_png_export() {
    let video_w = 640u32;
    let video_h = 360u32;
    let pitch_bytes = ((video_w as usize * 4 + 511) / 512) * 512; // test padded GPU pitch!

    let target_w = 1280u32;
    let target_h = 720u32;

    let mut presenter = CudaD3D11Presenter::new_offscreen(target_w, target_h, None)
        .expect("create offscreen CudaD3D11Presenter");
    let cuda = presenter.cuda_api().clone();
    let ctx = presenter.cuda_context();
    cuda.ctx_set_current(ctx).expect("cuCtxSetCurrent");

    let stream = cuda.stream_create().expect("cuStreamCreate");
    let host_pattern = make_quadrant_rgba(video_w, video_h, pitch_bytes);
    let dptr: CuDevicePtr = cuda
        .mem_alloc(host_pattern.len())
        .expect("cuMemAlloc_v2 for test pattern");
    cuda.memcpy_htod(dptr, &host_pattern)
        .expect("cuMemcpyHtoD_v2 test pattern");

    presenter
        .present_cuda_rgba8(dptr, video_w, video_h, pitch_bytes, stream, 0)
        .expect("present_cuda_rgba8 (640x360 -> 1280x720 offscreen)");

    // 1. Read back the rendered offscreen target (B8G8R8A8_UNORM -> RGBA8)
    let output_shot = presenter
        .capture_output_screenshot()
        .expect("capture_output_screenshot");
    assert_eq!((output_shot.width, output_shot.height), (target_w, target_h));

    let tl = sample_rgba(&output_shot.rgba, target_w, target_w / 4, target_h / 4);
    let tr = sample_rgba(&output_shot.rgba, target_w, (target_w * 3) / 4, target_h / 4);
    let bl = sample_rgba(&output_shot.rgba, target_w, target_w / 4, (target_h * 3) / 4);
    let br = sample_rgba(
        &output_shot.rgba,
        target_w,
        (target_w * 3) / 4,
        (target_h * 3) / 4,
    );
    println!(
        "[test] offscreen quad readback: TL={tl:?} TR={tr:?} BL={bl:?} BR={br:?}"
    );
    assert_near_rgb(tl, [255, 0, 0, 255], 2, "top-left red");
    assert_near_rgb(tr, [0, 255, 0, 255], 2, "top-right green");
    assert_near_rgb(bl, [0, 0, 255, 255], 2, "bottom-left blue");
    assert_near_rgb(br, [255, 255, 255, 255], 2, "bottom-right opaque white");

    // 2. Read back native video interop texture (640x360) and export PNG
    let video_shot = presenter
        .capture_video_screenshot()
        .expect("capture_video_screenshot");
    assert_eq!((video_shot.width, video_shot.height), (video_w, video_h));
    assert_eq!(sample_rgba(&video_shot.rgba, video_w, 100, 90), [255, 0, 0, 255]);
    assert_eq!(sample_rgba(&video_shot.rgba, video_w, 500, 90), [0, 255, 0, 255]);
    assert_eq!(sample_rgba(&video_shot.rgba, video_w, 100, 270), [0, 0, 255, 255]);

    // 3. Verify direct CUDA buffer capture helper
    let cuda_shot =
        capture_cuda_rgba8(&cuda, ctx, dptr, video_w, video_h, pitch_bytes, stream)
            .expect("capture_cuda_rgba8");
    assert_eq!(cuda_shot.rgba, video_shot.rgba);

    // 4. Verify PNG export to bytes + file + roundtrip decode
    let temp_dir = std::env::temp_dir().join(format!("d3d11-present-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    let png_path = output_shot
        .save_png_in_dir(&temp_dir, "rtx4060_interop.png")
        .expect("save_png_in_dir");
    let png_bytes = fs::read(&png_path).expect("read saved PNG");
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "valid PNG signature");

    let decoder = png::Decoder::new(Cursor::new(&png_bytes));
    let mut reader = decoder.read_info().expect("decode PNG header");
    let mut decoded = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut decoded).expect("decode PNG pixels");
    assert_eq!((info.width, info.height), (target_w, target_h));
    assert_near_rgb(
        sample_rgba(&decoded, target_w, target_w / 4, target_h / 4),
        [255, 0, 0, 255],
        2,
        "decoded PNG top-left red",
    );
    println!("[test] exported and decoded PNG at {} ({} bytes)", png_path.display(), png_bytes.len());

    // 5. Verify CF_DIB payload conversion
    let dib = video_shot.to_dib_bytes().expect("to_dib_bytes");
    assert_eq!(dib.len(), 40 + (video_w as usize * video_h as usize * 4));
    assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
    assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), video_w as i32);
    assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), video_h as i32);

    let _ = fs::remove_dir_all(&temp_dir);
    cuda.mem_free(dptr).expect("cuMemFree_v2");
    cuda.stream_destroy(stream).expect("cuStreamDestroy_v2");
}

#[test]
fn letterboxing_pillarboxing_and_resolution_reregistration() {
    let mut presenter = CudaD3D11Presenter::new_offscreen(800, 800, None)
        .expect("create 800x800 offscreen presenter");
    let cuda = presenter.cuda_api().clone();
    let stream = cuda.stream_create().expect("cuStreamCreate");

    // 16:9 video in 1:1 viewport -> letterbox top/bottom opaque black bars (0,0,0,255)
    let w1 = 640u32;
    let h1 = 360u32;
    let p1 = (w1 as usize) * 4;
    let pat1 = make_quadrant_rgba(w1, h1, p1);
    let dptr1 = cuda.mem_alloc(pat1.len()).expect("cuMemAlloc_v2 #1");
    cuda.memcpy_htod(dptr1, &pat1).expect("cuMemcpyHtoD_v2 #1");

    assert_eq!(compute_aspect_ndc_scale(w1, h1, 800, 800), [1.0, 9.0 / 16.0]);
    presenter
        .present_cuda_rgba8(dptr1, w1, h1, p1, stream, 0)
        .expect("present 16:9 in 1:1");

    let shot1 = presenter
        .capture_output_screenshot()
        .expect("capture letterboxed 800x800");
    assert_eq!(sample_rgba(&shot1.rgba, 800, 400, 10), [0, 0, 0, 255], "top letterbox bar opaque black");
    assert_eq!(sample_rgba(&shot1.rgba, 800, 400, 790), [0, 0, 0, 255], "bottom letterbox bar opaque black");
    assert_near_rgb(
        sample_rgba(&shot1.rgba, 800, 200, 300),
        [255, 0, 0, 255],
        2,
        "active video TL red inside 1:1 letterbox",
    );

    // Resize viewport to ultra-wide 1600x600 -> pillarbox left/right opaque black bars
    presenter.resize(1600, 600).expect("resize offscreen to 1600x600");
    assert!(presenter.re_present_last(0).expect("re_present_last"));
    let shot2 = presenter
        .capture_output_screenshot()
        .expect("capture pillarboxed 1600x600");
    assert_eq!(sample_rgba(&shot2.rgba, 1600, 10, 300), [0, 0, 0, 255], "left pillarbox opaque black");
    assert_eq!(sample_rgba(&shot2.rgba, 1600, 1590, 300), [0, 0, 0, 255], "right pillarbox opaque black");
    assert_near_rgb(
        sample_rgba(&shot2.rgba, 1600, 600, 150),
        [255, 0, 0, 255],
        2,
        "active video TL red inside 1600x600 pillarbox",
    );

    // Simulate toggling 2x SR (640x360 -> 1280x720) -> clean CUDA texture re-registration!
    let w2 = 1280u32;
    let h2 = 720u32;
    let p2 = (w2 as usize) * 4;
    let pat2 = make_quadrant_rgba(w2, h2, p2);
    let dptr2 = cuda.mem_alloc(pat2.len()).expect("cuMemAlloc_v2 #2");
    cuda.memcpy_htod(dptr2, &pat2).expect("cuMemcpyHtoD_v2 #2");

    presenter.resize(1280, 720).expect("resize viewport to 1280x720");
    presenter
        .present_cuda_rgba8(dptr2, w2, h2, p2, stream, 0)
        .expect("present 2x SR 1280x720");
    assert_eq!(presenter.video_size(), Some((1280, 720)));
    let shot3 = presenter
        .capture_output_screenshot()
        .expect("capture 2x SR output");
    assert_near_rgb(
        sample_rgba(&shot3.rgba, 1280, 960, 180),
        [0, 255, 0, 255],
        2,
        "2x SR TR green",
    );

    cuda.mem_free(dptr1).expect("free dptr1");
    cuda.mem_free(dptr2).expect("free dptr2");
    cuda.stream_destroy(stream).expect("destroy stream");
}

#[test]
fn embedded_directcomposition_child_hwnd_behind_webview2_smoke() {
    // Create an invisible host parent HWND (never shown) and a mock sibling WebView2 HWND to verify
    // child styles, WM_NCHITTEST -> HTTRANSPARENT, HWND_BOTTOM Z-order, DirectComposition
    // flip-discard swapchain creation, CUDA zero-copy present, and resize.
    let class_name = w!("DanmakuD3D11TestHostWindow");
    unsafe extern "system" fn host_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    let hmodule = unsafe { GetModuleHandleW(None) }.expect("GetModuleHandleW");
    let hinstance = HINSTANCE(hmodule.0);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(host_wndproc),
        hInstance: hinstance,
        lpszClassName: class_name,
        ..Default::default()
    };
    let _ = unsafe { RegisterClassExW(&wc) };

    let parent_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("HiddenTestParent"),
            WS_OVERLAPPEDWINDOW, // intentionally NOT WS_VISIBLE
            -16000,
            -16000,
            800,
            600,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .expect("create hidden parent HWND");

    // Create mock WebView2 sibling child window FIRST (starts on top of Z-order).
    let webview_sibling = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("MockWebView2"),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
            0,
            0,
            800,
            600,
            Some(parent_hwnd),
            None,
            Some(hinstance),
            None,
        )
    }
    .expect("create mock WebView2 sibling");

    let mut presenter =
        CudaD3D11Presenter::new_composition(parent_hwnd.0 as isize, 800, 600, None)
            .expect("create DirectComposition presenter behind WebView2");

    let child_hwnd = HWND(
        presenter
            .host()
            .child_hwnd()
            .expect("composition mode exposes child HWND") as *mut core::ffi::c_void,
    );

    unsafe {
        // Unowned popup backdrop so Windows allows placing it immediately behind `parent_hwnd`.
        assert!(GetParent(child_hwnd).is_err());

        let style = GetWindowLongW(child_hwnd, GWL_STYLE) as u32;
        assert_ne!(style & WS_POPUP.0, 0, "must have WS_POPUP");
        assert_ne!(style & WS_CLIPSIBLINGS.0, 0, "must have WS_CLIPSIBLINGS");

        let ex_style = GetWindowLongW(child_hwnd, GWL_EXSTYLE) as u32;
        assert_ne!(ex_style & WS_EX_TOOLWINDOW.0, 0, "must have WS_EX_TOOLWINDOW");
        assert_ne!(ex_style & WS_EX_NOACTIVATE.0, 0, "must have WS_EX_NOACTIVATE");
        assert_ne!(
            ex_style & WS_EX_NOREDIRECTIONBITMAP.0,
            0,
            "must have WS_EX_NOREDIRECTIONBITMAP"
        );
        assert_ne!(
            ex_style & WS_EX_TRANSPARENT.0,
            0,
            "must have WS_EX_TRANSPARENT"
        );

        let hit = SendMessageW(child_hwnd, WM_NCHITTEST, None, None);
        assert_eq!(hit.0, HTTRANSPARENT as isize, "backdrop HWND must be click-through");

        // While parent is hidden, backdrop must remain hidden too.
        assert!(!IsWindowVisible(child_hwnd).as_bool());

        // Showing parent offscreen without activation must show & Z-lock backdrop right behind parent.
        let _ = ShowWindow(parent_hwnd, SW_SHOWNA);
        assert!(IsWindowVisible(child_hwnd).as_bool());
        let next_after_parent = GetWindow(parent_hwnd, GW_HWNDNEXT).expect("GW_HWNDNEXT");
        assert_eq!(
            next_after_parent, child_hwnd,
            "video backdrop HWND must sit immediately behind parent HWND in global Z-order"
        );
    }

    let cuda = presenter.cuda_api().clone();
    let stream = cuda.stream_create().expect("cuStreamCreate");
    let pat = make_quadrant_rgba(640, 360, 640 * 4);
    let dptr = cuda.mem_alloc(pat.len()).expect("cuMemAlloc_v2");
    cuda.memcpy_htod(dptr, &pat).expect("cuMemcpyHtoD_v2");

    presenter
        .present_cuda_rgba8(dptr, 640, 360, 640 * 4, stream, 0)
        .expect("present CUDA buffer via DirectComposition Flip-Model SwapChain");

    // Resize swapchain & child HWND and verify Z-order, re_present_last, and Composition
    // screenshot readback (despite DXGI_SWAP_EFFECT_FLIP_DISCARD rotation) remain intact.
    presenter.resize(1024, 576).expect("resize DirectComposition host");
    assert_eq!(presenter.viewport_size(), (1024, 576));
    assert!(
        presenter.re_present_last(0).expect("re_present_last after composition resize"),
        "re_present_last returns true when last texture exists"
    );

    let comp_out_shot = presenter
        .capture_output_screenshot()
        .expect("capture composition output screenshot after FLIP_DISCARD present");
    assert_eq!((comp_out_shot.width, comp_out_shot.height), (1024, 576));
    assert_near_rgb(
        sample_rgba(&comp_out_shot.rgba, 1024, 256, 144),
        [255, 0, 0, 255],
        3,
        "composition output TL red",
    );
    assert_near_rgb(
        sample_rgba(&comp_out_shot.rgba, 1024, 768, 432),
        [255, 255, 255, 255],
        3,
        "composition output BR opaque white",
    );

    let next_after_resize = unsafe { GetWindow(parent_hwnd, GW_HWNDNEXT) }.expect("GW_HWNDNEXT");
    assert_eq!(
        next_after_resize, child_hwnd,
        "video backdrop HWND stays directly behind parent after resize"
    );
    unsafe {
        // Test parent move + topmost toggle + minimize/restore synchronization.
        let _ = SetWindowPos(
            parent_hwnd,
            Some(HWND_TOPMOST),
            -15900,
            -15900,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let child_ex = GetWindowLongW(child_hwnd, GWL_EXSTYLE) as u32;
        assert_ne!(
            child_ex & WS_EX_TOPMOST.0,
            0,
            "backdrop must mirror WS_EX_TOPMOST cleanly"
        );
        assert_eq!(
            GetWindow(parent_hwnd, GW_HWNDNEXT).ok(),
            Some(child_hwnd),
            "topmost backdrop remains directly behind topmost parent"
        );

        let _ = SetWindowPos(
            parent_hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let child_ex_after = GetWindowLongW(child_hwnd, GWL_EXSTYLE) as u32;
        assert_eq!(
            child_ex_after & WS_EX_TOPMOST.0,
            0,
            "backdrop clears WS_EX_TOPMOST when parent exits topmost"
        );
        assert_eq!(
            GetWindow(parent_hwnd, GW_HWNDNEXT).ok(),
            Some(child_hwnd),
            "non-topmost backdrop remains directly behind parent"
        );

        let _ = ShowWindow(parent_hwnd, SW_MINIMIZE);
        if IsIconic(parent_hwnd).as_bool() {
            assert!(
                !IsWindowVisible(child_hwnd).as_bool(),
                "backdrop hides while owner is minimized"
            );
            let _ = ShowWindow(parent_hwnd, SW_RESTORE);
            let _ = ShowWindow(parent_hwnd, SW_SHOWNOACTIVATE);
            assert!(
                IsWindowVisible(child_hwnd).as_bool(),
                "backdrop becomes visible again after restore"
            );
        }

        let mut p_rect = windows::Win32::Foundation::RECT::default();
        let mut c_rect = windows::Win32::Foundation::RECT::default();
        if windows::Win32::UI::WindowsAndMessaging::GetClientRect(parent_hwnd, &mut p_rect).is_ok()
            && GetWindowRect(child_hwnd, &mut c_rect).is_ok()
        {
            assert_eq!(
                (c_rect.right - c_rect.left, c_rect.bottom - c_rect.top),
                (p_rect.right - p_rect.left, p_rect.bottom - p_rect.top),
                "backdrop window dimensions track owner client rect"
            );
        }

        let _ = ShowWindow(parent_hwnd, SW_HIDE);
        assert!(
            !IsWindowVisible(child_hwnd).as_bool(),
            "video backdrop HWND hides automatically when parent hides"
        );

        // Restore visible state offscreen before testing device-lost recovery in composition mode.
        let _ = ShowWindow(parent_hwnd, SW_SHOWNA);
    }

    let video_shot = presenter
        .capture_video_screenshot()
        .expect("capture native video texture in composition mode");
    assert_eq!(sample_rgba(&video_shot.rgba, 640, 100, 90), [255, 0, 0, 255]);

    presenter
        .recover_after_device_lost()
        .expect("recover DirectComposition presenter cleanly");
    let recovered_child_hwnd = HWND(
        presenter
            .host()
            .child_hwnd()
            .expect("recovered composition child HWND") as *mut core::ffi::c_void,
    );
    presenter
        .present_cuda_rgba8(dptr, 640, 360, 640 * 4, stream, 0)
        .expect("present succeeds after device-lost recovery");
    let after_recovery = presenter
        .capture_output_screenshot()
        .expect("screenshot succeeds after device-lost recovery");
    assert_near_rgb(
        sample_rgba(&after_recovery.rgba, after_recovery.width, 100, 100),
        [255, 0, 0, 255],
        3,
        "output intact after device-lost recovery",
    );
    assert_eq!(
        unsafe { GetWindow(parent_hwnd, GW_HWNDNEXT) }.ok(),
        Some(recovered_child_hwnd),
        "recovered child HWND sits behind parent"
    );

    if let d3d11_present::D3D11Host::Composition(comp) = presenter.host() {
        println!(
            "[test] DirectComposition alpha_mode={:?}, child_hwnd={:?}",
            comp.alpha_mode, comp.child_hwnd
        );
    }

    cuda.mem_free(dptr).expect("free dptr");
    cuda.stream_destroy(stream).expect("destroy stream");
    drop(presenter);
    unsafe {
        let _ = DestroyWindow(webview_sibling);
        let _ = DestroyWindow(parent_hwnd);
    }
}

#[test]
fn rgba_to_dib_produces_bottom_up_bgra_bitmap() {
    // 2x2 RGBA: top row [Red, Green], bottom row [Blue, White]
    let rgba = [
        255, 0, 0, 255, 0, 255, 0, 255, // y=0
        0, 0, 255, 128, 255, 255, 255, 255, // y=1
    ];
    let dib = rgba_to_dib(2, 2, &rgba).expect("valid 2x2 dib");
    assert_eq!(dib.len(), 40 + 16);
    assert_eq!(&dib[40..48], &[255, 0, 0, 128, 255, 255, 255, 255]);
    assert_eq!(&dib[48..56], &[0, 0, 255, 255, 0, 255, 0, 255]);
}

#[test]
fn caller_owned_cuda_context_and_error_guards() {
    let cuda = NvCudaApi::global().expect("load nvcuda.dll");
    let dev = cuda.device_get(0).expect("device 0");
    let caller_ctx = cuda.primary_ctx_retain(dev).expect("retain primary ctx");
    cuda.ctx_set_current(caller_ctx).expect("set caller ctx");

    let mut presenter = CudaD3D11Presenter::new_offscreen(320, 180, Some(caller_ctx))
        .expect("presenter with caller CUDA context");
    assert_eq!(presenter.cuda_context(), caller_ctx);

    // Pop context on current thread to verify present_cuda_rgba8 binds caller_ctx via cuCtxSetCurrent.
    cuda.ctx_set_current(CuContextHandle(0)).expect("clear current ctx");

    let pat = make_quadrant_rgba(320, 180, 320 * 4);
    cuda.ctx_set_current(caller_ctx).expect("bind ctx for alloc");
    let dptr = cuda.mem_alloc(pat.len()).expect("cuMemAlloc_v2");
    cuda.memcpy_htod(dptr, &pat).expect("cuMemcpyHtoD_v2");
    let stream = cuda.stream_create().expect("cuStreamCreate");

    cuda.ctx_set_current(CuContextHandle(0)).expect("clear current ctx before present");
    presenter
        .present_cuda_rgba8(dptr, 320, 180, 320 * 4, stream, 0)
        .expect("present restores caller CUDA context automatically");
    assert_eq!(
        cuda.ctx_get_current().expect("cuCtxGetCurrent"),
        caller_ctx
    );

    let cuda_shot = presenter
        .capture_cuda_rgba8(dptr, 320, 180, 320 * 4, stream)
        .expect("presenter.capture_cuda_rgba8");
    assert_eq!(sample_rgba(&cuda_shot.rgba, 320, 40, 40), [255, 0, 0, 255]);

    // Validate defensive error paths.
    assert!(D3d11Error::is_device_lost_hresult(0x887A0005));
    assert!(D3d11Error::is_device_lost_hresult(0x887A0007));
    assert!(!D3d11Error::is_device_lost_hresult(0x80070005));
    let dev_lost = D3d11Error::DeviceLost {
        hresult: 0x887A0005,
        reason: 0x887A0006,
        detail: "simulated".to_string(),
    };
    assert!(dev_lost.is_device_lost());
    assert!(!D3d11Error::InvalidParentWindow(0).is_device_lost());
    assert!(matches!(
        presenter.present_cuda_rgba8(CuDevicePtr(0), 320, 180, 320 * 4, stream, 0),
        Err(D3d11Error::NullDevicePointer)
    ));
    assert!(matches!(
        presenter.present_cuda_rgba8(dptr, 320, 180, 100, stream, 0),
        Err(D3d11Error::InvalidPitch { .. })
    ));
    assert!(matches!(
        CudaD3D11Presenter::new_composition(0, 640, 360, None),
        Err(D3d11Error::InvalidParentWindow(0))
    ));

    // Dropping presenter must NOT release caller-owned primary context.
    drop(presenter);
    cuda.ctx_set_current(caller_ctx).expect("caller_ctx remains valid after presenter drop");
    cuda.mem_free(dptr).expect("cuMemFree_v2");
    cuda.stream_destroy(stream).expect("cuStreamDestroy_v2");
    cuda.primary_ctx_release(dev).expect("release caller primary ctx");
}
