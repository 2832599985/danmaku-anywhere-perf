//! Benchmark & parity harness for FI + AI SR ROI (`RifePlusSpan2x` and budgeted `Hybrid`).
//!
//! Usage examples (PowerShell):
//!   $env:CUDA_PLAYER_MUTE="1"; $env:NVDEC_TEST_MUTE="1"
//!   cargo run --release --manifest-path "app/cuda-player/Cargo.toml" -p danmaku-cuda-player --example bench_fi_sr_roi -- --ab
//!   $env:SR_CHECK_CLIP="C:\path\to\anime.mkv"
//!   cargo run --release --manifest-path "app/cuda-player/Cargo.toml" -p danmaku-cuda-player --example bench_fi_sr_roi -- --scenario clip
use cuda_core::{CudaBuffer, CudaEvent};
use cuda_types::{
    assets_root, ColorMatrix, CompareConfig, DecodedGpuFrame, EnhanceConfig, FiMode, FiResolution,
    PixelFormat, SrMode, SrQuality, TargetScale,
};
use danmaku_cuda_player_lib::pipeline::{GpuVideoPipeline, PaceAction, SrRoiStats};
use nvdec::{Demuxer, GpuFrame, NvdecConfig, NvdecDecoder};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Instant;

const W: usize = 1920;
const H: usize = 1080;
const BUDGET_24FPS_US: i64 = 41_667;

#[derive(Clone, Copy, Debug)]
enum BenchMode {
    RifePlusSpan2x,
    HybridBudgeted,
}

impl BenchMode {
    fn label(self) -> &'static str {
        match self {
            Self::RifePlusSpan2x => "RifePlusSpan2x (720p FI + 1080p SR)",
            Self::HybridBudgeted => "Hybrid (budget 41.67ms)",
        }
    }

    fn budget_us(self) -> Option<i64> {
        match self {
            Self::RifePlusSpan2x => None,
            Self::HybridBudgeted => Some(BUDGET_24FPS_US),
        }
    }

    fn enhance_cfg(self) -> EnhanceConfig {
        EnhanceConfig {
            sr_enabled: true,
            sr_quality: SrQuality::Quality,
            sr_mode: SrMode::A,
            target_scale: TargetScale::X2,
            fi_enabled: true,
            fi_mode: FiMode::Multiplier,
            fi_multiplier: 2,
            fi_resolution: FiResolution::P720,
            ..EnhanceConfig::default()
        }
    }
}

struct BenchResult {
    scenario: String,
    mode: String,
    roi_on: bool,
    tol_levels: u32,
    source_frames: u32,
    presented_frames: u32,
    effective_fps: f64,
    median_step_ms: f64,
    avg_cuda_ms: f64,
    avg_rife_ms: f64,
    avg_sr_ms: f64,
    avg_present_ms: f64,
    dup_skip_pct: f64,
    hybrid_frames: u32,
    vram_mb: u32,
    buf_mib: f64,
    roi: SrRoiStats,
    active_ep: String,
}

fn fmt_roi(total: u64, held: u64, patch: u64, full: u64, area_sum: f64) -> String {
    if total == 0 {
        return "-".to_string();
    }
    let hit_pct = 100.0 * (held + patch) as f64 / total as f64;
    let avg_area = if patch > 0 {
        100.0 * area_sum / patch as f64
    } else {
        0.0
    };
    format!("{hit_pct:.0}% (h:{held} p:{patch} f:{full} a:{avg_area:.0}%)")
}

fn median(vals: &mut [f64]) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(f64::total_cmp);
    vals[vals.len() / 2]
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

fn make_textured_bg() -> (Vec<u8>, Vec<u8>) {
    let mut y = vec![0u8; W * H];
    for row in 0..H {
        for col in 0..W {
            let bx = col / 64;
            let by = row / 64;
            let base = 42 + ((bx * 19 + by * 31) % 90);
            let grad = ((col * 3 + row * 5) / 47) % 36;
            y[row * W + col] = (base + grad).clamp(24, 210) as u8;
        }
    }
    let uv = vec![128u8; W * H / 2];
    (y, uv)
}

