use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use cuda_types::{ColorMatrix, PixelFormat};
use nvdec::{
    AudioCodec, AudioPacketDecoder, AudioPlayer, ContainerFormat, Demuxer, MasterClock,
    NvdecConfig, NvdecDecoder, StreamKind, VideoCodec,
};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = .../app/cuda-player/crates/nvdec
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("resolve repo root")
        .to_path_buf()
}

fn fixture_path(name: &str) -> PathBuf {
    repo_root()
        .join("app")
        .join("player")
        .join("e2e")
        .join("fixtures")
        .join(name)
}

#[test]
fn test_mp4_h264_nv12_nvdec_and_aac_audio() {
    let path = fixture_path("test.mp4");
    assert!(path.exists(), "missing fixture: {}", path.display());

    let mut demux = Demuxer::open(&path).expect("open test.mp4");
    let info = demux.info().clone();
    assert_eq!(info.container, ContainerFormat::Mp4);
    assert_eq!(info.codec, VideoCodec::H264);
    assert_eq!(info.width, 640);
    assert_eq!(info.height, 360);
    assert!((info.fps - 30.0).abs() < 0.1, "fps={}", info.fps);
    assert_eq!(info.duration_us, 10_000_000);
    assert!(info.has_audio);

    let ainfo = info.audio.as_ref().expect("audio track info");
    assert_eq!(ainfo.codec, AudioCodec::Aac);
    assert_eq!(ainfo.sample_rate, 44_100);
    assert_eq!(ainfo.channels, 1);

    // Verify independent audio/video packet readers do not starve each other
    let mut audio_dec = AudioPacketDecoder::new(ainfo).expect("init AAC decoder");
    let mut audio_packets = 0usize;
    let mut decoded_audio_frames = 0usize;
    let mut max_abs_pcm = 0.0f32;
    while let Some(apkt) = demux.next_audio_packet().expect("read audio packet") {
        assert_eq!(apkt.stream_kind, StreamKind::Audio);
        audio_packets += 1;
        if let Some(chunk) = audio_dec.decode_packet(&apkt).expect("decode AAC packet") {
            decoded_audio_frames += chunk.frames;
            for &s in &chunk.samples_f32 {
                max_abs_pcm = max_abs_pcm.max(s.abs());
            }
        }
    }
    assert_eq!(audio_packets, 432);
    assert!(decoded_audio_frames > 400_000, "decoded_audio_frames={decoded_audio_frames}");
    assert!(max_abs_pcm > 0.001, "expected non-silent AAC PCM, max={max_abs_pcm}");

    // Now decode all 300 video frames with NVDEC (audio reader drained independently above!)
    let mut cfg = NvdecConfig::new(info.codec);
    cfg.color_override = Some(info.color);
    let mut decoder = NvdecDecoder::new(cfg).expect("create NVDEC H264 decoder");
    let caps = decoder.query_caps(VideoCodec::H264, 8).expect("query H264 caps");
    assert!(caps.supported && caps.supports_nv12, "H264 NV12 must be supported: {caps:?}");

    let mut video_packets = 0usize;
    let mut frames = Vec::new();
    let mut checked_first_vram = false;
    while let Some(vpkt) = demux.next_video_packet().expect("read video packet") {
        assert_eq!(vpkt.stream_kind, StreamKind::Video);
        video_packets += 1;
        let out = decoder.decode_packet(&vpkt).expect("NVDEC decode packet");
        for frame in out {
            assert_eq!(frame.width, 640);
            assert_eq!(frame.height, 360);
            assert_eq!(frame.format, PixelFormat::Nv12);
            assert_ne!(frame.luma_ptr, 0);
            assert_ne!(frame.chroma_ptr, 0);
            assert!(frame.pitch >= 640);

            if !checked_first_vram {
                let (luma, chroma) = decoder
                    .debug_download_frame_planes(&frame)
                    .expect("cuMemcpyDtoH spot check");
                assert_eq!(luma.len(), 640 * 360);
                assert_eq!(chroma.len(), 640 * 180);
                assert!(luma.iter().any(|&b| b != 0), "luma VRAM must be non-zero");
                assert!(chroma.iter().any(|&b| b != 0), "chroma VRAM must be non-zero");
                checked_first_vram = true;
            }
            frames.push(frame.as_decoded_frame());
        }
    }
    for frame in decoder.drain().expect("drain remaining B-frames") {
        frames.push(frame.as_decoded_frame());
    }

    assert_eq!(video_packets, 300);
    assert_eq!(frames.len(), 300, "expected all 300 decoded frames");
    assert!(checked_first_vram);
    // Display order timestamps should be strictly non-decreasing starting at 0
    assert_eq!(frames[0].pts_us, 0);
    for w in frames.windows(2) {
        assert!(
            w[1].pts_us > w[0].pts_us,
            "non-monotonic pts: {} -> {}",
            w[0].pts_us,
            w[1].pts_us
        );
    }

    // Verify pool returned all frames when GpuFrames dropped
    let (in_use, idle) = decoder.pool_stats();
    assert_eq!(in_use, 0);
    assert!(idle > 0, "expected pooled VRAM slots retained for reuse");

    // Verify keyframe-accurate seek + flush + re-decode (test.mp4 has keyframes at 0s and 8.333333s)
    let landed_us = demux.seek(9_000_000).expect("seek to 9.0s");
    assert_eq!(landed_us, 8_333_333, "expected keyframe at 8.333333s, got {landed_us}");
    decoder.flush().expect("flush decoder after seek");

    let mut post_seek_frames = Vec::new();
    while let Some(vpkt) = demux.next_video_packet().expect("read post-seek video") {
        for f in decoder.decode_packet(&vpkt).expect("decode post-seek") {
            let (luma, _) = decoder
                .debug_download_frame_planes(&f)
                .expect("post-seek VRAM spot check");
            assert!(luma.iter().any(|&b| b != 0));
            post_seek_frames.push(f.as_decoded_frame());
            if post_seek_frames.len() >= 10 {
                break;
            }
        }
        if post_seek_frames.len() >= 10 {
            break;
        }
    }
    if post_seek_frames.is_empty() {
        for f in decoder.drain().expect("drain post-seek") {
            post_seek_frames.push(f.as_decoded_frame());
        }
    }
    assert!(!post_seek_frames.is_empty(), "expected post-seek decoded frames");
    assert_eq!(post_seek_frames[0].pts_us, landed_us);

    // Also test seeking back to 5.0s (lands on keyframe at 0s)
    let landed_back = demux.seek(5_000_000).expect("seek back to 5.0s");
    assert_eq!(landed_back, 0);
    decoder.flush().expect("flush decoder after backward seek");
    let first_after_back = loop {
        if let Some(vpkt) = demux.next_video_packet().expect("read video after back seek") {
            let out = decoder.decode_packet(&vpkt).expect("decode after back seek");
            if let Some(f) = out.into_iter().next() {
                break f;
            }
        } else {
            break decoder.drain().expect("drain").into_iter().next().unwrap();
        }
    };
    assert_eq!(first_after_back.pts_us, 0);
    println!(
        "[test.mp4] decoded={} frames, seek 9s->{}us, seek 5s->{}us, audio_frames={}, max_pcm={:.4}",
        frames.len(),
        landed_us,
        landed_back,
        decoded_audio_frames,
        max_abs_pcm
    );
}

