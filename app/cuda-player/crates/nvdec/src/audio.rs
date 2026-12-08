use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, OutputCallbackInfo, SampleFormat as CpalSampleFormat, Stream, StreamConfig};
use parking_lot::Mutex;
use symphonia_core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia_core::codecs::registry::CodecRegistry;
use symphonia_core::common::Tier;
use symphonia_core::errors::Error as SymphoniaError;
use symphonia_core::packet::PacketRef;
use symphonia_core::units::{Duration as SymDuration, Timestamp as SymTimestamp};
use symphonia_opus::OpusDecoder;

use crate::demux::{AudioTrackInfo, DemuxPacket};
use crate::error::{NvdecError, Result};

#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub samples_f32: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub pts_us: i64,
    pub frames: usize,
}

impl DecodedAudio {
    /// Duration of the decoded PCM chunk in microseconds.
    #[inline]
    pub fn duration_us(&self) -> i64 {
        if self.sample_rate == 0 || self.frames == 0 {
            return 0;
        }
        ((i128::from(self.frames as i64) * 1_000_000) / i128::from(self.sample_rate)) as i64
    }

    /// Timestamp immediately after the final sample of this chunk.
    #[inline]
    pub fn end_pts_us(&self) -> i64 {
        self.pts_us.saturating_add(self.duration_us())
    }

    /// Trims leading PCM frames prior to `min_pts_us` (used to strip negative encoder priming
    /// samples at stream start and pre-target audio overlap after seeks).
    pub fn trim_before_pts(mut self, min_pts_us: i64) -> Option<Self> {
        if self.frames == 0 || self.channels == 0 || self.sample_rate == 0 {
            return None;
        }
        if self.pts_us >= min_pts_us {
            return Some(self);
        }
        let end_us = self.end_pts_us();
        if end_us <= min_pts_us {
            return None;
        }
        let drop_frames =
            (((i128::from(min_pts_us - self.pts_us)) * i128::from(self.sample_rate)) / 1_000_000)
                as usize;
        if drop_frames == 0 {
            return Some(self);
        }
        if drop_frames >= self.frames {
            return None;
        }
        let drop_samples = drop_frames * usize::from(self.channels);
        self.samples_f32.drain(..drop_samples);
        self.frames -= drop_frames;
        self.pts_us = self.pts_us.saturating_add(
            ((i128::from(drop_frames as i64) * 1_000_000) / i128::from(self.sample_rate)) as i64,
        );
        Some(self)
    }
}

pub struct AudioPacketDecoder {
    decoder: Box<dyn AudioDecoder>,
    sample_rate: u32,
    channels: u16,
}

impl AudioPacketDecoder {
    pub fn new(track: &AudioTrackInfo) -> Result<Self> {
        let params = track.to_symphonia_params();
        Self::from_params(&params)
    }

    pub fn from_params(params: &AudioCodecParameters) -> Result<Self> {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);

