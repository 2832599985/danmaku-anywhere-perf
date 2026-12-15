pub use cuda_types as types;

pub mod cuda_driver;
pub mod error;
pub mod manifest;
pub mod ort_ffi;
pub mod runners;
pub mod session;

pub use cuda_driver::{f16_to_f32, f32_to_f16, CudaDriver, CudaEvent, CudaStream, CudaVramBuffer};
pub use error::{AiError, Result};
pub use manifest::{
    ChannelOrder, ModelManifestEntry, ModelsManifest, RifeInputLayout, SrModelTier,
};
pub use ort_ffi::{
    register_runtime_dll_directory, CudaEpOptions, OnnxTensorElementDataType, OrtRuntime,
    TrtEpOptions, DEFAULT_TRT_MAX_WORKSPACE_BYTES,
};
pub use runners::{
    default_ep_policy, InferenceStats, RifeFrameLayout, RifeProfileTier, RifeRunner,
    RifeSchemaKind, SrFrameLayout, SrRunner,
};
pub use session::{
    align_up, ActiveEp, AdaptiveOrtSession, BoundTensorSpec, EpPolicy, ModelIoInspection,
    SessionConfig,
};

#[cfg(test)]
mod tests {
    use super::*;
    use cuda_types::{models_dir, runtime_dir, trt_cache_dir, TensorDtype};

    #[test]
    fn unit_f16_roundtrip() {
        let samples = [0.0f32, 1.0, -1.0, 0.5, 0.25, 0.75, 0.125, 12.5, 65504.0];
        for v in samples {
            let h = f32_to_f16(v);
            let back = f16_to_f32(h);
            assert!(
                (back - v).abs() <= 1e-2,
                "f16 roundtrip mismatch for {v}: got {back}"
            );
        }
        // Check rounding carry across mantissa boundary (0.9999 -> 1.0)
        assert_eq!(f16_to_f32(f32_to_f16(0.9999)), 1.0);
    }

    #[test]
    fn unit_align_up() {
        assert_eq!(align_up(360, 16), 368);
        assert_eq!(align_up(720, 16), 720);
        assert_eq!(align_up(360, 64), 384);
        assert_eq!(align_up(720, 64), 768);
        assert_eq!(align_up(1080, 64), 1088);
    }

    #[test]
    fn unit_manifest_flexible_parsing() {
        let json = serde_json::json!({
            "models": {
                "sr": {
                    "filename": "2x_AnimeJaNai_V3.onnx",
                    "dtype": "fp16",
                    "channel_order": "bgr",
                    "scale": 2,
                    "align_multiple": 16
                },
                "rife": {
                    "filename": "rife_v426_x2.onnx",
                    "dtype": "fp32",
                    "channel_order": "rgb",
                    "input_layout": "concat_6ch",
                    "align_multiple": 64
                }
            }
        });
        let m = ModelsManifest::from_json(json);
        let sr = m.sr.expect("sr entry");
        assert_eq!(sr.file.as_deref(), Some("2x_AnimeJaNai_V3.onnx"));
        assert_eq!(sr.dtype, Some(TensorDtype::Fp16));
        assert_eq!(sr.channel_order, Some(ChannelOrder::Bgr));
        assert_eq!(sr.scale, Some(2));
        assert_eq!(sr.align_multiple, Some(16));

        let rife = m.rife.expect("rife entry");
        assert_eq!(rife.file.as_deref(), Some("rife_v426_x2.onnx"));
        assert_eq!(rife.dtype, Some(TensorDtype::Fp32));
        assert_eq!(rife.channel_order, Some(ChannelOrder::Rgb));
        assert_eq!(rife.rife_layout, RifeInputLayout::Concat6Ch);
        assert_eq!(rife.align_multiple, Some(64));
    }