#[test]
fn test_hdr10_hevc_10bit_p016_nvdec_and_seek() {
    let path = fixture_path("hdr10_test.mp4");
    assert!(path.exists(), "missing fixture: {}", path.display());

    let mut demux = Demuxer::open(&path).expect("open hdr10_test.mp4");
    let info = demux.info().clone();
    assert_eq!(info.container, ContainerFormat::Mp4);
    assert_eq!(info.codec, VideoCodec::Hevc);
    assert_eq!(info.width, 640);
    assert_eq!(info.height, 360);
    assert_eq!(info.video.bit_depth, 10);
    assert!((info.fps - 24.0).abs() < 0.1, "fps={}", info.fps);
    assert_eq!(info.duration_us, 4_000_000);
    assert_eq!(info.color, ColorMatrix::Bt2020PqLimited);
    assert!(!info.has_audio);

    let mut cfg = NvdecConfig::new(VideoCodec::Hevc);
    if info.video.has_explicit_color {
        cfg.color_override = Some(info.color);
    }
    let mut decoder = NvdecDecoder::new(cfg).expect("create NVDEC HEVC decoder");
    let caps = decoder.query_caps(VideoCodec::Hevc, 10).expect("query HEVC 10-bit caps");
    assert!(caps.supported && caps.supports_p016, "HEVC 10-bit P016 must be supported: {caps:?}");

    let mut frames = Vec::new();
    let mut verified_p016_vram = false;
    while let Some(vpkt) = demux.next_video_packet().expect("read HEVC packet") {
        for frame in decoder.decode_packet(&vpkt).expect("decode HEVC packet") {
            assert_eq!(frame.width, 640);
            assert_eq!(frame.height, 360);
            assert_eq!(frame.format, PixelFormat::P016);
            assert!(frame.pitch >= 1280, "P016 row bytes >= 640*2=1280, got {}", frame.pitch);

            if !verified_p016_vram {
                let (luma, chroma) = decoder
                    .debug_download_frame_planes(&frame)
                    .expect("cuMemcpyDtoH P016 spot check");
                assert_eq!(luma.len(), 640 * 360 * 2);
                assert_eq!(chroma.len(), 640 * 180 * 2);
                let luma_u16: Vec<u16> = luma
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                assert!(luma_u16.iter().any(|&v| v > 0), "P016 luma VRAM must be non-zero");
                // P016 places 10-bit data in the top 10 bits (6 LSB bits are 0)
                assert!(
                    luma_u16.iter().take(256).all(|&v| (v & 0x3F) == 0),
                    "expected P016 10-bit MSB alignment (6 LSB bits == 0)"
                );
                assert!(chroma.iter().any(|&b| b != 0), "P016 chroma VRAM must be non-zero");
                verified_p016_vram = true;
            }
            frames.push(frame.as_decoded_frame());
        }
    }
    for frame in decoder.drain().expect("drain HEVC B-frames") {
        frames.push(frame.as_decoded_frame());
    }
    assert_eq!(frames.len(), 96, "expected all 96 HEVC frames");
    assert!(verified_p016_vram);
    assert_eq!(frames[0].pts_us, 0);
    for w in frames.windows(2) {
        assert!(w[1].pts_us > w[0].pts_us);
    }

    // Seek to 2.0s, flush, and re-decode
    let landed_us = demux.seek(2_000_000).expect("seek hdr10_test.mp4 to 2.0s");
    assert!(landed_us <= 2_000_000);
    decoder.flush().expect("flush HEVC decoder");
    let mut post_seek = Vec::new();
    while let Some(vpkt) = demux.next_video_packet().expect("read post-seek HEVC") {
        for f in decoder.decode_packet(&vpkt).expect("decode post-seek HEVC") {
            let (luma, _) = decoder
                .debug_download_frame_planes(&f)
                .expect("post-seek P016 spot check");
            assert!(luma.iter().any(|&b| b != 0));
            post_seek.push(f.as_decoded_frame());
        }
        if !post_seek.is_empty() {
            break;
        }
    }
    if post_seek.is_empty() {
        for f in decoder.drain().expect("drain post-seek HEVC") {
            post_seek.push(f.as_decoded_frame());
        }
    }
    assert!(!post_seek.is_empty());
    assert_eq!(post_seek[0].pts_us, landed_us);
    println!(
        "[hdr10_test.mp4] decoded={} P016 frames, seek landed={}us",
        frames.len(),
        landed_us
    );
}

