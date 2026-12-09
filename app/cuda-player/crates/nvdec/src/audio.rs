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

use crate::demux::{AudioCodec, AudioTrackInfo, DemuxPacket};
use crate::error::{NvdecError, Result};
use crate::mf_audio::MfDolbyDecoder;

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

enum DecoderBackend {
    Symphonia(Box<dyn AudioDecoder>),
    MediaFoundation(MfDolbyDecoder),
}

pub struct AudioPacketDecoder {
    backend: DecoderBackend,
    sample_rate: u32,
    channels: u16,
}

impl AudioPacketDecoder {
    pub fn new(track: &AudioTrackInfo) -> Result<Self> {
        if matches!(track.codec, AudioCodec::Ac3 | AudioCodec::Eac3) {
            let mf = MfDolbyDecoder::new(track)?;
            let sample_rate = mf.sample_rate();
            let channels = mf.channels();
            return Ok(Self {
                backend: DecoderBackend::MediaFoundation(mf),
                sample_rate,
                channels,
            });
        }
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
            backend: DecoderBackend::Symphonia(decoder),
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
        match &mut self.backend {
            DecoderBackend::Symphonia(dec) => dec.reset(),
            DecoderBackend::MediaFoundation(mf) => mf.reset(),
        }
    }

    pub fn decode_packet(&mut self, packet: &DemuxPacket) -> Result<Option<DecodedAudio>> {
        if packet.data.is_empty() {
            return Ok(None);
        }
        let decoder = match &mut self.backend {
            DecoderBackend::MediaFoundation(mf) => {
                let decoded = mf.decode_packet(packet)?;
                if let Some(ref d) = decoded {
                    self.sample_rate = d.sample_rate;
                    self.channels = d.channels;
                }
                return Ok(decoded);
            }
            DecoderBackend::Symphonia(dec) => dec,
        };

        let ts = packet.pts_us.max(0);
        let dur = packet.duration_us.max(0) as u64;
        let pkt_ref = PacketRef::new(0, SymTimestamp::from(ts), SymDuration::from(dur), &packet.data);

        match decoder.decode_ref(&pkt_ref) {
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
                decoder.reset();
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
            if since_cb <= 0.12 {
                return st.audio_played_secs + since_cb * rate64;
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
// Audio Queue + Pitch-Preserved WSOLA Stretcher + Resampler + WASAPI Output
// ============================================================================

struct QueuedChunk {
    audio: DecodedAudio,
    read_pos: f64,
}

const FADE_MS: u32 = 5;
const WSOLA_WIN_MS: u32 = 24;
const WSOLA_SEARCH_MS: u32 = 12;

/// Continuous pitch-preserving WSOLA time-scale modifier operating at `(dst_rate, dst_channels)`.
///
/// Maintains a 1:1-resampled PCM lookahead ring (`in_pcm` + per-frame media PTS) so playback rates
/// from `0.25x..4.0x` (e.g. holding `ArrowRight` for `3x` fast-forward) keep natural voice/BGM
/// pitch via phase-aligned Hann overlap-add instead of chipmunk frequency shifting.
struct WsolaStretcher {
    dst_rate: u32,
    dst_ch: usize,
    win_len: usize,
    syn_hop: usize,
    search_radius: usize,
    hann: Vec<f32>,

    /// Resampled 1:1 PCM at `(dst_rate, dst_ch)` with exact per-frame media timestamps.
    in_pcm: VecDeque<f32>,
    in_pts: VecDeque<f64>,
    /// Synthesized ready output frames at `(dst_rate, dst_ch)` paired with media timestamps.
    out_pcm: VecDeque<f32>,
    out_pts: VecDeque<f64>,

    stretch_active: bool,
    ideal_idx: f64,
    prev_tail: Vec<f32>,
    natural_prev: Vec<f32>,
    tmp_frame: Vec<f32>,
}

impl WsolaStretcher {
    fn new() -> Self {
        let mut s = Self {
            dst_rate: 0,
            dst_ch: 0,
            win_len: 0,
            syn_hop: 0,
            search_radius: 0,
            hann: Vec::new(),
            in_pcm: VecDeque::with_capacity(8192 * 2),
            in_pts: VecDeque::with_capacity(8192),
            out_pcm: VecDeque::with_capacity(2048 * 2),
            out_pts: VecDeque::with_capacity(2048),
            stretch_active: false,
            ideal_idx: 0.0,
            prev_tail: Vec::new(),
            natural_prev: Vec::new(),
            tmp_frame: Vec::new(),
        };
        s.configure(48_000, 2);
        s
    }

    fn configure(&mut self, dst_rate: u32, dst_ch: usize) {
        let r = dst_rate.max(8_000);
        let ch = dst_ch.max(1);
        if self.dst_rate == r && self.dst_ch == ch && self.win_len > 0 {
            return;
        }
        self.dst_rate = r;
        self.dst_ch = ch;
        let half = ((r as usize * WSOLA_WIN_MS as usize) / 2000).max(64);
        self.syn_hop = half;
        self.win_len = half * 2;
        self.search_radius = ((r as usize * WSOLA_SEARCH_MS as usize) / 1000).max(32);

        // Periodic symmetric Hann window: hann[k] + hann[k + syn_hop] == 1.0 identically.
        self.hann.resize(self.win_len, 0.0);
        let denom = self.win_len as f64;
        for (i, w) in self.hann.iter_mut().enumerate() {
            let phase = (2.0 * std::f64::consts::PI * ((i as f64) + 0.5)) / denom;
            *w = (0.5 * (1.0 - phase.cos())) as f32;
        }

        self.reset();
        self.prev_tail.resize(self.syn_hop * ch, 0.0);
        self.natural_prev.resize(self.syn_hop * ch, 0.0);
        self.tmp_frame.resize(ch, 0.0);
    }

    fn reset(&mut self) {
        self.in_pcm.clear();
        self.in_pts.clear();
        self.out_pcm.clear();
        self.out_pts.clear();
        self.stretch_active = false;
        self.ideal_idx = 0.0;
        self.prev_tail.fill(0.0);
        self.natural_prev.fill(0.0);
    }

    #[inline]
    fn in_frames(&self) -> usize {
        self.in_pts.len()
    }

    #[inline]
    fn push_in_frame(&mut self, frame: &[f32], pts_secs: f64) {
        // Guard against large media-clock discontinuities inside lookahead buffer.
        if let Some(&last_pts) = self.in_pts.back() {
            if (pts_secs - last_pts).abs() > 0.060 {
                // Flush stale pre-gap output before appending across a jump.
                self.in_pcm.clear();
                self.in_pts.clear();
                self.stretch_active = false;
                self.ideal_idx = 0.0;
            }
        }
        self.in_pcm.extend(frame.iter().copied());
        self.in_pts.push_back(pts_secs);
    }

    fn discard_in_prefix(&mut self, n_frames: usize) {
        let drop = n_frames.min(self.in_pts.len());
        if drop == 0 {
            return;
        }
        self.in_pcm.drain(..drop * self.dst_ch);
        self.in_pts.drain(..drop);
        self.ideal_idx = (self.ideal_idx - drop as f64).max(0.0);
    }

    fn needed_lookahead_frames(&self, rate: f32) -> usize {
        if (rate - 1.0).abs() <= 0.015 {
            if self.stretch_active {
                let base = self.ideal_idx.ceil().max(0.0) as usize;
                base + self.syn_hop + self.search_radius + 64
            } else {
                self.syn_hop + 64
            }
        } else {
            let hop_in = ((self.syn_hop as f64) * f64::from(rate)).ceil() as usize;
            let base = if self.stretch_active {
                self.ideal_idx.ceil().max(0.0) as usize
            } else {
                0
            };
            (base + self.win_len + self.search_radius + 64)
                .max(self.win_len + self.search_radius * 2 + hop_in + 64)
        }
    }

    /// Reads 1 time-scaled sample frame into `dst`, returning its media timestamp if non-silent audio existed.
    fn pop_output_frame(&mut self, dst: &mut [f32], rate: f32) -> Option<f64> {
        let ch = self.dst_ch;
        let is_unity = (rate - 1.0).abs() <= 0.015;

        if is_unity {
            if self.stretch_active && self.out_pcm.is_empty() {
                // Close any pending WSOLA overlap tail smoothly with a final 1:1 overlap hop.
                let avail = self.in_frames();
                let h = self.syn_hop;
                if avail >= h {
                    let ideal = (self.ideal_idx.round() as isize)
                        .clamp(0, (avail - h) as isize) as usize;
                    let min_off = ideal.saturating_sub(self.search_radius);
                    let max_off = (ideal + self.search_radius).min(avail - h);
                    let best = self.find_best_offset(min_off, max_off, ideal);
                    let block_start_pts = self.in_pts[best];
                    let dt = 1.0 / f64::from(self.dst_rate.max(1));
                    for k in 0..h {
                        let w_in = self.hann[k];
                        for c in 0..ch {
                            let v = self.prev_tail[k * ch + c]
                                + self.in_pcm[(best + k) * ch + c] * w_in;
                            self.out_pcm.push_back(v);
                        }
                        self.out_pts.push_back(block_start_pts + (k as f64) * dt);
                    }
                    self.discard_in_prefix(best + h);
                } else {
                    // Close out <12ms tail cleanly without replaying already-consumed [0..ideal_idx] samples.
                    let skip = (self.ideal_idx.round().max(0.0) as usize).min(avail);
                    self.discard_in_prefix(skip);
                    let rem = self.in_frames();
                    for k in 0..rem {
                        let w_in = self.hann[k.min(h.saturating_sub(1))];
                        let pts = self.in_pts[k];
                        for c in 0..ch {
                            let tail = if k < h { self.prev_tail[k * ch + c] } else { 0.0 };
                            self.out_pcm.push_back(tail + self.in_pcm[k * ch + c] * w_in);
                        }
                        self.out_pts.push_back(pts);
                    }
                    self.discard_in_prefix(rem);
                }
                self.prev_tail.fill(0.0);
                self.stretch_active = false;
                self.ideal_idx = 0.0;
            }
            if !self.out_pcm.is_empty() {
                for s in dst.iter_mut().take(ch) {
                    *s = self.out_pcm.pop_front().unwrap_or(0.0);
                }
                return self.out_pts.pop_front();
            }
            if self.in_pts.is_empty() {
                dst[..ch].fill(0.0);
                return None;
            }
            let pts = self.in_pts.pop_front().unwrap();
            for s in dst.iter_mut().take(ch) {
                *s = self.in_pcm.pop_front().unwrap_or(0.0);
            }
            return Some(pts);
        }

        if self.out_pcm.is_empty() {
            self.synthesize_hop(rate);
        }

        if self.out_pcm.is_empty() {
            dst[..ch].fill(0.0);
            return None;
        }
        for s in dst.iter_mut().take(ch) {
            *s = self.out_pcm.pop_front().unwrap_or(0.0);
        }
        self.out_pts.pop_front()
    }

    #[inline]
    fn read_in_mono(&self, frame_idx: usize) -> f32 {
        let ch = self.dst_ch;
        let base = frame_idx * ch;
        let mut sum = 0.0f32;
        for c in 0..ch {
            sum += self.in_pcm[base + c];
        }
        sum / (ch as f32)
    }

    fn find_best_offset(&self, min_off: usize, max_off: usize, nominal_off: usize) -> usize {
        let h = self.syn_hop;
        let ch = self.dst_ch;
        let mut energy_nat = 0.0f32;
        let stride = 4usize;
        let mut nat_mono = [0.0f32; 512];
        let max_k = h.min(nat_mono.len() * stride);
        let mut k_cnt = 0usize;
        let mut k = 0usize;
        while k < max_k {
            let mut m = 0.0f32;
            let base = k * ch;
            for c in 0..ch {
                m += self.natural_prev[base + c];
            }
            m /= ch as f32;
            nat_mono[k_cnt] = m;
            energy_nat += m * m;
            k_cnt += 1;
            k += stride;
        }

        // Skip correlation on silence so quiet passages advance smoothly without hunting noise.
        if energy_nat < 1e-7 * (k_cnt.max(1) as f32) {
            return nominal_off.clamp(min_off, max_off);
        }

        let eval_score = |cand: usize| -> f32 {
            let mut dot = 0.0f32;
            let mut ec = 0.0f32;
            for j in 0..k_cnt {
                let s = self.read_in_mono(cand + j * stride);
                dot += s * nat_mono[j];
                ec += s * s;
            }
            if ec <= 1e-9 {
                -1.0
            } else {
                dot / (ec * energy_nat).sqrt()
            }
        };

        let mut best = nominal_off.clamp(min_off, max_off);
        let mut best_score = eval_score(best);

        let mut cand = min_off;
        while cand <= max_off {
            let sc = eval_score(cand);
            if sc > best_score {
                best_score = sc;
                best = cand;
            }
            cand += 4;
        }

        // Fine search around coarse winner
        let fine_lo = best.saturating_sub(3).max(min_off);
        let fine_hi = (best + 3).min(max_off);
        for c in fine_lo..=fine_hi {
            let sc = eval_score(c);
            if sc > best_score {
                best_score = sc;
                best = c;
            }
        }
        best
    }

    fn synthesize_hop(&mut self, rate: f32) {
        let ch = self.dst_ch;
        let w = self.win_len;
        let h = self.syn_hop;
        let avail = self.in_frames();
        if avail == 0 {
            return;
        }

        // Fallback if very close to EOF (< 1 full synthesis window left)
        if avail < w {
            let step = f64::from(rate).clamp(0.25, 4.0);
            let mut pos = if self.stretch_active {
                self.ideal_idx.max(0.0)
            } else {
                0.0
            };
            let mut out_k = 0usize;
            while (pos.floor() as usize) < avail {
                let idx = (pos.floor() as usize).min(avail - 1);
                let idx1 = (idx + 1).min(avail - 1);
                let frac = (pos - (idx as f64)).clamp(0.0, 1.0) as f32;
                let pts = self.in_pts[idx];
                let w_in = if self.stretch_active && out_k < h {
                    self.hann[out_k]
                } else {
                    1.0
                };
                for c in 0..ch {
                    let s0 = self.in_pcm[idx * ch + c];
                    let s1 = self.in_pcm[idx1 * ch + c];
                    let interp = s0 + (s1 - s0) * frac;
                    let tail = if self.stretch_active && out_k < h {
                        self.prev_tail[out_k * ch + c]
                    } else {
                        0.0
                    };
                    self.out_pcm.push_back(tail + interp * w_in);
                }
                self.out_pts.push_back(pts);
                out_k += 1;
                pos += step;
            }
            // If `ideal_idx >= avail`, fade out remaining `prev_tail` smoothly without waveform click.
            if self.stretch_active && out_k == 0 && !self.in_pts.is_empty() {
                let last_pts = *self.in_pts.back().unwrap();
                let dt_media = step / f64::from(self.dst_rate.max(1));
                let fade_n = (h / 2).max(1);
                for k in 0..fade_n {
                    for c in 0..ch {
                        self.out_pcm.push_back(self.prev_tail[k * ch + c]);
                    }
                    self.out_pts.push_back(last_pts + (k as f64) * dt_media);
                }
            }
            self.prev_tail.fill(0.0);
            self.in_pcm.clear();
            self.in_pts.clear();
            self.stretch_active = false;
            self.ideal_idx = 0.0;
            return;
        }

        if !self.stretch_active {
            // Seed Block 0 seamlessly from frame 0: emit first H_syn untouched, store tail + natural.
            self.stretch_active = true;
            for k in 0..h {
                let pts = self.in_pts[k];
                for c in 0..ch {
                    self.out_pcm.push_back(self.in_pcm[k * ch + c]);
                }
                self.out_pts.push_back(pts);
            }
            for k in 0..h {
                let w_tail = self.hann[h + k];
                for c in 0..ch {
                    let v = self.in_pcm[(h + k) * ch + c];
                    self.prev_tail[k * ch + c] = v * w_tail;
                    self.natural_prev[k * ch + c] = v;
                }
            }
            self.ideal_idx = (h as f64) * f64::from(rate);
            return;
        }

        let max_valid_start = avail - w;
        let ideal = (self.ideal_idx.round() as isize).clamp(0, max_valid_start as isize) as usize;
        let min_off = ideal.saturating_sub(self.search_radius);
        let max_off = (ideal + self.search_radius).min(max_valid_start);
        let best = self.find_best_offset(min_off, max_off, ideal);

        let block_start_pts = self.in_pts[ideal.min(avail - 1)];
        let dt_media = f64::from(rate) / f64::from(self.dst_rate.max(1));

        for k in 0..h {
            let w_in = self.hann[k];
            for c in 0..ch {
                let mixed = self.prev_tail[k * ch + c] + self.in_pcm[(best + k) * ch + c] * w_in;
                self.out_pcm.push_back(mixed);
            }
            self.out_pts.push_back(block_start_pts + (k as f64) * dt_media);
        }

        for k in 0..h {
            let w_tail = self.hann[h + k];
            for c in 0..ch {
                let v = self.in_pcm[(best + h + k) * ch + c];
                self.prev_tail[k * ch + c] = v * w_tail;
                self.natural_prev[k * ch + c] = v;
            }
        }

        self.ideal_idx += (h as f64) * f64::from(rate);

        // Advance queue safely past any frames no longer reachable by lookback search.
        let safe_keep = self.search_radius + 8;
        let ideal_u = self.ideal_idx.floor() as usize;
        let drop_limit = ideal_u.min(best).saturating_sub(safe_keep);
        if drop_limit >= self.syn_hop {
            self.discard_in_prefix(drop_limit);
        }
    }
}

#[derive(Clone, Copy)]
struct LatencySegment {
    wall_secs: f64,
    media_start: f64,
    media_end: f64,
    rate: f64,
}

struct AudioQueue {
    chunks: VecDeque<QueuedChunk>,
    media_secs: f64,
    need_pts_anchor: bool,
    epoch: u64,
    prev_tail_frame: Vec<f32>,
    prev_rate: u32,
    prev_channels: u16,
    prev_end_secs: f64,
    pending_carry: f64,
    wsola: WsolaStretcher,
    was_playing: bool,
    env_gain: f32,
    last_out_frame: Vec<f32>,
    latency_history: VecDeque<LatencySegment>,
}

impl AudioQueue {
    fn new() -> Self {
        Self {
            chunks: VecDeque::with_capacity(32),
            media_secs: 0.0,
            need_pts_anchor: true,
            epoch: 0,
            prev_tail_frame: Vec::new(),
            prev_rate: 0,
            prev_channels: 0,
            prev_end_secs: 0.0,
            pending_carry: 0.0,
            wsola: WsolaStretcher::new(),
            was_playing: false,
            env_gain: 0.0,
            last_out_frame: vec![0.0; 16],
            latency_history: VecDeque::with_capacity(64),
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
        self.prev_tail_frame.clear();
        self.prev_rate = 0;
        self.prev_channels = 0;
        self.prev_end_secs = 0.0;
        self.pending_carry = 0.0;
        self.wsola.reset();
        self.env_gain = 0.0;
        self.last_out_frame.fill(0.0);
        self.latency_history.clear();
    }

    /// Computes the exact audible media timestamp `hw_latency_secs` of wall-clock audio prior to
    /// the start of the current callback buffer (`current_start_media`), accounting for the actual
    /// per-callback playback rates of samples still queued inside the WASAPI hardware ring buffer.
    fn record_and_resolve_audible_pts(
        &mut self,
        current_start_media: f64,
        cb_wall_secs: f64,
        current_rate: f64,
        hw_latency_secs: f64,
    ) -> f64 {
        if let Some(prev) = self.latency_history.back_mut() {
            if current_start_media >= prev.media_start {
                prev.media_end = current_start_media;
            }
        }

        let audible = if hw_latency_secs <= 1e-6 {
            current_start_media
        } else if self.latency_history.is_empty() {
            current_start_media - hw_latency_secs * current_rate
        } else {
            let mut rem = hw_latency_secs;
            let mut resolved = None;
            for seg in self.latency_history.iter().rev() {
                if seg.wall_secs <= 1e-9 {
                    continue;
                }
                if rem <= seg.wall_secs {
                    let frac_from_end = (rem / seg.wall_secs).clamp(0.0, 1.0);
                    resolved =
                        Some(seg.media_end - frac_from_end * (seg.media_end - seg.media_start));
                    rem = 0.0;
                    break;
                }
                rem -= seg.wall_secs;
            }
            if let Some(pts) = resolved {
                pts
            } else {
                let oldest = self.latency_history.front().unwrap();
                oldest.media_start - rem * oldest.rate
            }
        };

        if cb_wall_secs > 1e-9 {
            self.latency_history.push_back(LatencySegment {
                wall_secs: cb_wall_secs,
                media_start: current_start_media,
                media_end: current_start_media + cb_wall_secs * current_rate,
                rate: current_rate,
            });
            let mut total_wall: f64 = self.latency_history.iter().map(|s| s.wall_secs).sum();
            while self.latency_history.len() > 2 && total_wall > 1.25 {
                if let Some(dropped) = self.latency_history.pop_front() {
                    total_wall -= dropped.wall_secs;
                }
            }
        }

        audible
    }

    fn buffered_secs(&self) -> f64 {
        let chunks_secs: f64 = self
            .chunks
            .iter()
            .map(|c| {
                let rem = (c.audio.frames as f64 - c.read_pos).max(0.0);
                rem / f64::from(c.audio.sample_rate.max(1))
            })
            .sum();
        let wsola_secs = if self.wsola.dst_rate > 0 {
            let rem_in = (self.wsola.in_frames() as f64 - self.wsola.ideal_idx).max(0.0);
            (rem_in + (self.wsola.out_pts.len() as f64)) / f64::from(self.wsola.dst_rate)
        } else {
            0.0
        };
        chunks_secs + wsola_secs
    }

    fn pop_finished_front(&mut self) {
        let Some(done) = self.chunks.pop_front() else {
            return;
        };
        let src_rate = f64::from(done.audio.sample_rate.max(1));
        let overshoot = (done.read_pos - done.audio.frames as f64).max(0.0);
        let ch = usize::from(done.audio.channels.max(1));
        let last_start = (done.audio.frames - 1) * ch;
        self.prev_tail_frame.clear();
        if last_start + ch <= done.audio.samples_f32.len() {
            self.prev_tail_frame
                .extend_from_slice(&done.audio.samples_f32[last_start..last_start + ch]);
        }
        self.prev_rate = done.audio.sample_rate;
        self.prev_channels = done.audio.channels;
        self.prev_end_secs =
            (done.audio.pts_us as f64) / 1_000_000.0 + (done.audio.frames as f64) / src_rate;
        self.pending_carry = overshoot;
    }

    /// Pulls 1 pitch-preserved `1:1` PCM frame resampled into `(dst_rate, dst_channels)`.
    /// Returns `Some(true, pts_secs)` for decoded audio, `Some(false, pts_secs)` for delayed-audio
    /// lead-in silence (which must not stall clock), or `None` when queue is starved/empty.
    fn pull_one_1x_frame(
        &mut self,
        dst_rate: u32,
        dst_channels: u16,
        dst_frame: &mut [f32],
    ) -> Option<(bool, f64)> {
        let dst_ch = usize::from(dst_channels.max(1));
        let dst_dt_1x = 1.0 / f64::from(dst_rate.max(1));

        loop {
            let action = {
                let Some(front) = self.chunks.front() else {
                    return None;
                };
                if front.read_pos >= front.audio.frames as f64 {
                    0u8
                } else if !self.need_pts_anchor {
                    let chunk_end = (front.audio.pts_us as f64) / 1_000_000.0
                        + (front.audio.frames as f64)
                            / f64::from(front.audio.sample_rate.max(1));
                    if chunk_end <= self.media_secs - 0.045 {
                        1u8
                    } else {
                        2u8
                    }
                } else {
                    2u8
                }
            };
            match action {
                0 => self.pop_finished_front(),
                1 => {
                    self.chunks.pop_front();
                    self.prev_tail_frame.clear();
                    self.pending_carry = 0.0;
                }
                _ => break,
            }
        }

        if self.chunks.is_empty() {
            return None;
        }

        if self.pending_carry > 0.0 && self.chunks.front().is_some_and(|c| c.read_pos == 0.0) {
            let carry = std::mem::take(&mut self.pending_carry);
            let front = self.chunks.front_mut().unwrap();
            let chunk_pts = (front.audio.pts_us as f64) / 1_000_000.0;
            if (chunk_pts - self.prev_end_secs).abs() <= 0.005 {
                let rate_scale = if self.prev_rate > 0 {
                    f64::from(front.audio.sample_rate) / f64::from(self.prev_rate)
                } else {
                    1.0
                };
                let carried = carry * rate_scale;
                if carried < front.audio.frames as f64 {
                    front.read_pos = carried;
                }
            }
        } else {
            self.pending_carry = 0.0;
        }

        let (chunk_pts_secs, src_rate, pos_in_chunk_secs) = {
            let front = self.chunks.front().unwrap();
            let c_pts = (front.audio.pts_us as f64) / 1_000_000.0;
            let sr = f64::from(front.audio.sample_rate.max(1));
            (c_pts, sr, c_pts + front.read_pos / sr)
        };

        // Preserve delayed-audio lead-in silence without snapping media clock forward.
        if pos_in_chunk_secs > self.media_secs + 0.045 {
            dst_frame[..dst_ch].fill(0.0);
            let pts_now = self.media_secs;
            self.need_pts_anchor = false;
            self.media_secs += dst_dt_1x;
            return Some((false, pts_now));
        }

        if self.need_pts_anchor || (pos_in_chunk_secs - self.media_secs).abs() > 0.020 {
            if self.need_pts_anchor || pos_in_chunk_secs > self.media_secs + 0.020 {
                self.media_secs = pos_in_chunk_secs;
            } else if pos_in_chunk_secs < self.media_secs - 0.020 {
                let skip_frames = (self.media_secs - pos_in_chunk_secs) * src_rate;
                let front = self.chunks.front_mut().unwrap();
                front.read_pos += skip_frames;
            }
            self.need_pts_anchor = false;
        }

        let sample_pts = self.media_secs;
        let step_1x = src_rate / f64::from(dst_rate.max(1));

        let front = self.chunks.front().unwrap();
        let next_first_frame = self.chunks.get(1).and_then(|next| {
            let next_pts = (next.audio.pts_us as f64) / 1_000_000.0;
            let cur_end = chunk_pts_secs + (front.audio.frames as f64) / src_rate;
            if next.audio.channels == front.audio.channels
                && (next_pts - cur_end).abs() <= 0.005
                && next.audio.samples_f32.len() >= usize::from(next.audio.channels)
            {
                Some(&next.audio.samples_f32[..usize::from(next.audio.channels)])
            } else {
                None
            }
        });
        let prev_tail = if self.prev_channels == front.audio.channels
            && !self.prev_tail_frame.is_empty()
            && (chunk_pts_secs - self.prev_end_secs).abs() <= 0.005
        {
            Some(self.prev_tail_frame.as_slice())
        } else {
            None
        };

        resample_and_mix_frame(
            &front.audio.samples_f32,
            front.audio.frames,
            usize::from(front.audio.channels.max(1)),
            front.read_pos,
            step_1x,
            prev_tail,
            next_first_frame,
            &mut dst_frame[..dst_ch],
            dst_ch,
            1.0,
        );

        if let Some(front) = self.chunks.front_mut() {
            front.read_pos += step_1x;
        }
        self.media_secs += dst_dt_1x;
        Some((true, sample_pts))
    }

    fn refill_wsola_lookahead(&mut self, dst_rate: u32, dst_channels: u16, rate: f32) {
        let dst_ch = usize::from(dst_channels.max(1));
        self.wsola.configure(dst_rate, dst_ch);
        let needed = self.wsola.needed_lookahead_frames(rate);
        if self.wsola.in_frames() >= needed {
            return;
        }
        let mut frame_buf = std::mem::take(&mut self.wsola.tmp_frame);
        frame_buf.resize(dst_ch, 0.0);
        while self.wsola.in_frames() < needed {
            match self.pull_one_1x_frame(dst_rate, dst_channels, &mut frame_buf) {
                Some((has_audio, pts)) => {
                    if !has_audio && self.wsola.in_frames() == 0 && self.wsola.out_pts.is_empty() {
                        // Delayed audio silence goes straight to out_pcm so WSOLA doesn't stretch zeros.
                        self.wsola.out_pcm.extend(frame_buf.iter().copied());
                        self.wsola.out_pts.push_back(pts);
                    } else {
                        self.wsola.push_in_frame(&frame_buf, pts);
                    }
                }
                None => break,
            }
        }
        self.wsola.tmp_frame = frame_buf;
    }

    /// Renders `out_frames` interleaved `f32` samples at `(dst_rate, dst_channels)` with
    /// pitch-preserving `rate` speed factor, `gain`, and anti-click fade envelope.
    fn render_f32(
        &mut self,
        dst: &mut [f32],
        dst_rate: u32,
        dst_channels: u16,
        playing: bool,
        rate: f32,
        gain: f32,
    ) -> Option<f64> {
        let dst_ch = usize::from(dst_channels.max(1));
        let out_frames = dst.len() / dst_ch;
        let fade_frames = ((dst_rate.max(8_000) * FADE_MS) / 1000).max(1) as f32;
        let fade_step = 1.0f32 / fade_frames;

        if self.last_out_frame.len() < dst_ch {
            self.last_out_frame.resize(dst_ch, 0.0);
        }

        // Smooth 5ms fade-out on pause transition so WASAPI never emits a hard-cut click/pop.
        if !playing {
            if self.was_playing && self.env_gain > 0.0 && gain > 0.0 {
                for frame_idx in 0..out_frames {
                    let out_base = frame_idx * dst_ch;
                    self.env_gain = (self.env_gain - fade_step).max(0.0);
                    let eff = gain * self.env_gain;
                    for c in 0..dst_ch {
                        dst[out_base + c] = (self.last_out_frame[c] * eff).clamp(-1.0, 1.0);
                    }
                    if self.env_gain <= 0.0 {
                        dst[(frame_idx + 1) * dst_ch..].fill(0.0);
                        break;
                    }
                }
            } else {
                self.env_gain = 0.0;
                dst.fill(0.0);
            }
            self.was_playing = false;
            return None;
        }

        if !self.was_playing {
            self.env_gain = 0.0;
        }
        self.was_playing = true;

        let mut first_media_secs: Option<f64> = None;
        let mut scratch = [0.0f32; 16];
        let ch_used = dst_ch.min(scratch.len());

        for frame_idx in 0..out_frames {
            let out_base = frame_idx * dst_ch;
            self.refill_wsola_lookahead(dst_rate, dst_channels, rate);
            let pts_opt = self.wsola.pop_output_frame(&mut scratch[..ch_used], rate);
            match pts_opt {
                Some(pts) => {
                    if first_media_secs.is_none() {
                        first_media_secs = Some(pts);
                    }
                    self.env_gain = (self.env_gain + fade_step).min(1.0);
                    let eff = if gain <= 0.0 { 0.0 } else { gain * self.env_gain };
                    for c in 0..ch_used {
                        self.last_out_frame[c] = scratch[c];
                        dst[out_base + c] = if eff <= 0.0 {
                            0.0
                        } else {
                            (scratch[c] * eff).clamp(-1.0, 1.0)
                        };
                    }
                    for c in ch_used..dst_ch {
                        dst[out_base + c] = 0.0;
                    }
                }
                None => {
                    // Underrun/EOF: ramp remaining tail down smoothly instead of abrupt pop.
                    self.env_gain = (self.env_gain - fade_step).max(0.0);
                    let eff = if gain <= 0.0 { 0.0 } else { gain * self.env_gain };
                    for c in 0..dst_ch {
                        dst[out_base + c] = if eff <= 0.0 {
                            0.0
                        } else {
                            (self.last_out_frame[c] * eff).clamp(-1.0, 1.0)
                        };
                    }
                }
            }
        }

        first_media_secs
    }
}

#[inline]
fn read_src_sample(
    samples: &[f32],
    frames: usize,
    src_ch: usize,
    idx: isize,
    ch: usize,
    prev_tail: Option<&[f32]>,
    next_first: Option<&[f32]>,
) -> f32 {
    if idx < 0 {
        if idx == -1 {
            if let Some(tail) = prev_tail {
                return tail[ch];
            }
        }
        return samples[ch];
    }
    let u = idx as usize;
    if u >= frames {
        if u == frames {
            if let Some(next) = next_first {
                return next[ch];
            }
        }
        return samples[(frames - 1) * src_ch + ch];
    }
    samples[u * src_ch + ch]
}

#[inline]
fn catmull_rom_f32(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    let w0 = -0.5 * t + t2 - 0.5 * t3;
    let w1 = 1.0 - 2.5 * t2 + 1.5 * t3;
    let w2 = 0.5 * t + 2.0 * t2 - 1.5 * t3;
    let w3 = -0.5 * t2 + 0.5 * t3;
    w0 * p0 + w1 * p1 + w2 * p2 + w3 * p3
}

#[allow(clippy::too_many_arguments)]
fn resample_and_mix_frame(
    samples: &[f32],
    frames: usize,
    src_ch: usize,
    read_pos: f64,
    step: f64,
    prev_tail: Option<&[f32]>,
    next_first: Option<&[f32]>,
    dst_frame: &mut [f32],
    dst_ch: usize,
    gain: f32,
) {
    let mut mixed_src = [0.0f32; 16];
    let ch_used = src_ch.min(mixed_src.len());

    if step > 1.05 {
        // Anti-aliased multi-tap box/tent decimation when downsampling (e.g. 96kHz -> 48kHz or 2x..4x speed).
        let taps = (step.ceil() as usize).clamp(2, 8);
        let half_w = 0.5 * step;
        let sub_step = step / (taps as f64);
        let inv_taps = 1.0f32 / (taps as f32);
        for c in 0..ch_used {
            let mut acc = 0.0f32;
            for t in 0..taps {
                let p = (read_pos - half_w + ((t as f64) + 0.5) * sub_step).max(0.0);
                let i0 = (p.floor() as isize).clamp(0, (frames - 1) as isize);
                let i1 = i0 + 1;
                let frac = (p - (i0 as f64)) as f32;
                let s0 = read_src_sample(samples, frames, src_ch, i0, c, prev_tail, next_first);
                let s1 = read_src_sample(samples, frames, src_ch, i1, c, prev_tail, next_first);
                acc += s0 + (s1 - s0) * frac;
            }
            mixed_src[c] = acc * inv_taps;
        }
    } else {
        // 4-tap Catmull-Rom cubic interpolation for high-fidelity 44.1k->48k & 0.25x-1x playback.
        let i0 = (read_pos.floor() as isize).clamp(0, (frames - 1) as isize);
        let frac = (read_pos - (i0 as f64)).clamp(0.0, 1.0) as f32;
        for c in 0..ch_used {
            let p0 = read_src_sample(samples, frames, src_ch, i0 - 1, c, prev_tail, next_first);
            let p1 = read_src_sample(samples, frames, src_ch, i0, c, prev_tail, next_first);
            let p2 = read_src_sample(samples, frames, src_ch, i0 + 1, c, prev_tail, next_first);
            let p3 = read_src_sample(samples, frames, src_ch, i0 + 2, c, prev_tail, next_first);
            mixed_src[c] = catmull_rom_f32(p0, p1, p2, p3, frac).clamp(-1.5, 1.5);
        }
    }

    if src_ch == dst_ch {
        for c in 0..dst_ch {
            let v = if c < ch_used { mixed_src[c] } else { 0.0 };
            dst_frame[c] = v * gain;
        }
        return;
    }

    if src_ch == 1 {
        let m = mixed_src[0] * gain;
        dst_frame[..dst_ch].fill(m);
        return;
    }

    if dst_ch == 1 {
        let (l, r) = downmix_to_stereo(&mixed_src[..ch_used]);
        dst_frame[0] = 0.5 * (l + r) * gain;
        return;
    }

    if dst_ch == 2 {
        let (l, r) = downmix_to_stereo(&mixed_src[..ch_used]);
        dst_frame[0] = (l * gain).clamp(-1.0, 1.0);
        dst_frame[1] = (r * gain).clamp(-1.0, 1.0);
        return;
    }

    for (c, out) in dst_frame.iter_mut().enumerate() {
        *out = if c < ch_used { mixed_src[c] * gain } else { 0.0 };
    }
}

/// ITU-R BS.775 / ATSC multi-channel -> stereo downmix assuming WAVE/Symphonia canonical channel order:
/// 3ch: FL, FR, FC
/// 4ch: FL, FR, RL, RR
/// 5ch: FL, FR, FC, RL, RR
/// 5.1 (6ch): FL, FR, FC, LFE, RL, RR
/// 6.1 (7ch): FL, FR, FC, LFE, RC, SL, SR
/// 7.1 (8ch): FL, FR, FC, LFE, RL, RR, SL, SR
#[inline]
fn downmix_to_stereo(src: &[f32]) -> (f32, f32) {
    const SQRT1_2: f32 = 0.70710677;
    match src.len() {
        0 => (0.0, 0.0),
        1 => (src[0], src[0]),
        2 => (src[0], src[1]),
        3 => {
            // FL, FR, FC
            let c = SQRT1_2 * src[2];
            let norm = 1.0 / (1.0 + SQRT1_2);
            ((src[0] + c) * norm, (src[1] + c) * norm)
        }
        4 => {
            // FL, FR, RL, RR
            let norm = 1.0 / (1.0 + SQRT1_2);
            (
                (src[0] + SQRT1_2 * src[2]) * norm,
                (src[1] + SQRT1_2 * src[3]) * norm,
            )
        }
        5 => {
            // FL, FR, FC, RL, RR
            let c = SQRT1_2 * src[2];
            let norm = 1.0 / (1.0 + 2.0 * SQRT1_2);
            (
                (src[0] + c + SQRT1_2 * src[3]) * norm,
                (src[1] + c + SQRT1_2 * src[4]) * norm,
            )
        }
        6 => {
            // FL, FR, FC, LFE, RL, RR
            let c = SQRT1_2 * src[2] + 0.25 * src[3];
            let norm = 1.0 / (1.0 + 2.0 * SQRT1_2 + 0.25);
            (
                (src[0] + c + SQRT1_2 * src[4]) * norm,
                (src[1] + c + SQRT1_2 * src[5]) * norm,
            )
        }
        7 => {
            // FL, FR, FC, LFE, RC, SL, SR
            let c = SQRT1_2 * src[2] + 0.25 * src[3] + 0.5 * src[4];
            let norm = 1.0 / (1.0 + 2.0 * SQRT1_2 + 0.75);
            (
                (src[0] + c + SQRT1_2 * src[5]) * norm,
                (src[1] + c + SQRT1_2 * src[6]) * norm,
            )
        }
        _ => {
            // 7.1 (8ch+): FL, FR, FC, LFE, RL, RR, SL, SR
            let c = SQRT1_2 * src[2] + 0.25 * src[3];
            let sur_l = SQRT1_2 * (src[4] + src[6]);
            let sur_r = SQRT1_2 * (src[5] + src[7]);
            let norm = 1.0 / (1.0 + 3.0 * SQRT1_2 + 0.25);
            ((src[0] + c + sur_l) * norm, (src[1] + c + sur_r) * norm)
        }
    }
}

pub struct AudioPlayer {
    clock: MasterClock,
    queue: Arc<Mutex<AudioQueue>>,
    _stream: Option<Stream>,
    device_sample_rate: Option<u32>,
    device_channels: Option<u16>,
    device_name: Option<String>,
    disconnected: Arc<AtomicBool>,
    forced_headless: bool,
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
        let queue = Arc::new(Mutex::new(AudioQueue::new()));
        Self::open_with_queue(clock, queue)
    }

    fn open_with_queue(clock: MasterClock, queue: Arc<Mutex<AudioQueue>>) -> Result<Self> {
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

        let disconnected = Arc::new(AtomicBool::new(false));
        let stream = build_cpal_stream(
            &device,
            &config,
            sample_format,
            clock.clone(),
            Arc::clone(&queue),
            Arc::clone(&disconnected),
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
            disconnected,
            forced_headless: false,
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
                disconnected: Arc::new(AtomicBool::new(false)),
                forced_headless: true,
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
                    disconnected: Arc::new(AtomicBool::new(false)),
                    forced_headless: false,
                }
            }
        }
    }

    /// Attempts to re-open the default WASAPI output endpoint if the player started without
    /// speakers or the previous USB/Bluetooth endpoint disconnected (unless forced headless).
    pub fn ensure_output_stream(&mut self) {
        if self.forced_headless || self.has_hardware_output() {
            return;
        }
        if let Ok(rebuilt) = Self::open_with_queue(self.clock.clone(), Arc::clone(&self.queue)) {
            tracing::info!(
                device = rebuilt.device_name.as_deref().unwrap_or("default"),
                "recovered WASAPI audio output stream"
            );
            *self = rebuilt;
        }
    }

    pub fn has_hardware_output(&self) -> bool {
        self._stream.is_some() && !self.disconnected.load(Ordering::Acquire)
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected.load(Ordering::Acquire)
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
    disconnected: Arc<AtomicBool>,
    dst_rate: u32,
    dst_channels: u16,
) -> Result<Stream> {
    let clock_for_err = clock.clone();
    let err_fn = move |err| {
        disconnected.store(true, Ordering::Release);
        clock_for_err.clear_audio_sync();
        tracing::warn!(error = %err, "WASAPI audio stream error; switching to monotonic clock fallback");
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
    let playing = clock.is_playing();
    let epoch = clock.epoch();
    let rate = clock.rate();
    let gain = clock.effective_gain();

    let audible_pts = {
        let mut q = queue.lock();
        if q.epoch != epoch {
            q.flush(0.0, epoch);
        }
        if !playing {
            q.latency_history.clear();
        }
        let target_rate = f64::from(rate).clamp(0.25, 4.0);
        let pts = q.render_f32(out, dst_rate, dst_channels, playing, rate, gain);
        if playing {
            if let Some(start_media_secs) = pts {
                let out_frames = out.len() / usize::from(dst_channels.max(1));
                let cb_secs = (out_frames as f64) / f64::from(dst_rate.max(1));
                Some(q.record_and_resolve_audible_pts(
                    start_media_secs,
                    cb_secs,
                    target_rate,
                    hw_latency_secs,
                ))
            } else {
                q.latency_history.clear();
                None
            }
        } else {
            None
        }
    };

    if !playing {
        return;
    }

    match audible_pts {
        Some(audible_now) => {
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

    #[test]
    fn downmix_51_and_71_preserves_center_dialogue_and_surrounds() {
        let clock = MasterClock::new();
        clock.play();
        let queue = Mutex::new(AudioQueue::new());
        // 5.1 frame: silent FL/FR, strong Center (ch2=0.8), Rear Left (ch4=0.4), Rear Right (ch5=0.2)
        // Use 512 frames (~10.7ms) so 320-frame render clears the 5ms anti-click fade-in cleanly.
        let mut s51 = vec![0.0f32; 6 * 512];
        for f in 0..512 {
            s51[f * 6 + 2] = 0.8;
            s51[f * 6 + 4] = 0.4;
            s51[f * 6 + 5] = 0.2;
        }
        queue.lock().push(DecodedAudio {
            samples_f32: s51,
            sample_rate: 48_000,
            channels: 6,
            pts_us: 0,
            frames: 512,
        });
        let mut out = vec![0.0f32; 320 * 2];
        render_into_f32_slice(&mut out, &clock, &queue, 48_000, 2, 0.0);
        let l51 = out[out.len() - 2];
        let r51 = out[out.len() - 1];
        assert!(l51 > 0.20 && l51 <= 1.0, "5.1 L downmix lost center: {l51}");
        assert!(r51 > 0.15 && l51 > r51, "5.1 R downmix unexpected: L={l51} R={r51}");

        // 7.1 frame with Side Left/Right (ch6/ch7) active
        let mut s71 = vec![0.0f32; 8 * 512];
        for f in 0..512 {
            s71[f * 8 + 2] = 0.5;
            s71[f * 8 + 6] = 0.6;
        }
        queue.lock().flush(0.0, clock.epoch());
        queue.lock().push(DecodedAudio {
            samples_f32: s71,
            sample_rate: 48_000,
            channels: 8,
            pts_us: 0,
            frames: 512,
        });
        render_into_f32_slice(&mut out, &clock, &queue, 48_000, 2, 0.0);
        let l71 = out[out.len() - 2];
        let r71 = out[out.len() - 1];
        assert!(l71 > r71 + 0.05, "7.1 Side Left not mixed properly: L={l71} R={r71}");
    }

    #[test]
    fn resampler_preserves_continuity_across_chunks_and_late_audio_delay() {
        let clock = MasterClock::new();
        clock.play();
        let queue = Mutex::new(AudioQueue::new());

        // Delayed audio starting at +0.500s while playback starts at 0.000s:
        // must output silence first and NOT snap clock forward to 0.500s.
        queue.lock().flush(0.0, 0);
        queue.lock().push(make_chunk(500_000, 48_000, 2, 1024, 0.6));
        let mut out = vec![0.0f32; 480 * 2];
        render_into_f32_slice(&mut out, &clock, &queue, 48_000, 2, 0.0);
        assert!(out.iter().all(|&s| s == 0.0), "late audio played early instead of silence");
        assert!(clock.position_secs() < 0.05, "clock snapped forward on delayed audio: {}", clock.position_secs());

        // 44.1kHz -> 48kHz & 4x rate continuity across two contiguous chunks
        clock.seek(0.0);
        clock.set_rate(4.0);
        let ep = clock.epoch();
        queue.lock().flush(0.0, ep);
        let c1 = make_chunk(0, 44_100, 2, 1024, 0.5);
        let c2_pts = ((1024i128 * 1_000_000) / 44_100) as i64;
        let c2 = make_chunk(c2_pts, 44_100, 2, 1024, 0.5);
        queue.lock().push(c1);
        queue.lock().push(c2);
        render_into_f32_slice(&mut out, &clock, &queue, 48_000, 2, 0.0);
        // Expected average ~ 0.5 across steady DC signal with zero click/dropouts at chunk join
        assert!((out[out.len() - 2] - 0.5).abs() < 0.02, "sample dropout/drift at chunk join: {}", out[out.len() - 2]);
    }

    fn push_sine_stream(queue: &Mutex<AudioQueue>, sample_rate: u32, freq_hz: f32, total_secs: f64) {
        let frames_per_chunk = 1024usize;
        let total_frames = (total_secs * f64::from(sample_rate)).round() as usize;
        let mut written = 0usize;
        while written < total_frames {
            let n = frames_per_chunk.min(total_frames - written);
            let mut samples = Vec::with_capacity(n * 2);
            for i in 0..n {
                let t = ((written + i) as f64) / f64::from(sample_rate);
                let v = (2.0 * std::f64::consts::PI * f64::from(freq_hz) * t).sin() as f32 * 0.6;
                samples.push(v);
                samples.push(v);
            }
            let pts_us = ((written as i128 * 1_000_000) / i128::from(sample_rate)) as i64;
            queue.lock().push(DecodedAudio {
                samples_f32: samples,
                sample_rate,
                channels: 2,
                pts_us,
                frames: n,
            });
            written += n;
        }
    }

    fn estimate_freq_hz(samples: &[f32], ch: usize, sample_rate: u32) -> f64 {
        // Count upward zero-crossings skipping initial 20ms fade-in/seed
        let skip = (sample_rate as usize / 50).min(samples.len() / ch);
        let n = samples.len() / ch;
        let mut crossings = Vec::new();
        for f in (skip + 1)..n {
            let prev = samples[(f - 1) * ch];
            let curr = samples[f * ch];
            if prev < 0.0 && curr >= 0.0 {
                let frac = (-prev) / (curr - prev).max(1e-6);
                crossings.push((f - 1) as f64 + f64::from(frac));
            }
        }
        if crossings.len() < 4 {
            return 0.0;
        }
        let span = crossings.last().unwrap() - crossings.first().unwrap();
        ((crossings.len() - 1) as f64 * f64::from(sample_rate)) / span
    }

    #[test]
    fn wsola_preserves_pitch_across_fast_forward_and_slow_rates() {
        for &rate in &[0.5f32, 1.5, 2.0, 3.0] {
            let clock = MasterClock::new();
            clock.play();
            clock.set_rate(rate);
            let queue = Mutex::new(AudioQueue::new());
            push_sine_stream(&queue, 48_000, 440.0, 2.0);

            // Render 300ms of output callbacks (30 x 10ms)
            let mut rendered = Vec::new();
            let mut cb = vec![0.0f32; 480 * 2];
            for _ in 0..30 {
                render_into_f32_slice(&mut cb, &clock, &queue, 48_000, 2, 0.0);
                rendered.extend_from_slice(&cb);
            }

            let measured_hz = estimate_freq_hz(&rendered, 2, 48_000);
            assert!(
                (measured_hz - 440.0).abs() < 20.0,
                "rate={rate} shifted pitch to {measured_hz:.1} Hz instead of preserving ~440 Hz"
            );

            // Clock should advance ~ 0.30 * rate seconds cleanly
            let expected_pos = 0.30 * f64::from(rate);
            let actual_pos = clock.position_secs();
            assert!(
                (actual_pos - expected_pos).abs() < 0.06,
                "rate={rate} clock drift: actual={actual_pos:.3}s expected={expected_pos:.3}s"
            );
        }
    }

    #[test]
    fn transition_and_pause_resume_have_no_hard_click_discontinuities() {
        let clock = MasterClock::new();
        clock.play();
        let queue = Mutex::new(AudioQueue::new());
        push_sine_stream(&queue, 48_000, 330.0, 3.0);

        let mut prev_tail = 0.0f32;
        let mut max_step_during_transition = 0.0f32;
        let mut cb = vec![0.0f32; 480 * 2];

        // 1. Play 1.0x -> switch to 3.0x (simulate ArrowRight hold) -> release back to 1.0x
        for step in 0..30 {
            if step == 8 {
                clock.set_rate(3.0);
            } else if step == 18 {
                clock.set_rate(1.0);
            }
            render_into_f32_slice(&mut cb, &clock, &queue, 48_000, 2, 0.0);
            for f in 0..480 {
                let s = cb[f * 2];
                let d = (s - prev_tail).abs();
                if step > 0 {
                    max_step_during_transition = max_step_during_transition.max(d);
                }
                prev_tail = s;
            }
        }
        // Natural max slew of 330Hz 0.6-amp sine at 48kHz is ~0.026/sample; click step would exceed 0.3+
        assert!(
            max_step_during_transition < 0.15,
            "audible click across 1x<->3x rate switch: max_step={max_step_during_transition:.4}"
        );

        // 2. Pause fade-out must ramp to 0.0 without instant hard drop
        clock.pause();
        render_into_f32_slice(&mut cb, &clock, &queue, 48_000, 2, 0.0);
        let pause_jump = (cb[0] - prev_tail).abs();
        assert!(pause_jump < 0.15, "hard pause pop detected: jump={pause_jump:.4}");
        assert!(cb[cb.len() - 1].abs() < 1e-6, "pause fade did not settle cleanly to silence");

        // 3. Resume fade-in starts from near zero cleanly
        clock.play();
        render_into_f32_slice(&mut cb, &clock, &queue, 48_000, 2, 0.0);
        assert!(cb[0].abs() < 0.05, "hard resume pop detected: first sample={}", cb[0]);
    }

    #[test]
    fn rate_drop_3x_to_half_and_hw_latency_transition_remain_monotonic() {
        let clock = MasterClock::new();
        clock.set_rate(1.0);
        clock.play();
        let queue = Mutex::new(AudioQueue::new());
        push_sine_stream(&queue, 48_000, 440.0, 5.0);

        let mut cb = vec![0.0f32; 480 * 2];
        let hw_latency = 0.032; // 32ms WASAPI ring buffer
        let mut prev_pos = 0.0f64;

        for step in 0..45 {
            if step == 10 {
                clock.set_rate(3.0);
            } else if step == 22 {
                clock.set_rate(0.5);
            } else if step == 34 {
                clock.set_rate(1.0);
            }
            render_into_f32_slice(&mut cb, &clock, &queue, 48_000, 2, hw_latency);
            if step >= 4 {
                let pos = clock.position_secs();
                assert!(
                    pos + 0.005 >= prev_pos,
                    "MasterClock jumped backward at step={step} (rate={}): {prev_pos:.4}s -> {pos:.4}s",
                    clock.rate()
                );
                prev_pos = pos;
            }
        }
    }
}

