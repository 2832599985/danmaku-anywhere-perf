//! Real-time, muted NVDEC → RIFE → offscreen D3D11 regression benchmark.
//! Sample the final pacer decision, never the speculative pre-inference checks.
use super::*;
use cuda_types::{assets_root, FiMode, FiResolution};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;

// Frame index 6 is exactly 250 ms, on the 60/96/120 Hz grids.
const WARMUP: usize = 7;
const SOURCE_FRAMES: usize = 72;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    pts_us: i64,
    submit_us: u64,
    generated: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Stats {
    target_fps: usize,
    fps: f64,
    low_1pct_fps: f64,
    ideal_ms: f64,
    min_ms: f64,
    p05_ms: f64,
    median_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
    p95_jitter_ms: f64,
    p99_jitter_ms: f64,
    short: usize,
    long: usize,
    outlier_pct: f64,
    expected: usize,
    submitted: usize,
    skipped: usize,
    failures: Vec<&'static str>,
}

fn summarize(target: usize, samples: &[Sample], skipped: usize) -> Result<Stats, String> {
    if samples.len() < 2 {
        return Err("Too few submissions to measure pacing".into());
    }
    let expected = SOURCE_FRAMES * target / 24;
    let ideal = 1000.0 / target as f64;
    let mut gaps: Vec<_> = samples
        .windows(2)
        .map(|pair| (pair[1].submit_us - pair[0].submit_us) as f64 / 1000.0)
        .collect();
    gaps.sort_by(f64::total_cmp);
    let n = gaps.len();
    let percentile = |values: &[f64], p: usize| values[(n * p).div_ceil(100) - 1];
    let mut jitter: Vec<_> = gaps.iter().map(|dt| (dt - ideal).abs()).collect();
    jitter.sort_by(f64::total_cmp);
    let p95_jitter_ms = percentile(&jitter, 95);
    let short = gaps.iter().filter(|&&dt| dt < ideal * 2.0 / 3.0).count();
    let long = gaps.iter().filter(|&&dt| dt > ideal * 4.0 / 3.0).count();
    let outlier_pct = 100.0 * (short + long) as f64 / n as f64;
    let slow = n.div_ceil(100);
    let elapsed = (samples[n].submit_us - samples[0].submit_us) as f64 / 1000.0;
    if elapsed <= 0.0 {
        return Err("Submission clock did not advance".into());
    }
    let fps = n as f64 * 1000.0 / elapsed;
    let low_1pct_fps = slow as f64 * 1000.0 / gaps[n - slow..].iter().sum::<f64>();
    let mut failures = Vec::new();
    if samples.len().abs_diff(expected) * 100 > expected || skipped * 100 > expected {
        failures.push("frame count or skips > 1%");
    }
    if (fps / target as f64 - 1.0).abs() > 0.02 {
        failures.push("FPS deviation > 2%");
    }
    if p95_jitter_ms > ideal * 0.15 {
        failures.push("P95 absolute jitter > 15% of interval");
    }
    if outlier_pct > 2.0 {
        failures.push("short + long intervals > 2%");
    }
    if gaps[n - 1] > ideal * 3.0 {
        failures.push("stall > 3 intervals");
    }
    if samples.windows(2).any(|p| p[1].pts_us <= p[0].pts_us) {
        failures.push("non-monotonic presentation timestamps");
    }
    Ok(Stats {
        target_fps: target,
        fps,
        low_1pct_fps,
        ideal_ms: ideal,
        min_ms: gaps[0],
        p05_ms: percentile(&gaps, 5),
        median_ms: percentile(&gaps, 50),
        p95_ms: percentile(&gaps, 95),
        p99_ms: percentile(&gaps, 99),
        max_ms: gaps[n - 1],
        p95_jitter_ms,
        p99_jitter_ms: percentile(&jitter, 99),
        short,
        long,
        outlier_pct,
        expected,
        submitted: samples.len(),
        skipped,
        failures,
    })
}

#[derive(Serialize)]
struct Case {
    name: String,
    gpu: String,
    provider: String,
    stats: Stats,
    samples: Vec<Sample>,
}

