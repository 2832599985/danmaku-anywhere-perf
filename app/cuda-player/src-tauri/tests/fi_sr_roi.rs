//! GPU parity & diagnostic tests for FI + AI SR ROI partial updates (keyframes, subframes, Hybrid).
use cuda_types::{
    ColorMatrix, CompareConfig, DecodedGpuFrame, EnhanceConfig, FiMode, FiResolution, PixelFormat,
    SrMode, SrQuality, TargetScale,
};
use danmaku_cuda_player_lib::pipeline::{GpuVideoPipeline, PaceAction};
use std::time::Instant;

const W: usize = 1920;
const H: usize = 1080;

fn make_base_scene() -> (Vec<u8>, Vec<u8>) {
    let mut y = vec![0u8; W * H];
    for row in 0..H {
        for col in 0..W {
            // Smooth anime-like textured background with diagonal gradients & soft cel blocks.
            let bx = (col / 64) as usize;
            let by = (row / 64) as usize;
            let base = 42 + ((bx * 19 + by * 31) % 90);
            let grad = ((col * 3 + row * 5) / 47) % 36;
            y[row * W + col] = (base + grad).clamp(24, 210) as u8;
        }
    }
    let mut uv = vec![128u8; W * H / 2];
    for row in 0..(H / 2) {
        for col in 0..(W / 2) {
            let idx = row * W + col * 2;
            uv[idx] = (112 + ((col / 32 + row / 32) * 7) % 32) as u8;
            uv[idx + 1] = (120 + ((col / 48 + row / 24) * 5) % 28) as u8;
        }
    }
    (y, uv)
}

fn draw_box(y: &mut [u8], x0: usize, y0: usize, bw: usize, bh: usize, phase: usize) {
    let x1 = (x0 + bw).min(W);
    let y1 = (y0 + bh).min(H);
    for row in y0..y1 {
        for col in x0..x1 {
            let border = row < y0 + 4 || row + 4 >= y1 || col < x0 + 4 || col + 4 >= x1;
            let val = if border {
                28u8
            } else {
                let stripe = ((col - x0 + phase * 11) / 16 + (row - y0) / 16) % 2;
                if stripe == 0 { 208u8 } else { 156u8 }
            };
            y[row * W + col] = val;
        }
    }
}

/// Builds a 9-frame 1080p sequence covering:
/// - Frame 0: initial frame (box at (240, 220))
/// - Frames 1..4: local 320x192 motion shifting right/down (hits keyframe ROI!)
/// - Frame 5: identical held frame (= Frame 4, hits held-frame zero-SR reuse!)
/// - Frame 6: corner/edge motion touching (0, 0) (tests edge guard handling)
/// - Frame 7: bottom-right edge motion touching (W-240, H-180)
/// - Frame 8: full-screen scene change (forces full-frame update)
fn build_test_sequence() -> (Vec<Vec<u8>>, Vec<u8>) {
    let (base_y, uv) = make_base_scene();
    let mut frames = Vec::with_capacity(9);

    let placements: &[(usize, usize, usize, usize, usize, bool)] = &[
        (240, 220, 320, 192, 0, false),
        (256, 224, 320, 192, 1, false),
        (272, 228, 320, 192, 2, false),
        (288, 232, 320, 192, 3, false),
        (304, 236, 320, 192, 4, false),
        (304, 236, 320, 192, 4, false), // exact held duplicate of frame 4
        (0, 0, 224, 160, 5, false),     // top-left edge
        (W - 224, H - 160, 224, 160, 6, false), // bottom-right edge
        (0, 0, W, H, 7, true),          // full-frame update
    ];

    for &(x0, y0, bw, bh, phase, invert_bg) in placements {
        let mut y = base_y.clone();
        if invert_bg {
            for p in &mut y {
                *p = 235u8.saturating_sub(*p).max(20);
            }
        }
        draw_box(&mut y, x0, y0, bw, bh, phase);
        frames.push(y);
    }
    (frames, uv)
}

fn max_channel_diff(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len(), "frame byte lengths differ");
    a.iter().zip(b.iter()).map(|(&x, &y)| x.abs_diff(y)).max().unwrap_or(0)
}

fn run_keyframe_sequence(
    p: &mut GpuVideoPipeline,
    frames: &[Vec<u8>],
    uv: &[u8],
    cfg: EnhanceConfig,
    budget_us: Option<i64>,
    roi_enabled: bool,
    tol_levels: u32,
) -> (Vec<Vec<u8>>, Vec<String>, danmaku_cuda_player_lib::pipeline::SrRoiStats) {
    let ctx = p.cuda_context().clone();
    let y_buf = ctx.alloc(W * H).unwrap();
    let uv_buf = ctx.alloc(W * H / 2).unwrap();
    uv_buf.upload_sync(uv).unwrap();

    p.reset_for_enhance_change();
    p.set_fi_sr_roi_enabled(roi_enabled);
    p.set_sr_roi_tolerance(tol_levels);
    p.reset_sr_roi_stats();

    let mut shots = Vec::with_capacity(frames.len());
    let mut eps = Vec::with_capacity(frames.len());
    for (idx, y_data) in frames.iter().enumerate() {
        y_buf.upload_sync(y_data).unwrap();
        let df = DecodedGpuFrame {
            luma_ptr: y_buf.raw_ptr(),
            chroma_ptr: uv_buf.raw_ptr(),
            pitch: W,
            width: W as u32,
            height: H as u32,
            format: PixelFormat::Nv12,
            color: ColorMatrix::Bt709Limited,
            pts_us: (idx as i64) * 41_667,
            duration_us: 41_667,
        };
        let step = p
            .process_and_present_enhance_budgeted(
                &df,
                cfg,
                24.0,
                CompareConfig::default(),
                0,
                true,
                budget_us,
                |_, _, _| PaceAction::Present,
            )
            .unwrap();
        p.synchronize_stream().unwrap();
        assert!(!step.interrupted);
        assert!(
            !step.active_ep.contains("fallback"),
            "unexpected fallback on frame {idx}: {}",
            step.active_ep
        );
        eps.push(step.active_ep);
        shots.push(p.capture_screenshot().unwrap().rgba);
    }
    let stats = p.sr_roi_stats();
    (shots, eps, stats)
}

