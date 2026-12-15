use cuda_core::{CudaEvent};
use cuda_types::{assets_root, AiMode, CompareConfig};
use danmaku_cuda_player_lib::pipeline::GpuVideoPipeline;
use nvdec::{Demuxer, GpuFrame, NvdecConfig, NvdecDecoder};
use serde::Serialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BenchRow {
    clip: String,
    source_dims: String,
    mode: String,
    frames: u32,
    source_frames: u32,
    effective_fps: f32,
    avg_nvdec_ms: f32,
    avg_cuda_pre_ms: f32,
    avg_rife_ms: f32,
    avg_sr_ms: f32,
    avg_present_ms: f32,
    p95_total_ms: f32,
    dup_skip_pct: f32,
    vram_used_mb: u32,
    active_ep: String,
    zero_copy: bool,
    output_dims: String,
}

fn mode_label(mode: AiMode) -> &'static str {
    match mode {
        AiMode::Off => "Off",
        AiMode::CudaSharpen2x => "CudaSharpen2x",
        AiMode::Span2x => "Span2x",
        AiMode::Rife2x => "Rife2x",
        AiMode::RifePlusSpan2x => "RifePlusSpan2x",
    }
}

fn resolve_test_mp4() -> PathBuf {
    let from_manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../player/e2e/fixtures/test.mp4");
    if from_manifest.is_file() {
        return from_manifest;
    }
    PathBuf::from("app/player/e2e/fixtures/test.mp4")
}

fn percentile_95(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = ((sorted.len() as f64) * 0.95).ceil() as usize;
    let clamped = idx.saturating_sub(1).min(sorted.len() - 1);
    sorted[clamped]
}

