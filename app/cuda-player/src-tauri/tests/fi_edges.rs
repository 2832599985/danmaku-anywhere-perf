//! 4K line stability under simultaneous super-resolution and interpolation.
use cuda_types::{
    ColorMatrix, CompareConfig, DecodedGpuFrame, EnhanceConfig, FiMode, FiResolution, PixelFormat,
    SrQuality, TargetScale,
};
use danmaku_cuda_player_lib::pipeline::{GpuVideoPipeline, PaceAction};

const W: usize = 1920;
const H: usize = 1080;
fn scene(shift: f32) -> Vec<u8> {
    let mut y = vec![204; W * H];
    for j in 0..H {
        for i in 0..W {
            let edge = 180.0 + 0.317 * i as f32 + shift;
            let coverage = (2.4 - (j as f32 - edge).abs()).clamp(0.0, 1.0);
            y[j * W + i] = (204.0 - 175.0 * coverage).round() as u8;
        }
    }
    y
}

fn score(data: &[u8]) -> (f64, f64, f64) {
    let mut center = vec![];
    let mut span = vec![];
    let mut contrast = 0.0;
    for x in 120..3720 {
        let y = (360.0 + 0.317 * x as f64) as usize;
        let mut mass = 0.;
        let mut moment = 0.;
        let mut peak = 0f64;
        for j in y - 35..=y + 35 {
            let ink = (216.0 - data[(j * 3840 + x) * 4] as f64).max(0.0);
            mass += ink;
            moment += ink * j as f64;
            peak = peak.max(ink);
        }
        assert!(mass > 100.);
        center.push(moment / mass);
        span.push(mass / 200.);
        contrast += peak;
    }
    let roughness = |v: &[f64]| {
        (v.windows(3)
            .map(|t| (t[0] + t[2] - 2. * t[1]).powi(2))
            .sum::<f64>()
            / (v.len() - 2) as f64)
            .sqrt()
    };
    (
        roughness(&center),
        roughness(&span),
        contrast / center.len() as f64,
    )
}

#[test]
#[ignore = "RTX 4060 visual regression: run with --ignored --nocapture"]
fn moving_lines() {
    let mut p = GpuVideoPipeline::new_offscreen(1920, 1080).unwrap();
    let ctx = p.cuda_context().clone();
    let a = ctx.alloc(W * H).unwrap();
    let b = ctx.alloc(W * H).unwrap();
    let uv = ctx.alloc(W * H / 2).unwrap();
    uv.upload_sync(&vec![128; W * H / 2]).unwrap();
    a.upload_sync(&scene(0.)).unwrap();
    let f0 = DecodedGpuFrame {
        luma_ptr: a.raw_ptr(),
        chroma_ptr: uv.raw_ptr(),
        pitch: W,
        width: W as u32,
        height: H as u32,
        format: PixelFormat::Nv12,
        color: ColorMatrix::Bt709Limited,
        pts_us: 0,
        duration_us: 41667,
    };
    let f1 = DecodedGpuFrame {
        luma_ptr: b.raw_ptr(),
        pts_us: 41667,
        ..f0
    };
    for shift in [1.5, 8.] {
        b.upload_sync(&scene(shift)).unwrap();
        for res in [FiResolution::P480, FiResolution::P720, FiResolution::P1080] {
            for tier in [SrQuality::Balanced, SrQuality::Quality] {
                let cfg = EnhanceConfig {
                    sr_enabled: true,
                    sr_quality: tier,
                    fi_enabled: true,
                    fi_multiplier: 2,
                    fi_mode: FiMode::Multiplier,
                    fi_resolution: res,
                    target_scale: if tier == SrQuality::Quality {
                        TargetScale::X8
                    } else {
                        TargetScale::P2160
                    },
                    ..Default::default()
                };
                p.reset_temporal();
                p.process_and_present_enhance(
                    &f0,
                    cfg,
                    24.,
                    CompareConfig::default(),
                    0,
                    true,
                    |_| true,
                )
                .unwrap();
                let step = p
                    .process_and_present_enhance_paced(
                        &f1,
                        cfg,
                        24.,
                        CompareConfig::default(),
                        0,
                        true,
                        |_, sub, _| {
                            if sub {
                                PaceAction::Present
                            } else {
                                PaceAction::Interrupt
                            }
                        },
                    )
                    .unwrap();
                assert_eq!(step.frames_presented, 1);
                assert!(!step.active_ep.contains("fallback"), "{}", step.active_ep);
                let img = p.capture_screenshot().unwrap();
                assert_eq!((img.width, img.height), (3840, 2160));
                let (jag, thickness, contrast) = score(&img.rgba);
                println!("EDGE {shift} {res:?} {tier:?} center={jag:.4} width={thickness:.4} contrast={contrast:.1}");
                assert!(jag < 0.075 && thickness < 0.18, "unstable line geometry");
                assert!(contrast >= 175., "stroke contrast lost");
            }
        }
    }
}