/// Captures the interpolated subframe for `target_idx` after running frames `0..=target_idx`
/// continuously so subframe ROI state builds across preceding subframes.
fn capture_subframe_at(
    p: &mut GpuVideoPipeline,
    frames: &[Vec<u8>],
    uv: &[u8],
    cfg: EnhanceConfig,
    budget_us: Option<i64>,
    roi_enabled: bool,
    target_idx: usize,
) -> (Vec<u8>, String) {
    let ctx = p.cuda_context().clone();
    let y_buf = ctx.alloc(W * H).unwrap();
    let uv_buf = ctx.alloc(W * H / 2).unwrap();
    uv_buf.upload_sync(uv).unwrap();

    p.reset_for_enhance_change();
    p.set_fi_sr_roi_enabled(roi_enabled);
    p.set_sr_roi_tolerance(0);
    p.reset_sr_roi_stats();

    for idx in 0..target_idx {
        y_buf.upload_sync(&frames[idx]).unwrap();
        let df = DecodedGpuFrame {
            luma_ptr: y_buf.raw_ptr(),
            chroma_ptr: uv_buf.raw_ptr(),
            pitch: W,
            width: W as u32,
            height: H as u32,
            format: PixelFormat::Nv12,
            color: ColorMatrix::Bt709Limited,
            pts_us: (idx as i64) * 41_667,
            duration_us: 41_667,
        };
        p.process_and_present_enhance_budgeted(
            &df,
            cfg,
            24.0,
            CompareConfig::default(),
            0,
            true,
            budget_us,
            |_, _, _| PaceAction::Present,
        )
        .unwrap();
        p.synchronize_stream().unwrap();
    }

    y_buf.upload_sync(&frames[target_idx]).unwrap();
    let df = DecodedGpuFrame {
        luma_ptr: y_buf.raw_ptr(),
        chroma_ptr: uv_buf.raw_ptr(),
        pitch: W,
        width: W as u32,
        height: H as u32,
        format: PixelFormat::Nv12,
        color: ColorMatrix::Bt709Limited,
        pts_us: (target_idx as i64) * 41_667,
        duration_us: 41_667,
    };
    let step = p
        .process_and_present_enhance_budgeted(
            &df,
            cfg,
            24.0,
            CompareConfig::default(),
            0,
            true,
            budget_us,
            |_, is_sub, _| {
                if is_sub {
                    PaceAction::Present
                } else {
                    PaceAction::Interrupt
                }
            },
        )
        .unwrap();
    p.synchronize_stream().unwrap();
    assert_eq!(
        step.frames_presented, 1,
        "expected exactly 1 interpolated subframe at index {target_idx} (dup_skipped={}, scene_cut={})",
        step.dup_skipped, step.scene_cut_bypassed
    );
    (p.capture_screenshot().unwrap().rgba, step.active_ep)
}

#[test]
fn rife_720p_plus_span_1080p_roi_matches_full_zero_diff() {
    let Ok(mut p) = GpuVideoPipeline::new_offscreen(W as u32, H as u32) else {
        return;
    };
    let cfg = EnhanceConfig {
        sr_enabled: true,
        sr_quality: SrQuality::Quality,
        sr_mode: SrMode::Bb,
        target_scale: TargetScale::X2,
        fi_enabled: true,
        fi_mode: FiMode::Multiplier,
        fi_multiplier: 2,
        fi_resolution: FiResolution::P720,
        ..EnhanceConfig::default()
    };
    p.ensure_enhance_ready_for_frame(cfg, Some((W as u32, H as u32)));
    if !p.sr_roi_enabled() {
        eprintln!("Skipping: SPANF3 TensorRT ROI not available on this host");
        return;
    }

    let (frames, uv) = build_test_sequence();
    let (roi_kf, _eps_roi, stats_roi) =
        run_keyframe_sequence(&mut p, &frames, &uv, cfg, None, true, 0);
    let io_stats_after_roi = p.sr_runner_io_binding_stats();
    let vram_roi_bytes = p.allocated_buffer_bytes();

    let (full_kf, _eps_full, stats_full) =
        run_keyframe_sequence(&mut p, &frames, &uv, cfg, None, false, 0);

    println!(
        "[720p FI + 1080p SR] ROI stats (tol=0): kf(total={} held={} patch={} full={} avg_area={:.1}%) sub(total={} held={} patch={} full={} avg_area={:.1}%) io_bind={:?} buf_mib={:.2}",
        stats_roi.kf_total,
        stats_roi.kf_held,
        stats_roi.kf_patch,
        stats_roi.kf_full,
        if stats_roi.kf_patch > 0 { 100.0 * stats_roi.kf_patch_area_sum / stats_roi.kf_patch as f64 } else { 0.0 },
        stats_roi.sub_total,
        stats_roi.sub_held,
        stats_roi.sub_patch,
        stats_roi.sub_full,
        if stats_roi.sub_patch > 0 { 100.0 * stats_roi.sub_patch_area_sum / stats_roi.sub_patch as f64 } else { 0.0 },
        io_stats_after_roi,
        vram_roi_bytes as f64 / (1024.0 * 1024.0),
    );
    println!(
        "[720p FI + 1080p SR] Full-baseline stats: kf(total={} held={} patch={} full={}) sub(total={} held={} patch={} full={})",
        stats_full.kf_total, stats_full.kf_held, stats_full.kf_patch, stats_full.kf_full,
        stats_full.sub_total, stats_full.sub_held, stats_full.sub_patch, stats_full.sub_full,
    );

    assert!(stats_roi.kf_patch >= 4, "expected keyframe ROI patch hits, got {stats_roi:?}");
    assert!(stats_roi.kf_held >= 1, "expected keyframe held-frame hit, got {stats_roi:?}");
    assert_eq!(stats_full.kf_patch, 0);
    assert_eq!(stats_full.sub_patch, 0);

    for (i, (a, b)) in roi_kf.iter().zip(full_kf.iter()).enumerate() {
        let peak = max_channel_diff(a, b);
        println!("  [720p FI + 1080p SR] keyframe {i}: max_channel_diff={peak}");
        assert_eq!(peak, 0, "keyframe {i} diverged from forced full-frame render");
    }

    // Verify subframes 1..=4 (continuous local motion) and 6, 7 (edge motion) match bit-for-bit.
    for sub_idx in [1usize, 2, 3, 4, 6, 7] {
        let (sub_roi, _) = capture_subframe_at(&mut p, &frames, &uv, cfg, None, true, sub_idx);
        let (sub_full, _) = capture_subframe_at(&mut p, &frames, &uv, cfg, None, false, sub_idx);
        let peak = max_channel_diff(&sub_roi, &sub_full);
        println!("  [720p FI + 1080p SR] subframe {sub_idx}: max_channel_diff={peak}");
        assert_eq!(peak, 0, "subframe {sub_idx} diverged from forced full-frame render");
    }

    // Empirical probe: check subframe ROI behavior at tol=1 and tol=2 on the same static-bg motion clip.
    for tol in [1u32, 2] {
        let (tol_kf, _, st) = run_keyframe_sequence(&mut p, &frames, &uv, cfg, None, true, tol);
        let worst_kf = tol_kf
            .iter()
            .zip(full_kf.iter())
            .map(|(a, b)| max_channel_diff(a, b))
            .max()
            .unwrap_or(0);
        println!(
            "[720p FI + 1080p SR] tol={tol} probe: kf(held={} patch={} full={}) sub(held={} patch={} full={} avg_area={:.1}%) worst_kf_diff={worst_kf}",
            st.kf_held,
            st.kf_patch,
            st.kf_full,
            st.sub_held,
            st.sub_patch,
            st.sub_full,
            if st.sub_patch > 0 { 100.0 * st.sub_patch_area_sum / st.sub_patch as f64 } else { 0.0 },
        );
    }

    p.clear_black();
    p.release_all_enhance_sessions();
}

