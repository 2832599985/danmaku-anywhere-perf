use cuda_core::{
    align_up, Anime4kConfig, Anime4kWorkspace, AnimeSharpenConfig, ChannelOrder, CudaBuffer,
    CudaContext, CudaDevice, CudaDriver, CudaTimer, FrameDiffThresholds, NvrtcCompiler,
    VideoCudaKernels, CU_CTX_SCHED_BLOCKING_SYNC, CU_CTX_SCHED_MASK, VIDEO_OPS_CU,
};
use cuda_types::{ColorMatrix, DecodedGpuFrame, PixelFormat, SrMode, SrQuality, TensorDtype};

#[inline]
fn f32_to_f16_bits(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mant = bits & 0x007f_ffff;
    if exp <= 0 {
        sign
    } else if exp >= 31 {
        sign | 0x7c00
    } else {
        sign | ((exp as u16) << 10) | ((mant >> 13) as u16)
    }
}

#[inline]
fn f16_bits_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1f) as i32;
    let mant = (h & 0x03ff) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            sign | ((e as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | (((exp - 15 + 127) as u32) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

fn rgb_to_bt709_limited_u8(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let y = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;
    let cb = (bf - y) / 1.8556;
    let cr = (rf - y) / 1.5748;
    let y_u8 = (y * 219.0 + 16.0).round().clamp(0.0, 255.0) as u8;
    let u_u8 = (cb * 224.0 + 128.0).round().clamp(0.0, 255.0) as u8;
    let v_u8 = (cr * 224.0 + 128.0).round().clamp(0.0, 255.0) as u8;
    (y_u8, u_u8, v_u8)
}

fn rgb_to_bt709_limited_p016(r: u8, g: u8, b: u8) -> (u16, u16, u16) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let y = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;
    let cb = (bf - y) / 1.8556;
    let cr = (rf - y) / 1.5748;
    // 10-bit MSB-aligned inside 16-bit P016 (`<< 6`), matching NVDEC P016 output.
    let y10 = (y * 876.0 + 64.0).round().clamp(0.0, 1023.0) as u16;
    let u10 = (cb * 896.0 + 512.0).round().clamp(0.0, 1023.0) as u16;
    let v10 = (cr * 896.0 + 512.0).round().clamp(0.0, 1023.0) as u16;
    (y10 << 6, u10 << 6, v10 << 6)
}

struct TestNv12Frame {
    _buf: CudaBuffer,
    frame: DecodedGpuFrame,
}

fn upload_nv12_quadrants(
    ctx: &CudaContext,
    w: u32,
    h: u32,
    pitch: usize,
    tl: (u8, u8, u8),
    tr: (u8, u8, u8),
    bl: (u8, u8, u8),
    br: (u8, u8, u8),
) -> TestNv12Frame {
    let y_bytes = pitch * h as usize;
    let uv_bytes = pitch * (h as usize / 2);
    let mut host = vec![0u8; y_bytes + uv_bytes];

    for y in 0..h as usize {
        for x in 0..w as usize {
            let (r, g, b) = match (x < w as usize / 2, y < h as usize / 2) {
                (true, true) => tl,
                (false, true) => tr,
                (true, false) => bl,
                (false, false) => br,
            };
            let (yv, _, _) = rgb_to_bt709_limited_u8(r, g, b);
            host[y * pitch + x] = yv;
        }
    }
    for cy in 0..(h as usize / 2) {
        for cx in 0..(w as usize / 2) {
            let (r, g, b) = match (cx < w as usize / 4, cy < h as usize / 4) {
                (true, true) => tl,
                (false, true) => tr,
                (true, false) => bl,
                (false, false) => br,
            };
            let (_, uv, vv) = rgb_to_bt709_limited_u8(r, g, b);
            let off = y_bytes + cy * pitch + cx * 2;
            host[off] = uv;
            host[off + 1] = vv;
        }
    }

    let buf = ctx.alloc(host.len()).expect("alloc nv12");
    buf.upload_sync(&host).expect("upload nv12");
    let luma_ptr = buf.raw_ptr();
    let chroma_ptr = luma_ptr + y_bytes as u64;
    TestNv12Frame {
        _buf: buf,
        frame: DecodedGpuFrame {
            luma_ptr,
            chroma_ptr,
            pitch,
            width: w,
            height: h,
            format: PixelFormat::Nv12,
            pts_us: 0,
            duration_us: 41667,
            color: ColorMatrix::Bt709Limited,
        },
    }
}

fn upload_p016_quadrants(
    ctx: &CudaContext,
    w: u32,
    h: u32,
    pitch: usize,
    tl: (u8, u8, u8),
    tr: (u8, u8, u8),
    bl: (u8, u8, u8),
    br: (u8, u8, u8),
) -> TestNv12Frame {
    let y_bytes = pitch * h as usize;
    let uv_bytes = pitch * (h as usize / 2);
    let mut host = vec![0u8; y_bytes + uv_bytes];

    for y in 0..h as usize {
        for x in 0..w as usize {
            let (r, g, b) = match (x < w as usize / 2, y < h as usize / 2) {
                (true, true) => tl,
                (false, true) => tr,
                (true, false) => bl,
                (false, false) => br,
            };
            let (yv, _, _) = rgb_to_bt709_limited_p016(r, g, b);
            let off = y * pitch + x * 2;
            host[off..off + 2].copy_from_slice(&yv.to_le_bytes());
        }
    }
    for cy in 0..(h as usize / 2) {
        for cx in 0..(w as usize / 2) {
            let (r, g, b) = match (cx < w as usize / 4, cy < h as usize / 4) {
                (true, true) => tl,
                (false, true) => tr,
                (true, false) => bl,
                (false, false) => br,
            };
            let (_, uv, vv) = rgb_to_bt709_limited_p016(r, g, b);
            let off = y_bytes + cy * pitch + cx * 4;
            host[off..off + 2].copy_from_slice(&uv.to_le_bytes());
            host[off + 2..off + 4].copy_from_slice(&vv.to_le_bytes());
        }
    }

    let buf = ctx.alloc(host.len()).expect("alloc p016");
    buf.upload_sync(&host).expect("upload p016");
    let luma_ptr = buf.raw_ptr();
    let chroma_ptr = luma_ptr + y_bytes as u64;
    TestNv12Frame {
        _buf: buf,
        frame: DecodedGpuFrame {
            luma_ptr,
            chroma_ptr,
            pitch,
            width: w,
            height: h,
            format: PixelFormat::P016,
            pts_us: 0,
            duration_us: 41667,
            color: ColorMatrix::Bt709Limited,
        },
    }
}

fn assert_rgba_near(actual: &[u8], w: u32, x: u32, y: u32, expected: (u8, u8, u8), tol: i32) {
    let idx = ((y * w + x) * 4) as usize;
    let r = actual[idx] as i32;
    let g = actual[idx + 1] as i32;
    let b = actual[idx + 2] as i32;
    let a = actual[idx + 3];
    assert_eq!(a, 255, "alpha at ({x},{y})");
    assert!(
        (r - expected.0 as i32).abs() <= tol
            && (g - expected.1 as i32).abs() <= tol
            && (b - expected.2 as i32).abs() <= tol,
        "pixel ({x},{y}) got ({r},{g},{b}), expected ({},{},{}) +/- {tol}",
        expected.0,
        expected.1,
        expected.2
    );
}

#[test]
fn test_driver_device_context_stream_buffer_timer() {
    let driver = CudaDriver::global().expect("nvcuda.dll should load");
    assert!(driver.api.cu_graphics_d3d11_register_resource.is_some());
    assert!(driver.api.cu_graphics_map_resources.is_some());
    assert!(driver.api.cu_graphics_subresource_get_mapped_array.is_some());
    assert!(driver.api.cu_graphics_unmap_resources.is_some());
    assert!(driver.api.cu_graphics_unregister_resource.is_some());
    assert!(driver.api.cu_graphics_resource_set_map_flags.is_some());
    let count = driver.device_count().expect("device count");
    assert!(count >= 1, "expected at least 1 CUDA GPU");

    let dev = CudaDevice::get(0).expect("device 0");
    let cc = dev.compute_capability();
    println!(
        "[GPU] {} | cc={}.{} ({}) | SMs={} | VRAM={} MiB",
        dev.name(),
        cc.0,
        cc.1,
        dev.sm_arch(),
        dev.multiprocessor_count(),
        dev.total_mem_bytes() / (1024 * 1024)
    );
    assert_eq!(cc, (8, 9), "expected RTX 4060 Ada Lovelace sm_89");

    let ctx1 = CudaContext::retain_primary(0).expect("retain primary ctx 1");
    let ctx2 = CudaContext::retain_primary(0).expect("retain primary ctx 2");
    assert_eq!(
        ctx1.handle(),
        ctx2.handle(),
        "primary contexts must share identical CUcontext handle"
    );

    let (free_b, total_b) = ctx1.mem_info().expect("mem_info");
    assert!(total_b > 0 && free_b <= total_b);

    let stream = ctx1.create_non_blocking_stream().expect("create stream");
    let timer = CudaTimer::new(&ctx1).expect("create timer");

    // Verify HtoD -> 2D DtoD -> DtoH pitched copy roundtrip
    let w_bytes = 256usize;
    let h = 64usize;
    let src_pitch = 320usize;
    let dst_pitch = 384usize;
    let mut host_src = vec![0u8; src_pitch * h];
    for row in 0..h {
        for col in 0..w_bytes {
            host_src[row * src_pitch + col] = ((row * 31 + col * 7) & 0xff) as u8;
        }
    }

    let d_src = ctx1.alloc(host_src.len()).expect("alloc d_src");
    let d_dst = ctx1
        .alloc_zeroed(dst_pitch * h, stream.handle())
        .expect("alloc d_dst");

    let (_, ms) = timer
        .measure(stream.handle(), || {
            d_src.upload_async(&host_src, stream.handle())?;
            ctx1.copy_2d_dtod_async(
                d_dst.ptr(),
                dst_pitch,
                d_src.ptr(),
                src_pitch,
                w_bytes,
                h,
                stream.handle(),
            )
        })
        .expect("2D copy timed");
    println!("[Driver] 2D DtoD copy elapsed: {ms:.4} ms");

    let host_dst = d_dst.download_to_vec().expect("download d_dst");
    for row in 0..h {
        assert_eq!(
            &host_dst[row * dst_pitch..row * dst_pitch + w_bytes],
            &host_src[row * src_pitch..row * src_pitch + w_bytes],
            "2D pitched copy mismatch at row {row}"
        );
    }
}

#[test]
fn test_nvrtc_compile_and_ptx_cache_sm89() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let compiler = NvrtcCompiler::load().expect("load nvrtc64_120_0.dll");
    let ver = compiler.version().expect("nvrtcVersion");
    println!(
        "[NVRTC] loaded {} | version={}.{}",
        compiler.dll_path().display(),
        ver.0,
        ver.1
    );
    assert_eq!(ver.0, 12, "expected NVRTC 12.x");

    let ptx = compiler
        .compile_ptx("video_ops.cu", VIDEO_OPS_CU, &ctx.device().compute_arch())
        .expect("NVRTC compile video_ops.cu");
    assert!(
        ptx.contains(".target sm_89"),
        "compiled PTX must target sm_89"
    );

    // Use an isolated cache unit name so parallel tests reading `video_ops.cu` never race.
    let cache_path = cuda_core::nvrtc::ptx_cache_file_path(
        "video_ops_cache_test.cu",
        VIDEO_OPS_CU,
        &ctx.device().compute_arch(),
    );
    if cache_path.exists() {
        let _ = std::fs::remove_file(&cache_path);
    }

    let cold = cuda_core::compile_or_load_ptx(
        "video_ops_cache_test.cu",
        VIDEO_OPS_CU,
        &ctx.device().compute_arch(),
    )
    .expect("cold compile");
    assert!(!cold.cache_hit, "first compile should be cache miss");
    assert!(cold.cache_path.is_file(), "PTX cache file must exist");

    let warm = cuda_core::compile_or_load_ptx(
        "video_ops_cache_test.cu",
        VIDEO_OPS_CU,
        &ctx.device().compute_arch(),
    )
    .expect("warm cache compile");
    assert!(warm.cache_hit, "second load should hit PTX disk cache");
    let _ = std::fs::remove_file(&cache_path);
    println!(
        "[PTX Cache] hit={} path={} ptx_bytes={}",
        warm.cache_hit,
        warm.cache_path.display(),
        warm.ptx.len()
    );
}

#[test]
fn test_nv12_nchw_f32_and_f16_roundtrip_accuracy() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");
    let timer = CudaTimer::new(&ctx).expect("timer");

    // 640x360 with non-packed pitch=768
    let w = 640u32;
    let h = 360u32;
    let pitch = 768usize;
    let tl = (235u8, 40u8, 40u8);
    let tr = (40u8, 220u8, 40u8);
    let bl = (40u8, 60u8, 235u8);
    let br = (240u8, 240u8, 240u8);
    let src = upload_nv12_quadrants(&ctx, w, h, pitch, tl, tr, bl, br);

    // 1. Direct NV12 -> RGBA8
    let rgba_buf = ctx.alloc((w * h * 4) as usize).expect("alloc rgba");
    let (_, direct_ms) = timer
        .measure(stream.handle(), || {
            kernels.decoded_to_rgba8(&src.frame, rgba_buf.ptr(), w * 4, w, h, stream.handle())
        })
        .expect("nv12_to_rgba8");
    let rgba_direct = rgba_buf.download_to_vec().expect("download direct");
    assert_rgba_near(&rgba_direct, w, 40, 40, tl, 2);
    assert_rgba_near(&rgba_direct, w, 600, 40, tr, 2);
    assert_rgba_near(&rgba_direct, w, 40, 320, bl, 2);
    assert_rgba_near(&rgba_direct, w, 600, 320, br, 2);

    // 2. NV12 -> padded NCHW F32 (RGB, 640x368) -> RGBA8 (cropped to 640x360)
    let pad_w = align_up(w, 16);
    let pad_h = align_up(h, 16);
    assert_eq!((pad_w, pad_h), (640, 368));
    let nchw_f32 = ctx
        .alloc(3 * pad_w as usize * pad_h as usize * 4)
        .expect("alloc f32");
    let (_, f32_ms) = timer
        .measure(stream.handle(), || {
            kernels.decoded_to_nchw(
                &src.frame,
                nchw_f32.ptr(),
                TensorDtype::Fp32,
                pad_w,
                pad_h,
                w,
                h,
                ChannelOrder::Rgb,
                stream.handle(),
            )
        })
        .expect("nv12_to_nchw_f32");

    // Verify edge-replicated padding row 365 equals row 359
    let f32_host = nchw_f32
        .download_pod_sync::<f32>(3 * pad_w as usize * pad_h as usize)
        .expect("download f32");
    assert!(
        (f32_host[365 * pad_w as usize + 40] - f32_host[359 * pad_w as usize + 40]).abs() < 1e-6,
        "padding row must edge-replicate content row"
    );

    kernels
        .nchw_to_rgba8(
            nchw_f32.ptr(),
            TensorDtype::Fp32,
            pad_w,
            pad_h,
            rgba_buf.ptr(),
            w * 4,
            w,
            h,
            ChannelOrder::Rgb,
            stream.handle(),
        )
        .expect("nchw_f32_to_rgba8");
    stream.synchronize().expect("sync");
    let rgba_f32 = rgba_buf.download_to_vec().expect("download f32 rgba");
    assert_rgba_near(&rgba_f32, w, 40, 40, tl, 2);
    assert_rgba_near(&rgba_f32, w, 600, 40, tr, 2);
    assert_rgba_near(&rgba_f32, w, 40, 320, bl, 2);
    assert_rgba_near(&rgba_f32, w, 600, 320, br, 2);

    // 3. NV12 -> resized + padded NCHW F16 (BGR, 1280x720) -> RGBA8 (1280x720)
    let up_w = 1280u32;
    let up_h = 720u32;
    let nchw_f16 = ctx
        .alloc(3 * up_w as usize * up_h as usize * 2)
        .expect("alloc f16");
    let rgba_up = ctx.alloc((up_w * up_h * 4) as usize).expect("alloc up rgba");
    let (_, f16_ms) = timer
        .measure(stream.handle(), || {
            kernels.decoded_to_nchw(
                &src.frame,
                nchw_f16.ptr(),
                TensorDtype::Fp16,
                up_w,
                up_h,
                up_w,
                up_h,
                ChannelOrder::Bgr,
                stream.handle(),
            )
        })
        .expect("nv12_to_nchw_f16");

    // Verify BGR order in F16 NCHW at top-left (red-dominant quadrant: B < R)
    let f16_bits = nchw_f16
        .download_pod_sync::<u16>(3 * up_w as usize * up_h as usize)
        .expect("download f16");
    let plane = (up_w * up_h) as usize;
    let idx = 80 * up_w as usize + 80;
    let c0_b = f16_bits_to_f32(f16_bits[idx]);
    let c2_r = f16_bits_to_f32(f16_bits[2 * plane + idx]);
    assert!(
        c2_r > 0.85 && c0_b < 0.25,
        "expected BGR order (B={c0_b}, R={c2_r})"
    );

    kernels
        .nchw_to_rgba8(
            nchw_f16.ptr(),
            TensorDtype::Fp16,
            up_w,
            up_h,
            rgba_up.ptr(),
            up_w * 4,
            up_w,
            up_h,
            ChannelOrder::Bgr,
            stream.handle(),
        )
        .expect("nchw_f16_to_rgba8");
    stream.synchronize().expect("sync");
    let rgba_f16 = rgba_up.download_to_vec().expect("download f16 rgba");
    assert_rgba_near(&rgba_f16, up_w, 80, 80, tl, 3);
    assert_rgba_near(&rgba_f16, up_w, 1200, 80, tr, 3);
    assert_rgba_near(&rgba_f16, up_w, 80, 640, bl, 3);
    assert_rgba_near(&rgba_f16, up_w, 1200, 640, br, 3);

    println!(
        "[NV12] direct_rgba={direct_ms:.4}ms | nchw_f32(640x368)={f32_ms:.4}ms | nchw_f16(1280x720)={f16_ms:.4}ms"
    );

    // 4. Verify Bt709Full & Bt601Limited color conversion branches
    let full_w = 16u32;
    let full_h = 16u32;
    let mut full_nv12 = vec![128u8; (full_w * full_h * 3 / 2) as usize];
    full_nv12[..(full_w * full_h) as usize].fill(255); // full-range white Y=255, U=128, V=128
    let full_buf = ctx.alloc(full_nv12.len()).expect("alloc full");
    full_buf.upload_sync(&full_nv12).expect("upload full");
    let full_frame = DecodedGpuFrame {
        luma_ptr: full_buf.raw_ptr(),
        chroma_ptr: full_buf.raw_ptr() + (full_w * full_h) as u64,
        pitch: full_w as usize,
        width: full_w,
        height: full_h,
        format: PixelFormat::Nv12,
        pts_us: 0,
        duration_us: 0,
        color: ColorMatrix::Bt709Full,
    };
    let full_rgba = ctx.alloc((full_w * full_h * 4) as usize).expect("alloc full rgba");
    kernels
        .decoded_to_rgba8(
            &full_frame,
            full_rgba.ptr(),
            full_w * 4,
            full_w,
            full_h,
            stream.handle(),
        )
        .expect("bt709 full");
    stream.synchronize().expect("sync full");
    let full_out = full_rgba.download_to_vec().expect("dl full");
    assert_rgba_near(&full_out, full_w, 8, 8, (255, 255, 255), 0);

    // BT.601 Limited pure green (R=0, G=255, B=0 -> Y=145, U=54, V=34)
    let mut bt601_nv12 = vec![0u8; (full_w * full_h * 3 / 2) as usize];
    bt601_nv12[..(full_w * full_h) as usize].fill(145);
    for uv in bt601_nv12[(full_w * full_h) as usize..].chunks_exact_mut(2) {
        uv[0] = 54;
        uv[1] = 34;
    }
    full_buf.upload_sync(&bt601_nv12).expect("upload bt601");
    let bt601_frame = DecodedGpuFrame {
        color: ColorMatrix::Bt601Limited,
        ..full_frame
    };
    kernels
        .decoded_to_rgba8(
            &bt601_frame,
            full_rgba.ptr(),
            full_w * 4,
            full_w,
            full_h,
            stream.handle(),
        )
        .expect("bt601 limited");
    stream.synchronize().expect("sync bt601");
    let bt601_out = full_rgba.download_to_vec().expect("dl bt601");
    assert_rgba_near(&bt601_out, full_w, 8, 8, (0, 255, 0), 3);
}