        let decoder = registry
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| NvdecError::Audio(format!("failed to create audio decoder: {e}")))?;

        let resolved = decoder.codec_params();
        let sample_rate = resolved.sample_rate.or(params.sample_rate).unwrap_or(48_000);
        let channels = resolved
            .channels
            .as_ref()
            .or(params.channels.as_ref())
            .map(|c| c.count() as u16)
            .unwrap_or(2);

        Ok(Self {
            decoder,
            sample_rate,
            channels,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn reset(&mut self) {
        self.decoder.reset();
    }

    pub fn decode_packet(&mut self, packet: &DemuxPacket) -> Result<Option<DecodedAudio>> {
        if packet.data.is_empty() {
            return Ok(None);
        }
        let ts = packet.pts_us.max(0);
        let dur = packet.duration_us.max(0) as u64;
        let pkt_ref = PacketRef::new(0, SymTimestamp::from(ts), SymDuration::from(dur), &packet.data);

        match self.decoder.decode_ref(&pkt_ref) {
            Ok(decoded) => {
                let frames = decoded.frames();
                if frames == 0 {
                    return Ok(None);
                }
                let spec = decoded.spec();
                let sr = spec.rate();
                let ch = spec.channels().count() as u16;
                self.sample_rate = sr;
                self.channels = ch;

                let mut samples_f32 = Vec::with_capacity(frames * usize::from(ch));
                decoded.copy_to_vec_interleaved(&mut samples_f32);
                Ok(Some(DecodedAudio {
                    samples_f32,
                    sample_rate: sr,
                    channels: ch,
                    pts_us: packet.pts_us,
                    frames,
                }))
            }
            Err(SymphoniaError::DecodeError(msg)) => {
                tracing::debug!(error = msg, "skipping corrupt audio packet");
                Ok(None)
            }
            Err(SymphoniaError::ResetRequired) => {
                self.decoder.reset();
                Ok(None)
            }
            Err(err) => Err(NvdecError::Audio(format!("audio decode failed: {err}"))),
        }
    }
}

// ============================================================================
// MasterClock
// ============================================================================

struct ClockState {
    base_media_secs: f64,
    anchor_instant: Instant,
    audio_played_secs: f64,
    audio_callback_instant: Instant,
    audio_sync_active: bool,
    audio_sync_epoch: u64,
}

#[derive(Clone)]
pub struct MasterClock {
    inner: Arc<MasterClockInner>,
}

struct MasterClockInner {
    playing: AtomicBool,
    muted: AtomicBool,
    volume_bits: AtomicU32,
    rate_bits: AtomicU32,
    epoch: AtomicU64,
    state: Mutex<ClockState>,
}

impl Default for MasterClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MasterClock {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            inner: Arc::new(MasterClockInner {
                playing: AtomicBool::new(false),
                muted: AtomicBool::new(false),
                volume_bits: AtomicU32::new(1.0f32.to_bits()),
                rate_bits: AtomicU32::new(1.0f32.to_bits()),
                epoch: AtomicU64::new(0),
                state: Mutex::new(ClockState {
                    base_media_secs: 0.0,
                    anchor_instant: now,
                    audio_played_secs: 0.0,
                    audio_callback_instant: now,
                    audio_sync_active: false,
                    audio_sync_epoch: 0,
                }),
            }),
        }
    }

    pub fn play(&self) {
        let now = Instant::now();
        let mut st = self.inner.state.lock();
        if !self.inner.playing.load(Ordering::Acquire) {
            st.anchor_instant = now;
            st.audio_callback_instant = now;
            self.inner.playing.store(true, Ordering::Release);
        }
    }

    pub fn pause(&self) {
        let now = Instant::now();
        let rate = self.rate();
        let epoch = self.inner.epoch.load(Ordering::Acquire);
        let mut st = self.inner.state.lock();
        if self.inner.playing.load(Ordering::Acquire) {
            let pos = self.compute_position_locked(&st, now, true, rate, epoch);
            st.base_media_secs = pos;
            st.audio_played_secs = pos;
            st.anchor_instant = now;
            st.audio_callback_instant = now;
            self.inner.playing.store(false, Ordering::Release);
        }
    }

    pub fn seek(&self, secs: f64) {
        let now = Instant::now();
        let pos = secs.max(0.0);
        let new_epoch = self.inner.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let mut st = self.inner.state.lock();
        st.base_media_secs = pos;
        st.audio_played_secs = pos;
        st.anchor_instant = now;
        st.audio_callback_instant = now;
        st.audio_sync_active = false;
        st.audio_sync_epoch = new_epoch;
    }

    pub fn set_volume(&self, volume: f32) {
        let v = if volume.is_finite() {
            volume.clamp(0.0, 2.0)
        } else {
            1.0
        };
        self.inner.volume_bits.store(v.to_bits(), Ordering::Release);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.inner.volume_bits.load(Ordering::Acquire))
    }

    pub fn set_muted(&self, muted: bool) {
        self.inner.muted.store(muted, Ordering::Release);
    }

    pub fn is_muted(&self) -> bool {
        self.inner.muted.load(Ordering::Acquire)
    }

    pub fn set_rate(&self, rate: f32) {
        let clamped = if rate.is_finite() {
            rate.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let now = Instant::now();
        let old_rate = self.rate();
        let playing = self.is_playing();
        let epoch = self.inner.epoch.load(Ordering::Acquire);
        let mut st = self.inner.state.lock();
        let pos = self.compute_position_locked(&st, now, playing, old_rate, epoch);
        st.base_media_secs = pos;
        st.audio_played_secs = pos;
        st.anchor_instant = now;
        st.audio_callback_instant = now;
        self.inner
            .rate_bits
            .store(clamped.to_bits(), Ordering::Release);
    }

    pub fn rate(&self) -> f32 {
        f32::from_bits(self.inner.rate_bits.load(Ordering::Acquire))
    }

    pub fn is_playing(&self) -> bool {
        self.inner.playing.load(Ordering::Acquire)
    }

    pub fn epoch(&self) -> u64 {
        self.inner.epoch.load(Ordering::Acquire)
    }

    pub fn effective_gain(&self) -> f32 {
        if self.is_muted() {
            0.0
        } else {
            self.volume()
        }
    }

    pub fn position_secs(&self) -> f64 {
        self.pacing_position_secs().max(0.0)
    }

    /// Raw signed audio/master playback time for video frame pacing.
    /// May temporarily be slightly negative during initial WASAPI buffer prefill so video waits
    /// for the physical DAC output delay instead of leading audio.
    pub fn pacing_position_secs(&self) -> f64 {
        let now = Instant::now();
        let playing = self.is_playing();
        let rate = self.rate();
        let epoch = self.inner.epoch.load(Ordering::Acquire);
        let st = self.inner.state.lock();
        self.compute_position_locked(&st, now, playing, rate, epoch)
    }

    fn compute_position_locked(
        &self,
        st: &ClockState,
        now: Instant,
        playing: bool,
        rate: f32,
        epoch: u64,
    ) -> f64 {
        if !playing {
            return st.base_media_secs;
        }
        let rate64 = f64::from(rate);
        if st.audio_sync_active && st.audio_sync_epoch == epoch {
            let since_cb = now
                .saturating_duration_since(st.audio_callback_instant)
                .as_secs_f64();
            if since_cb <= 0.15 {
                return st.audio_played_secs + since_cb.min(0.08) * rate64;
            }
        }
        let elapsed = now.saturating_duration_since(st.anchor_instant).as_secs_f64();
        st.base_media_secs + elapsed * rate64
    }

    fn on_audio_rendered(&self, media_secs: f64, epoch: u64) {
        if !self.is_playing() || epoch != self.epoch() {
            return;
        }
        let now = Instant::now();
        let mut st = self.inner.state.lock();
        if epoch != self.epoch() {
            return;
        }
        st.audio_played_secs = media_secs;
        st.audio_callback_instant = now;
        st.base_media_secs = media_secs;
        st.anchor_instant = now;
        st.audio_sync_active = true;
        st.audio_sync_epoch = epoch;
    }

    fn clear_audio_sync(&self) {
        let now = Instant::now();
        let playing = self.is_playing();
        let rate = self.rate();
        let epoch = self.epoch();
        let mut st = self.inner.state.lock();
        let pos = self.compute_position_locked(&st, now, playing, rate, epoch);
        st.base_media_secs = pos;
        st.anchor_instant = now;
        st.audio_sync_active = false;
    }
}