#[test]
fn rife_1080p_plus_span_1080p_roi_matches_full_zero_diff() {
    let Ok(mut p) = GpuVideoPipeline::new_offscreen(W as u32, H as u32) else {
        return;
    };
    let cfg = EnhanceConfig {
        sr_enabled: true,
        sr_quality: SrQuality::Quality,
        sr_mode: SrMode::A,
        target_scale: TargetScale::X2,
        fi_enabled: true,
        fi_mode: FiMode::Multiplier,
        fi_multiplier: 2,
        fi_resolution: FiResolution::P1080,
        ..EnhanceConfig::default()
    };
    p.ensure_enhance_ready_for_frame(cfg, Some((W as u32, H as u32)));
    if !p.sr_roi_enabled() {
        eprintln!("Skipping: SPANF3 TensorRT ROI not available on this host");
        return;
    }

    let (frames, uv) = build_test_sequence();
    let (roi_kf, _, stats_roi) = run_keyframe_sequence(&mut p, &frames, &uv, cfg, None, true, 0);
    let (full_kf, _, stats_full) = run_keyframe_sequence(&mut p, &frames, &uv, cfg, None, false, 0);

    println!(
        "[1080p FI + 1080p SR] ROI stats (tol=0): kf(total={} held={} patch={} full={} avg_area={:.1}%) sub(total={} held={} patch={} full={} avg_area={:.1}%)",
        stats_roi.kf_total,
        stats_roi.kf_held,
        stats_roi.kf_patch,
        stats_roi.kf_full,
        if stats_roi.kf_patch > 0 { 100.0 * stats_roi.kf_patch_area_sum / stats_roi.kf_patch as f64 } else { 0.0 },
        stats_roi.sub_total,
        stats_roi.sub_held,
        stats_roi.sub_patch,
        stats_roi.sub_full,
        if stats_roi.sub_patch > 0 { 100.0 * stats_roi.sub_patch_area_sum / stats_roi.sub_patch as f64 } else { 0.0 },
    );

    assert!(stats_roi.kf_patch >= 4, "expected native-FI keyframe ROI hits, got {stats_roi:?}");
    assert!(stats_roi.kf_held >= 1, "expected native-FI keyframe held hit, got {stats_roi:?}");
    assert_eq!(stats_full.kf_patch, 0);

    for (i, (a, b)) in roi_kf.iter().zip(full_kf.iter()).enumerate() {
        let peak = max_channel_diff(a, b);
        println!("  [1080p FI + 1080p SR] keyframe {i}: max_channel_diff={peak}");
        assert_eq!(peak, 0, "1080p FI keyframe {i} diverged from full-frame");
    }

    for sub_idx in [1usize, 2, 3, 6] {
        let (sub_roi, _) = capture_subframe_at(&mut p, &frames, &uv, cfg, None, true, sub_idx);
        let (sub_full, _) = capture_subframe_at(&mut p, &frames, &uv, cfg, None, false, sub_idx);
        let peak = max_channel_diff(&sub_roi, &sub_full);
        println!("  [1080p FI + 1080p SR] subframe {sub_idx}: max_channel_diff={peak}");
        assert_eq!(peak, 0, "1080p FI subframe {sub_idx} diverged from full-frame");
    }

    p.clear_black();
    p.release_all_enhance_sessions();
}