#[test]
fn test_p016_conversion_f16_f32_and_rgba8() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");

    let w = 320u32;
    let h = 180u32;
    let pitch = 768usize; // padded stride > w * 2
    let tl = (230u8, 30u8, 40u8);
    let tr = (30u8, 225u8, 45u8);
    let bl = (35u8, 50u8, 230u8);
    let br = (255u8, 255u8, 255u8);
    let src = upload_p016_quadrants(&ctx, w, h, pitch, tl, tr, bl, br);

    let rgba_buf = ctx.alloc((w * h * 4) as usize).expect("alloc rgba");
    kernels
        .decoded_to_rgba8(&src.frame, rgba_buf.ptr(), w * 4, w, h, stream.handle())
        .expect("p016_to_rgba8");
    stream.synchronize().expect("sync");
    let rgba_direct = rgba_buf.download_to_vec().expect("download");
    assert_rgba_near(&rgba_direct, w, 30, 30, tl, 2);
    assert_rgba_near(&rgba_direct, w, 280, 30, tr, 2);
    assert_rgba_near(&rgba_direct, w, 30, 150, bl, 2);
    assert_rgba_near(&rgba_direct, w, 280, 150, br, 2);

    // P016 -> NCHW F16 (padded 320x192) -> RGBA8 (320x180)
    let pad_h = align_up(h, 16);
    let nchw_f16 = ctx
        .alloc(3 * w as usize * pad_h as usize * 2)
        .expect("alloc f16");
    kernels
        .decoded_to_nchw(
            &src.frame,
            nchw_f16.ptr(),
            TensorDtype::Fp16,
            w,
            pad_h,
            w,
            h,
            ChannelOrder::Rgb,
            stream.handle(),
        )
        .expect("p016_to_nchw_f16");
    kernels
        .nchw_to_rgba8(
            nchw_f16.ptr(),
            TensorDtype::Fp16,
            w,
            pad_h,
            rgba_buf.ptr(),
            w * 4,
            w,
            h,
            ChannelOrder::Rgb,
            stream.handle(),
        )
        .expect("nchw_f16_to_rgba8");
    stream.synchronize().expect("sync");
    let rgba_f16 = rgba_buf.download_to_vec().expect("download");
    assert_rgba_near(&rgba_f16, w, 30, 30, tl, 2);
    assert_rgba_near(&rgba_f16, w, 280, 30, tr, 2);
    assert_rgba_near(&rgba_f16, w, 30, 150, bl, 2);
    assert_rgba_near(&rgba_f16, w, 280, 150, br, 2);

    // P016 -> NCHW F32 (BGR, padded 320x192) -> RGBA8 (320x180)
    let nchw_f32 = ctx
        .alloc(3 * w as usize * pad_h as usize * 4)
        .expect("alloc f32");
    kernels
        .decoded_to_nchw(
            &src.frame,
            nchw_f32.ptr(),
            TensorDtype::Fp32,
            w,
            pad_h,
            w,
            h,
            ChannelOrder::Bgr,
            stream.handle(),
        )
        .expect("p016_to_nchw_f32");
    kernels
        .nchw_to_rgba8(
            nchw_f32.ptr(),
            TensorDtype::Fp32,
            w,
            pad_h,
            rgba_buf.ptr(),
            w * 4,
            w,
            h,
            ChannelOrder::Bgr,
            stream.handle(),
        )
        .expect("nchw_f32_to_rgba8");
    stream.synchronize().expect("sync f32");
    let rgba_f32 = rgba_buf.download_to_vec().expect("download f32");
    assert_rgba_near(&rgba_f32, w, 30, 30, tl, 2);
    assert_rgba_near(&rgba_f32, w, 280, 30, tr, 2);
    assert_rgba_near(&rgba_f32, w, 30, 150, bl, 2);
    assert_rgba_near(&rgba_f32, w, 280, 150, br, 2);
}