fn run_clip_mode(
    pipeline: &mut GpuVideoPipeline,
    clip_name: &str,
    clip_path: &Path,
    mode: AiMode,
    max_frames: Option<u32>,
) -> Result<BenchRow, String> {
    let demuxer = Demuxer::open(clip_path)
        .map_err(|e| format!("failed to open {}: {e}", clip_path.display()))?;
    let info = demuxer.info().clone();
    let source_dims = format!("{}x{}", info.width, info.height);
    let default_dur_us = if info.fps > 1.0 {
        (1_000_000.0 / info.fps).round() as i64
    } else {
        41_667
    };

    // Warmup 1 frame (loads ORT session & compiles/warms TensorRT cache for this resolution)
    // before the timed streaming pass.
    // Warm up the same resolution-dependent session as the desktop player.
    pipeline.ensure_enhance_ready_for_frame(
        cuda_types::EnhanceConfig::from_legacy_ai_mode(mode),
        Some((info.width, info.height)),
    );
    pipeline.reset_temporal();
    {
        let mut warm_demux = Demuxer::open(clip_path).map_err(|e| e.to_string())?;
        let mut warm_cfg = NvdecConfig::new(info.codec);
        warm_cfg.cuda_context = Some(pipeline.cuda_context().handle());
        warm_cfg.color_override = Some(info.color);
        warm_cfg.default_duration_us = default_dur_us;
        let mut warm_dec = NvdecDecoder::new(warm_cfg).map_err(|e| e.to_string())?;
        let mut warmed = 0u32;
        while warmed < 2 {
            match warm_demux.next_video_packet().map_err(|e| e.to_string())? {
                Some(pkt) => {
                    for f in warm_dec.decode_packet(&pkt).map_err(|e| e.to_string())? {
                        let _ = pipeline.process_and_present_frame(
                            &f,
                            mode,
                            CompareConfig::default(),
                            0,
                            true,
                            |_| true,
                        )?;
                        warmed += 1;
                        if warmed >= 2 {
                            break;
                        }
                    }
                }
                None => {
                    for f in warm_dec.drain().map_err(|e| e.to_string())? {
                        let _ = pipeline.process_and_present_frame(
                            &f,
                            mode,
                            CompareConfig::default(),
                            0,
                            true,
                            |_| true,
                        )?;
                        warmed += 1;
                        if warmed >= 2 {
                            break;
                        }
                    }
                    break;
                }
            }
        }
    }
    let _ = pipeline.synchronize_stream();

    // Timed streaming pass
    pipeline.reset_temporal();
    let mut demux = demuxer;
    let mut dec_cfg = NvdecConfig::new(info.codec);
    dec_cfg.cuda_context = Some(pipeline.cuda_context().handle());
    dec_cfg.color_override = Some(info.color);
    dec_cfg.default_duration_us = default_dur_us;
    let mut decoder = NvdecDecoder::new(dec_cfg).map_err(|e| e.to_string())?;

    let mut source_frames = 0u32;
    let mut presented_frames = 0u32;
    let mut rife_pairs = 0u32;
    let mut dup_skipped = 0u32;

    let mut sum_nvdec = 0.0f64;
    let mut sum_pre = 0.0f64;
    let mut sum_rife = 0.0f64;
    let mut sum_sr = 0.0f64;
    let mut sum_present = 0.0f64;
    let mut step_totals: Vec<f32> = Vec::with_capacity(320);

    let mut last_out_dims = (info.width, info.height);
    let mut last_ep = "CUDA Native".to_string();
    let mut max_vram_used = 0u32;

    let wall_start = Instant::now();
    let mut eof = false;
    let mut retired: VecDeque<(GpuFrame, CudaEvent, CudaEvent)> = VecDeque::with_capacity(3);
    let mut free_events: Vec<(CudaEvent, CudaEvent)> = Vec::with_capacity(4);

    while !eof {
        let t_nv0 = Instant::now();
        let pkt_opt = demux.next_video_packet().map_err(|e| e.to_string())?;
        let frames = match pkt_opt {
            Some(pkt) => decoder.decode_packet(&pkt).map_err(|e| e.to_string())?,
            None => {
                eof = true;
                decoder.drain().map_err(|e| e.to_string())?
            }
        };
        let nvdec_batch_ms = t_nv0.elapsed().as_secs_f32() * 1000.0;
        let per_frame_nvdec = if frames.is_empty() {
            0.0
        } else {
            nvdec_batch_ms / (frames.len() as f32)
        };

        for f in frames {
            if let Some(limit) = max_frames {
                if source_frames >= limit {
                    eof = true;
                    break;
                }
            }
            while let Some(front) = retired.front() {
                if CudaEvent::elapsed_ms(&front.1, &front.2).is_ok() {
                    if let Some((done_f, s, e)) = retired.pop_front() {
                        drop(done_f);
                        free_events.push((s, e));
                    }
                } else {
                    break;
                }
            }
            while retired.len() >= 2 {
                if let Some((oldest_f, s, e)) = retired.pop_front() {
                    let _ = e.synchronize();
                    drop(oldest_f);
                    free_events.push((s, e));
                }
            }
            let (s_ev, e_ev) = if let Some(pair) = free_events.pop() {
                pair
            } else {
                (
                    pipeline.create_stream_event()?,
                    pipeline.create_stream_event()?,
                )
            };
            pipeline.record_stream_event(&s_ev)?;

            let step_t0 = Instant::now();
            let metrics = pipeline.process_and_present_frame(
                &f,
                mode,
                CompareConfig::default(),
                0,
                true,
                |_| true,
            )?;
            pipeline.record_stream_event(&e_ev)?;
            retired.push_back((f, s_ev, e_ev));
            let step_wall_ms = step_t0.elapsed().as_secs_f32() * 1000.0 + per_frame_nvdec;

            source_frames += 1;
            presented_frames += metrics.frames_presented;
            if matches!(mode, AiMode::Rife2x | AiMode::RifePlusSpan2x) && source_frames > 1 {
                rife_pairs += 1;
                if metrics.dup_skipped {
                    dup_skipped += 1;
                }
            }

            sum_nvdec += per_frame_nvdec as f64;
            sum_pre += metrics.cuda_pre_ms as f64;
            sum_rife += metrics.rife_ms as f64;
            sum_sr += metrics.sr_ms as f64;
            sum_present += metrics.present_ms as f64;
            step_totals.push(step_wall_ms);

            last_out_dims = (metrics.output_width, metrics.output_height);
            last_ep = metrics.active_ep;
            let (used, _) = pipeline.vram_mb();
            if used > max_vram_used {
                max_vram_used = used;
            }
        }
    }
    let _ = pipeline.synchronize_stream();
    retired.clear();
    pipeline.release_all_enhance_sessions();
    pipeline.release_frame_buffers();

    let elapsed_secs = wall_start.elapsed().as_secs_f64().max(1e-6);
    let effective_fps = (presented_frames as f64 / elapsed_secs) as f32;
    let denom = source_frames.max(1) as f64;
    let dup_skip_pct = if rife_pairs > 0 {
        (dup_skipped as f32 / rife_pairs as f32) * 100.0
    } else {
        0.0
    };

    Ok(BenchRow {
        clip: clip_name.to_string(),
        source_dims,
        mode: mode_label(mode).to_string(),
        frames: presented_frames,
        source_frames,
        effective_fps,
        avg_nvdec_ms: (sum_nvdec / denom) as f32,
        avg_cuda_pre_ms: (sum_pre / denom) as f32,
        avg_rife_ms: (sum_rife / denom) as f32,
        avg_sr_ms: (sum_sr / denom) as f32,
        avg_present_ms: (sum_present / denom) as f32,
        p95_total_ms: percentile_95(&step_totals),
        dup_skip_pct,
        vram_used_mb: max_vram_used,
        active_ep: last_ep,
        zero_copy: true,
        output_dims: format!("{}x{}", last_out_dims.0, last_out_dims.1),
    })
}