#[test]
fn test_mkv_demux_nvdec_opus_and_seek() {
    let ffmpeg = Path::new(r"C:\_DEV\ffmpeg\bin\ffmpeg.exe");
    if !ffmpeg.exists() {
        return;
    }

    let tmp_mkv = std::env::temp_dir().join("nvdec_test_h264_opus.mkv");
    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x180:rate=25:duration=3",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=3",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "libopus",
            tmp_mkv.to_str().unwrap(),
        ])
        .output()
        .expect("run ffmpeg to synthesize MKV test clip");
    assert!(
        status.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    let mut demux = Demuxer::open(&tmp_mkv).expect("open generated MKV");
    let info = demux.info().clone();
    assert_eq!(info.container, ContainerFormat::Mkv);
    assert_eq!(info.codec, VideoCodec::H264);
    assert_eq!(info.width, 320);
    assert_eq!(info.height, 180);
    assert!(info.has_audio);
    let ainfo = info.audio.as_ref().expect("MKV audio");
    assert_eq!(ainfo.codec, AudioCodec::Opus);

    let mut opus_dec = AudioPacketDecoder::new(ainfo).expect("init symphonia-opus decoder");
    let mut audio_samples = 0usize;
    let mut decoded_frames = 0usize;

    let mut decoder = NvdecDecoder::new(NvdecConfig::new(VideoCodec::H264)).expect("NVDEC MKV");
    while let Some(pkt) = demux.next_video_packet().expect("next MKV video packet") {
        for f in decoder.decode_packet(&pkt).expect("decode MKV video") {
            let (luma, _) = decoder.debug_download_frame_planes(&f).expect("MKV VRAM read");
            assert!(luma.iter().any(|&b| b != 0));
            decoded_frames += 1;
        }
    }
    for f in decoder.drain().expect("drain MKV") {
        let (luma, _) = decoder.debug_download_frame_planes(&f).expect("MKV VRAM read");
        assert!(luma.iter().any(|&b| b != 0));
        decoded_frames += 1;
    }
    assert!(decoded_frames >= 70, "decoded_frames={decoded_frames}");

    // Audio packets buffered cleanly without starvation while video was drained!
    while let Some(apkt) = demux.next_audio_packet().expect("next MKV audio packet") {
        if let Some(chunk) = opus_dec.decode_packet(&apkt).expect("decode Opus packet") {
            audio_samples += chunk.frames;
        }
    }
    assert!(audio_samples > 100_000, "audio_samples={audio_samples}");

    // Seek to 1.5s -> should land on keyframe at 1.0s (g=25 at 25fps)
    let landed = demux.seek(1_500_000).expect("seek MKV to 1.5s");
    assert!(landed <= 1_500_000, "landed={landed}");
    decoder.flush().expect("flush MKV decoder");
    let vp = demux
        .next_video_packet()
        .expect("read post-seek MKV video")
        .expect("expected post-seek MKV video packet");
    assert!(vp.is_keyframe, "MKV seek must land on a video keyframe");
    let mut post = decoder.decode_packet(&vp).expect("decode post-seek MKV keyframe");
    if post.is_empty() {
        post = decoder.drain().expect("drain post-seek MKV");
    }
    assert!(!post.is_empty(), "post-seek MKV keyframe must produce GPU frame");
    let _ = std::fs::remove_file(&tmp_mkv);
    println!(
        "[MKV H264+Opus] decoded={} video frames, {} Opus audio frames, seek landed={}us",
        decoded_frames, audio_samples, landed
    );
}