#[test]
fn hybrid_budgeted_roi_matches_full_zero_diff() {
    let Ok(mut p) = GpuVideoPipeline::new_offscreen(W as u32, H as u32) else {
        return;
    };
    let cfg = EnhanceConfig {
        sr_enabled: true,
        sr_quality: SrQuality::Quality,
        sr_mode: SrMode::A,
        target_scale: TargetScale::X2,
        fi_enabled: true,
        fi_mode: FiMode::Multiplier,
        fi_multiplier: 2,
        fi_resolution: FiResolution::P720,
        ..EnhanceConfig::default()
    };
    p.ensure_enhance_ready_for_frame(cfg, Some((W as u32, H as u32)));
    if !p.sr_roi_enabled() {
        eprintln!("Skipping: SPANF3 TensorRT ROI not available on this host");
        return;
    }

    // Prepend two full-frame-different warmup frames so budgeted mode enters Hybrid
    // (sr_overload_cooldown = 48: keyframe = AI SR, subframe = Anime4K) identically in both runs!
    let (seq, uv) = build_test_sequence();
    let mut f_init0 = seq[0].clone();
    for p in &mut f_init0 {
        *p = p.saturating_add(17).min(230);
    }
    let mut f_init1 = seq[0].clone();
    for p in &mut f_init1 {
        *p = p.saturating_sub(19).max(20);
    }

    // Budget starts at 48 ms (safely inside Hybrid Quality VL margin on RTX 4060 while still
    // triggering overload from full 2x SPANF3 ~60 ms) and falls back across other budgets if needed.
    // Optionally locks `required_tier` so ROI-on vs ROI-off always compare the exact same Anime4K tier.
    let warmup_into_hybrid = |p: &mut GpuVideoPipeline,
                              y_buf: &cuda_core::CudaBuffer,
                              uv_buf: &cuda_core::CudaBuffer,
                              required_tier: Option<SrQuality>|
     -> (i64, i64, SrQuality) {
        for budget in [48_000i64, 56_000, 41_667, 36_000] {
            p.reset_for_enhance_change();
            p.set_fi_sr_roi_enabled(false);
            p.set_sr_roi_tolerance(0);
            p.reset_sr_roi_stats();
            let mut pts = 0i64;
            for warm_idx in 0..6usize {
                // Keep this parity test deterministic. It verifies ROI output
                // equivalence, not the host GPU's instantaneous overload policy.
                // The real-time policy is covered by bench:pacing and the
                // production telemetry path.
                p.timing_ring_for_test_set(6.2, 22.5, 2.0);
                let src = if warm_idx % 2 == 0 { &f_init0 } else { &f_init1 };
                y_buf.upload_sync(src).unwrap();
                let df = DecodedGpuFrame {
                    luma_ptr: y_buf.raw_ptr(),
                    chroma_ptr: uv_buf.raw_ptr(),
                    pitch: W,
                    width: W as u32,
                    height: H as u32,
                    format: PixelFormat::Nv12,
                    color: ColorMatrix::Bt709Limited,
                    pts_us: pts,
                    duration_us: 41_667,
                };
                let st = p
                    .process_and_present_enhance_budgeted(
                        &df,
                        cfg,
                        24.0,
                        CompareConfig::default(),
                        0,
                        true,
                        Some(budget),
                        |_, _, _| PaceAction::Present,
                    )
                    .unwrap();
                p.synchronize_stream().unwrap();
                pts += 41_667;
                if st.active_ep.contains("Hybrid AI+Anime4K") {
                    let tier = p.sr_overload_tier();
                    if required_tier.is_none_or(|req| req == tier) {
                        return (budget, pts, tier);
                    }
                    break;
                }
                if st.active_ep.contains("(SR auto)") {
                    // Entered full Anime4K (budget too tight for Hybrid under current GPU load); retry next budget.
                    break;
                }
            }
        }
        panic!("failed to enter Hybrid AI+Anime4K (required_tier={required_tier:?}) during warmup");
    };

    let run_hybrid_test = |p: &mut GpuVideoPipeline, roi_enabled: bool, req_tier: Option<SrQuality>| {
        let ctx = p.cuda_context().clone();
        let y_buf = ctx.alloc(W * H).unwrap();
        let uv_buf = ctx.alloc(W * H / 2).unwrap();
        uv_buf.upload_sync(&uv).unwrap();

        let (budget, pts, tier) = warmup_into_hybrid(p, &y_buf, &uv_buf, req_tier);
        p.set_fi_sr_roi_enabled(roi_enabled);
        p.reset_sr_roi_stats();
        let mut shots = Vec::with_capacity(seq.len());
        let mut eps = Vec::with_capacity(seq.len());
        for (i, y_data) in seq.iter().enumerate() {
            y_buf.upload_sync(y_data).unwrap();
            let df = DecodedGpuFrame {
                luma_ptr: y_buf.raw_ptr(),
                chroma_ptr: uv_buf.raw_ptr(),
                pitch: W,
                width: W as u32,
                height: H as u32,
                format: PixelFormat::Nv12,
                color: ColorMatrix::Bt709Limited,
                pts_us: pts + (i as i64) * 41_667,
                duration_us: 41_667,
            };
            let st = p
                .process_and_present_enhance_budgeted(
                    &df,
                    cfg,
                    24.0,
                    CompareConfig::default(),
                    0,
                    true,
                    Some(budget),
                    |_, _, _| PaceAction::Present,
                )
                .unwrap();
            p.synchronize_stream().unwrap();
            assert!(
                st.active_ep.contains("Hybrid AI+Anime4K"),
                "expected Hybrid on test frame {i}, got {}",
                st.active_ep
            );
            eps.push(st.active_ep);
            shots.push(p.capture_screenshot().unwrap().rgba);
        }
        (shots, eps, p.sr_roi_stats(), tier)
    };

    let (roi_kf, eps_roi, stats_roi, kf_tier) = run_hybrid_test(&mut p, true, None);
    let (full_kf, eps_full, stats_full, kf_tier_full) = run_hybrid_test(&mut p, false, Some(kf_tier));
    assert_eq!(kf_tier, kf_tier_full);

    println!(
        "[Hybrid Budgeted] frames={} tier={kf_tier:?} | ROI stats: kf(total={} held={} patch={} full={} avg_area={:.1}%) sub(total={} patch={} full={})",
        roi_kf.len(),
        stats_roi.kf_total,
        stats_roi.kf_held,
        stats_roi.kf_patch,
        stats_roi.kf_full,
        if stats_roi.kf_patch > 0 { 100.0 * stats_roi.kf_patch_area_sum / stats_roi.kf_patch as f64 } else { 0.0 },
        stats_roi.sub_total,
        stats_roi.sub_patch,
        stats_roi.sub_full,
    );
    assert!(stats_roi.kf_patch >= 4, "expected Hybrid keyframe ROI patch hits, got {stats_roi:?}");
    assert!(stats_roi.kf_held >= 1, "expected Hybrid keyframe held hit, got {stats_roi:?}");
    assert_eq!(stats_roi.sub_total, 0, "Hybrid mode must not run AI SR on subframes");
    assert_eq!(stats_full.kf_patch, 0);

    for (i, (a, b)) in roi_kf.iter().zip(full_kf.iter()).enumerate() {
        let peak = max_channel_diff(a, b);
        assert_eq!(eps_roi[i], eps_full[i], "Hybrid EP mismatch at frame {i}");
        println!("  [Hybrid] keyframe {i}: ep={} max_channel_diff={peak}", eps_roi[i]);
        assert_eq!(peak, 0, "Hybrid keyframe {i} diverged from full-frame");
    }

    // Verify a Hybrid subframe (Anime4K + fi_details anchored on ROI-rendered keyframe) matches 0-diff!
    let capture_hybrid_sub = |p: &mut GpuVideoPipeline, roi_enabled: bool, req_tier: Option<SrQuality>| {
        let ctx = p.cuda_context().clone();
        let y_buf = ctx.alloc(W * H).unwrap();
        let uv_buf = ctx.alloc(W * H / 2).unwrap();
        uv_buf.upload_sync(&uv).unwrap();
        let (budget, pts, tier) = warmup_into_hybrid(p, &y_buf, &uv_buf, req_tier);
        p.set_fi_sr_roi_enabled(roi_enabled);
        for i in 0..3usize {
            y_buf.upload_sync(&seq[i]).unwrap();
            let df = DecodedGpuFrame {
                luma_ptr: y_buf.raw_ptr(), chroma_ptr: uv_buf.raw_ptr(), pitch: W,
                width: W as u32, height: H as u32, format: PixelFormat::Nv12,
                color: ColorMatrix::Bt709Limited, pts_us: pts + (i as i64) * 41_667, duration_us: 41_667,
            };
            p.process_and_present_enhance_budgeted(&df, cfg, 24.0, CompareConfig::default(), 0, true, Some(budget), |_, _, _| PaceAction::Present).unwrap();
            p.synchronize_stream().unwrap();
        }
        y_buf.upload_sync(&seq[3]).unwrap();
        let df = DecodedGpuFrame {
            luma_ptr: y_buf.raw_ptr(), chroma_ptr: uv_buf.raw_ptr(), pitch: W,
            width: W as u32, height: H as u32, format: PixelFormat::Nv12,
            color: ColorMatrix::Bt709Limited, pts_us: pts + 3 * 41_667, duration_us: 41_667,
        };
        let st = p.process_and_present_enhance_budgeted(&df, cfg, 24.0, CompareConfig::default(), 0, true, Some(budget), |_, is_sub, _| {
            if is_sub { PaceAction::Present } else { PaceAction::Interrupt }
        }).unwrap();
        p.synchronize_stream().unwrap();
        assert_eq!(st.frames_presented, 1);
        assert!(st.active_ep.contains("Hybrid AI+Anime4K"), "got {}", st.active_ep);
        (p.capture_screenshot().unwrap().rgba, st.active_ep, tier)
    };
    let (sub_roi, ep_sub_roi, sub_tier_roi) = capture_hybrid_sub(&mut p, true, Some(kf_tier));
    let (sub_full, ep_sub_full, sub_tier_full) = capture_hybrid_sub(&mut p, false, Some(kf_tier));
    assert_eq!(sub_tier_roi, sub_tier_full);
    assert_eq!(ep_sub_roi, ep_sub_full);
    let sub_peak = max_channel_diff(&sub_roi, &sub_full);
    println!("  [Hybrid] subframe 3 (tier={sub_tier_roi:?}): ep={ep_sub_roi} max_channel_diff={sub_peak}");
    assert_eq!(sub_peak, 0, "Hybrid subframe diverged from full-frame");

    p.clear_black();
    p.release_all_enhance_sessions();
}