#[test]
fn test_compare_split_nchw_f16_and_f32_divider() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");

    let src_w = 320u32;
    let src_h = 180u32;
    let orig_color = (40u8, 80u8, 210u8);
    let orig = upload_nv12_quadrants(
        &ctx,
        src_w,
        src_h,
        src_w as usize,
        orig_color,
        orig_color,
        orig_color,
        orig_color,
    );

    let out_w = 640u32;
    let out_h = 360u32;
    let enh_color = (230u8, 120u8, 40u8);
    let plane_elems = (out_w * out_h) as usize;
    let mut f16_host = vec![0u16; 3 * plane_elems];
    let r_h = f32_to_f16_bits(enh_color.0 as f32 / 255.0);
    let g_h = f32_to_f16_bits(enh_color.1 as f32 / 255.0);
    let b_h = f32_to_f16_bits(enh_color.2 as f32 / 255.0);
    f16_host[0..plane_elems].fill(r_h);
    f16_host[plane_elems..2 * plane_elems].fill(g_h);
    f16_host[2 * plane_elems..3 * plane_elems].fill(b_h);

    let enh_f16 = ctx.alloc(f16_host.len() * 2).expect("alloc enh f16");
    enh_f16
        .upload_pod_async(&f16_host, stream.handle())
        .expect("upload enh f16");

    let rgba_buf = ctx.alloc((out_w * out_h * 4) as usize).expect("alloc rgba");
    kernels
        .compare_split_by_ratio(
            &orig.frame,
            enh_f16.ptr(),
            TensorDtype::Fp16,
            out_w,
            out_h,
            ChannelOrder::Rgb,
            rgba_buf.ptr(),
            out_w * 4,
            out_w,
            out_h,
            0.5,
            stream.handle(),
        )
        .expect("compare_split_f16");
    stream.synchronize().expect("sync");
    let out = rgba_buf.download_to_vec().expect("download");

    // Left = enhanced NCHW (F16) [0..320), right = original decoded NV12 [320..640)
    // (CSS <CompareDivider /> draws the crisp UI divider without baking a blurry scaled GPU bar)
    assert_rgba_near(&out, out_w, 100, 180, enh_color, 2);
    assert_rgba_near(&out, out_w, 319, 180, enh_color, 2);
    assert_rgba_near(&out, out_w, 320, 180, orig_color, 2);
    assert_rgba_near(&out, out_w, 500, 180, orig_color, 2);

    // Also verify F32 compare_split path
    let mut f32_host = vec![0.0f32; 3 * plane_elems];
    f32_host[0..plane_elems].fill(enh_color.0 as f32 / 255.0);
    f32_host[plane_elems..2 * plane_elems].fill(enh_color.1 as f32 / 255.0);
    f32_host[2 * plane_elems..3 * plane_elems].fill(enh_color.2 as f32 / 255.0);
    let enh_f32 = ctx.alloc(f32_host.len() * 4).expect("alloc enh f32");
    enh_f32
        .upload_pod_async(&f32_host, stream.handle())
        .expect("upload enh f32");
    kernels
        .compare_split_by_ratio(
            &orig.frame,
            enh_f32.ptr(),
            TensorDtype::Fp32,
            out_w,
            out_h,
            ChannelOrder::Rgb,
            rgba_buf.ptr(),
            out_w * 4,
            out_w,
            out_h,
            0.5,
            stream.handle(),
        )
        .expect("compare_split_f32");
    stream.synchronize().expect("sync f32");
    let out_f32 = rgba_buf.download_to_vec().expect("download f32");
    assert_rgba_near(&out_f32, out_w, 100, 180, enh_color, 2);
    assert_rgba_near(&out_f32, out_w, 319, 180, enh_color, 2);
    assert_rgba_near(&out_f32, out_w, 320, 180, orig_color, 2);
    assert_rgba_near(&out_f32, out_w, 500, 180, orig_color, 2);

    // Also verify P016 original with compare_split F16
    let orig_p016 = upload_p016_quadrants(
        &ctx,
        src_w,
        src_h,
        src_w as usize * 2,
        orig_color,
        orig_color,
        orig_color,
        orig_color,
    );
    kernels
        .compare_split_by_ratio(
            &orig_p016.frame,
            enh_f16.ptr(),
            TensorDtype::Fp16,
            out_w,
            out_h,
            ChannelOrder::Rgb,
            rgba_buf.ptr(),
            out_w * 4,
            out_w,
            out_h,
            0.5,
            stream.handle(),
        )
        .expect("compare_split_p016_f16");
    stream.synchronize().expect("sync p016");
    let out_p016 = rgba_buf.download_to_vec().expect("download p016");
    assert_rgba_near(&out_p016, out_w, 100, 180, enh_color, 2);
    assert_rgba_near(&out_p016, out_w, 319, 180, enh_color, 2);
    assert_rgba_near(&out_p016, out_w, 320, 180, orig_color, 2);
    assert_rgba_near(&out_p016, out_w, 500, 180, orig_color, 2);
}

#[test]
fn test_cuda_anime_sharpen_2x_rgba8() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");
    let timer = CudaTimer::new(&ctx).expect("timer");

    // 960x540 -> 1920x1080 anime cel scene with crisp dark ink vertical line at x = 480..484
    let w = 960u32;
    let h = 540u32;
    let pitch = w as usize;
    let y_bytes = pitch * h as usize;
    let uv_bytes = pitch * (h as usize / 2);
    let mut host = vec![128u8; y_bytes + uv_bytes];
    for y in 0..h as usize {
        for x in 0..w as usize {
            host[y * pitch + x] = if (480..=483).contains(&x) { 20 } else { 220 };
        }
    }
    let nv12_buf = ctx.alloc(host.len()).expect("alloc nv12");
    nv12_buf.upload_sync(&host).expect("upload");
    let frame = DecodedGpuFrame {
        luma_ptr: nv12_buf.raw_ptr(),
        chroma_ptr: nv12_buf.raw_ptr() + y_bytes as u64,
        pitch,
        width: w,
        height: h,
        format: PixelFormat::Nv12,
        pts_us: 0,
        duration_us: 41667,
        color: ColorMatrix::Bt709Limited,
    };

    let out_w = w * 2;
    let out_h = h * 2;
    let rgba_buf = ctx.alloc((out_w * out_h * 4) as usize).expect("alloc 1080p");
    // Warmup
    kernels
        .anime_sharpen_2x_rgba8(
            &frame,
            rgba_buf.ptr(),
            out_w * 4,
            out_w,
            out_h,
            AnimeSharpenConfig::default(),
            stream.handle(),
        )
        .expect("warmup");
    stream.synchronize().expect("sync");

    let (_, sharpen_ms) = timer
        .measure(stream.handle(), || {
            kernels.anime_sharpen_2x_rgba8(
                &frame,
                rgba_buf.ptr(),
                out_w * 4,
                out_w,
                out_h,
                AnimeSharpenConfig::default(),
                stream.handle(),
            )
        })
        .expect("anime_sharpen_2x_rgba8");
    println!("[AnimeSharpen2x] 960x540 -> 1920x1080 elapsed: {sharpen_ms:.4} ms");

    let out = rgba_buf.download_to_vec().expect("download");
    // Flat background pixel stays neutral bright (~237 from Y=220 limited)
    let bg_idx = ((540 * out_w + 200) * 4) as usize;
    assert!(out[bg_idx] > 225, "flat cel background must remain bright");
    // Dark anime line center (x = 481*2 = 962) stays very dark
    let line_idx = ((540 * out_w + 963) * 4) as usize;
    assert!(
        out[line_idx] < 20,
        "dark ink line must stay crisp and dark, got {}",
        out[line_idx]
    );

    // Verify P016 path for anime_sharpen_2x_rgba8
    let p016_w = 320u32;
    let p016_h = 180u32;
    let p016_src = upload_p016_quadrants(
        &ctx,
        p016_w,
        p016_h,
        p016_w as usize * 2,
        (220, 220, 220),
        (30, 30, 30),
        (220, 220, 220),
        (30, 30, 30),
    );
    let p016_out_w = p016_w * 2;
    let p016_out_h = p016_h * 2;
    let p016_rgba = ctx
        .alloc((p016_out_w * p016_out_h * 4) as usize)
        .expect("alloc p016 sharpen");
    kernels
        .anime_sharpen_2x_rgba8(
            &p016_src.frame,
            p016_rgba.ptr(),
            p016_out_w * 4,
            p016_out_w,
            p016_out_h,
            AnimeSharpenConfig::default(),
            stream.handle(),
        )
        .expect("p016 sharpen 2x");
    stream.synchronize().expect("sync p016 sharpen");
    let p016_out = p016_rgba.download_to_vec().expect("download p016 sharpen");
    assert_rgba_near(&p016_out, p016_out_w, 80, 180, (220, 220, 220), 2);
    assert_rgba_near(&p016_out, p016_out_w, 560, 180, (30, 30, 30), 2);
}

#[test]
fn test_gpu_frame_diff_reduce_duplicate_and_scene_cut() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");
    let timer = CudaTimer::new(&ctx).expect("timer");

    let num_elements = 3u32 * 1920 * 1080; // 1080p NCHW tensor
    let buf_a = ctx.alloc(num_elements as usize * 2).expect("alloc a");
    let buf_b = ctx.alloc(num_elements as usize * 2).expect("alloc b");
    let scratch = ctx.alloc(16).expect("alloc scratch");

    let mut host_a = vec![f32_to_f16_bits(0.2); num_elements as usize];
    // Duplicate frame
    buf_a
        .upload_pod_async(&host_a, stream.handle())
        .expect("upload a");
    buf_b
        .upload_pod_async(&host_a, stream.handle())
        .expect("upload b");
    stream.synchronize().expect("sync");

    // Warmup + measure pure async kernel latency (excluding host DtoH sync overhead)
    kernels
        .frame_diff_reduce_async(
            buf_a.ptr(),
            buf_b.ptr(),
            num_elements,
            TensorDtype::Fp16,
            &scratch,
            stream.handle(),
        )
        .expect("warmup");
    stream.synchronize().expect("sync");

    let (_, pure_kernel_ms) = timer
        .measure(stream.handle(), || {
            kernels.frame_diff_reduce_async(
                buf_a.ptr(),
                buf_b.ptr(),
                num_elements,
                TensorDtype::Fp16,
                &scratch,
                stream.handle(),
            )
        })
        .expect("pure kernel timed");

    let (dup_stats, dup_ms) = timer
        .measure(stream.handle(), || {
            kernels.compute_frame_diff(
                buf_a.ptr(),
                buf_b.ptr(),
                num_elements,
                TensorDtype::Fp16,
                &scratch,
                FrameDiffThresholds::default(),
                stream.handle(),
            )
        })
        .expect("dup diff");
    println!("[FrameDiff 1080p F16] pure_async_reduce={pure_kernel_ms:.4}ms");
    assert_eq!(dup_stats.max_diff, 0);
    assert_eq!(dup_stats.mean_diff, 0.0);
    assert!(dup_stats.is_duplicate);
    assert!(!dup_stats.is_scene_cut);

    // Scene cut frame: 0.2 -> 0.9
    host_a.fill(f32_to_f16_bits(0.9));
    buf_b
        .upload_pod_async(&host_a, stream.handle())
        .expect("upload scene cut");
    let (cut_stats, cut_ms) = timer
        .measure(stream.handle(), || {
            kernels.compute_frame_diff(
                buf_a.ptr(),
                buf_b.ptr(),
                num_elements,
                TensorDtype::Fp16,
                &scratch,
                FrameDiffThresholds::default(),
                stream.handle(),
            )
        })
        .expect("scene cut diff");
    println!(
        "[FrameDiff 1080p F16] dup={dup_ms:.4}ms | cut={cut_ms:.4}ms | max_diff={} mean_diff={:.2}",
        cut_stats.max_diff, cut_stats.mean_diff
    );
    assert!(cut_stats.max_diff >= 170);
    assert!(cut_stats.mean_diff >= 170.0);
    assert!(!cut_stats.is_duplicate);
    assert!(cut_stats.is_scene_cut);

    // Also verify F32 normal-motion frame (neither duplicate nor scene cut)
    let f32_a = ctx.alloc(num_elements as usize * 4).expect("alloc f32 a");
    let f32_b = ctx.alloc(num_elements as usize * 4).expect("alloc f32 b");
    let mut host_f32 = vec![0.25f32; num_elements as usize];
    f32_a
        .upload_pod_async(&host_f32, stream.handle())
        .expect("upload f32 a");
    // Change 10% of elements by +0.20 (~51/255): mean_diff ~ 5.1, max_diff ~ 51
    for v in &mut host_f32[..num_elements as usize / 10] {
        *v = 0.45f32;
    }
    f32_b
        .upload_pod_async(&host_f32, stream.handle())
        .expect("upload f32 b");
    let (motion_stats, motion_ms) = timer
        .measure(stream.handle(), || {
            kernels.compute_frame_diff(
                f32_a.ptr(),
                f32_b.ptr(),
                num_elements,
                TensorDtype::Fp32,
                &scratch,
                FrameDiffThresholds::default(),
                stream.handle(),
            )
        })
        .expect("motion diff");
    println!(
        "[FrameDiff 1080p F32] motion={motion_ms:.4}ms | max_diff={} mean_diff={:.2}",
        motion_stats.max_diff, motion_stats.mean_diff
    );
    assert!((49..=53).contains(&motion_stats.max_diff));
    assert!(!motion_stats.is_duplicate);
    assert!(!motion_stats.is_scene_cut);
}