/// Synthetic 1080p static background + 320x192 local motion sequence.
fn build_local_motion_frames(count: usize, flat_bg: bool) -> (Vec<Vec<u8>>, Vec<u8>) {
    let (base_y, uv) = if flat_bg {
        (vec![110u8; W * H], vec![128u8; W * H / 2])
    } else {
        make_textured_bg()
    };
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let mut y = base_y.clone();
        // Smooth horizontal ping-pong trajectory inside frame.
        let span_x = W - 320 - 160;
        let step = (i * 12) % (span_x * 2);
        let x0 = 80 + if step < span_x { step } else { span_x * 2 - step };
        let y0 = 360 + ((i * 3) % 120);
        draw_box(&mut y, x0, y0, 320, 192, i);
        frames.push(y);
    }
    (frames, uv)
}

/// Synthetic 1080p 12fps->24fps (50% duplicate frames) full-frame motion sequence.
fn build_dup50_frames(count: usize) -> (Vec<Vec<u8>>, Vec<u8>) {
    let uv = vec![128u8; W * H / 2];
    let mut frames = Vec::with_capacity(count);
    let mut prev: Option<Vec<u8>> = None;
    for i in 0..count {
        if i % 2 == 1 {
            if let Some(p) = prev.as_ref() {
                frames.push(p.clone());
                continue;
            }
        }
        let k = i / 2;
        let mut y = vec![0u8; W * H];
        let shift = (k * 17) % W;
        for row in 0..H {
            let band = ((row / 48 + k) % 3) * 32;
            for col in 0..W {
                let cx = (col + shift) % W;
                let v = 36 + band + ((cx / 64 + row / 64) % 4) * 24;
                y[row * W + col] = v.min(225) as u8;
            }
        }
        draw_box(&mut y, (k * 24) % (W - 320), 280, 320, 192, k);
        prev = Some(y.clone());
        frames.push(y);
    }
    (frames, uv)
}