#[test]
fn fi_sr_roi_paused_redraw_and_cache_invalidation() {
    let Ok(mut p) = GpuVideoPipeline::new_offscreen(W as u32, H as u32) else {
        return;
    };
    let cfg_720 = EnhanceConfig {
        sr_enabled: true,
        sr_quality: SrQuality::Quality,
        sr_mode: SrMode::A,
        target_scale: TargetScale::X2,
        fi_enabled: true,
        fi_mode: FiMode::Multiplier,
        fi_multiplier: 2,
        fi_resolution: FiResolution::P720,
        ..EnhanceConfig::default()
    };
    p.ensure_enhance_ready_for_frame(cfg_720, Some((W as u32, H as u32)));
    if !p.sr_roi_enabled() {
        return;
    }

    let (frames, uv) = build_test_sequence();
    let ctx = p.cuda_context().clone();
    let y_buf = ctx.alloc(W * H).unwrap();
    let uv_buf = ctx.alloc(W * H / 2).unwrap();
    uv_buf.upload_sync(&uv).unwrap();

    p.reset_for_enhance_change();
    p.set_fi_sr_roi_enabled(true);
    p.reset_sr_roi_stats();

    let mut last_df = DecodedGpuFrame {
        luma_ptr: y_buf.raw_ptr(),
        chroma_ptr: uv_buf.raw_ptr(),
        pitch: W,
        width: W as u32,
        height: H as u32,
        format: PixelFormat::Nv12,
        color: ColorMatrix::Bt709Limited,
        pts_us: 0,
        duration_us: 41_667,
    };
    for i in 0..=3 {
        y_buf.upload_sync(&frames[i]).unwrap();
        last_df.pts_us = (i as i64) * 41_667;
        p.process_and_present_enhance(&last_df, cfg_720, 24.0, CompareConfig::default(), 0, true, |_| true)
            .unwrap();
        p.synchronize_stream().unwrap();
    }
    assert!(p.sr_roi_stats().kf_patch >= 2);

    // 1. Paused compare drag must reuse CachedNchwBuf::SrOut (keyframe SR) with sr_ms == 0.0!
    let cmp = CompareConfig {
        enabled: true,
        split_ratio: 0.45,
    };
    let paused = p.redraw_paused_at_fps(&last_df, cfg_720, cmp, 0, 24.0).unwrap();
    assert_eq!(paused.sr_ms, 0.0, "paused compare redraw should hit keyframe SrOut cache");
    let paused_rgba = p.capture_screenshot().unwrap().rgba;

    p.reset_temporal();
    p.process_and_present_enhance(&last_df, cfg_720, 24.0, cmp, 0, false, |_| true).unwrap();
    p.synchronize_stream().unwrap();
    let fresh_rgba = p.capture_screenshot().unwrap().rgba;
    assert_eq!(max_channel_diff(&paused_rgba, &fresh_rgba), 0, "paused redraw mismatch");

    // 2. Mode switch (SrMode::A -> SrMode::Bb) must invalidate SR cache and match fresh render!
    let cfg_bb = EnhanceConfig {
        sr_mode: SrMode::Bb,
        ..cfg_720
    };
    y_buf.upload_sync(&frames[4]).unwrap();
    last_df.pts_us = 4 * 41_667;
    p.process_and_present_enhance(&last_df, cfg_bb, 24.0, CompareConfig::default(), 0, true, |_| true)
        .unwrap();
    p.synchronize_stream().unwrap();
    let switched_rgba = p.capture_screenshot().unwrap().rgba;

    p.reset_temporal();
    p.process_and_present_enhance(&last_df, cfg_bb, 24.0, CompareConfig::default(), 0, false, |_| true)
        .unwrap();
    p.synchronize_stream().unwrap();
    let fresh_bb_rgba = p.capture_screenshot().unwrap().rgba;
    assert_eq!(max_channel_diff(&switched_rgba, &fresh_bb_rgba), 0, "sr_mode switch mismatch");

    // 3. FI resolution switch (P720 -> P1080 -> P720) must not reuse stale cache!
    let cfg_1080 = EnhanceConfig {
        fi_resolution: FiResolution::P1080,
        ..cfg_bb
    };
    y_buf.upload_sync(&frames[3]).unwrap();
    last_df.pts_us = 5 * 41_667;
    p.process_and_present_enhance(&last_df, cfg_1080, 24.0, CompareConfig::default(), 0, true, |_| true)
        .unwrap();
    p.synchronize_stream().unwrap();
    let switched_1080 = p.capture_screenshot().unwrap().rgba;

    p.reset_temporal();
    p.process_and_present_enhance(&last_df, cfg_1080, 24.0, CompareConfig::default(), 0, false, |_| true)
        .unwrap();
    p.synchronize_stream().unwrap();
    let fresh_1080 = p.capture_screenshot().unwrap().rgba;
    assert_eq!(max_channel_diff(&switched_1080, &fresh_1080), 0, "fi_resolution switch mismatch");

    // 4. release_frame_buffers must release sr_sub_* buffers cleanly too.
    p.release_frame_buffers();
    assert_eq!(p.allocated_buffer_bytes(), 0);
    p.release_all_enhance_sessions();
}

