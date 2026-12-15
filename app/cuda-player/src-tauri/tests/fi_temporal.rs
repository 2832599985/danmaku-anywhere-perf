//! Temporal quality regression suite for 4K FI + SR (`pnpm bench:temporal`).
//!
//! Covers:
//!   1. `contour_breathing`: Moving bold 3.2px black anime silhouette (7px/frame) across 4 frames,
//!      comparing actual 4K keyframes vs interpolated subframes on stroke width breathing,
//!      black-core luma softening (`core_min_y_delta`), ink mass ratio, and white halo ceiling.
//!   2. `static_bg_shimmer`: Static detailed architectural background + moving foreground across
//!      4 frames, measuring temporal MAE & P99 pixel delta on the unoccluded static background
//!      across `kf0 -> sub01 -> kf1 -> sub12 -> kf2`.
//!   3. `large_motion_occlusion`: Fast-moving (56px/frame) dark-maroon bar sweeping across a
//!      static warm-beige cel face/ear with 3px black outlines (modeled on real anime occlusion
//!      bleed/ghosting), measuring impossible chroma bleed, ghost edge energy at prev/curr wakes,
//!      static black outline integrity, and midpoint bar presence.
//!   4. Optional real-clip probe & 4K crop dumper via `TEMP_CHECK_CLIP` (+ `TEMP_CHECK_SEEK_SEC`,
//!      `TEMP_DUMP_DIR`, `TEMP_CROP_RECT`, `TEMP_CHECK_PAIR`, `TEMP_CHECK_FRAMES`, `TEMP_ONLY_CLIP`).

use cuda_core::CudaBuffer;
use cuda_types::{
    ColorMatrix, CompareConfig, DecodedGpuFrame, EnhanceConfig, FiMode, FiResolution, PixelFormat,
    SrQuality, TargetScale,
};
use danmaku_cuda_player_lib::pipeline::{GpuVideoPipeline, PaceAction};
use nvdec::{Demuxer, NvdecConfig, NvdecDecoder};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const W: usize = 1920;
const H: usize = 1080;
const OUT_W: usize = 3840;
const OUT_H: usize = 2160;
const FRAME_DUR_US: i64 = 41_667;

// ============================================================================
// Minimal zero-dependency uncompressed-DEFLATE PNG writer (for visual crops)
// ============================================================================

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    let c = crc32(&out[start..]);
    out.extend_from_slice(&c.to_be_bytes());
}

fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) {
    assert_eq!(rgba.len(), width as usize * height as usize * 4);
    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in 0..height as usize {
        raw.push(0u8); // filter type 0 (None)
        raw.extend_from_slice(&rgba[row * stride..(row + 1) * stride]);
    }
    // Wrap raw scanlines in zlib stored (uncompressed) DEFLATE blocks.
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78); // CMF: deflate, 32K window
    zlib.push(0x01); // FLG: no dict, check bits ok (0x7801 % 31 == 0)
    let mut pos = 0usize;
    while pos < raw.len() {
        let len = (raw.len() - pos).min(65535);
        let is_final = pos + len >= raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let l16 = len as u16;
        zlib.extend_from_slice(&l16.to_le_bytes());
        zlib.extend_from_slice(&(!l16).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + len]);
        pos += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // color type RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &zlib);
    push_png_chunk(&mut png, b"IEND", &[]);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, png).unwrap();
}