fn measure(path: &Path, resolution: FiResolution, target: usize) -> Result<Case, String> {
    let mut pipeline = GpuVideoPipeline::new_offscreen(1920, 1080)?;
    let demux = Demuxer::open(path).map_err(|e| e.to_string())?;
    let info = demux.info().clone();
    if (info.width, info.height) != (1920, 1080)
        || !info.fps.is_finite()
        || (info.fps - 24.0).abs() > 0.001
    {
        return Err("Expected the 1920x1080 24 FPS setup fixture".into());
    }
    let mut config = NvdecConfig::new(info.codec);
    config.cuda_context = Some(pipeline.cuda_context().handle());
    config.color_override = Some(info.color);
    config.default_duration_us = 41_667;
    let decoder = NvdecDecoder::new(config).map_err(|e| e.to_string())?;
    let mut media = ActiveMedia::open_parts(demux, decoder, None)?;
    let mut tracker = TelemetryTracker::new();
    let cfg = EnhanceConfig {
        sr_enabled: false,
        fi_enabled: true,
        fi_resolution: resolution,
        fi_mode: if target == 96 {
            FiMode::Multiplier
        } else {
            FiMode::TargetFps
        },
        fi_multiplier: 4,
        fi_target_fps: target as u16,
        ..Default::default()
    };
    let shared = SharedControls::new(true);
    let (_tx, rx) = mpsc::channel();
    let mut samples = Vec::with_capacity(SOURCE_FRAMES * target / 24);
    let mut skipped = 0;
    let mut start = Instant::now();
    let mut previous_pts = 0;
    let mut provider = String::new();
    let mut interrupt_cmd = None;
    let mut exit = false;
    for i in 0..WARMUP + SOURCE_FRAMES {
        let f = pump_next_video_frame(&mut media, &mut tracker)?
            .ok_or_else(|| format!("Fixture ended at frame {i}"))?;
        let warm = i < WARMUP;
        if i == WARMUP {
            pipeline.synchronize_stream()?;
            shared.clock.seek(previous_pts as f64 / 1e6);
            start = Instant::now();
            shared.clock.play();
        }
        let allow = warm
            || should_allow_rife_at_pts(
                f.pts_us,
                (shared.clock.pacing_position_secs() * 1e6) as i64,
                0,
                1.0,
            );
        let before = samples.len();
        let fence = media.take_fence_pair(&pipeline)?;
        pipeline.record_stream_event(&fence.0)?;
        let step = pipeline.process_and_present_enhance_budgeted(
            &f,
            cfg,
            24.0,
            CompareConfig::default(),
            0,
            allow,
            Some(41_667),
            |pts, sub, wait| {
                if warm {
                    return PaceAction::Present;
                }
                let action =
                    pace_frame_or_subframe(&shared, &rx, &mut interrupt_cmd, &mut exit, pts, sub, wait);
                if wait && action == PaceAction::Present {
                    samples.push(Sample {
                        pts_us: pts,
                        submit_us: start.elapsed().as_micros() as u64,
                        generated: sub,
                    });
                }
                if action == PaceAction::SkipSubframe {
                    skipped += 1;
                }
                action
            },
        )?;
        pipeline.record_stream_event(&fence.1)?;
        previous_pts = f.pts_us;
        media.retire_current_frame(f, fence);
        if step.interrupted || step.active_ep.contains("RIFE fallback") {
            return Err(format!("Pacing path unavailable: {}", step.active_ep));
        }
        if !warm && samples.len() - before != step.frames_presented as usize {
            return Err("Pacer decisions differ from submitted frame count".into());
        }
        provider = step.active_ep;
    }
    pipeline.synchronize_stream()?;
    let stats = summarize(target, &samples, skipped)?;
    Ok(Case {
        name: format!("{resolution:?}-{target}"),
        gpu: pipeline.gpu_name().to_string(),
        provider,
        stats,
        samples,
    })
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let clip = assets_root().join("bench_1080p24.mp4");
    if !clip.is_file() {
        return Err(format!(
            "Missing {}. Run scripts/setup-cuda-runtime.ps1 first.",
            clip.display()
        )
        .into());
    }
    let hash = format!("{:x}", Sha256::digest(fs::read(&clip)?));
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/pacing-bench");
    fs::create_dir_all(&dir)?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let report = dir.join(format!("{timestamp}.json"));
    let mut cases = vec![];
    println!("Muted 1080p24 / SR off / offscreen submission timing (ms)");
    println!("case        fps    1%low   P05    P50    P95    P99    max   |err|95  short/long  frames  skips");
    for resolution in [FiResolution::P480, FiResolution::P720] {
        for target in [96, 60, 120] {
            let case = measure(&clip, resolution, target)?;
            let s = &case.stats;
            println!("{:<10} {:6.2} {:6.2} {:6.2} {:6.2} {:6.2} {:6.2} {:6.2} {:7.3} {:5}/{:<5} {}/{}  {}  {}",
                case.name,s.fps,s.low_1pct_fps,s.p05_ms,s.median_ms,s.p95_ms,s.p99_ms,s.max_ms,
                s.p95_jitter_ms,s.short,s.long,s.submitted,s.expected,s.skipped,
                if s.failures.is_empty() {"PASS".into()} else {format!("FAIL: {}",s.failures.join(", "))});
            cases.push(case);
        }
    }
    let passed = cases.iter().all(|c| c.stats.failures.is_empty());
    let json = serde_json::json!({
        "schema": 1, "timestampMs":timestamp, "clipSha256":hash,
        "warmupSourceFrames": WARMUP, "measuredSourceFrames": SOURCE_FRAMES,
        "passed":passed, "cases":cases,
    });
    fs::write(&report, serde_json::to_vec_pretty(&json)?)?;
    println!("Report: {}", report.canonicalize()?.display());
    if !passed {
        return Err("Frame pacing regression; inspect the per-frame JSON trace".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(jitter: bool) -> Vec<Sample> {
        (0..288)
            .map(|i| {
                let pts_us = i * 1_000_000 / 96;
                let offset = if jitter && i % 2 == 1 && i != 287 {
                    9000
                } else {
                    0
                };
                Sample {
                    pts_us,
                    submit_us: (pts_us + offset) as u64,
                    generated: i % 4 != 3,
                }
            })
            .collect()
    }

    #[test]
    fn high_average_fps_does_not_hide_bursts() {
        let steady = summarize(96, &trace(false), 0).unwrap();
        let bursts = summarize(96, &trace(true), 0).unwrap();
        assert!(steady.failures.is_empty());
        assert_eq!(steady.fps, bursts.fps);
        assert!(bursts.outlier_pct > 95.0 && !bursts.failures.is_empty());
    }

    #[test]
    fn lost_frames_and_single_long_stalls_are_not_hidden_by_percentiles() {
        let mut frames = trace(false);
        frames.drain(100..105);
        let stats = summarize(96, &frames, 5).unwrap();
        assert!(stats.p95_jitter_ms < 0.01);
        assert!(stats.failures.contains(&"stall > 3 intervals"));
        assert!(stats.failures.contains(&"frame count or skips > 1%"));
    }
}