fn main() {
    if std::env::args().any(|a| a == "--pacing") {
        if let Err(err) = danmaku_cuda_player_lib::engine::pacing_bench::run() {
            eprintln!("Pacing benchmark failed: {err}");
            std::process::exit(1);
        }
        return;
    }
    let mut max_frames: Option<u32> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--max-frames" {
            if let Some(v) = args.next() {
                max_frames = v.parse::<u32>().ok();
            }
        } else if let Some(v) = arg.strip_prefix("--max-frames=") {
            max_frames = v.parse::<u32>().ok();
        }
    }

    let test_mp4 = resolve_test_mp4();
    let bench_1080p = assets_root().join("bench_1080p24.mp4");

    let clips: Vec<(&str, PathBuf)> = vec![
        ("test.mp4", test_mp4),
        ("bench_1080p24.mp4", bench_1080p),
    ];

    for (name, path) in &clips {
        if !path.is_file() {
            eprintln!("ERROR: benchmark clip `{name}` missing at {}", path.display());
            std::process::exit(1);
        }
    }

    let mut pipeline = GpuVideoPipeline::new_offscreen(1920, 1080)
        .expect("failed to initialize headless zero-copy CUDA+D3D11 OffscreenHost pipeline");

    let modes = [
        AiMode::Off,
        AiMode::CudaSharpen2x,
        AiMode::Span2x,
        AiMode::Rife2x,
        AiMode::RifePlusSpan2x,
    ];

    let mut rows = Vec::with_capacity(clips.len() * modes.len());
    for (clip_name, clip_path) in &clips {
        for &mode in &modes {
            eprintln!(
                "[bench] running clip={clip_name} mode={} ...",
                mode_label(mode)
            );
            let row = run_clip_mode(&mut pipeline, clip_name, clip_path, mode, max_frames)
                .unwrap_or_else(|e| panic!("benchmark failed for {clip_name} / {}: {e}", mode_label(mode)));
            rows.push(row);
        }
    }

    println!("# Danmaku CUDA Player — Zero-Copy Headless Benchmark\n");
    println!(
        "GPU: `{}` | Zero-Copy: `true` | Pipeline: `nvdec -> cuda-core -> ai-pipeline -> d3d11-present (OffscreenHost)`\n",
        pipeline.gpu_name()
    );
    println!(
        "| Clip | Mode | Frames | Effective FPS | NVDEC ms | CUDA ms | RIFE ms | SR ms | Present ms | P95 Total ms | Dup Skip % | VRAM MB | Active EP | Zero-Copy | Output |"
    );
    println!(
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- | --- |"
    );
    for r in &rows {
        println!(
            "| {} ({}) | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.1}% | {} | {} | {} | {} |",
            r.clip,
            r.source_dims,
            r.mode,
            r.frames,
            r.effective_fps,
            r.avg_nvdec_ms,
            r.avg_cuda_pre_ms,
            r.avg_rife_ms,
            r.avg_sr_ms,
            r.avg_present_ms,
            r.p95_total_ms,
            r.dup_skip_pct,
            r.vram_used_mb,
            r.active_ep,
            r.zero_copy,
            r.output_dims
        );
    }

    println!("\n```json");
    println!("{}", serde_json::to_string_pretty(&rows).unwrap());
    println!("```");
}