#[test]
fn test_master_clock_and_audio_player() {
    let clock = MasterClock::new();
    assert!(!clock.is_playing());
    assert_eq!(clock.position_secs(), 0.0);

    clock.play();
    thread::sleep(Duration::from_millis(60));
    let p1 = clock.position_secs();
    assert!(p1 >= 0.04, "expected clock to advance while playing, got {p1}");

    clock.pause();
    let p_paused = clock.position_secs();
    thread::sleep(Duration::from_millis(40));
    assert!((clock.position_secs() - p_paused).abs() < 1e-6);

    clock.seek(4.25);
    assert!((clock.position_secs() - 4.25).abs() < 1e-6);

    clock.set_rate(2.0);
    clock.play();
    thread::sleep(Duration::from_millis(80));
    let p2 = clock.position_secs();
    assert!(p2 >= 4.35, "expected 2x rate advance from 4.25, got {p2}");
    clock.pause();

    clock.set_volume(0.6);
    assert!((clock.volume() - 0.6).abs() < 1e-6);
    clock.set_muted(true);
    assert_eq!(clock.effective_gain(), 0.0);
    clock.set_muted(false);
    assert!((clock.effective_gain() - 0.6).abs() < 1e-6);

    // Initialize AudioPlayer silently (clock muted beforehand) and feed real AAC audio
    let audio_clock = MasterClock::new();
    audio_clock.set_muted(true);
    let player = AudioPlayer::new_or_headless(audio_clock);
    let path = fixture_path("test.mp4");
    let mut demux = Demuxer::open(&path).expect("open test.mp4");
    let ainfo = demux.audio_info().expect("test.mp4 audio").clone();
    let mut adec = AudioPacketDecoder::new(&ainfo).expect("AAC decoder");

    for _ in 0..10 {
        if let Some(pkt) = demux.next_audio_packet().expect("audio pkt") {
            player.push_packet(&mut adec, &pkt).expect("push AAC packet");
        }
    }
    assert!(player.buffered_secs() > 0.1);
    player.set_muted(true); // keep test silent on user speakers
    player.play();
    thread::sleep(Duration::from_millis(80));
    let pos = player.position_secs();
    assert!(pos > 0.02, "expected AudioPlayer clock advance, got {pos}");
    player.seek(2.0);
    assert_eq!(player.buffered_secs(), 0.0);
    assert!((player.position_secs() - 2.0).abs() < 0.08);
    player.pause();
    println!(
        "[AudioPlayer] wasapi_hw={}, device={:?} ({:?}), pos_after_play={:.4}s",
        player.has_hardware_output(),
        player.device_name(),
        player.device_config(),
        pos
    );
}