fn crop_rgba(src: &[u8], src_w: usize, src_h: usize, x0: usize, y0: usize, cw: usize, ch: usize) -> Vec<u8> {
    let mut out = vec![0u8; cw * ch * 4];
    for dy in 0..ch {
        let sy = (y0 + dy).min(src_h - 1);
        for dx in 0..cw {
            let sx = (x0 + dx).min(src_w - 1);
            let si = (sy * src_w + sx) * 4;
            let di = (dy * cw + dx) * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

fn concat_crops_h(crops: &[&[u8]], cw: usize, ch: usize, gap: usize) -> (u32, u32, Vec<u8>) {
    let total_w = crops.len() * cw + crops.len().saturating_sub(1) * gap;
    let mut out = vec![24u8; total_w * ch * 4];
    for px in out.chunks_exact_mut(4) {
        px[3] = 255;
    }
    for (idx, c) in crops.iter().enumerate() {
        let ox = idx * (cw + gap);
        for y in 0..ch {
            let src_off = y * cw * 4;
            let dst_off = (y * total_w + ox) * 4;
            out[dst_off..dst_off + cw * 4].copy_from_slice(&c[src_off..src_off + cw * 4]);
        }
    }
    (total_w as u32, ch as u32, out)
}

// ============================================================================
// Color & NV12 synthetic helpers
// ============================================================================

#[inline]
fn luma_bt709(r: u8, g: u8, b: u8) -> f64 {
    0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64
}

#[inline]
fn bt709_limited_yuv_to_rgb_f32(y: f32, u: f32, v: f32) -> (f32, f32, f32) {
    let yn = (y - 16.0) / 219.0;
    let cb = (u - 128.0) / 224.0;
    let cr = (v - 128.0) / 224.0;
    let r = (yn + 1.5748 * cr).clamp(0.0, 1.0) * 255.0;
    let g = (yn - 0.18732427 * cb - 0.46812427 * cr).clamp(0.0, 1.0) * 255.0;
    let b = (yn + 1.8556 * cb).clamp(0.0, 1.0) * 255.0;
    (r, g, b)
}

struct Nv12Host {
    y: Vec<u8>,
    uv: Vec<u8>,
}

impl Nv12Host {
    fn from_yuv444(y_f: &[f32], u_f: &[f32], v_f: &[f32]) -> Self {
        assert_eq!(y_f.len(), W * H);
        let mut y = vec![0u8; W * H];
        for i in 0..W * H {
            y[i] = y_f[i].round().clamp(16.0, 235.0) as u8;
        }
        let mut uv = vec![128u8; W * H / 2];
        for cy in 0..(H / 2) {
            for cx in 0..(W / 2) {
                let i00 = (cy * 2) * W + (cx * 2);
                let i10 = i00 + 1;
                let i01 = i00 + W;
                let i11 = i01 + 1;
                let u_avg = 0.25 * (u_f[i00] + u_f[i10] + u_f[i01] + u_f[i11]);
                let v_avg = 0.25 * (v_f[i00] + v_f[i10] + v_f[i01] + v_f[i11]);
                let off = cy * W + cx * 2;
                uv[off] = u_avg.round().clamp(16.0, 240.0) as u8;
                uv[off + 1] = v_avg.round().clamp(16.0, 240.0) as u8;
            }
        }
        Self { y, uv }
    }
}

struct GpuNv12Seq {
    _y_bufs: Vec<CudaBuffer>,
    _uv_bufs: Vec<CudaBuffer>,
    frames: Vec<DecodedGpuFrame>,
}

fn upload_nv12_sequence(p: &GpuVideoPipeline, seq: &[Nv12Host]) -> GpuNv12Seq {
    let ctx = p.cuda_context().clone();
    let mut y_bufs = Vec::with_capacity(seq.len());
    let mut uv_bufs = Vec::with_capacity(seq.len());
    let mut frames = Vec::with_capacity(seq.len());
    for (idx, host) in seq.iter().enumerate() {
        let yb = ctx.alloc(W * H).unwrap();
        let uvb = ctx.alloc(W * H / 2).unwrap();
        yb.upload_sync(&host.y).unwrap();
        uvb.upload_sync(&host.uv).unwrap();
        frames.push(DecodedGpuFrame {
            luma_ptr: yb.raw_ptr(),
            chroma_ptr: uvb.raw_ptr(),
            pitch: W,
            width: W as u32,
            height: H as u32,
            format: PixelFormat::Nv12,
            color: ColorMatrix::Bt709Limited,
            pts_us: idx as i64 * FRAME_DUR_US,
            duration_us: FRAME_DUR_US,
        });
        y_bufs.push(yb);
        uv_bufs.push(uvb);
    }
    GpuNv12Seq {
        _y_bufs: y_bufs,
        _uv_bufs: uv_bufs,
        frames,
    }
}

fn make_enhance_cfg(res: FiResolution, tier: SrQuality) -> EnhanceConfig {
    EnhanceConfig {
        sr_enabled: true,
        sr_quality: tier,
        fi_enabled: true,
        fi_multiplier: 2,
        fi_mode: FiMode::Multiplier,
        fi_resolution: res,
        target_scale: TargetScale::P2160,
        ..Default::default()
    }
}

/// Captures exact rendered 4K keyframes `[kf0, kf1, ..., kf_{n-1}]` and exact
/// 2x midpoint subframes `[sub01, sub12, ..., sub_{n-2,n-1}]` with full temporal history.
fn render_sequence_2x(
    p: &mut GpuVideoPipeline,
    frames: &[DecodedGpuFrame],
    cfg: EnhanceConfig,
    fps: f32,
) -> (Vec<Vec<u8>>, Vec<Vec<u8>>, String) {
    assert!(frames.len() >= 2);
    // Pass 1: uninterrupted continuous run to capture all keyframes.
    p.reset_temporal();
    let mut kfs = Vec::with_capacity(frames.len());
    let mut active_ep = String::new();
    for (idx, f) in frames.iter().enumerate() {
        let step = p
            .process_and_present_enhance(f, cfg, fps, CompareConfig::default(), 0, true, |_| true)
            .unwrap();
        assert!(
            !step.active_ep.contains("fallback"),
            "unexpected fallback on kf {idx}: {}",
            step.active_ep
        );
        active_ep = step.active_ep;
        let shot = p.capture_screenshot().unwrap();
        assert_eq!((shot.width as usize, shot.height as usize), (OUT_W, OUT_H));
        kfs.push(shot.rgba);
    }

    // Pass 2: replay each pair (f_{k-1} -> f_k) and interrupt right after presenting the subframe,
    // capturing the exact D3D11 interpolated subframe.
    let mut subs = Vec::with_capacity(frames.len() - 1);
    for k in 1..frames.len() {
        p.reset_temporal();
        p.process_and_present_enhance(
            &frames[k - 1],
            cfg,
            fps,
            CompareConfig::default(),
            0,
            true,
            |_| true,
        )
        .unwrap();
        let step = p
            .process_and_present_enhance_paced(
                &frames[k],
                cfg,
                fps,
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
        assert!(
            !step.active_ep.contains("fallback"),
            "unexpected fallback on sub {k}: {}",
            step.active_ep
        );
        assert_eq!(
            step.frames_presented, 1,
            "expected 1 subframe presented on pair {}->{}, dup={} cut={}",
            k - 1,
            k,
            step.dup_skipped,
            step.scene_cut_bypassed
        );
        let shot = p.capture_screenshot().unwrap();
        assert_eq!((shot.width as usize, shot.height as usize), (OUT_W, OUT_H));
        subs.push(shot.rgba);
    }
    (kfs, subs, active_ep)
}

// ============================================================================
// Case 1: Contour Breathing (3.2px moving black anime silhouette across 4 frames)
// ============================================================================

const C1_STEP_X: f32 = 7.0;
const C1_STEP_Y: f32 = 1.75;
const C1_RX: f32 = 185.0;
const C1_RY: f32 = 220.0;

fn contour_breathing_center(t: f32) -> (f32, f32) {
    (930.0 + C1_STEP_X * t, 535.0 + C1_STEP_Y * t)
}

fn build_contour_breathing_frame(t: f32) -> Nv12Host {
    let mut yf = vec![0.0f32; W * H];
    let mut uf = vec![0.0f32; W * H];
    let mut vf = vec![0.0f32; W * H];

    let (cx, cy) = contour_breathing_center(t);
    // Bold 3.2px total width black contour at 1080p (half_stroke = 1.6px with 1px smooth AA).
    let half_stroke = 1.6f32;

    for j in 0..H {
        let bg_y = 172.0 + 14.0 * (j as f32 / H as f32);
        let bg_u = 135.0f32;
        let bg_v = 123.0f32;
        for i in 0..W {
            let idx = j * W + i;
            let mut y = bg_y;
            let mut u = bg_u;
            let mut v = bg_v;

            // Cel-shaded coat shoulder block behind lower silhouette.
            if j > 690 && (i as f32 - cx).abs() < 260.0 {
                y = 132.0;
                u = 148.0;
                v = 114.0;
            }

            // Smooth curved anime head/silhouette ellipse.
            let nx = (i as f32 - cx) / C1_RX;
            let ny = (j as f32 - cy) / C1_RY;
            let r_norm = (nx * nx + ny * ny).sqrt();
            // Approximate signed Euclidean distance in pixels to ellipse boundary.
            let grad_len = ((nx / C1_RX).powi(2) + (ny / C1_RY).powi(2)).sqrt().max(1e-6);
            let d_px = (r_norm - 1.0) / grad_len;

            let inside = (-d_px + 0.5).clamp(0.0, 1.0);
            if inside > 0.0 {
                // Warm cel-shaded skin + cel shadow step on lower-right side.
                let shadow_d = (i as f32 - (cx + 55.0)) * 0.7 + (j as f32 - (cy + 40.0)) * 0.7;
                let shadow_cov = (shadow_d * 0.8 + 0.5).clamp(0.0, 1.0);
                let fill_y = 206.0 * (1.0 - shadow_cov) + 178.0 * shadow_cov;
                let fill_u = 112.0 * (1.0 - shadow_cov) + 110.0 * shadow_cov;
                let fill_v = 140.0 * (1.0 - shadow_cov) + 144.0 * shadow_cov;
                y = y * (1.0 - inside) + fill_y * inside;
                u = u * (1.0 - inside) + fill_u * inside;
                v = v * (1.0 - inside) + fill_v * inside;
            }

            let stroke_cov = (half_stroke + 0.5 - d_px.abs()).clamp(0.0, 1.0);
            if stroke_cov > 0.0 {
                y = y * (1.0 - stroke_cov) + 20.0 * stroke_cov;
                u = u * (1.0 - stroke_cov) + 128.0 * stroke_cov;
                v = v * (1.0 - stroke_cov) + 128.0 * stroke_cov;
            }

            yf[idx] = y;
            uf[idx] = u;
            vf[idx] = v;
        }
    }
    Nv12Host::from_yuv444(&yf, &uf, &vf)
}

#[derive(Debug, Clone, Copy)]
struct ContourMetrics {
    stroke_width: f64,
    core_min_y: f64,
    ink_mass: f64,
    halo_max_y: f64,
}

fn measure_contour_4k(rgba: &[u8], t: f32) -> ContourMetrics {
    let (cx_n, cy_n) = contour_breathing_center(t);
    let cx = cx_n as f64 * 2.0;
    let cy = cy_n as f64 * 2.0;
    let rx = C1_RX as f64 * 2.0;
    let ry = C1_RY as f64 * 2.0;

    let mut width_sum = 0.0;
    let mut min_y_sum = 0.0;
    let mut mass_sum = 0.0;
    let mut halo_max = 0.0f64;
    let mut count = 0usize;

    // Sample upper & side arcs (avoiding coat shoulder at bottom y > 1380 and inner cel shadow step)
    // Angles in degrees: -165..=-15 (top-left through top to top-right, clean skin vs room fill).
    for deg in -165..=-15 {
        if deg % 2 != 0 {
            continue;
        }
        let rad = (deg as f64).to_radians();
        let bx = cx + rx * rad.cos();
        let by = cy + ry * rad.sin();
        // Outward normal to ellipse: (cos/rx, sin/ry) normalized.
        let nx0 = rad.cos() / rx;
        let ny0 = rad.sin() / ry;
        let nlen = (nx0 * nx0 + ny0 * ny0).sqrt();
        let nx = nx0 / nlen;
        let ny = ny0 / nlen;

        let mut profile = [0.0f64; 49]; // s in -24..=24
        for s in -24i32..=24 {
            let px = (bx + nx * s as f64).round().clamp(0.0, (OUT_W - 1) as f64) as usize;
            let py = (by + ny * s as f64).round().clamp(0.0, (OUT_H - 1) as f64) as usize;
            let i = (py * OUT_W + px) * 4;
            let l = luma_bt709(rgba[i], rgba[i + 1], rgba[i + 2]);
            profile[(s + 24) as usize] = l;
            halo_max = halo_max.max(l);
        }

        // Reference background luma from flat interior (-22..-16) and flat exterior (+16..+22).
        let inner_bg: f64 = profile[2..8].iter().sum::<f64>() / 6.0;
        let outer_bg: f64 = profile[41..47].iter().sum::<f64>() / 6.0;
        let mut core_min = 255.0f64;
        let mut mass = 0.0f64;
        let mut fwhm = 0.0f64;
        let mut mid_idx = 24usize;
        for idx in 10..=38 {
            if profile[idx] < core_min {
                core_min = profile[idx];
                mid_idx = idx;
            }
        }
        // Piecewise background baseline (inner skin on s<0, outer room on s>0).
        for idx in 10..=38 {
            let ref_bg = if idx < mid_idx {
                inner_bg
            } else if idx > mid_idx {
                outer_bg
            } else {
                0.5 * (inner_bg + outer_bg)
            };
            let ink = (ref_bg - profile[idx]).max(0.0);
            mass += ink;
            let thresh = 0.5 * (ref_bg + core_min);
            if profile[idx] < thresh {
                fwhm += 1.0;
            }
        }
        width_sum += fwhm;
        min_y_sum += core_min;
        mass_sum += mass;
        count += 1;
    }

    let n = count as f64;
    ContourMetrics {
        stroke_width: width_sum / n,
        core_min_y: min_y_sum / n,
        ink_mass: mass_sum / n,
        halo_max_y: halo_max,
    }
}

fn run_case1_contour_breathing(p: &mut GpuVideoPipeline, dump_dir: Option<&Path>) -> (Vec<Value>, bool) {
    let hosts: Vec<Nv12Host> = (0..4).map(|k| build_contour_breathing_frame(k as f32)).collect();
    let seq = upload_nv12_sequence(p, &hosts);

    let mut rows = Vec::new();
    let mut all_ok = true;
    for res in [FiResolution::P480, FiResolution::P720, FiResolution::P1080] {
        for tier in [SrQuality::Balanced, SrQuality::Quality] {
            let cfg = make_enhance_cfg(res, tier);
            let (kfs, subs, ep) = render_sequence_2x(p, &seq.frames, cfg, 24.0);

            let kf_m: Vec<ContourMetrics> = (0..4).map(|k| measure_contour_4k(&kfs[k], k as f32)).collect();
            let sub_m: Vec<ContourMetrics> = (0..3)
                .map(|k| measure_contour_4k(&subs[k], k as f32 + 0.5))
                .collect();

            let mean = |vals: &[f64]| vals.iter().sum::<f64>() / vals.len() as f64;
            let kf_w = mean(&kf_m.iter().map(|m| m.stroke_width).collect::<Vec<_>>());
            let sub_w = mean(&sub_m.iter().map(|m| m.stroke_width).collect::<Vec<_>>());
            let kf_min_y = mean(&kf_m.iter().map(|m| m.core_min_y).collect::<Vec<_>>());
            let sub_min_y = mean(&sub_m.iter().map(|m| m.core_min_y).collect::<Vec<_>>());
            let kf_mass = mean(&kf_m.iter().map(|m| m.ink_mass).collect::<Vec<_>>());
            let sub_mass = mean(&sub_m.iter().map(|m| m.ink_mass).collect::<Vec<_>>());
            let kf_halo = kf_m.iter().map(|m| m.halo_max_y).fold(0.0f64, f64::max);
            let sub_halo = sub_m.iter().map(|m| m.halo_max_y).fold(0.0f64, f64::max);
            let halo_max_y = kf_halo.max(sub_halo);

            let stroke_width_ratio = sub_w / kf_w.max(1e-6);
            let width_delta = (sub_w - kf_w).abs();
            let core_min_y_delta = sub_min_y - kf_min_y;
            let ink_mass_ratio = sub_mass / kf_mass.max(1e-6);

            let halo_ok = halo_max_y <= 236.0;
            all_ok &= halo_ok;

            if let Some(dir) = dump_dir {
                // Save zoomed crop of upper-right contour on kf1 vs sub12 vs kf2.
                let c_kf1 = crop_rgba(&kfs[1], OUT_W, OUT_H, 2000, 620, 320, 320);
                let c_sub = crop_rgba(&subs[1], OUT_W, OUT_H, 2000, 620, 320, 320);
                let c_kf2 = crop_rgba(&kfs[2], OUT_W, OUT_H, 2000, 620, 320, 320);
                let (tw, th, strip) = concat_crops_h(&[&c_kf1, &c_sub, &c_kf2], 320, 320, 6);
                let fname = format!("case1_contour_{res:?}_{tier:?}.png");
                write_rgba_png(&dir.join(fname), tw, th, &strip);
            }

            println!(
                "CASE1_CONTOUR {res:?} {tier:?} kf_w={kf_w:.2} sub_w={sub_w:.2} w_ratio={stroke_width_ratio:.3} w_delta={width_delta:.2} kf_minY={kf_min_y:.1} sub_minY={sub_min_y:.1} core_minY_delta={core_min_y_delta:+.2} mass_ratio={ink_mass_ratio:.3} halo_maxY={halo_max_y:.1} ok={halo_ok}"
            );
            rows.push(json!({
                "resolution": format!("{res:?}"),
                "tier": format!("{tier:?}"),
                "active_ep": ep,
                "kf_stroke_width": kf_w,
                "sub_stroke_width": sub_w,
                "stroke_width_ratio": stroke_width_ratio,
                "width_delta": width_delta,
                "kf_core_min_y": kf_min_y,
                "sub_core_min_y": sub_min_y,
                "core_min_y_delta": core_min_y_delta,
                "kf_ink_mass": kf_mass,
                "sub_ink_mass": sub_mass,
                "ink_mass_ratio": ink_mass_ratio,
                "kf_halo_max_y": kf_halo,
                "sub_halo_max_y": sub_halo,
                "halo_max_y": halo_max_y,
                "halo_ok": halo_ok,
            }));
        }
    }
    (rows, all_ok)
}

// ============================================================================
// Case 2: Static Background Shimmer (fine static architecture + moving char)
// ============================================================================

fn build_static_bg_shimmer_frame(t: f32) -> Nv12Host {
    let mut yf = vec![0.0f32; W * H];
    let mut uf = vec![0.0f32; W * H];
    let mut vf = vec![0.0f32; W * H];

    // Static detailed anime background across the entire frame (evaluated in unoccluded left half).
    for j in 0..H {
        for i in 0..W {
            let idx = j * W + i;
            if j < 340 {
                // Smooth cel sky/ceiling gradient with subtle diagonal sunbeam.
                let gy = j as f32 / 340.0;
                let gx = i as f32 / W as f32;
                let y = 165.0 + 38.0 * gy + 12.0 * (gx - 0.5);
                let u = 142.0 - 12.0 * gy;
                let v = 120.0 + 6.0 * gy;
                yf[idx] = y;
                uf[idx] = u;
                vf[idx] = v;
            } else {
                // Architectural brick & window-grid facade.
                let brick_row = (j - 340) / 36;
                let brick_y = (j - 340) % 36;
                let x_off = if brick_row % 2 == 1 { 36 } else { 0 };
                let brick_col = (i + x_off) / 72;
                let brick_x = (i + x_off) % 72;
                let mortar = brick_y < 2 || brick_x < 2;
                // Subtle per-brick tone variation.
                let hash = ((brick_row * 37 + brick_col * 17) % 5) as f32;
                let mut y = if mortar { 96.0 } else { 156.0 + hash * 4.5 };
                let mut u = if mortar { 128.0 } else { 120.0 + hash * 1.2 };
                let mut v = if mortar { 128.0 } else { 138.0 - hash * 0.8 };

                // Fine dark window grid panel at x in [220..680], y in [420..860].
                if (220..680).contains(&i) && (420..860).contains(&j) {
                    let wx = i - 220;
                    let wy = j - 420;
                    let frame_border = wx < 6 || wx >= 454 || wy < 6 || wy >= 434;
                    let mullion = (wx % 115) < 3 || (wy % 110) < 3;
                    if frame_border || mullion {
                        y = 32.0;
                        u = 128.0;
                        v = 128.0;
                    } else {
                        y = 188.0 - 0.06 * wy as f32;
                        u = 138.0;
                        v = 122.0;
                    }
                }
                yf[idx] = y;
                uf[idx] = u;
                vf[idx] = v;
            }
        }
    }

    // Moving anime character silhouette sweeping across the right half (x ~ 1240..1640, +16px/frame).
    let cx = 1290.0 + 16.0 * t;
    let cy = 540.0 + 3.0 * t;
    for j in 220..920 {
        for i in 1080..1860 {
            let dx = i as f32 - cx;
            let dy = j as f32 - cy;
            let d = (dx * dx + (dy * 0.72) * (dy * 0.72)).sqrt() - 140.0;
            let inside = (-d + 0.5).clamp(0.0, 1.0);
            let stroke = (2.2 - d.abs()).clamp(0.0, 1.0);
            if inside > 0.0 || stroke > 0.0 {
                let idx = j * W + i;
                let mut y = yf[idx];
                let mut u = uf[idx];
                let mut v = vf[idx];
                if inside > 0.0 {
                    // Striped navy/cream jacket so motion produces strong internal signal.
                    let stripe = if ((dx + 200.0) as i32 / 32) % 2 == 0 { 1.0f32 } else { 0.0 };
                    let fy = 78.0 * stripe + 202.0 * (1.0 - stripe);
                    let fu = 152.0 * stripe + 116.0 * (1.0 - stripe);
                    let fv = 114.0 * stripe + 136.0 * (1.0 - stripe);
                    y = y * (1.0 - inside) + fy * inside;
                    u = u * (1.0 - inside) + fu * inside;
                    v = v * (1.0 - inside) + fv * inside;
                }
                if stroke > 0.0 {
                    y = y * (1.0 - stroke) + 20.0 * stroke;
                    u = u * (1.0 - stroke) + 128.0 * stroke;
                    v = v * (1.0 - stroke) + 128.0 * stroke;
                }
                yf[idx] = y;
                uf[idx] = u;
                vf[idx] = v;
            }
        }
    }

    Nv12Host::from_yuv444(&yf, &uf, &vf)
}

fn roi_pair_diff_stats(a: &[u8], b: &[u8], x0: usize, y0: usize, x1: usize, y1: usize) -> (f64, f64, u8) {
    let mut hist = [0u64; 256];
    let mut sum_rgb = 0u64;
    let mut max_d = 0u8;
    let mut n_px = 0u64;
    for y in y0..y1 {
        let row = y * OUT_W;
        for x in x0..x1 {
            let i = (row + x) * 4;
            let dr = a[i].abs_diff(b[i]);
            let dg = a[i + 1].abs_diff(b[i + 1]);
            let db = a[i + 2].abs_diff(b[i + 2]);
            let dmax = dr.max(dg).max(db);
            sum_rgb += dr as u64 + dg as u64 + db as u64;
            hist[dmax as usize] += 1;
            max_d = max_d.max(dmax);
            n_px += 1;
        }
    }
    let mae = sum_rgb as f64 / (n_px * 3) as f64;
    let target_99 = (n_px as f64 * 0.99).ceil() as u64;
    let mut acc = 0u64;
    let mut p99 = 0u8;
    for (v, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= target_99 {
            p99 = v as u8;
            break;
        }
    }
    (mae, p99 as f64, max_d)
}

fn run_case2_static_bg_shimmer(p: &mut GpuVideoPipeline) -> (Vec<Value>, bool) {
    let hosts: Vec<Nv12Host> = (0..4).map(|k| build_static_bg_shimmer_frame(k as f32)).collect();
    let seq = upload_nv12_sequence(p, &hosts);

    // Unoccluded static background ROI in 4K coords: x in [200..1640], y in [200..1960].
    let (rx0, ry0, rx1, ry1) = (200, 200, 1640, 1960);

    let mut rows = Vec::new();
    let mut all_ok = true;
    for res in [FiResolution::P480, FiResolution::P720, FiResolution::P1080] {
        for tier in [SrQuality::Balanced, SrQuality::Quality] {
            let cfg = make_enhance_cfg(res, tier);
            let (kfs, subs, ep) = render_sequence_2x(p, &seq.frames, cfg, 24.0);

            // Temporal sequence: kf0 -> sub01 -> kf1 -> sub12 -> kf2 (plus sub23 -> kf3).
            let timeline: [&[u8]; 5] = [&kfs[0], &subs[0], &kfs[1], &subs[1], &kfs[2]];
            let mut step_maes = Vec::new();
            let mut step_p99s = Vec::new();
            let mut max_delta = 0u8;
            for pair in timeline.windows(2) {
                let (mae, p99, md) = roi_pair_diff_stats(pair[0], pair[1], rx0, ry0, rx1, ry1);
                step_maes.push(mae);
                step_p99s.push(p99);
                max_delta = max_delta.max(md);
            }
            let seq_mae = step_maes.iter().sum::<f64>() / step_maes.len() as f64;
            let seq_p99 = step_p99s.iter().sum::<f64>() / step_p99s.len() as f64;
            let worst_step_mae = step_maes.iter().copied().fold(0.0f64, f64::max);
            let worst_step_p99 = step_p99s.iter().copied().fold(0.0f64, f64::max);

            // Anti-cheat: verify the moving character on the right half actually moved on sub01.
            let (fg_diff_kf0, _, _) = roi_pair_diff_stats(&subs[0], &kfs[0], 2300, 500, 3400, 1600);
            let (fg_diff_kf1, _, _) = roi_pair_diff_stats(&subs[0], &kfs[1], 2300, 500, 3400, 1600);
            let moving_ok = fg_diff_kf0 > 2.5 && fg_diff_kf1 > 2.5;
            all_ok &= moving_ok;

            println!(
                "CASE2_STATIC {res:?} {tier:?} seq_mae={seq_mae:.3} seq_p99={seq_p99:.1} worst_mae={worst_step_mae:.3} worst_p99={worst_step_p99:.1} max_d={max_delta} fg_move=({fg_diff_kf0:.2},{fg_diff_kf1:.2})"
            );
            rows.push(json!({
                "resolution": format!("{res:?}"),
                "tier": format!("{tier:?}"),
                "active_ep": ep,
                "seq_mae": seq_mae,
                "seq_p99": seq_p99,
                "worst_step_mae": worst_step_mae,
                "worst_step_p99": worst_step_p99,
                "max_delta": max_delta,
                "fg_diff_kf0": fg_diff_kf0,
                "fg_diff_kf1": fg_diff_kf1,
                "moving_ok": moving_ok,
            }));
        }
    }
    (rows, all_ok)
}

// ============================================================================
// Case 3: Large-Motion High-Contrast Occlusion (modeled on 《超巡！超条前辈》)
// ============================================================================

const C3_STEP_X: f32 = 56.0;
const C3_BAR_HALF_W: f32 = 18.0; // 36px wide handle moving 56px/frame => zero temporal overlap!
const C3_BAR_Y0: f32 = 240.0;
const C3_BAR_Y1: f32 = 820.0;
const C3_BAR_SLOPE: f32 = 0.20; // ~11.3 deg tilt

#[inline]
fn c3_bar_center_x(t: f32, y: f32) -> f32 {
    820.0 + C3_STEP_X * t + (y - 530.0) * C3_BAR_SLOPE
}

/// Signed pixel distance to the fast-moving dark-maroon bar at time `t`.
#[inline]
fn c3_bar_sdf(t: f32, x: f32, y: f32) -> f32 {
    let cx = c3_bar_center_x(t, y);
    let dx = (x - cx).abs() / (1.0 + C3_BAR_SLOPE * C3_BAR_SLOPE).sqrt() - C3_BAR_HALF_W;
    let dy = (C3_BAR_Y0 - y).max(y - C3_BAR_Y1);
    dx.max(dy)
}

/// Static beige ear/face + 3px black outlines SDF. Returns `(is_ear_fill, is_outline_core)`.
fn c3_static_bg_pixel(x: f32, y: f32) -> (f32, f32, f32, bool) {
    // Neutral anime room background.
    let mut py = 184.0f32;
    let mut pu = 136.0f32;
    let mut pv = 122.0f32;

    // Warm-beige face/ear cel shape centered at (960, 540), spanning x~[730..1190], y~[340..740].
    let ex = (x - 960.0) / 220.0;
    let ey = (y - 540.0) / 195.0;
    let r_e = (ex * ex + ey * ey).sqrt();
    let g_e = ((ex / 220.0).powi(2) + (ey / 195.0).powi(2)).sqrt().max(1e-6);
    let d_face = (r_e - 1.0) / g_e;

    let inside_face = (-d_face + 0.5).clamp(0.0, 1.0);
    if inside_face > 0.0 {
        py = py * (1.0 - inside_face) + 198.0 * inside_face;
        pu = pu * (1.0 - inside_face) + 110.0 * inside_face;
        pv = pv * (1.0 - inside_face) + 142.0 * inside_face;
    }

    // Multiple 3px-thick static black outlines crossing the sweep zone:
    //  1) outer face/ear contour (|d_face| <= 1.5)
    //  2) inner ear C-curve (radius 95 around (945, 535))
    //  3) horizontal/slightly-sloped ear fold & jaw line at y = 475 + 0.12*(x-960) and y = 605 - 0.08*(x-960)
    let mut d_outline = d_face.abs();
    if inside_face > 0.5 {
        let d_inner_ear = (((x - 945.0).powi(2) + (y - 535.0).powi(2)).sqrt() - 95.0).abs();
        let d_fold1 = (y - (475.0 + 0.12 * (x - 960.0))).abs();
        let d_fold2 = (y - (605.0 - 0.08 * (x - 960.0))).abs();
        d_outline = d_outline.min(d_inner_ear).min(d_fold1).min(d_fold2);
    }

    let outline_cov = (1.5 + 0.5 - d_outline).clamp(0.0, 1.0);
    if outline_cov > 0.0 {
        py = py * (1.0 - outline_cov) + 20.0 * outline_cov;
        pu = pu * (1.0 - outline_cov) + 128.0 * outline_cov;
        pv = pv * (1.0 - outline_cov) + 128.0 * outline_cov;
    }
    let is_outline_core = d_outline <= 1.0;
    (py, pu, pv, is_outline_core)
}

fn build_large_motion_occlusion_frame(t: f32) -> Nv12Host {
    let mut yf = vec![0.0f32; W * H];
    let mut uf = vec![0.0f32; W * H];
    let mut vf = vec![0.0f32; W * H];

    for j in 0..H {
        for i in 0..W {
            let x = i as f32;
            let y = j as f32;
            let (mut py, mut pu, mut pv, _) = c3_static_bg_pixel(x, y);

            // Fast-moving saturated dark-maroon foreground handle (Y~55, U~120, V~175) with 2.5px black border.
            let d_bar = c3_bar_sdf(t, x, y);
            let bar_cov = (-d_bar + 0.5).clamp(0.0, 1.0);
            if bar_cov > 0.0 {
                // Dark maroon core, 2.5px black outline along outer rim.
                let border = (2.5 - (-d_bar).max(0.0)).clamp(0.0, 1.0);
                let my = 55.0 * (1.0 - border) + 20.0 * border;
                let mu = 120.0 * (1.0 - border) + 128.0 * border;
                let mv = 175.0 * (1.0 - border) + 128.0 * border;
                py = py * (1.0 - bar_cov) + my * bar_cov;
                pu = pu * (1.0 - bar_cov) + mu * bar_cov;
                pv = pv * (1.0 - bar_cov) + mv * bar_cov;
            }
            let idx = j * W + i;
            yf[idx] = py;
            uf[idx] = pu;
            vf[idx] = pv;
        }
    }
    Nv12Host::from_yuv444(&yf, &uf, &vf)
}

fn min_dist_to_palette(r: f64, g: f64, b: f64, palette: &[(f64, f64, f64)]) -> f64 {
    // Distance to closest line segment between valid scene colors (handles antialiased edges),
    // rejecting impossible chromatic spikes (e.g. cyan/green/magenta ringing).
    let mut best = f64::MAX;
    for i in 0..palette.len() {
        let p = palette[i];
        let d = ((r - p.0).powi(2) + (g - p.1).powi(2) + (b - p.2).powi(2)).sqrt();
        best = best.min(d);
        for j in (i + 1)..palette.len() {
            let q = palette[j];
            let vx = q.0 - p.0;
            let vy = q.1 - p.1;
            let vz = q.2 - p.2;
            let len2 = vx * vx + vy * vy + vz * vz;
            let t = if len2 > 1e-6 {
                (((r - p.0) * vx + (g - p.1) * vy + (b - p.2) * vz) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = p.0 + t * vx;
            let cy = p.1 + t * vy;
            let cz = p.2 + t * vz;
            let ds = ((r - cx).powi(2) + (g - cy).powi(2) + (b - cz).powi(2)).sqrt();
            best = best.min(ds);
        }
    }
    best
}

fn run_case3_large_motion_occlusion(p: &mut GpuVideoPipeline, dump_dir: Option<&Path>) -> (Vec<Value>, bool) {
    let hosts: Vec<Nv12Host> = (0..4)
        .map(|k| build_large_motion_occlusion_frame(k as f32))
        .collect();
    let seq = upload_nv12_sequence(p, &hosts);

    // Physical RGB anchors of the 4 scene materials.
    let c_maroon = bt709_limited_yuv_to_rgb_f32(55.0, 120.0, 175.0);
    let c_beige = bt709_limited_yuv_to_rgb_f32(198.0, 110.0, 142.0);
    let c_room = bt709_limited_yuv_to_rgb_f32(184.0, 136.0, 122.0);
    let c_black = bt709_limited_yuv_to_rgb_f32(20.0, 128.0, 128.0);
    let palette = [
        (c_maroon.0 as f64, c_maroon.1 as f64, c_maroon.2 as f64),
        (c_beige.0 as f64, c_beige.1 as f64, c_beige.2 as f64),
        (c_room.0 as f64, c_room.1 as f64, c_room.2 as f64),
        (c_black.0 as f64, c_black.1 as f64, c_black.2 as f64),
    ];

    let mut rows = Vec::new();
    for res in [FiResolution::P480, FiResolution::P720, FiResolution::P1080] {
        for tier in [SrQuality::Balanced, SrQuality::Quality] {
            let cfg = make_enhance_cfg(res, tier);
            let (kfs, subs, ep) = render_sequence_2x(p, &seq.frames, cfg, 24.0);

            let mut wake_total = 0u64;
            let mut bleed_count = 0u64;
            let mut bleed_energy_sum = 0.0f64;
            let mut ghost_luma_sum = 0.0f64;
            let mut ghost_edge_sum = 0.0f64;
            let mut out_of_palette_count = 0u64;
            let mut sweep_roi_total = 0u64;

            let mut outline_total = 0u64;
            let mut outline_dark_ok = 0u64;
            let mut outline_y_sum = 0.0f64;
            let mut outline_y_max = 0.0f64;

            let mut mid_bar_total = 0u64;
            let mut mid_bar_maroon_hits = 0u64;
            let mut mid_bar_mae_sum = 0.0f64;

            // Evaluate across all 3 midpoint subframes (0->1, 1->2, 2->3).
            for k in 0..3 {
                let t0 = k as f32;
                let t1 = (k + 1) as f32;
                let tm = t0 + 0.5;
                let sub = &subs[k];
                let kf0 = &kfs[k];
                let kf1 = &kfs[k + 1];

                // Active sweep bounding box in 4K coordinates around the ear/face (native y in 340..740, x in 720..1200).
                let (x0, x1) = (1440usize, 2400usize);
                let (y0, y1) = (680usize, 1480usize);

                for y in y0..y1 {
                    let ny = (y as f32 + 0.5) * 0.5;
                    for x in x0..x1 {
                        let nx = (x as f32 + 0.5) * 0.5;
                        let i = (y * OUT_W + x) * 4;
                        let r = sub[i] as f64;
                        let g = sub[i + 1] as f64;
                        let b = sub[i + 2] as f64;
                        let l = luma_bt709(sub[i], sub[i + 1], sub[i + 2]);

                        sweep_roi_total += 1;
                        if min_dist_to_palette(r, g, b, &palette) > 22.0 {
                            out_of_palette_count += 1;
                        }

                        let d0 = c3_bar_sdf(t0, nx, ny);
                        let d1 = c3_bar_sdf(t1, nx, ny);
                        let dm = c3_bar_sdf(tm, nx, ny);

                        // Inside true midpoint bar core (away from 3px border): track presence (anti-cheat).
                        if dm < -4.0 {
                            mid_bar_total += 1;
                            let err = ((r - c_maroon.0 as f64).abs()
                                + (g - c_maroon.1 as f64).abs()
                                + (b - c_maroon.2 as f64).abs())
                                / 3.0;
                            mid_bar_mae_sum += err;
                            if l < 115.0 && (r - g) > 35.0 {
                                mid_bar_maroon_hits += 1;
                            }
                        }

                        // Disoccluded wakes: inside prev bar (d0 < 2) OR curr bar (d1 < 2),
                        // strictly outside the dilated midpoint bar (dm > 6).
                        let in_prev_wake = d0 < 2.0 && dm > 6.0;
                        let in_curr_wake = d1 < 2.0 && dm > 6.0;
                        if in_prev_wake || in_curr_wake {
                            // Use the clean keyframe where the bar is NOT present as exact ground truth!
                            let clean_ref = if in_prev_wake { kf1 } else { kf0 };
                            let rr = clean_ref[i] as f64;
                            let rg = clean_ref[i + 1] as f64;
                            let rb = clean_ref[i + 2] as f64;
                            let rl = luma_bt709(clean_ref[i], clean_ref[i + 1], clean_ref[i + 2]);

                            let rgb_err = ((r - rr).abs() + (g - rg).abs() + (b - rb).abs()) / 3.0;
                            let luma_err = (l - rl).abs();
                            // Maroon-on-beige chroma bleed (excess redness/chroma shift or severe darkening).
                            let chroma_err = ((r - g) - (rr - rg)).abs().max(((r - b) - (rr - rb)).abs());

                            wake_total += 1;
                            bleed_energy_sum += rgb_err;
                            ghost_luma_sum += luma_err;
                            if rgb_err > 16.0 || chroma_err > 18.0 {
                                bleed_count += 1;
                            }

                            // Phantom ghost edge energy: gradient magnitude of error image (sub - clean_ref).
                            if x + 1 < OUT_W && y + 1 < OUT_H {
                                let ir = (y * OUT_W + (x + 1)) * 4;
                                let id = ((y + 1) * OUT_W + x) * 4;
                                let e_c = l - rl;
                                let e_r = luma_bt709(sub[ir], sub[ir + 1], sub[ir + 2])
                                    - luma_bt709(clean_ref[ir], clean_ref[ir + 1], clean_ref[ir + 2]);
                                let e_d = luma_bt709(sub[id], sub[id + 1], sub[id + 2])
                                    - luma_bt709(clean_ref[id], clean_ref[id + 1], clean_ref[id + 2]);
                                ghost_edge_sum += ((e_r - e_c).powi(2) + (e_d - e_c).powi(2)).sqrt();
                            }

                            // Static black outline integrity inside the wake!
                            let (_, _, _, is_outline) = c3_static_bg_pixel(nx, ny);
                            if is_outline && rl < 45.0 {
                                outline_total += 1;
                                outline_y_sum += l;
                                outline_y_max = outline_y_max.max(l);
                                if l < 60.0 {
                                    outline_dark_ok += 1;
                                }
                            }
                        }
                    }
                }
            }

            let impossible_bleed_pct = 100.0 * bleed_count as f64 / wake_total.max(1) as f64;
            let out_of_palette_pct = 100.0 * out_of_palette_count as f64 / sweep_roi_total.max(1) as f64;
            let bleed_energy = bleed_energy_sum / wake_total.max(1) as f64;
            let ghost_luma_mae = ghost_luma_sum / wake_total.max(1) as f64;
            let ghost_edge_energy = ghost_edge_sum / wake_total.max(1) as f64;
            let outline_integrity_pct = 100.0 * outline_dark_ok as f64 / outline_total.max(1) as f64;
            let wake_outline_mean_y = outline_y_sum / outline_total.max(1) as f64;
            let midpoint_bar_coverage_pct = 100.0 * mid_bar_maroon_hits as f64 / mid_bar_total.max(1) as f64;
            let midpoint_bar_mae = mid_bar_mae_sum / mid_bar_total.max(1) as f64;

            if let Some(dir) = dump_dir {
                // Save 3-up strip of kf1 | sub12 | kf2 cropped around the ear/maroon sweep (4K x=1560..2200, y=760..1400).
                let c0 = crop_rgba(&kfs[1], OUT_W, OUT_H, 1560, 760, 640, 640);
                let cm = crop_rgba(&subs[1], OUT_W, OUT_H, 1560, 760, 640, 640);
                let c1 = crop_rgba(&kfs[2], OUT_W, OUT_H, 1560, 760, 640, 640);
                let (tw, th, strip) = concat_crops_h(&[&c0, &cm, &c1], 640, 640, 8);
                let fname = format!("case3_occlusion_{res:?}_{tier:?}.png");
                write_rgba_png(&dir.join(fname), tw, th, &strip);
            }

            println!(
                "CASE3_OCCLUSION {res:?} {tier:?} bleed_pct={impossible_bleed_pct:.2}% bleed_E={bleed_energy:.2} ghost_Y={ghost_luma_mae:.2} ghost_edge={ghost_edge_energy:.2} out_pal={out_of_palette_pct:.2}% outline_ok={outline_integrity_pct:.1}% outline_Y={wake_outline_mean_y:.1} mid_cov={midpoint_bar_coverage_pct:.1}% mid_mae={midpoint_bar_mae:.1}"
            );
            rows.push(json!({
                "resolution": format!("{res:?}"),
                "tier": format!("{tier:?}"),
                "active_ep": ep,
                "impossible_bleed_pct": impossible_bleed_pct,
                "out_of_palette_pct": out_of_palette_pct,
                "bleed_energy": bleed_energy,
                "ghost_luma_mae": ghost_luma_mae,
                "ghost_edge_energy": ghost_edge_energy,
                "outline_integrity_pct": outline_integrity_pct,
                "wake_outline_mean_y": wake_outline_mean_y,
                "wake_outline_max_y": outline_y_max,
                "midpoint_bar_coverage_pct": midpoint_bar_coverage_pct,
                "midpoint_bar_mae": midpoint_bar_mae,
            }));
        }
    }
    (rows, true)
}

// ============================================================================
// Case 4: Optional Real-Clip Probe & 4K Visual Crop Dumper
// ============================================================================

fn parse_crop_rect() -> Option<(usize, usize, usize, usize)> {
    let raw = std::env::var("TEMP_CROP_RECT").ok()?;
    let parts: Vec<usize> = raw
        .split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .collect();
    if parts.len() == 4 {
        Some((parts[0], parts[1], parts[2], parts[3]))
    } else {
        None
    }
}

fn measure_real_pair_4k(
    kf0: &[u8],
    sub: &[u8],
    kf1: &[u8],
    crop_4k: (usize, usize, usize, usize),
) -> Value {
    // 1) Whole-frame (stride 4x4 for speed) luma MAE vs nearest keyframe, dark ink ratio,
    //    and local 5x5 spatio-temporal out-of-gamut bleed percentage.
    let mut near_mae_sum = 0.0f64;
    let mut kf_dark = 0u64;
    let mut sub_dark = 0u64;
    let mut oog_hits = 0u64;
    let mut total_samples = 0u64;
    let mut mid_blend_hits = 0u64;
    let mut motion_samples = 0u64;

    for y in (16..OUT_H - 16).step_by(4) {
        for x in (16..OUT_W - 16).step_by(4) {
            let i = (y * OUT_W + x) * 4;
            let l0 = luma_bt709(kf0[i], kf0[i + 1], kf0[i + 2]);
            let l1 = luma_bt709(kf1[i], kf1[i + 1], kf1[i + 2]);
            let ls = luma_bt709(sub[i], sub[i + 1], sub[i + 2]);
            near_mae_sum += (ls - l0).abs().min((ls - l1).abs());
            if l0 < 45.0 {
                kf_dark += 1;
            }
            if l1 < 45.0 {
                kf_dark += 1;
            }
            if ls < 45.0 {
                sub_dark += 2; // match 2 keyframes
            }

            // Local 5x5 (step 4 in 4K => +/-8 4K px = +/-4 native px) spatio-temporal RGB hull.
            let mut rmin = 255u8;
            let mut rmax = 0u8;
            let mut gmin = 255u8;
            let mut gmax = 0u8;
            let mut bmin = 255u8;
            let mut bmax = 0u8;
            for oy in [-8isize, -4, 0, 4, 8] {
                let ny = (y as isize + oy) as usize;
                for ox in [-8isize, -4, 0, 4, 8] {
                    let nx = (x as isize + ox) as usize;
                    let j = (ny * OUT_W + nx) * 4;
                    for src in [kf0, kf1] {
                        rmin = rmin.min(src[j]);
                        rmax = rmax.max(src[j]);
                        gmin = gmin.min(src[j + 1]);
                        gmax = gmax.max(src[j + 1]);
                        bmin = bmin.min(src[j + 2]);
                        bmax = bmax.max(src[j + 2]);
                    }
                }
            }
            let sr = sub[i];
            let sg = sub[i + 1];
            let sb = sub[i + 2];
            let out_r = rmin.saturating_sub(sr).max(sr.saturating_sub(rmax));
            let out_g = gmin.saturating_sub(sg).max(sg.saturating_sub(gmax));
            let out_b = bmin.saturating_sub(sb).max(sb.saturating_sub(bmax));
            if out_r.max(out_g).max(out_b) > 22 {
                oog_hits += 1;
            }
            total_samples += 1;

            // Detect linear ~50/50 crossfade smear on high-disagreement pixels.
            let diff01 = kf0[i]
                .abs_diff(kf1[i])
                .max(kf0[i + 1].abs_diff(kf1[i + 1]))
                .max(kf0[i + 2].abs_diff(kf1[i + 2]));
            if diff01 > 50 {
                motion_samples += 1;
                let mr = ((kf0[i] as i32 + kf1[i] as i32) / 2) as u8;
                let mg = ((kf0[i + 1] as i32 + kf1[i + 1] as i32) / 2) as u8;
                let mb = ((kf0[i + 2] as i32 + kf1[i + 2] as i32) / 2) as u8;
                let dm = sr.abs_diff(mr).max(sg.abs_diff(mg)).max(sb.abs_diff(mb));
                let d0 = sr.abs_diff(kf0[i]).max(sg.abs_diff(kf0[i + 1])).max(sb.abs_diff(kf0[i + 2]));
                let d1 = sr.abs_diff(kf1[i]).max(sg.abs_diff(kf1[i + 1])).max(sb.abs_diff(kf1[i + 2]));
                if dm < 14 && d0 > 20 && d1 > 20 {
                    mid_blend_hits += 1;
                }
            }
        }
    }

    // 2) Detailed focus crop metrics (every pixel inside crop_4k).
    let (cx0, cy0, cw, ch) = crop_4k;
    let cx1 = (cx0 + cw).min(OUT_W);
    let cy1 = (cy0 + ch).min(OUT_H);
    let mut crop_kf_dark = 0u64;
    let mut crop_sub_dark = 0u64;
    let mut crop_kf_dark_y_sum = 0.0f64;
    let mut crop_sub_dark_y_sum = 0.0f64;
    let mut crop_mid_blend = 0u64;
    let mut crop_motion = 0u64;
    let mut crop_near_mae = 0.0f64;
    let mut crop_n = 0u64;
    for y in cy0..cy1 {
        for x in cx0..cx1 {
            let i = (y * OUT_W + x) * 4;
            let l0 = luma_bt709(kf0[i], kf0[i + 1], kf0[i + 2]);
            let l1 = luma_bt709(kf1[i], kf1[i + 1], kf1[i + 2]);
            let ls = luma_bt709(sub[i], sub[i + 1], sub[i + 2]);
            crop_near_mae += (ls - l0).abs().min((ls - l1).abs());
            if l0 < 45.0 {
                crop_kf_dark += 1;
                crop_kf_dark_y_sum += l0;
            }
            if l1 < 45.0 {
                crop_kf_dark += 1;
                crop_kf_dark_y_sum += l1;
            }
            if ls < 45.0 {
                crop_sub_dark += 2;
                crop_sub_dark_y_sum += ls * 2.0;
            }
            let diff01 = kf0[i]
                .abs_diff(kf1[i])
                .max(kf0[i + 1].abs_diff(kf1[i + 1]))
                .max(kf0[i + 2].abs_diff(kf1[i + 2]));
            if diff01 > 50 {
                crop_motion += 1;
                let mr = ((kf0[i] as i32 + kf1[i] as i32) / 2) as u8;
                let mg = ((kf0[i + 1] as i32 + kf1[i + 1] as i32) / 2) as u8;
                let mb = ((kf0[i + 2] as i32 + kf1[i + 2] as i32) / 2) as u8;
                let dm = sub[i].abs_diff(mr).max(sub[i + 1].abs_diff(mg)).max(sub[i + 2].abs_diff(mb));
                let d0 = sub[i].abs_diff(kf0[i]).max(sub[i + 1].abs_diff(kf0[i + 1])).max(sub[i + 2].abs_diff(kf0[i + 2]));
                let d1 = sub[i].abs_diff(kf1[i]).max(sub[i + 1].abs_diff(kf1[i + 1])).max(sub[i + 2].abs_diff(kf1[i + 2]));
                if dm < 14 && d0 > 20 && d1 > 20 {
                    crop_mid_blend += 1;
                }
            }
            crop_n += 1;
        }
    }

    let kf_sub_luma_mae = near_mae_sum / total_samples.max(1) as f64;
    let kf_sub_dark_ratio = sub_dark as f64 / kf_dark.max(1) as f64;
    let out_of_gamut_bleed_pct = 100.0 * oog_hits as f64 / total_samples.max(1) as f64;
    let mid_blend_pct = 100.0 * mid_blend_hits as f64 / motion_samples.max(1) as f64;
    let crop_dark_ratio = crop_sub_dark as f64 / crop_kf_dark.max(1) as f64;
    let crop_kf_dark_mean_y = crop_kf_dark_y_sum / crop_kf_dark.max(1) as f64;
    let crop_sub_dark_mean_y = crop_sub_dark_y_sum / crop_sub_dark.max(1) as f64;
    let crop_mid_blend_pct = 100.0 * crop_mid_blend as f64 / crop_motion.max(1) as f64;

    json!({
        "kf_sub_luma_mae": kf_sub_luma_mae,
        "kf_sub_dark_ratio": kf_sub_dark_ratio,
        "out_of_gamut_bleed_pct": out_of_gamut_bleed_pct,
        "mid_blend_pct": mid_blend_pct,
        "motion_samples": motion_samples,
        "crop_near_luma_mae": crop_near_mae / crop_n.max(1) as f64,
        "crop_dark_ratio": crop_dark_ratio,
        "crop_kf_dark_mean_y": crop_kf_dark_mean_y,
        "crop_sub_dark_mean_y": crop_sub_dark_mean_y,
        "crop_mid_blend_pct": crop_mid_blend_pct,
        "crop_motion_px": crop_motion,
    })
}

fn run_case4_real_clip(p: &mut GpuVideoPipeline, clip_path: &Path) -> Value {
    let seek_sec: f64 = std::env::var("TEMP_CHECK_SEEK_SEC")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    let max_frames: usize = std::env::var("TEMP_CHECK_FRAMES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(14)
        .clamp(4, 32);
    let focus_pair: Option<usize> = std::env::var("TEMP_CHECK_PAIR")
        .ok()
        .and_then(|s| s.parse().ok());
    let dump_dir: Option<PathBuf> = std::env::var_os("TEMP_DUMP_DIR").map(PathBuf::from);
    let native_crop = parse_crop_rect().unwrap_or((800, 380, 320, 320));
    let crop_4k = (
        (native_crop.0 * 2).min(OUT_W - 64),
        (native_crop.1 * 2).min(OUT_H - 64),
        (native_crop.2 * 2).min(OUT_W),
        (native_crop.3 * 2).min(OUT_H),
    );

    let mut demux = Demuxer::open(clip_path).unwrap();
    let info = demux.info().clone();
    let target_us = (seek_sec * 1_000_000.0).round() as i64;
    let landed_us = if target_us > 0 {
        demux.seek(target_us).unwrap()
    } else {
        0
    };
    let mut dec_cfg = NvdecConfig::new(info.codec);
    dec_cfg.cuda_context = Some(p.cuda_context().handle());
    dec_cfg.color_override = Some(info.color);
    dec_cfg.default_duration_us = (1_000_000.0 / info.fps.max(1.0)).round() as i64;
    let mut decoder = NvdecDecoder::new(dec_cfg).unwrap();

    let mut decoded_frames = Vec::new();
    while decoded_frames.len() < max_frames {
        let Some(pkt) = demux.next_video_packet().unwrap() else {
            break;
        };
        for f in decoder.decode_packet(&pkt).unwrap() {
            if f.pts_us + 20_000 >= target_us {
                decoded_frames.push(f);
                if decoded_frames.len() >= max_frames {
                    break;
                }
            }
        }
    }
    if decoded_frames.len() < max_frames {
        for f in decoder.drain().unwrap() {
            if f.pts_us + 20_000 >= target_us && decoded_frames.len() < max_frames {
                decoded_frames.push(f);
            }
        }
    }
    assert!(
        decoded_frames.len() >= 2,
        "decoded too few frames ({}) from {} at seek={seek_sec}s",
        decoded_frames.len(),
        clip_path.display()
    );
    println!(
        "CASE4_CLIP file={} {}x{} @{:.3}fps seek={seek_sec:.2}s landed={:.3}s decoded={}",
        clip_path.file_name().and_then(|s| s.to_str()).unwrap_or("?"),
        info.width,
        info.height,
        info.fps,
        landed_us as f64 / 1e6,
        decoded_frames.len()
    );

    let configs: Vec<(FiResolution, SrQuality)> = match std::env::var("TEMP_CHECK_CONFIGS") {
        Ok(spec) if !spec.trim().is_empty() => spec
            .split(',')
            .filter_map(|item| {
                let mut it = item.trim().split(':');
                let r = match it.next()? {
                    "P480" | "480" => FiResolution::P480,
                    "P720" | "720" => FiResolution::P720,
                    "P1080" | "1080" => FiResolution::P1080,
                    _ => return None,
                };
                let t = match it.next()? {
                    "Balanced" | "B" => SrQuality::Balanced,
                    "Quality" | "Q" => SrQuality::Quality,
                    _ => return None,
                };
                Some((r, t))
            })
            .collect(),
        _ => vec![
            (FiResolution::P720, SrQuality::Balanced),
            (FiResolution::P720, SrQuality::Quality),
            (FiResolution::P1080, SrQuality::Balanced),
            (FiResolution::P1080, SrQuality::Quality),
        ],
    };

    let mut cfg_results = Vec::new();
    for (res, tier) in configs {
        let cfg = make_enhance_cfg(res, tier);
        let mut pair_rows = Vec::new();
        let pairs_to_eval: Vec<usize> = if let Some(fp) = focus_pair {
            vec![fp.min(decoded_frames.len() - 2)]
        } else {
            (0..decoded_frames.len() - 1).collect()
        };

        for k in pairs_to_eval {
            let f0 = decoded_frames[k].as_decoded_frame();
            let f1 = decoded_frames[k + 1].as_decoded_frame();

            // Render kf0
            p.reset_temporal();
            p.process_and_present_enhance(&f0, cfg, info.fps as f32, CompareConfig::default(), 0, true, |_| true)
                .unwrap();
            let kf0 = p.capture_screenshot().unwrap();

            // Render sub_{k, k+1}
            let step = p
                .process_and_present_enhance_paced(
                    &f1,
                    cfg,
                    info.fps as f32,
                    CompareConfig::default(),
                    0,
                    true,
                    |_, sub, _| if sub { PaceAction::Present } else { PaceAction::Interrupt },
                )
                .unwrap();
            if step.dup_skipped || step.scene_cut_bypassed || step.frames_presented == 0 {
                println!(
                    "CASE4_PAIR {res:?} {tier:?} pair={k}->{} pts={:.3}s skipped(dup={} cut={})",
                    k + 1,
                    f0.pts_us as f64 / 1e6,
                    step.dup_skipped,
                    step.scene_cut_bypassed
                );
                continue;
            }
            let sub = p.capture_screenshot().unwrap();

            // Render kf1 (clean single keyframe)
            p.reset_temporal();
            p.process_and_present_enhance(&f1, cfg, info.fps as f32, CompareConfig::default(), 0, true, |_| true)
                .unwrap();
            let kf1 = p.capture_screenshot().unwrap();

            let m = measure_real_pair_4k(&kf0.rgba, &sub.rgba, &kf1.rgba, crop_4k);
            println!(
                "CASE4_PAIR {res:?} {tier:?} pair={k}->{} pts={:.3}s mae={:.2} dark_ratio={:.3} oog={:.3}% mid_blend={:.1}% | crop_dark_ratio={:.3} crop_mid_blend={:.1}% crop_motion={}",
                k + 1,
                f0.pts_us as f64 / 1e6,
                m["kf_sub_luma_mae"].as_f64().unwrap(),
                m["kf_sub_dark_ratio"].as_f64().unwrap(),
                m["out_of_gamut_bleed_pct"].as_f64().unwrap(),
                m["mid_blend_pct"].as_f64().unwrap(),
                m["crop_dark_ratio"].as_f64().unwrap(),
                m["crop_mid_blend_pct"].as_f64().unwrap(),
                m["crop_motion_px"].as_u64().unwrap(),
            );

            if let Some(dir) = &dump_dir {
                let c0 = crop_rgba(&kf0.rgba, OUT_W, OUT_H, crop_4k.0, crop_4k.1, crop_4k.2, crop_4k.3);
                let cm = crop_rgba(&sub.rgba, OUT_W, OUT_H, crop_4k.0, crop_4k.1, crop_4k.2, crop_4k.3);
                let c1 = crop_rgba(&kf1.rgba, OUT_W, OUT_H, crop_4k.0, crop_4k.1, crop_4k.2, crop_4k.3);
                let (tw, th, strip) = concat_crops_h(&[&c0, &cm, &c1], crop_4k.2, crop_4k.3, 8);
                let stem = format!("pair{k}_{res:?}_{tier:?}");
                write_rgba_png(&dir.join(format!("{stem}_strip.png")), tw, th, &strip);
                write_rgba_png(
                    &dir.join(format!("{stem}_sub.png")),
                    crop_4k.2 as u32,
                    crop_4k.3 as u32,
                    &cm,
                );
            }

            pair_rows.push(json!({
                "pair": [k, k + 1],
                "pts_us": [f0.pts_us, f1.pts_us],
                "metrics": m,
            }));
        }

        cfg_results.push(json!({
            "resolution": format!("{res:?}"),
            "tier": format!("{tier:?}"),
            "pairs": pair_rows,
        }));
    }

    json!({
        "clip": clip_path.display().to_string(),
        "seek_sec": seek_sec,
        "crop_4k": [crop_4k.0, crop_4k.1, crop_4k.2, crop_4k.3],
        "results": cfg_results,
    })
}

// ============================================================================
// Main regression entry point
// ============================================================================

#[test]
#[ignore = "RTX 4060 temporal quality regression: run via pnpm bench:temporal"]
fn temporal_regression_suite() {
    let mut p = GpuVideoPipeline::new_offscreen(W as u32, H as u32).unwrap();
    let only_clip = std::env::var("TEMP_ONLY_CLIP").ok().as_deref() == Some("1");
    let synth_dump_dir: Option<PathBuf> = std::env::var_os("TEMP_DUMP_SYNTH_DIR").map(PathBuf::from);

    let (case1_rows, case1_ok) = if only_clip {
        (vec![], true)
    } else {
        run_case1_contour_breathing(&mut p, synth_dump_dir.as_deref())
    };
    let (case2_rows, case2_ok) = if only_clip {
        (vec![], true)
    } else {
        run_case2_static_bg_shimmer(&mut p)
    };
    let (case3_rows, case3_ok) = if only_clip {
        (vec![], true)
    } else {
        run_case3_large_motion_occlusion(&mut p, synth_dump_dir.as_deref())
    };
    let case4 = std::env::var_os("TEMP_CHECK_CLIP")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .map(|clip| run_case4_real_clip(&mut p, &clip));

    let out_json = json!({
        "gpu": p.gpu_name(),
        "env": {
            "CUDA_PLAYER_FI_OCCLUSION_FIX": std::env::var("CUDA_PLAYER_FI_OCCLUSION_FIX").ok(),
            "CUDA_PLAYER_FI_INK_MATCH": std::env::var("CUDA_PLAYER_FI_INK_MATCH").ok(),
        },
        "contour_breathing": case1_rows,
        "static_bg_shimmer": case2_rows,
        "large_motion_occlusion": case3_rows,
        "real_clip": case4,
    });

    let out_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/temporal-bench/result.json");
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&out_path, serde_json::to_vec_pretty(&out_json).unwrap()).unwrap();
    println!("TEMPORAL_RESULT_JSON={}", out_path.display());

    assert!(case1_ok, "Case 1 (contour_breathing) failed hard safety check (halo > 236)");
    assert!(case2_ok, "Case 2 (static_bg_shimmer) failed foreground motion check");
    assert!(case3_ok, "Case 3 (large_motion_occlusion) failed");
}
