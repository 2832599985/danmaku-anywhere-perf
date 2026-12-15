use crate::pipeline::{FrameStepMetrics, GpuVideoPipeline, PaceAction};
use crate::types::ScreenshotResult;
use cuda_core::{CudaContext, CudaEvent};
use cuda_types::{
    AiMode, CompareConfig, EnhanceConfig, PipelineTelemetry, PlaybackStateSnapshot,
};
use d3d11_present::{CapturedFrame, CudaD3D11Presenter};
use nvdec::{
    AudioPacketDecoder, AudioPlayer, DemuxPacket, Demuxer, GpuFrame, MasterClock, MediaInfo,
    NvdecConfig, NvdecDecoder,
};
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

pub mod pacing_bench;

const PLAYBACK_STATE_EVENT: &str = "playback-state";
const GPU_TELEMETRY_EVENT: &str = "gpu-telemetry";
const VIDEO_PREFETCH_FRAMES: usize = 3;
const AUDIO_PREFETCH_PACKETS: usize = 64;
const MAX_RETIRED_GPU_FRAMES: usize = 2;

enum EngineCmd {
    Open {
        path: String,
        reply: mpsc::SyncSender<Result<PlaybackStateSnapshot, String>>,
    },
    Close {
        reply: mpsc::SyncSender<PlaybackStateSnapshot>,
    },
    Play {
        reply: mpsc::SyncSender<Result<PlaybackStateSnapshot, String>>,
    },
    Pause {
        reply: mpsc::SyncSender<Result<PlaybackStateSnapshot, String>>,
    },
    TogglePlay {
        reply: mpsc::SyncSender<Result<PlaybackStateSnapshot, String>>,
    },
    Seek {
        seconds: f64,
        reply: mpsc::SyncSender<Result<PlaybackStateSnapshot, String>>,
    },
    SetEnhance {
        enhance: EnhanceConfig,
        reply: mpsc::SyncSender<Result<PlaybackStateSnapshot, String>>,
    },
    Wake,
    Screenshot {
        reply: mpsc::SyncSender<Result<CapturedFrame, String>>,
    },
    CaptureRgba {
        want_original: bool,
        reply: mpsc::SyncSender<Result<(u32, u32, bool, Vec<u8>), String>>,
    },
    CaptureRgbaIpc {
        want_original: bool,
        reply: mpsc::SyncSender<Result<Vec<u8>, String>>,
    },
    Shutdown {
        reply: mpsc::SyncSender<()>,
    },
}

struct SharedControls {
    enhance: Mutex<EnhanceConfig>,
    compare: Mutex<CompareConfig>,
    pending_resize: Mutex<Option<(u32, u32)>>,
    compare_seq: AtomicU64,
    clock: MasterClock,
    shutdown_started: AtomicBool,
}

impl SharedControls {
    fn new(muted: bool) -> Self {
        let clock = MasterClock::new();
        clock.set_muted(muted);
        Self {
            enhance: Mutex::new(EnhanceConfig::default()),
            compare: Mutex::new(CompareConfig::default()),
            pending_resize: Mutex::new(None),
            compare_seq: AtomicU64::new(0),
            clock,
            shutdown_started: AtomicBool::new(false),
        }
    }
}

struct DecodedVideoItem {
    frame: GpuFrame,
    nvdec_ms: f32,
}

struct SeekOutcome {
    chosen: Option<GpuFrame>,
    nvdec_ms: f32,
    landed_us: i64,
    video_eof: bool,
}

struct SeekRequest {
    target_us: i64,
    reply: mpsc::SyncSender<Result<SeekOutcome, String>>,
}

struct DecodeSharedState {
    video_queue: VecDeque<DecodedVideoItem>,
    video_eof: bool,
    video_error: Option<String>,
    audio_queue: VecDeque<DemuxPacket>,
    audio_eof: bool,
    audio_error: Option<String>,
    audio_urgent: bool,
    pending_seek: Option<SeekRequest>,
    shutdown: bool,
}

struct DecodeShared {
    state: Mutex<DecodeSharedState>,
    cv_worker: Condvar,
    cv_consumer: Condvar,
}

/// Dedicated producer thread overlapping demux + NVDEC hardware decode of upcoming frames
/// with CUDA/TensorRT/D3D11 rendering on `cuda-playback-engine`.
struct DecodeWorker {
    shared: Arc<DecodeShared>,
    handle: Option<JoinHandle<()>>,
}

impl DecodeWorker {
    fn spawn(demuxer: Demuxer, decoder: NvdecDecoder, has_audio: bool) -> Result<Self, String> {
        let shared = Arc::new(DecodeShared {
            state: Mutex::new(DecodeSharedState {
                video_queue: VecDeque::with_capacity(VIDEO_PREFETCH_FRAMES + 2),
                video_eof: false,
                video_error: None,
                audio_queue: VecDeque::with_capacity(AUDIO_PREFETCH_PACKETS),
                audio_eof: !has_audio,
                audio_error: None,
                audio_urgent: false,
                pending_seek: None,
                shutdown: false,
            }),
            cv_worker: Condvar::new(),
            cv_consumer: Condvar::new(),
        });

        let shared_worker = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("cuda-nvdec-decode".to_string())
            .spawn(move || decode_worker_main(demuxer, decoder, has_audio, shared_worker))
            .map_err(|e| format!("failed to spawn decode worker: {e}"))?;

        Ok(Self {
            shared,
            handle: Some(handle),
        })
    }

    fn pop_video_frame(&self) -> Result<Option<(GpuFrame, f32)>, String> {
        let mut st = self.shared.state.lock();
        loop {
            if let Some(item) = st.video_queue.pop_front() {
                self.shared.cv_worker.notify_one();
                return Ok(Some((item.frame, item.nvdec_ms)));
            }
            if let Some(err) = st.video_error.take() {
                st.video_eof = true;
                return Err(err);
            }
            if st.video_eof || st.shutdown {
                return Ok(None);
            }
            self.shared.cv_worker.notify_one();
            self.shared
                .cv_consumer
                .wait_for(&mut st, Duration::from_millis(50));
        }
    }

    fn pop_audio_packet(&self, wait_if_empty: bool) -> Result<Option<DemuxPacket>, String> {
        let mut st = self.shared.state.lock();
        loop {
            if let Some(pkt) = st.audio_queue.pop_front() {
                if st.audio_queue.len() < AUDIO_PREFETCH_PACKETS / 2 {
                    self.shared.cv_worker.notify_one();
                }
                return Ok(Some(pkt));
            }
            if let Some(err) = st.audio_error.take() {
                return Err(err);
            }
            if st.audio_eof || st.shutdown {
                st.audio_urgent = false;
                return Ok(None);
            }
            st.audio_urgent = true;
            self.shared.cv_worker.notify_one();
            if !wait_if_empty {
                return Ok(None);
            }
            self.shared
                .cv_consumer
                .wait_for(&mut st, Duration::from_millis(50));
        }
    }

    fn is_audio_eof(&self) -> bool {
        self.shared.state.lock().audio_eof
    }