fn bench_mp4_clip(
    pipeline: &mut GpuVideoPipeline,
    scenario: &str,
    clip_path: &Path,
    mode: BenchMode,
    roi_on: bool,
    tol_levels: u32,
    max_frames: Option<u32>,
) -> Result<BenchResult, String> {
    let cfg = mode.enhance_cfg();
    let budget = mode.budget_us();
    let demux_probe = Demuxer::open(clip_path).map_err(|e| e.to_string())?;
    let info = demux_probe.info().clone();
    let fps = if info.fps > 1.0 { info.fps as f32 } else { 24.0 };
    let default_dur_us = (1_000_000.0 / fps as f64).round() as i64;

    pipeline.release_frame_buffers();
    pipeline.ensure_enhance_ready_for_frame(cfg, Some((info.width, info.height)));
    pipeline.reset_for_enhance_change();
    pipeline.set_fi_sr_roi_enabled(roi_on);
    pipeline.set_sr_roi_tolerance(tol_levels);

    // Warmup 3 frames.
    {
        let mut warm_demux = Demuxer::open(clip_path).map_err(|e| e.to_string())?;
        let mut warm_cfg = NvdecConfig::new(info.codec);
        warm_cfg.cuda_context = Some(pipeline.cuda_context().handle());
        warm_cfg.color_override = Some(info.color);
        warm_cfg.default_duration_us = default_dur_us;
        let mut warm_dec = NvdecDecoder::new(warm_cfg).map_err(|e| e.to_string())?;
        let mut warmed = 0u32;
        while warmed < 3 {
            let Some(pkt) = warm_demux.next_video_packet().map_err(|e| e.to_string())? else {
                break;
            };
            for f in warm_dec.decode_packet(&pkt).map_err(|e| e.to_string())? {
                pipeline.process_and_present_enhance_budgeted(
                    &f, cfg, fps, CompareConfig::default(), 0, true, budget, |_, _, _| PaceAction::Present,
                )?;
                warmed += 1;
                if warmed >= 3 {
                    break;
                }
            }
        }
    }
    pipeline.synchronize_stream()?;

    // Timed pass.
    pipeline.reset_for_enhance_change();
    pipeline.set_fi_sr_roi_enabled(roi_on);
    pipeline.set_sr_roi_tolerance(tol_levels);
    pipeline.reset_sr_roi_stats();

    let mut demux = demux_probe;
    let mut dec_cfg = NvdecConfig::new(info.codec);
    dec_cfg.cuda_context = Some(pipeline.cuda_context().handle());
    dec_cfg.color_override = Some(info.color);
    dec_cfg.default_duration_us = default_dur_us;
    let mut dec = NvdecDecoder::new(dec_cfg).map_err(|e| e.to_string())?;

    let mut retired: VecDeque<(GpuFrame, CudaEvent)> = VecDeque::with_capacity(3);
    let mut free_events: Vec<CudaEvent> = Vec::with_capacity(4);
    let mut source_frames = 0u32;
    let mut presented_frames = 0u32;
    let mut dup_skipped = 0u32;
    let mut hybrid_frames = 0u32;
    let mut sum_cuda = 0.0f64;
    let mut sum_rife = 0.0f64;
    let mut sum_sr = 0.0f64;
    let mut sum_present = 0.0f64;
    let mut step_ms = Vec::with_capacity(160);
    let mut max_vram = 0u32;
    let mut last_ep = String::new();

    let wall_start = Instant::now();
    let mut eof = false;
    while !eof {
        let pkt_opt = demux.next_video_packet().map_err(|e| e.to_string())?;
        let frames = match pkt_opt {
            Some(pkt) => dec.decode_packet(&pkt).map_err(|e| e.to_string())?,
            None => {
                eof = true;
                dec.drain().map_err(|e| e.to_string())?
            }
        };
        for f in frames {
            if max_frames.is_some_and(|lim| source_frames >= lim) {
                eof = true;
                break;
            }
            while retired.len() >= 2 {
                if let Some((old_f, ev)) = retired.pop_front() {
                    let _ = ev.synchronize();
                    drop(old_f);
                    free_events.push(ev);
                }
            }
            let ev = free_events
                .pop()
                .map(Ok)
                .unwrap_or_else(|| pipeline.create_stream_event())?;

            let t0 = Instant::now();
            let m = pipeline.process_and_present_enhance_budgeted(
                &f, cfg, fps, CompareConfig::default(), 0, true, budget, |_, _, _| PaceAction::Present,
            )?;
            pipeline.record_stream_event(&ev)?;
            retired.push_back((f, ev));

            step_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            source_frames += 1;
            presented_frames += m.frames_presented;
            if source_frames > 1 && m.dup_skipped {
                dup_skipped += 1;
            }
            if m.active_ep.contains("Hybrid AI+Anime4K") {
                hybrid_frames += 1;
            }
            sum_cuda += m.cuda_pre_ms as f64;
            sum_rife += m.rife_ms as f64;
            sum_sr += m.sr_ms as f64;
            sum_present += m.present_ms as f64;
            last_ep = m.active_ep;
            let (used, _) = pipeline.vram_mb();
            max_vram = max_vram.max(used);
        }
    }
    pipeline.synchronize_stream()?;
    retired.clear();
    let elapsed = wall_start.elapsed().as_secs_f64().max(1e-6);
    let buf_mib = pipeline.allocated_buffer_bytes() as f64 / (1024.0 * 1024.0);
    let roi = pipeline.sr_roi_stats();
    let denom = source_frames.max(1) as f64;
    let pairs = source_frames.saturating_sub(1).max(1) as f64;

    Ok(BenchResult {
        scenario: scenario.to_string(),
        mode: mode.label().to_string(),
        roi_on,
        tol_levels,
        source_frames,
        presented_frames,
        effective_fps: presented_frames as f64 / elapsed,
        median_step_ms: median(&mut step_ms),
        avg_cuda_ms: sum_cuda / denom,
        avg_rife_ms: sum_rife / denom,
        avg_sr_ms: sum_sr / denom,
        avg_present_ms: sum_present / denom,
        dup_skip_pct: 100.0 * dup_skipped as f64 / pairs,
        hybrid_frames,
        vram_mb: max_vram,
        buf_mib,
        roi,
        active_ep: last_ep,
    })
}

