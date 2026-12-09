pub use cuda_types as types;

pub mod cuda_driver;
pub mod error;
pub mod manifest;
pub mod ort_ffi;
pub mod runners;
pub mod session;

pub use cuda_driver::{f16_to_f32, f32_to_f16, CudaDriver, CudaEvent, CudaStream, CudaVramBuffer};
pub use error::{AiError, Result};
pub use manifest::{ChannelOrder, ModelManifestEntry, ModelsManifest, RifeInputLayout};
pub use ort_ffi::{register_runtime_dll_directory, OnnxTensorElementDataType, OrtRuntime};
pub use runners::{
    default_ep_policy, InferenceStats, RifeFrameLayout, RifeRunner, RifeSchemaKind, SrFrameLayout,
    SrRunner,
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
        println!(
            "[SR] active_ep={} input_dtype={:?} output_dtype={:?} order={:?} scale={} align={}",
            sr.active_ep(),
            sr.input_dtype(),
            sr.output_dtype(),
            sr.channel_order(),
            sr.scale(),
            sr.align_multiple()
        );

        for (w, h) in [(640u32, 360u32), (1280u32, 720u32)] {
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

            // Warmup (also triggers TensorRT engine compile + disk cache on first shape)
            let warmup = sr.run(stream.handle(), true).expect("SR warmup");
            let mut sum_ms = 0.0f32;
            const ITERS: u32 = 3;
            let mut last_ep = warmup.active_ep;
            for _ in 0..ITERS {
                let st = sr.run(stream.handle(), true).expect("SR timed run");
                sum_ms += st.gpu_ms;
                last_ep = st.active_ep;
            }
            let avg_ms = sum_ms / ITERS as f32;

            let (min_v, max_v, mean_v, nonzero, _) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.output_padded_width,
                layout.output_padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            println!(
                "[SR {w}x{h} -> {}x{} (padded {}x{})] ep={last_ep} warmup_gpu_ms={:.2} avg_gpu_ms={:.2} min={:.4} max={:.4} mean={:.4} nonzero={}",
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
            assert!(nonzero > 1000, "SR output unexpectedly empty");
            assert!(max_v > min_v + 0.05, "SR output lacks dynamic range");
        }

        if sr.active_ep() == "TensorRT FP16" {
            let cache_entries = std::fs::read_dir(trt_cache_dir())
                .map(|d| d.count())
                .unwrap_or(0);
            println!("[SR] trt_cache_dir entries={cache_entries}");
            assert!(cache_entries > 0, "expected TRT engine cache files");
        }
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
        println!(
            "[RIFE] active_ep={} schema={:?} input_dtype={:?} output_dtype={:?} order={:?} align={}",
            rife.active_ep(),
            rife.schema(),
            rife.input_dtype(),
            rife.output_dtype(),
            rife.channel_order(),
            rife.align_multiple()
        );

        for (w, h) in [(640u32, 360u32), (1280u32, 720u32)] {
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
            const ITERS: u32 = 3;
            let mut last_ep = warmup.active_ep;
            for _ in 0..ITERS {
                let st = rife
                    .run(0.5, stream.handle(), true)
                    .expect("RIFE timed run");
                sum_ms += st.gpu_ms;
                last_ep = st.active_ep;
            }
            let avg_ms = sum_ms / ITERS as f32;

            let (min_v, max_v, mean_v, nonzero, _) = download_nchw_stats(
                &driver,
                layout.output_ptr,
                layout.padded_width,
                layout.padded_height,
                layout.output_dtype,
                stream.handle(),
            );
            println!(
                "[RIFE {w}x{h} (padded {}x{})] ep={last_ep} warmup_gpu_ms={:.2} avg_gpu_ms={:.2} min={:.4} max={:.4} mean={:.4} nonzero={}",
                layout.padded_width,
                layout.padded_height,
                warmup.gpu_ms,
                avg_ms,
                min_v,
                max_v,
                mean_v,
                nonzero
            );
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