#[test]
fn test_nchw_resize_sharpen_and_blend_lerp() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");

    let tw = 64u32;
    let th = 48u32;
    let cw = 60u32;
    let ch = 40u32;
    let elems = (3 * tw * th) as usize;

    let mut host_a = vec![0.0f32; elems];
    let mut host_b = vec![0.0f32; elems];
    let plane = (tw * th) as usize;
    for y in 0..th as usize {
        for x in 0..tw as usize {
            let idx = y * tw as usize + x;
            // Tensor A = (0.2, 0.4, 0.6), Tensor B = (0.8, 0.4, 0.0)
            host_a[idx] = 0.2;
            host_a[plane + idx] = 0.4;
            host_a[2 * plane + idx] = 0.6;
            host_b[idx] = 0.8;
            host_b[plane + idx] = 0.4;
            host_b[2 * plane + idx] = 0.0;
        }
    }

    let buf_a = ctx.alloc(elems * 4).expect("alloc a");
    let buf_b = ctx.alloc(elems * 4).expect("alloc b");
    let buf_blend = ctx.alloc(elems * 4).expect("alloc blend");
    buf_a.upload_pod_async(&host_a, stream.handle()).expect("up a");
    buf_b.upload_pod_async(&host_b, stream.handle()).expect("up b");

    // alpha = 1/3 -> R=0.4, G=0.4, B=0.4
    kernels
        .nchw_blend_lerp(
            buf_a.ptr(),
            buf_b.ptr(),
            buf_blend.ptr(),
            elems as u32,
            TensorDtype::Fp32,
            1.0 / 3.0,
            stream.handle(),
        )
        .expect("nchw_blend_lerp");

    // Upscale 60x40 content -> 180x120 (3x) with sharpen -> RGBA8
    let out_w = 180u32;
    let out_h = 120u32;
    let rgba = ctx.alloc((out_w * out_h * 4) as usize).expect("alloc rgba");
    kernels
        .nchw_resize_sharpen_to_rgba8(
            buf_blend.ptr(),
            TensorDtype::Fp32,
            tw,
            th,
            cw,
            ch,
            ChannelOrder::Rgb,
            rgba.ptr(),
            out_w * 4,
            out_w,
            out_h,
            AnimeSharpenConfig {
                sharpen_strength: 0.35,
                line_darken: 0.12,
            },
            stream.handle(),
        )
        .expect("nchw_resize_sharpen_to_rgba8");
    stream.synchronize().expect("sync");

    let out = rgba.download_to_vec().expect("download rgba");
    // 0.4 * 255 = 102
    assert_rgba_near(&out, out_w, 90, 60, (102, 102, 102), 3);

    // Real SR tensors are padded. Poison the border and exercise partial
    // blocks, reversed color order and a pitched destination on all fast paths.
    let (cw, ch) = (54u32, 42u32);
    for y in 0..th {
        for x in 0..tw {
            if x >= cw || y >= ch {
                for c in 0..3 {
                    host_a[c * plane + (y * tw + x) as usize] = 1.0;
                }
            }
        }
    }
    buf_a.upload_pod_async(&host_a, stream.handle()).unwrap();
    for (w, h) in [(cw, ch), (36, 28), (27, 21)] {
        let pitch = (w + 5) * 4;
        kernels.nchw_resize_sharpen_to_rgba8(
            buf_a.ptr(), TensorDtype::Fp32, tw, th, cw, ch, ChannelOrder::Bgr,
            rgba.ptr(), pitch, w, h,
            AnimeSharpenConfig { sharpen_strength: 0.35, line_darken: 0.12 },
            stream.handle(),
        ).unwrap();
        stream.synchronize().unwrap();
        let pixels = rgba.download_to_vec().unwrap();
        for y in 0..h {
            for x in 0..w {
                assert_rgba_near(&pixels, pitch / 4, x, y, (153, 102, 51), 1);
            }
        }
    }
}

fn pq_oetf(nits: f64) -> f64 {
    let l = (nits / 10_000.0).clamp(0.0, 1.0);
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 32.0;
    let c1 = 3424.0 / 4096.0;
    let c2 = 2413.0 / 128.0;
    let c3 = 2392.0 / 128.0;
    let lm1 = l.powf(m1);
    ((c1 + c2 * lm1) / (1.0 + c3 * lm1)).powf(m2)
}

#[test]
fn test_hdr_bt2020_pq_hlg_tonemap_and_gamut() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");

    // 100-nit grey (neutral D65) + 1000-nit bright specular grey in BT.2020 PQ limited-range P016.
    let w = 64u32;
    let h = 32u32;
    let pitch = 128usize; // >= 64 * 2 bytes
    let y_bytes = pitch * h as usize;
    let uv_bytes = pitch * (h as usize / 2);
    let mut p016_host = vec![0u8; y_bytes + uv_bytes];

    let pq_100 = pq_oetf(100.0);
    let pq_1000 = pq_oetf(1000.0);
    let y10_100 = (pq_100 * 876.0 + 64.0).round() as u16;
    let y10_1000 = (pq_1000 * 876.0 + 64.0).round() as u16;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let val16 = if x < (w as usize / 2) {
                y10_100 << 6
            } else {
                y10_1000 << 6
            };
            let off = y * pitch + x * 2;
            p016_host[off..off + 2].copy_from_slice(&val16.to_le_bytes());
        }
    }
    let neutral_uv16 = (512u16) << 6;
    for cy in 0..(h as usize / 2) {
        for cx in 0..(w as usize / 2) {
            let off = y_bytes + cy * pitch + cx * 2 * 2;
            p016_host[off..off + 2].copy_from_slice(&neutral_uv16.to_le_bytes());
            p016_host[off + 2..off + 4].copy_from_slice(&neutral_uv16.to_le_bytes());
        }
    }

    let p016_buf = ctx.alloc(p016_host.len()).expect("alloc p016");
    p016_buf.upload_pod_async(&p016_host, stream.handle()).expect("upload p016");
    let frame = DecodedGpuFrame {
        luma_ptr: p016_buf.raw_ptr(),
        chroma_ptr: p016_buf.raw_ptr() + y_bytes as u64,
        pitch,
        width: w,
        height: h,
        format: PixelFormat::P016,
        pts_us: 0,
        duration_us: 41667,
        color: ColorMatrix::Bt2020PqLimited,
    };

    let rgba_buf = ctx.alloc((w * h * 4) as usize).expect("alloc rgba");
    kernels
        .decoded_to_rgba8(&frame, rgba_buf.ptr(), w * 4, w, h, stream.handle())
        .expect("p016_to_rgba8 pq");
    stream.synchronize().expect("sync pq");
    let pq_out = rgba_buf.download_to_vec().expect("download pq");

    // Left 100-nit patch should tone-map near 186-192 (natural midtone) and keep neutral gray;
    // Right 1000-nit patch should be strictly brighter without hard black/green/red distortion.
    let left_px = &pq_out[((16 * w + 10) * 4) as usize..((16 * w + 10) * 4 + 4) as usize];
    let right_px = &pq_out[((16 * w + 48) * 4) as usize..((16 * w + 48) * 4 + 4) as usize];
    assert!(left_px[0] > 165 && left_px[0] < 215, "100-nit PQ mapped too dark/bright: {left_px:?}");
    assert!((left_px[0] as i32 - left_px[1] as i32).abs() <= 2);
    assert!((left_px[1] as i32 - left_px[2] as i32).abs() <= 2);
    assert!(right_px[0] > left_px[0] + 40, "1000-nit highlight check failed: {right_px:?}");

    // Also confirm HLG conversion executes cleanly and maps 75% HLG reference white cleanly.
    let y10_hlg75 = (0.75f64 * 876.0 + 64.0).round() as u16;
    let mut hlg_host = vec![0u8; y_bytes + uv_bytes];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let val16 = y10_hlg75 << 6;
            let off = y * pitch + x * 2;
            hlg_host[off..off + 2].copy_from_slice(&val16.to_le_bytes());
        }
    }
    hlg_host[y_bytes..].copy_from_slice(&p016_host[y_bytes..]);
    p016_buf.upload_pod_async(&hlg_host, stream.handle()).expect("upload hlg");
    let hlg_frame = DecodedGpuFrame {
        color: ColorMatrix::Bt2020HlgLimited,
        ..frame
    };
    kernels
        .decoded_to_rgba8(&hlg_frame, rgba_buf.ptr(), w * 4, w, h, stream.handle())
        .expect("p016_to_rgba8 hlg");
    stream.synchronize().expect("sync hlg");
    let hlg_out = rgba_buf.download_to_vec().expect("download hlg");
    let hlg_px = &hlg_out[((16 * w + 20) * 4) as usize..((16 * w + 20) * 4 + 4) as usize];
    assert!(hlg_px[0] > 210 && hlg_px[0] < 245, "HLG 75% reference white unexpected: {hlg_px:?}");
}

#[test]
fn test_odd_dims_and_antialias_downscale() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");

    // 1. Odd-dimension NV12 -> NCHW F16 & anime_sharpen_2x_rgba8
    let odd_w = 127u32;
    let odd_h = 73u32;
    let pitch = 256usize;
    let uv_h = odd_h.div_ceil(2) as usize;
    let y_bytes = pitch * odd_h as usize;
    let mut nv12_host = vec![0u8; y_bytes + pitch * uv_h];
    let (yv, uv, vv) = rgb_to_bt709_limited_u8(60, 180, 120);
    for r in 0..odd_h as usize {
        nv12_host[r * pitch..r * pitch + odd_w as usize].fill(yv);
    }
    let uv_cols = odd_w.div_ceil(2) as usize;
    for r in 0..uv_h {
        let base = y_bytes + r * pitch;
        for c in 0..uv_cols {
            nv12_host[base + c * 2] = uv;
            nv12_host[base + c * 2 + 1] = vv;
        }
    }
    let nv12_buf = ctx.alloc(nv12_host.len()).expect("alloc odd nv12");
    nv12_buf.upload_pod_async(&nv12_host, stream.handle()).expect("up odd");
    let odd_frame = DecodedGpuFrame {
        luma_ptr: nv12_buf.raw_ptr(),
        chroma_ptr: nv12_buf.raw_ptr() + y_bytes as u64,
        pitch,
        width: odd_w,
        height: odd_h,
        format: PixelFormat::Nv12,
        pts_us: 0,
        duration_us: 33333,
        color: ColorMatrix::Bt709Limited,
    };

    let sharp_w = odd_w * 2;
    let sharp_h = odd_h * 2;
    let sharp_rgba = ctx.alloc((sharp_w * sharp_h * 4) as usize).expect("alloc sharp");
    kernels
        .anime_sharpen_2x_rgba8(
            &odd_frame,
            sharp_rgba.ptr(),
            sharp_w * 4,
            sharp_w,
            sharp_h,
            AnimeSharpenConfig::default(),
            stream.handle(),
        )
        .expect("odd anime_sharpen_2x");
    stream.synchronize().expect("sync odd");
    let sharp_out = sharp_rgba.download_to_vec().expect("dl sharp");
    assert_rgba_near(&sharp_out, sharp_w, sharp_w - 2, sharp_h - 2, (60, 180, 120), 4);

    // 2. Anti-aliased downscaling (4x box/bilinear area downscale on checkerboard NCHW -> RGBA8):
    // Point sampling would give pure 0 or pure 255 depending on phase; anti-aliased downscaling gives ~128 gray!
    let hi_w = 128u32;
    let hi_h = 128u32;
    let lo_w = 32u32;
    let lo_h = 32u32;
    let hi_plane = (hi_w * hi_h) as usize;
    let mut checker = vec![0.0f32; hi_plane * 3];
    for y in 0..hi_h as usize {
        for x in 0..hi_w as usize {
            let v = if ((x + y) & 1) == 0 { 1.0f32 } else { 0.0f32 };
            let i = y * hi_w as usize + x;
            checker[i] = v;
            checker[hi_plane + i] = v;
            checker[2 * hi_plane + i] = v;
        }
    }
    let checker_buf = ctx.alloc(checker.len() * 4).expect("alloc checker");
    checker_buf.upload_pod_async(&checker, stream.handle()).expect("up checker");
    let down_rgba = ctx.alloc((lo_w * lo_h * 4) as usize).expect("alloc down");
    kernels
        .nchw_resize_sharpen_to_rgba8(
            checker_buf.ptr(),
            TensorDtype::Fp32,
            hi_w,
            hi_h,
            hi_w,
            hi_h,
            ChannelOrder::Rgb,
            down_rgba.ptr(),
            lo_w * 4,
            lo_w,
            lo_h,
            AnimeSharpenConfig::default(),
            stream.handle(),
        )
        .expect("downscale nchw");
    stream.synchronize().expect("sync downscale");
    let down_out = down_rgba.download_to_vec().expect("dl down");
    assert_rgba_near(&down_out, lo_w, 16, 16, (128, 128, 128), 8);
}