#[test]
fn sr_runner_alternating_patch_shapes_io_binding_probe() {
    let Ok(ctx) = cuda_core::CudaContext::retain_primary(0) else {
        return;
    };
    let stream = ctx.create_non_blocking_stream().unwrap();
    let Ok(mut sr) = ai_pipeline::SrRunner::load_default(stream.handle()) else {
        return;
    };
    if sr.active_ep() != "TensorRT FP16" {
        return;
    }

    // Warmup both patch shapes: keyframe patch (560x432) and subframe patch (448x352).
    for &(w, h) in &[(560u32, 432u32), (448u32, 352u32), (560, 432), (448, 352)] {
        sr.prepare(w, h).unwrap();
        sr.run(stream.handle(), false).unwrap();
    }
    stream.synchronize().unwrap();
    let misses_before = sr.session().io_binding_misses();
    let hits_before = sr.session().io_binding_hits();

    // Measure 12 steady-state alternating calls vs 12 constant-shape calls.
    let t_alt = Instant::now();
    for i in 0..12 {
        let (w, h) = if i % 2 == 0 { (560, 432) } else { (448, 352) };
        sr.prepare(w, h).unwrap();
        sr.run(stream.handle(), false).unwrap();
    }
    stream.synchronize().unwrap();
    let alt_ms = t_alt.elapsed().as_secs_f64() * 1000.0 / 12.0;

    let misses_after = sr.session().io_binding_misses();
    let hits_after = sr.session().io_binding_hits();

    let t_a = Instant::now();
    for _ in 0..6 {
        sr.prepare(560, 432).unwrap();
        sr.run(stream.handle(), false).unwrap();
    }
    stream.synchronize().unwrap();
    let a_ms = t_a.elapsed().as_secs_f64() * 1000.0 / 6.0;

    let t_b = Instant::now();
    for _ in 0..6 {
        sr.prepare(448, 352).unwrap();
        sr.run(stream.handle(), false).unwrap();
    }
    stream.synchronize().unwrap();
    let b_ms = t_b.elapsed().as_secs_f64() * 1000.0 / 6.0;

    println!(
        "[SrRunner shape-switch probe] alternating_avg={alt_ms:.3}ms vs mean(560x432={a_ms:.3}ms, 448x352={b_ms:.3}ms)={:.3}ms | io_binding_misses_delta={} hits_delta={} cached={}",
        0.5 * (a_ms + b_ms),
        misses_after - misses_before,
        hits_after - hits_before,
        sr.session().cached_binding_count(),
    );
    assert_eq!(
        misses_after, misses_before,
        "alternating warmed patch shapes should incur zero IoBinding misses or VRAM reallocs"
    );
    assert_eq!(hits_after - hits_before, 12);

    // Deeper probe: GPU event time vs Host time on alternating 1280x768 <-> 560x432,
    // plus VRAM & timing of two dedicated SrRunners (one per shape) vs shared SrRunner.
    for &(w, h) in &[(1280u32, 768u32), (560u32, 432u32)] {
        sr.prepare(w, h).unwrap();
        sr.run(stream.handle(), true).unwrap();
    }
    let mut sum_host_alt = 0.0f64;
    let mut sum_gpu_alt = 0.0f64;
    for i in 0..8 {
        let (w, h) = if i % 2 == 0 { (1280, 768) } else { (560, 432) };
        sr.prepare(w, h).unwrap();
        let st = sr.run(stream.handle(), true).unwrap();
        sum_host_alt += st.host_ms as f64;
        sum_gpu_alt += st.gpu_ms as f64;
    }
    let mut sum_host_1280 = 0.0f64;
    let mut sum_gpu_1280 = 0.0f64;
    for _ in 0..4 {
        sr.prepare(1280, 768).unwrap();
        let st = sr.run(stream.handle(), true).unwrap();
        sum_host_1280 += st.host_ms as f64;
        sum_gpu_1280 += st.gpu_ms as f64;
    }
    let mut sum_host_560 = 0.0f64;
    let mut sum_gpu_560 = 0.0f64;
    for _ in 0..4 {
        sr.prepare(560, 432).unwrap();
        let st = sr.run(stream.handle(), true).unwrap();
        sum_host_560 += st.host_ms as f64;
        sum_gpu_560 += st.gpu_ms as f64;
    }
    println!(
        "[SrRunner 1280x768<->560x432] shared_alt: host={:.3}ms gpu={:.3}ms | const_1280: host={:.3}ms gpu={:.3}ms | const_560: host={:.3}ms gpu={:.3}ms | mean_const: host={:.3}ms gpu={:.3}ms",
        sum_host_alt / 8.0,
        sum_gpu_alt / 8.0,
        sum_host_1280 / 4.0,
        sum_gpu_1280 / 4.0,
        sum_host_560 / 4.0,
        sum_gpu_560 / 4.0,
        0.5 * (sum_host_1280 / 4.0 + sum_host_560 / 4.0),
        0.5 * (sum_gpu_1280 / 4.0 + sum_gpu_560 / 4.0),
    );

    let (free_before, total_vram) = ctx.mem_info().unwrap();
    let mut sr2 = ai_pipeline::SrRunner::load_default(stream.handle()).unwrap();
    sr2.prepare(560, 432).unwrap();
    sr2.run(stream.handle(), true).unwrap();
    let (free_after, _) = ctx.mem_info().unwrap();
    let vram_delta_mb = (free_before.saturating_sub(free_after)) as f64 / (1024.0 * 1024.0);
    let mut sum_host_dual = 0.0f64;
    let mut sum_gpu_dual = 0.0f64;
    for i in 0..8 {
        let st = if i % 2 == 0 {
            sr.prepare(1280, 768).unwrap();
            sr.run(stream.handle(), true).unwrap()
        } else {
            sr2.prepare(560, 432).unwrap();
            sr2.run(stream.handle(), true).unwrap()
        };
        sum_host_dual += st.host_ms as f64;
        sum_gpu_dual += st.gpu_ms as f64;
    }
    println!(
        "[SrRunner dual-session] dual_alt: host={:.3}ms gpu={:.3}ms | second_session_vram={vram_delta_mb:.1} MiB (total_vram={:.0} MiB)",
        sum_host_dual / 8.0,
        sum_gpu_dual / 8.0,
        total_vram as f64 / (1024.0 * 1024.0),
    );
    drop(sr2);

    // Quick per-shape SPANF3 GPU ms scaling check.
    for &(w, h) in &[(1920u32, 1088u32), (1280, 768), (1280, 720), (896, 512), (560, 432)] {
        sr.prepare(w, h).unwrap();
        sr.run(stream.handle(), true).unwrap();
        let mut g = 0.0f64;
        for _ in 0..4 {
            let st = sr.run(stream.handle(), true).unwrap();
            g += st.gpu_ms as f64;
        }
        println!("[SPANF3 shape scaling] {w}x{h} ({:.2} MP): avg_gpu={:.3}ms", (w as f64 * h as f64) / 1e6, g / 4.0);
    }
}