    #[test]
    fn unit_manifest_prefers_explicit_file_and_static_bounds_checked() {
        let root = std::env::temp_dir().join(format!(
            "ai_pipeline_manifest_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp model dir");

        // Both default sr_2x.onnx and custom manifest model exist: explicit manifest `file` must win.
        let default_sr = root.join("sr_2x.onnx");
        let custom_sr = root.join("custom_anime_2x.onnx");
        let manifest_path = root.join("manifest.json");
        std::fs::write(&default_sr, b"default-sr").expect("write sr_2x");
        std::fs::write(&custom_sr, b"custom-sr").expect("write custom sr");
        std::fs::write(
            &manifest_path,
            serde_json::json!({
                "sr": { "file": "custom_anime_2x.onnx", "dtype": "fp16" },
                "rife": { "file": "missing_custom_rife.onnx", "dtype": "fp16" }
            })
            .to_string(),
        )
        .expect("write manifest");

        let manifest = ModelsManifest::load_from(&manifest_path).expect("load manifest");
        assert_eq!(manifest.resolve_sr_path(), custom_sr);

        // If the custom RIFE file does not exist on disk but rife_2x.onnx exists in base_dir, fall back.
        let default_rife = root.join("rife_2x.onnx");
        std::fs::write(&default_rife, b"default-rife").expect("write rife_2x");
        assert_eq!(manifest.resolve_rife_path(), default_rife);

        let _ = std::fs::remove_dir_all(&root);

        // Static shape bounds guard: larger-than-static input and mismatched run shapes must fail cleanly.
        assert!(matches!(
            runners::resolve_padded_dims(1920, 1080, 16, Some((1280, 720)), "SR"),
            Err(AiError::InvalidDimensions { .. })
        ));
        assert_eq!(
            runners::resolve_padded_dims(640, 360, 16, Some((1280, 720)), "SR").unwrap(),
            (1280, 720)
        );
        assert!(matches!(
            runners::validate_run_inputs(640, 360, Some((1280, 720)), &[cuda_types::CuDevicePtr(1)], "RIFE"),
            Err(AiError::InvalidDimensions { .. })
        ));
    }

    #[test]
    fn unit_sr_tiers_packed11_and_session_config_defaults() {
        let root = std::env::temp_dir().join(format!(
            "ai_pipeline_tier_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp tier dir");

        let sr_def = root.join("sr_2x.onnx");
        let sr_fast = root.join("span_fast_fp16.onnx");
        let sr_ultra = root.join("span_ultra_fp16.onnx");
        std::fs::write(&sr_def, b"def").unwrap();
        std::fs::write(&sr_fast, b"fast").unwrap();
        std::fs::write(&sr_ultra, b"ultra").unwrap();

        let m_path = root.join("manifest.json");
        std::fs::write(
            &m_path,
            serde_json::json!({
                "models": {
                    "sr": { "file": "sr_2x.onnx", "dtype": "fp16" },
                    "sr_fast": { "file": "span_fast_fp16.onnx", "dtype": "fp16" },
                    "sr_ultra": { "file": "span_ultra_fp16.onnx", "dtype": "fp16" },
                    "rife": { "file": "rife_v4.15_lite.onnx", "dtype": "fp16", "input_mode": "packed_11ch", "align_multiple": 32 }
                }
            })
            .to_string(),
        )
        .unwrap();

        let manifest = ModelsManifest::load_from(&m_path).expect("load tier manifest");
        assert_eq!(manifest.resolve_sr_path_for_tier(SrModelTier::Default), sr_def);
        assert_eq!(manifest.resolve_sr_path_for_tier(SrModelTier::Fast), sr_fast);
        assert_eq!(manifest.resolve_sr_path_for_tier(SrModelTier::Ultra), sr_ultra);
        let rife = manifest.rife.expect("rife");
        assert_eq!(rife.rife_layout, RifeInputLayout::Packed11Ch);
        assert_eq!(rife.align_multiple, Some(32));

        let cfg = SessionConfig::with_stream(cuda_types::CuStreamHandle(0))
            .with_trt_profile_shapes("input:1x3x256x256", "input:1x3x1088x1920", "input:1x3x1088x1920")
            .with_trt_builder_optimization_level(4);
        assert_eq!(cfg.trt_max_workspace_bytes, 512 * 1024 * 1024);
        assert_eq!(cfg.trt_builder_optimization_level, Some(4));
        assert!(cfg.trt_timing_cache_enable);
        assert!(!cfg.trt_append_cuda_fallback);
        assert_eq!(cfg.trt_profile_min_shapes.as_deref(), Some("input:1x3x256x256"));
        assert_eq!(cfg.trt_profile_opt_shapes.as_deref(), Some("input:1x3x1088x1920"));
        assert_eq!(cfg.trt_profile_max_shapes.as_deref(), Some("input:1x3x1088x1920"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unit_trt_profile_defaults_and_overrides() {
        let sr_entry = ModelManifestEntry {
            input_names: vec!["input".to_string()],
            ..Default::default()
        };
        let mut cfg = SessionConfig::with_stream(cuda_types::CuStreamHandle(0));
        runners::apply_default_sr_trt_profile(&mut cfg, Some(&sr_entry));
        assert_eq!(cfg.trt_profile_min_shapes.as_deref(), Some("input:1x3x64x64"));
        assert_eq!(
            cfg.trt_profile_opt_shapes.as_deref(),
            Some("input:1x3x1088x1920")
        );
        assert_eq!(
            cfg.trt_profile_max_shapes.as_deref(),
            Some("input:1x3x1088x1920")
        );

        let mut no_manifest_cfg = SessionConfig::with_stream(cuda_types::CuStreamHandle(0));
        runners::apply_default_sr_trt_profile(&mut no_manifest_cfg, None);
        assert_eq!(
            no_manifest_cfg.trt_profile_max_shapes.as_deref(),
            Some("input:1x3x1088x1920")
        );

        let mut cuda_cfg = SessionConfig::with_stream(cuda_types::CuStreamHandle(0));
        cuda_cfg.ep_policy = EpPolicy::CudaOnly;
        runners::apply_default_sr_trt_profile(&mut cuda_cfg, Some(&sr_entry));
        assert!(cuda_cfg.trt_profile_min_shapes.is_none());

        let mut extra_override = SessionConfig::with_stream(cuda_types::CuStreamHandle(0));
        extra_override.trt_extra_options.push((
            "trt_profile_min_shapes".to_string(),
            "input:1x3x16x16".to_string(),
        ));
        assert!(runners::has_trt_profile_override(
            &extra_override.trt_extra_options
        ));
        runners::apply_default_sr_trt_profile(&mut extra_override, Some(&sr_entry));
        assert!(extra_override.trt_profile_min_shapes.is_none());

        let rife_packed = ModelManifestEntry {
            rife_layout: RifeInputLayout::Packed11Ch,
            input_names: vec!["input".to_string()],
            ..Default::default()
        };
        let mut r_cfg = SessionConfig::with_stream(cuda_types::CuStreamHandle(0));
        runners::apply_default_rife_trt_profile(&mut r_cfg, Some(&rife_packed));
        assert_eq!(
            r_cfg.trt_profile_min_shapes.as_deref(),
            Some("input:1x11x64x64")
        );
        assert_eq!(
            r_cfg.trt_profile_opt_shapes.as_deref(),
            Some("input:1x11x768x1280")
        );
        assert_eq!(
            r_cfg.trt_profile_max_shapes.as_deref(),
            Some("input:1x11x1088x1920")
        );

        let rife_two = ModelManifestEntry {
            rife_layout: RifeInputLayout::Two3Ch,
            input_names: vec!["img0".to_string(), "img1".to_string()],
            ..Default::default()
        };
        let mut r2_cfg = SessionConfig::with_stream(cuda_types::CuStreamHandle(0));
        runners::apply_default_rife_trt_profile(&mut r2_cfg, Some(&rife_two));
        assert_eq!(
            r2_cfg.trt_profile_min_shapes.as_deref(),
            Some("img0:1x3x64x64,img1:1x3x64x64")
        );
        assert_eq!(
            r2_cfg.trt_profile_max_shapes.as_deref(),
            Some("img0:1x3x1088x1920,img1:1x3x1088x1920")
        );

        let mut uhd_cfg = SessionConfig::with_stream(cuda_types::CuStreamHandle(0));
        runners::apply_default_rife_trt_profile_for_tier(
            &mut uhd_cfg,
            Some(&rife_packed),
            RifeProfileTier::Uhd4k,
        );
        assert_eq!(
            uhd_cfg.trt_profile_opt_shapes.as_deref(),
            Some("input:1x11x1088x1920")
        );
        assert_eq!(
            uhd_cfg.trt_profile_max_shapes.as_deref(),
            Some("input:1x11x2176x3840")
        );
    }

    #[test]
    fn gpu_cuda_vram_roundtrip() {
        let driver = CudaDriver::global().expect("load nvcuda.dll on RTX 4060");
        let stream = driver.create_stream().expect("create CUDA stream");
        let buf_a = CudaVramBuffer::new(driver.clone(), 4096).expect("alloc VRAM A");
        let buf_b = CudaVramBuffer::new(driver.clone(), 4096).expect("alloc VRAM B");

        let src: Vec<f32> = (0..1024).map(|i| (i as f32) * 0.001).collect();
        let mut dst = vec![0.0f32; 1024];

        driver
            .memcpy_htod_async(buf_a.ptr(), &src, stream.handle())
            .expect("HtoD");
        driver
            .memcpy_dtod_async(buf_b.ptr(), buf_a.ptr(), 4096, stream.handle())
            .expect("DtoD");
        driver
            .memcpy_dtoh_async(&mut dst, buf_b.ptr(), stream.handle())
            .expect("DtoH");
        stream.synchronize().expect("stream sync");

        assert_eq!(src, dst);
    }

    fn upload_nchw_pattern(
        driver: &CudaDriver,
        ptr: cuda_types::CuDevicePtr,
        w: u32,
        h: u32,
        dtype: TensorDtype,
        x_shift: f32,
        stream: cuda_types::CuStreamHandle,
    ) {
        let plane = (w * h) as usize;
        let mut f32_buf = vec![0.0f32; 3 * plane];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) as usize;
                let xf = x as f32 / w.max(1) as f32;
                let yf = y as f32 / h.max(1) as f32;
                let bar = if (x as f32 - x_shift).abs() < 12.0 {
                    0.85
                } else {
                    0.05
                };
                f32_buf[idx] = (0.15 + 0.6 * xf + bar).clamp(0.0, 1.0);
                f32_buf[plane + idx] = (0.1 + 0.7 * yf + 0.5 * bar).clamp(0.0, 1.0);
                f32_buf[2 * plane + idx] = (0.2 + 0.5 * (1.0 - xf) + 0.3 * bar).clamp(0.0, 1.0);
            }
        }
        match dtype {
            TensorDtype::Fp32 => {
                driver
                    .memcpy_htod_async(ptr, &f32_buf, stream)
                    .expect("upload fp32 pattern");
            }
            TensorDtype::Fp16 => {
                let f16_buf: Vec<u16> = f32_buf.into_iter().map(f32_to_f16).collect();
                driver
                    .memcpy_htod_async(ptr, &f16_buf, stream)
                    .expect("upload fp16 pattern");
            }
        }
    }

    fn download_nchw_stats(
        driver: &CudaDriver,
        ptr: cuda_types::CuDevicePtr,
        w: u32,
        h: u32,
        dtype: TensorDtype,
        stream: cuda_types::CuStreamHandle,
    ) -> (f32, f32, f32, usize, Vec<f32>) {
        let elems = 3usize * w as usize * h as usize;
        let f32_vals: Vec<f32> = match dtype {
            TensorDtype::Fp32 => {
                let mut buf = vec![0.0f32; elems];
                driver
                    .memcpy_dtoh_async(&mut buf, ptr, stream)
                    .expect("download fp32");
                driver.synchronize_stream(stream).expect("sync");
                buf
            }
            TensorDtype::Fp16 => {
                let mut buf = vec![0u16; elems];
                driver
                    .memcpy_dtoh_async(&mut buf, ptr, stream)
                    .expect("download fp16");
                driver.synchronize_stream(stream).expect("sync");
                buf.into_iter().map(f16_to_f32).collect()
            }
        };

        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        let mut sum = 0.0f64;
        let mut nonzero = 0usize;
        for &v in &f32_vals {
            assert!(v.is_finite(), "non-finite output value detected: {v}");
            if v < min_v {
                min_v = v;
            }
            if v > max_v {
                max_v = v;
            }
            if v.abs() > 1e-4 {
                nonzero += 1;
            }
            sum += v as f64;
        }
        let mean = (sum / elems as f64) as f32;
        (min_v, max_v, mean, nonzero, f32_vals)
    }

    #[test]
    fn ort_runtime_and_providers() {
        let dll = runtime_dir().join("onnxruntime.dll");
        assert!(
            dll.exists(),
            "missing onnxruntime.dll at {} (waiting for assets-ops)",
            dll.display()
        );
        let rt = OrtRuntime::global().expect("load OrtRuntime");
        let eps = rt.available_providers().expect("available providers");
        println!(
            "[ORT] version={} api_version={} providers={:?} build={}",
            rt.ort_version(),
            rt.api_version(),
            eps,
            rt.build_info()
        );
        assert!(
            eps.iter().any(|p| p == "CUDAExecutionProvider"),
            "CUDAExecutionProvider missing: {eps:?}"
        );
        assert!(
            eps.iter().any(|p| p == "TensorrtExecutionProvider"),
            "TensorrtExecutionProvider missing: {eps:?}"
        );
    }

    #[test]
    fn rife_graph_rotating_outputs_and_resolution_changes_match_dynamic() {
        let driver = CudaDriver::global().unwrap();
        let stream = driver.create_stream().unwrap();
        let s = stream.handle();
        let mut cfg = SessionConfig::with_stream(s);
        cfg.trt_cuda_graph_enable = true;
        let mut graph = RifeRunner::load_with_config(cfg).unwrap();
        let mut dynamic = RifeRunner::load_default(s).unwrap();
        assert!(graph.session().uses_trt_graph());
        let max = 3 * 1280 * 768 * 2;
        let alloc = || CudaVramBuffer::new(driver.clone(), max).unwrap();
        let frames = [alloc(), alloc(), alloc()];
        let targets = [alloc(), alloc()];
        let reference = alloc();
        for (w,h) in [(1280,720), (640,360), (1280,720)] {
            let (pw,ph) = graph.padded_dims(w,h).unwrap();
            let len = (pw*ph*3) as usize;
            for (i, f) in frames.iter().enumerate() {
                upload_nchw_pattern(&driver, f.ptr(), pw, ph, TensorDtype::Fp16, 170.0*i as f32, s);
            }
            for i in 0..6 {
                let t = [0.25,0.5,0.75][i%3];
                let target = targets[i%2].ptr();
                driver.memset_d16_async(target, 0x7e00, max/2, s).unwrap();
                for (runner, dst) in [(&mut dynamic,reference.ptr()),(&mut graph,target)] {
                    runner.run_with_ptrs(frames[i%3].ptr(), frames[(i+1)%3].ptr(), dst, pw, ph, t, s, false).unwrap();
                }
                let mut actual = vec![0u16;max/2];
                let mut expected = vec![0u16;len];
                driver.memcpy_dtoh_async(&mut actual,target,s).unwrap();
                driver.memcpy_dtoh_async(&mut expected,reference.ptr(),s).unwrap();
                stream.synchronize().unwrap();
                assert!(actual[..len] == expected, "stale graph output at {w}x{h}, step {i}");
                assert!(actual[len..].iter().all(|v| *v == 0x7e00));
            }
            if w == 640 { assert!(!graph.session().uses_trt_graph()); }
        }
    }

    #[test]
    fn ort_sr_runner_zero_copy_640x360_and_1280x720() {
        let manifest = ModelsManifest::load_default().expect("load manifest");
        let sr_path = manifest.resolve_sr_path();
        assert!(
            sr_path.exists(),
            "missing SR ONNX model at {}",
            sr_path.display()
        );
        assert!(
            models_dir().exists(),
            "missing models dir at {}",
            models_dir().display()
        );

        let driver = CudaDriver::global().expect("CUDA driver");
        let stream = driver.create_stream().expect("CUDA stream");

        let mut sr = SrRunner::load_default(stream.handle()).expect("init SrRunner");
        assert_eq!(sr.active_ep(), "TensorRT FP16");
        println!(
            "[SR] active_ep={} input_dtype={:?} output_dtype={:?} order={:?} scale={} align={}",
            sr.active_ep(),
            sr.input_dtype(),
            sr.output_dtype(),
            sr.channel_order(),
            sr.scale(),
            sr.align_multiple()
        );

        for (w, h) in [
            (640u32, 360u32),
            (1280u32, 720u32),
            (1920u32, 1080u32),
        ] {
            let layout = sr.prepare(w, h).expect("prepare SR buffers");
            upload_nchw_pattern(
                &driver,
                layout.input_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                w as f32 * 0.4,
                stream.handle(),
            );

            // Warmup (also triggers TensorRT engine compile + disk cache on first run)
            let warmup = sr.run(stream.handle(), true).expect("SR warmup");
            let mut sum_ms = 0.0f32;
            const ITERS: u32 = 5;
            let mut last_ep = warmup.active_ep;
            for _ in 0..ITERS {
                let st = sr.run(stream.handle(), true).expect("SR timed run");
                sum_ms += st.gpu_ms;
                last_ep = st.active_ep;
            }
            let avg_ms = sum_ms / ITERS as f32;
            let fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };

            let (min_v, max_v, mean_v, nonzero, _) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.output_padded_width,
                layout.output_padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            println!(
                "[SR {w}x{h} -> {}x{} (padded {}x{})] ep={last_ep} warmup_gpu_ms={:.2} avg_gpu_ms={:.2} fps={fps:.1} min={:.4} max={:.4} mean={:.4} nonzero={}",
                layout.output_logical_width,
                layout.output_logical_height,
                layout.output_padded_width,
                layout.output_padded_height,
                warmup.gpu_ms,
                avg_ms,
                min_v,
                max_v,
                mean_v,
                nonzero
            );
            assert_eq!(last_ep, "TensorRT FP16");
            assert!(nonzero > 1000, "SR output unexpectedly empty");
            assert!(max_v > min_v + 0.05, "SR output lacks dynamic range");
        }
        // CachedIoBinding: 3 distinct resolutions -> 3 misses (warmup) + 15 hits (ITERS*3).
        println!(
            "[SR] CachedIoBinding hits={} misses={} cached_slots={}",
            sr.session().io_binding_hits(),
            sr.session().io_binding_misses(),
            sr.session().cached_binding_count()
        );
        assert!(
            sr.session().io_binding_hits() >= 15,
            "expected CachedIoBinding hits on repeated SR frames"
        );

        if sr.active_ep() == "TensorRT FP16" {
            let cache_entries = std::fs::read_dir(trt_cache_dir())
                .map(|d| d.count())
                .unwrap_or(0);
            println!("[SR] trt_cache_dir entries={cache_entries}");
            assert!(cache_entries > 0, "expected TRT engine cache files");
        }
    }

    #[test]
    fn ort_sr_ultra_tier_zero_copy_720p_and_1080p() {
        let manifest = ModelsManifest::load_default().expect("load manifest");
        let ultra_path = manifest.resolve_sr_path_for_tier(SrModelTier::Ultra);
        assert!(
            ultra_path.exists(),
            "missing SR Ultra ONNX model at {}",
            ultra_path.display()
        );

        let driver = CudaDriver::global().expect("CUDA driver");
        let stream = driver.create_stream().expect("CUDA stream");

        let mut sr = SrRunner::load_for_tier(SrModelTier::Ultra, stream.handle())
            .expect("init SrRunner::Ultra");
        assert_eq!(sr.active_ep(), "TensorRT FP16");
        assert_eq!(sr.input_dtype(), TensorDtype::Fp16);
        assert_eq!(sr.output_dtype(), TensorDtype::Fp16);
        println!(
            "[SR-ULTRA] path={} ep={} input_dtype={:?} output_dtype={:?} scale={} align={}",
            ultra_path.display(),
            sr.active_ep(),
            sr.input_dtype(),
            sr.output_dtype(),
            sr.scale(),
            sr.align_multiple()
        );

        for (w, h) in [(1280u32, 720u32), (1920u32, 1080u32)] {
            let layout = sr.prepare(w, h).expect("prepare SR Ultra buffers");
            upload_nchw_pattern(
                &driver,
                layout.input_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                w as f32 * 0.35,
                stream.handle(),
            );

            let warmup = sr.run(stream.handle(), true).expect("SR Ultra warmup");
            let mut sum_ms = 0.0f32;
            const ITERS: u32 = 5;
            let mut last_ep = warmup.active_ep;
            for _ in 0..ITERS {
                let st = sr.run(stream.handle(), true).expect("SR Ultra timed run");
                sum_ms += st.gpu_ms;
                last_ep = st.active_ep;
            }
            let avg_ms = sum_ms / ITERS as f32;
            let fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };

            let (min_v, max_v, mean_v, nonzero, _) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.output_padded_width,
                layout.output_padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            println!(
                "[SR-ULTRA {w}x{h} -> {}x{} (padded {}x{})] ep={last_ep} warmup_gpu_ms={:.2} avg_gpu_ms={:.2} fps={fps:.1} min={:.4} max={:.4} mean={:.4} nonzero={}",
                layout.output_logical_width,
                layout.output_logical_height,
                layout.output_padded_width,
                layout.output_padded_height,
                warmup.gpu_ms,
                avg_ms,
                min_v,
                max_v,
                mean_v,
                nonzero
            );
            assert_eq!(last_ep, "TensorRT FP16");
            assert!(nonzero > 1000, "SR Ultra output unexpectedly empty");
            assert!(max_v > min_v + 0.05, "SR Ultra output lacks dynamic range");
        }
        assert!(
            sr.session().io_binding_hits() >= 10,
            "expected CachedIoBinding hits on repeated SR Ultra frames"
        );
    }