fn thick_curved_scene(shift: f32) -> Vec<u8> {
    let mut y = vec![196u8; W * H];
    for j in 0..H {
        for i in 0..W {
            let bg_stripe = if (i / 48) % 2 == 0 { 196.0f32 } else { 150.0f32 };
            let horiz_line = if (j % 120) < 3 { -55.0f32 } else { 0.0f32 };
            y[j * W + i] = (bg_stripe + horiz_line).clamp(20.0, 235.0) as u8;
        }
    }
    let cx = 960.0 + shift;
    let cy = 540.0 + shift * 0.25;
    let radius = 190.0f32;
    let half_stroke = 3.2f32;
    for j in 220..880 {
        for i in 600..1360 {
            let dx = i as f32 - cx;
            let dy = j as f32 - cy;
            let d_edge = (dx * dx + (dy * 0.85) * (dy * 0.85)).sqrt() - radius;
            let inside = (-d_edge + 0.5).clamp(0.0, 1.0);
            let mut val = y[j * W + i] as f32 * (1.0 - inside) + 212.0 * inside;
            let stroke_cov = (half_stroke - d_edge.abs()).clamp(0.0, 1.0);
            val = val * (1.0 - stroke_cov) + 20.0 * stroke_cov;
            y[j * W + i] = val.round().clamp(16.0, 235.0) as u8;
        }
    }
    y
}

#[test]
#[ignore = "RTX 4060 visual regression: run with --ignored --nocapture"]
fn moving_thick_curved_contours() {
    let mut p = GpuVideoPipeline::new_offscreen(1920, 1080).unwrap();
    let ctx = p.cuda_context().clone();
    let a = ctx.alloc(W * H).unwrap();
    let b = ctx.alloc(W * H).unwrap();
    let uv = ctx.alloc(W * H / 2).unwrap();
    uv.upload_sync(&vec![128; W * H / 2]).unwrap();
    a.upload_sync(&thick_curved_scene(0.0)).unwrap();
    let f0 = DecodedGpuFrame {
        luma_ptr: a.raw_ptr(),
        chroma_ptr: uv.raw_ptr(),
        pitch: W,
        width: W as u32,
        height: H as u32,
        format: PixelFormat::Nv12,
        color: ColorMatrix::Bt709Limited,
        pts_us: 0,
        duration_us: 41_667,
    };

    // 1) Verify SR-only produces zero white ringing halo (>236; native maxY is ~228, old Balanced hit 255).
    for tier in [SrQuality::Fast, SrQuality::Balanced, SrQuality::Quality] {
        let cfg = EnhanceConfig {
            sr_enabled: true,
            sr_quality: tier,
            fi_enabled: false,
            target_scale: TargetScale::P2160,
            ..Default::default()
        };
        p.reset_temporal();
        p.process_and_present_enhance(&f0, cfg, 24.0, CompareConfig::default(), 0, false, |_| true)
            .unwrap();
        let img = p.capture_screenshot().unwrap();
        let mut max_y = 0.0f32;
        for y in 720..1200 {
            for x in 2060..2540 {
                let i = (y * 3840 + x) * 4;
                let l = 0.2126 * img.rgba[i] as f32
                    + 0.7152 * img.rgba[i + 1] as f32
                    + 0.0722 * img.rgba[i + 2] as f32;
                max_y = max_y.max(l);
            }
        }
        println!("THICK_SR {tier:?} maxY={max_y:.1}");
        assert!(max_y <= 236.0, "white halo overshoot on {tier:?}: maxY={max_y:.1}");
    }

    // 2) Verify moving thick black contour crossing static horizontal lines (shift=9.0px) has
    // no anchor punch-through hole at y=960 (native y=480, static horizontal line!) and stays clean.
    b.upload_sync(&thick_curved_scene(9.0)).unwrap();
    let f1 = DecodedGpuFrame {
        luma_ptr: b.raw_ptr(),
        pts_us: 41_667,
        ..f0
    };
    for res in [FiResolution::P720, FiResolution::P1080] {
        for tier in [SrQuality::Balanced, SrQuality::Quality] {
            let cfg = EnhanceConfig {
                sr_enabled: true,
                sr_quality: tier,
                fi_enabled: true,
                fi_multiplier: 2,
                fi_mode: FiMode::Multiplier,
                fi_resolution: res,
                target_scale: TargetScale::P2160,
                ..Default::default()
            };
            p.reset_temporal();
            p.process_and_present_enhance(&f0, cfg, 24.0, CompareConfig::default(), 0, true, |_| true)
                .unwrap();
            let step = p
                .process_and_present_enhance_paced(
                    &f1,
                    cfg,
                    24.0,
                    CompareConfig::default(),
                    0,
                    true,
                    |_, sub, _| if sub { PaceAction::Present } else { PaceAction::Interrupt },
                )
                .unwrap();
            assert_eq!(step.frames_presented, 1);
            let sub = p.capture_screenshot().unwrap();
            // Along y=960 (4K row of static horizontal line y=480), the moving thick black arc's
            // midpoint center lies near x = 2 * (960 + 4.5 + sqrt(190^2 - (0.85*(480-541.125))^2)) ~= 2294.
            // Scan x in 2270..2320: the black stroke core MUST remain solid dark (min_y < 42, zero punched hole!).
            let mut min_y = 255.0f32;
            let mut dark_span = 0usize;
            for x in 2265..2325 {
                let i = (960 * 3840 + x) * 4;
                let l = 0.2126 * sub.rgba[i] as f32
                    + 0.7152 * sub.rgba[i + 1] as f32
                    + 0.0722 * sub.rgba[i + 2] as f32;
                min_y = min_y.min(l);
                if l < 65.0 {
                    dark_span += 1;
                }
            }
            println!("THICK_CROSS {res:?} {tier:?} minY={min_y:.1} dark_span={dark_span}");
            assert!(min_y < 42.0 && dark_span >= 8, "thick black contour broken/punched at static line crossing: minY={min_y:.1} span={dark_span}");
        }
    }
}