// ============================================================================
// Audio Queue + Resampler + WASAPI cpal Output
// ============================================================================

struct QueuedChunk {
    audio: DecodedAudio,
    read_pos: f64,
}

struct AudioQueue {
    chunks: VecDeque<QueuedChunk>,
    media_secs: f64,
    need_pts_anchor: bool,
    epoch: u64,
}

impl AudioQueue {
    fn new() -> Self {
        Self {
            chunks: VecDeque::with_capacity(32),
            media_secs: 0.0,
            need_pts_anchor: true,
            epoch: 0,
        }
    }

    fn push(&mut self, chunk: DecodedAudio) {
        if chunk.frames == 0 || chunk.channels == 0 || chunk.sample_rate == 0 {
            return;
        }
        self.chunks.push_back(QueuedChunk {
            audio: chunk,
            read_pos: 0.0,
        });
    }

    fn flush(&mut self, new_pos_secs: f64, epoch: u64) {
        self.chunks.clear();
        self.media_secs = new_pos_secs;
        self.need_pts_anchor = true;
        self.epoch = epoch;
    }

    fn buffered_secs(&self) -> f64 {
        self.chunks
            .iter()
            .map(|c| {
                let rem = (c.audio.frames as f64 - c.read_pos).max(0.0);
                rem / f64::from(c.audio.sample_rate.max(1))
            })
            .sum()
    }