#[test]
fn test_av1_mp4_hevc_mkv_extra_audio_codecs_and_shared_context() {
    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}
    assert_send::<Demuxer>();
    assert_send::<NvdecDecoder>();
    assert_send::<nvdec::GpuFrame>();
    assert_sync::<nvdec::GpuFrame>();
    assert_send::<AudioPacketDecoder>();
    assert_sync::<AudioPacketDecoder>();
    assert_send::<MasterClock>();
    assert_sync::<MasterClock>();
    assert_send::<AudioPlayer>();
    assert_sync::<AudioPlayer>();

    let ffmpeg = Path::new(r"C:\_DEV\ffmpeg\bin\ffmpeg.exe");
    if !ffmpeg.exists() {
        return;
    }

    // 1. Test AV1 MP4 + MP3 audio + shared CuContextHandle across two decoders
    let tmp_av1 = std::env::temp_dir().join("nvdec_test_av1_mp3.mp4");
    let out1 = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x180:rate=24:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=523:sample_rate=44100:duration=1",
            "-c:v",
            "libsvtav1",
            "-c:a",
            "libmp3lame",
            tmp_av1.to_str().unwrap(),
        ])
        .output()
        .expect("ffmpeg libsvtav1");
    assert!(
        out1.status.success(),
        "ffmpeg libsvtav1 failed: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    {
        let mut demux = Demuxer::open(&tmp_av1).expect("open AV1 MP4");
        assert_eq!(demux.codec(), VideoCodec::Av1);
        assert_eq!(demux.width(), 320);
        assert_eq!(demux.height(), 180);
        let ainfo = demux.audio_info().expect("MP3 audio info").clone();
        assert_eq!(ainfo.codec, AudioCodec::Mp3);

        let mut mp3_dec = AudioPacketDecoder::new(&ainfo).expect("init MP3 decoder");
        let mut mp3_frames = 0usize;
        while let Some(apkt) = demux.next_audio_packet().expect("next MP3 pkt") {
            if let Some(chunk) = mp3_dec.decode_packet(&apkt).expect("decode MP3") {
                mp3_frames += chunk.frames;
            }
        }
        assert!(mp3_frames > 20_000, "mp3_frames={mp3_frames}");

        let mut av1_dec = NvdecDecoder::new(NvdecConfig::new(VideoCodec::Av1)).expect("NVDEC AV1");
        let shared_ctx = av1_dec.context_handle();
        let mut decoded_av1 = 0usize;
        while let Some(vpkt) = demux.next_video_packet().expect("next AV1 pkt") {
            for f in av1_dec.decode_packet(&vpkt).expect("decode AV1") {
                let (luma, _) = av1_dec.debug_download_frame_planes(&f).expect("AV1 VRAM");
                assert!(luma.iter().any(|&b| b != 0));
                decoded_av1 += 1;
            }
        }
        for f in av1_dec.drain().expect("drain AV1") {
            let (luma, _) = av1_dec.debug_download_frame_planes(&f).expect("AV1 VRAM");
            assert!(luma.iter().any(|&b| b != 0));
            decoded_av1 += 1;
        }
        assert_eq!(decoded_av1, 24);

        // Verify a second decoder using the shared CuContextHandle works cleanly
        let mut cfg2 = NvdecConfig::new(VideoCodec::H264);
        cfg2.cuda_context = Some(shared_ctx);
        let h264_shared = NvdecDecoder::new(cfg2).expect("NVDEC with shared CuContextHandle");
        drop(h264_shared);
        let _ = std::fs::remove_file(&tmp_av1);
        println!("[AV1+MP3 MP4] decoded={} AV1 frames, {} MP3 frames", decoded_av1, mp3_frames);
    }

    // 2. Test MKV HEVC 10-bit + FLAC audio
    let tmp_hevc_mkv = std::env::temp_dir().join("nvdec_test_hevc_flac.mkv");
    let out2 = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x180:rate=24:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=1",
            "-c:v",
            "libx265",
            "-pix_fmt",
            "yuv420p10le",
            "-c:a",
            "flac",
            tmp_hevc_mkv.to_str().unwrap(),
        ])
        .output()
        .expect("ffmpeg hevc+flac");
    assert!(out2.status.success());
    {
        let mut demux = Demuxer::open(&tmp_hevc_mkv).expect("open HEVC+FLAC MKV");
        assert_eq!(demux.codec(), VideoCodec::Hevc);
        assert_eq!(demux.video_info().bit_depth, 10);
        let ainfo = demux.audio_info().expect("FLAC audio").clone();
        assert_eq!(ainfo.codec, AudioCodec::Flac);

        let mut flac_dec = AudioPacketDecoder::new(&ainfo).expect("init FLAC decoder");
        let mut flac_frames = 0usize;
        while let Some(apkt) = demux.next_audio_packet().expect("next FLAC pkt") {
            if let Some(chunk) = flac_dec.decode_packet(&apkt).expect("decode FLAC") {
                flac_frames += chunk.frames;
            }
        }
        assert!(flac_frames > 30_000, "flac_frames={flac_frames}");

        let mut hevc_dec = NvdecDecoder::new(NvdecConfig::new(VideoCodec::Hevc)).expect("NVDEC HEVC MKV");
        let mut decoded = 0usize;
        while let Some(vpkt) = demux.next_video_packet().expect("next HEVC MKV pkt") {
            for f in hevc_dec.decode_packet(&vpkt).expect("decode HEVC MKV") {
                assert_eq!(f.format, PixelFormat::P016);
                let (luma, _) = hevc_dec.debug_download_frame_planes(&f).expect("HEVC MKV VRAM");
                assert!(luma.iter().any(|&b| b != 0));
                decoded += 1;
            }
        }
        for f in hevc_dec.drain().expect("drain HEVC MKV") {
            assert_eq!(f.format, PixelFormat::P016);
            decoded += 1;
        }
        assert_eq!(decoded, 24);
        let _ = std::fs::remove_file(&tmp_hevc_mkv);
        println!("[HEVC10+FLAC MKV] decoded={} P016 frames, {} FLAC frames", decoded, flac_frames);
    }

    // 3. Test Vorbis + PCM S16LE in MKV
    let tmp_vorbis = std::env::temp_dir().join("nvdec_test_vorbis.mkv");
    let out3 = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=160x120:rate=24:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "libvorbis",
            tmp_vorbis.to_str().unwrap(),
        ])
        .output()
        .expect("ffmpeg vorbis");
    assert!(out3.status.success());
    {
        let mut demux = Demuxer::open(&tmp_vorbis).expect("open Vorbis MKV");
        let ainfo = demux.audio_info().expect("Vorbis audio").clone();
        assert_eq!(ainfo.codec, AudioCodec::Vorbis);
        let mut vorbis_dec = AudioPacketDecoder::new(&ainfo).expect("init Vorbis decoder");
        let mut vframes = 0usize;
        while let Some(apkt) = demux.next_audio_packet().expect("next Vorbis pkt") {
            if let Some(chunk) = vorbis_dec.decode_packet(&apkt).expect("decode Vorbis") {
                vframes += chunk.frames;
            }
        }
        assert!(vframes > 30_000, "vorbis_frames={vframes}");
        let _ = std::fs::remove_file(&tmp_vorbis);
        println!("[H264+Vorbis MKV] decoded {} Vorbis audio frames", vframes);
    }

    let tmp_pcm = std::env::temp_dir().join("nvdec_test_pcm.mkv");
    let out4 = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=160x120:rate=24:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "pcm_s16le",
            tmp_pcm.to_str().unwrap(),
        ])
        .output()
        .expect("ffmpeg pcm");
    assert!(out4.status.success());
    {
        let mut demux = Demuxer::open(&tmp_pcm).expect("open PCM MKV");
        let ainfo = demux.audio_info().expect("PCM audio").clone();
        assert_eq!(ainfo.codec, AudioCodec::PcmS16Le);
        let mut pcm_dec = AudioPacketDecoder::new(&ainfo).expect("init PCM decoder");
        let mut pframes = 0usize;
        while let Some(apkt) = demux.next_audio_packet().expect("next PCM pkt") {
            if let Some(chunk) = pcm_dec.decode_packet(&apkt).expect("decode PCM") {
                pframes += chunk.frames;
            }
        }
        assert!(pframes > 30_000, "pcm_frames={pframes}");
        let _ = std::fs::remove_file(&tmp_pcm);
        println!("[H264+PCM_S16LE MKV] decoded {} PCM audio frames", pframes);
    }
}

