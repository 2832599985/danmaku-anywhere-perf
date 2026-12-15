//! Compare sequential vs forced-full 2x SR on decoded frames from a local clip.
use cuda_types::{CompareConfig, EnhanceConfig, SrQuality, TargetScale};
use danmaku_cuda_player_lib::pipeline::GpuVideoPipeline;
use nvdec::{Demuxer, NvdecConfig, NvdecDecoder};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let path = PathBuf::from(std::env::var_os("SR_CHECK_CLIP").unwrap());
    let mut p = GpuVideoPipeline::new_offscreen(1920, 1080).unwrap();
    let cfg = EnhanceConfig {
        sr_enabled: true,
        sr_quality: SrQuality::Quality,
        target_scale: TargetScale::X2,
        fi_enabled: false,
        ..EnhanceConfig::default()
    };
    let mut hashes = vec![];
    let mut count = 0;
    for full in [true, false] {
        let mut demux = Demuxer::open(&path).unwrap();
        let info = demux.info().clone();
        let mut config = NvdecConfig::new(info.codec);
        config.cuda_context = Some(p.cuda_context().handle());
        config.color_override = Some(info.color);
        let mut dec = NvdecDecoder::new(config).unwrap();
        p.reset_temporal();
        let mut times = Vec::new();
        while times.len() < 48 {
            let Some(pkt) = demux.next_video_packet().unwrap() else {
                break;
            };
            for frame in dec.decode_packet(&pkt).unwrap() {
                if full {
                    p.reset_temporal();
                }
                let begin = Instant::now();
                let m = p
                    .process_and_present_enhance(
                        &frame,
                        cfg,
                        info.fps as f32,
                        CompareConfig::default(),
                        0,
                        false,
                        |_| true,
                    )
                    .unwrap();
                assert!(m.active_ep.contains("TensorRT"));
                p.synchronize_stream().unwrap();
                times.push(begin.elapsed().as_secs_f64() * 1000.);
                let hash = Sha256::digest(&p.capture_screenshot().unwrap().rgba);
                if full {
                    hashes.push(hash);
                } else {
                    count += 1;
                    assert_eq!(hash, hashes[count - 1], "different pixels at frame {count}");
                }
            }
        }
        times.sort_by(f64::total_cmp);
        println!(
            "full={full} frames={} median={:.3}ms",
            times.len(),
            times[times.len() / 2]
        );
    }
    assert!(count >= 24 && count == hashes.len());
    println!("{count} frame hashes identical");
}