    /// Renders `out_frames` interleaved `f32` samples at `(dst_rate, dst_channels)` with `rate`
    /// speed factor and `gain`. Returns `Some(start_media_secs)` for the first rendered sample.
    fn render_f32(
        &mut self,
        dst: &mut [f32],
        dst_rate: u32,
        dst_channels: u16,
        rate: f32,
        gain: f32,
    ) -> Option<f64> {
        let dst_ch = usize::from(dst_channels.max(1));
        let out_frames = dst.len() / dst_ch;
        let mut first_media_secs: Option<f64> = None;

        for frame_idx in 0..out_frames {
            let out_base = frame_idx * dst_ch;
            loop {
                let Some(front) = self.chunks.front() else {
                    for s in &mut dst[out_base..out_base + dst_ch] {
                        *s = 0.0;
                    }
                    break;
                };
                if front.read_pos < front.audio.frames as f64 {
                    break;
                }
                self.chunks.pop_front();
                if self.chunks.is_empty() {
                    for s in &mut dst[out_base..out_base + dst_ch] {
                        *s = 0.0;
                    }
                    break;
                }
            }

            let Some(front) = self.chunks.front_mut() else {
                continue;
            };

            let chunk_pts_secs = (front.audio.pts_us as f64) / 1_000_000.0;
            let src_rate = f64::from(front.audio.sample_rate.max(1));
            let pos_in_chunk_secs = chunk_pts_secs + front.read_pos / src_rate;
            if self.need_pts_anchor || (pos_in_chunk_secs - self.media_secs).abs() > 0.004 {
                self.media_secs = pos_in_chunk_secs;
                self.need_pts_anchor = false;
            }
            if first_media_secs.is_none() {
                first_media_secs = Some(self.media_secs);
            }

            if gain <= 0.0 {
                for s in &mut dst[out_base..out_base + dst_ch] {
                    *s = 0.0;
                }
            } else {
                let src_ch = usize::from(front.audio.channels.max(1));
                let i0 = (front.read_pos as usize).min(front.audio.frames - 1);
                let i1 = (i0 + 1).min(front.audio.frames - 1);
                let frac = (front.read_pos - (i0 as f64)) as f32;

                for ch in 0..dst_ch {
                    let sample = sample_channel_adapted(
                        &front.audio.samples_f32,
                        src_ch,
                        dst_ch,
                        i0,
                        i1,
                        frac,
                        ch,
                    );
                    dst[out_base + ch] = sample * gain;
                }
            }

            let step = (src_rate * f64::from(rate)) / f64::from(dst_rate.max(1));
            front.read_pos += step;
            self.media_secs += f64::from(rate) / f64::from(dst_rate.max(1));
        }

        first_media_secs
    }
}

#[inline]
fn sample_channel_adapted(
    samples: &[f32],
    src_ch: usize,
    dst_ch: usize,
    i0: usize,
    i1: usize,
    frac: f32,
    dst_c: usize,
) -> f32 {
    let lerp = |c: usize| -> f32 {
        let s0 = samples[i0 * src_ch + c];
        let s1 = samples[i1 * src_ch + c];
        s0 + (s1 - s0) * frac
    };
    if src_ch == dst_ch {
        lerp(dst_c)
    } else if src_ch == 1 {
        lerp(0)
    } else if dst_ch == 1 {
        let mut sum = 0.0f32;
        for c in 0..src_ch {
            sum += lerp(c);
        }
        sum / (src_ch as f32)
    } else if dst_c < src_ch {
        lerp(dst_c)
    } else {
        0.0
    }
}