#[test]
fn test_bframe_mp4_av_sync_and_priming_trim() {
    let ffmpeg_default = Path::new(r"C:\_DEV\ffmpeg\bin\ffmpeg.exe");
    let ffmpeg = if ffmpeg_default.exists() {
        ffmpeg_default.as_os_str()
    } else if Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success()) {
        std::ffi::OsStr::new("ffmpeg")
    } else {
        println!("ffmpeg unavailable; skipping B-frame MP4 A/V sync test");
        return;
    };

    let tmp = std::env::temp_dir().join("nvdec_test_bframe_avsync.mp4");
    let out = Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=24000/1001:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-c:v",
            "libx264",
            "-bf",
            "2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-movflags",
            "+faststart",
            tmp.to_str().unwrap(),
        ])
        .output()
        .expect("ffmpeg generate bframe mp4");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));

    let mut demux = Demuxer::open(&tmp).expect("open bframe mp4");
    let info = demux.info().clone();
    let ainfo = info.audio.as_ref().expect("aac track").clone();
    let mut adec = AudioPacketDecoder::new(&ainfo).expect("aac dec");

    // First decoded audio sample after priming trim must start at >= 0ms and <= 15ms.
    let mut trimmed_chunks = Vec::new();
    for _ in 0..10 {
        if let Some(apkt) = demux.next_audio_packet().expect("apkt") {
            if let Some(chunk) = adec.decode_packet(&apkt).expect("adec") {
                if let Some(trimmed) = chunk.trim_before_pts(0) {
                    trimmed_chunks.push(trimmed);
                }
            }
        }
    }
    assert!(!trimmed_chunks.is_empty());
    assert!(
        trimmed_chunks[0].pts_us >= 0 && trimmed_chunks[0].pts_us <= 15_000,
        "unexpected first audio pts after priming trim: {}us",
        trimmed_chunks[0].pts_us
    );

    // Decode first 24 video frames (recording timestamps so GpuFrames return cleanly to VramPool)
    // and verify strictly monotonic display PTS starting at ~0ms.
    let mut vcfg = NvdecConfig::new(info.codec);
    vcfg.color_override = Some(info.color);
    vcfg.default_duration_us = (1_000_000.0 / info.fps.max(1.0)).round() as i64;
    let mut vdec = NvdecDecoder::new(vcfg).expect("nvdec");
    let mut vframe_pts: Vec<(i64, i64)> = Vec::new();
    for _ in 0..32 {
        let Some(vpkt) = demux.next_video_packet().expect("vpkt") else { break };
        vframe_pts.extend(
            vdec.decode_packet(&vpkt)
                .expect("decode")
                .into_iter()
                .map(|f| (f.pts_us, f.duration_us)),
        );
        if vframe_pts.len() >= 24 {
            break;
        }
    }
    vframe_pts.extend(
        vdec.drain()
            .expect("drain")
            .into_iter()
            .map(|f| (f.pts_us, f.duration_us)),
    );
    assert!(vframe_pts.len() >= 20, "decoded {}", vframe_pts.len());
    for pair in vframe_pts.windows(2) {
        assert!(
            pair[1].0 > pair[0].0,
            "non-monotonic B-frame PTS: {} -> {}",
            pair[0].0,
            pair[1].0
        );
    }
    assert!(
        (vframe_pts[0].0 - trimmed_chunks[0].pts_us).abs() <= 25_000,
        "initial A/V PTS delta too large: video={} audio={}",
        vframe_pts[0].0,
        trimmed_chunks[0].pts_us
    );

    // Verify seek(1.0s) re-aligns audio & video within <= 2ms without stale priming leak.
    let _landed = demux.seek(1_000_000).expect("seek 1s");
    vdec.flush().expect("flush");
    adec.reset();
    let mut landed_video_pts = None;
    while let Some(vp) = demux.next_video_packet().expect("seek vpkt") {
        let frames = vdec.decode_packet(&vp).expect("seek vdec");
        if let Some(f) = frames.into_iter().find(|f| f.pts_us + f.duration_us / 2 >= 1_000_000) {
            landed_video_pts = Some(f.pts_us);
            break;
        }
    }
    let v_seek_pts = landed_video_pts.expect("seek video landed");
    let mut a_seek_pts = None;
    while let Some(ap) = demux.next_audio_packet().expect("seek apkt") {
        if let Some(chunk) = adec.decode_packet(&ap).expect("seek adec") {
            if let Some(trimmed) = chunk.trim_before_pts(v_seek_pts) {
                a_seek_pts = Some(trimmed.pts_us);
                break;
            }
        }
    }
    let a_seek_pts = a_seek_pts.expect("seek audio landed");
    assert!(
        (v_seek_pts - a_seek_pts).abs() <= 2_000,
        "seek A/V offset exceeded 2ms: v={v_seek_pts} a={a_seek_pts}"
    );

    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn test_fmp4_ac3_mkv_vp9_seeking_res_change_and_corrupt_packet() {
    let ffmpeg = PathBuf::from(r"C:\_DEV\ffmpeg\bin\ffmpeg.exe");
    if !ffmpeg.exists() {
        return;
    }

    // 1. Fragmented MP4 (-movflags frag_keyframe+empty_moov+default_base_moof) with AC-3 5.1 audio + H264 video
    let tmp_fmp4 = std::env::temp_dir().join("nvdec_test_fmp4_ac3.mp4");
    let status = std::process::Command::new(&ffmpeg)
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=24:duration=2.5",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2.5",
            "-filter_complex",
            "[1:a]pan=5.1|FL=c0|FR=c0|FC=c0|LFE=0.2*c0|BL=0.5*c0|BR=0.5*c0[aout]",
            "-map",
            "0:v:0",
            "-map",
            "[aout]",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "12",
            "-c:a",
            "ac3",
            "-b:a",
            "192k",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            tmp_fmp4.to_str().unwrap(),
        ])
        .status()
        .expect("run ffmpeg fmp4");
    assert!(status.success(), "ffmpeg fMP4 mux failed");
    {
        let mut demux = Demuxer::open(&tmp_fmp4).expect("open fmp4");
        let info = demux.info().clone();
        assert_eq!(info.container, ContainerFormat::Mp4);
        assert!(info.duration_us >= 2_300_000, "fmp4 dur={}", info.duration_us);
        assert!((info.fps - 24.0).abs() < 1.0, "fmp4 fps={}", info.fps);
        let ainfo = info.audio.clone().expect("fmp4 ac3 track");
        assert_eq!(ainfo.codec, AudioCodec::Ac3);
        match AudioPacketDecoder::new(&ainfo) {
            Ok(mut adec) => {
                let mut decoded_audio_frames = 0usize;
                for _ in 0..8 {
                    if let Some(ap) = demux.next_audio_packet().expect("apkt") {
                        if let Some(dec) = adec.decode_packet(&ap).expect("decode ac3") {
                            decoded_audio_frames += dec.frames;
                        }
                    }
                }
                assert!(decoded_audio_frames > 0, "MF AC-3 decoder output zero frames");
            }
            Err(nvdec::NvdecError::Unsupported(_)) => {}
            Err(err) => panic!("unexpected AC-3 decoder error: {err}"),
        }

        // Seek near 0, mid, and near EOF
        assert_eq!(demux.seek(0).expect("seek 0"), 0);
        let mid = demux.seek(1_200_000).expect("seek 1.2s");
        assert!(mid <= 1_200_000);
        let eof_land = demux.seek(10_000_000).expect("seek past EOF");
        assert!(eof_land >= mid);
    }
    let _ = std::fs::remove_file(&tmp_fmp4);

    // 2. VP9 + E-AC-3 MKV (seeking between keyframes + keyframe detection without Cluster cues only)
    let tmp_mkv = std::env::temp_dir().join("nvdec_test_vp9_eac3.mkv");
    let status2 = std::process::Command::new(&ffmpeg)
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x180:rate=30:duration=2.5",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=520:sample_rate=48000:duration=2.5",
            "-c:v",
            "libvpx-vp9",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
            "-c:a",
            "eac3",
            "-b:a",
            "192k",
            tmp_mkv.to_str().unwrap(),
        ])
        .status()
        .expect("run ffmpeg vp9+eac3");
    if status2.success() {
        let mut demux = Demuxer::open(&tmp_mkv).expect("open vp9+eac3 mkv");
        let info = demux.info().clone();
        assert_eq!(info.container, ContainerFormat::Mkv);
        assert_eq!(info.codec, VideoCodec::Vp9);
        let ainfo = info.audio.clone().expect("eac3 audio");
        assert_eq!(ainfo.codec, AudioCodec::Eac3);

        // Seek between 1.0s and 2.0s keyframes (1.4s -> must land <= 1.4s, never 2.0s!)
        let landed = demux.seek(1_400_000).expect("seek mkv 1.4s");
        assert!(landed <= 1_400_000, "MKV seek jumped forward past target: landed={landed}us");

        match AudioPacketDecoder::new(&ainfo) {
            Ok(mut adec) => {
                let mut got_audio = false;
                for _ in 0..8 {
                    if let Some(ap) = demux.next_audio_packet().expect("mkv eac3 apkt") {
                        if let Some(dec) = adec.decode_packet(&ap).expect("decode eac3") {
                            if dec.frames > 0 {
                                got_audio = true;
                                break;
                            }
                        }
                    }
                }
                assert!(got_audio, "MF E-AC-3 decoder produced no audio");
            }
            Err(nvdec::NvdecError::Unsupported(_)) => {}
            Err(err) => panic!("unexpected E-AC-3 decoder error: {err}"),
        }

        let mut vdec = NvdecDecoder::new(NvdecConfig::new(VideoCodec::Vp9)).expect("VP9 decoder");
        let mut vframes = 0usize;
        for _ in 0..16 {
            if let Some(vp) = demux.next_video_packet().expect("vp9 pkt") {
                vframes += vdec.decode_packet(&vp).expect("decode vp9").len();
                if vframes >= 4 {
                    break;
                }
            }
        }
        assert!(vframes > 0, "NVDEC VP9 decoded 0 frames");
    }
    let _ = std::fs::remove_file(&tmp_mkv);

    // 3. Corrupt packet recovery & mid-stream resolution change (320x180 -> 640x360) + VramPool reuse
    let mut cfg = NvdecConfig::new(VideoCodec::H264);
    cfg.max_pool_buffers = 4;
    let mut dec = NvdecDecoder::new(cfg).expect("nvdec h264");

    // Feed corrupt junk packet cleanly -> should error or ignore, then still decode valid stream on flush+valid
    let _ = dec.decode_raw(&[0x00, 0x00, 0x00, 0x01, 0x65, 0xFF, 0xFF, 0x00], 0, true);
    dec.flush().expect("flush after corrupt packet");

    // Generate two H264 Annex-B bitstreams at 320x180 then 640x360 and feed back-to-back
    let h264_a = std::env::temp_dir().join("nvdec_res_a.h264");
    let h264_b = std::env::temp_dir().join("nvdec_res_b.h264");
    let ok_a = std::process::Command::new(&ffmpeg)
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "color=c=red:s=320x180:r=24:d=0.25", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-f", "h264", h264_a.to_str().unwrap()])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let ok_b = std::process::Command::new(&ffmpeg)
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "color=c=blue:s=640x360:r=24:d=0.25", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-f", "h264", h264_b.to_str().unwrap()])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok_a && ok_b {
        let bytes_a = std::fs::read(&h264_a).unwrap();
        let bytes_b = std::fs::read(&h264_b).unwrap();
        let mut sizes = Vec::new();
        {
            let frames_a = dec.decode_raw(&bytes_a, 0, true).expect("decode 320x180");
            sizes.extend(frames_a.iter().map(|f| (f.width, f.height)));
        }
        {
            let frames_b = dec.decode_raw(&bytes_b, 250_000, true).expect("decode 640x360");
            sizes.extend(frames_b.iter().map(|f| (f.width, f.height)));
        }
        {
            let drained = dec.drain().expect("drain");
            sizes.extend(drained.iter().map(|f| (f.width, f.height)));
        }
        assert!(sizes.contains(&(320, 180)), "missing 320x180 frames: {sizes:?}");
        assert!(sizes.contains(&(640, 360)), "missing 640x360 mid-stream resize frames: {sizes:?}");
    }
    let _ = std::fs::remove_file(&h264_a);
    let _ = std::fs::remove_file(&h264_b);
}