#[test]
fn diagnose_rife_flat_bg_and_bench_clip() {
    let Ok(ctx) = cuda_core::CudaContext::retain_primary(0) else {
        return;
    };
    let stream = ctx.create_non_blocking_stream().unwrap();
    let kernels = cuda_core::VideoCudaKernels::compile(&ctx).unwrap();
    let Ok(mut rife) = ai_pipeline::RifeRunner::load_default(stream.handle()) else {
        return;
    };
    // Flat cel background (constant Y=110, UV=128) + moving 320x192 box.
    let mut f0 = vec![110u8; W * H];
    let mut f1 = vec![110u8; W * H];
    let mut f2 = vec![110u8; W * H];
    draw_box(&mut f0, 240, 220, 320, 192, 0);
    draw_box(&mut f1, 256, 224, 320, 192, 1);
    draw_box(&mut f2, 272, 228, 320, 192, 2);
    let y0 = ctx.alloc(W * H).unwrap();
    let y1 = ctx.alloc(W * H).unwrap();
    let y2 = ctx.alloc(W * H).unwrap();
    let uv = ctx.alloc(W * H / 2).unwrap();
    y0.upload_sync(&f0).unwrap();
    y1.upload_sync(&f1).unwrap();
    y2.upload_sync(&f2).unwrap();
    uv.upload_sync(&vec![128u8; W * H / 2]).unwrap();

    let (pad_w, pad_h) = rife.padded_dims(1280, 720).unwrap();
    let bytes = 3usize * pad_w as usize * pad_h as usize * 2;
    let t0 = ctx.alloc(bytes).unwrap();
    let t1 = ctx.alloc(bytes).unwrap();
    let t2 = ctx.alloc(bytes).unwrap();
    let mid1 = ctx.alloc(bytes).unwrap();
    let mid2 = ctx.alloc(bytes).unwrap();
    let scratch = ctx.alloc(16).unwrap();
    let make_df = |y: &cuda_core::CudaBuffer| DecodedGpuFrame {
        luma_ptr: y.raw_ptr(), chroma_ptr: uv.raw_ptr(), pitch: W,
        width: W as u32, height: H as u32, format: PixelFormat::Nv12,
        color: ColorMatrix::Bt709Limited, pts_us: 0, duration_us: 41_667,
    };
    for (y, dst) in [(&y0, &t0), (&y1, &t1), (&y2, &t2)] {
        kernels.decoded_to_nchw(&make_df(y), dst.ptr(), cuda_types::TensorDtype::Fp16, pad_w, pad_h, 1280, 720, cuda_core::ChannelOrder::Rgb, stream.handle()).unwrap();
    }
    rife.run_with_ptrs(t0.ptr(), t1.ptr(), mid1.ptr(), pad_w, pad_h, 0.5, stream.handle(), false).unwrap();
    rife.run_with_ptrs(t1.ptr(), t2.ptr(), mid2.ptr(), pad_w, pad_h, 0.5, stream.handle(), false).unwrap();
    stream.synchronize().unwrap();
    for tol in [0u32, 1, 2] {
        let b = kernels.sr_changed_bounds_ptrs(mid1.ptr(), mid2.ptr(), pad_w, pad_h, tol, &scratch, &stream).unwrap();
        let area_pct = b.map_or(0.0, |[x, y, r, b]| 100.0 * ((r - x) as f64 * (b - y) as f64) / (pad_w as f64 * pad_h as f64));
        println!("[RIFE 720p FLAT bg mid1 vs mid2] tol={tol}: bounds={b:?} raw_area={area_pct:.1}%");
    }
}

#[test]
fn rife_720p_flat_bg_subframe_roi_hits_and_matches_full_zero_diff() {
    let Ok(mut p) = GpuVideoPipeline::new_offscreen(W as u32, H as u32) else {
        return;
    };
    let cfg = EnhanceConfig {
        sr_enabled: true,
        sr_quality: SrQuality::Quality,
        sr_mode: SrMode::Bb,
        target_scale: TargetScale::X2,
        fi_enabled: true,
        fi_mode: FiMode::Multiplier,
        fi_multiplier: 2,
        fi_resolution: FiResolution::P720,
        ..EnhanceConfig::default()
    };
    p.ensure_enhance_ready_for_frame(cfg, Some((W as u32, H as u32)));
    if !p.sr_roi_enabled() {
        return;
    }

    // Flat cel background + 320x192 moving object: BOTH keyframe ROI AND subframe ROI must hit
    // at tol=0 (bit-exact) and match forced full-frame with 0 max channel error!
    let uv = vec![128u8; W * H / 2];
    let placements: &[(usize, usize, usize)] = &[
        (240, 220, 0),
        (256, 224, 1),
        (272, 228, 2),
        (288, 232, 3),
        (304, 236, 4),
        (304, 236, 4), // exact held frame
        (0, 0, 5),     // top-left edge jump
        (W - 320, H - 192, 6), // bottom-right edge jump
    ];
    let frames: Vec<Vec<u8>> = placements
        .iter()
        .map(|&(x0, y0, phase)| {
            let mut y = vec![110u8; W * H];
            draw_box(&mut y, x0, y0, 320, 192, phase);
            y
        })
        .collect();

    let (roi_kf, _, stats_roi) = run_keyframe_sequence(&mut p, &frames, &uv, cfg, None, true, 0);
    let (full_kf, _, stats_full) = run_keyframe_sequence(&mut p, &frames, &uv, cfg, None, false, 0);

    println!(
        "[720p FI + 1080p SR FLAT bg] ROI stats (tol=0): kf(total={} held={} patch={} full={} avg_area={:.1}%) sub(total={} held={} patch={} full={} avg_area={:.1}%)",
        stats_roi.kf_total,
        stats_roi.kf_held,
        stats_roi.kf_patch,
        stats_roi.kf_full,
        if stats_roi.kf_patch > 0 { 100.0 * stats_roi.kf_patch_area_sum / stats_roi.kf_patch as f64 } else { 0.0 },
        stats_roi.sub_total,
        stats_roi.sub_held,
        stats_roi.sub_patch,
        stats_roi.sub_full,
        if stats_roi.sub_patch > 0 { 100.0 * stats_roi.sub_patch_area_sum / stats_roi.sub_patch as f64 } else { 0.0 },
    );
    assert!(stats_roi.kf_patch >= 4, "expected keyframe ROI hits, got {stats_roi:?}");
    assert!(stats_roi.kf_held >= 1, "expected keyframe held hit, got {stats_roi:?}");
    assert!(stats_roi.sub_patch >= 3, "expected subframe ROI hits on flat cel bg, got {stats_roi:?}");
    assert_eq!(stats_full.sub_patch, 0);

    for (i, (a, b)) in roi_kf.iter().zip(full_kf.iter()).enumerate() {
        let peak = max_channel_diff(a, b);
        println!("  [FLAT bg] keyframe {i}: max_channel_diff={peak}");
        assert_eq!(peak, 0, "flat-bg keyframe {i} diverged");
    }
    for sub_idx in [1usize, 2, 3, 4, 6, 7] {
        let (sub_roi, _) = capture_subframe_at(&mut p, &frames, &uv, cfg, None, true, sub_idx);
        let (sub_full, _) = capture_subframe_at(&mut p, &frames, &uv, cfg, None, false, sub_idx);
        let peak = max_channel_diff(&sub_roi, &sub_full);
        println!("  [FLAT bg] subframe {sub_idx}: max_channel_diff={peak}");
        assert_eq!(peak, 0, "flat-bg subframe {sub_idx} diverged");
    }

    p.clear_black();
    p.release_all_enhance_sessions();
}