pub struct AudioPlayer {
    clock: MasterClock,
    queue: Arc<Mutex<AudioQueue>>,
    _stream: Option<Stream>,
    device_sample_rate: Option<u32>,
    device_channels: Option<u16>,
    device_name: Option<String>,
}

fn env_flag_enabled(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

impl AudioPlayer {
    /// Initializes a `cpal` WASAPI audio output stream on Windows default output device.
    pub fn new(clock: MasterClock) -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| NvdecError::Audio("no default audio output device found".into()))?;
        let device_name = device.description().ok().map(|d| d.name().to_string());
        let supported = device
            .default_output_config()
            .map_err(|e| NvdecError::Audio(format!("failed to query default output config: {e}")))?;

        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let dst_rate = config.sample_rate;
        let dst_channels = config.channels;
        let queue = Arc::new(Mutex::new(AudioQueue::new()));

        let stream = build_cpal_stream(
            &device,
            &config,
            sample_format,
            clock.clone(),
            Arc::clone(&queue),
            dst_rate,
            dst_channels,
        )?;
        stream
            .play()
            .map_err(|e| NvdecError::Audio(format!("failed to start WASAPI audio stream: {e}")))?;

        Ok(Self {
            clock,
            queue,
            _stream: Some(stream),
            device_sample_rate: Some(dst_rate),
            device_channels: Some(dst_channels),
            device_name,
        })
    }

    /// Creates a WASAPI audio player if an output endpoint exists, otherwise falls back cleanly
    /// to silent monotonic `MasterClock` mode. When `CUDA_PLAYER_MUTE` or `NVDEC_TEST_MUTE` is
    /// truthy, forces silent headless mode without opening hardware audio output.
    pub fn new_or_headless(clock: MasterClock) -> Self {
        if env_flag_enabled("CUDA_PLAYER_MUTE") || env_flag_enabled("NVDEC_TEST_MUTE") {
            clock.set_muted(true);
            return Self {
                clock,
                queue: Arc::new(Mutex::new(AudioQueue::new())),
                _stream: None,
                device_sample_rate: None,
                device_channels: None,
                device_name: None,
            };
        }
        match Self::new(clock.clone()) {
            Ok(player) => player,
            Err(err) => {
                tracing::warn!(error = %err, "WASAPI audio unavailable; falling back to monotonic clock");
                Self {
                    clock,
                    queue: Arc::new(Mutex::new(AudioQueue::new())),
                    _stream: None,
                    device_sample_rate: None,
                    device_channels: None,
                    device_name: None,
                }
            }
        }
    }

    pub fn has_hardware_output(&self) -> bool {
        self._stream.is_some()
    }

    pub fn device_config(&self) -> Option<(u32, u16)> {
        self.device_sample_rate.zip(self.device_channels)
    }

    pub fn device_name(&self) -> Option<&str> {
        self.device_name.as_deref()
    }

    pub fn clock(&self) -> &MasterClock {
        &self.clock
    }

    pub fn push_decoded(&self, chunk: DecodedAudio) {
        let epoch = self.clock.epoch();
        let mut q = self.queue.lock();
        if q.epoch != epoch {
            q.chunks.clear();
            q.need_pts_anchor = true;
            q.epoch = epoch;
        }
        q.push(chunk);
    }

    pub fn push_packet(&self, decoder: &mut AudioPacketDecoder, packet: &DemuxPacket) -> Result<()> {
        if let Some(chunk) = decoder.decode_packet(packet)? {
            self.push_decoded(chunk);
        }
        Ok(())
    }

    pub fn buffered_secs(&self) -> f64 {
        self.queue.lock().buffered_secs()
    }

    pub fn play(&self) {
        if let Some(ref stream) = self._stream {
            let _ = stream.play();
        }
        self.clock.play();
    }

    pub fn pause(&self) {
        self.clock.pause();
    }

    pub fn seek(&self, secs: f64) {
        self.clock.seek(secs);
        let epoch = self.clock.epoch();
        self.queue.lock().flush(secs.max(0.0), epoch);
    }

    pub fn flush(&self) {
        let pos = self.clock.position_secs();
        let epoch = self.clock.epoch();
        self.queue.lock().flush(pos, epoch);
    }

    pub fn set_volume(&self, volume: f32) {
        self.clock.set_volume(volume);
    }

    pub fn set_muted(&self, muted: bool) {
        self.clock.set_muted(muted);
    }

    pub fn set_rate(&self, rate: f32) {
        self.clock.set_rate(rate);
    }

    pub fn position_secs(&self) -> f64 {
        self.clock.position_secs()
    }
}