fn bench_synthetic(
    pipeline: &mut GpuVideoPipeline,
    scenario: &str,
    frames: &[Vec<u8>],
    uv: &[u8],
    mode: BenchMode,
    roi_on: bool,
    tol_levels: u32,
) -> Result<BenchResult, String> {
    let cfg = mode.enhance_cfg();
    let budget = mode.budget_us();
    pipeline.release_frame_buffers();
    pipeline.ensure_enhance_ready_for_frame(cfg, Some((W as u32, H as u32)));

    let ctx = pipeline.cuda_context().clone();
    let uv_buf = ctx.alloc(W * H / 2).map_err(|e| e.to_string())?;
    uv_buf.upload_sync(uv).map_err(|e| e.to_string())?;
    let mut ring: Vec<(CudaBuffer, CudaEvent)> = Vec::with_capacity(3);
    for _ in 0..3 {
        ring.push((
            ctx.alloc(W * H).map_err(|e| e.to_string())?,
            pipeline.create_stream_event()?,
        ));
    }

    // Warmup 3 frames.
    pipeline.reset_for_enhance_change();
    pipeline.set_fi_sr_roi_enabled(roi_on);
    pipeline.set_sr_roi_tolerance(tol_levels);
    for i in 0..3.min(frames.len()) {
        ring[0].0.upload_sync(&frames[i]).map_err(|e| e.to_string())?;
        let df = DecodedGpuFrame {
            luma_ptr: ring[0].0.raw_ptr(),
            chroma_ptr: uv_buf.raw_ptr(),
            pitch: W,
            width: W as u32,
            height: H as u32,
            format: PixelFormat::Nv12,
            color: ColorMatrix::Bt709Limited,
            pts_us: (i as i64) * BUDGET_24FPS_US,
            duration_us: BUDGET_24FPS_US,
        };
        pipeline.process_and_present_enhance_budgeted(
            &df, cfg, 24.0, CompareConfig::default(), 0, true, budget, |_, _, _| PaceAction::Present,
        )?;
        pipeline.synchronize_stream()?;
    }

    // Timed streaming pass.
    pipeline.reset_for_enhance_change();
    pipeline.set_fi_sr_roi_enabled(roi_on);
    pipeline.set_sr_roi_tolerance(tol_levels);
    pipeline.reset_sr_roi_stats();

    let mut source_frames = 0u32;
    let mut presented_frames = 0u32;
    let mut dup_skipped = 0u32;
    let mut hybrid_frames = 0u32;
    let mut sum_cuda = 0.0f64;
    let mut sum_rife = 0.0f64;
    let mut sum_sr = 0.0f64;
    let mut sum_present = 0.0f64;
    let mut step_ms = Vec::with_capacity(frames.len());
    let mut max_vram = 0u32;
    let mut last_ep = String::new();

    let wall_start = Instant::now();
    for (idx, y_data) in frames.iter().enumerate() {
        let slot = idx % ring.len();
        if idx >= ring.len() {
            let _ = ring[slot].1.synchronize();
        }
        ring[slot].0.upload_sync(y_data).map_err(|e| e.to_string())?;
        let df = DecodedGpuFrame {
            luma_ptr: ring[slot].0.raw_ptr(),
            chroma_ptr: uv_buf.raw_ptr(),
            pitch: W,
            width: W as u32,
            height: H as u32,
            format: PixelFormat::Nv12,
            color: ColorMatrix::Bt709Limited,
            pts_us: (idx as i64) * BUDGET_24FPS_US,
            duration_us: BUDGET_24FPS_US,
        };
        let t0 = Instant::now();
        let m = pipeline.process_and_present_enhance_budgeted(
            &df, cfg, 24.0, CompareConfig::default(), 0, true, budget, |_, _, _| PaceAction::Present,
        )?;
        pipeline.record_stream_event(&ring[slot].1)?;

        step_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        source_frames += 1;
        presented_frames += m.frames_presented;
        if source_frames > 1 && m.dup_skipped {
            dup_skipped += 1;
        }
        if m.active_ep.contains("Hybrid AI+Anime4K") {
            hybrid_frames += 1;
        }
        sum_cuda += m.cuda_pre_ms as f64;
        sum_rife += m.rife_ms as f64;
        sum_sr += m.sr_ms as f64;
        sum_present += m.present_ms as f64;
        last_ep = m.active_ep;
        let (used, _) = pipeline.vram_mb();
        max_vram = max_vram.max(used);
    }
    pipeline.synchronize_stream()?;
    let elapsed = wall_start.elapsed().as_secs_f64().max(1e-6);
    let buf_mib = pipeline.allocated_buffer_bytes() as f64 / (1024.0 * 1024.0);
    let roi = pipeline.sr_roi_stats();
    let denom = source_frames.max(1) as f64;
    let pairs = source_frames.saturating_sub(1).max(1) as f64;

    Ok(BenchResult {
        scenario: scenario.to_string(),
        mode: mode.label().to_string(),
        roi_on,
        tol_levels,
        source_frames,
        presented_frames,
        effective_fps: presented_frames as f64 / elapsed,
        median_step_ms: median(&mut step_ms),
        avg_cuda_ms: sum_cuda / denom,
        avg_rife_ms: sum_rife / denom,
        avg_sr_ms: sum_sr / denom,
        avg_present_ms: sum_present / denom,
        dup_skip_pct: 100.0 * dup_skipped as f64 / pairs,
        hybrid_frames,
        vram_mb: max_vram,
        buf_mib,
        roi,
        active_ep: last_ep,
    })
}