#[test]
fn test_primary_ctx_blocking_sync_and_timer_controls() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary");
    let flags = ctx.flags().expect("cuCtxGetFlags");
    assert_eq!(
        flags & CU_CTX_SCHED_MASK,
        CU_CTX_SCHED_BLOCKING_SYNC,
        "expected blocking sync flag (0x04), got {flags:#x}"
    );
    assert!(ctx.is_blocking_sync().expect("is_blocking_sync"));

    let (state_flags, active) =
        CudaContext::primary_ctx_state(ctx.device()).expect("primary_ctx_state");
    assert!(active, "primary context should be active");
    assert_eq!(
        state_flags & CU_CTX_SCHED_MASK,
        CU_CTX_SCHED_BLOCKING_SYNC,
        "expected primary state blocking sync flag, got {state_flags:#x}"
    );

    // Retaining again while active should succeed gracefully and preserve blocking sync.
    let ctx2 = CudaContext::retain_primary(0).expect("re-retain active primary ctx");
    assert!(ctx2.is_blocking_sync().expect("re-retain blocking sync"));

    let stream = ctx.create_stream().expect("create stream");
    let mut buf = ctx.alloc(4096).expect("alloc 4KB");
    assert_eq!(buf.size_bytes(), 4096);

    let timer = ctx.create_timer().expect("create blocking-sync timer");
    timer.record_start(stream.handle()).expect("start");
    buf.memset_u8_async(0x5a, stream.handle()).expect("memset");
    timer.record_stop(stream.handle()).expect("stop");

    // Before sync, elapsed may return None or Some after implicit wait; after sync it is Some.
    stream.synchronize().expect("sync stream");
    let elapsed = timer
        .try_elapsed_ms()
        .expect("try_elapsed_ms")
        .expect("completed event must yield elapsed ms");
    assert!(elapsed >= 0.0);
    assert!(timer.elapsed_ms().expect("elapsed_ms") >= 0.0);

    buf.release();
    assert_eq!(buf.size_bytes(), 0);
    assert!(buf.is_empty());
}

fn build_synthetic_anime_nv12(ctx: &CudaContext, stream: &cuda_core::CudaStream, w: u32, h: u32) -> TestNv12Frame {
    let pitch = align_up(w, 256) as usize;
    let y_bytes = pitch * h as usize;
    let uv_bytes = pitch * (h as usize / 2);
    let mut host = vec![0u8; y_bytes + uv_bytes];

    // Anime cel frame: bright blue sky top-left, warm skin/peach bottom-right,
    // crisp 2px dark charcoal diagonal/vertical ink strokes + 1px ringing spike at (w/4, h/4).
    let pixel_rgb = |x: u32, y: u32| -> (u8, u8, u8) {
        let on_line = (x >= w / 2 - 1 && x <= w / 2)
            || (y >= h / 2 - 1 && y <= h / 2)
            || (x as i32 - y as i32).abs() <= 1;
        if on_line {
            (22, 20, 26)
        } else if x == w / 4 && y == h / 4 {
            // Isolated 1px ringing/compression spike inside flat sky region
            (250, 250, 252)
        } else if x < w / 2 && y < h / 2 {
            (88, 168, 232)
        } else if x >= w / 2 && y < h / 2 {
            (236, 184, 152)
        } else if x < w / 2 {
            (116, 204, 132)
        } else {
            (218, 108, 134)
        }
    };

    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = pixel_rgb(x, y);
            let (yv, _, _) = rgb_to_bt709_limited_u8(r, g, b);
            host[y as usize * pitch + x as usize] = yv;
        }
    }
    for cy in 0..(h / 2) {
        for cx in 0..(w / 2) {
            let (r, g, b) = pixel_rgb(cx * 2, cy * 2);
            let (_, uv, vv) = rgb_to_bt709_limited_u8(r, g, b);
            let off = y_bytes + cy as usize * pitch + cx as usize * 2;
            host[off] = uv;
            host[off + 1] = vv;
        }
    }

    let buf = ctx.alloc(host.len()).expect("alloc synth nv12");
    buf.upload_pod_async(&host, stream.handle()).expect("upload synth nv12");
    let luma_ptr = buf.raw_ptr();
    let chroma_ptr = luma_ptr + y_bytes as u64;
    TestNv12Frame {
        _buf: buf,
        frame: DecodedGpuFrame {
            luma_ptr,
            chroma_ptr,
            pitch,
            width: w,
            height: h,
            format: PixelFormat::Nv12,
            pts_us: 0,
            duration_us: 41667,
            color: ColorMatrix::Bt709Limited,
        },
    }
}

#[test]
fn test_anime4k_modes_decoded_and_nchw_pipeline() {
    let ctx = CudaContext::retain_primary(0).expect("retain");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("stream");
    let mut workspace = Anime4kWorkspace::new(&ctx).expect("workspace");

    let src_w = 320u32;
    let src_h = 180u32;
    let out_w = 640u32;
    let out_h = 360u32;
    let out_pitch = out_w * 4;

    let frame = build_synthetic_anime_nv12(&ctx, &stream, src_w, src_h);
    let dst_buf = ctx.alloc((out_pitch * out_h) as usize).expect("alloc dst");
    let orig_buf = ctx.alloc((out_pitch * out_h) as usize).expect("alloc orig");

    kernels
        .decoded_to_rgba8(&frame.frame, orig_buf.ptr(), out_pitch, out_w, out_h, stream.handle())
        .expect("baseline decoded_to_rgba8");

    let mut outputs: Vec<(SrMode, SrQuality, Vec<u8>)> = Vec::new();
    for quality in [SrQuality::Fast, SrQuality::Balanced, SrQuality::Quality, SrQuality::Ultra] {
        for mode in [
            SrMode::A,
            SrMode::B,
            SrMode::C,
            SrMode::Aa,
            SrMode::Bb,
            SrMode::Ca,
        ] {
            let cfg = Anime4kConfig::from_enhance(quality, mode);
            kernels
                .anime4k_decoded_to_rgba8(
                    &frame.frame,
                    dst_buf.ptr(),
                    out_pitch,
                    out_w,
                    out_h,
                    cfg,
                    &mut workspace,
                    stream.handle(),
                )
                .unwrap_or_else(|e| panic!("anime4k {:?} {:?} failed: {e}", quality, mode));
            stream.synchronize().expect("sync a4k");
            let img = dst_buf.download_to_vec().expect("dl a4k");
            assert_eq!(img.len(), (out_pitch * out_h) as usize);
            // Verify opaque alpha and preserved sky cel color away from diagonal/cross lines and (w/4,h/4) spike
            assert_rgba_near(&img, out_w, 24, 72, (88, 168, 232), 6);
            // Verify dark ink line stays dark on 2x line center
            let line_idx = (((out_h / 2) * out_w + (out_w / 4)) * 4) as usize;
            let line_luma = (img[line_idx] as u32 + img[line_idx + 1] as u32 + img[line_idx + 2] as u32) / 3;
            assert!(
                line_luma < 45,
                "dark ink line must stay crisp/dark in {:?}/{:?}, got luma={line_luma}",
                quality,
                mode
            );
            // Verify isolated 1px ringing spike at (src_w/4, src_h/4) -> (out_w/4, out_h/4) is damped!
            let spike_idx = (((out_h / 4) * out_w + (out_w / 4)) * 4) as usize;
            assert!(
                img[spike_idx] < 245,
                "ClampHighlights must damp isolated 1px overshoot spike, got r={}",
                img[spike_idx]
            );
            outputs.push((mode, quality, img));
        }
    }

    assert!(workspace.vram_bytes() > 0);

    // Check mode differentiation within Balanced and Quality
    let find_img = |q: SrQuality, m: SrMode| -> &[u8] {
        &outputs
            .iter()
            .find(|(om, oq, _)| *oq == q && *om == m)
            .expect("missing mode")
            .2
    };
    let count_diff = |a: &[u8], b: &[u8]| -> usize {
        a.iter().zip(b.iter()).filter(|(x, y)| x != y).count()
    };
    for q in [SrQuality::Fast, SrQuality::Balanced, SrQuality::Quality, SrQuality::Ultra] {
        let a = find_img(q, SrMode::A);
        let b = find_img(q, SrMode::B);
        let c = find_img(q, SrMode::C);
        let aa = find_img(q, SrMode::Aa);
        let bb = find_img(q, SrMode::Bb);
        let ca = find_img(q, SrMode::Ca);
        assert!(count_diff(a, b) > 1000, "{q:?}: Mode A vs B must differ");
        assert!(count_diff(b, c) > 1000, "{q:?}: Mode B vs C must differ");
        assert!(count_diff(a, aa) > 1000, "{q:?}: Mode A vs A+A must differ");
        assert!(count_diff(b, bb) > 1000, "{q:?}: Mode B vs B+B must differ");
        assert!(count_diff(c, ca) > 1000, "{q:?}: Mode C vs C+A must differ");
    }

    // Non-2x arbitrary scale (e.g. 320x180 -> 480x270 1.5x and 320x180 -> 160x90 0.5x SSAA)
    for (ow, oh) in [(480u32, 270u32), (160u32, 90u32)] {
        let b = ctx.alloc((ow * oh * 4) as usize).expect("alloc arb");
        kernels
            .anime4k_decoded_to_rgba8(
                &frame.frame,
                b.ptr(),
                ow * 4,
                ow,
                oh,
                Anime4kConfig::from_enhance(SrQuality::Balanced, SrMode::Ca),
                &mut workspace,
                stream.handle(),
            )
            .expect("arbitrary scale anime4k");
        stream.synchronize().expect("sync arb");
        let img = b.download_to_vec().expect("dl arb");
        assert_rgba_near(&img, ow, 8, 24, (88, 168, 232), 10);
    }

    // NCHW Fp16 BGR padded tensor -> anime4k_nchw_to_rgba8
    let tensor_w = align_up(src_w, 16);
    let tensor_h = align_up(src_h, 16);
    let nchw_buf = ctx
        .alloc((tensor_w * tensor_h * 3 * 2) as usize)
        .expect("alloc nchw f16");
    kernels
        .decoded_to_nchw(
            &frame.frame,
            nchw_buf.ptr(),
            TensorDtype::Fp16,
            tensor_w,
            tensor_h,
            src_w,
            src_h,
            ChannelOrder::Bgr,
            stream.handle(),
        )
        .expect("decoded_to_nchw f16");
    kernels
        .anime4k_nchw_to_rgba8(
            nchw_buf.ptr(),
            TensorDtype::Fp16,
            tensor_w,
            tensor_h,
            src_w,
            src_h,
            ChannelOrder::Bgr,
            dst_buf.ptr(),
            out_pitch,
            out_w,
            out_h,
            Anime4kConfig::from_enhance(SrQuality::Balanced, SrMode::A),
            &mut workspace,
            stream.handle(),
        )
        .expect("anime4k_nchw_to_rgba8");
    stream.synchronize().expect("sync nchw a4k");
    let nchw_img = dst_buf.download_to_vec().expect("dl nchw a4k");
    assert_rgba_near(&nchw_img, out_w, 24, 72, (88, 168, 232), 8);

    // Split comparison kernels (compare_split_rgba8_by_ratio + compare_overlay_decoded_to_rgba8)
    let orig_img = orig_buf.download_to_vec().expect("dl orig");
    let split_x = out_w / 2;
    let left_off = ((20 * out_w + (split_x - 1)) * 4) as usize;
    let right_off = ((20 * out_w + split_x) * 4) as usize;
    kernels
        .compare_split_rgba8_by_ratio(
            orig_buf.ptr(),
            dst_buf.ptr(),
            out_pitch,
            out_w,
            out_h,
            0.5,
            stream.handle(),
        )
        .expect("compare_split_rgba8_by_ratio");
    stream.synchronize().expect("sync split rgba8");
    let split_img = dst_buf.download_to_vec().expect("dl split rgba8");
    assert_eq!(
        &split_img[left_off..left_off + 4],
        &nchw_img[left_off..left_off + 4]
    );
    assert_eq!(
        &split_img[right_off..right_off + 4],
        &orig_img[right_off..right_off + 4]
    );

    // Re-populate dst_buf with nchw_img before testing in-place compare_overlay_decoded_to_rgba8
    dst_buf.upload_sync(&nchw_img).expect("restore dst_buf");
    kernels
        .compare_overlay_decoded_to_rgba8(
            &frame.frame,
            dst_buf.ptr(),
            out_pitch,
            out_w,
            out_h,
            split_x,
            stream.handle(),
        )
        .expect("compare_overlay_decoded_to_rgba8");
    stream.synchronize().expect("sync overlay split");
    let ov_img = dst_buf.download_to_vec().expect("dl overlay split");
    assert_eq!(
        &ov_img[left_off..left_off + 4],
        &nchw_img[left_off..left_off + 4]
    );
    assert_rgba_near(
        &ov_img,
        out_w,
        split_x,
        20,
        (
            orig_img[right_off],
            orig_img[right_off + 1],
            orig_img[right_off + 2],
        ),
        2,
    );
    assert_rgba_near(&ov_img, out_w, out_w - 20, 20, (236, 184, 152), 6);

    workspace.release();
    assert_eq!(workspace.vram_bytes(), 0);
}