#[test]
fn diagnose_rife_static_background_noise() {
    let Ok(ctx) = cuda_core::CudaContext::retain_primary(0) else {
        return;
    };
    let stream = ctx.create_non_blocking_stream().unwrap();
    let kernels = cuda_core::VideoCudaKernels::compile(&ctx).unwrap();
    let Ok(mut rife) = ai_pipeline::RifeRunner::load_default(stream.handle()) else {
        return;
    };
    let (frames, uv) = build_test_sequence();
    let y0 = ctx.alloc(W * H).unwrap();
    let y1 = ctx.alloc(W * H).unwrap();
    let y2 = ctx.alloc(W * H).unwrap();
    let uv_buf = ctx.alloc(W * H / 2).unwrap();
    y0.upload_sync(&frames[0]).unwrap();
    y1.upload_sync(&frames[1]).unwrap();
    y2.upload_sync(&frames[2]).unwrap();
    uv_buf.upload_sync(&uv).unwrap();

    for (label, proc_w, proc_h) in [("720p", 1280u32, 720u32), ("1080p", 1920u32, 1080u32)] {
        let (pad_w, pad_h) = rife.padded_dims(proc_w, proc_h).unwrap();
        let bytes = 3usize * pad_w as usize * pad_h as usize * 2;
        let t0 = ctx.alloc(bytes).unwrap();
        let t1 = ctx.alloc(bytes).unwrap();
        let t2 = ctx.alloc(bytes).unwrap();
        let mid1 = ctx.alloc(bytes).unwrap();
        let mid2 = ctx.alloc(bytes).unwrap();
        let scratch = ctx.alloc(16).unwrap();

        let make_df = |y: &cuda_core::CudaBuffer| DecodedGpuFrame {
            luma_ptr: y.raw_ptr(),
            chroma_ptr: uv_buf.raw_ptr(),
            pitch: W,
            width: W as u32,
            height: H as u32,
            format: PixelFormat::Nv12,
            color: ColorMatrix::Bt709Limited,
            pts_us: 0,
            duration_us: 41_667,
        };
        for (y, dst) in [(&y0, &t0), (&y1, &t1), (&y2, &t2)] {
            kernels
                .decoded_to_nchw(
                    &make_df(y),
                    dst.ptr(),
                    cuda_types::TensorDtype::Fp16,
                    pad_w,
                    pad_h,
                    proc_w,
                    proc_h,
                    cuda_core::ChannelOrder::Rgb,
                    stream.handle(),
                )
                .unwrap();
        }
        rife.run_with_ptrs(t0.ptr(), t1.ptr(), mid1.ptr(), pad_w, pad_h, 0.5, stream.handle(), false)
            .unwrap();
        rife.run_with_ptrs(t1.ptr(), t2.ptr(), mid2.ptr(), pad_w, pad_h, 0.5, stream.handle(), false)
            .unwrap();
        stream.synchronize().unwrap();

        for tol in [0u32, 1, 2, 3, 4, 8] {
            let b_full = kernels
                .sr_changed_bounds_ptrs(mid1.ptr(), mid2.ptr(), pad_w, pad_h, tol, &scratch, &stream)
                .unwrap();
            let area_pct = b_full.map_or(0.0, |[x, y, r, b]| {
                100.0 * ((r - x) as f64 * (b - y) as f64) / (pad_w as f64 * pad_h as f64)
            });
            println!("[RIFE {label} mid1 vs mid2] tol={tol}: bounds={b_full:?} raw_area={area_pct:.1}%");
        }

        // Download FP16 tensors and inspect exact distribution outside the moving box.
        let mut h1 = vec![0u8; bytes];
        let mut h2 = vec![0u8; bytes];
        mid1.download_async(&mut h1, stream.handle()).unwrap();
        mid2.download_async(&mut h2, stream.handle()).unwrap();
        stream.synchronize().unwrap();
        let u1: Vec<u16> = h1
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let u2: Vec<u16> = h2
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let plane = (pad_w * pad_h) as usize;

        let f16_to_f32 = |h: u16| -> f32 {
            let sign = ((h & 0x8000) as u32) << 16;
            let exp = ((h >> 10) & 0x1f) as u32;
            let mant = (h & 0x03ff) as u32;
            let bits = if exp == 0 {
                if mant == 0 {
                    sign
                } else {
                    let mut m = mant;
                    let mut e = 127u32 - 14;
                    while (m & 0x0400) == 0 {
                        m <<= 1;
                        e -= 1;
                    }
                    m &= 0x03ff;
                    sign | (e << 23) | (m << 13)
                }
            } else if exp == 0x1f {
                sign | 0x7f80_0000 | (mant << 13)
            } else {
                sign | ((exp + 112) << 23) | (mant << 13)
            };
            f32::from_bits(bits)
        };

        // Far-from-motion corner: right half of frame (x >= pad_w/2, y >= pad_h/2), content vs padding.
        let mut far_content_nz = 0usize;
        let mut far_content_gt1 = 0usize;
        let mut far_content_gt2 = 0usize;
        let mut far_content_max = 0u32;
        let mut far_content_total = 0usize;
        let mut pad_strip_nz = 0usize;
        let mut pad_strip_max = 0u32;

        for y in 0..pad_h as usize {
            for x in 0..pad_w as usize {
                let idx = y * pad_w as usize + x;
                let mut px_max_u8 = 0u32;
                let mut any_bit_diff = false;
                for c in 0..3 {
                    let a = u1[c * plane + idx];
                    let b = u2[c * plane + idx];
                    if a != b {
                        any_bit_diff = true;
                        let d = ((f16_to_f32(a) - f16_to_f32(b)).abs() * 255.0 + 0.5) as u32;
                        px_max_u8 = px_max_u8.max(d);
                    }
                }
                if y >= proc_h as usize {
                    if any_bit_diff {
                        pad_strip_nz += 1;
                        pad_strip_max = pad_strip_max.max(px_max_u8);
                    }
                } else if x >= (pad_w as usize / 2) && y >= (pad_h as usize / 2) {
                    far_content_total += 1;
                    if any_bit_diff {
                        far_content_nz += 1;
                        if px_max_u8 > 1 {
                            far_content_gt1 += 1;
                        }
                        if px_max_u8 > 2 {
                            far_content_gt2 += 1;
                        }
                        far_content_max = far_content_max.max(px_max_u8);
                    }
                }
            }
        }
        println!(
            "[RIFE {label} far-static quadrant (x>=W/2,y>=H/2)] total={far_content_total} bit_diff={far_content_nz} ({:.2}%) >1/255={far_content_gt1} ({:.2}%) >2/255={far_content_gt2} ({:.2}%) max_u8_diff={far_content_max} | pad_strip(y>={proc_h}) bit_diff={pad_strip_nz} max_u8_diff={pad_strip_max}",
            100.0 * far_content_nz as f64 / far_content_total.max(1) as f64,
            100.0 * far_content_gt1 as f64 / far_content_total.max(1) as f64,
            100.0 * far_content_gt2 as f64 / far_content_total.max(1) as f64,
        );
    }
}