    fn seek(&self, target_us: i64) -> Result<SeekOutcome, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        {
            let mut st = self.shared.state.lock();
            st.video_queue.clear();
            st.audio_queue.clear();
            st.video_error = None;
            st.audio_error = None;
            st.audio_urgent = false;
            st.pending_seek = Some(SeekRequest {
                target_us,
                reply: reply_tx,
            });
            self.shared.cv_worker.notify_all();
        }
        reply_rx
            .recv()
            .map_err(|_| "decode worker aborted seek".to_string())?
    }

    fn shutdown(&mut self) {
        {
            let mut st = self.shared.state.lock();
            st.shutdown = true;
            st.video_queue.clear();
            st.audio_queue.clear();
            self.shared.cv_worker.notify_all();
            self.shared.cv_consumer.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DecodeWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn decode_worker_main(
    mut demuxer: Demuxer,
    mut decoder: NvdecDecoder,
    has_audio: bool,
    shared: Arc<DecodeShared>,
) {
    loop {
        enum Task {
            Seek(SeekRequest),
            Audio,
            Video,
        }

        let task = {
            let mut st = shared.state.lock();
            loop {
                if st.shutdown {
                    st.video_queue.clear();
                    st.audio_queue.clear();
                    return;
                }
                if let Some(req) = st.pending_seek.take() {
                    st.video_queue.clear();
                    st.audio_queue.clear();
                    st.video_eof = false;
                    st.audio_eof = !has_audio;
                    st.video_error = None;
                    st.audio_error = None;
                    break Task::Seek(req);
                }
                let need_audio = !st.audio_eof
                    && st.audio_error.is_none()
                    && st.audio_queue.len() < AUDIO_PREFETCH_PACKETS;
                let need_video = !st.video_eof
                    && st.video_error.is_none()
                    && st.video_queue.len() < VIDEO_PREFETCH_FRAMES;
                if need_audio && (st.audio_urgent || st.audio_queue.len() < 12 || !need_video) {
                    break Task::Audio;
                }
                if need_video {
                    break Task::Video;
                }
                if need_audio {
                    break Task::Audio;
                }
                shared.cv_worker.wait(&mut st);
            }
        };

        match task {
            Task::Seek(req) => {
                let outcome = handle_worker_seek(&mut demuxer, &mut decoder, req.target_us);
                let mut st = shared.state.lock();
                if st.pending_seek.is_none() && !st.shutdown {
                    match outcome {
                        Ok((seek_res, extra_frames)) => {
                            st.video_eof = seek_res.video_eof;
                            st.audio_eof = !has_audio;
                            for item in extra_frames {
                                st.video_queue.push_back(item);
                            }
                            let _ = req.reply.send(Ok(seek_res));
                        }
                        Err(err) => {
                            let _ = req.reply.send(Err(err));
                        }
                    }
                } else {
                    let _ = req.reply.send(Err("seek superseded".to_string()));
                }
                shared.cv_consumer.notify_all();
            }

            Task::Audio => match demuxer.next_audio_packet() {
                Ok(Some(pkt)) => {
                    let mut st = shared.state.lock();
                    if st.pending_seek.is_none() && !st.shutdown {
                        st.audio_queue.push_back(pkt);
                        if st.audio_queue.len() >= 12 {
                            st.audio_urgent = false;
                        }
                    }
                    shared.cv_consumer.notify_all();
                }
                Ok(None) => {
                    let mut st = shared.state.lock();
                    if st.pending_seek.is_none() {
                        st.audio_eof = true;
                        st.audio_urgent = false;
                    }
                    shared.cv_consumer.notify_all();
                }
                Err(err) => {
                    let mut st = shared.state.lock();
                    if st.pending_seek.is_none() {
                        st.audio_error = Some(format!("Audio demux error: {err}"));
                        st.audio_eof = true;
                        st.audio_urgent = false;
                    }
                    shared.cv_consumer.notify_all();
                }
            },

            Task::Video => {
                loop {
                    {
                        let st = shared.state.lock();
                        if st.shutdown || st.pending_seek.is_some() {
                            break;
                        }
                    }
                    match demuxer.next_video_packet() {
                        Ok(Some(pkt)) => {
                            let t0 = Instant::now();
                            match decoder.decode_packet(&pkt) {
                                Ok(frames) => {
                                    let batch_ms = t0.elapsed().as_secs_f32() * 1000.0;
                                    if frames.is_empty() {
                                        continue;
                                    }
                                    let per_frame_ms = batch_ms / (frames.len() as f32);
                                    let mut st = shared.state.lock();
                                    if st.pending_seek.is_none() && !st.shutdown {
                                        for frame in frames {
                                            st.video_queue.push_back(DecodedVideoItem {
                                                frame,
                                                nvdec_ms: per_frame_ms,
                                            });
                                        }
                                    }
                                    shared.cv_consumer.notify_all();
                                    break;
                                }
                                Err(err) => {
                                    let mut st = shared.state.lock();
                                    if st.pending_seek.is_none() {
                                        st.video_error = Some(format!("NVDEC decode failed: {err}"));
                                    }
                                    shared.cv_consumer.notify_all();
                                    break;
                                }
                            }
                        }
                        Ok(None) => {
                            let t0 = Instant::now();
                            let drained_res = decoder.drain();
                            let batch_ms = t0.elapsed().as_secs_f32() * 1000.0;
                            let mut st = shared.state.lock();
                            if st.pending_seek.is_none() && !st.shutdown {
                                st.video_eof = true;
                                match drained_res {
                                    Ok(drained) => {
                                        let per_frame_ms = if drained.is_empty() {
                                            0.0
                                        } else {
                                            batch_ms / (drained.len() as f32)
                                        };
                                        for frame in drained {
                                            st.video_queue.push_back(DecodedVideoItem {
                                                frame,
                                                nvdec_ms: per_frame_ms,
                                            });
                                        }
                                    }
                                    Err(err) => {
                                        st.video_error = Some(format!("NVDEC drain failed: {err}"));
                                    }
                                }
                            }
                            shared.cv_consumer.notify_all();
                            break;
                        }
                        Err(err) => {
                            let mut st = shared.state.lock();
                            if st.pending_seek.is_none() {
                                st.video_error = Some(format!("video demux failed: {err}"));
                            }
                            shared.cv_consumer.notify_all();
                            break;
                        }
                    }
                }
            }
        }
    }
}

fn handle_worker_seek(
    demuxer: &mut Demuxer,
    decoder: &mut NvdecDecoder,
    target_us: i64,
) -> Result<(SeekOutcome, Vec<DecodedVideoItem>), String> {
    decoder
        .flush()
        .map_err(|e| format!("NVDEC flush failed: {e}"))?;
    let landed_us = demuxer
        .seek(target_us)
        .map_err(|e| format!("Demuxer seek failed: {e}"))?;

    let mut chosen: Option<GpuFrame> = None;
    let mut chosen_ms = 0.0f32;
    let mut extra_frames: Vec<DecodedVideoItem> = Vec::new();
    let video_eof;

    loop {
        match demuxer
            .next_video_packet()
            .map_err(|e| format!("video demux failed: {e}"))?
        {
            Some(pkt) => {
                let t0 = Instant::now();
                let frames = decoder
                    .decode_packet(&pkt)
                    .map_err(|e| format!("NVDEC decode failed: {e}"))?;
                let per_ms = if frames.is_empty() {
                    0.0
                } else {
                    (t0.elapsed().as_secs_f32() * 1000.0) / (frames.len() as f32)
                };
                let mut iter = frames.into_iter();
                while let Some(frame) = iter.next() {
                    let half_dur = frame.duration_us.max(1) / 2;
                    let found = frame.pts_us + half_dur >= target_us;
                    chosen = Some(frame);
                    chosen_ms = per_ms;
                    if found {
                        for rem in iter {
                            extra_frames.push(DecodedVideoItem {
                                frame: rem,
                                nvdec_ms: per_ms,
                            });
                        }
                        return Ok((
                            SeekOutcome {
                                chosen,
                                nvdec_ms: chosen_ms,
                                landed_us,
                                video_eof: false,
                            },
                            extra_frames,
                        ));
                    }
                }
            }
            None => {
                video_eof = true;
                let t0 = Instant::now();
                let drained = decoder
                    .drain()
                    .map_err(|e| format!("NVDEC drain failed: {e}"))?;
                let per_ms = if drained.is_empty() {
                    0.0
                } else {
                    (t0.elapsed().as_secs_f32() * 1000.0) / (drained.len() as f32)
                };
                let mut iter = drained.into_iter();
                while let Some(frame) = iter.next() {
                    let half_dur = frame.duration_us.max(1) / 2;
                    let found = frame.pts_us + half_dur >= target_us;
                    chosen = Some(frame);
                    chosen_ms = per_ms;
                    if found {
                        for rem in iter {
                            extra_frames.push(DecodedVideoItem {
                                frame: rem,
                                nvdec_ms: per_ms,
                            });
                        }
                        return Ok((
                            SeekOutcome {
                                chosen,
                                nvdec_ms: chosen_ms,
                                landed_us,
                                video_eof: true,
                            },
                            extra_frames,
                        ));
                    }
                }
                break;
            }
        }
    }

    if chosen.is_none() && target_us > 0 {
        let _ = decoder.flush();
        let retry_target = target_us.saturating_sub(500_000);
        let retry_landed = demuxer
            .seek(retry_target)
            .map_err(|e| format!("Demuxer seek retry failed: {e}"))?;
        let mut retry_chosen: Option<GpuFrame> = None;
        let mut retry_ms = 0.0f32;
        loop {
            match demuxer
                .next_video_packet()
                .map_err(|e| format!("video demux failed: {e}"))?
            {
                Some(pkt) => {
                    let t0 = Instant::now();
                    let frames = decoder
                        .decode_packet(&pkt)
                        .map_err(|e| format!("NVDEC decode failed: {e}"))?;
                    let per_ms = if frames.is_empty() {
                        0.0
                    } else {
                        (t0.elapsed().as_secs_f32() * 1000.0) / (frames.len() as f32)
                    };
                    for frame in frames {
                        retry_chosen = Some(frame);
                        retry_ms = per_ms;
                    }
                }
                None => {
                    let t0 = Instant::now();
                    let drained = decoder
                        .drain()
                        .map_err(|e| format!("NVDEC drain failed: {e}"))?;
                    let per_ms = if drained.is_empty() {
                        0.0
                    } else {
                        (t0.elapsed().as_secs_f32() * 1000.0) / (drained.len() as f32)
                    };
                    for frame in drained {
                        retry_chosen = Some(frame);
                        retry_ms = per_ms;
                    }
                    break;
                }
            }
        }
        return Ok((
            SeekOutcome {
                chosen: retry_chosen,
                nvdec_ms: retry_ms,
                landed_us: retry_landed,
                video_eof: true,
            },
            Vec::new(),
        ));
    }

    Ok((
        SeekOutcome {
            chosen,
            nvdec_ms: chosen_ms,
            landed_us,
            video_eof,
        },
        extra_frames,
    ))
}

struct RetiredFrame {
    _frame: GpuFrame,
    start_ev: CudaEvent,
    end_ev: CudaEvent,
}

struct ActiveMedia {
    media_info: MediaInfo,
    audio_decoder: Option<AudioPacketDecoder>,
    video_eof: bool,
    audio_eof: bool,
    decoded_queue: VecDeque<GpuFrame>,
    current_frame: Option<GpuFrame>,
    current_frame_fence: Option<(CudaEvent, CudaEvent)>,
    retired_frames: VecDeque<RetiredFrame>,
    free_fence_events: Vec<(CudaEvent, CudaEvent)>,
    decode_worker: DecodeWorker,
    at_eof: bool,
    subframe_on_screen: bool,
}

impl ActiveMedia {
    fn open_parts(
        mut demuxer: Demuxer,
        decoder: NvdecDecoder,
        audio_decoder: Option<AudioPacketDecoder>,
    ) -> Result<Self, String> {
        if audio_decoder.is_none() {
            demuxer.disable_audio();
        }
        let media_info = demuxer.info().clone();
        let has_audio = media_info.has_audio && audio_decoder.is_some();
        let decode_worker = DecodeWorker::spawn(demuxer, decoder, has_audio)?;
        Ok(Self {
            media_info,
            audio_decoder,
            video_eof: false,
            audio_eof: !has_audio,
            decoded_queue: VecDeque::with_capacity(8),
            current_frame: None,
            current_frame_fence: None,
            retired_frames: VecDeque::with_capacity(MAX_RETIRED_GPU_FRAMES + 1),
            free_fence_events: Vec::with_capacity(MAX_RETIRED_GPU_FRAMES + 2),
            decode_worker,
            at_eof: false,
            subframe_on_screen: false,
        })
    }

    fn take_fence_pair(&mut self, pipeline: &GpuVideoPipeline) -> Result<(CudaEvent, CudaEvent), String> {
        if let Some(pair) = self.free_fence_events.pop() {
            return Ok(pair);
        }
        Ok((
            pipeline.create_stream_event()?,
            pipeline.create_stream_event()?,
        ))
    }

    fn recycle_fence_pair(&mut self, pair: (CudaEvent, CudaEvent)) {
        self.free_fence_events.push(pair);
    }

    fn retire_completed(&mut self) {
        while let Some(front) = self.retired_frames.front() {
            if CudaEvent::elapsed_ms(&front.start_ev, &front.end_ev).is_ok() {
                if let Some(done) = self.retired_frames.pop_front() {
                    drop(done._frame);
                    self.free_fence_events.push((done.start_ev, done.end_ev));
                }
            } else {
                break;
            }
        }
    }

    fn retire_current_frame(&mut self, next: GpuFrame, next_fence: (CudaEvent, CudaEvent)) {
        self.retire_completed();
        while self.retired_frames.len() >= MAX_RETIRED_GPU_FRAMES {
            if let Some(oldest) = self.retired_frames.pop_front() {
                let _ = oldest.end_ev.synchronize();
                drop(oldest._frame);
                self.free_fence_events.push((oldest.start_ev, oldest.end_ev));
            }
        }
        let prev_fence = self.current_frame_fence.replace(next_fence);
        if let Some(prev) = self.current_frame.replace(next) {
            if let Some((start_ev, end_ev)) = prev_fence {
                self.retired_frames.push_back(RetiredFrame {
                    _frame: prev,
                    start_ev,
                    end_ev,
                });
            }
        } else if let Some(pair) = prev_fence {
            self.free_fence_events.push(pair);
        }
    }

    fn drop_frames(&mut self) {
        self.current_frame = None;
        if let Some(pair) = self.current_frame_fence.take() {
            self.free_fence_events.push(pair);
        }
        self.decoded_queue.clear();
        while let Some(retired) = self.retired_frames.pop_front() {
            let _ = retired.end_ev.synchronize();
            drop(retired._frame);
            self.free_fence_events
                .push((retired.start_ev, retired.end_ev));
        }
    }
}

impl Drop for ActiveMedia {
    fn drop(&mut self) {
        self.drop_frames();
        self.decode_worker.shutdown();
    }
}

#[inline]
fn sync_snapshot_time(st: &mut PlaybackStateSnapshot, clock: &MasterClock) {
    if st.file_path.is_none() {
        st.current_time = 0.0;
        return;
    }
    if st.ended && st.duration > 0.0 {
        st.current_time = st.duration;
        return;
    }
    let pos = clock.position_secs().max(0.0);
    st.current_time = if st.duration > 0.0 {
        pos.min(st.duration)
    } else {
        pos
    };
}

pub struct PlaybackEngine {
    app: AppHandle,
    state: Arc<RwLock<PlaybackStateSnapshot>>,
    telemetry: Arc<RwLock<PipelineTelemetry>>,
    shared: Arc<SharedControls>,
    cmd_tx: mpsc::Sender<EngineCmd>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl PlaybackEngine {
    pub fn new(
        app: AppHandle,
        ctx: CudaContext,
        presenter: CudaD3D11Presenter,
        initial_muted: bool,
    ) -> Result<Self, String> {
        let mut pipeline = GpuVideoPipeline::new_with_presenter(ctx, presenter)?;
        pipeline.clear_black();
        let (vram_used_mb, vram_total_mb) = pipeline.vram_mb();
        let gpu_name = pipeline.gpu_name().to_string();

        let state = Arc::new(RwLock::new(PlaybackStateSnapshot {
            playing: false,
            ended: false,
            current_time: 0.0,
            duration: 0.0,
            volume: 1.0,
            muted: initial_muted,
            rate: 1.0,
            video_width: 0,
            video_height: 0,
            is_hdr: false,
            hdr_transfer: None,
            file_path: None,
            file_name: None,
            ai_mode: AiMode::Off,
            enhance: EnhanceConfig::default(),
            compare: CompareConfig::default(),
            error: None,
        }));

        let telemetry = Arc::new(RwLock::new(PipelineTelemetry {
            fps: 0.0,
            source_fps: 0.0,
            nvdec_ms: 0.0,
            cuda_pre_ms: 0.0,
            rife_ms: 0.0,
            sr_ms: 0.0,
            present_ms: 0.0,
            dup_skip_pct: 0.0,
            vram_used_mb,
            vram_total_mb,
            gpu_name,
            active_ep: "CUDA Native".to_string(),
            zero_copy: true,
            output_width: 0,
            output_height: 0,
        }));

        let shared = Arc::new(SharedControls::new(initial_muted));

        let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCmd>();

        let app_clone = app.clone();
        let state_clone = Arc::clone(&state);
        let telemetry_clone = Arc::clone(&telemetry);
        let shared_clone = Arc::clone(&shared);

        let worker = std::thread::Builder::new()
            .name("cuda-playback-engine".to_string())
            .spawn(move || {
                playback_thread_main(
                    app_clone,
                    pipeline,
                    state_clone,
                    telemetry_clone,
                    shared_clone,
                    cmd_rx,
                );
            })
            .map_err(|e| format!("failed to spawn playback thread: {e}"))?;

        Ok(Self {
            app,
            state,
            telemetry,
            shared,
            cmd_tx,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub fn get_state(&self) -> PlaybackStateSnapshot {
        let mut snap = self.state.read().clone();
        sync_snapshot_time(&mut snap, &self.shared.clock);
        snap
    }

    pub fn get_telemetry(&self) -> PipelineTelemetry {
        self.telemetry.read().clone()
    }

    pub fn open(&self, path: String) -> Result<PlaybackStateSnapshot, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::Open {
                path,
                reply: reply_tx,
            })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted open".to_string())?
    }

    pub fn close(&self) -> Result<PlaybackStateSnapshot, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::Close { reply: reply_tx })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted close".to_string())
    }

    pub fn capture_rgba(&self, want_original: bool) -> Result<(u32, u32, bool, Vec<u8>), String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::CaptureRgba {
                want_original,
                reply: reply_tx,
            })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted capture_rgba".to_string())?
    }

    pub fn capture_rgba_ipc(&self, want_original: bool) -> Result<Vec<u8>, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::CaptureRgbaIpc {
                want_original,
                reply: reply_tx,
            })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted capture_rgba_ipc".to_string())?
    }

    pub fn play(&self) -> Result<PlaybackStateSnapshot, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::Play { reply: reply_tx })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted play".to_string())?
    }

    pub fn pause(&self) -> Result<PlaybackStateSnapshot, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::Pause { reply: reply_tx })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted pause".to_string())?
    }

    pub fn toggle_play(&self) -> Result<PlaybackStateSnapshot, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::TogglePlay { reply: reply_tx })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted toggle_play".to_string())?
    }

    pub fn seek(&self, seconds: f64) -> Result<PlaybackStateSnapshot, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::Seek {
                seconds,
                reply: reply_tx,
            })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted seek".to_string())?
    }

    pub fn set_volume(&self, volume: f32) -> PlaybackStateSnapshot {
        let v = if volume.is_finite() {
            volume.clamp(0.0, 2.0)
        } else {
            1.0
        };
        self.shared.clock.set_volume(v);
        let snap = {
            let mut st = self.state.write();
            st.volume = v;
            sync_snapshot_time(&mut st, &self.shared.clock);
            st.clone()
        };
        let _ = self.app.emit(PLAYBACK_STATE_EVENT, &snap);
        snap
    }

    pub fn set_muted(&self, muted: bool) -> PlaybackStateSnapshot {
        self.shared.clock.set_muted(muted);
        let snap = {
            let mut st = self.state.write();
            st.muted = muted;
            sync_snapshot_time(&mut st, &self.shared.clock);
            st.clone()
        };
        let _ = self.app.emit(PLAYBACK_STATE_EVENT, &snap);
        snap
    }

    pub fn set_rate(&self, rate: f32) -> PlaybackStateSnapshot {
        let r = if rate.is_finite() {
            rate.clamp(0.25, 4.0)
        } else {
            1.0
        };
        self.shared.clock.set_rate(r);
        let snap = {
            let mut st = self.state.write();
            st.rate = r;
            sync_snapshot_time(&mut st, &self.shared.clock);
            st.clone()
        };
        let _ = self.app.emit(PLAYBACK_STATE_EVENT, &snap);
        snap
    }

    pub fn set_enhance(&self, enhance: EnhanceConfig) -> Result<PlaybackStateSnapshot, String> {
        let enhance = enhance.sanitized();
        let mode = enhance.to_legacy_ai_mode();
        *self.shared.enhance.lock() = enhance;
        {
            let mut st = self.state.write();
            st.enhance = enhance;
            st.ai_mode = mode;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::SetEnhance {
                enhance,
                reply: reply_tx,
            })
            .map_err(|_| "playback engine shut down".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "playback engine aborted set_enhance".to_string())?
    }

    pub fn set_ai_mode(&self, mode: AiMode) -> Result<PlaybackStateSnapshot, String> {
        self.set_enhance(EnhanceConfig::from_legacy_ai_mode(mode))
    }

    pub fn set_compare(&self, enabled: bool, split_ratio: f32) -> PlaybackStateSnapshot {
        let ratio = if split_ratio.is_finite() {
            split_ratio.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let cfg = CompareConfig {
            enabled,
            split_ratio: ratio,
        };
        *self.shared.compare.lock() = cfg;
        self.shared.compare_seq.fetch_add(1, Ordering::AcqRel);
        let snap = {
            let mut st = self.state.write();
            st.compare = cfg;
            sync_snapshot_time(&mut st, &self.shared.clock);
            st.clone()
        };
        let _ = self.cmd_tx.send(EngineCmd::Wake);
        let _ = self.app.emit(PLAYBACK_STATE_EVENT, &snap);
        snap
    }

    pub fn resize(&self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        *self.shared.pending_resize.lock() = Some((width, height));
        let _ = self.cmd_tx.send(EngineCmd::Wake);
    }

    pub fn screenshot(&self, save_path: Option<String>) -> Result<ScreenshotResult, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(EngineCmd::Screenshot { reply: reply_tx })
            .map_err(|_| "playback engine shut down".to_string())?;
        let captured = reply_rx
            .recv()
            .map_err(|_| "playback engine aborted screenshot".to_string())??;

        let width = captured.width;
        let height = captured.height;
        let clip_ok = captured.copy_to_clipboard().is_ok();

        let explicit_path = save_path
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let saved_path = if let Some(path_str) = explicit_path {
            let p = PathBuf::from(&path_str);
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("failed to create screenshot directory: {e}"))?;
                }
            }
            let saved = captured
                .save_png(&p)
                .map_err(|e| format!("failed to save PNG screenshot: {e}"))?;
            Some(saved.to_string_lossy().into_owned())
        } else {
            let dir = default_screenshot_dir(&self.app);
            let file_name_owned = self.state.read().file_name.clone();
            let stem = file_name_owned
                .as_deref()
                .and_then(|n| Path::new(n).file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("danmaku_cuda");
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let name = format!("{stem}_{ts}.png");
            match captured.save_png_in_dir(&dir, &name) {
                Ok(saved) => Some(saved.to_string_lossy().into_owned()),
                Err(err) => {
                    if !clip_ok {
                        return Err(format!("screenshot save and clipboard failed: {err}"));
                    }
                    None
                }
            }
        };

        if !clip_ok && saved_path.is_none() {
            return Err("failed to write screenshot to clipboard or disk".to_string());
        }

        Ok(ScreenshotResult {
            width,
            height,
            saved_path,
            copied_to_clipboard: clip_ok,
        })
    }

    pub fn shutdown(&self) {
        if self.shared.shutdown_started.swap(true, Ordering::AcqRel) {
            return;
        }
        self.shared.clock.pause();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .cmd_tx
            .send(EngineCmd::Shutdown { reply: reply_tx })
            .is_ok()
        {
            let _ = reply_rx.recv_timeout(Duration::from_secs(3));
        }
        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PlaybackEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn default_screenshot_dir(app: &AppHandle) -> PathBuf {
    let base = app
        .path()
        .picture_dir()
        .or_else(|_| app.path().desktop_dir())
        .unwrap_or_else(|_| cuda_types::assets_root());
    base.join("DanmakuCudaPlayer")
}

struct TelemetryTracker {
    presented_times: VecDeque<Instant>,
    nvdec_ms: f32,
    cuda_pre_ms: f32,
    rife_ms: f32,
    sr_ms: f32,
    present_ms: f32,
    frames_per_step: f32,
    rife_pairs_total: u64,
    rife_dup_skipped: u64,
    last_state_emit: Instant,
    last_tel_emit: Instant,
}

impl TelemetryTracker {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            presented_times: VecDeque::with_capacity(256),
            nvdec_ms: 0.0,
            cuda_pre_ms: 0.0,
            rife_ms: 0.0,
            sr_ms: 0.0,
            present_ms: 0.0,
            frames_per_step: 0.0,
            rife_pairs_total: 0,
            rife_dup_skipped: 0,
            last_state_emit: now,
            last_tel_emit: now,
        }
    }

    fn reset_counters(&mut self) {
        self.presented_times.clear();
        self.frames_per_step = 0.0;
        self.rife_pairs_total = 0;
        self.rife_dup_skipped = 0;
    }

    fn reset_all(&mut self) {
        self.reset_counters();
        self.nvdec_ms = 0.0;
        self.cuda_pre_ms = 0.0;
        self.rife_ms = 0.0;
        self.sr_ms = 0.0;
        self.present_ms = 0.0;
    }

    fn record_nvdec(&mut self, ms: f32) {
        self.nvdec_ms = smooth(self.nvdec_ms, ms);
    }

    fn record_step(&mut self, m: &FrameStepMetrics, enhance: EnhanceConfig) {
        self.cuda_pre_ms = smooth(self.cuda_pre_ms, m.cuda_pre_ms);
        self.rife_ms = if enhance.fi_enabled {
            smooth(self.rife_ms, m.rife_ms)
        } else {
            0.0
        };
        self.sr_ms = if enhance.uses_ai_sr() && m.sr_ms > 0.0 {
            smooth(self.sr_ms, m.sr_ms)
        } else {
            0.0
        };
        if m.frames_presented > 0 {
            self.present_ms = smooth(self.present_ms, m.present_ms / (m.frames_presented as f32));
            if enhance.fi_enabled {
                self.frames_per_step = smooth(self.frames_per_step, m.frames_presented as f32);
            } else {
                self.frames_per_step = 0.0;
            }
            self.prune_fps_window(Instant::now());
        }
        if enhance.fi_enabled {
            self.rife_pairs_total += 1;
            if m.dup_skipped {
                self.rife_dup_skipped += 1;
            }
        }
    }

    fn record_paused_redraw(&mut self, m: &FrameStepMetrics, enhance: EnhanceConfig) {
        self.cuda_pre_ms = smooth(self.cuda_pre_ms, m.cuda_pre_ms);
        self.frames_per_step = 0.0;
        if !enhance.uses_ai_sr() {
            self.sr_ms = 0.0;
        } else if m.sr_ms > 0.0 {
            self.sr_ms = smooth(self.sr_ms, m.sr_ms);
        }
        if !enhance.fi_enabled {
            self.rife_ms = 0.0;
        }
        if m.present_ms > 0.0 {
            self.present_ms = smooth(self.present_ms, m.present_ms);
        }
    }

    fn prune_fps_window(&mut self, now: Instant) {
        while let Some(&front) = self.presented_times.front() {
            if now.saturating_duration_since(front) > Duration::from_millis(1200) {
                self.presented_times.pop_front();
            } else {
                break;
            }
        }
    }

    fn current_fps(&mut self, playing: bool) -> f32 {
        if !playing {
            self.presented_times.clear();
            return 0.0;
        }
        let now = Instant::now();
        self.prune_fps_window(now);
        let n = self.presented_times.len();
        if n < 2 {
            return n as f32;
        }
        let span = self.presented_times.back().unwrap()
            .saturating_duration_since(*self.presented_times.front().unwrap())
            .as_secs_f32()
            .max(0.05);
        (n - 1) as f32 / span
    }

    fn sync_snapshot(
        &mut self,
        telemetry_lock: &RwLock<PipelineTelemetry>,
        pipeline: &GpuVideoPipeline,
        source_fps: f32,
        playing: bool,
        enhance: EnhanceConfig,
    ) -> PipelineTelemetry {
        let fps = self.current_fps(playing);
        let (vram_used_mb, vram_total_mb) = pipeline.vram_mb();
        let (out_w, out_h) = pipeline.last_output_dims();
        let dup_skip_pct = if enhance.fi_enabled && self.rife_pairs_total > 0 {
            (self.rife_dup_skipped as f32 / self.rife_pairs_total as f32) * 100.0
        } else {
            0.0
        };

        let frame_div = if playing && enhance.fi_enabled {
            self.frames_per_step.max(1.0)
        } else {
            1.0
        };

        let mut tel = telemetry_lock.write();
        tel.fps = fps;
        tel.source_fps = source_fps;
        tel.nvdec_ms = self.nvdec_ms / frame_div;
        tel.cuda_pre_ms = self.cuda_pre_ms / frame_div;
        tel.rife_ms = if enhance.fi_enabled {
            self.rife_ms / frame_div
        } else {
            0.0
        };
        tel.sr_ms = if enhance.uses_ai_sr() {
            self.sr_ms / frame_div
        } else {
            0.0
        };
        tel.present_ms = self.present_ms;
        tel.dup_skip_pct = dup_skip_pct;
        tel.vram_used_mb = vram_used_mb;
        tel.vram_total_mb = vram_total_mb;
        tel.gpu_name = pipeline.gpu_name().to_string();
        tel.active_ep = pipeline.last_active_ep().to_string();
        tel.zero_copy = true;
        tel.output_width = out_w;
        tel.output_height = out_h;
        tel.clone()
    }
}