#[test]
fn test_benchmark_1080p_to_2k_4k_kernels() {
    let ctx = CudaContext::retain_primary(0).expect("retain");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile");
    let stream = ctx.create_stream().expect("stream");
    let timer = ctx.create_timer().expect("timer");
    let mut workspace = Anime4kWorkspace::new(&ctx).expect("workspace");

    let src_w = 1920u32;
    let src_h = 1080u32;
    let nv12 = build_synthetic_anime_nv12(&ctx, &stream, src_w, src_h);

    let out_4k_w = 3840u32;
    let out_4k_h = 2160u32;
    let out_4k_pitch = out_4k_w * 4;
    let dst_4k = ctx.alloc((out_4k_pitch * out_4k_h) as usize).expect("alloc 4k");
    let orig_4k = ctx.alloc((out_4k_pitch * out_4k_h) as usize).expect("alloc orig 4k");

    let out_2k_w = 2560u32;
    let out_2k_h = 1440u32;
    let out_2k_pitch = out_2k_w * 4;
    let dst_2k = ctx.alloc((out_2k_pitch * out_2k_h) as usize).expect("alloc 2k");

    let nchw_1080_f16 = ctx.alloc((src_w * align_up(src_h, 16) * 3 * 2) as usize).expect("nchw 1080");
    let nchw_4k_f16 = ctx.alloc((out_4k_w * 2176 * 3 * 2) as usize).expect("nchw 4k");
    kernels.decoded_to_nchw(&nv12.frame, nchw_4k_f16.ptr(), TensorDtype::Fp16,
        out_4k_w, 2176, out_4k_w, out_4k_h, ChannelOrder::Rgb, stream.handle()).unwrap();

    let iters = 20u32;
    // Stabilize GPU boost P-state before timing individual kernels.
    for _ in 0..16 {
        kernels.decoded_to_rgba8(&nv12.frame, orig_4k.ptr(), out_4k_pitch, out_4k_w, out_4k_h, stream.handle()).unwrap();
    }
    stream.synchronize().expect("boost warmup sync");

    fn run_bench<F: FnMut()>(
        name: &str,
        stream: &cuda_core::CudaStream,
        timer: &CudaTimer,
        iters: u32,
        mut f: F,
    ) -> f32 {
        for _ in 0..3 {
            f();
        }
        stream.synchronize().expect("warmup sync");
        timer.record_start(stream.handle()).expect("start");
        for _ in 0..iters {
            f();
        }
        timer.record_stop(stream.handle()).expect("stop");
        let total_ms = timer.elapsed_ms().expect("elapsed");
        let avg_ms = total_ms / iters as f32;
        let fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };
        println!("[BENCH] {name:<44} | {avg_ms:7.4} ms/frame | {fps:8.1} fps");
        avg_ms
    }

    run_bench("nv12_to_rgba8 (1080p -> 4K)", &stream, &timer, iters, || {
        kernels.decoded_to_rgba8(&nv12.frame, orig_4k.ptr(), out_4k_pitch, out_4k_w, out_4k_h, stream.handle()).unwrap();
    });
    run_bench("nv12_to_nchw_f16 (1080p)", &stream, &timer, iters, || {
        kernels.decoded_to_nchw(&nv12.frame, nchw_1080_f16.ptr(), TensorDtype::Fp16, 1920, 1088, 1920, 1080, ChannelOrder::Rgb, stream.handle()).unwrap();
    });
    run_bench("nchw_f16_to_rgba8 (4K)", &stream, &timer, iters, || {
        kernels.nchw_to_rgba8(nchw_4k_f16.ptr(), TensorDtype::Fp16, out_4k_w, 2176, dst_4k.ptr(), out_4k_pitch, out_4k_w, out_4k_h, ChannelOrder::Rgb, stream.handle()).unwrap();
    });
    for (width, height) in [(3840, 2160), (2560, 1440), (1920, 1080)] {
        let name = format!("AI post 4K -> {width}x{height}");
        run_bench(&name, &stream, &timer, iters, || {
            kernels.nchw_resize_sharpen_to_rgba8(
                nchw_4k_f16.ptr(), TensorDtype::Fp16, out_4k_w, 2176, out_4k_w,
                out_4k_h, ChannelOrder::Rgb, dst_4k.ptr(), width * 4, width, height,
                AnimeSharpenConfig { sharpen_strength: 0.15, line_darken: 0.08 }, stream.handle(),
            ).unwrap();
        });
    }
    run_bench("compare_split_rgba8 (4K)", &stream, &timer, iters, || {
        kernels.compare_split_rgba8_by_ratio(orig_4k.ptr(), dst_4k.ptr(), out_4k_pitch, out_4k_w, out_4k_h, 0.5, stream.handle()).unwrap();
    });

    for (quality, label_q) in [
        (SrQuality::Fast, "Fast"),
        (SrQuality::Balanced, "Balanced"),
        (SrQuality::Quality, "Quality"),
        (SrQuality::Ultra, "Ultra"),
    ] {
        for (mode, label_m) in [
            (SrMode::A, "A"),
            (SrMode::B, "B"),
            (SrMode::C, "C"),
            (SrMode::Aa, "A+A"),
            (SrMode::Bb, "B+B"),
            (SrMode::Ca, "C+A"),
        ] {
            let cfg = Anime4kConfig::from_enhance(quality, mode);
            let title = format!("Anime4K {label_q} Mode {label_m} (1080p -> 4K)");
            run_bench(&title, &stream, &timer, iters, || {
                kernels
                    .anime4k_decoded_to_rgba8(
                        &nv12.frame,
                        dst_4k.ptr(),
                        out_4k_pitch,
                        out_4k_w,
                        out_4k_h,
                        cfg,
                        &mut workspace,
                        stream.handle(),
                    )
                    .unwrap();
            });
        }
    }

    for (mode, label_m) in [(SrMode::A, "A"), (SrMode::B, "B"), (SrMode::C, "C"), (SrMode::Aa, "A+A")] {
        let cfg = Anime4kConfig::from_enhance(SrQuality::Balanced, mode);
        let title = format!("Anime4K Balanced Mode {label_m} (1080p -> 2K)");
        run_bench(&title, &stream, &timer, iters, || {
            kernels
                .anime4k_decoded_to_rgba8(
                    &nv12.frame,
                    dst_2k.ptr(),
                    out_2k_pitch,
                    out_2k_w,
                    out_2k_h,
                    cfg,
                    &mut workspace,
                    stream.handle(),
                )
                .unwrap();
        });
    }

    workspace.release();
}

#[test]
fn test_anime4k_ssaa_downscale_boundary_rounding_no_oob() {
    let ctx = CudaContext::retain_primary(0).expect("retain primary ctx");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile kernels");
    let stream = ctx.create_stream().expect("create stream");
    let mut workspace = Anime4kWorkspace::new(&ctx).expect("workspace");

    // 1366x768 -> 2x CNN internal (2732x1536) -> SSAA downscale to 2474x1392 triggers float boundary rounding at blockIdx.x=28.
    let src_w = 1366u32;
    let src_h = 768u32;
    let out_w = 2474u32;
    let out_h = 1392u32;
    let nv12 = upload_nv12_quadrants(
        &ctx,
        src_w,
        src_h,
        src_w as usize,
        (200, 80, 60),
        (60, 180, 120),
        (80, 100, 220),
        (220, 220, 100),
    );
    let dst = ctx
        .alloc((out_w as usize) * (out_h as usize) * 4)
        .expect("alloc dst");
    kernels
        .anime4k_decoded_to_rgba8(
            &nv12.frame,
            dst.ptr(),
            out_w * 4,
            out_w,
            out_h,
            Anime4kConfig::from_enhance(SrQuality::Balanced, SrMode::A),
            &mut workspace,
            stream.handle(),
        )
        .expect("anime4k boundary SSAA downscale");
    stream.synchronize().expect("sync boundary SSAA");
    let host = dst.download_to_vec().expect("download");
    assert_eq!(host[3], 255);
    workspace.release();
}

#[test]
fn vl_tensor_core_full_network_parity() {
    let ctx = CudaContext::retain_primary(0).unwrap();
    if ctx.device().compute_capability().0 < 8 { return; }
    let stream = ctx.create_stream().unwrap();
    let reference = VideoCudaKernels::compile_with_vl_mma(&ctx, false).unwrap();
    let tensor = VideoCudaKernels::compile_with_vl_mma(&ctx, true).unwrap();
    let mut work = Anime4kWorkspace::new(&ctx).unwrap();
    // Partial tiles on both axes exercise the warp-uniform MMA and masked stores.
    let (w, h) = (638u32, 358u32);
    let source = build_synthetic_anime_nv12(&ctx, &stream, w, h);
    let output = ctx.alloc((w * h * 16) as usize).unwrap();
    for scene in 0..3 {
        if scene == 1 {
            let mut state = 27u32;
            let data: Vec<u8> = (0..source._buf.size_bytes()).map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            }).collect();
            source._buf.upload_sync(&data).unwrap();
        } else if scene == 2 {
            let Some(file) = std::env::var_os("VL_NV12_SAMPLE") else { continue };
            let bytes = std::fs::read(file).unwrap();
            assert_eq!(bytes.len(), (w * h * 3 / 2) as usize);
            let mut pitched = vec![0u8; source._buf.size_bytes()];
            for (dst, src) in pitched.chunks_mut(source.frame.pitch).zip(bytes.chunks(w as usize)) {
                dst[..src.len()].copy_from_slice(src);
            }
            source._buf.upload_sync(&pitched).unwrap();
        }
        for mode in [SrMode::A,SrMode::B,SrMode::C,SrMode::Aa,SrMode::Bb,SrMode::Ca] {
            for tier in [SrQuality::Quality, SrQuality::Ultra] {
                let mut render = |kernels: &VideoCudaKernels| {
                    kernels.anime4k_decoded_to_rgba8(
                        &source.frame, output.ptr(), w * 8, w * 2, h * 2,
                        Anime4kConfig::from_enhance(tier, mode), &mut work, stream.handle(),
                    ).unwrap();
                    stream.synchronize().unwrap();
                    output.download_to_vec().unwrap()
                };
                let a = render(&reference);
                let b = render(&tensor);
                let mut peak = 0;
                let mut total = 0u64;
                let mut large = 0;
                for (x,y) in a.iter().zip(b.iter()) {
                    let d = x.abs_diff(*y);
                    peak = peak.max(d);
                    total += d as u64;
                    large += (d > 2) as usize;
                }
                let mean = total as f64 / (w*h*12) as f64;
                println!("PARITY scene={scene} {tier:?} {mode:?} mae={mean:.5} peak={peak} gt2={large}");
                assert!(mean < 0.1 && peak <= 2);
            }
        }
    }
}