fn check_real_clip_parity_and_speed(
    pipeline: &mut GpuVideoPipeline,
    clip_path: &Path,
    tol_levels: u32,
    max_frames: usize,
) -> Result<(), String> {
    let cfg = BenchMode::RifePlusSpan2x.enhance_cfg();
    let probe = Demuxer::open(clip_path).map_err(|e| e.to_string())?;
    let info = probe.info().clone();
    let fps = if info.fps > 1.0 { info.fps as f32 } else { 24.0 };
    let default_dur_us = (1_000_000.0 / fps as f64).round() as i64;
    pipeline.release_frame_buffers();
    pipeline.ensure_enhance_ready_for_frame(cfg, Some((info.width, info.height)));

    let run_pass = |p: &mut GpuVideoPipeline, roi_on: bool| -> Result<(Vec<Vec<u8>>, Vec<f64>, SrRoiStats), String> {
        let mut demux = Demuxer::open(clip_path).map_err(|e| e.to_string())?;
        let mut dec_cfg = NvdecConfig::new(info.codec);
        dec_cfg.cuda_context = Some(p.cuda_context().handle());
        dec_cfg.color_override = Some(info.color);
        dec_cfg.default_duration_us = default_dur_us;
        let mut dec = NvdecDecoder::new(dec_cfg).map_err(|e| e.to_string())?;
        p.reset_for_enhance_change();
        p.set_fi_sr_roi_enabled(roi_on);
        p.set_sr_roi_tolerance(tol_levels);
        p.reset_sr_roi_stats();

        let mut shots = Vec::with_capacity(max_frames);
        let mut times = Vec::with_capacity(max_frames);
        while times.len() < max_frames {
            let Some(pkt) = demux.next_video_packet().map_err(|e| e.to_string())? else {
                break;
            };
            for f in dec.decode_packet(&pkt).map_err(|e| e.to_string())? {
                let t0 = Instant::now();
                p.process_and_present_enhance_budgeted(
                    &f, cfg, fps, CompareConfig::default(), 0, true, None, |_, _, _| PaceAction::Present,
                )?;
                p.synchronize_stream()?;
                times.push(t0.elapsed().as_secs_f64() * 1000.0);
                shots.push(p.capture_screenshot()?.rgba);
                if times.len() >= max_frames {
                    break;
                }
            }
        }
        Ok((shots, times, p.sr_roi_stats()))
    };

    let (full_shots, mut full_times, _full_roi) = run_pass(pipeline, false)?;
    let (roi_shots, mut roi_times, roi_stats) = run_pass(pipeline, true)?;
    let n = full_shots.len().min(roi_shots.len());

    let mut worst_diff = 0u8;
    let mut sum_sq = 0.0f64;
    let mut total_rgb = 0u64;
    for i in 0..n {
        for (px_a, px_b) in full_shots[i].chunks_exact(4).zip(roi_shots[i].chunks_exact(4)) {
            for c in 0..3 {
                let d = px_a[c].abs_diff(px_b[c]);
                worst_diff = worst_diff.max(d);
                sum_sq += (d as f64) * (d as f64);
                total_rgb += 1;
            }
        }
    }
    let mse = sum_sq / total_rgb.max(1) as f64;
    let psnr_db = if mse <= 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    };

    println!("\n## Real Clip Parity & ROI Check (`SR_CHECK_CLIP`)");
    println!("Clip: `{}` ({}x{}, {:.2} fps, {} frames, tol={})", clip_path.display(), info.width, info.height, fps, n, tol_levels);
    println!("- Full-frame median step: `{:.3} ms`", median(&mut full_times));
    println!("- FI SR ROI  median step: `{:.3} ms`", median(&mut roi_times));
    println!("- Keyframe ROI: `{}`", fmt_roi(roi_stats.kf_total, roi_stats.kf_held, roi_stats.kf_patch, roi_stats.kf_full, roi_stats.kf_patch_area_sum));
    println!("- Subframe ROI: `{}`", fmt_roi(roi_stats.sub_total, roi_stats.sub_held, roi_stats.sub_patch, roi_stats.sub_full, roi_stats.sub_patch_area_sum));
    println!("- Visual fidelity vs full-frame: `max_channel_diff={worst_diff}`, `PSNR={:.2} dB`", psnr_db);
    if tol_levels == 0 {
        assert_eq!(worst_diff, 0, "tol=0 real clip parity failed with max_channel_diff={worst_diff}");
    }
    Ok(())
}