fn build_cpal_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    format: CpalSampleFormat,
    clock: MasterClock,
    queue: Arc<Mutex<AudioQueue>>,
    dst_rate: u32,
    dst_channels: u16,
) -> Result<Stream> {
    let err_fn = |err| {
        tracing::warn!(error = %err, "WASAPI audio stream error");
    };
    let mut scratch_f32: Vec<f32> = Vec::new();

    let stream = match format {
        CpalSampleFormat::F32 => device.build_output_stream(
            *config,
            move |data: &mut [f32], info: &OutputCallbackInfo| {
                let hw_latency = output_latency_secs(info);
                render_audio_callback(
                    data,
                    &mut scratch_f32,
                    &clock,
                    &queue,
                    dst_rate,
                    dst_channels,
                    hw_latency,
                );
            },
            err_fn,
            None,
        ),
        CpalSampleFormat::I16 => device.build_output_stream(
            *config,
            move |data: &mut [i16], info: &OutputCallbackInfo| {
                let hw_latency = output_latency_secs(info);
                scratch_f32.resize(data.len(), 0.0);
                render_into_f32_slice(
                    &mut scratch_f32,
                    &clock,
                    &queue,
                    dst_rate,
                    dst_channels,
                    hw_latency,
                );
                for (dst, &src) in data.iter_mut().zip(scratch_f32.iter()) {
                    *dst = <i16 as FromSample<f32>>::from_sample_(src);
                }
            },
            err_fn,
            None,
        ),
        CpalSampleFormat::U16 => device.build_output_stream(
            *config,
            move |data: &mut [u16], info: &OutputCallbackInfo| {
                let hw_latency = output_latency_secs(info);
                scratch_f32.resize(data.len(), 0.0);
                render_into_f32_slice(
                    &mut scratch_f32,
                    &clock,
                    &queue,
                    dst_rate,
                    dst_channels,
                    hw_latency,
                );
                for (dst, &src) in data.iter_mut().zip(scratch_f32.iter()) {
                    *dst = <u16 as FromSample<f32>>::from_sample_(src);
                }
            },
            err_fn,
            None,
        ),
        other => {
            return Err(NvdecError::Audio(format!(
                "unsupported WASAPI sample format: {other:?}"
            )));
        }
    };

    stream.map_err(|e| NvdecError::Audio(format!("failed to build WASAPI output stream: {e}")))
}

#[inline]
fn output_latency_secs(info: &OutputCallbackInfo) -> f64 {
    let ts = info.timestamp();
    ts.playback
        .saturating_duration_since(ts.callback)
        .as_secs_f64()
        .clamp(0.0, 1.0)
}

fn render_audio_callback(
    out: &mut [f32],
    _scratch: &mut Vec<f32>,
    clock: &MasterClock,
    queue: &Mutex<AudioQueue>,
    dst_rate: u32,
    dst_channels: u16,
    hw_latency_secs: f64,
) {
    render_into_f32_slice(out, clock, queue, dst_rate, dst_channels, hw_latency_secs);
}