    #[test]
    fn ort_rife_runner_zero_copy() {
        let manifest = ModelsManifest::load_default().expect("load manifest");
        let rife_path = manifest.resolve_rife_path();
        assert!(
            rife_path.exists(),
            "missing RIFE ONNX model at {}",
            rife_path.display()
        );

        let driver = CudaDriver::global().expect("CUDA driver");
        let stream = driver.create_stream().expect("CUDA stream");

        let mut rife = RifeRunner::load_default(stream.handle()).expect("init RifeRunner");
        assert_eq!(rife.active_ep(), "TensorRT FP16");
        assert_eq!(rife.schema(), RifeSchemaKind::Packed11Ch);
        println!(
            "[RIFE] active_ep={} schema={:?} input_dtype={:?} output_dtype={:?} order={:?} align={}",
            rife.active_ep(),
            rife.schema(),
            rife.input_dtype(),
            rife.output_dtype(),
            rife.channel_order(),
            rife.align_multiple()
        );

        for (w, h) in [
            (640u32, 360u32),
            (1280u32, 720u32),
            (1920u32, 1080u32),
        ] {
            let layout = rife.prepare(w, h).expect("prepare RIFE buffers");
            upload_nchw_pattern(
                &driver,
                layout.frame0_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                w as f32 * 0.30,
                stream.handle(),
            );
            upload_nchw_pattern(
                &driver,
                layout.frame1_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                w as f32 * 0.50,
                stream.handle(),
            );

            let warmup = rife.run(0.5, stream.handle(), true).expect("RIFE warmup");
            let mut sum_ms = 0.0f32;
            const ITERS: u32 = 5;
            let mut last_ep = warmup.active_ep;
            for _ in 0..ITERS {
                let st = rife
                    .run(0.5, stream.handle(), true)
                    .expect("RIFE timed run");
                sum_ms += st.gpu_ms;
                last_ep = st.active_ep;
            }
            let avg_ms = sum_ms / ITERS as f32;
            let fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };

            let (min_v, max_v, mean_v, nonzero, _) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            println!(
                "[RIFE {w}x{h} (padded {}x{})] ep={last_ep} warmup_gpu_ms={:.2} avg_gpu_ms={:.2} fps={fps:.1} min={:.4} max={:.4} mean={:.4} nonzero={}",
                layout.padded_width,
                layout.padded_height,
                warmup.gpu_ms,
                avg_ms,
                min_v,
                max_v,
                mean_v,
                nonzero
            );
            assert_eq!(last_ep, "TensorRT FP16");
            assert!(nonzero > 1000, "RIFE output unexpectedly empty");
            assert!(max_v > min_v + 0.05, "RIFE output lacks dynamic range");

            // Verify interpolated mid-frame differs from both frame0 and frame1 (true temporal blend/flow).
            let (_, _, _, _, out_host) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            let (_, _, _, _, f0_host) = download_nchw_stats(
                &driver,
                layout.frame0_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                stream.handle(),
            );
            let (_, _, _, _, f1_host) = download_nchw_stats(
                &driver,
                layout.frame1_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                stream.handle(),
            );
            let diff0: f32 = out_host
                .iter()
                .zip(&f0_host)
                .map(|(a, b)| (a - b).abs())
                .sum::<f32>()
                / out_host.len() as f32;
            let diff1: f32 = out_host
                .iter()
                .zip(&f1_host)
                .map(|(a, b)| (a - b).abs())
                .sum::<f32>()
                / out_host.len() as f32;
            println!(
                "[RIFE {w}x{h}] mean_abs_diff_vs_f0={diff0:.4} mean_abs_diff_vs_f1={diff1:.4}"
            );
            assert!(diff0 > 0.005, "RIFE output matches frame0 unchanged");
            assert!(diff1 > 0.005, "RIFE output matches frame1 unchanged");
        }
        println!(
            "[RIFE] CachedIoBinding hits={} misses={} cached_slots={}",
            rife.session().io_binding_hits(),
            rife.session().io_binding_misses(),
            rife.session().cached_binding_count()
        );
        assert!(
            rife.session().io_binding_hits() >= 15,
            "expected CachedIoBinding hits on repeated RIFE frames"
        );
    }

    #[test]
    fn ort_rife_uhd_2k_and_4k_with_continuous_timestep() {
        let manifest = ModelsManifest::load_default().expect("load manifest");
        let rife_path = manifest.resolve_rife_path();
        if !rife_path.exists() {
            return;
        }
        let Ok(driver) = CudaDriver::global() else {
            return;
        };
        let stream = driver.create_stream().expect("CUDA stream");

        let mut rife = RifeRunner::load_for_profile(RifeProfileTier::Uhd4k, stream.handle())
            .expect("init RifeRunner Uhd4k");
        assert_eq!(rife.profile_tier(), RifeProfileTier::Uhd4k);
        assert!(rife.supports_continuous_timestep());

        // Continuous timestep test at 1080p (t = 1/3 vs t = 2/3 must produce distinct interpolated frames).
        {
            let layout = rife.prepare(1920, 1080).expect("prepare 1080p UHD RIFE");
            upload_nchw_pattern(
                &driver,
                layout.frame0_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                400.0,
                stream.handle(),
            );
            upload_nchw_pattern(
                &driver,
                layout.frame1_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                760.0,
                stream.handle(),
            );
            let _ = rife
                .run(1.0 / 3.0, stream.handle(), true)
                .expect("run t=1/3");
            let (_, _, _, nz_t1, t1_host) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            let _ = rife
                .run(2.0 / 3.0, stream.handle(), true)
                .expect("run t=2/3");
            let (_, _, _, nz_t2, t2_host) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            assert!(nz_t1 > 1000 && nz_t2 > 1000);
            let diff_t1_t2: f32 = t1_host
                .iter()
                .zip(&t2_host)
                .map(|(a, b)| (a - b).abs())
                .sum::<f32>()
                / t1_host.len() as f32;
            assert!(
                diff_t1_t2 > 0.002,
                "expected distinct outputs for t=1/3 and t=2/3, diff={diff_t1_t2}"
            );
        }

        // 2K (2560x1440) and 4K (3840x2160) RIFE zero-copy execution under Uhd4k profile.
        for (w, h) in [(2560u32, 1440u32), (3840u32, 2160u32)] {
            let layout = rife.prepare(w, h).expect("prepare 2K/4K RIFE buffers");
            upload_nchw_pattern(
                &driver,
                layout.frame0_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                w as f32 * 0.25,
                stream.handle(),
            );
            upload_nchw_pattern(
                &driver,
                layout.frame1_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.input_dtype,
                w as f32 * 0.45,
                stream.handle(),
            );
            let st = rife.run(0.5, stream.handle(), true).expect("UHD RIFE run");
            let (min_v, max_v, _, nonzero, _) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            println!(
                "[RIFE-UHD {w}x{h} pad {}x{}] ep={} gpu_ms={:.2} nonzero={nonzero}",
                layout.padded_width, layout.padded_height, st.active_ep, st.gpu_ms
            );
            assert_eq!(st.active_ep, "TensorRT FP16");
            assert!(nonzero > 1000 && max_v > min_v + 0.05);
        }
    }

    #[test]
    fn ort_trt_to_cuda_runtime_fallback_and_external_ptrs() {
        let manifest = ModelsManifest::load_default().expect("load manifest");
        let sr_path = manifest.resolve_sr_path();
        let rife_path = manifest.resolve_rife_path();
        assert!(sr_path.exists() && rife_path.exists());

        let driver = CudaDriver::global().expect("CUDA driver");
        let stream = driver.create_stream().expect("CUDA stream");

        // 1. Force TensorRT shape-profile mismatch so TensorRT session creation succeeds,
        //    then first runtime shape (640x368) fails TRT and triggers automatic CUDA EP fallback.
        let mut fallback_cfg = SessionConfig::with_stream(stream.handle());
        fallback_cfg.ep_policy = EpPolicy::TensorRtFirst;
        fallback_cfg.trt_cache_dir = None;
        fallback_cfg.trt_extra_options = vec![
            (
                "trt_profile_min_shapes".to_string(),
                "input:1x3x16x16".to_string(),
            ),
            (
                "trt_profile_opt_shapes".to_string(),
                "input:1x3x16x16".to_string(),
            ),
            (
                "trt_profile_max_shapes".to_string(),
                "input:1x3x16x16".to_string(),
            ),
        ];

        let mut sr_fb = SrRunner::from_path(&sr_path, manifest.sr.as_ref(), fallback_cfg)
            .expect("create SR session with TRT-first policy");
        let layout = sr_fb.prepare(640, 360).expect("prepare");
        upload_nchw_pattern(
            &driver,
            layout.input_ptr,
            layout.padded_width,
            layout.padded_height,
            layout.input_dtype,
            256.0,
            stream.handle(),
        );
        let stats = sr_fb
            .run(stream.handle(), true)
            .expect("SR should fall back cleanly to CUDA EP");
        assert_eq!(sr_fb.active_ep(), "CUDA EP");
        assert_eq!(stats.active_ep, "CUDA EP");
        let (_, max_v, mean_v, nonzero, _) = download_nchw_stats(
            &driver,
            layout.output_ptr,
            layout.output_padded_width,
            layout.output_padded_height,
            layout.output_dtype,
            stream.handle(),
        );
        println!(
            "[SR Fallback] active_ep={} gpu_ms={:.2} max={max_v:.4} mean={mean_v:.4} nonzero={nonzero}",
            sr_fb.active_ep(),
            stats.gpu_ms
        );
        assert!(nonzero > 1000);

        // 2. External caller-owned VRAM CuDevicePtr zero-copy IoBinding (SR + RIFE under CUDA EP).
        let mut cuda_cfg = SessionConfig::with_stream(stream.handle());
        cuda_cfg.ep_policy = EpPolicy::CudaOnly;
        let mut rife_cuda = RifeRunner::from_path(&rife_path, manifest.rife.as_ref(), cuda_cfg)
            .expect("init RIFE CUDA EP");
        assert_eq!(rife_cuda.active_ep(), "CUDA EP");

        let (pw, ph) = rife_cuda.padded_dims(640, 360).expect("padded dims");
        let elem_sz = match rife_cuda.input_dtype() {
            TensorDtype::Fp16 => 2usize,
            TensorDtype::Fp32 => 4usize,
        };
        let bytes = 3usize * pw as usize * ph as usize * elem_sz;
        let ext_f0 = CudaVramBuffer::new(driver.clone(), bytes).expect("ext f0");
        let ext_f1 = CudaVramBuffer::new(driver.clone(), bytes).expect("ext f1");
        let ext_out = CudaVramBuffer::new(driver.clone(), bytes).expect("ext out");

        upload_nchw_pattern(
            &driver,
            ext_f0.ptr(),
            pw,
            ph,
            rife_cuda.input_dtype(),
            180.0,
            stream.handle(),
        );
        upload_nchw_pattern(
            &driver,
            ext_f1.ptr(),
            pw,
            ph,
            rife_cuda.input_dtype(),
            300.0,
            stream.handle(),
        );
        let r_stats = rife_cuda
            .run_with_ptrs(
                ext_f0.ptr(),
                ext_f1.ptr(),
                ext_out.ptr(),
                pw,
                ph,
                0.5,
                stream.handle(),
                true,
            )
            .expect("RIFE run_with_ptrs");
        let (_, r_max, r_mean, r_nz, _) = download_nchw_stats(
            &driver,
            ext_out.ptr(),
            pw,
            ph,
            rife_cuda.output_dtype(),
            stream.handle(),
        );
        println!(
            "[RIFE External VRAM Ptrs] ep={} gpu_ms={:.2} max={r_max:.4} mean={r_mean:.4} nonzero={r_nz}",
            r_stats.active_ep,
            r_stats.gpu_ms
        );
        assert!(r_nz > 1000);

        if rife_cuda.schema() == RifeSchemaKind::Packed11Ch {
            let (a, b) = rife_cuda.staged_pair(pw, ph).unwrap();
            assert!(rife_cuda.staged_pair(pw, ph + 1).is_none());
            let mut render = |left, right| {
                rife_cuda.run_with_ptrs(
                    left, right, ext_out.ptr(), pw, ph, 0.75, stream.handle(), true,
                ).unwrap();
                let mut out = vec![0u8; bytes];
                driver.memcpy_dtoh_async(&mut out, ext_out.ptr(), stream.handle()).unwrap();
                driver.synchronize_stream(stream.handle()).unwrap();
                out
            };
            let staged = render(a, b);
            assert!(staged == render(ext_f0.ptr(), ext_f1.ptr()));
            assert!(staged != render(ext_f1.ptr(), ext_f0.ptr()));
            assert!(staged != render(a, b), "new pair must replace the old contents");
        }

        // 3. Error recovery (bad pointer leaves IoBinding clean so next valid run succeeds) +
        //    from_existing_context preserves caller primary CUcontext without releasing it on drop.
        assert!(matches!(
            sr_fb.run_with_ptrs(
                cuda_types::CuDevicePtr(0),
                cuda_types::CuDevicePtr(0),
                640,
                368,
                stream.handle(),
                false,
            ),
            Err(AiError::BufferTooSmall { .. })
        ));
        let stats_after_err = sr_fb
            .run(stream.handle(), false)
            .expect("SR run succeeds after prior error clears IoBinding");
        assert_eq!(stats_after_err.active_ep, "CUDA EP");

        let borrowed = CudaDriver::from_existing_context(driver.context_handle())
            .expect("borrow existing CUDA context");
        assert_eq!(borrowed.context_handle(), driver.context_handle());
        let borrowed_buf = CudaVramBuffer::new(borrowed.clone(), 1024).expect("alloc in borrowed ctx");
        borrowed.ensure_current().expect("ensure current in borrowed ctx");
        drop(borrowed_buf);
        drop(borrowed);
        let post_drop_buf = CudaVramBuffer::new(driver.clone(), 1024)
            .expect("caller primary ctx remains active after borrowed driver drop");
        drop(post_drop_buf);
    }
}