fn print_table(rows: &[BenchResult]) {
    println!(
        "\n| Scenario | Mode | ROI | Out Frames | Eff FPS | Med Step ms | CUDA ms | RIFE ms | SR ms | Present ms | Dup % | Hybrid | KF ROI | Sub ROI | VRAM MB | Buf MiB | Active EP |"
    );
    println!(
        "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- | ---: | ---: | --- |"
    );
    for r in rows {
        let roi_label = if r.roi_on {
            format!("ON(t={})", r.tol_levels)
        } else {
            "OFF".to_string()
        };
        println!(
            "| {} | {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.1}% | {}/{} | {} | {} | {} | {:.1} | {} |",
            r.scenario,
            r.mode,
            roi_label,
            r.presented_frames,
            r.effective_fps,
            r.median_step_ms,
            r.avg_cuda_ms,
            r.avg_rife_ms,
            r.avg_sr_ms,
            r.avg_present_ms,
            r.dup_skip_pct,
            r.hybrid_frames,
            r.source_frames,
            fmt_roi(r.roi.kf_total, r.roi.kf_held, r.roi.kf_patch, r.roi.kf_full, r.roi.kf_patch_area_sum),
            fmt_roi(r.roi.sub_total, r.roi.sub_held, r.roi.sub_patch, r.roi.sub_full, r.roi.sub_patch_area_sum),
            r.vram_mb,
            r.buf_mib,
            r.active_ep,
        );
    }
}