#[test]
fn test_vl_weights_integrity_and_mode_differentiation() {
    use cuda_core::vl_weights::{
        A4K_VL_WEIGHTS, VL_OFFSET_CNNSOFT_VL, VL_OFFSET_CNNVL, VL_OFFSET_CNNX2_VL,
        VL_OFFSET_DENOISE_X2_VL, VL_TOTAL_FLOATS,
    };
    assert_eq!(A4K_VL_WEIGHTS.len(), VL_TOTAL_FLOATS);
    assert_eq!(VL_TOTAL_FLOATS, 34_672);
    assert!(A4K_VL_WEIGHTS.iter().all(|v| v.is_finite()));
    assert!((A4K_VL_WEIGHTS[VL_OFFSET_CNNVL + 108] - (-0.046043985)).abs() < 1e-6);
    assert!((A4K_VL_WEIGHTS[VL_OFFSET_CNNSOFT_VL + 108] - (-0.040999945)).abs() < 1e-6);
    assert!((A4K_VL_WEIGHTS[VL_OFFSET_CNNX2_VL + 108] - 0.0072128535).abs() < 1e-6);
    assert!((A4K_VL_WEIGHTS[VL_OFFSET_DENOISE_X2_VL + 8540 - 4] - 0.06614842).abs() < 1e-6);

    let ctx = CudaContext::retain_primary(0).expect("retain");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile");
    let stream = ctx.create_stream().expect("stream");
    let mut workspace = Anime4kWorkspace::new(&ctx).expect("workspace");

    let src_w = 160u32;
    let src_h = 90u32;
    let nv12 = build_synthetic_anime_nv12(&ctx, &stream, src_w, src_h);

    // 2x VL (160x90 -> 320x180) across all 6 modes + 4x VL->M cascade (160x90 -> 640x360)
    let out_w = 320u32;
    let out_h = 180u32;
    let dst = ctx.alloc((out_w * out_h * 4) as usize).expect("alloc dst 2x");
    let mut outputs = Vec::new();
    for mode in [
        SrMode::A,
        SrMode::B,
        SrMode::C,
        SrMode::Aa,
        SrMode::Bb,
        SrMode::Ca,
    ] {
        kernels
            .anime4k_decoded_to_rgba8(
                &nv12.frame,
                dst.ptr(),
                out_w * 4,
                out_w,
                out_h,
                Anime4kConfig::from_enhance(SrQuality::Quality, mode),
                &mut workspace,
                stream.handle(),
            )
            .expect("vl 2x quality");
        stream.synchronize().expect("sync vl 2x");
        let img = dst.download_to_vec().expect("dl vl 2x");
        outputs.push((mode, img));
    }

    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            let diff_px = outputs[i]
                .1
                .chunks_exact(4)
                .zip(outputs[j].1.chunks_exact(4))
                .filter(|(a, b)| {
                    a[0].abs_diff(b[0]) > 1 || a[1].abs_diff(b[1]) > 1 || a[2].abs_diff(b[2]) > 1
                })
                .count();
            assert!(
                diff_px > 200,
                "VL Quality modes {:?} and {:?} must be visually distinct (diff_px={diff_px})",
                outputs[i].0,
                outputs[j].0
            );
        }
    }

    // 4x cascade (>2.4x: 160x90 -> 640x360) + intermediate fractional cascade (160x90 -> 480x270 = 3x)
    for (ow, oh) in [(640u32, 360u32), (480u32, 270u32)] {
        let dst4 = ctx.alloc((ow * oh * 4) as usize).expect("alloc 4x");
        kernels
            .anime4k_decoded_to_rgba8(
                &nv12.frame,
                dst4.ptr(),
                ow * 4,
                ow,
                oh,
                Anime4kConfig::from_enhance(SrQuality::Ultra, SrMode::Aa),
                &mut workspace,
                stream.handle(),
            )
            .expect("vl 4x cascade");
        stream.synchronize().expect("sync 4x cascade");
        let host = dst4.download_to_vec().expect("dl 4x");
        assert_eq!(host[3], 255);
    }

    assert!(workspace.vram_bytes() > 0);
    workspace.release();
    assert_eq!(workspace.vram_bytes(), 0);
}

#[test]
fn test_nchw_condition_deband_bilateral_and_edge_preservation() {
    let ctx = CudaContext::retain_primary(0).expect("retain");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile");
    let stream = ctx.create_stream().expect("stream");

    let w = 128u32;
    let h = 64u32;
    let plane = (w * h) as usize;
    let mut host_in = vec![0.0f32; plane * 3];
    for y in 0..h as usize {
        for x in 0..w as usize {
            // Left half: banded 8-bit sky steps (4-pixel bands incrementing 1/255 each)
            // Right half (x >= 96): sharp cel black line against bright background
            let v = if x < 80 {
                (16 + (x / 16) * 2) as f32 / 255.0
            } else if x < 96 {
                16.0 / 255.0
            } else {
                235.0 / 255.0
            };
            host_in[y * w as usize + x] = v;
            host_in[plane + y * w as usize + x] = v;
            host_in[2 * plane + y * w as usize + x] = v;
        }
    }

    // A thin blue detail has little luma contrast but must still block debanding.
    let blue = 2 * plane + 16 * w as usize + 40;
    host_in[blue + 1] += 0.1;
    let in_buf = ctx.alloc(host_in.len() * 4).expect("alloc in");
    let out_a = ctx.alloc(host_in.len() * 4).expect("alloc out a");
    let out_b = ctx.alloc(host_in.len() * 4).expect("alloc out b");
    in_buf.upload_sync(bytemuck::cast_slice(&host_in)).expect("upload");

    // Aliasing must error cleanly
    assert!(kernels
        .nchw_condition(
            in_buf.ptr(),
            in_buf.ptr(),
            cuda_core::types::TensorDtype::Fp32,
            w,
            h,
            w,
            h,
            cuda_core::ChannelOrder::Rgb,
            0.8,
            0.0,
            0.0,
            0.0,
            stream.handle(),
        )
        .is_err());

    // Deband pass
    kernels
        .nchw_condition(
            in_buf.ptr(),
            out_a.ptr(),
            cuda_core::types::TensorDtype::Fp32,
            w,
            h,
            w,
            h,
            cuda_core::ChannelOrder::Rgb,
            0.85,
            0.0,
            0.0,
            0.0,
            stream.handle(),
        )
        .expect("deband condition");
    // Bilateral + detail pass
    kernels
        .nchw_condition(
            in_buf.ptr(),
            out_b.ptr(),
            cuda_core::types::TensorDtype::Fp32,
            w,
            h,
            w,
            h,
            cuda_core::ChannelOrder::Rgb,
            0.0,
            0.65,
            0.75,
            0.25,
            stream.handle(),
        )
        .expect("bilateral condition");
    stream.synchronize().expect("sync condition");

    let raw_a = out_a.download_to_vec().expect("dl a");
    let raw_b = out_b.download_to_vec().expect("dl b");
    let f_a: &[f32] = bytemuck::cast_slice(&raw_a);
    let f_b: &[f32] = bytemuck::cast_slice(&raw_b);
    assert_eq!(f_a[blue], host_in[blue], "deband touched a chroma edge");

    // Banding boundary at x=15 -> 16 should be smoothed by deband (no sharp jump across banded sky)
    let raw_step = (host_in[32 * w as usize + 17] - host_in[32 * w as usize + 14]).abs();
    let deband_step = (f_a[32 * w as usize + 17] - f_a[32 * w as usize + 14]).abs();
    assert!(
        deband_step < raw_step * 0.85,
        "deband should smooth shallow contour jump (raw={raw_step:.4}, deband={deband_step:.4})"
    );

    // Sharp cel boundary at x=95 -> 96 must keep >= 95% contrast!
    let cel_jump_a = (f_a[32 * w as usize + 97] - f_a[32 * w as usize + 94]).abs();
    assert!(cel_jump_a > 0.80, "deband blurred sharp cel edge: {cel_jump_a:.4}");

    // Modes must differ
    let diff = f_a
        .iter()
        .zip(f_b.iter())
        .filter(|(x, y)| (*x - *y).abs() > 1e-4)
        .count();
    assert!(diff > 50, "condition modes should produce distinct tensors");
}

#[test]
fn stable_details_do_not_freeze_changed_pixels_or_compare_side() {
    let ctx = CudaContext::retain_primary(0).unwrap();
    let kernels = VideoCudaKernels::compile(&ctx).unwrap();
    let stream = ctx.create_stream().unwrap();
    let (w, h) = (68u32, 38u32);
    let pixels = (w*h) as usize;
    let history = ctx.alloc(4*pixels).unwrap();
    let mask = ctx.alloc(pixels).unwrap();
    let anchor = ctx.alloc(4*pixels).unwrap();
    let dst = ctx.alloc(4*pixels).unwrap();
    let black = (0,0,0);
    let white = (255,255,255);
    for upload in [upload_nv12_quadrants, upload_p016_quadrants] {
        let old = upload(&ctx,w,h,256,black,white,black,white);
        // Same black/white edge on top, inverted below.
        let new = upload(&ctx,w,h,256,black,white,white,black);
        let s = stream.handle();
        kernels.fi_detail_history(&old.frame,&history,&mask,false,s).unwrap();
        kernels.fi_detail_history(&new.frame,&history,&mask,true,s).unwrap();
        // Populate anchor with the actual static top-half black/white edge (left=20, right=240)
        // and a static mid-gray region on the far left (160) so we test BOTH static detail
        // restoration AND moving-outline occlusion protection.
        let mut anchor_host = vec![0u8; pixels * 4];
        let mut dst_host = vec![0u8; pixels * 4];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let idx = (y * w as usize + x) * 4;
                let av = if x < (w as usize / 2) { 20u8 } else { 240u8 };
                anchor_host[idx..idx + 4].copy_from_slice(&[av, av, av, 255]);
                // Simulated blurred static edge in dst (mid-gray 60 lies inside [20, 240] envelope)
                dst_host[idx..idx + 4].copy_from_slice(&[60, 60, 60, 255]);
            }
        }
        anchor.upload_sync(&anchor_host).unwrap();
        dst.upload_sync(&dst_host).unwrap();
        kernels.fi_restore_details(&mask,(w,h),&anchor,&dst,(w,h),w/2,s).unwrap();
        stream.synchronize().unwrap();
        let output = dst.download_to_vec().unwrap();
        let at = |x: u32,y: u32| output[((y*w+x)*4) as usize];
        assert_eq!(at(33,8),20,"stable outline should match keyframe");
        assert_eq!(at(34,8),60,"compare side must remain untouched");
        assert_eq!(at(33,30),60,"moving outline must not be frozen");
        assert_eq!(at(9,8),60,"flat area must allow motion through it");

        // Occlusion gate: when a static bright-gray edge (anchor=[150, 210]) is crossed at t=0.5
        // by a moving thick black character outline (dst=20), anchor MUST NOT punch a hole in dst!
        for y in 0..h as usize {
            for x in 0..w as usize {
                let idx = (y * w as usize + x) * 4;
                let av = if x < (w as usize / 2) { 150u8 } else { 210u8 };
                anchor_host[idx..idx + 4].copy_from_slice(&[av, av, av, 255]);
                dst_host[idx..idx + 4].copy_from_slice(&[20, 20, 20, 255]);
            }
        }
        anchor.upload_sync(&anchor_host).unwrap();
        dst.upload_sync(&dst_host).unwrap();
        kernels.fi_restore_details(&mask,(w,h),&anchor,&dst,(w,h),w/2,s).unwrap();
        stream.synchronize().unwrap();
        let occ_out = dst.download_to_vec().unwrap();
        assert_eq!(
            occ_out[((8 * w + 33) * 4) as usize],
            20,
            "moving black contour crossing static edge must not be overwritten by anchor"
        );
    }
}