fn render_into_f32_slice(
    out: &mut [f32],
    clock: &MasterClock,
    queue: &Mutex<AudioQueue>,
    dst_rate: u32,
    dst_channels: u16,
    hw_latency_secs: f64,
) {
    if !clock.is_playing() {
        out.fill(0.0);
        return;
    }

    let epoch = clock.epoch();
    let rate = clock.rate();
    let gain = clock.effective_gain();

    let rendered_start_pts = {
        let mut q = queue.lock();
        if q.epoch != epoch {
            q.chunks.clear();
            q.need_pts_anchor = true;
            q.epoch = epoch;
        }
        q.render_f32(out, dst_rate, dst_channels, rate, gain)
    };

    match rendered_start_pts {
        Some(start_media_secs) => {
            let audible_now = start_media_secs - hw_latency_secs * f64::from(rate);
            clock.on_audio_rendered(audible_now, epoch);
        }
        None => clock.clear_audio_sync(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_chunk(pts_us: i64, sample_rate: u32, channels: u16, frames: usize, fill: f32) -> DecodedAudio {
        DecodedAudio {
            samples_f32: vec![fill; frames * usize::from(channels)],
            sample_rate,
            channels,
            pts_us,
            frames,
        }
    }

    #[test]
    fn trim_before_pts_handles_priming_and_partial_overlap() {
        // 1024 samples at 48kHz = 21_333 us
        let c0 = make_chunk(-42_666, 48_000, 2, 1024, 0.5);
        assert!(c0.trim_before_pts(0).is_none());

        let c1 = make_chunk(-21_333, 48_000, 2, 1024, 0.5);
        assert!(c1.trim_before_pts(0).is_none());

        // Partial overlap across 600.000s (half chunk trimmed)
        let mut c2 = make_chunk(599_990_000, 48_000, 2, 1024, 0.25);
        for f in 480..1024 {
            c2.samples_f32[f * 2] = 0.75;
            c2.samples_f32[f * 2 + 1] = -0.75;
        }
        let trimmed = c2.trim_before_pts(600_000_000).expect("trimmed chunk");
        assert_eq!(trimmed.pts_us, 600_000_000);
        assert_eq!(trimmed.frames, 1024 - 480);
        assert!((trimmed.samples_f32[0] - 0.75).abs() < 1e-6);

        let c3 = make_chunk(600_021_333, 48_000, 2, 1024, 0.1);
        let kept = c3.trim_before_pts(600_000_000).expect("kept intact");
        assert_eq!(kept.pts_us, 600_021_333);
        assert_eq!(kept.frames, 1024);
    }

    #[test]
    fn render_reports_buffer_start_and_hw_latency_compensation() {
        let clock = MasterClock::new();
        clock.play();
        let queue = Mutex::new(AudioQueue::new());
        queue.lock().push(make_chunk(0, 48_000, 2, 1024, 0.25));
        queue.lock().push(make_chunk(21_333, 48_000, 2, 1024, 0.25));

        let mut out = vec![0.0f32; 480 * 2]; // 10ms callback
        render_into_f32_slice(&mut out, &clock, &queue, 48_000, 2, 0.032);

        // Acoustic time of out[0] starts at 0.000 - 0.032s = -0.032s; UI position_secs clamps >= 0.
        let pacing = clock.pacing_position_secs();
        assert!(pacing < 0.0 && (pacing - (-0.032)).abs() < 0.01, "pacing={pacing}");
        assert!(clock.position_secs() >= 0.0);

        // Next callback at +10ms (hw_latency still 32ms): start sample is 10ms -> audible = -22ms.
        render_into_f32_slice(&mut out, &clock, &queue, 48_000, 2, 0.032);
        let pacing2 = clock.pacing_position_secs();
        assert!((pacing2 - (-0.022)).abs() < 0.01, "pacing2={pacing2}");

        // Continue past hw_latency so clock advances cleanly to >= 0.010s.
        render_into_f32_slice(&mut out, &clock, &queue, 48_000, 2, 0.010);
        let pacing3 = clock.pacing_position_secs();
        assert!((pacing3 - 0.010).abs() < 0.01, "pacing3={pacing3}");
    }

    #[test]
    fn muted_render_advances_clock_without_nan_leak() {
        let clock = MasterClock::new();
        clock.set_muted(true);
        clock.play();
        let queue = Mutex::new(AudioQueue::new());
        queue.lock().push(make_chunk(0, 48_000, 2, 1024, f32::NAN));
        queue.lock().push(make_chunk(21_333, 48_000, 2, 1024, f32::INFINITY));

        let mut out = vec![1.0f32; 960 * 2];
        render_into_f32_slice(&mut out, &clock, &queue, 48_000, 2, 0.0);
        assert!(out.iter().all(|&s| s == 0.0 && !s.is_nan()));
        assert!(queue.lock().media_secs >= 0.019);
    }
}