fn main() {
    let mut scenario_filter = "all".to_string();
    let mut frames_count = 120usize;
    let mut run_ab = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--ab" {
            run_ab = true;
        } else if arg == "--scenario" {
            if let Some(v) = args.next() {
                scenario_filter = v;
            }
        } else if let Some(v) = arg.strip_prefix("--scenario=") {
            scenario_filter = v.to_string();
        } else if arg == "--frames" {
            if let Some(v) = args.next() {
                if let Ok(n) = v.parse::<usize>() {
                    frames_count = n.max(8);
                }
            }
        } else if let Some(v) = arg.strip_prefix("--frames=") {
            if let Ok(n) = v.parse::<usize>() {
                frames_count = n.max(8);
            }
        }
    }

    let mut pipeline = GpuVideoPipeline::new_offscreen(W as u32, H as u32)
        .expect("failed to init offscreen GpuVideoPipeline");
    let default_roi_on = pipeline.fi_sr_roi_enabled();
    let tol_levels = pipeline.sr_roi_tolerance();
    let roi_variants: Vec<bool> = if run_ab {
        vec![false, true]
    } else {
        vec![default_roi_on]
    };

    println!(
        "# FI + AI SR ROI Benchmark\nGPU: `{}` | Default FI SR ROI: `{}` | Tolerance: `{}` | AB mode: `{}`",
        pipeline.gpu_name(),
        default_roi_on,
        tol_levels,
        run_ab
    );

    let modes = [BenchMode::RifePlusSpan2x, BenchMode::HybridBudgeted];
    let mut rows = Vec::new();

    let want = |name: &str| scenario_filter == "all" || scenario_filter == name;

    if want("bench") {
        let bench_mp4 = assets_root().join("bench_1080p24.mp4");
        if bench_mp4.is_file() {
            for &mode in &modes {
                for &roi_on in &roi_variants {
                    eprintln!("[bench] bench_1080p24.mp4 | {} | roi={roi_on}", mode.label());
                    rows.push(
                        bench_mp4_clip(
                            &mut pipeline,
                            "bench_1080p24.mp4",
                            &bench_mp4,
                            mode,
                            roi_on,
                            tol_levels,
                            Some(frames_count as u32),
                        )
                        .expect("bench_1080p24 failed"),
                    );
                }
            }
        } else {
            eprintln!("[warn] bench_1080p24.mp4 not found at {}", bench_mp4.display());
        }
    }

    if want("local") || want("local_flat") {
        let (frames, uv) = build_local_motion_frames(frames_count, true);
        for &mode in &modes {
            for &roi_on in &roi_variants {
                eprintln!("[bench] local_flat 320x192 | {} | roi={roi_on}", mode.label());
                rows.push(
                    bench_synthetic(
                        &mut pipeline,
                        "local_flat_320x192",
                        &frames,
                        &uv,
                        mode,
                        roi_on,
                        tol_levels,
                    )
                    .expect("local_flat failed"),
                );
            }
        }
    }

    if want("local") || want("local_tex") {
        let (frames, uv) = build_local_motion_frames(frames_count, false);
        for &mode in &modes {
            for &roi_on in &roi_variants {
                eprintln!("[bench] local_tex 320x192 | {} | roi={roi_on}", mode.label());
                rows.push(
                    bench_synthetic(
                        &mut pipeline,
                        "local_tex_320x192",
                        &frames,
                        &uv,
                        mode,
                        roi_on,
                        tol_levels,
                    )
                    .expect("local_tex failed"),
                );
            }
        }
    }

    if want("dup50") {
        let (frames, uv) = build_dup50_frames(frames_count);
        for &mode in &modes {
            for &roi_on in &roi_variants {
                eprintln!("[bench] dup50 12->24fps | {} | roi={roi_on}", mode.label());
                rows.push(
                    bench_synthetic(
                        &mut pipeline,
                        "dup50_12to24fps",
                        &frames,
                        &uv,
                        mode,
                        roi_on,
                        tol_levels,
                    )
                    .expect("dup50 failed"),
                );
            }
        }
    }

    if !rows.is_empty() {
        print_table(&rows);
    }

    if let Some(clip) = std::env::var_os("SR_CHECK_CLIP") {
        if scenario_filter == "all" || scenario_filter == "clip" {
            let clip_path = PathBuf::from(clip);
            let check_n = frames_count.min(48);
            check_real_clip_parity_and_speed(&mut pipeline, &clip_path, tol_levels, check_n)
                .expect("SR_CHECK_CLIP parity check failed");
        }
    }

    pipeline.clear_black();
    pipeline.release_all_enhance_sessions();
}