#[test]
fn test_luma_guided_chroma_reduces_outline_bleed() {
    let ctx = CudaContext::retain_primary(0).expect("retain");
    let kernels = VideoCudaKernels::compile(&ctx).expect("compile");
    let stream = ctx.create_stream().expect("stream");

    let w = 128u32;
    let h = 64u32;
    let y_pitch = w as usize;
    let mut y_plane = vec![16u8; y_pitch * h as usize];
    let uv_w = (w / 2) as usize;
    let uv_h = (h / 2) as usize;
    let mut uv_plane = vec![128u8; uv_w * 2 * uv_h];

    // Left half x < 64: saturated red (Y=66, Cb=96, Cr=240); right half x >= 64: pure black (Y=16, Cb=128, Cr=128)
    for y in 0..h as usize {
        for x in 0..64 {
            y_plane[y * y_pitch + x] = 66;
        }
    }
    for cy in 0..uv_h {
        for cx in 0..(uv_w / 2) {
            uv_plane[cy * y_pitch + cx * 2] = 96;
            uv_plane[cy * y_pitch + cx * 2 + 1] = 240;
        }
    }

    let y_buf = ctx.alloc(y_plane.len()).expect("y");
    let uv_buf = ctx.alloc(uv_plane.len()).expect("uv");
    y_buf.upload_sync(&y_plane).expect("up y");
    uv_buf.upload_sync(&uv_plane).expect("up uv");
    let frame = DecodedGpuFrame {
        luma_ptr: y_buf.raw_ptr(),
        chroma_ptr: uv_buf.raw_ptr(),
        pitch: y_pitch,
        width: w,
        height: h,
        format: PixelFormat::Nv12,
        color: ColorMatrix::Bt709Limited,
        pts_us: 0,
        duration_us: 0,
    };

    let rgba_buf = ctx.alloc((w * h * 4) as usize).expect("rgba");
    kernels
        .decoded_to_rgba8(&frame, rgba_buf.ptr(), w * 4, w, h, stream.handle())
        .expect("nv12_to_rgba8");
    stream.synchronize().expect("sync");
    let img = rgba_buf.download_to_vec().expect("dl");

    // Flat red interior at x=20 and flat black interior at x=90 stay exact
    let red_in = &img[(32 * w as usize + 20) * 4..];
    assert!(red_in[0] > 180 && red_in[1] < 30 && red_in[2] < 30, "flat red={:?}", &red_in[..3]);
    let blk_in = &img[(32 * w as usize + 90) * 4..];
    assert!(blk_in[0] < 5 && blk_in[1] < 5 && blk_in[2] < 5, "flat black={:?}", &blk_in[..3]);

    // First black pixel x=64 right next to sharp red->black step must stay near black (<20 red),
    // proving luma-guided 4:2:0 gating prevents bilinear 0.25*Cr bleed into the outline!
    let edge_blk = &img[(32 * w as usize + 64) * 4..];
    assert!(
        edge_blk[0] < 20,
        "luma-guided 4:2:0 chroma bleed exceeded expected bound at black boundary x=64: {:?}",
        &edge_blk[..3]
    );

    // Opposing luma steps in adjacent columns must not cancel the edge gate.
    // The upper chroma row is saturated red, the lower row is neutral.
    for y in 0..h as usize {
        for x in 0..w as usize {
            y_plane[y * y_pitch + x] = if (y < 32) == (x % 2 == 0) { 180 } else { 16 };
        }
    }
    uv_plane.fill(128);
    for pair in uv_plane[..16 * y_pitch].chunks_exact_mut(2) {
        pair[1] = 240;
    }
    y_buf.upload_sync(&y_plane).unwrap();
    uv_buf.upload_sync(&uv_plane).unwrap();
    kernels.decoded_to_rgba8(&frame, rgba_buf.ptr(), w * 4, w, h, stream.handle()).unwrap();
    stream.synchronize().unwrap();
    let img = rgba_buf.download_to_vec().unwrap();
    let red = img[(32 * y_pitch + 20) * 4];
    assert!(red <= 2, "red leakage across opposing edges: {red}");
}

#[test]
fn test_fi_restore_opponent_chroma_blocks_colored_occluder() {
    let ctx = CudaContext::retain_primary(0).unwrap();
    let kernels = VideoCudaKernels::compile(&ctx).unwrap();
    let stream = ctx.create_stream().unwrap();
    let (w, h) = (64u32, 32u32);
    let pixels = (w * h) as usize;
    let mask = ctx.alloc(pixels).unwrap();
    let anchor = ctx.alloc(pixels * 4).unwrap();
    let dst = ctx.alloc(pixels * 4).unwrap();

    // Mask active everywhere; anchor has black (5,5,5) on left and beige (237,208,174) on right.
    mask.upload_sync(&vec![255u8; pixels]).unwrap();
    let mut anchor_host = vec![0u8; pixels * 4];
    let mut dst_host = vec![0u8; pixels * 4];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let idx = (y * w as usize + x) * 4;
            if x < 32 {
                anchor_host[idx..idx + 4].copy_from_slice(&[5, 5, 5, 255]);
            } else {
                anchor_host[idx..idx + 4].copy_from_slice(&[237, 208, 174, 255]);
            }
            // Moving saturated dark-maroon occluder (130, 22, 29): lies INSIDE axis-aligned RGB box
            // [5..237, 5..208, 5..174], so old box gate would punch a hole; opponent-chroma gate must block!
            dst_host[idx..idx + 4].copy_from_slice(&[130, 22, 29, 255]);
        }
    }
    anchor.upload_sync(&anchor_host).unwrap();
    dst.upload_sync(&dst_host).unwrap();
    kernels
        .fi_restore_details_ex(&mask, (w, h), &anchor, &dst, (w, h), w, true, stream.handle())
        .unwrap();
    stream.synchronize().unwrap();
    let out = dst.download_to_vec().unwrap();
    let p = &out[(16 * w as usize + 32) * 4..];
    assert_eq!(
        &p[..3],
        &[130, 22, 29],
        "opponent-chroma occlusion gate must block anchor punch-through onto maroon occluder"
    );
}

#[test]
fn test_fi_ink_match_darkens_valleys_only_and_zero_halo() {
    let ctx = CudaContext::retain_primary(0).unwrap();
    let kernels = VideoCudaKernels::compile(&ctx).unwrap();
    let stream = ctx.create_stream().unwrap();
    let (w, h) = (128u32, 64u32);
    let pixels = (w * h) as usize;
    let src = ctx.alloc(pixels * 4).unwrap();
    let dst = ctx.alloc(pixels * 4).unwrap();

    let mut host = vec![0u8; pixels * 4];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let idx = (y * w as usize + x) * 4;
            // Left quarter (x < 32): flat dark gray (40,40,40) + step edge at x=32 to beige (210,195,175)
            // Center (x=64): softened 4px dark stroke core (40,40,40) flanked by beige (210,195,175)
            // Right (x=96): saturated red thin line (140,20,25) flanked by beige
            let rgb = if x < 32 {
                [40u8, 40, 40]
            } else if (62..=65).contains(&x) {
                [40, 40, 40]
            } else if (95..=97).contains(&x) {
                [140, 20, 25]
            } else {
                [210, 195, 175]
            };
            host[idx..idx + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    src.upload_sync(&host).unwrap();
    kernels
        .fi_ink_match(&src, &dst, (w, h), w, 0.80, 4, 7, stream.handle())
        .unwrap();
    stream.synchronize().unwrap();
    let out = dst.download_to_vec().unwrap();

    let at = |x: usize| &out[(32 * w as usize + x) * 4..(32 * w as usize + x) * 4 + 3];
    // 1. Flat dark interior & step edge MUST stay identical (zero dark halo on step edges).
    assert_eq!(at(16), &[40, 40, 40], "flat dark fill must not change");
    assert_eq!(at(31), &[40, 40, 40], "dark side of step edge must not change");
    assert_eq!(at(32), &[210, 195, 175], "bright side of step edge must not change");
    // 2. Softened black stroke valley at x=64 MUST deepen substantially.
    assert!(at(64)[0] <= 12, "softened black stroke core should darken: {:?}", at(64));
    // 3. Bright surround MUST NEVER brighten (zero halo).
    for x in 0..w as usize {
        let i = (32 * w as usize + x) * 4;
        assert!(out[i] <= host[i] && out[i + 1] <= host[i + 1] && out[i + 2] <= host[i + 2]);
    }
    // 4. Saturated thin red line (chroma=120 > 95) MUST stay intact.
    assert_eq!(at(96), &[140, 20, 25], "saturated colored thin line must not darken");
}

#[test]
fn test_fi_occlusion_clean_static_passthrough_and_4k_kernel_budget() {
    let ctx = CudaContext::retain_primary(0).unwrap();
    let kernels = VideoCudaKernels::compile(&ctx).unwrap();
    let stream = ctx.create_stream().unwrap();
    let timer = CudaTimer::new(&ctx).unwrap();

    // 1. Correctness: static regions pass through bit-identically; washed-out static 1D outline
    //    in disoccluded wake recovers dark ink while chroma-overshoot spike desaturates.
    let (w, h) = (128u32, 64u32);
    let plane = (w * h) as usize;
    let mut i0 = vec![0u16; 3 * plane];
    let mut i1 = vec![0u16; 3 * plane];
    let mut it = vec![0u16; 3 * plane];
    let set_rgb = |buf: &mut [u16], x: usize, y: usize, r: f32, g: f32, b: f32| {
        let off = y * w as usize + x;
        buf[off] = f32_to_f16_bits(r);
        buf[plane + off] = f32_to_f16_bits(g);
        buf[2 * plane + off] = f32_to_f16_bits(b);
    };
    for y in 0..h as usize {
        for x in 0..w as usize {
            // Static beige background with horizontal black 1D line at y=32..=33.
            let is_line = y == 32 || y == 33;
            let (br, bg, bb) = if is_line { (0.04, 0.04, 0.04) } else { (0.85, 0.78, 0.68) };
            set_rgb(&mut i0, x, y, br, bg, bb);
            set_rgb(&mut i1, x, y, br, bg, bb);
            set_rgb(&mut it, x, y, br, bg, bb);
            // Occluder (maroon bar) covers x in 50..64 in I1; It washes out line to beige/gray at x=56, y=32.
            if (50..64).contains(&x) {
                set_rgb(&mut i1, x, y, 0.50, 0.09, 0.11);
                if is_line {
                    set_rgb(&mut it, x, y, 0.62, 0.56, 0.48);
                }
            }
        }
    }
    let b0 = ctx.alloc(i0.len() * 2).unwrap();
    let b1 = ctx.alloc(i1.len() * 2).unwrap();
    let bm = ctx.alloc(it.len() * 2).unwrap();
    let bo = ctx.alloc(it.len() * 2).unwrap();
    b0.upload_sync(bytemuck::cast_slice(&i0)).unwrap();
    b1.upload_sync(bytemuck::cast_slice(&i1)).unwrap();
    bm.upload_sync(bytemuck::cast_slice(&it)).unwrap();
    kernels
        .fi_occlusion_clean(
            b0.ptr(), b1.ptr(), bm.ptr(), bo.ptr(),
            TensorDtype::Fp16, ChannelOrder::Rgb, w, h, w, h, stream.handle(),
        )
        .unwrap();
    stream.synchronize().unwrap();
    let raw = bo.download_to_vec().unwrap();
    let out16: &[u16] = bytemuck::cast_slice(&raw);
    let get_r = |x: usize, y: usize| f16_bits_to_f32(out16[y * w as usize + x]);
    // Static background pixel untouched.
    assert!((get_r(10, 10) - 0.85).abs() < 1e-2);
    // Washed-out static black outline in wake (x=56, y=32) recovered dark!
    assert!(get_r(56, 32) < 0.18, "disoccluded static outline should recover dark: {}", get_r(56, 32));

    // 2. Timing budget sanity: measure fi_occlusion_clean (1080p) + fi_ink_match (4K) on RTX 4060.
    let (rw, rh) = (1920u32, 1088u32);
    let r_bytes = 3 * rw as usize * rh as usize * 2;
    let r0 = ctx.alloc_zeroed(r_bytes, stream.handle()).unwrap();
    let r1 = ctx.alloc_zeroed(r_bytes, stream.handle()).unwrap();
    let rm = ctx.alloc_zeroed(r_bytes, stream.handle()).unwrap();
    let ro = ctx.alloc_zeroed(r_bytes, stream.handle()).unwrap();
    let (ow, oh) = (3840u32, 2160u32);
    let o_bytes = ow as usize * oh as usize * 4;
    let o_src = ctx.alloc_zeroed(o_bytes, stream.handle()).unwrap();
    let o_dst = ctx.alloc_zeroed(o_bytes, stream.handle()).unwrap();
    // Warmup + measure
    kernels.fi_occlusion_clean(r0.ptr(), r1.ptr(), rm.ptr(), ro.ptr(), TensorDtype::Fp16, ChannelOrder::Rgb, rw, rh, 1920, 1080, stream.handle()).unwrap();
    kernels.fi_ink_match(&o_src, &o_dst, (ow, oh), ow, 0.80, 4, 7, stream.handle()).unwrap();
    stream.synchronize().unwrap();
    let (_, occ_ms) = timer.measure(stream.handle(), || {
        kernels.fi_occlusion_clean(r0.ptr(), r1.ptr(), rm.ptr(), ro.ptr(), TensorDtype::Fp16, ChannelOrder::Rgb, rw, rh, 1920, 1080, stream.handle())
    }).unwrap();
    let (_, ink_ms) = timer.measure(stream.handle(), || {
        kernels.fi_ink_match(&o_src, &o_dst, (ow, oh), ow, 0.80, 4, 7, stream.handle())
    }).unwrap();
    println!("[GPU Timing] fi_occlusion_clean(1080p FP16)={occ_ms:.3} ms | fi_ink_match(4K RGBA8)={ink_ms:.3} ms");
}