#[inline]
fn smooth(prev: f32, sample: f32) -> f32 {
    if prev <= 0.0001 {
        sample
    } else {
        prev * 0.75 + sample * 0.25
    }
}

fn playback_thread_main(
    app: AppHandle,
    mut pipeline: GpuVideoPipeline,
    state: Arc<RwLock<PlaybackStateSnapshot>>,
    telemetry: Arc<RwLock<PipelineTelemetry>>,
    shared: Arc<SharedControls>,
    cmd_rx: mpsc::Receiver<EngineCmd>,
) {
    let mut audio_player = AudioPlayer::new_or_headless(shared.clock.clone());
    let mut media: Option<ActiveMedia> = None;
    let mut tracker = TelemetryTracker::new();
    let mut last_compare_seq = shared.compare_seq.load(Ordering::Acquire);
    let mut exit_requested = false;

    while !exit_requested {
        // 1. Drain pending commands and handle immediate state mutations.
        while let Ok(cmd) = cmd_rx.try_recv() {
            if handle_command(
                cmd,
                &app,
                &mut pipeline,
                &mut audio_player,
                &mut media,
                &state,
                &telemetry,
                &shared,
                &mut tracker,
                &mut exit_requested,
            ) {
                last_compare_seq = shared.compare_seq.load(Ordering::Acquire);
            }
            if exit_requested {
                break;
            }
        }
        if exit_requested {
            break;
        }

        // 2. Apply pending window resize coalesced from UI events.
        if let Some((rw, rh)) = shared.pending_resize.lock().take() {
            let is_paused = !shared.clock.is_playing();
            let _ = pipeline.resize_presenter(rw, rh, is_paused && media.is_some());
        }

        // 3. Apply compare slider drag immediately while paused.
        let cur_cmp_seq = shared.compare_seq.load(Ordering::Acquire);
        if cur_cmp_seq != last_compare_seq {
            last_compare_seq = cur_cmp_seq;
            if !shared.clock.is_playing() {
                if let Some(m) = media.as_ref() {
                    if let Some(frame) = m.current_frame.as_ref() {
                        let enhance = *shared.enhance.lock();
                        let compare = *shared.compare.lock();
                        if let Ok(metrics) =
                            pipeline.redraw_paused_at_fps(frame, enhance, compare, 0, m.media_info.fps as f32)
                        {
                            tracker.record_paused_redraw(&metrics, enhance);
                            let tel = tracker.sync_snapshot(
                                &telemetry,
                                &pipeline,
                                m.media_info.fps as f32,
                                false,
                                enhance,
                            );
                            let _ = app.emit(GPU_TELEMETRY_EVENT, &tel);
                            tracker.last_tel_emit = Instant::now();
                        }
                    }
                }
            }
        }

        // 4. Periodic telemetry (~2 Hz) and playback-state (~10 Hz while playing).
        let now = Instant::now();
        let is_playing = shared.clock.is_playing();
        if is_playing && now.saturating_duration_since(tracker.last_state_emit) >= Duration::from_millis(100) {
            let snap = sync_state_snapshot(&state, media.as_ref(), &shared);
            let _ = app.emit(PLAYBACK_STATE_EVENT, &snap);
            tracker.last_state_emit = now;
        }
        if now.saturating_duration_since(tracker.last_tel_emit) >= Duration::from_millis(500) {
            let src_fps = media.as_ref().map(|m| m.media_info.fps as f32).unwrap_or(0.0);
            let enhance = *shared.enhance.lock();
            let tel = tracker.sync_snapshot(&telemetry, &pipeline, src_fps, is_playing, enhance);
            let _ = app.emit(GPU_TELEMETRY_EVENT, &tel);
            tracker.last_tel_emit = now;
        }

        // 5. If paused or no media, sleep cleanly on command channel until woken.
        if !is_playing || media.is_none() {
            match cmd_rx.recv_timeout(Duration::from_millis(250)) {
                Ok(cmd) => {
                    if handle_command(
                        cmd,
                        &app,
                        &mut pipeline,
                        &mut audio_player,
                        &mut media,
                        &state,
                        &telemetry,
                        &shared,
                        &mut tracker,
                        &mut exit_requested,
                    ) {
                        last_compare_seq = shared.compare_seq.load(Ordering::Acquire);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }

        // 6. Playing: keep audio buffered and advance one video frame.
        let Some(m) = media.as_mut() else {
            continue;
        };

        m.retire_completed();
        let cur_rate = shared.clock.rate();
        pump_audio(m, &audio_player, None, cur_rate);

        let next_frame = match pump_next_video_frame(m, &mut tracker) {
            Ok(Some(f)) => f,
            Ok(None) => {
                // Reached EOF: wait until audio buffer drains AND final video frame duration completes, then pause.
                let duration_secs = (m.media_info.duration_us.max(0) as f64) / 1_000_000.0;
                let last_video_end_secs = m
                    .current_frame
                    .as_ref()
                    .map(|f| {
                        (f.pts_us.saturating_add(f.duration_us.max(0)).max(0) as f64) / 1_000_000.0
                    })
                    .unwrap_or(0.0)
                    .min(if duration_secs > 0.0 {
                        duration_secs
                    } else {
                        f64::MAX
                    });
                let pos = shared.clock.position_secs();
                let waiting_for_audio = audio_player.has_hardware_output()
                    && audio_player.buffered_secs() > 0.03
                    && pos + 0.03 < duration_secs;
                let waiting_for_video_tail = pos + 0.015 < last_video_end_secs;
                if waiting_for_audio || waiting_for_video_tail {
                    match cmd_rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(cmd) => {
                            let _ = handle_command(
                                cmd,
                                &app,
                                &mut pipeline,
                                &mut audio_player,
                                &mut media,
                                &state,
                                &telemetry,
                                &shared,
                                &mut tracker,
                                &mut exit_requested,
                            );
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    continue;
                }
                m.at_eof = true;
                audio_player.pause();
                if duration_secs > 0.0 {
                    audio_player.seek(duration_secs);
                }
                let snap = {
                    let mut st = state.write();
                    st.playing = false;
                    st.ended = true;
                    st.current_time = if duration_secs > 0.0 {
                        duration_secs
                    } else {
                        shared.clock.position_secs().max(0.0)
                    };
                    st.clone()
                };
                let _ = app.emit(PLAYBACK_STATE_EVENT, &snap);
                tracker.last_state_emit = Instant::now();
                continue;
            }
            Err(err) => {
                tracing::error!(error = %err, "Video decode error");
                audio_player.pause();
                let snap = {
                    let mut st = state.write();
                    st.playing = false;
                    st.error = Some(err);
                    st.clone()
                };
                let _ = app.emit(PLAYBACK_STATE_EVENT, &snap);
                continue;
            }
        };

        let frame_end_us = next_frame
            .pts_us
            .saturating_add(next_frame.duration_us.max(0));
        if frame_end_us > m.media_info.duration_us {
            m.media_info.duration_us = frame_end_us;
            state.write().duration = (frame_end_us as f64) / 1_000_000.0;
        }

        // Drop stale frames unconditionally (even when NVDEC yields 1 frame/pkt and decoded_queue
        // is empty) so slow AI passes / transient stalls never accumulate runaway A/V desync.
        let (next_frame, dropped_frames) = match catch_up_stale_video_frame(
            m,
            &audio_player,
            &cmd_rx,
            &shared,
            &mut tracker,
            next_frame,
        ) {
            CatchUpOutcome::Ready { frame, dropped } => (frame, dropped),
            CatchUpOutcome::Interrupted { frame, cmd } => {
                m.decoded_queue.push_front(frame);
                if handle_command(
                    cmd,
                    &app,
                    &mut pipeline,
                    &mut audio_player,
                    &mut media,
                    &state,
                    &telemetry,
                    &shared,
                    &mut tracker,
                    &mut exit_requested,
                ) {
                    last_compare_seq = shared.compare_seq.load(Ordering::Acquire);
                }
                continue;
            }
            CatchUpOutcome::Shutdown => {
                break;
            }
            CatchUpOutcome::Error(err) => {
                tracing::error!(error = %err, "Video decode catch-up error");
                audio_player.pause();
                let snap = {
                    let mut st = state.write();
                    st.playing = false;
                    st.error = Some(err);
                    st.clone()
                };
                let _ = app.emit(PLAYBACK_STATE_EVENT, &snap);
                continue;
            }
        };

        if dropped_frames > 0 {
            pipeline.reset_temporal();
        }
        if !shared.clock.is_playing() {
            m.decoded_queue.push_front(next_frame);
            continue;
        }

        let enhance = *shared.enhance.lock();
        let compare = *shared.compare.lock();
        let clock_pos_us = (shared.clock.pacing_position_secs() * 1_000_000.0) as i64;
        let rate_f64 = f64::from(shared.clock.rate()).clamp(0.25, 4.0);
        let allow_rife =
            should_allow_rife_at_pts(next_frame.pts_us, clock_pos_us, dropped_frames, rate_f64);
        let mut interrupt_cmd: Option<EngineCmd> = None;
        let src_fps = m.media_info.fps as f32;
        let frame_budget_us =
            ((next_frame.duration_us.max(16_667) as f64) / rate_f64).round() as i64;

        let fence_pair = m.take_fence_pair(&pipeline);
        if let Ok((ref start_ev, _)) = fence_pair {
            let _ = pipeline.record_stream_event(start_ev);
        }

        let before_step = tracker.presented_times.len();
        let step_res = pipeline.process_and_present_enhance_budgeted(
            &next_frame,
            enhance,
            src_fps,
            compare,
            0,
            allow_rife,
            Some(frame_budget_us),
            |target_pts_us, is_subframe, wait_until_due| {
                let action = pace_frame_or_subframe(
                    &shared,
                    &cmd_rx,
                    &mut interrupt_cmd,
                    &mut exit_requested,
                    target_pts_us,
                    is_subframe,
                    wait_until_due,
                );
                // Record each actual submission decision, not the estimates
                // before inference or a burst of identical times after the pair.
                if wait_until_due && action == PaceAction::Present {
                    tracker.presented_times.push_back(Instant::now());
                }
                action
            },
        );

        match step_res {
            Ok(metrics) => {
                tracker.presented_times.truncate(before_step + metrics.frames_presented as usize);
                if metrics.interrupted {
                    if let Ok(pair) = fence_pair {
                        m.recycle_fence_pair(pair);
                    }
                    if metrics.frames_presented > 0 {
                        m.subframe_on_screen = true;
                    }
                    m.decoded_queue.push_front(next_frame);
                } else if let Ok((start_ev, end_ev)) = fence_pair {
                    let _ = pipeline.record_stream_event(&end_ev);
                    m.subframe_on_screen = false;
                    m.retire_current_frame(next_frame, (start_ev, end_ev));
                } else {
                    let _ = pipeline.synchronize_stream();
                    m.subframe_on_screen = false;
                    m.current_frame = Some(next_frame);
                }
                if metrics.frames_presented > 0 || metrics.dup_skipped {
                    tracker.record_step(&metrics, enhance);
                    let now = Instant::now();
                    if now.saturating_duration_since(tracker.last_tel_emit)
                        >= Duration::from_millis(500)
                    {
                        let tel =
                            tracker.sync_snapshot(&telemetry, &pipeline, src_fps, true, enhance);
                        let _ = app.emit(GPU_TELEMETRY_EVENT, &tel);
                        tracker.last_tel_emit = now;
                    }
                }
            }
            Err(err) => {
                tracker.presented_times.truncate(before_step);
                if let Ok(pair) = fence_pair {
                    m.recycle_fence_pair(pair);
                }
                let _ = pipeline.synchronize_stream();
                m.subframe_on_screen = false;
                m.current_frame = Some(next_frame);
                audio_player.pause();
                tracing::error!(error = %err, "GPU pipeline step error");
                let mut st = state.write();
                st.playing = false;
                st.error = Some(err);
                let _ = app.emit(PLAYBACK_STATE_EVENT, &*st);
            }
        }

        if let Some(cmd) = interrupt_cmd.take() {
            if handle_command(
                cmd,
                &app,
                &mut pipeline,
                &mut audio_player,
                &mut media,
                &state,
                &telemetry,
                &shared,
                &mut tracker,
                &mut exit_requested,
            ) {
                last_compare_seq = shared.compare_seq.load(Ordering::Acquire);
            }
        }
    }

    let _ = pipeline.synchronize_stream();
    if let Some(mut m) = media.take() {
        m.drop_frames();
    }
    audio_player.pause();
    audio_player.flush();
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    cmd: EngineCmd,
    app: &AppHandle,
    pipeline: &mut GpuVideoPipeline,
    audio_player: &mut AudioPlayer,
    media: &mut Option<ActiveMedia>,
    state: &Arc<RwLock<PlaybackStateSnapshot>>,
    telemetry: &Arc<RwLock<PipelineTelemetry>>,
    shared: &Arc<SharedControls>,
    tracker: &mut TelemetryTracker,
    exit_requested: &mut bool,
) -> bool {
    match cmd {
        EngineCmd::Wake => false,

        EngineCmd::Open { path, reply } => {
            let res = open_media_file(
                &path,
                pipeline,
                audio_player,
                media,
                state,
                telemetry,
                shared,
                tracker,
            );
            if let Ok(ref snap) = res {
                let _ = app.emit(PLAYBACK_STATE_EVENT, snap);
                let tel = telemetry.read().clone();
                let _ = app.emit(GPU_TELEMETRY_EVENT, &tel);
                tracker.last_state_emit = Instant::now();
                tracker.last_tel_emit = Instant::now();
            } else if let Err(ref err) = res {
                let (snap, tel) = reset_closed_state(
                    pipeline,
                    audio_player,
                    media,
                    state,
                    telemetry,
                    shared,
                    tracker,
                    Some(err.clone()),
                );
                let _ = app.emit(PLAYBACK_STATE_EVENT, &snap);
                let _ = app.emit(GPU_TELEMETRY_EVENT, &tel);
                tracker.last_state_emit = Instant::now();
                tracker.last_tel_emit = Instant::now();
            }
            let _ = reply.send(res);
            true
        }

        EngineCmd::Close { reply } => {
            let (snap, tel) = reset_closed_state(
                pipeline,
                audio_player,
                media,
                state,
                telemetry,
                shared,
                tracker,
                None,
            );
            let _ = app.emit(PLAYBACK_STATE_EVENT, &snap);
            let _ = app.emit(GPU_TELEMETRY_EVENT, &tel);
            tracker.last_state_emit = Instant::now();
            tracker.last_tel_emit = Instant::now();
            let _ = reply.send(snap);
            true
        }

        EngineCmd::Play { reply } => {
            let res = handle_play_pause(
                true,
                app,
                pipeline,
                audio_player,
                media,
                state,
                telemetry,
                shared,
                tracker,
            );
            let _ = reply.send(res);
            true
        }

        EngineCmd::Pause { reply } => {
            let res = handle_play_pause(
                false,
                app,
                pipeline,
                audio_player,
                media,
                state,
                telemetry,
                shared,
                tracker,
            );
            let _ = reply.send(res);
            true
        }

        EngineCmd::TogglePlay { reply } => {
            let target = !shared.clock.is_playing();
            let res = handle_play_pause(
                target,
                app,
                pipeline,
                audio_player,
                media,
                state,
                telemetry,
                shared,
                tracker,
            );
            let _ = reply.send(res);
            true
        }

        EngineCmd::Seek { seconds, reply } => {
            let res = seek_media(
                seconds,
                pipeline,
                audio_player,
                media,
                state,
                telemetry,
                shared,
                tracker,
            );
            if let Ok(ref snap) = res {
                let _ = app.emit(PLAYBACK_STATE_EVENT, snap);
                let tel = telemetry.read().clone();
                let _ = app.emit(GPU_TELEMETRY_EVENT, &tel);
                tracker.last_state_emit = Instant::now();
                tracker.last_tel_emit = Instant::now();
            }
            let _ = reply.send(res);
            true
        }

        EngineCmd::SetEnhance { enhance, reply } => {
            let enhance = enhance.sanitized();
            let mode = enhance.to_legacy_ai_mode();
            let prev_enhance = *shared.enhance.lock();
            *shared.enhance.lock() = enhance;
            // Pause audio & master clock across blocking ONNX/TensorRT loading so WASAPI cannot
            // underrun or drift ahead of video during pipeline initialization.
            let was_playing = shared.clock.is_playing();
            audio_player.pause();
            let _ = pipeline.synchronize_stream();
            if let Some(m) = media.as_mut() {
                m.retire_completed();
            }
            if enhance != prev_enhance {
                pipeline.reset_for_enhance_change();
            } else {
                pipeline.reset_temporal();
            }
            if !enhance.fi_enabled {
                tracker.rife_ms = 0.0;
                tracker.frames_per_step = 0.0;
                tracker.rife_pairs_total = 0;
                tracker.rife_dup_skipped = 0;
            }
            if !enhance.uses_ai_sr() {
                tracker.sr_ms = 0.0;
            }
            let frame_dims = media
                .as_ref()
                .and_then(|m| m.current_frame.as_ref())
                .map(|f| (f.width, f.height));
            pipeline.ensure_enhance_ready_for_frame(enhance, frame_dims);
            if !was_playing {
                if let Some(m) = media.as_mut() {
                    m.subframe_on_screen = false;
                    if let Some(frame) = m.current_frame.as_ref() {
                        let compare = *shared.compare.lock();
                        if let Ok(metrics) =
                            pipeline.redraw_paused_at_fps(frame, enhance, compare, 0, m.media_info.fps as f32)
                        {
                            tracker.record_paused_redraw(&metrics, enhance);
                        }
                    }
                }
            }
            if was_playing && media.as_ref().is_some_and(|m| !m.at_eof) {
                audio_player.play();
            }
            let snap = {
                let mut st = state.write();
                st.enhance = enhance;
                st.ai_mode = mode;
                st.playing = shared.clock.is_playing();
                st.error = None;
                sync_snapshot_time(&mut st, &shared.clock);
                st.clone()
            };
            let src_fps = media.as_ref().map(|m| m.media_info.fps as f32).unwrap_or(0.0);
            let tel = tracker.sync_snapshot(
                telemetry,
                pipeline,
                src_fps,
                shared.clock.is_playing(),
                enhance,
            );
            let _ = app.emit(PLAYBACK_STATE_EVENT, &snap);
            let _ = app.emit(GPU_TELEMETRY_EVENT, &tel);
            tracker.last_tel_emit = Instant::now();
            let _ = reply.send(Ok(snap));
            true
        }

        EngineCmd::Screenshot { reply } => {
            let _ = pipeline.synchronize_stream();
            let enhance = *shared.enhance.lock();
            let compare = *shared.compare.lock();
            let frame_ref = media.as_ref().and_then(|m| m.current_frame.as_deref());
            let res = if frame_ref.is_some() {
                pipeline.capture_clean_screenshot(frame_ref, enhance, compare)
            } else {
                Err("no active video frame".to_string())
            };
            let _ = reply.send(res);
            false
        }

        EngineCmd::CaptureRgba {
            want_original,
            reply,
        } => {
            let _ = pipeline.synchronize_stream();
            let enhance = *shared.enhance.lock();
            let compare = *shared.compare.lock();
            let frame_ref = media.as_ref().and_then(|m| m.current_frame.as_deref());
            let _ = reply.send(pipeline.capture_frame_rgba_clean(
                want_original,
                frame_ref,
                enhance,
                compare,
            ));
            false
        }

        EngineCmd::CaptureRgbaIpc {
            want_original,
            reply,
        } => {
            let _ = pipeline.synchronize_stream();
            let enhance = *shared.enhance.lock();
            let compare = *shared.compare.lock();
            let frame_ref = media.as_ref().and_then(|m| m.current_frame.as_deref());
            let _ = reply.send(pipeline.capture_frame_rgba_ipc_clean(
                want_original,
                frame_ref,
                enhance,
                compare,
            ));
            false
        }

        EngineCmd::Shutdown { reply } => {
            *exit_requested = true;
            let _ = reply.send(());
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn reset_closed_state(
    pipeline: &mut GpuVideoPipeline,
    audio_player: &AudioPlayer,
    media_slot: &mut Option<ActiveMedia>,
    state: &Arc<RwLock<PlaybackStateSnapshot>>,
    telemetry: &Arc<RwLock<PipelineTelemetry>>,
    shared: &Arc<SharedControls>,
    tracker: &mut TelemetryTracker,
    err: Option<String>,
) -> (PlaybackStateSnapshot, PipelineTelemetry) {
    let _ = pipeline.synchronize_stream();
    if let Some(mut old) = media_slot.take() {
        old.drop_frames();
    }
    audio_player.pause();
    audio_player.seek(0.0);
    pipeline.reset_temporal();
    pipeline.release_all_enhance_sessions();
    pipeline.clear_black();
    tracker.reset_all();
    let enhance = *shared.enhance.lock();
    let snap = {
        let mut st = state.write();
        st.playing = false;
        st.ended = false;
        st.current_time = 0.0;
        st.duration = 0.0;
        st.video_width = 0;
        st.video_height = 0;
        st.is_hdr = false;
        st.hdr_transfer = None;
        st.file_path = None;
        st.file_name = None;
        st.error = err;
        st.clone()
    };
    let tel = tracker.sync_snapshot(telemetry, pipeline, 0.0, false, enhance);
    (snap, tel)
}

#[allow(clippy::too_many_arguments)]
fn open_media_file(
    path: &str,
    pipeline: &mut GpuVideoPipeline,
    audio_player: &mut AudioPlayer,
    media_slot: &mut Option<ActiveMedia>,
    state: &Arc<RwLock<PlaybackStateSnapshot>>,
    telemetry: &Arc<RwLock<PipelineTelemetry>>,
    shared: &Arc<SharedControls>,
    tracker: &mut TelemetryTracker,
) -> Result<PlaybackStateSnapshot, String> {
    let _ = pipeline.synchronize_stream();
    if let Some(mut old) = media_slot.take() {
        old.drop_frames();
    }
    audio_player.pause();
    audio_player.ensure_output_stream();
    audio_player.seek(0.0);
    pipeline.reset_temporal();
    pipeline.release_frame_buffers();
    tracker.reset_all();

    let p = Path::new(path);
    let demuxer = Demuxer::open(p).map_err(|e| format!("failed to open media `{path}`: {e}"))?;
    let info = demuxer.info().clone();

    let default_dur_us = if info.fps > 1.0 {
        (1_000_000.0 / info.fps).round() as i64
    } else {
        41_667
    };
    let mut cfg = NvdecConfig::new(info.codec);
    cfg.cuda_context = Some(pipeline.cuda_context().handle());
    cfg.color_override = info.video.has_explicit_color.then_some(info.color);
    cfg.default_duration_us = default_dur_us;

    let decoder = NvdecDecoder::new(cfg).map_err(|e| format!("NVDEC init failed: {e}"))?;
    let audio_decoder = match info.audio.as_ref() {
        Some(a) => match AudioPacketDecoder::new(a) {
            Ok(dec) => Some(dec),
            Err(err) => {
                tracing::warn!(error = %err, "Audio decoder unavailable; playing video only");
                None
            }
        },
        None => None,
    };

    let mut active = ActiveMedia::open_parts(demuxer, decoder, audio_decoder)?;

    // Skip negative MP4 `elst` pre-roll frames at stream start (matching `seek_media(0.0)`).
    let mut first_frame = pump_next_video_frame(&mut active, tracker)?;
    while let Some(ref f) = first_frame {
        let half_dur = f.duration_us.max(1) / 2;
        if f.pts_us.saturating_add(half_dur) >= 0 {
            break;
        }
        match pump_next_video_frame(&mut active, tracker)? {
            Some(next_f) => first_frame = Some(next_f),
            None => break,
        }
    }
    let start_trim_us = first_frame.as_ref().map_or(0, |f| f.pts_us).max(0);
    if active.media_info.duration_us > 0 && start_trim_us >= active.media_info.duration_us {
        active.media_info.duration_us = active.media_info.duration_us.saturating_add(start_trim_us);
    }
    let start_secs = (start_trim_us as f64) / 1_000_000.0;
    if start_trim_us > 0 {
        audio_player.seek(start_secs);
    }
    pump_audio(
        &mut active,
        audio_player,
        Some(start_trim_us),
        shared.clock.rate(),
    );

    let enhance = *shared.enhance.lock();
    let mode = enhance.to_legacy_ai_mode();
    let compare = *shared.compare.lock();
    pipeline.ensure_enhance_ready_for_frame(enhance, Some((info.width, info.height)));

    if let Some(frame) = first_frame {
        let metrics = pipeline.process_and_present_enhance(
            &frame,
            enhance,
            info.fps as f32,
            compare,
            0,
            false,
            |_| true,
        )?;
        let _ = pipeline.synchronize_stream();
        tracker.record_paused_redraw(&metrics, enhance);
        active.current_frame = Some(frame);
        active.current_frame_fence = None;
    } else {
        pipeline.clear_black();
    }

    let duration = (active.media_info.duration_us.max(0) as f64) / 1_000_000.0;
    let initial_time = if duration > 0.0 {
        start_secs.clamp(0.0, duration)
    } else {
        start_secs.max(0.0)
    };
    let file_name = p
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string);

    // Start clock only once both opening audio queue and frame 0 are ready; never call seek()
    // after pump_audio() because bumping clock epoch would flush the pre-buffered opening audio.
    audio_player.play();

    let frame_color = active.current_frame.as_ref().map_or(info.color, |f| f.color);
    let is_hdr = frame_color.is_hdr();
    let hdr_transfer = frame_color.hdr_transfer().map(str::to_string);

    *media_slot = Some(active);

    let snap = {
        let mut st = state.write();
        st.playing = true;
        st.ended = false;
        st.current_time = initial_time;
        st.duration = duration;
        st.volume = shared.clock.volume();
        st.muted = shared.clock.is_muted();
        st.rate = shared.clock.rate();
        st.video_width = info.width;
        st.video_height = info.height;
        st.is_hdr = is_hdr;
        st.hdr_transfer = hdr_transfer;
        st.file_path = Some(path.to_string());
        st.file_name = file_name;
        st.ai_mode = mode;
        st.enhance = enhance;
        st.compare = compare;
        st.error = None;
        st.clone()
    };

    let _ = tracker.sync_snapshot(telemetry, pipeline, info.fps as f32, true, enhance);
    Ok(snap)
}

#[allow(clippy::too_many_arguments)]
fn handle_play_pause(
    target_play: bool,
    app: &AppHandle,
    pipeline: &mut GpuVideoPipeline,
    audio_player: &mut AudioPlayer,
    media_slot: &mut Option<ActiveMedia>,
    state: &Arc<RwLock<PlaybackStateSnapshot>>,
    telemetry: &Arc<RwLock<PipelineTelemetry>>,
    shared: &Arc<SharedControls>,
    tracker: &mut TelemetryTracker,
) -> Result<PlaybackStateSnapshot, String> {
    if media_slot.is_none() {
        let snap = state.read().clone();
        return Ok(snap);
    }

    if target_play {
        audio_player.ensure_output_stream();
        let at_eof = media_slot.as_ref().is_some_and(|m| m.at_eof);
        if at_eof {
            seek_media(
                0.0,
                pipeline,
                audio_player,
                media_slot,
                state,
                telemetry,
                shared,
                tracker,
            )?;
        }
        state.write().error = None;
        audio_player.play();
    } else {
        audio_player.pause();
        if let Some(m) = media_slot.as_mut() {
            if m.subframe_on_screen {
                m.subframe_on_screen = false;
                if let Some(frame) = m.current_frame.as_ref() {
                    let enhance = *shared.enhance.lock();
                    let compare = *shared.compare.lock();
                    let _ = pipeline.redraw_paused_at_fps(frame, enhance, compare, 0, m.media_info.fps as f32);
                }
            }
        }
    }

    let snap = sync_state_snapshot(state, media_slot.as_ref(), shared);
    let _ = app.emit(PLAYBACK_STATE_EVENT, &snap);
    tracker.last_state_emit = Instant::now();
    Ok(snap)
}

#[allow(clippy::too_many_arguments)]
fn seek_media(
    seconds: f64,
    pipeline: &mut GpuVideoPipeline,
    audio_player: &AudioPlayer,
    media_slot: &mut Option<ActiveMedia>,
    state: &Arc<RwLock<PlaybackStateSnapshot>>,
    telemetry: &Arc<RwLock<PipelineTelemetry>>,
    shared: &Arc<SharedControls>,
    tracker: &mut TelemetryTracker,
) -> Result<PlaybackStateSnapshot, String> {
    let Some(m) = media_slot.as_mut() else {
        return Ok(state.read().clone());
    };

    let duration = (m.media_info.duration_us.max(0) as f64) / 1_000_000.0;
    let clamped_secs = if seconds.is_finite() {
        if duration > 0.0 {
            seconds.clamp(0.0, duration)
        } else {
            seconds.max(0.0)
        }
    } else {
        0.0
    };
    let target_us = (clamped_secs * 1_000_000.0).round() as i64;
    let was_playing = shared.clock.is_playing();
    // Freeze clock & audio while decoding keyframe GOP and presenting the landed frame.
    audio_player.pause();

    let _ = pipeline.synchronize_stream();
    m.drop_frames();
    pipeline.reset_temporal();
    tracker.reset_counters();

    let seek_res = m.decode_worker.seek(target_us)?;
    m.video_eof = seek_res.video_eof;
    m.audio_eof = m.audio_decoder.is_none();
    m.at_eof = false;
    m.subframe_on_screen = false;
    if seek_res.nvdec_ms > 0.0 {
        tracker.record_nvdec(seek_res.nvdec_ms);
    }

    let enhance = *shared.enhance.lock();
    let compare = *shared.compare.lock();
    let src_fps = m.media_info.fps as f32;

    let (landed_secs, sync_target_us) = if let Some(frame) = seek_res.chosen {
        let frame_end_us = frame.pts_us.saturating_add(frame.duration_us.max(0));
        if frame_end_us > m.media_info.duration_us {
            m.media_info.duration_us = frame_end_us;
            state.write().duration = (frame_end_us as f64) / 1_000_000.0;
        }
        let pts_us = frame.pts_us.max(0);
        let frame_secs = (pts_us as f64) / 1_000_000.0;
        let metrics = pipeline.process_and_present_enhance(
            &frame,
            enhance,
            src_fps,
            compare,
            0,
            false,
            |_| true,
        )?;
        let _ = pipeline.synchronize_stream();
        tracker.record_paused_redraw(&metrics, enhance);
        m.current_frame = Some(frame);
        m.current_frame_fence = None;
        (frame_secs, pts_us)
    } else {
        m.at_eof = true;
        pipeline.clear_black();
        let fallback_us = seek_res.landed_us.max(target_us).max(0);
        ((fallback_us as f64) / 1_000_000.0, fallback_us)
    };

    let eff_duration = (m.media_info.duration_us.max(0) as f64) / 1_000_000.0;
    if !was_playing && eff_duration > 0.0 && clamped_secs >= eff_duration - 1e-4 && m.video_eof {
        m.at_eof = true;
        audio_player.seek(eff_duration);
        if let Some(adec) = m.audio_decoder.as_mut() {
            adec.reset();
        }
    } else {
        // Align audio clock & buffered samples cleanly to the exact landed video timestamp.
        audio_player.seek(landed_secs);
        let cur_rate = shared.clock.rate();
        if let Some(adec) = m.audio_decoder.as_mut() {
            adec.reset();
            pump_audio(m, audio_player, Some(sync_target_us), cur_rate);
        }
    }

    if was_playing && !m.at_eof {
        audio_player.play();
    }

    state.write().error = None;
    let snap = sync_state_snapshot(state, Some(m), shared);
    let _ = tracker.sync_snapshot(
        telemetry,
        pipeline,
        src_fps,
        shared.clock.is_playing(),
        enhance,
    );
    Ok(snap)
}

fn sync_state_snapshot(
    state: &Arc<RwLock<PlaybackStateSnapshot>>,
    media: Option<&ActiveMedia>,
    shared: &Arc<SharedControls>,
) -> PlaybackStateSnapshot {
    let mut st = state.write();
    st.playing = shared.clock.is_playing();
    st.ended = media.is_some_and(|m| m.at_eof);
    st.volume = shared.clock.volume();
    st.muted = shared.clock.is_muted();
    st.rate = shared.clock.rate();
    let enhance = *shared.enhance.lock();
    st.enhance = enhance;
    st.ai_mode = enhance.to_legacy_ai_mode();
    st.compare = *shared.compare.lock();
    if media.is_some() {
        sync_snapshot_time(&mut st, &shared.clock);
    } else {
        st.current_time = 0.0;
    }
    st.clone()
}

#[inline]
fn compute_catchup_trigger_us(frame_dur_us: i64, rate: f64) -> i64 {
    let dur = frame_dur_us.max(16_667);
    let wall_scaled = (60_000.0 * rate.clamp(0.25, 4.0)) as i64;
    wall_scaled.max((dur * 3) / 2)
}

#[inline]
fn should_allow_rife_at_pts(
    frame_pts_us: i64,
    clock_us: i64,
    dropped_frames: u32,
    rate: f64,
) -> bool {
    dropped_frames == 0
        && frame_pts_us + ((20_000.0 * rate.clamp(0.25, 4.0)) as i64) >= clock_us
}

enum CatchUpOutcome {
    Ready { frame: GpuFrame, dropped: u32 },
    Interrupted { frame: GpuFrame, cmd: EngineCmd },
    Shutdown,
    Error(String),
}

fn catch_up_stale_video_frame(
    media: &mut ActiveMedia,
    audio_player: &AudioPlayer,
    cmd_rx: &mpsc::Receiver<EngineCmd>,
    shared: &SharedControls,
    tracker: &mut TelemetryTracker,
    initial: GpuFrame,
) -> CatchUpOutcome {
    let rate = f64::from(shared.clock.rate()).clamp(0.25, 4.0);
    let initial_clock_us = (shared.clock.pacing_position_secs() * 1_000_000.0) as i64;
    let trigger_us = compute_catchup_trigger_us(initial.duration_us, rate);
    if initial.pts_us + trigger_us >= initial_clock_us || media.video_eof {
        return CatchUpOutcome::Ready {
            frame: initial,
            dropped: 0,
        };
    }

    let mut candidate = initial;
    let mut dropped = 0u32;
    let mut now_clock_us = initial_clock_us;

    loop {
        if media.video_eof || !shared.clock.is_playing() {
            break;
        }
        let step_dur = candidate.duration_us.max(16_667);
        if candidate.pts_us + (step_dur / 2) >= now_clock_us {
            break;
        }
        let cur_rate = shared.clock.rate();
        pump_audio(media, audio_player, None, cur_rate);

        match cmd_rx.try_recv() {
            Ok(EngineCmd::Wake) => {}
            Ok(cmd) => {
                return CatchUpOutcome::Interrupted {
                    frame: candidate,
                    cmd,
                };
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => return CatchUpOutcome::Shutdown,
        }

        match pump_next_video_frame(media, tracker) {
            Ok(Some(newer)) => {
                candidate = newer;
                dropped += 1;
                now_clock_us = (shared.clock.pacing_position_secs() * 1_000_000.0) as i64;
            }
            Ok(None) => break,
            Err(err) => return CatchUpOutcome::Error(err),
        }
    }

    CatchUpOutcome::Ready {
        frame: candidate,
        dropped,
    }
}

fn pace_frame_or_subframe(
    shared: &SharedControls,
    cmd_rx: &mpsc::Receiver<EngineCmd>,
    interrupt_cmd: &mut Option<EngineCmd>,
    exit_requested: &mut bool,
    target_pts_us: i64,
    is_subframe: bool,
    wait_until_due: bool,
) -> PaceAction {
    let target_secs = (target_pts_us.max(0) as f64) / 1_000_000.0;
    loop {
        if !shared.clock.is_playing() {
            return PaceAction::Interrupt;
        }
        loop {
            match cmd_rx.try_recv() {
                Ok(EngineCmd::Wake) => continue,
                Ok(cmd) => {
                    *interrupt_cmd = Some(cmd);
                    return PaceAction::Interrupt;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    *exit_requested = true;
                    return PaceAction::Interrupt;
                }
            }
        }
        let rate = f64::from(shared.clock.rate()).clamp(0.25, 4.0);
        let remaining = (target_secs - shared.clock.pacing_position_secs()) / rate;
        if is_subframe && remaining < -0.012 {
            return PaceAction::SkipSubframe;
        }
        if !wait_until_due || remaining <= 0.00025 {
            return PaceAction::Present;
        }
        // On Windows mpsc timeouts can overshoot by a scheduler tick (15.6 ms),
        // longer than a whole 96/120/144 Hz frame. Rust's Windows sleep uses a
        // high-resolution waitable timer. Recheck commands and the audio clock
        // every 4 ms, without spinning or changing the system timer resolution.
        std::thread::sleep(Duration::from_secs_f64((remaining - 0.00020).min(0.004)));
    }
}

fn pump_audio(
    media: &mut ActiveMedia,
    audio_player: &AudioPlayer,
    mut trim_before_us: Option<i64>,
    rate: f32,
) {
    if media.audio_eof {
        return;
    }
    let Some(adec) = media.audio_decoder.as_mut() else {
        media.audio_eof = true;
        return;
    };
    if !audio_player.has_hardware_output() && trim_before_us.is_none() {
        // Headless or disconnected audio endpoint during ongoing playback: drain demuxed audio
        // packets without software-decoding or buffering beyond initial prefill so MKV interleaved
        // queues never accumulate in RAM.
        while let Ok(Some(_)) = media.decode_worker.pop_audio_packet(false) {}
        if media.decode_worker.is_audio_eof() {
            media.audio_eof = true;
        }
        return;
    }
    let rate64 = f64::from(rate).clamp(0.25, 4.0);
    let target_buf_secs = (0.90 * rate64).clamp(0.60, 3.60);
    let hw_playing_underrun_guard =
        trim_before_us.is_none() && audio_player.has_hardware_output() && audio_player.clock().is_playing();
    let wait_for_prefill = trim_before_us.is_some();

    while audio_player.buffered_secs() < target_buf_secs {
        match media.decode_worker.pop_audio_packet(wait_for_prefill) {
            Ok(Some(pkt)) => {
                if let Some(min_us) = trim_before_us {
                    let pkt_end_us = pkt.pts_us.saturating_add(pkt.duration_us.max(100_000));
                    if pkt_end_us < min_us.saturating_sub(80_000) {
                        continue;
                    }
                }
                match adec.decode_packet(&pkt) {
                Ok(Some(chunk)) => {
                    let min_pts_us = if let Some(min_us) = trim_before_us {
                        min_us
                    } else if hw_playing_underrun_guard && audio_player.buffered_secs() <= 0.001 {
                        let clock_us =
                            (audio_player.clock().pacing_position_secs() * 1_000_000.0) as i64;
                        let catchup_slack = (150_000.0 * rate64) as i64;
                        if chunk.end_pts_us() + catchup_slack < clock_us {
                            clock_us.saturating_sub(40_000)
                        } else {
                            chunk.pts_us
                        }
                    } else {
                        chunk.pts_us
                    };
                    if let Some(trimmed) = chunk.trim_before_pts(min_pts_us) {
                        audio_player.push_decoded(trimmed);
                        trim_before_us = None;
                    }
                }
                Ok(None) => {}
                    Err(err) => {
                        tracing::debug!(error = %err, "Audio packet decode error");
                    }
                }
            }
            Ok(None) => {
                if media.decode_worker.is_audio_eof() {
                    media.audio_eof = true;
                }
                break;
            }
            Err(err) => {
                tracing::warn!(error = %err, "Audio demux error");
                media.audio_eof = true;
                break;
            }
        }
    }
}

fn pump_next_video_frame(
    media: &mut ActiveMedia,
    tracker: &mut TelemetryTracker,
) -> Result<Option<GpuFrame>, String> {
    if let Some(frame) = media.decoded_queue.pop_front() {
        return Ok(Some(frame));
    }
    if media.video_eof {
        return Ok(None);
    }
    match media.decode_worker.pop_video_frame()? {
        Some((frame, nvdec_ms)) => {
            if nvdec_ms > 0.0 {
                tracker.record_nvdec(nvdec_ms);
            }
            Ok(Some(frame))
        }
        None => {
            media.video_eof = true;
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_shared() -> (Arc<SharedControls>, mpsc::Sender<EngineCmd>, mpsc::Receiver<EngineCmd>) {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let shared = Arc::new(SharedControls::new(true));
        (shared, cmd_tx, cmd_rx)
    }

    #[test]
    fn catchup_trigger_and_rife_allowance_scale_with_rate() {
        // 23.976fps frame duration (41.7ms) at 1x -> 62.5ms trigger
        assert_eq!(compute_catchup_trigger_us(41_708, 1.0), 62_562);
        // At 2x speed, trigger scales cleanly (~120ms media = 60ms wall)
        assert_eq!(compute_catchup_trigger_us(41_708, 2.0), 120_000);
        // High fps 60fps (16.7ms) respects 60ms wall floor
        assert_eq!(compute_catchup_trigger_us(16_667, 1.0), 60_000);

        // Never allow RIFE if frames had to be dropped to catch up
        assert!(!should_allow_rife_at_pts(1_000_000, 1_000_000, 1, 1.0));
        // Disallow RIFE when frame is >20ms behind clock, allow when near/ahead
        assert!(!should_allow_rife_at_pts(970_000, 1_000_000, 0, 1.0));
        assert!(should_allow_rife_at_pts(990_000, 1_000_000, 0, 1.0));
    }

    #[test]
    fn pacer_skips_stale_rife_subframes_before_heavy_sr() {
        let (shared, _cmd_tx, cmd_rx) = make_test_shared();
        shared.clock.seek(1.0);
        shared.clock.play();
        let mut interrupt_cmd = None;
        let mut exit_requested = false;

        // Subframe 30ms in the past (>12ms threshold) -> SkipSubframe non-blockingly!
        let act = pace_frame_or_subframe(
            &shared,
            &cmd_rx,
            &mut interrupt_cmd,
            &mut exit_requested,
            970_000,
            true,
            false,
        );
        assert_eq!(act, PaceAction::SkipSubframe);
        assert!(interrupt_cmd.is_none());

        // Source frame at same lag returns Present (never SkipSubframe) so catch-up handles source rate.
        let src_act = pace_frame_or_subframe(
            &shared,
            &cmd_rx,
            &mut interrupt_cmd,
            &mut exit_requested,
            970_000,
            false,
            true,
        );
        assert_eq!(src_act, PaceAction::Present);
    }

    #[test]
    fn slow_gpu_catchup_keeps_video_locked_to_clock() {
        let test_mp4 = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../player/e2e/fixtures/test.mp4");
        if !test_mp4.is_file() {
            return;
        }
        let Ok(ctx) = CudaContext::retain_primary(0) else {
            return;
        };
        let demuxer = Demuxer::open(&test_mp4).expect("open test.mp4");
        let info = demuxer.info().clone();
        let mut cfg = NvdecConfig::new(info.codec);
        cfg.cuda_context = Some(ctx.handle());
        cfg.color_override = Some(info.color);
        cfg.default_duration_us = (1_000_000.0 / info.fps.max(1.0)).round() as i64;
        let Ok(decoder) = NvdecDecoder::new(cfg) else {
            return;
        };
        let audio_decoder = info
            .audio
            .as_ref()
            .and_then(|a| AudioPacketDecoder::new(a).ok());

        let (shared, _cmd_tx, cmd_rx) = make_test_shared();
        shared.clock.set_muted(true);
        let audio_player = AudioPlayer::new_or_headless(shared.clock.clone());
        let mut active = ActiveMedia::open_parts(demuxer, decoder, audio_decoder)
            .expect("spawn decode worker");
        let mut tracker = TelemetryTracker::new();

        audio_player.seek(0.0);
        pump_audio(&mut active, &audio_player, Some(0), 1.0);
        assert!(audio_player.buffered_secs() >= 0.55);
        audio_player.play();

        let mut total_dropped = 0u32;
        let mut last_delta_us = 0i64;
        for _step in 0..8 {
            // Simulate heavy ~120ms TensorRT SR pass per displayed frame (~8fps output on 30fps clip).
            std::thread::sleep(Duration::from_millis(120));
            let Some(frame) = pump_next_video_frame(&mut active, &mut tracker).expect("next frame")
            else {
                break;
            };
            let outcome = catch_up_stale_video_frame(
                &mut active,
                &audio_player,
                &cmd_rx,
                &shared,
                &mut tracker,
                frame,
            );
            let CatchUpOutcome::Ready { frame, dropped } = outcome else {
                panic!("unexpected catchup outcome");
            };
            total_dropped += dropped;
            let clock_us = (shared.clock.pacing_position_secs() * 1_000_000.0) as i64;
            last_delta_us = (clock_us - frame.pts_us).abs();
            active.current_frame = Some(frame);
        }

        // Across 8 x 120ms = ~960ms of slow GPU frames, stale frames MUST be skipped even when
        // NVDEC decoded_queue is empty, keeping final A/V delta <= 50ms (1-2 frames).
        assert!(total_dropped >= 15, "total_dropped={total_dropped}");
        assert!(
            last_delta_us <= 60_000,
            "A/V drifted too far under slow GPU load: {last_delta_us}us"
        );
    }

    #[test]
    fn telemetry_tracker_paused_redraw_and_reset_all() {
        let mut tracker = TelemetryTracker::new();
        let mut enhance_fi_sr = EnhanceConfig::default();
        enhance_fi_sr.sr_enabled = true;
        enhance_fi_sr.sr_quality = cuda_types::SrQuality::Quality;
        enhance_fi_sr.fi_enabled = true;

        tracker.record_step(
            &FrameStepMetrics {
                cuda_pre_ms: 1.5,
                rife_ms: 4.0,
                sr_ms: 6.0,
                present_ms: 0.8,
                total_gpu_ms: 12.3,
                output_width: 1920,
                output_height: 1080,
                active_ep: "TensorRT FP16 · 2× FI".into(),
                frames_presented: 2,
                dup_skipped: true,
                scene_cut_bypassed: false,
                interrupted: false,
            },
            enhance_fi_sr,
        );
        assert_eq!(tracker.rife_pairs_total, 1);
        assert_eq!(tracker.rife_dup_skipped, 1);

        // Paused compare drag returns sr_ms == 0.0 (cache hit) and must preserve sr_ms / rife_ms / rife_pairs_total.
        tracker.record_paused_redraw(
            &FrameStepMetrics {
                cuda_pre_ms: 0.9,
                rife_ms: 0.0,
                sr_ms: 0.0,
                present_ms: 0.5,
                total_gpu_ms: 1.4,
                output_width: 1920,
                output_height: 1080,
                active_ep: "TensorRT FP16".into(),
                frames_presented: 1,
                dup_skipped: false,
                scene_cut_bypassed: false,
                interrupted: false,
            },
            enhance_fi_sr,
        );
        assert_eq!(tracker.rife_pairs_total, 1);
        assert!((tracker.rife_ms - 4.0).abs() < 1e-5);
        assert!((tracker.sr_ms - 6.0).abs() < 1e-5);

        tracker.reset_all();
        assert_eq!(tracker.cuda_pre_ms, 0.0);
        assert_eq!(tracker.rife_ms, 0.0);
        assert_eq!(tracker.sr_ms, 0.0);
        assert_eq!(tracker.present_ms, 0.0);
        assert_eq!(tracker.nvdec_ms, 0.0);
        assert_eq!(tracker.rife_pairs_total, 0);
        assert_eq!(tracker.rife_dup_skipped, 0);
    }

    #[test]
    fn sync_snapshot_time_clamps_eof_and_cleared_state() {
        let clock = MasterClock::new();
        clock.seek(15.0);
        let mut snap = PlaybackStateSnapshot::default();
        sync_snapshot_time(&mut snap, &clock);
        assert_eq!(snap.current_time, 0.0);

        snap.file_path = Some("clip.mp4".into());
        snap.duration = 10.0;
        snap.ended = true;
        sync_snapshot_time(&mut snap, &clock);
        assert_eq!(snap.current_time, 10.0);

        snap.ended = false;
        clock.seek(3.5);
        sync_snapshot_time(&mut snap, &clock);
        assert!((snap.current_time - 3.5).abs() < 0.05);
    }

    #[test]
    fn open_switch_close_and_error_clear_state() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../player/e2e/fixtures");
        let test_mp4 = fixtures.join("test.mp4");
        if !test_mp4.is_file() {
            return;
        }
        let Ok(mut pipeline) = GpuVideoPipeline::new_offscreen(1280, 720) else {
            return;
        };

        let (shared, _cmd_tx, _cmd_rx) = make_test_shared();
        shared.clock.set_muted(true);
        let mut audio_player = AudioPlayer::new_or_headless(shared.clock.clone());
        let mut media: Option<ActiveMedia> = None;
        let state = Arc::new(RwLock::new(PlaybackStateSnapshot::default()));
        let telemetry = Arc::new(RwLock::new(PipelineTelemetry::default()));
        let mut tracker = TelemetryTracker::new();

        // 1. Open test.mp4 (SDR NV12).
        let snap1 = open_media_file(
            &test_mp4.to_string_lossy(),
            &mut pipeline,
            &mut audio_player,
            &mut media,
            &state,
            &telemetry,
            &shared,
            &mut tracker,
        )
        .expect("open test.mp4");
        assert!(snap1.file_path.is_some());
        assert!(!snap1.is_hdr);
        assert!(snap1.hdr_transfer.is_none());
        assert!(media.as_ref().and_then(|m| m.current_frame.as_ref()).is_some());

        // 2. Switch to hdr10_test.mp4 if available (HDR10 P016) -> is_hdr flips cleanly.
        let hdr_mp4 = fixtures.join("hdr10_test.mp4");
        if hdr_mp4.is_file() {
            let snap_hdr = open_media_file(
                &hdr_mp4.to_string_lossy(),
                &mut pipeline,
                &mut audio_player,
                &mut media,
                &state,
                &telemetry,
                &shared,
                &mut tracker,
            )
            .expect("open hdr10_test.mp4");
            assert!(snap_hdr.is_hdr);
            assert_eq!(snap_hdr.hdr_transfer.as_deref(), Some("pq"));
        }

        // 3. Switch to missing path -> error must clear stale media, HDR flag, dimensions, and telemetry.
        let missing_err = open_media_file(
            r"Z:\__does_not_exist__\bad.mkv",
            &mut pipeline,
            &mut audio_player,
            &mut media,
            &state,
            &telemetry,
            &shared,
            &mut tracker,
        )
        .expect_err("missing media should fail");
        let (err_snap, err_tel) = reset_closed_state(
            &mut pipeline,
            &audio_player,
            &mut media,
            &state,
            &telemetry,
            &shared,
            &mut tracker,
            Some(missing_err),
        );
        assert!(media.is_none());
        assert!(err_snap.file_path.is_none());
        assert!(!err_snap.is_hdr);
        assert!(err_snap.hdr_transfer.is_none());
        assert_eq!(err_snap.video_width, 0);
        assert_eq!(err_snap.video_height, 0);
        assert!(err_snap.error.is_some());
        assert_eq!(pipeline.last_output_dims(), (0, 0));
        assert_eq!(err_tel.cuda_pre_ms, 0.0);

        // 4. Re-open test.mp4, seek right to duration (must retain a valid frame via retry) & back to 0.0, then close.
        let snap_reopen = open_media_file(
            &test_mp4.to_string_lossy(),
            &mut pipeline,
            &mut audio_player,
            &mut media,
            &state,
            &telemetry,
            &shared,
            &mut tracker,
        )
        .expect("reopen test.mp4");
        audio_player.pause();
        let seek_end = seek_media(
            snap_reopen.duration,
            &mut pipeline,
            &audio_player,
            &mut media,
            &state,
            &telemetry,
            &shared,
            &mut tracker,
        )
        .expect("seek to duration");
        assert!(!seek_end.playing);
        assert!(seek_end.ended);
        assert!(media.as_ref().and_then(|m| m.current_frame.as_ref()).is_some());

        let seek_zero = seek_media(
            0.0,
            &mut pipeline,
            &audio_player,
            &mut media,
            &state,
            &telemetry,
            &shared,
            &mut tracker,
        )
        .expect("seek back to 0");
        assert!(!seek_zero.ended);
        assert!(media.as_ref().and_then(|m| m.current_frame.as_ref()).is_some());

        let (closed_snap, _) = reset_closed_state(
            &mut pipeline,
            &audio_player,
            &mut media,
            &state,
            &telemetry,
            &shared,
            &mut tracker,
            None,
        );
        assert!(closed_snap.file_path.is_none());
        assert!(closed_snap.error.is_none());
        assert!(media.is_none());
    }

    #[test]
    fn async_decode_worker_prefetch_seek_and_eof() {
        let test_mp4 = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../player/e2e/fixtures/test.mp4");
        if !test_mp4.is_file() {
            return;
        }
        let Ok(ctx) = CudaContext::retain_primary(0) else {
            return;
        };
        let demuxer = Demuxer::open(&test_mp4).expect("open test.mp4");
        let info = demuxer.info().clone();
        let mut cfg = NvdecConfig::new(info.codec);
        cfg.cuda_context = Some(ctx.handle());
        cfg.color_override = Some(info.color);
        cfg.default_duration_us = (1_000_000.0 / info.fps.max(1.0)).round() as i64;
        let Ok(decoder) = NvdecDecoder::new(cfg) else {
            return;
        };
        let worker = DecodeWorker::spawn(demuxer, decoder, info.has_audio)
            .expect("spawn DecodeWorker");

        // Give the background producer thread a short window to prefetch frames & audio packets.
        std::thread::sleep(Duration::from_millis(60));
        {
            let st = worker.shared.state.lock();
            assert!(!st.video_queue.is_empty() || st.video_eof);
            if info.has_audio {
                assert!(!st.audio_queue.is_empty() || st.audio_eof);
            }
        }

        let (f0, _) = worker.pop_video_frame().expect("pop f0").expect("frame 0");
        let (f1, _) = worker.pop_video_frame().expect("pop f1").expect("frame 1");
        assert!(f1.pts_us >= f0.pts_us);
        drop((f0, f1));

        // Seek near middle, then back to 0, then beyond EOF.
        let mid_us = (info.duration_us / 2).max(0);
        let seek_mid = worker.seek(mid_us).expect("seek mid");
        assert!(seek_mid.chosen.is_some());

        let seek_zero = worker.seek(0).expect("seek 0");
        assert!(seek_zero.chosen.is_some());

        let seek_eof = worker.seek(info.duration_us.saturating_add(5_000_000)).expect("seek eof");
        assert!(seek_eof.chosen.is_some());
    }

    #[test]
    fn telemetry_tracker_normalizes_fi_per_frame_and_clears_sr_auto() {
        let mut tracker = TelemetryTracker::new();
        let mut enhance = EnhanceConfig::default();
        enhance.sr_enabled = true;
        enhance.sr_quality = cuda_types::SrQuality::Quality;
        enhance.fi_enabled = true;
        enhance.fi_multiplier = 3;

        tracker.record_nvdec(4.2);
        tracker.record_step(
            &FrameStepMetrics {
                cuda_pre_ms: 9.0,
                rife_ms: 6.0,
                sr_ms: 21.0,
                present_ms: 1.2,
                total_gpu_ms: 36.0,
                output_width: 3840,
                output_height: 2160,
                active_ep: "TensorRT FP16 · 3× FI".into(),
                frames_presented: 3,
                dup_skipped: false,
                scene_cut_bypassed: false,
                interrupted: false,
            },
            enhance,
        );
        assert!((tracker.frames_per_step - 3.0).abs() < 1e-5);
        assert!((tracker.sr_ms - 21.0).abs() < 1e-5);

        if let Ok(pipeline) = GpuVideoPipeline::new_offscreen(640, 360) {
            let tel_lock = RwLock::new(PipelineTelemetry::default());
            let snap_playing = tracker.sync_snapshot(&tel_lock, &pipeline, 24.0, true, enhance);
            assert!((snap_playing.nvdec_ms - 1.4).abs() < 1e-4);
            assert!((snap_playing.cuda_pre_ms - 3.0).abs() < 1e-4);
            assert!((snap_playing.rife_ms - 2.0).abs() < 1e-4);
            assert!((snap_playing.sr_ms - 7.0).abs() < 1e-4);
            assert!((snap_playing.present_ms - 0.4).abs() < 1e-4);

            let snap_paused = tracker.sync_snapshot(&tel_lock, &pipeline, 24.0, false, enhance);
            assert!((snap_paused.sr_ms - 21.0).abs() < 1e-4);
        }

        // Switching into (SR auto) overload adaptation must clear stale sr_ms immediately.
        tracker.record_step(
            &FrameStepMetrics {
                cuda_pre_ms: 12.0,
                rife_ms: 6.0,
                sr_ms: 0.0,
                present_ms: 1.2,
                total_gpu_ms: 18.0,
                output_width: 3840,
                output_height: 2160,
                active_ep: "TensorRT FP16 · Anime4K Mode A · 3× FI (SR auto)".into(),
                frames_presented: 3,
                dup_skipped: false,
                scene_cut_bypassed: false,
                interrupted: false,
            },
            enhance,
        );
        assert_eq!(tracker.sr_ms, 0.0);
    }

    #[test]
    fn set_enhance_interrupts_wait_without_dropping_command() {
        let (shared, cmd_tx, cmd_rx) = make_test_shared();
        shared.clock.seek(1.0);
        shared.clock.play();
        let next_cfg = EnhanceConfig {
            sr_enabled: true,
            sr_quality: cuda_types::SrQuality::Ultra,
            fi_enabled: true,
            fi_multiplier: 3,
            ..EnhanceConfig::default()
        };
        let (reply_tx, _reply_rx) = mpsc::sync_channel(1);
        cmd_tx
            .send(EngineCmd::SetEnhance {
                enhance: next_cfg,
                reply: reply_tx,
            })
            .unwrap();

        let mut interrupt_cmd = None;
        let mut exit_requested = false;
        // Wait far in the future so pace_frame_or_subframe enters recv_timeout and picks up SetEnhance.
        let action = pace_frame_or_subframe(
            &shared,
            &cmd_rx,
            &mut interrupt_cmd,
            &mut exit_requested,
            10_000_000,
            false,
            true,
        );
        assert_eq!(action, PaceAction::Interrupt);
        assert!(!exit_requested);
        match interrupt_cmd {
            Some(EngineCmd::SetEnhance { enhance, .. }) => assert_eq!(enhance, next_cfg),
            other => panic!("expected SetEnhance interrupt, got {:?}", other.is_some()),
        }
    }
}

