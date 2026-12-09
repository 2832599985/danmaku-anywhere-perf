use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

use cuda_types::ColorMatrix;
use matroska_demuxer::{Frame as MkvFrame, MatroskaFile, TrackType as MkvTrackType};
use parking_lot::Mutex;
use symphonia_core::audio::Channels;
use symphonia_core::codecs::audio::well_known::*;
use symphonia_core::codecs::audio::{AudioCodecId, AudioCodecParameters};

use crate::error::{NvdecError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerFormat {
    Mp4,
    Mkv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Vp9,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    Aac,
    Mp3,
    Mp2,
    Mp1,
    Ac3,
    Eac3,
    Flac,
    Vorbis,
    Opus,
    Alac,
    PcmS16Le,
    PcmS16Be,
    PcmS24Le,
    PcmS24Be,
    PcmS32Le,
    PcmS32Be,
    PcmF32Le,
    PcmF32Be,
    PcmF64Le,
    PcmF64Be,
    PcmU8,
}

impl AudioCodec {
    pub fn to_symphonia_codec_id(self) -> AudioCodecId {
        match self {
            Self::Aac => CODEC_ID_AAC,
            Self::Mp3 => CODEC_ID_MP3,
            Self::Mp2 => CODEC_ID_MP2,
            Self::Mp1 => CODEC_ID_MP1,
            Self::Ac3 => CODEC_ID_AC3,
            Self::Eac3 => CODEC_ID_EAC3,
            Self::Flac => CODEC_ID_FLAC,
            Self::Vorbis => CODEC_ID_VORBIS,
            Self::Opus => CODEC_ID_OPUS,
            Self::Alac => CODEC_ID_ALAC,
            Self::PcmS16Le => CODEC_ID_PCM_S16LE,
            Self::PcmS16Be => CODEC_ID_PCM_S16BE,
            Self::PcmS24Le => CODEC_ID_PCM_S24LE,
            Self::PcmS24Be => CODEC_ID_PCM_S24BE,
            Self::PcmS32Le => CODEC_ID_PCM_S32LE,
            Self::PcmS32Be => CODEC_ID_PCM_S32BE,
            Self::PcmF32Le => CODEC_ID_PCM_F32LE,
            Self::PcmF32Be => CODEC_ID_PCM_F32BE,
            Self::PcmF64Le => CODEC_ID_PCM_F64LE,
            Self::PcmF64Be => CODEC_ID_PCM_F64BE,
            Self::PcmU8 => CODEC_ID_PCM_U8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
}

#[derive(Debug, Clone)]
pub struct VideoTrackInfo {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub fps_num: u32,
    pub fps_den: u32,
    pub duration_us: i64,
    pub color: ColorMatrix,
    pub has_explicit_color: bool,
    pub bit_depth: u8,
    pub extradata_annexb: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct AudioTrackInfo {
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: Option<u32>,
    pub extra_data: Vec<u8>,
    pub codec_delay_ns: u64,
    pub seek_pre_roll_ns: u64,
}

impl AudioTrackInfo {
    pub fn to_symphonia_params(&self) -> AudioCodecParameters {
        let mut params = AudioCodecParameters::new();
        params.for_codec(self.codec.to_symphonia_codec_id());
        if self.sample_rate > 0 {
            params.with_sample_rate(self.sample_rate);
        }
        if self.channels > 0 {
            params.with_channels(channels_from_count(self.channels));
        }
        if let Some(bits) = self.bits_per_sample {
            params.with_bits_per_sample(bits);
            params.with_bits_per_coded_sample(bits);
        }
        if !self.extra_data.is_empty() {
            params.with_extra_data(self.extra_data.clone().into_boxed_slice());
        }
        params
    }
}

fn channels_from_count(count: u16) -> Channels {
    use symphonia_core::audio::Position;
    match count {
        1 => Channels::Positioned(Position::FRONT_LEFT),
        2 => Channels::Positioned(Position::FRONT_LEFT | Position::FRONT_RIGHT),
        3 => Channels::Positioned(Position::FRONT_LEFT | Position::FRONT_RIGHT | Position::FRONT_CENTER),
        4 => Channels::Positioned(
            Position::FRONT_LEFT | Position::FRONT_RIGHT | Position::REAR_LEFT | Position::REAR_RIGHT,
        ),
        5 => Channels::Positioned(
            Position::FRONT_LEFT
                | Position::FRONT_RIGHT
                | Position::FRONT_CENTER
                | Position::REAR_LEFT
                | Position::REAR_RIGHT,
        ),
        6 => Channels::Positioned(
            Position::FRONT_LEFT
                | Position::FRONT_RIGHT
                | Position::FRONT_CENTER
                | Position::LFE1
                | Position::REAR_LEFT
                | Position::REAR_RIGHT,
        ),
        7 => Channels::Positioned(
            Position::FRONT_LEFT
                | Position::FRONT_RIGHT
                | Position::FRONT_CENTER
                | Position::LFE1
                | Position::REAR_CENTER
                | Position::SIDE_LEFT
                | Position::SIDE_RIGHT,
        ),
        8 => Channels::Positioned(
            Position::FRONT_LEFT
                | Position::FRONT_RIGHT
                | Position::FRONT_CENTER
                | Position::LFE1
                | Position::REAR_LEFT
                | Position::REAR_RIGHT
                | Position::SIDE_LEFT
                | Position::SIDE_RIGHT,
        ),
        n => Channels::Discrete(n),
    }
}

#[derive(Debug, Clone)]
pub struct MediaInfo {
    pub container: ContainerFormat,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_us: i64,
    pub codec: VideoCodec,
    pub color: ColorMatrix,
    pub has_audio: bool,
    pub video: VideoTrackInfo,
    pub audio: Option<AudioTrackInfo>,
}

#[derive(Debug, Clone)]
pub struct DemuxPacket {
    pub stream_kind: StreamKind,
    pub data: Vec<u8>,
    pub pts_us: i64,
    pub dts_us: i64,
    pub duration_us: i64,
    pub is_keyframe: bool,
    pub is_discontinuity: bool,
}

enum DemuxBackend {
    Mp4(Mp4Demuxer),
    Mkv(MkvDemuxer),
}

pub struct Demuxer {
    info: MediaInfo,
    backend: DemuxBackend,
}

impl Demuxer {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let format = detect_container_format(path)?;
        match format {
            ContainerFormat::Mp4 => {
                let mp4 = Mp4Demuxer::open(path)?;
                let info = mp4.info().clone();
                Ok(Self {
                    info,
                    backend: DemuxBackend::Mp4(mp4),
                })
            }
            ContainerFormat::Mkv => {
                let mkv = MkvDemuxer::open(path)?;
                let info = mkv.info().clone();
                Ok(Self {
                    info,
                    backend: DemuxBackend::Mkv(mkv),
                })
            }
        }
    }

    pub fn info(&self) -> &MediaInfo {
        &self.info
    }

    pub fn width(&self) -> u32 {
        self.info.width
    }

    pub fn height(&self) -> u32 {
        self.info.height
    }

    pub fn fps(&self) -> f64 {
        self.info.fps
    }

    pub fn duration_us(&self) -> i64 {
        self.info.duration_us
    }

    pub fn codec(&self) -> VideoCodec {
        self.info.codec
    }

    pub fn color(&self) -> ColorMatrix {
        self.info.color
    }

    pub fn has_audio(&self) -> bool {
        self.info.has_audio
    }

    pub fn audio_info(&self) -> Option<&AudioTrackInfo> {
        self.info.audio.as_ref()
    }

    pub fn video_info(&self) -> &VideoTrackInfo {
        &self.info.video
    }

    /// Reads the next video packet in decode order without disturbing audio packet ordering.
    pub fn next_video_packet(&mut self) -> Result<Option<DemuxPacket>> {
        match &mut self.backend {
            DemuxBackend::Mp4(m) => m.next_video_packet(),
            DemuxBackend::Mkv(m) => m.next_video_packet(),
        }
    }

    /// Reads the next audio packet without disturbing video packet ordering.
    pub fn next_audio_packet(&mut self) -> Result<Option<DemuxPacket>> {
        match &mut self.backend {
            DemuxBackend::Mp4(m) => m.next_audio_packet(),
            DemuxBackend::Mkv(m) => m.next_audio_packet(),
        }
    }

    /// Reads the next interleaved packet (earliest DTS/PTS across tracks).
    pub fn next_packet(&mut self) -> Result<Option<DemuxPacket>> {
        match &mut self.backend {
            DemuxBackend::Mp4(m) => m.next_interleaved_packet(),
            DemuxBackend::Mkv(m) => m.next_interleaved_packet(),
        }
    }

    /// Keyframe-accurate seek to the latest keyframe at or before `target_us`.
    /// Returns the presentation timestamp (`pts_us`) of the landed video keyframe.
    pub fn seek(&mut self, target_us: i64) -> Result<i64> {
        match &mut self.backend {
            DemuxBackend::Mp4(m) => m.seek(target_us),
            DemuxBackend::Mkv(m) => m.seek(target_us),
        }
    }

    /// Disables audio packet demuxing and drops any buffered audio packets (used when no
    /// compatible software/MFT audio decoder is available so interleaved containers never
    /// accumulate unconsumed audio packets in RAM).
    pub fn disable_audio(&mut self) {
        match &mut self.backend {
            DemuxBackend::Mp4(m) => m.disable_audio(),
            DemuxBackend::Mkv(m) => m.disable_audio(),
        }
    }
}

fn detect_container_format(path: &Path) -> Result<ContainerFormat> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 16];
    let n = file.read(&mut header)?;
    if n >= 4 && header[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return Ok(ContainerFormat::Mkv);
    }
    if n >= 8 && (&header[4..8] == b"ftyp" || &header[4..8] == b"moov" || &header[4..8] == b"wide" || &header[4..8] == b"free" || &header[4..8] == b"mdat") {
        return Ok(ContainerFormat::Mp4);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" | "mov" => Ok(ContainerFormat::Mp4),
        "mkv" | "webm" => Ok(ContainerFormat::Mkv),
        _ => Err(NvdecError::Unsupported(format!(
            "unrecognized media container: {}",
            path.display()
        ))),
    }
}

// ============================================================================
// Annex-B & Bitstream Helpers
// ============================================================================

const START_CODE_4: [u8; 4] = [0x00, 0x00, 0x00, 0x01];

fn is_annexb_prefixed(data: &[u8]) -> bool {
    data.starts_with(&[0x00, 0x00, 0x01]) || data.starts_with(&START_CODE_4)
}

#[derive(Debug, Clone)]
struct ParsedAvcConfig {
    extradata_annexb: Vec<u8>,
    nal_length_size: usize,
    bit_depth: u8,
}

fn parse_avcc(data: &[u8]) -> Result<ParsedAvcConfig> {
    if is_annexb_prefixed(data) {
        return Ok(ParsedAvcConfig {
            extradata_annexb: data.to_vec(),
            nal_length_size: 0,
            bit_depth: 8,
        });
    }
    if data.len() < 7 {
        return Err(NvdecError::InvalidContainer("avcC shorter than 7 bytes".into()));
    }
    let profile_idc = data[1];
    let nal_length_size = ((data[4] & 0x03) + 1) as usize;
    let num_sps = (data[5] & 0x1F) as usize;
    let mut pos = 6usize;
    let mut annexb = Vec::with_capacity(data.len() + 32);

    for _ in 0..num_sps {
        if pos + 2 > data.len() {
            return Err(NvdecError::InvalidContainer("truncated avcC SPS length".into()));
        }
        let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2;
        if pos + len > data.len() {
            return Err(NvdecError::InvalidContainer("truncated avcC SPS payload".into()));
        }
        annexb.extend_from_slice(&START_CODE_4);
        annexb.extend_from_slice(&data[pos..pos + len]);
        pos += len;
    }

    if pos >= data.len() {
        return Err(NvdecError::InvalidContainer("truncated avcC PPS count".into()));
    }
    let num_pps = data[pos] as usize;
    pos += 1;

    for _ in 0..num_pps {
        if pos + 2 > data.len() {
            return Err(NvdecError::InvalidContainer("truncated avcC PPS length".into()));
        }
        let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2;
        if pos + len > data.len() {
            return Err(NvdecError::InvalidContainer("truncated avcC PPS payload".into()));
        }
        annexb.extend_from_slice(&START_CODE_4);
        annexb.extend_from_slice(&data[pos..pos + len]);
        pos += len;
    }

    let mut bit_depth = 8u8;
    if matches!(profile_idc, 100 | 110 | 122 | 144) && pos + 4 <= data.len() {
        bit_depth = 8 + (data[pos + 1] & 0x07);
        let num_sps_ext = data[pos + 3] as usize;
        pos += 4;
        for _ in 0..num_sps_ext {
            if pos + 2 > data.len() {
                break;
            }
            let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            if pos + len > data.len() {
                break;
            }
            annexb.extend_from_slice(&START_CODE_4);
            annexb.extend_from_slice(&data[pos..pos + len]);
            pos += len;
        }
    }

    Ok(ParsedAvcConfig {
        extradata_annexb: annexb,
        nal_length_size,
        bit_depth,
    })
}

#[derive(Debug, Clone)]
struct ParsedHevcConfig {
    extradata_annexb: Vec<u8>,
    nal_length_size: usize,
    bit_depth: u8,
}

fn parse_hvcc(data: &[u8]) -> Result<ParsedHevcConfig> {
    if is_annexb_prefixed(data) {
        return Ok(ParsedHevcConfig {
            extradata_annexb: data.to_vec(),
            nal_length_size: 0,
            bit_depth: 8,
        });
    }
    if data.len() < 23 {
        return Err(NvdecError::InvalidContainer("hvcC shorter than 23 bytes".into()));
    }
    let bit_depth = 8 + (data[17] & 0x07);
    let nal_length_size = ((data[21] & 0x03) + 1) as usize;
    let num_arrays = data[22] as usize;
    let mut pos = 23usize;
    let mut annexb = Vec::with_capacity(data.len() + 64);

    for _ in 0..num_arrays {
        if pos + 3 > data.len() {
            return Err(NvdecError::InvalidContainer("truncated hvcC array header".into()));
        }
        let num_nalus = u16::from_be_bytes([data[pos + 1], data[pos + 2]]) as usize;
        pos += 3;
        for _ in 0..num_nalus {
            if pos + 2 > data.len() {
                return Err(NvdecError::InvalidContainer("truncated hvcC NALU length".into()));
            }
            let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            if pos + len > data.len() {
                return Err(NvdecError::InvalidContainer("truncated hvcC NALU payload".into()));
            }
            annexb.extend_from_slice(&START_CODE_4);
            annexb.extend_from_slice(&data[pos..pos + len]);
            pos += len;
        }
    }

    Ok(ParsedHevcConfig {
        extradata_annexb: annexb,
        nal_length_size,
        bit_depth,
    })
}

#[derive(Debug, Clone)]
struct ParsedAv1Config {
    config_obus: Vec<u8>,
    bit_depth: u8,
}

fn parse_av1c(data: &[u8]) -> Result<ParsedAv1Config> {
    if data.len() < 4 {
        return Err(NvdecError::InvalidContainer("av1C shorter than 4 bytes".into()));
    }
    let high_bitdepth = (data[2] & 0x40) != 0;
    let twelve_bit = (data[2] & 0x20) != 0;
    let bit_depth = if twelve_bit {
        12
    } else if high_bitdepth {
        10
    } else {
        8
    };
    Ok(ParsedAv1Config {
        config_obus: data[4..].to_vec(),
        bit_depth,
    })
}

fn convert_packet_to_annexb(
    codec: VideoCodec,
    raw: &[u8],
    nal_length_size: usize,
    extradata_annexb: &[u8],
    inject_extradata: bool,
) -> Result<(Vec<u8>, bool)> {
    match codec {
        VideoCodec::H264 | VideoCodec::Hevc => {
            if nal_length_size == 0 || (is_annexb_prefixed(raw) && !looks_like_length_prefixed(raw, nal_length_size)) {
                let (has_param, is_idr) = scan_annexb_nalus(codec, raw);
                let mut out = Vec::with_capacity(
                    raw.len() + if inject_extradata && !has_param { extradata_annexb.len() } else { 0 },
                );
                if inject_extradata && !has_param && !extradata_annexb.is_empty() {
                    out.extend_from_slice(extradata_annexb);
                }
                out.extend_from_slice(raw);
                return Ok((out, is_idr));
            }

            let mut out = Vec::with_capacity(raw.len() + extradata_annexb.len() + 32);
            let mut pos = 0usize;
            let mut has_param = false;
            let mut is_idr = false;
            let mut body_start = 0usize;

            // Reserve space if we might inject extradata later, or scan first in a fast pass.
            let mut nalu_slices: Vec<&[u8]> = Vec::with_capacity(8);
            while pos + nal_length_size <= raw.len() {
                let len = read_be_len(&raw[pos..pos + nal_length_size]);
                pos += nal_length_size;
                if len == 0 {
                    continue;
                }
                if pos + len > raw.len() {
                    // Fallback if a malformed trailing packet actually holds Annex-B bytes
                    if pos == nal_length_size && is_annexb_prefixed(raw) {
                        let (hp, idr) = scan_annexb_nalus(codec, raw);
                        if inject_extradata && !hp && !extradata_annexb.is_empty() {
                            out.extend_from_slice(extradata_annexb);
                        }
                        out.extend_from_slice(raw);
                        return Ok((out, idr));
                    }
                    return Err(NvdecError::InvalidContainer(format!(
                        "length-prefixed NALU exceeds packet bounds ({} + {} > {})",
                        pos,
                        len,
                        raw.len()
                    )));
                }
                let nalu = &raw[pos..pos + len];
                let (p, k) = classify_nalu(codec, nalu[0]);
                has_param |= p;
                is_idr |= k;
                nalu_slices.push(nalu);
                pos += len;
                body_start += 4 + len;
            }

            let _ = body_start;
            if inject_extradata && !has_param && !extradata_annexb.is_empty() {
                out.extend_from_slice(extradata_annexb);
            }
            for nalu in nalu_slices {
                out.extend_from_slice(&START_CODE_4);
                out.extend_from_slice(nalu);
            }
            Ok((out, is_idr))
        }
        VideoCodec::Av1 => {
            let has_seq_hdr = av1_has_sequence_header(raw);
            let is_idr = av1_is_keyframe_obu(raw);
            if inject_extradata && !has_seq_hdr && !extradata_annexb.is_empty() {
                let mut out = Vec::with_capacity(extradata_annexb.len() + raw.len());
                out.extend_from_slice(extradata_annexb);
                out.extend_from_slice(raw);
                Ok((out, is_idr))
            } else {
                Ok((raw.to_vec(), is_idr))
            }
        }
        VideoCodec::Vp9 => Ok((raw.to_vec(), vp9_is_keyframe(raw))),
    }
}

fn vp9_is_keyframe(raw: &[u8]) -> bool {
    if raw.is_empty() {
        return false;
    }
    let b0 = raw[0];
    let frame_marker = (b0 >> 6) & 0x03;
    if frame_marker != 2 {
        return false;
    }
    let profile = ((b0 >> 5) & 0x01) | (((b0 >> 4) & 0x01) << 1);
    let (show_existing, frame_type) = if profile == 3 {
        ((b0 & 0x04) != 0, (b0 >> 1) & 0x01)
    } else {
        ((b0 & 0x08) != 0, (b0 >> 2) & 0x01)
    };
    !show_existing && frame_type == 0
}

#[inline]
fn read_be_len(bytes: &[u8]) -> usize {
    let mut val = 0usize;
    for &b in bytes {
        val = (val << 8) | (b as usize);
    }
    val
}

fn looks_like_length_prefixed(raw: &[u8], nal_length_size: usize) -> bool {
    if !(1..=4).contains(&nal_length_size) || raw.len() <= nal_length_size {
        return false;
    }
    let mut pos = 0usize;
    let mut count = 0usize;
    while pos < raw.len() {
        if pos + nal_length_size > raw.len() {
            return false;
        }
        let len = read_be_len(&raw[pos..pos + nal_length_size]);
        pos += nal_length_size;
        if len == 0 {
            continue;
        }
        if pos + len > raw.len() {
            return false;
        }
        pos += len;
        count += 1;
    }
    count > 0 && pos == raw.len()
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn bits_left(&self) -> usize {
        self.data.len().saturating_mul(8).saturating_sub(self.bit_pos)
    }

    fn read_bit(&mut self) -> Option<u32> {
        if self.bits_left() == 0 {
            return None;
        }
        let byte = self.data[self.bit_pos >> 3];
        let shift = 7 - (self.bit_pos & 7);
        self.bit_pos += 1;
        Some(u32::from((byte >> shift) & 1))
    }

    fn read_bits(&mut self, n: usize) -> Option<u32> {
        if n > 32 || self.bits_left() < n {
            return None;
        }
        let mut val = 0u32;
        for _ in 0..n {
            val = (val << 1) | self.read_bit()?;
        }
        Some(val)
    }

    fn skip_bits(&mut self, n: usize) -> Option<()> {
        if self.bits_left() < n {
            return None;
        }
        self.bit_pos += n;
        Some(())
    }

    fn read_ue(&mut self) -> Option<u32> {
        let mut zeros = 0usize;
        while self.read_bit()? == 0 {
            zeros += 1;
            if zeros > 30 {
                return None;
            }
        }
        let tail = if zeros > 0 { self.read_bits(zeros)? } else { 0 };
        Some(((1u32 << zeros) - 1) + tail)
    }
}

fn annexb_to_rbsp_nalus(extradata_annexb: &[u8]) -> Vec<Vec<u8>> {
    let mut nalus = Vec::new();
    let mut starts = Vec::new();
    let mut i = 0usize;
    while i + 3 < extradata_annexb.len() {
        if extradata_annexb[i..].starts_with(&START_CODE_4) {
            starts.push(i + 4);
            i += 4;
        } else if extradata_annexb[i..].starts_with(&[0, 0, 1]) {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    for (idx, &s) in starts.iter().enumerate() {
        let end = if idx + 1 < starts.len() {
            let next_s = starts[idx + 1];
            if next_s >= 4 && extradata_annexb[next_s - 4..next_s] == START_CODE_4 {
                next_s - 4
            } else {
                next_s - 3
            }
        } else {
            extradata_annexb.len()
        };
        if s >= end {
            continue;
        }
        let raw = &extradata_annexb[s..end];
        let mut rbsp = Vec::with_capacity(raw.len());
        let mut zeros = 0usize;
        for &b in raw {
            if zeros >= 2 && b == 0x03 {
                zeros = 0;
                continue;
            }
            rbsp.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        nalus.push(rbsp);
    }
    nalus
}

fn skip_hevc_scaling_list_data(br: &mut BitReader<'_>) -> Option<()> {
    for size_id in 0..4usize {
        let count = if size_id == 3 { 2 } else { 6 };
        for _ in 0..count {
            let pred_mode = br.read_bit()?;
            if pred_mode == 0 {
                let _ = br.read_ue()?;
            } else {
                let coef_num = 64usize.min(1usize << (4 + (size_id << 1)));
                if size_id > 1 {
                    let _ = br.read_ue()?;
                }
                for _ in 0..coef_num {
                    let _ = br.read_ue()?;
                }
            }
        }
    }
    Some(())
}

fn skip_hevc_st_ref_pic_sets(br: &mut BitReader<'_>, num_sets: usize) -> Option<()> {
    let mut num_delta_pocs: Vec<usize> = Vec::with_capacity(num_sets);
    for st_idx in 0..num_sets {
        let inter_pred = if st_idx != 0 { br.read_bit()? } else { 0 };
        if inter_pred == 1 {
            let delta_idx_m1 = if st_idx == num_sets { br.read_ue()? as usize } else { 0 };
            let ref_idx = st_idx.checked_sub(delta_idx_m1 + 1)?;
            let ref_num = *num_delta_pocs.get(ref_idx)?;
            let _ = br.read_bit()?;
            let _ = br.read_ue()?;
            let mut count = 0usize;
            for _ in 0..=ref_num {
                let used = br.read_bit()?;
                let use_delta = if used == 0 { br.read_bit()? } else { 1 };
                if used != 0 || use_delta != 0 {
                    count += 1;
                }
            }
            num_delta_pocs.push(count);
        } else {
            let n_neg = br.read_ue()? as usize;
            let n_pos = br.read_ue()? as usize;
            for _ in 0..(n_neg + n_pos) {
                let _ = br.read_ue()?;
                let _ = br.read_bit()?;
            }
            num_delta_pocs.push(n_neg + n_pos);
        }
    }
    Some(())
}

fn extract_hevc_sps_vui_color(extradata_annexb: &[u8], height: u32) -> Option<ColorMatrix> {
    for rbsp in annexb_to_rbsp_nalus(extradata_annexb) {
        if rbsp.len() < 16 || ((rbsp[0] >> 1) & 0x3F) != 33 {
            continue;
        }
        let mut br = BitReader::new(&rbsp[2..]);
        let _vps_id = br.read_bits(4)?;
        let max_sub_layers_m1 = br.read_bits(3)? as usize;
        let _nested = br.read_bit()?;
        br.skip_bits(96)?;
        if max_sub_layers_m1 > 0 {
            let mut flags = Vec::with_capacity(max_sub_layers_m1);
            for _ in 0..max_sub_layers_m1 {
                flags.push((br.read_bit()?, br.read_bit()?));
            }
            if max_sub_layers_m1 < 8 {
                br.skip_bits((8 - max_sub_layers_m1) * 2)?;
            }
            for (pp, lp) in flags {
                if pp != 0 {
                    br.skip_bits(88)?;
                }
                if lp != 0 {
                    br.skip_bits(8)?;
                }
            }
        }
        let _sps_id = br.read_ue()?;
        let chroma = br.read_ue()?;
        if chroma == 3 {
            let _ = br.read_bit()?;
        }
        let _w = br.read_ue()?;
        let _h = br.read_ue()?;
        if br.read_bit()? == 1 {
            for _ in 0..4 {
                let _ = br.read_ue()?;
            }
        }
        let _bd_y = br.read_ue()?;
        let _bd_c = br.read_ue()?;
        let log2_poc = br.read_ue()? + 4;
        let sub_order = br.read_bit()?;
        let start = if sub_order != 0 { 0 } else { max_sub_layers_m1 };
        for _ in start..=max_sub_layers_m1 {
            let _ = br.read_ue()?;
            let _ = br.read_ue()?;
            let _ = br.read_ue()?;
        }
        for _ in 0..6 {
            let _ = br.read_ue()?;
        }
        if br.read_bit()? == 1 && br.read_bit()? == 1 {
            skip_hevc_scaling_list_data(&mut br)?;
        }
        br.skip_bits(2)?;
        if br.read_bit()? == 1 {
            br.skip_bits(8)?;
            let _ = br.read_ue()?;
            let _ = br.read_ue()?;
            br.skip_bits(1)?;
        }
        let num_st_rps = br.read_ue()? as usize;
        skip_hevc_st_ref_pic_sets(&mut br, num_st_rps)?;
        if br.read_bit()? == 1 {
            let num_lt = br.read_ue()? as usize;
            for _ in 0..num_lt {
                br.skip_bits(log2_poc as usize + 1)?;
            }
        }
        br.skip_bits(2)?;
        if br.read_bit()? != 1 {
            continue;
        }
        if br.read_bit()? == 1 {
            let idc = br.read_bits(8)?;
            if idc == 255 {
                br.skip_bits(32)?;
            }
        }
        if br.read_bit()? == 1 {
            br.skip_bits(1)?;
        }
        if br.read_bit()? == 1 {
            br.skip_bits(3)?;
            let full_range = br.read_bit()? != 0;
            if br.read_bit()? == 1 {
                let primaries = br.read_bits(8)? as u16;
                let transfer = br.read_bits(8)? as u16;
                let matrix = br.read_bits(8)? as u16;
                return Some(color_matrix_from_cicp(
                    primaries, transfer, matrix, full_range, height,
                ));
            }
        }
    }
    None
}

#[inline]
fn classify_nalu(codec: VideoCodec, first_byte: u8) -> (bool, bool) {
    match codec {
        VideoCodec::H264 => {
            let nalu_type = first_byte & 0x1F;
            let is_param = matches!(nalu_type, 7 | 8);
            let is_idr = nalu_type == 5;
            (is_param, is_idr)
        }
        VideoCodec::Hevc => {
            let nalu_type = (first_byte >> 1) & 0x3F;
            let is_param = matches!(nalu_type, 32..=34);
            let is_idr = matches!(nalu_type, 16..=21);
            (is_param, is_idr)
        }
        _ => (false, false),
    }
}

fn scan_annexb_nalus(codec: VideoCodec, data: &[u8]) -> (bool, bool) {
    let mut has_param = false;
    let mut is_idr = false;
    let mut i = 0usize;
    while i + 3 < data.len() {
        let sc_len = if data[i..].starts_with(&START_CODE_4) {
            4
        } else if data[i..].starts_with(&[0x00, 0x00, 0x01]) {
            3
        } else {
            i += 1;
            continue;
        };
        let nalu_start = i + sc_len;
        if nalu_start < data.len() {
            let (p, k) = classify_nalu(codec, data[nalu_start]);
            has_param |= p;
            is_idr |= k;
        }
        i = nalu_start + 1;
    }
    (has_param, is_idr)
}

fn av1_has_sequence_header(data: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < data.len() {
        let hdr = data[pos];
        let obu_type = (hdr >> 3) & 0x0F;
        if obu_type == 1 {
            return true;
        }
        let has_ext = (hdr & 0x04) != 0;
        let has_size = (hdr & 0x02) != 0;
        pos += 1 + usize::from(has_ext);
        if !has_size {
            break;
        }
        let Some((sz, leb_len)) = read_leb128(&data[pos..]) else {
            break;
        };
        pos = pos.saturating_add(leb_len).saturating_add(sz as usize);
    }
    false
}

fn av1_is_keyframe_obu(data: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < data.len() {
        let hdr = data[pos];
        let obu_type = (hdr >> 3) & 0x0F;
        let has_ext = (hdr & 0x04) != 0;
        let has_size = (hdr & 0x02) != 0;
        pos += 1 + usize::from(has_ext);
        let payload_start = if has_size {
            let Some((_, leb_len)) = read_leb128(&data[pos..]) else {
                break;
            };
            pos + leb_len
        } else {
            pos
        };
        // OBU_FRAME (6) or OBU_FRAME_HEADER (3): when show_existing_frame == 0,
        // frame_type is the next 2 bits (0 = KEY_FRAME, 2 = INTRA_ONLY_FRAME).
        if matches!(obu_type, 3 | 6) && payload_start < data.len() {
            let b = data[payload_start];
            let show_existing = (b & 0x80) != 0;
            if !show_existing {
                let frame_type = (b >> 5) & 0x03;
                return frame_type == 0;
            }
        }
        if !has_size {
            break;
        }
        let Some((sz, leb_len)) = read_leb128(&data[pos..]) else {
            break;
        };
        pos = pos.saturating_add(leb_len).saturating_add(sz as usize);
    }
    false
}

fn read_leb128(data: &[u8]) -> Option<(u64, usize)> {
    let mut val = 0u64;
    for (i, &b) in data.iter().take(8).enumerate() {
        val |= u64::from(b & 0x7F) << (i * 7);
        if (b & 0x80) == 0 {
            return Some((val, i + 1));
        }
    }
    None
}

pub(crate) fn color_matrix_from_cicp(
    primaries: u16,
    transfer: u16,
    matrix: u16,
    full_range: bool,
    height: u32,
) -> ColorMatrix {
    match transfer {
        16 => {
            return if full_range {
                ColorMatrix::Bt2020PqFull
            } else {
                ColorMatrix::Bt2020PqLimited
            };
        }
        18 => {
            return if full_range {
                ColorMatrix::Bt2020HlgFull
            } else {
                ColorMatrix::Bt2020HlgLimited
            };
        }
        _ => {}
    }

    match matrix {
        5 | 6 => {
            if full_range {
                ColorMatrix::Bt601Full
            } else {
                ColorMatrix::Bt601Limited
            }
        }
        9 | 10 => {
            if full_range {
                ColorMatrix::Bt2020Full
            } else {
                ColorMatrix::Bt2020Limited
            }
        }
        1 => {
            if full_range {
                ColorMatrix::Bt709Full
            } else {
                ColorMatrix::Bt709Limited
            }
        }
        _ => match primaries {
            9 => {
                if full_range {
                    ColorMatrix::Bt2020Full
                } else {
                    ColorMatrix::Bt2020Limited
                }
            }
            4..=6 => {
                if full_range {
                    ColorMatrix::Bt601Full
                } else {
                    ColorMatrix::Bt601Limited
                }
            }
            1 => {
                if full_range {
                    ColorMatrix::Bt709Full
                } else {
                    ColorMatrix::Bt709Limited
                }
            }
            _ => {
                if height < 720 {
                    if full_range {
                        ColorMatrix::Bt601Full
                    } else {
                        ColorMatrix::Bt601Limited
                    }
                } else if full_range {
                    ColorMatrix::Bt709Full
                } else {
                    ColorMatrix::Bt709Limited
                }
            }
        },
    }
}

// ============================================================================
// ISO-BMFF (MP4 / M4V / MOV) Demuxer
// ============================================================================

#[derive(Debug, Clone)]
struct Mp4Sample {
    offset: u64,
    size: u32,
    pts_us: i64,
    dts_us: i64,
    duration_us: i64,
    is_keyframe: bool,
}

#[derive(Debug, Clone)]
struct ParsedMp4Track {
    track_id: u32,
    tkhd_enabled: bool,
    handler: [u8; 4],
    timescale: u32,
    duration_ticks: u64,
    tkhd_width: u32,
    tkhd_height: u32,
    edit_empty_ticks_movie: i64,
    edit_media_time: i64,
    video_desc: Option<Mp4VideoDesc>,
    audio_desc: Option<Mp4AudioDesc>,
    stts: Vec<(u32, u32)>,
    ctts: Vec<(u32, i64)>,
    stsc: Vec<(u32, u32, u32)>,
    stsz: Vec<u32>,
    stco: Vec<u64>,
    stss: Option<Vec<u32>>,
}

#[derive(Debug, Clone)]
struct Mp4VideoDesc {
    codec: VideoCodec,
    width: u32,
    height: u32,
    nal_length_size: usize,
    extradata_annexb: Vec<u8>,
    bit_depth: u8,
    color: Option<ColorMatrix>,
}

#[derive(Debug, Clone)]
struct Mp4AudioDesc {
    codec: AudioCodec,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: Option<u32>,
    extra_data: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
struct TrexDefaults {
    track_id: u32,
    default_sample_duration: u32,
    default_sample_size: u32,
    default_sample_flags: u32,
}

struct Mp4Demuxer {
    info: MediaInfo,
    video_reader: BufReader<File>,
    audio_reader: Option<BufReader<File>>,
    video_samples: Vec<Mp4Sample>,
    audio_samples: Vec<Mp4Sample>,
    nal_length_size: usize,
    video_cursor: usize,
    audio_cursor: usize,
    video_need_extradata: bool,
    video_discontinuity: bool,
    audio_discontinuity: bool,
}

impl Mp4Demuxer {
    fn open(path: &Path) -> Result<Self> {
        let mut file = BufReader::new(File::open(path)?);
        let file_len = file.seek(SeekFrom::End(0))?;
        file.seek(SeekFrom::Start(0))?;

        let mut mvhd_timescale = 1000u32;
        let mut mvhd_duration = 0u64;
        let mut mehd_duration_movie = 0u64;
        let mut tracks: Vec<ParsedMp4Track> = Vec::new();
        let mut trex_list: Vec<TrexDefaults> = Vec::new();
        let mut moof_ranges: Vec<(u64, u64)> = Vec::new();

        let mut pos = 0u64;
        while pos + 8 <= file_len {
            let Some((box_type, payload_start, box_end)) = read_box_header(&mut file, pos, file_len)? else {
                break;
            };
            match &box_type {
                b"moov" => {
                    parse_moov(
                        &mut file,
                        payload_start,
                        box_end,
                        &mut mvhd_timescale,
                        &mut mvhd_duration,
                        &mut mehd_duration_movie,
                        &mut tracks,
                        &mut trex_list,
                    )?;
                }
                b"moof" => {
                    moof_ranges.push((pos, box_end));
                }
                _ => {}
            }
            pos = box_end;
        }

        let video_track_idx = tracks
            .iter()
            .position(|t| t.tkhd_enabled && &t.handler == b"vide" && t.video_desc.is_some())
            .or_else(|| {
                tracks
                    .iter()
                    .position(|t| &t.handler == b"vide" && t.video_desc.is_some())
            })
            .ok_or_else(|| NvdecError::Unsupported("MP4 contains no supported video track".into()))?;
        let audio_track_idx = tracks
            .iter()
            .position(|t| t.tkhd_enabled && &t.handler == b"soun" && t.audio_desc.is_some())
            .or_else(|| {
                tracks
                    .iter()
                    .position(|t| &t.handler == b"soun" && t.audio_desc.is_some())
            });

        let video_track = &tracks[video_track_idx];
        let vdesc = video_track
            .video_desc
            .as_ref()
            .ok_or_else(|| NvdecError::InvalidContainer("missing video descriptor".into()))?;

        let mut video_samples = build_stbl_samples(video_track, mvhd_timescale, true)?;
        let mut audio_samples = if let Some(aidx) = audio_track_idx {
            build_stbl_samples(&tracks[aidx], mvhd_timescale, false)?
        } else {
            Vec::new()
        };

        // Append any fragmented MP4 (`moof`) samples if present.
        if !moof_ranges.is_empty() {
            let v_tid = video_track.track_id;
            let a_tid = audio_track_idx.map(|i| tracks[i].track_id);
            let v_edit_offset_us = track_edit_offset_us(video_track, mvhd_timescale);
            let a_edit_offset_us = audio_track_idx
                .map(|i| track_edit_offset_us(&tracks[i], mvhd_timescale))
                .unwrap_or(0);
            let mut v_dts_raw = video_samples
                .last()
                .map(|s| s.dts_us + s.duration_us - v_edit_offset_us)
                .unwrap_or(0);
            let mut a_dts_raw = audio_samples
                .last()
                .map(|s| s.dts_us + s.duration_us - a_edit_offset_us)
                .unwrap_or(0);
            for (moof_start, moof_end) in moof_ranges {
                parse_moof_samples(
                    &mut file,
                    moof_start,
                    moof_end,
                    &tracks,
                    &trex_list,
                    v_tid,
                    a_tid,
                    v_edit_offset_us,
                    a_edit_offset_us,
                    &mut v_dts_raw,
                    &mut a_dts_raw,
                    &mut video_samples,
                    &mut audio_samples,
                )?;
            }
        }

        let width = if vdesc.width > 0 { vdesc.width } else { video_track.tkhd_width };
        let height = if vdesc.height > 0 { vdesc.height } else { video_track.tkhd_height };
        let audio_end_us = audio_samples
            .iter()
            .map(|s| s.pts_us.saturating_add(s.duration_us.max(0)))
            .max()
            .unwrap_or(0);
        let duration_us = compute_mp4_duration_us(
            video_track,
            &video_samples,
            mvhd_timescale,
            mvhd_duration,
            mehd_duration_movie,
        )
        .max(audio_end_us);
        let (fps, fps_num, fps_den) = compute_mp4_fps(&video_samples, video_track.timescale, &video_track.stts, duration_us);
        let has_explicit_color = vdesc.color.is_some();
        let color = vdesc.color.unwrap_or_else(|| {
            if vdesc.bit_depth > 8 {
                ColorMatrix::Bt709Limited
            } else {
                color_matrix_from_cicp(0, 0, 0, false, height)
            }
        });

        let video_info = VideoTrackInfo {
            codec: vdesc.codec,
            width,
            height,
            fps,
            fps_num,
            fps_den,
            duration_us,
            color,
            has_explicit_color,
            bit_depth: vdesc.bit_depth,
            extradata_annexb: vdesc.extradata_annexb.clone(),
        };

        let audio_info = audio_track_idx.and_then(|idx| {
            tracks[idx].audio_desc.as_ref().map(|adesc| AudioTrackInfo {
                codec: adesc.codec,
                sample_rate: adesc.sample_rate,
                channels: adesc.channels,
                bits_per_sample: adesc.bits_per_sample,
                extra_data: adesc.extra_data.clone(),
                codec_delay_ns: 0,
                seek_pre_roll_ns: 0,
            })
        });

        let info = MediaInfo {
            container: ContainerFormat::Mp4,
            width,
            height,
            fps,
            duration_us,
            codec: video_info.codec,
            color,
            has_audio: audio_info.is_some() && !audio_samples.is_empty(),
            video: video_info,
            audio: audio_info,
        };

        let video_reader = BufReader::new(File::open(path)?);
        let audio_reader = if info.has_audio {
            Some(BufReader::new(File::open(path)?))
        } else {
            None
        };

        Ok(Self {
            info,
            video_reader,
            audio_reader,
            video_samples,
            audio_samples,
            nal_length_size: vdesc.nal_length_size,
            video_cursor: 0,
            audio_cursor: 0,
            video_need_extradata: true,
            video_discontinuity: false,
            audio_discontinuity: false,
        })
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn next_video_packet(&mut self) -> Result<Option<DemuxPacket>> {
        let Some(sample) = self.video_samples.get(self.video_cursor).cloned() else {
            return Ok(None);
        };
        self.video_cursor += 1;

        self.video_reader.seek(SeekFrom::Start(sample.offset))?;
        let mut raw = vec![0u8; sample.size as usize];
        self.video_reader.read_exact(&mut raw)?;

        let inject = self.video_need_extradata || sample.is_keyframe;
        let (data, detected_idr) = convert_packet_to_annexb(
            self.info.codec,
            &raw,
            self.nal_length_size,
            &self.info.video.extradata_annexb,
            inject,
        )?;
        self.video_need_extradata = false;
        let is_discontinuity = std::mem::take(&mut self.video_discontinuity);

        Ok(Some(DemuxPacket {
            stream_kind: StreamKind::Video,
            data,
            pts_us: sample.pts_us,
            dts_us: sample.dts_us,
            duration_us: sample.duration_us,
            is_keyframe: sample.is_keyframe || detected_idr,
            is_discontinuity,
        }))
    }

    fn next_audio_packet(&mut self) -> Result<Option<DemuxPacket>> {
        let Some(reader) = self.audio_reader.as_mut() else {
            return Ok(None);
        };
        let Some(sample) = self.audio_samples.get(self.audio_cursor).cloned() else {
            return Ok(None);
        };
        self.audio_cursor += 1;

        reader.seek(SeekFrom::Start(sample.offset))?;
        let mut data = vec![0u8; sample.size as usize];
        reader.read_exact(&mut data)?;
        let is_discontinuity = std::mem::take(&mut self.audio_discontinuity);

        Ok(Some(DemuxPacket {
            stream_kind: StreamKind::Audio,
            data,
            pts_us: sample.pts_us,
            dts_us: sample.dts_us,
            duration_us: sample.duration_us,
            is_keyframe: true,
            is_discontinuity,
        }))
    }

    fn next_interleaved_packet(&mut self) -> Result<Option<DemuxPacket>> {
        let v_dts = self.video_samples.get(self.video_cursor).map(|s| s.dts_us);
        let a_dts = self.audio_samples.get(self.audio_cursor).map(|s| s.dts_us);
        match (v_dts, a_dts) {
            (Some(vd), Some(ad)) => {
                if vd <= ad {
                    self.next_video_packet()
                } else {
                    self.next_audio_packet()
                }
            }
            (Some(_), None) => self.next_video_packet(),
            (None, Some(_)) => self.next_audio_packet(),
            (None, None) => Ok(None),
        }
    }

    fn seek(&mut self, target_us: i64) -> Result<i64> {
        if self.video_samples.is_empty() {
            return Ok(0);
        }
        let target = target_us.max(0);
        // Pick the latest keyframe whose PTS <= target_us (falling back to index 0).
        // Note: video_samples are in DTS order, so scan keyframes rather than assuming monotonic PTS.
        let mut best_idx = 0usize;
        let mut best_pts = i64::MIN;
        for (idx, s) in self.video_samples.iter().enumerate() {
            if s.is_keyframe && s.pts_us <= target && s.pts_us >= best_pts {
                best_pts = s.pts_us;
                best_idx = idx;
            }
        }
        if best_pts == i64::MIN {
            best_idx = self
                .video_samples
                .iter()
                .position(|s| s.is_keyframe)
                .unwrap_or(0);
        }
        let landed_pts_us = self.video_samples[best_idx].pts_us;
        self.video_cursor = best_idx;
        self.video_need_extradata = true;
        self.video_discontinuity = true;

        if !self.audio_samples.is_empty() {
            const MP4_AUDIO_PREROLL_US: i64 = 80_000;
            let audio_target = landed_pts_us.max(0);
            let preroll_target = audio_target.saturating_sub(MP4_AUDIO_PREROLL_US);
            let last_end_us = self
                .audio_samples
                .last()
                .map(|s| s.pts_us + s.duration_us.max(1))
                .unwrap_or(0);
            if audio_target >= last_end_us {
                self.audio_cursor = self.audio_samples.len();
            } else {
                let idx = self
                    .audio_samples
                    .partition_point(|s| s.pts_us <= preroll_target)
                    .saturating_sub(1);
                self.audio_cursor = idx;
            }
            self.audio_discontinuity = true;
        }
        Ok(landed_pts_us)
    }

    fn disable_audio(&mut self) {
        self.audio_reader = None;
        self.audio_samples.clear();
        self.audio_cursor = 0;
    }
}

fn read_box_header<R: Read + Seek>(
    reader: &mut R,
    pos: u64,
    parent_end: u64,
) -> Result<Option<([u8; 4], u64, u64)>> {
    if pos + 8 > parent_end {
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(pos))?;
    let mut hdr = [0u8; 8];
    reader.read_exact(&mut hdr)?;
    let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
    let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];
    let (payload_start, total_size) = if size32 == 1 {
        if pos + 16 > parent_end {
            return Ok(None);
        }
        let mut ext = [0u8; 8];
        reader.read_exact(&mut ext)?;
        let size64 = u64::from_be_bytes(ext);
        if size64 < 16 {
            return Err(NvdecError::InvalidContainer("invalid 64-bit box size".into()));
        }
        (pos + 16, size64)
    } else if size32 == 0 {
        (pos + 8, parent_end - pos)
    } else if size32 < 8 {
        return Err(NvdecError::InvalidContainer("invalid box size < 8".into()));
    } else {
        (pos + 8, size32)
    };
    let box_end = pos.saturating_add(total_size).min(parent_end);
    if box_end < payload_start {
        return Ok(None);
    }
    Ok(Some((box_type, payload_start, box_end)))
}

fn read_box_bytes<R: Read + Seek>(reader: &mut R, start: u64, end: u64) -> Result<Vec<u8>> {
    let len = (end - start) as usize;
    reader.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

fn parse_moov<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    mvhd_timescale: &mut u32,
    mvhd_duration: &mut u64,
    mehd_duration_movie: &mut u64,
    tracks: &mut Vec<ParsedMp4Track>,
    trex_list: &mut Vec<TrexDefaults>,
) -> Result<()> {
    let mut pos = start;
    while let Some((box_type, pstart, bend)) = read_box_header(reader, pos, end)? {
        match &box_type {
            b"mvhd" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 20 {
                    let version = data[0];
                    if version == 0 && data.len() >= 20 {
                        *mvhd_timescale = u32::from_be_bytes([data[12], data[13], data[14], data[15]]).max(1);
                        let d = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
                        *mvhd_duration = if d == u32::MAX { 0 } else { u64::from(d) };
                    } else if version == 1 && data.len() >= 32 {
                        *mvhd_timescale = u32::from_be_bytes([data[20], data[21], data[22], data[23]]).max(1);
                        let d = u64::from_be_bytes(data[24..32].try_into().unwrap_or([0; 8]));
                        *mvhd_duration = if d == u64::MAX { 0 } else { d };
                    }
                }
            }
            b"trak" => {
                if let Some(track) = parse_trak(reader, pstart, bend)? {
                    tracks.push(track);
                }
            }
            b"mvex" => {
                parse_mvex(reader, pstart, bend, mehd_duration_movie, trex_list)?;
            }
            _ => {}
        }
        pos = bend;
    }
    Ok(())
}

fn parse_mvex<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    mehd_duration_movie: &mut u64,
    trex_list: &mut Vec<TrexDefaults>,
) -> Result<()> {
    let mut pos = start;
    while let Some((box_type, pstart, bend)) = read_box_header(reader, pos, end)? {
        match &box_type {
            b"mehd" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if !data.is_empty() {
                    let version = data[0];
                    if version == 0 && data.len() >= 8 {
                        let d = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                        if d != u32::MAX {
                            *mehd_duration_movie = u64::from(d);
                        }
                    } else if version == 1 && data.len() >= 12 {
                        let d = u64::from_be_bytes(data[4..12].try_into().unwrap_or([0; 8]));
                        if d != u64::MAX {
                            *mehd_duration_movie = d;
                        }
                    }
                }
            }
            b"trex" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 24 {
                    trex_list.push(TrexDefaults {
                        track_id: u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
                        default_sample_duration: u32::from_be_bytes([data[12], data[13], data[14], data[15]]),
                        default_sample_size: u32::from_be_bytes([data[16], data[17], data[18], data[19]]),
                        default_sample_flags: u32::from_be_bytes([data[20], data[21], data[22], data[23]]),
                    });
                }
            }
            _ => {}
        }
        pos = bend;
    }
    Ok(())
}

fn parse_trak<R: Read + Seek>(reader: &mut R, start: u64, end: u64) -> Result<Option<ParsedMp4Track>> {
    let mut track = ParsedMp4Track {
        track_id: 0,
        tkhd_enabled: true,
        handler: [0; 4],
        timescale: 1000,
        duration_ticks: 0,
        tkhd_width: 0,
        tkhd_height: 0,
        edit_empty_ticks_movie: 0,
        edit_media_time: 0,
        video_desc: None,
        audio_desc: None,
        stts: Vec::new(),
        ctts: Vec::new(),
        stsc: Vec::new(),
        stsz: Vec::new(),
        stco: Vec::new(),
        stss: None,
    };

    let mut pos = start;
    while let Some((box_type, pstart, bend)) = read_box_header(reader, pos, end)? {
        match &box_type {
            b"tkhd" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 4 {
                    let version = data[0];
                    let flags = u32::from_be_bytes([0, data[1], data[2], data[3]]);
                    track.tkhd_enabled = (flags & 0x01) != 0;
                    if version == 0 && data.len() >= 84 {
                        track.track_id = u32::from_be_bytes([data[12], data[13], data[14], data[15]]);
                        track.tkhd_width = u32::from_be_bytes([data[76], data[77], data[78], data[79]]) >> 16;
                        track.tkhd_height = u32::from_be_bytes([data[80], data[81], data[82], data[83]]) >> 16;
                    } else if version == 1 && data.len() >= 96 {
                        track.track_id = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
                        track.tkhd_width = u32::from_be_bytes([data[88], data[89], data[90], data[91]]) >> 16;
                        track.tkhd_height = u32::from_be_bytes([data[92], data[93], data[94], data[95]]) >> 16;
                    }
                }
            }
            b"edts" => {
                parse_edts(reader, pstart, bend, &mut track)?;
            }
            b"mdia" => {
                parse_mdia(reader, pstart, bend, &mut track)?;
            }
            _ => {}
        }
        pos = bend;
    }

    if &track.handler == b"vide" || &track.handler == b"soun" {
        Ok(Some(track))
    } else {
        Ok(None)
    }
}

fn parse_edts<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    track: &mut ParsedMp4Track,
) -> Result<()> {
    let mut pos = start;
    while let Some((box_type, pstart, bend)) = read_box_header(reader, pos, end)? {
        if &box_type == b"elst" {
            let data = read_box_bytes(reader, pstart, bend)?;
            if data.len() >= 8 {
                let version = data[0];
                let count = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
                let mut off = 8usize;
                let mut empty_dur = 0i64;
                for _ in 0..count {
                    let (seg_dur, media_time) = if version == 1 {
                        if off + 20 > data.len() {
                            break;
                        }
                        let sd = u64::from_be_bytes(data[off..off + 8].try_into().unwrap_or([0; 8])) as i64;
                        let mt = i64::from_be_bytes(data[off + 8..off + 16].try_into().unwrap_or([0; 8]));
                        off += 20;
                        (sd, mt)
                    } else {
                        if off + 12 > data.len() {
                            break;
                        }
                        let sd = u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) as i64;
                        let mt = i32::from_be_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]]) as i64;
                        off += 12;
                        (sd, mt)
                    };
                    if media_time < 0 {
                        empty_dur += seg_dur;
                    } else {
                        track.edit_empty_ticks_movie = empty_dur;
                        track.edit_media_time = media_time;
                        break;
                    }
                }
            }
        }
        pos = bend;
    }
    Ok(())
}

fn parse_mdia<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    track: &mut ParsedMp4Track,
) -> Result<()> {
    let mut pos = start;
    while let Some((box_type, pstart, bend)) = read_box_header(reader, pos, end)? {
        match &box_type {
            b"mdhd" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if !data.is_empty() {
                    let version = data[0];
                    if version == 0 && data.len() >= 20 {
                        track.timescale = u32::from_be_bytes([data[12], data[13], data[14], data[15]]).max(1);
                        let d = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
                        track.duration_ticks = if d == u32::MAX { 0 } else { u64::from(d) };
                    } else if version == 1 && data.len() >= 32 {
                        track.timescale = u32::from_be_bytes([data[20], data[21], data[22], data[23]]).max(1);
                        let d = u64::from_be_bytes(data[24..32].try_into().unwrap_or([0; 8]));
                        track.duration_ticks = if d == u64::MAX { 0 } else { d };
                    }
                }
            }
            b"hdlr" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 12 {
                    track.handler.copy_from_slice(&data[8..12]);
                }
            }
            b"minf" => {
                parse_minf(reader, pstart, bend, track)?;
            }
            _ => {}
        }
        pos = bend;
    }
    Ok(())
}

fn parse_minf<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    track: &mut ParsedMp4Track,
) -> Result<()> {
    let mut pos = start;
    while let Some((box_type, pstart, bend)) = read_box_header(reader, pos, end)? {
        if &box_type == b"stbl" {
            parse_stbl(reader, pstart, bend, track)?;
        }
        pos = bend;
    }
    Ok(())
}

fn parse_stbl<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    track: &mut ParsedMp4Track,
) -> Result<()> {
    let mut pos = start;
    while let Some((box_type, pstart, bend)) = read_box_header(reader, pos, end)? {
        match &box_type {
            b"stsd" => parse_stsd(reader, pstart, bend, track)?,
            b"stts" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 8 {
                    let count = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
                    let mut off = 8usize;
                    for _ in 0..count {
                        if off + 8 > data.len() {
                            break;
                        }
                        let sc = u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
                        let sd = u32::from_be_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]]);
                        track.stts.push((sc, sd));
                        off += 8;
                    }
                }
            }
            b"ctts" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 8 {
                    let version = data[0];
                    let count = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
                    let mut off = 8usize;
                    for _ in 0..count {
                        if off + 8 > data.len() {
                            break;
                        }
                        let sc = u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
                        let offset = if version == 0 {
                            u32::from_be_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]]) as i64
                        } else {
                            i32::from_be_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]]) as i64
                        };
                        track.ctts.push((sc, offset));
                        off += 8;
                    }
                }
            }
            b"stsc" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 8 {
                    let count = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
                    let mut off = 8usize;
                    for _ in 0..count {
                        if off + 12 > data.len() {
                            break;
                        }
                        let fc = u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
                        let spc = u32::from_be_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]]);
                        let sdi = u32::from_be_bytes([data[off + 8], data[off + 9], data[off + 10], data[off + 11]]);
                        track.stsc.push((fc, spc, sdi));
                        off += 12;
                    }
                }
            }
            b"stsz" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 12 {
                    let sample_size = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                    let count = u32::from_be_bytes([data[8], data[9], data[10], data[11]]) as usize;
                    if sample_size > 0 {
                        track.stsz.resize(count, sample_size);
                    } else {
                        track.stsz.reserve(count);
                        let mut off = 12usize;
                        for _ in 0..count {
                            if off + 4 > data.len() {
                                break;
                            }
                            track.stsz.push(u32::from_be_bytes([
                                data[off],
                                data[off + 1],
                                data[off + 2],
                                data[off + 3],
                            ]));
                            off += 4;
                        }
                    }
                }
            }
            b"stz2" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 12 {
                    let field_size = data[7];
                    let count = u32::from_be_bytes([data[8], data[9], data[10], data[11]]) as usize;
                    let body = &data[12..];
                    match field_size {
                        8 => track.stsz.extend(body.iter().take(count).map(|&v| v as u32)),
                        16 => {
                            for i in 0..count {
                                if i * 2 + 2 <= body.len() {
                                    track.stsz.push(u16::from_be_bytes([body[i * 2], body[i * 2 + 1]]) as u32);
                                }
                            }
                        }
                        4 => {
                            for i in 0..count {
                                let b = body.get(i / 2).copied().unwrap_or(0);
                                let nibble = if i % 2 == 0 { b >> 4 } else { b & 0x0F };
                                track.stsz.push(nibble as u32);
                            }
                        }
                        _ => {}
                    }
                }
            }
            b"stco" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 8 {
                    let count = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
                    track.stco.reserve(count);
                    let mut off = 8usize;
                    for _ in 0..count {
                        if off + 4 > data.len() {
                            break;
                        }
                        track.stco.push(u32::from_be_bytes([
                            data[off],
                            data[off + 1],
                            data[off + 2],
                            data[off + 3],
                        ]) as u64);
                        off += 4;
                    }
                }
            }
            b"co64" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 8 {
                    let count = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
                    track.stco.reserve(count);
                    let mut off = 8usize;
                    for _ in 0..count {
                        if off + 8 > data.len() {
                            break;
                        }
                        track.stco.push(u64::from_be_bytes(
                            data[off..off + 8].try_into().unwrap_or([0; 8]),
                        ));
                        off += 8;
                    }
                }
            }
            b"stss" => {
                let data = read_box_bytes(reader, pstart, bend)?;
                if data.len() >= 8 {
                    let count = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
                    let mut sync = Vec::with_capacity(count);
                    let mut off = 8usize;
                    for _ in 0..count {
                        if off + 4 > data.len() {
                            break;
                        }
                        sync.push(u32::from_be_bytes([
                            data[off],
                            data[off + 1],
                            data[off + 2],
                            data[off + 3],
                        ]));
                        off += 4;
                    }
                    track.stss = Some(sync);
                }
            }
            _ => {}
        }
        pos = bend;
    }
    Ok(())
}

fn parse_stsd<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    track: &mut ParsedMp4Track,
) -> Result<()> {
    if start + 8 > end {
        return Ok(());
    }
    reader.seek(SeekFrom::Start(start + 4))?;
    let mut cnt_buf = [0u8; 4];
    reader.read_exact(&mut cnt_buf)?;
    let entry_count = u32::from_be_bytes(cnt_buf);
    if entry_count == 0 {
        return Ok(());
    }

    let mut pos = start + 8;
    for _ in 0..entry_count {
        let Some((entry_type, pstart, bend)) = read_box_header(reader, pos, end)? else {
            break;
        };
        match &entry_type {
            b"avc1" | b"avc3" | b"hvc1" | b"hev1" | b"av01" | b"vp09" => {
                if let Some(vdesc) = parse_visual_sample_entry(reader, &entry_type, pstart, bend)? {
                    if track.video_desc.is_none() {
                        track.video_desc = Some(vdesc);
                    }
                }
            }
            b"mp4a" | b"Opus" | b"fLaC" | b"alac" | b"ac-3" | b"ec-3" | b".mp3" | b"mp3 " | b"sowt"
            | b"twos" | b"lpcm" | b"raw " | b"in24" | b"in32" | b"fl32" | b"fl64" => {
                if let Some(adesc) = parse_audio_sample_entry(reader, &entry_type, pstart, bend)? {
                    if track.audio_desc.is_none() {
                        track.audio_desc = Some(adesc);
                    }
                }
            }
            _ => {}
        }
        pos = bend;
    }
    Ok(())
}

fn parse_visual_sample_entry<R: Read + Seek>(
    reader: &mut R,
    fourcc: &[u8; 4],
    start: u64,
    end: u64,
) -> Result<Option<Mp4VideoDesc>> {
    // VisualSampleEntry fixed header after box header is 78 bytes.
    if start + 78 > end {
        return Ok(None);
    }
    let hdr = read_box_bytes(reader, start, start + 78)?;
    let width = u16::from_be_bytes([hdr[24], hdr[25]]) as u32;
    let height = u16::from_be_bytes([hdr[26], hdr[27]]) as u32;

    let codec = match fourcc {
        b"avc1" | b"avc3" => VideoCodec::H264,
        b"hvc1" | b"hev1" => VideoCodec::Hevc,
        b"av01" => VideoCodec::Av1,
        b"vp09" => VideoCodec::Vp9,
        _ => return Ok(None),
    };

    let mut nal_length_size = 4usize;
    let mut extradata_annexb = Vec::new();
    let mut bit_depth = 8u8;
    let mut color = None;

    let mut pos = start + 78;
    while let Some((child_type, cstart, cend)) = read_box_header(reader, pos, end)? {
        match &child_type {
            b"avcC" if codec == VideoCodec::H264 => {
                let data = read_box_bytes(reader, cstart, cend)?;
                let parsed = parse_avcc(&data)?;
                extradata_annexb = parsed.extradata_annexb;
                nal_length_size = parsed.nal_length_size;
                bit_depth = parsed.bit_depth;
            }
            b"hvcC" if codec == VideoCodec::Hevc => {
                let data = read_box_bytes(reader, cstart, cend)?;
                let parsed = parse_hvcc(&data)?;
                extradata_annexb = parsed.extradata_annexb;
                nal_length_size = parsed.nal_length_size;
                bit_depth = parsed.bit_depth;
            }
            b"av1C" if codec == VideoCodec::Av1 => {
                let data = read_box_bytes(reader, cstart, cend)?;
                let parsed = parse_av1c(&data)?;
                extradata_annexb = parsed.config_obus;
                nal_length_size = 0;
                bit_depth = parsed.bit_depth;
            }
            b"vpcC" if codec == VideoCodec::Vp9 => {
                let data = read_box_bytes(reader, cstart, cend)?;
                if data.len() >= 7 {
                    bit_depth = (data[6] >> 4).max(8);
                    if data.len() >= 10 {
                        let full_range = (data[6] & 0x01) != 0;
                        let primaries = u16::from(data[7]);
                        let transfer = u16::from(data[8]);
                        let matrix = u16::from(data[9]);
                        if primaries != 0 || transfer != 0 || matrix != 0 || full_range {
                            color = Some(color_matrix_from_cicp(
                                primaries, transfer, matrix, full_range, height,
                            ));
                        }
                    }
                }
                nal_length_size = 0;
            }
            b"colr" => {
                let data = read_box_bytes(reader, cstart, cend)?;
                if data.len() >= 10 && (&data[..4] == b"nclx" || &data[..4] == b"nclc") {
                    let primaries = u16::from_be_bytes([data[4], data[5]]);
                    let transfer = u16::from_be_bytes([data[6], data[7]]);
                    let matrix = u16::from_be_bytes([data[8], data[9]]);
                    let full_range = data.get(10).map(|&b| (b & 0x80) != 0).unwrap_or(false);
                    color = Some(color_matrix_from_cicp(
                        primaries, transfer, matrix, full_range, height,
                    ));
                }
            }
            _ => {}
        }
        pos = cend;
    }

    if color.is_none() && codec == VideoCodec::Hevc && !extradata_annexb.is_empty() {
        color = extract_hevc_sps_vui_color(&extradata_annexb, height);
    }

    Ok(Some(Mp4VideoDesc {
        codec,
        width,
        height,
        nal_length_size,
        extradata_annexb,
        bit_depth,
        color,
    }))
}

fn parse_audio_sample_entry<R: Read + Seek>(
    reader: &mut R,
    fourcc: &[u8; 4],
    start: u64,
    end: u64,
) -> Result<Option<Mp4AudioDesc>> {
    // Base AudioSampleEntry header after box header is 28 bytes.
    if start + 28 > end {
        return Ok(None);
    }
    let base = read_box_bytes(reader, start, start + 28)?;
    let version = u16::from_be_bytes([base[8], base[9]]);
    let mut channels = u16::from_be_bytes([base[16], base[17]]);
    let sample_size = u16::from_be_bytes([base[18], base[19]]);
    let sample_rate_fixed = u32::from_be_bytes([base[24], base[25], base[26], base[27]]);
    let mut sample_rate = sample_rate_fixed >> 16;

    let mut pos = start + 28;
    let mut bits_per_sample = if sample_size > 0 { Some(u32::from(sample_size)) } else { None };
    let mut codec = match fourcc {
        b"mp4a" => Some(AudioCodec::Aac),
        b"Opus" => Some(AudioCodec::Opus),
        b"fLaC" => Some(AudioCodec::Flac),
        b"alac" => Some(AudioCodec::Alac),
        b"ac-3" => Some(AudioCodec::Ac3),
        b"ec-3" => Some(AudioCodec::Eac3),
        b".mp3" | b"mp3 " => Some(AudioCodec::Mp3),
        b"sowt" => Some(AudioCodec::PcmS16Le),
        b"twos" => Some(AudioCodec::PcmS16Be),
        b"raw " => Some(AudioCodec::PcmU8),
        b"in24" => Some(AudioCodec::PcmS24Be),
        b"in32" => Some(AudioCodec::PcmS32Be),
        b"fl32" => Some(AudioCodec::PcmF32Be),
        b"fl64" => Some(AudioCodec::PcmF64Be),
        _ => None,
    };

    if version == 1 {
        if pos + 16 > end {
            return Ok(None);
        }
        let v1 = read_box_bytes(reader, pos, pos + 16)?;
        let bytes_per_sample = u32::from_be_bytes([v1[4], v1[5], v1[6], v1[7]]);
        if bytes_per_sample > 0 && fourcc != b"mp4a" {
            bits_per_sample = Some(bytes_per_sample * 8);
        }
        pos += 16;
    } else if version == 2 {
        if pos + 36 > end {
            return Ok(None);
        }
        let v2 = read_box_bytes(reader, pos, pos + 36)?;
        let sr = f64::from_be_bytes(v2[4..12].try_into().unwrap_or([0; 8]));
        if sr > 0.0 {
            sample_rate = sr.round() as u32;
        }
        let ch = u32::from_be_bytes([v2[12], v2[13], v2[14], v2[15]]);
        if ch > 0 {
            channels = ch as u16;
        }
        let bps = u32::from_be_bytes([v2[20], v2[21], v2[22], v2[23]]);
        let flags = u32::from_be_bytes([v2[24], v2[25], v2[26], v2[27]]);
        if bps > 0 {
            bits_per_sample = Some(bps);
        }
        if fourcc == b"lpcm" {
            let is_float = (flags & 1) != 0;
            let is_be = (flags & 2) != 0;
            let is_signed = (flags & 4) != 0;
            codec = match (is_float, is_be, is_signed, bps) {
                (true, false, _, 32) => Some(AudioCodec::PcmF32Le),
                (true, true, _, 32) => Some(AudioCodec::PcmF32Be),
                (true, false, _, 64) => Some(AudioCodec::PcmF64Le),
                (true, true, _, 64) => Some(AudioCodec::PcmF64Be),
                (false, false, true, 16) => Some(AudioCodec::PcmS16Le),
                (false, true, true, 16) => Some(AudioCodec::PcmS16Be),
                (false, false, true, 24) => Some(AudioCodec::PcmS24Le),
                (false, true, true, 24) => Some(AudioCodec::PcmS24Be),
                (false, false, true, 32) => Some(AudioCodec::PcmS32Le),
                (false, true, true, 32) => Some(AudioCodec::PcmS32Be),
                (false, _, false, 8) => Some(AudioCodec::PcmU8),
                _ => codec,
            };
        }
        pos += 36;
    }

    let mut extra_data = Vec::new();
    while let Some((child_type, cstart, cend)) = read_box_header(reader, pos, end)? {
        match &child_type {
            b"esds" => {
                let data = read_box_bytes(reader, cstart, cend)?;
                if let Some((oti, asc)) = parse_esds(&data) {
                    codec = match oti {
                        0x40 | 0x66 | 0x67 | 0x68 => Some(AudioCodec::Aac),
                        0x69 | 0x6B => Some(AudioCodec::Mp3),
                        0xA5 => Some(AudioCodec::Ac3),
                        0xA6 => Some(AudioCodec::Eac3),
                        _ => codec,
                    };
                    extra_data = asc;
                }
            }
            b"wave" => {
                // QuickTime MOV often wraps `esds` inside `wave`
                let mut wpos = cstart;
                while let Some((wtype, wcstart, wcend)) = read_box_header(reader, wpos, cend)? {
                    if &wtype == b"esds" {
                        let data = read_box_bytes(reader, wcstart, wcend)?;
                        if let Some((oti, asc)) = parse_esds(&data) {
                            codec = match oti {
                                0x40 | 0x66 | 0x67 | 0x68 => Some(AudioCodec::Aac),
                                0x69 | 0x6B => Some(AudioCodec::Mp3),
                                _ => codec,
                            };
                            extra_data = asc;
                        }
                    }
                    wpos = wcend;
                }
            }
            b"dOps" => {
                // Convert ISO-BMFF `dOps` (BE PreSkip/Rate/Gain) into RFC 7845 `OpusHead` (LE)
                let data = read_box_bytes(reader, cstart, cend)?;
                if let Some(opus_head) = dops_to_opus_head(&data) {
                    codec = Some(AudioCodec::Opus);
                    channels = u16::from(opus_head[9]);
                    sample_rate = 48_000;
                    extra_data = opus_head;
                }
            }
            b"dfLa" => {
                let data = read_box_bytes(reader, cstart, cend)?;
                if data.len() >= 42 {
                    // version/flags (4B) + metadata block header (4B) + 34-byte StreamInfo
                    extra_data = data[8..42].to_vec();
                    codec = Some(AudioCodec::Flac);
                }
            }
            b"alac" => {
                let data = read_box_bytes(reader, cstart, cend)?;
                if data.len() >= 4 {
                    extra_data = data[4..].to_vec();
                    codec = Some(AudioCodec::Alac);
                }
            }
            _ => {}
        }
        pos = cend;
    }

    let Some(codec) = codec else {
        return Ok(None);
    };

    Ok(Some(Mp4AudioDesc {
        codec,
        sample_rate,
        channels,
        bits_per_sample,
        extra_data,
    }))
}

fn dops_to_opus_head(dops: &[u8]) -> Option<Vec<u8>> {
    // dOps: version(1), OutputChannelCount(1), PreSkip(2 BE), InputSampleRate(4 BE),
    // OutputGain(2 BE), ChannelMappingFamily(1), [ChannelMappingTable...]
    if dops.len() < 11 {
        return None;
    }
    let mut head = Vec::with_capacity(8 + dops.len());
    head.extend_from_slice(b"OpusHead");
    head.push(1); // RFC 7845 version 1
    head.push(dops[1]); // channel count
    let pre_skip = u16::from_be_bytes([dops[2], dops[3]]);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    let input_rate = u32::from_be_bytes([dops[4], dops[5], dops[6], dops[7]]);
    head.extend_from_slice(&input_rate.to_le_bytes());
    let output_gain = i16::from_be_bytes([dops[8], dops[9]]);
    head.extend_from_slice(&output_gain.to_le_bytes());
    head.extend_from_slice(&dops[10..]);
    Some(head)
}

fn parse_esds(data: &[u8]) -> Option<(u8, Vec<u8>)> {
    if data.len() < 8 {
        return None;
    }
    let mut pos = 4usize; // skip version + flags
    let (tag, len) = read_esds_tag(data, &mut pos)?;
    if tag != 0x03 || pos + 3 > data.len() {
        return None;
    }
    let es_end = (pos + len).min(data.len());
    let flags = data[pos + 2];
    pos += 3;
    if (flags & 0x80) != 0 {
        pos += 2;
    }
    if (flags & 0x40) != 0 {
        if pos >= es_end {
            return None;
        }
        let url_len = data[pos] as usize;
        pos += 1 + url_len;
    }
    if (flags & 0x20) != 0 {
        pos += 2;
    }

    let mut oti = 0u8;
    let mut extra = Vec::new();
    while pos < es_end {
        let Some((sub_tag, sub_len)) = read_esds_tag(data, &mut pos) else {
            break;
        };
        let sub_end = (pos + sub_len).min(es_end);
        if sub_tag == 0x04 && pos + 13 <= sub_end {
            oti = data[pos];
            pos += 13;
            while pos < sub_end {
                let Some((inner_tag, inner_len)) = read_esds_tag(data, &mut pos) else {
                    break;
                };
                let inner_end = (pos + inner_len).min(sub_end);
                if inner_tag == 0x05 {
                    extra = data[pos..inner_end].to_vec();
                }
                pos = inner_end;
            }
        }
        pos = sub_end;
    }

    if oti == 0 && extra.is_empty() {
        None
    } else {
        Some((oti, extra))
    }
}

fn read_esds_tag(data: &[u8], pos: &mut usize) -> Option<(u8, usize)> {
    if *pos >= data.len() {
        return None;
    }
    let tag = data[*pos];
    *pos += 1;
    let mut len = 0usize;
    for _ in 0..4 {
        if *pos >= data.len() {
            return None;
        }
        let b = data[*pos];
        *pos += 1;
        len = (len << 7) | usize::from(b & 0x7F);
        if (b & 0x80) == 0 {
            return Some((tag, len));
        }
    }
    Some((tag, len))
}

fn build_stbl_samples(
    track: &ParsedMp4Track,
    movie_timescale: u32,
    is_video: bool,
) -> Result<Vec<Mp4Sample>> {
    let sample_count = track.stsz.len();
    if sample_count == 0 {
        return Ok(Vec::new());
    }

    let mut samples = Vec::with_capacity(sample_count);

    // 1. Compute byte offsets from stco + stsc + stsz
    let mut offsets = Vec::with_capacity(sample_count);
    let mut stsc_idx = 0usize;
    let mut sample_idx = 0usize;
    for (chunk_idx_zero, &chunk_offset) in track.stco.iter().enumerate() {
        let chunk_num = (chunk_idx_zero + 1) as u32;
        while stsc_idx + 1 < track.stsc.len() && chunk_num >= track.stsc[stsc_idx + 1].0 {
            stsc_idx += 1;
        }
        let spc = track.stsc.get(stsc_idx).map(|x| x.1).unwrap_or(1);
        let mut off = chunk_offset;
        for _ in 0..spc {
            if sample_idx >= sample_count {
                break;
            }
            let sz = track.stsz[sample_idx];
            offsets.push(off);
            off = off.saturating_add(u64::from(sz));
            sample_idx += 1;
        }
        if sample_idx >= sample_count {
            break;
        }
    }
    if offsets.len() < sample_count {
        return Err(NvdecError::InvalidContainer(format!(
            "MP4 sample offset table shorter than stsz ({} < {})",
            offsets.len(),
            sample_count
        )));
    }

    // 2. Build sync-sample lookup
    let sync_set: Option<Vec<bool>> = track.stss.as_ref().map(|stss| {
        let mut flags = vec![false; sample_count];
        for &s1 in stss {
            if s1 > 0 && (s1 as usize) <= sample_count {
                flags[s1 as usize - 1] = true;
            }
        }
        flags
    });

    // 3. Walk stts & ctts + edit list offset
    let edit_empty_track_ticks = if movie_timescale > 0 && track.edit_empty_ticks_movie > 0 {
        (i128::from(track.edit_empty_ticks_movie) * i128::from(track.timescale))
            / i128::from(movie_timescale)
    } else {
        0
    };
    let edit_media_time = i128::from(track.edit_media_time);
    let ts = i128::from(track.timescale.max(1));

    let mut stts_i = 0usize;
    let mut stts_rem = track.stts.first().map(|x| x.0).unwrap_or(0);
    let mut ctts_i = 0usize;
    let mut ctts_rem = track.ctts.first().map(|x| x.0).unwrap_or(0);
    let mut dts_ticks: i128 = 0;

    for i in 0..sample_count {
        while stts_rem == 0 && stts_i + 1 < track.stts.len() {
            stts_i += 1;
            stts_rem = track.stts[stts_i].0;
        }
        let delta = track.stts.get(stts_i).map(|x| x.1).unwrap_or(0);
        if stts_rem > 0 {
            stts_rem -= 1;
        }

        while ctts_rem == 0 && ctts_i + 1 < track.ctts.len() {
            ctts_i += 1;
            ctts_rem = track.ctts[ctts_i].0;
        }
        let cts_off = if ctts_rem > 0 {
            ctts_rem -= 1;
            i128::from(track.ctts[ctts_i].1)
        } else {
            0
        };

        let adj_dts = dts_ticks - edit_media_time + edit_empty_track_ticks;
        let adj_pts = adj_dts + cts_off;
        let dts_us = ((adj_dts * 1_000_000) / ts) as i64;
        let pts_us = ((adj_pts * 1_000_000) / ts) as i64;
        let duration_us = ((i128::from(delta) * 1_000_000) / ts) as i64;

        let is_keyframe = if !is_video {
            true
        } else if let Some(ref set) = sync_set {
            set[i]
        } else {
            true
        };

        samples.push(Mp4Sample {
            offset: offsets[i],
            size: track.stsz[i],
            pts_us,
            dts_us,
            duration_us,
            is_keyframe,
        });

        dts_ticks += i128::from(delta);
    }

    Ok(samples)
}

fn track_edit_offset_us(track: &ParsedMp4Track, movie_timescale: u32) -> i64 {
    let empty_ticks = if movie_timescale > 0 && track.edit_empty_ticks_movie > 0 {
        (i128::from(track.edit_empty_ticks_movie) * i128::from(track.timescale))
            / i128::from(movie_timescale)
    } else {
        0
    };
    let net_ticks = empty_ticks - i128::from(track.edit_media_time);
    let ts = i128::from(track.timescale.max(1));
    ((net_ticks * 1_000_000) / ts) as i64
}

#[allow(clippy::too_many_arguments)]
fn parse_moof_samples<R: Read + Seek>(
    reader: &mut R,
    moof_start: u64,
    moof_end: u64,
    tracks: &[ParsedMp4Track],
    trex_list: &[TrexDefaults],
    video_tid: u32,
    audio_tid: Option<u32>,
    video_edit_offset_us: i64,
    audio_edit_offset_us: i64,
    video_dts_us: &mut i64,
    audio_dts_us: &mut i64,
    video_out: &mut Vec<Mp4Sample>,
    audio_out: &mut Vec<Mp4Sample>,
) -> Result<()> {
    let mut pos = moof_start + 8;
    let mut implicit_data_end = moof_start;
    while let Some((box_type, pstart, bend)) = read_box_header(reader, pos, moof_end)? {
        if &box_type == b"traf" {
            let mut tid = 0u32;
            let mut base_data_offset = implicit_data_end;
            let mut has_base_data_offset = false;
            let mut default_base_is_moof = false;
            let mut default_dur = 0u32;
            let mut default_sz = 0u32;
            let mut default_flags = 0u32;
            let mut tfdt_ticks: Option<u64> = None;

            let mut tpos = pstart;
            let mut truns: Vec<Vec<u8>> = Vec::new();
            while let Some((tbox, tpstart, tbend)) = read_box_header(reader, tpos, bend)? {
                match &tbox {
                    b"tfhd" => {
                        let data = read_box_bytes(reader, tpstart, tbend)?;
                        if data.len() >= 8 {
                            let flags = u32::from_be_bytes([0, data[1], data[2], data[3]]);
                            tid = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                            let trex = trex_list.iter().find(|x| x.track_id == tid);
                            default_dur = trex.map(|x| x.default_sample_duration).unwrap_or(0);
                            default_sz = trex.map(|x| x.default_sample_size).unwrap_or(0);
                            default_flags = trex.map(|x| x.default_sample_flags).unwrap_or(0);
                            default_base_is_moof = (flags & 0x02_0000) != 0;

                            let mut off = 8usize;
                            if (flags & 0x01) != 0 && off + 8 <= data.len() {
                                base_data_offset = u64::from_be_bytes(data[off..off + 8].try_into().unwrap_or([0; 8]));
                                has_base_data_offset = true;
                                off += 8;
                            } else if default_base_is_moof {
                                base_data_offset = moof_start;
                            }
                            if (flags & 0x02) != 0 && off + 4 <= data.len() {
                                off += 4;
                            }
                            if (flags & 0x08) != 0 && off + 4 <= data.len() {
                                default_dur = u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
                                off += 4;
                            }
                            if (flags & 0x10) != 0 && off + 4 <= data.len() {
                                default_sz = u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
                                off += 4;
                            }
                            if (flags & 0x20) != 0 && off + 4 <= data.len() {
                                default_flags = u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
                            }
                        }
                    }
                    b"tfdt" => {
                        let data = read_box_bytes(reader, tpstart, tbend)?;
                        if !data.is_empty() {
                            if data[0] == 1 && data.len() >= 12 {
                                tfdt_ticks = Some(u64::from_be_bytes(data[4..12].try_into().unwrap_or([0; 8])));
                            } else if data[0] == 0 && data.len() >= 8 {
                                tfdt_ticks = Some(u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as u64);
                            }
                        }
                    }
                    b"trun" => {
                        truns.push(read_box_bytes(reader, tpstart, tbend)?);
                    }
                    _ => {}
                }
                tpos = tbend;
            }
            if !has_base_data_offset && default_base_is_moof {
                base_data_offset = moof_start;
            }

            let is_video = tid == video_tid;
            let is_audio = audio_tid == Some(tid);
            let timescale = tracks
                .iter()
                .find(|t| t.track_id == tid)
                .map(|t| t.timescale.max(1))
                .unwrap_or(1000);
            let ts = i128::from(timescale);
            let cur_dts_val = if is_video { *video_dts_us } else { *audio_dts_us };
            let mut cur_ticks = if let Some(t) = tfdt_ticks {
                i128::from(t)
            } else {
                (i128::from(cur_dts_val) * ts) / 1_000_000
            };
            let edit_off_us = if is_video {
                video_edit_offset_us
            } else if is_audio {
                audio_edit_offset_us
            } else {
                0
            };

            let mut data_cursor = base_data_offset;
            for trun in truns {
                if trun.len() < 8 {
                    continue;
                }
                let version = trun[0];
                let flags = u32::from_be_bytes([0, trun[1], trun[2], trun[3]]);
                let count = u32::from_be_bytes([trun[4], trun[5], trun[6], trun[7]]) as usize;
                let mut off = 8usize;
                if (flags & 0x01) != 0 && off + 4 <= trun.len() {
                    let data_off = i32::from_be_bytes([trun[off], trun[off + 1], trun[off + 2], trun[off + 3]]) as i64;
                    data_cursor = (base_data_offset as i64 + data_off).max(0) as u64;
                    off += 4;
                }
                let first_sample_flags = if (flags & 0x04) != 0 && off + 4 <= trun.len() {
                    let f = u32::from_be_bytes([trun[off], trun[off + 1], trun[off + 2], trun[off + 3]]);
                    off += 4;
                    Some(f)
                } else {
                    None
                };

                for i in 0..count {
                    let dur = if (flags & 0x100) != 0 && off + 4 <= trun.len() {
                        let d = u32::from_be_bytes([trun[off], trun[off + 1], trun[off + 2], trun[off + 3]]);
                        off += 4;
                        d
                    } else {
                        default_dur
                    };
                    let sz = if (flags & 0x200) != 0 && off + 4 <= trun.len() {
                        let s = u32::from_be_bytes([trun[off], trun[off + 1], trun[off + 2], trun[off + 3]]);
                        off += 4;
                        s
                    } else {
                        default_sz
                    };
                    let sflags = if (flags & 0x400) != 0 && off + 4 <= trun.len() {
                        let sf = u32::from_be_bytes([trun[off], trun[off + 1], trun[off + 2], trun[off + 3]]);
                        off += 4;
                        sf
                    } else if i == 0 {
                        first_sample_flags.unwrap_or(default_flags)
                    } else {
                        default_flags
                    };
                    let cto = if (flags & 0x800) != 0 && off + 4 <= trun.len() {
                        let c = if version == 0 {
                            u32::from_be_bytes([trun[off], trun[off + 1], trun[off + 2], trun[off + 3]]) as i64
                        } else {
                            i32::from_be_bytes([trun[off], trun[off + 1], trun[off + 2], trun[off + 3]]) as i64
                        };
                        off += 4;
                        c
                    } else {
                        0
                    };

                    if is_video || is_audio {
                        let dts_us = ((cur_ticks * 1_000_000) / ts) as i64 + edit_off_us;
                        let pts_us = (((cur_ticks + i128::from(cto)) * 1_000_000) / ts) as i64 + edit_off_us;
                        let dur_us = ((i128::from(dur) * 1_000_000) / ts) as i64;
                        let is_keyframe = !is_video || (sflags & 0x0001_0000) == 0;
                        let out_vec = if is_video { &mut *video_out } else { &mut *audio_out };
                        out_vec.push(Mp4Sample {
                            offset: data_cursor,
                            size: sz,
                            pts_us,
                            dts_us,
                            duration_us: dur_us,
                            is_keyframe,
                        });
                    }
                    data_cursor = data_cursor.saturating_add(u64::from(sz));
                    cur_ticks += i128::from(dur);
                }
            }
            implicit_data_end = data_cursor;
            if is_video {
                *video_dts_us = ((cur_ticks * 1_000_000) / ts) as i64;
            } else if is_audio {
                *audio_dts_us = ((cur_ticks * 1_000_000) / ts) as i64;
            }
        }
        pos = bend;
    }
    Ok(())
}

fn compute_mp4_duration_us(
    video_track: &ParsedMp4Track,
    video_samples: &[Mp4Sample],
    mvhd_timescale: u32,
    mvhd_duration: u64,
    mehd_duration_movie: u64,
) -> i64 {
    let samples_end = video_samples
        .iter()
        .map(|s| s.pts_us + s.duration_us)
        .max()
        .unwrap_or(0);
    if samples_end > 0 && video_track.duration_ticks == 0 && mehd_duration_movie > 0 && mvhd_timescale > 0 {
        let mehd_us = ((i128::from(mehd_duration_movie) * 1_000_000) / i128::from(mvhd_timescale)) as i64;
        return mehd_us.max(samples_end);
    }
    if video_track.duration_ticks > 0 && video_track.timescale > 0 {
        let track_us = ((i128::from(video_track.duration_ticks) * 1_000_000)
            / i128::from(video_track.timescale)) as i64;
        return track_us.max(samples_end);
    }
    if mehd_duration_movie > 0 && mvhd_timescale > 0 {
        return ((i128::from(mehd_duration_movie) * 1_000_000) / i128::from(mvhd_timescale)) as i64;
    }
    if mvhd_duration > 0 && mvhd_timescale > 0 {
        return ((i128::from(mvhd_duration) * 1_000_000) / i128::from(mvhd_timescale)) as i64;
    }
    samples_end
}

fn compute_mp4_fps(
    samples: &[Mp4Sample],
    timescale: u32,
    stts: &[(u32, u32)],
    duration_us: i64,
) -> (f64, u32, u32) {
    if stts.len() == 1 && stts[0].1 > 0 && timescale > 0 {
        let num = timescale;
        let den = stts[0].1;
        return (f64::from(num) / f64::from(den), num, den);
    }
    if !samples.is_empty() {
        let active_dur_us = samples
            .iter()
            .filter(|s| s.duration_us > 0)
            .map(|s| s.duration_us)
            .sum::<i64>();
        let span_us = if active_dur_us > 0 {
            active_dur_us
        } else {
            let min_pts = samples.iter().map(|s| s.pts_us).min().unwrap_or(0);
            let max_end = samples.iter().map(|s| s.pts_us + s.duration_us).max().unwrap_or(duration_us);
            (max_end - min_pts).max(duration_us)
        };
        if span_us > 0 {
            let fps = (samples.len() as f64) * 1_000_000.0 / (span_us as f64);
            let num = (fps * 1000.0).round() as u32;
            return (fps, num.max(1), 1000);
        }
    }
    if !stts.is_empty() && timescale > 0 {
        let total_samples: u64 = stts.iter().map(|(c, _)| u64::from(*c)).sum();
        let total_ticks: u64 = stts.iter().map(|(c, d)| u64::from(*c) * u64::from(*d)).sum();
        if total_samples > 0 && total_ticks > 0 {
            let fps = (total_samples as f64) * f64::from(timescale) / (total_ticks as f64);
            let num = (fps * 1000.0).round() as u32;
            return (fps, num.max(1), 1000);
        }
    }
    (30.0, 30, 1)
}

// ============================================================================
// Matroska / WebM (MKV) Demuxer
// ============================================================================

#[derive(Clone)]
struct SharedMkvReader {
    inner: Arc<Mutex<BufReader<File>>>,
}

impl Read for SharedMkvReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.lock().read(buf)
    }
}

impl Seek for SharedMkvReader {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.lock().seek(pos)
    }
}

struct MkvDemuxer {
    info: MediaInfo,
    reader: SharedMkvReader,
    mkv: MatroskaFile<SharedMkvReader>,
    timestamp_scale_ns: u64,
    video_track_num: u64,
    audio_track_num: Option<u64>,
    nal_length_size: usize,
    video_default_dur_us: i64,
    audio_codec_delay_us: i64,
    video_header_strip: Vec<u8>,
    audio_header_strip: Vec<u8>,
    last_raw_audio_ts: Option<u64>,
    next_laced_audio_pts_us: i64,
    video_queue: VecDeque<DemuxPacket>,
    audio_queue: VecDeque<DemuxPacket>,
    video_need_extradata: bool,
    video_discontinuity: bool,
    audio_discontinuity: bool,
    eof: bool,
    /// Maps keyframe/cluster timestamp (in Segment ticks) -> absolute file offset of the Cluster element.
    seek_clusters: BTreeMap<u64, u64>,
    temp_frame: MkvFrame,
}

impl MkvDemuxer {
    fn open(path: &Path) -> Result<Self> {
        let reader = SharedMkvReader {
            inner: Arc::new(Mutex::new(BufReader::new(File::open(path)?))),
        };
        let mkv = MatroskaFile::open(reader.clone())
            .map_err(|e| NvdecError::InvalidContainer(format!("failed to open MKV: {e}")))?;

        let timestamp_scale_ns = mkv.info().timestamp_scale().get();
        let mut duration_us = mkv
            .info()
            .duration()
            .map(|d| ((d * timestamp_scale_ns as f64) / 1000.0).round() as i64)
            .unwrap_or(0);

        let video_entry = mkv
            .tracks()
            .iter()
            .find(|t| t.track_type() == MkvTrackType::Video && t.flag_enabled())
            .or_else(|| mkv.tracks().iter().find(|t| t.track_type() == MkvTrackType::Video))
            .ok_or_else(|| NvdecError::Unsupported("MKV contains no video track".into()))?;

        let video_track_num = video_entry.track_number().get();
        let seek_clusters = scan_mkv_seek_index(path, Some(video_track_num)).unwrap_or_default();
        let vmeta = video_entry
            .video()
            .ok_or_else(|| NvdecError::InvalidContainer("MKV video track missing Video element".into()))?;
        let width = vmeta.pixel_width().get() as u32;
        let height = vmeta.pixel_height().get() as u32;
        let video_header_strip = extract_header_stripping_prefix(video_entry);

        let codec_priv = video_entry.codec_private().unwrap_or(&[]);
        let (vcodec, extradata_annexb, nal_length_size, parsed_depth) = match video_entry.codec_id() {
            "V_MPEG4/ISO/AVC" => {
                if codec_priv.is_empty() {
                    (VideoCodec::H264, Vec::new(), 0, 8)
                } else {
                    let parsed = parse_avcc(codec_priv)?;
                    (VideoCodec::H264, parsed.extradata_annexb, parsed.nal_length_size, parsed.bit_depth)
                }
            }
            "V_MPEGH/ISO/HEVC" => {
                if codec_priv.is_empty() {
                    (VideoCodec::Hevc, Vec::new(), 0, 8)
                } else {
                    let parsed = parse_hvcc(codec_priv)?;
                    (VideoCodec::Hevc, parsed.extradata_annexb, parsed.nal_length_size, parsed.bit_depth)
                }
            }
            "V_AV1" => {
                if codec_priv.is_empty() {
                    (VideoCodec::Av1, Vec::new(), 0, 8)
                } else {
                    let parsed = parse_av1c(codec_priv)?;
                    (VideoCodec::Av1, parsed.config_obus, 0, parsed.bit_depth)
                }
            }
            "V_VP9" => (VideoCodec::Vp9, Vec::new(), 0, 8),
            other => {
                return Err(NvdecError::Unsupported(format!(
                    "unsupported MKV video codec: {other}"
                )));
            }
        };

        let bit_depth = vmeta
            .colour()
            .and_then(|c| c.bits_per_channel())
            .map(|b| b as u8)
            .unwrap_or(parsed_depth);

        let mut has_explicit_color = vmeta
            .colour()
            .is_some_and(|c| {
                c.matrix_coefficients().is_some()
                    || c.transfer_characteristics().is_some()
                    || c.primaries().is_some()
                    || c.range().is_some()
            });
        let color = if !has_explicit_color && vcodec == VideoCodec::Hevc {
            if let Some(sps_color) = extract_hevc_sps_vui_color(&extradata_annexb, height) {
                has_explicit_color = true;
                sps_color
            } else {
                mkv_colour_to_matrix(vmeta.colour(), height, bit_depth)
            }
        } else {
            mkv_colour_to_matrix(vmeta.colour(), height, bit_depth)
        };

        let (mut fps, mut fps_num, mut fps_den, mut video_default_dur_us) = match video_entry.default_duration() {
            Some(ns) if ns.get() > 0 => {
                let ns_val = ns.get();
                let fps = 1_000_000_000.0 / (ns_val as f64);
                let num = (fps * 1000.0).round() as u32;
                (fps, num.max(1), 1000, ((ns_val / 1000) as i64).max(1))
            }
            _ => (0.0, 0, 1, 0),
        };

        let audio_entry = mkv
            .tracks()
            .iter()
            .find(|t| t.track_type() == MkvTrackType::Audio && t.flag_enabled())
            .or_else(|| mkv.tracks().iter().find(|t| t.track_type() == MkvTrackType::Audio));

        let (audio_track_num, audio_info, audio_codec_delay_us, audio_header_strip) =
            if let Some(aentry) = audio_entry {
                if let Some(ainfo) = parse_mkv_audio_info(aentry)? {
                    let delay_us = (ainfo.codec_delay_ns / 1000) as i64;
                    let strip = extract_header_stripping_prefix(aentry);
                    (Some(aentry.track_number().get()), Some(ainfo), delay_us, strip)
                } else {
                    (None, None, 0, Vec::new())
                }
            } else {
                (None, None, 0, Vec::new())
            };

        let mut video_info = VideoTrackInfo {
            codec: vcodec,
            width,
            height,
            fps,
            fps_num,
            fps_den,
            duration_us,
            color,
            has_explicit_color,
            bit_depth,
            extradata_annexb,
        };

        let mut demuxer = Self {
            info: MediaInfo {
                container: ContainerFormat::Mkv,
                width,
                height,
                fps,
                duration_us,
                codec: video_info.codec,
                color,
                has_audio: audio_info.is_some(),
                video: video_info.clone(),
                audio: audio_info,
            },
            reader,
            mkv,
            timestamp_scale_ns,
            video_track_num,
            audio_track_num,
            nal_length_size,
            video_default_dur_us,
            audio_codec_delay_us,
            video_header_strip,
            audio_header_strip,
            last_raw_audio_ts: None,
            next_laced_audio_pts_us: 0,
            video_queue: VecDeque::with_capacity(16),
            audio_queue: VecDeque::with_capacity(32),
            video_need_extradata: true,
            video_discontinuity: false,
            audio_discontinuity: false,
            eof: false,
            seek_clusters,
            temp_frame: MkvFrame::default(),
        };

        if fps <= 0.0 || duration_us <= 0 {
            let (probed_fps_dur_us, probed_total_dur_us) = demuxer.probe_missing_timing(fps <= 0.0, duration_us <= 0)?;
            if fps <= 0.0 {
                let dur_us = if probed_fps_dur_us > 0 { probed_fps_dur_us } else { 33_333 };
                video_default_dur_us = dur_us;
                fps = 1_000_000.0 / (dur_us as f64);
                fps_num = (fps * 1000.0).round() as u32;
                fps_den = 1000;
            }
            if duration_us <= 0 && probed_total_dur_us > 0 {
                duration_us = probed_total_dur_us;
            }
            video_info.fps = fps;
            video_info.fps_num = fps_num.max(1);
            video_info.fps_den = fps_den;
            video_info.duration_us = duration_us;
            demuxer.video_default_dur_us = video_default_dur_us;
            demuxer.info.fps = fps;
            demuxer.info.duration_us = duration_us;
            demuxer.info.video = video_info;
            demuxer.reopen_at_cluster(0)?;
            demuxer.video_discontinuity = false;
            demuxer.audio_discontinuity = false;
        }

        Ok(demuxer)
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn ticks_to_us(&self, ticks: u64) -> i64 {
        ((u128::from(ticks) * u128::from(self.timestamp_scale_ns)) / 1000) as i64
    }

    fn us_to_ticks(&self, us: i64) -> u64 {
        let us = us.max(0) as u128;
        ((us * 1000) / u128::from(self.timestamp_scale_ns.max(1))) as u64
    }

    fn pump_one(&mut self) -> Result<bool> {
        if self.eof {
            return Ok(false);
        }
        loop {
            let has_more = self
                .mkv
                .next_frame(&mut self.temp_frame)
                .map_err(|e| NvdecError::InvalidContainer(format!("MKV read error: {e}")))?;
            if !has_more {
                self.eof = true;
                return Ok(false);
            }

            if self.temp_frame.track == self.video_track_num {
                let raw_ts = self.temp_frame.timestamp;
                let pts_us = self.ticks_to_us(raw_ts);
                let duration_us = self
                    .temp_frame
                    .duration
                    .map(|d| self.ticks_to_us(d))
                    .unwrap_or(self.video_default_dur_us);

                let raw_bytes: std::borrow::Cow<'_, [u8]> = if self.video_header_strip.is_empty() {
                    std::borrow::Cow::Borrowed(&self.temp_frame.data)
                } else {
                    let mut combined =
                        Vec::with_capacity(self.video_header_strip.len() + self.temp_frame.data.len());
                    combined.extend_from_slice(&self.video_header_strip);
                    combined.extend_from_slice(&self.temp_frame.data);
                    std::borrow::Cow::Owned(combined)
                };

                let (mut data, detected_idr) = convert_packet_to_annexb(
                    self.info.codec,
                    &raw_bytes,
                    self.nal_length_size,
                    &self.info.video.extradata_annexb,
                    false,
                )?;
                let is_keyframe = self.temp_frame.is_keyframe.unwrap_or(detected_idr) || detected_idr;
                let should_inject = (self.video_need_extradata || is_keyframe)
                    && !self.info.video.extradata_annexb.is_empty();
                if should_inject {
                    let already_has_param = match self.info.codec {
                        VideoCodec::Av1 => av1_has_sequence_header(&data),
                        VideoCodec::H264 | VideoCodec::Hevc => scan_annexb_nalus(self.info.codec, &data).0,
                        VideoCodec::Vp9 => true,
                    };
                    if !already_has_param {
                        let mut prefixed =
                            Vec::with_capacity(self.info.video.extradata_annexb.len() + data.len());
                        prefixed.extend_from_slice(&self.info.video.extradata_annexb);
                        prefixed.extend_from_slice(&data);
                        data = prefixed;
                    }
                }
                self.video_need_extradata = false;
                let is_discontinuity = std::mem::take(&mut self.video_discontinuity);
                self.video_queue.push_back(DemuxPacket {
                    stream_kind: StreamKind::Video,
                    data,
                    pts_us,
                    dts_us: pts_us,
                    duration_us,
                    is_keyframe,
                    is_discontinuity,
                });
                return Ok(true);
            } else if Some(self.temp_frame.track) == self.audio_track_num {
                let raw_ts = self.temp_frame.timestamp;
                let base_pts_us = self.ticks_to_us(raw_ts) - self.audio_codec_delay_us;
                let payload = if self.audio_header_strip.is_empty() {
                    std::mem::take(&mut self.temp_frame.data)
                } else {
                    let mut combined =
                        Vec::with_capacity(self.audio_header_strip.len() + self.temp_frame.data.len());
                    combined.extend_from_slice(&self.audio_header_strip);
                    combined.extend_from_slice(&self.temp_frame.data);
                    combined
                };
                let mut duration_us = self
                    .temp_frame
                    .duration
                    .map(|d| self.ticks_to_us(d))
                    .unwrap_or(0);
                if duration_us <= 0 {
                    if let Some(ref ainfo) = self.info.audio {
                        duration_us = infer_audio_packet_duration_us(ainfo, &payload);
                    }
                }
                let pts_us = if self.last_raw_audio_ts == Some(raw_ts) {
                    self.next_laced_audio_pts_us.max(base_pts_us)
                } else {
                    self.last_raw_audio_ts = Some(raw_ts);
                    base_pts_us
                };
                self.next_laced_audio_pts_us = pts_us + duration_us.max(0);
                let is_discontinuity = std::mem::take(&mut self.audio_discontinuity);
                const MAX_MKV_BUFFERED_AUDIO_PACKETS: usize = 512;
                if self.audio_queue.len() >= MAX_MKV_BUFFERED_AUDIO_PACKETS {
                    self.audio_queue.pop_front();
                    if let Some(front) = self.audio_queue.front_mut() {
                        front.is_discontinuity = true;
                    }
                }
                self.audio_queue.push_back(DemuxPacket {
                    stream_kind: StreamKind::Audio,
                    data: payload,
                    pts_us,
                    dts_us: pts_us,
                    duration_us,
                    is_keyframe: true,
                    is_discontinuity,
                });
                return Ok(true);
            }
        }
    }

    fn next_video_packet(&mut self) -> Result<Option<DemuxPacket>> {
        while self.video_queue.is_empty() {
            if !self.pump_one()? {
                break;
            }
        }
        Ok(self.video_queue.pop_front())
    }

    fn next_audio_packet(&mut self) -> Result<Option<DemuxPacket>> {
        if self.audio_track_num.is_none() {
            return Ok(None);
        }
        while self.audio_queue.is_empty() {
            if !self.pump_one()? {
                break;
            }
        }
        Ok(self.audio_queue.pop_front())
    }

    fn next_interleaved_packet(&mut self) -> Result<Option<DemuxPacket>> {
        if self.video_queue.is_empty() && self.audio_queue.is_empty() {
            self.pump_one()?;
        }
        match (self.video_queue.front(), self.audio_queue.front()) {
            (Some(v), Some(a)) => {
                if v.pts_us <= a.pts_us {
                    Ok(self.video_queue.pop_front())
                } else {
                    Ok(self.audio_queue.pop_front())
                }
            }
            (Some(_), None) => Ok(self.video_queue.pop_front()),
            (None, Some(_)) => Ok(self.audio_queue.pop_front()),
            (None, None) => Ok(None),
        }
    }

    fn probe_missing_timing(&mut self, need_fps: bool, need_duration: bool) -> Result<(i64, i64)> {
        let mut inferred_frame_dur = 0i64;
        if need_fps {
            let mut pts_list = Vec::with_capacity(24);
            while pts_list.len() < 24 && self.mkv.next_frame(&mut self.temp_frame).unwrap_or(false) {
                if self.temp_frame.track == self.video_track_num {
                    pts_list.push(self.ticks_to_us(self.temp_frame.timestamp));
                }
            }
            pts_list.sort_unstable();
            let mut deltas: Vec<i64> = pts_list
                .windows(2)
                .map(|w| w[1] - w[0])
                .filter(|&d| d > 1_000 && d < 500_000)
                .collect();
            deltas.sort_unstable();
            if !deltas.is_empty() {
                inferred_frame_dur = deltas[deltas.len() / 2];
            }
        }

        let mut max_end_us = 0i64;
        if need_duration {
            let start_off = self
                .seek_clusters
                .iter()
                .next_back()
                .map(|(_, &off)| off)
                .unwrap_or(0);
            self.reopen_at_cluster(start_off)?;
            while self.mkv.next_frame(&mut self.temp_frame).unwrap_or(false) {
                if self.temp_frame.track == self.video_track_num {
                    let pts = self.ticks_to_us(self.temp_frame.timestamp);
                    let dur = self
                        .temp_frame
                        .duration
                        .map(|d| self.ticks_to_us(d))
                        .unwrap_or(inferred_frame_dur.max(self.video_default_dur_us));
                    max_end_us = max_end_us.max(pts + dur.max(0));
                } else if Some(self.temp_frame.track) == self.audio_track_num {
                    let pts = self.ticks_to_us(self.temp_frame.timestamp) - self.audio_codec_delay_us;
                    let dur = self
                        .temp_frame
                        .duration
                        .map(|d| self.ticks_to_us(d))
                        .unwrap_or(0);
                    max_end_us = max_end_us.max(pts + dur.max(0));
                }
            }
        }

        Ok((inferred_frame_dur, max_end_us))
    }

    fn seek(&mut self, target_us: i64) -> Result<i64> {
        let target_ticks = self.us_to_ticks(target_us);
        let target_us_clamped = target_us.max(0);
        let audio_preroll_us = self
            .info
            .audio
            .as_ref()
            .map(|a| ((a.seek_pre_roll_ns / 1000) as i64).max(25_000))
            .unwrap_or(25_000);

        // Pick candidate clusters whose cue/cluster timestamp <= target_ticks.
        let mut cluster_candidates: Vec<u64> = self
            .seek_clusters
            .range(..=target_ticks)
            .map(|(_, &off)| off)
            .collect();
        if cluster_candidates.is_empty() {
            if let Some((_, &first_off)) = self.seek_clusters.iter().next() {
                cluster_candidates.push(first_off);
            }
        }
        cluster_candidates.dedup();

        // Walk backward across candidate clusters until we find one containing a video keyframe <= target_us.
        let mut chosen_video: Vec<DemuxPacket> = Vec::new();
        let mut chosen_audio: Vec<DemuxPacket> = Vec::new();
        let mut landed_pts_us = 0i64;

        for &cluster_off in cluster_candidates.iter().rev() {
            self.reopen_at_cluster(cluster_off)?;
            let mut vbuf = Vec::new();
            let mut abuf = Vec::new();
            let mut last_kf_v_idx: Option<usize> = None;
            let mut last_kf_pts: i64 = 0;

            loop {
                if !self.pump_one()? {
                    break;
                }
                while let Some(vp) = self.video_queue.pop_front() {
                    let over_target = vp.pts_us > target_us_clamped;
                    if vp.is_keyframe && !over_target {
                        last_kf_v_idx = Some(vbuf.len());
                        last_kf_pts = vp.pts_us;
                    }
                    vbuf.push(vp);
                    if over_target && last_kf_v_idx.is_some() {
                        break;
                    }
                }
                while let Some(ap) = self.audio_queue.pop_front() {
                    abuf.push(ap);
                }
                if let Some(last_v) = vbuf.last() {
                    if last_v.pts_us > target_us_clamped {
                        break;
                    }
                }
            }

            if let Some(kf_idx) = last_kf_v_idx {
                chosen_video = vbuf.split_off(kf_idx);
                if let Some(first_v) = chosen_video.first_mut() {
                    first_v.is_discontinuity = true;
                }
                chosen_audio = abuf
                    .into_iter()
                    .filter(|a| a.pts_us + audio_preroll_us >= last_kf_pts)
                    .collect();
                if let Some(first_a) = chosen_audio.first_mut() {
                    first_a.is_discontinuity = true;
                }
                landed_pts_us = last_kf_pts;
                break;
            }
        }

        // If no cluster before target contained a keyframe <= target (e.g. seek near t=0 when
        // first keyframe starts slightly after 0, or file lacks keyframe tags), locate the earliest keyframe.
        if chosen_video.is_empty() {
            let start_off = cluster_candidates.first().copied().unwrap_or(0);
            self.reopen_at_cluster(start_off)?;
            let mut vbuf = Vec::new();
            let mut abuf = Vec::new();
            let mut first_kf_idx: Option<usize> = None;
            while self.pump_one()? {
                while let Some(vp) = self.video_queue.pop_front() {
                    if first_kf_idx.is_none() && vp.is_keyframe {
                        first_kf_idx = Some(vbuf.len());
                    }
                    vbuf.push(vp);
                }
                while let Some(ap) = self.audio_queue.pop_front() {
                    abuf.push(ap);
                }
                if first_kf_idx.is_some() {
                    break;
                }
            }
            if !vbuf.is_empty() {
                let idx = first_kf_idx.unwrap_or(0);
                chosen_video = vbuf.split_off(idx);
                if let Some(first_v) = chosen_video.first_mut() {
                    first_v.is_discontinuity = true;
                    landed_pts_us = first_v.pts_us;
                }
                chosen_audio = abuf
                    .into_iter()
                    .filter(|a| a.pts_us + audio_preroll_us >= landed_pts_us)
                    .collect();
                if let Some(first_a) = chosen_audio.first_mut() {
                    first_a.is_discontinuity = true;
                }
            }
        }

        // Keep any remaining packets already pumped and put chosen frames at the front.
        for vp in chosen_video.into_iter().rev() {
            self.video_queue.push_front(vp);
        }
        for ap in chosen_audio.into_iter().rev() {
            self.audio_queue.push_front(ap);
        }
        Ok(landed_pts_us)
    }

    fn reopen_at_cluster(&mut self, cluster_offset: u64) -> Result<()> {
        {
            let mut f = self.reader.inner.lock();
            f.seek(SeekFrom::Start(0))?;
        }
        self.mkv = MatroskaFile::open(self.reader.clone())
            .map_err(|e| NvdecError::InvalidContainer(format!("MKV reopen error: {e}")))?;
        if cluster_offset > 0 {
            let mut f = self.reader.inner.lock();
            f.seek(SeekFrom::Start(cluster_offset))?;
        }
        self.reset_queues_for_seek();
        Ok(())
    }

    fn reset_queues_for_seek(&mut self) {
        self.video_queue.clear();
        self.audio_queue.clear();
        self.last_raw_audio_ts = None;
        self.next_laced_audio_pts_us = 0;
        self.video_need_extradata = true;
        self.video_discontinuity = true;
        self.audio_discontinuity = true;
        self.eof = false;
    }

    fn disable_audio(&mut self) {
        self.audio_track_num = None;
        self.audio_queue.clear();
    }
}

fn parse_mkv_seek_head_for_cues<R: Read + Seek>(
    r: &mut R,
    sh_start: u64,
    sh_end: u64,
    seg_data_start: u64,
) -> Result<Option<u64>> {
    let mut pos = sh_start;
    while pos < sh_end {
        r.seek(SeekFrom::Start(pos))?;
        let Some((el_id, s_start, s_end)) = read_ebml_element_hdr(r, sh_end)? else {
            break;
        };
        if el_id == 0x4DBB {
            // Seek entry
            let mut seek_id: Option<u64> = None;
            let mut seek_pos: Option<u64> = None;
            let mut epos = s_start;
            while epos < s_end {
                r.seek(SeekFrom::Start(epos))?;
                let Some((sub_id, d_start, d_end)) = read_ebml_element_hdr(r, s_end)? else {
                    break;
                };
                match sub_id {
                    0x53AB => seek_id = Some(read_ebml_uint(r, d_end - d_start)?),
                    0x53AC => seek_pos = Some(read_ebml_uint(r, d_end - d_start)?),
                    _ => {}
                }
                if d_end <= epos {
                    break;
                }
                epos = d_end;
            }
            if seek_id == Some(0x1C53_BB6B) {
                if let Some(rel) = seek_pos {
                    return Ok(Some(seg_data_start.saturating_add(rel)));
                }
            }
        }
        if s_end <= pos {
            break;
        }
        pos = s_end;
    }
    Ok(None)
}

/// Scans top-level MKV Clusters (and Cues if present) to build a fast, bug-free
/// `(timestamp_ticks -> cluster_file_offset)` seek map without hitting `matroska-demuxer`'s
/// `CueRelativePosition` seek bug.
fn scan_mkv_seek_index(path: &Path, video_track_num: Option<u64>) -> Result<BTreeMap<u64, u64>> {
    let mut f = BufReader::new(File::open(path)?);
    let file_len = f.seek(SeekFrom::End(0))?;
    f.seek(SeekFrom::Start(0))?;

    let mut index = BTreeMap::new();
    // 1. Skip EBML header
    let Some((id, _, end)) = read_ebml_element_hdr(&mut f, file_len)? else {
        return Ok(index);
    };
    if id != 0x1A45_DFA3 {
        return Ok(index);
    }
    f.seek(SeekFrom::Start(end))?;

    // 2. Enter Segment
    let Some((seg_id, seg_data_start, seg_end)) = read_ebml_element_hdr(&mut f, file_len)? else {
        return Ok(index);
    };
    if seg_id != 0x1853_8067 {
        return Ok(index);
    }

    let mut cues_offset: Option<u64> = None;
    let mut pos = seg_data_start;
    while pos < seg_end {
        f.seek(SeekFrom::Start(pos))?;
        let Some((el_id, el_data_start, el_end)) = read_ebml_element_hdr(&mut f, seg_end)? else {
            break;
        };
        match el_id {
            0x114D_9B74 if cues_offset.is_none() => {
                // SeekHead: locate Cues directly without scanning every Cluster of multi-GB files!
                if let Ok(Some(c_off)) =
                    parse_mkv_seek_head_for_cues(&mut f, el_data_start, el_end, seg_data_start)
                {
                    if c_off < seg_end {
                        cues_offset = Some(c_off);
                    }
                }
            }
            0x1C53_BB6B => {
                // Cues element
                cues_offset = Some(pos);
            }
            0x1F43_B675 => {
                // Cluster element: read its Timestamp child (0xE7) if immediately present
                let first_ts = read_cluster_timestamp(&mut f, el_data_start, el_end)?;
                if let Some(c_off) = cues_offset.take() {
                    f.seek(SeekFrom::Start(c_off))?;
                    if let Some((cid, c_start, c_end)) = read_ebml_element_hdr(&mut f, seg_end)? {
                        if cid == 0x1C53_BB6B {
                            let _ = parse_mkv_cues_into(
                                &mut f,
                                c_start,
                                c_end,
                                seg_data_start,
                                video_track_num,
                                &mut index,
                            );
                        }
                    }
                    if !index.is_empty() {
                        if let Some(ts) = first_ts {
                            index.entry(ts).or_insert(pos);
                        }
                        return Ok(index);
                    }
                }
                if let Some(ts) = first_ts {
                    index.entry(ts).or_insert(pos);
                }
            }
            _ => {}
        }
        if el_end <= pos {
            break;
        }
        pos = el_end;
    }

    if let Some(c_off) = cues_offset {
        f.seek(SeekFrom::Start(c_off))?;
        if let Some((_, c_start, c_end)) = read_ebml_element_hdr(&mut f, seg_end)? {
            parse_mkv_cues_into(
                &mut f,
                c_start,
                c_end,
                seg_data_start,
                video_track_num,
                &mut index,
            )?;
        }
    }

    Ok(index)
}

fn parse_mkv_cues_into<R: Read + Seek>(
    r: &mut R,
    cues_start: u64,
    cues_end: u64,
    seg_data_start: u64,
    video_track_num: Option<u64>,
    index: &mut BTreeMap<u64, u64>,
) -> Result<()> {
    let mut pos = cues_start;
    while pos < cues_end {
        r.seek(SeekFrom::Start(pos))?;
        let Some((el_id, p_start, p_end)) = read_ebml_element_hdr(r, cues_end)? else {
            break;
        };
        if el_id == 0xBB {
            // CuePoint
            let mut cue_time: Option<u64> = None;
            let mut preferred_cluster: Option<u64> = None;
            let mut any_cluster: Option<u64> = None;
            let mut cpos = p_start;
            while cpos < p_end {
                r.seek(SeekFrom::Start(cpos))?;
                let Some((sub_id, s_start, s_end)) = read_ebml_element_hdr(r, p_end)? else {
                    break;
                };
                match sub_id {
                    0xB3 => {
                        cue_time = Some(read_ebml_uint(r, s_end - s_start)?);
                    }
                    0xB7 => {
                        let mut track_num: Option<u64> = None;
                        let mut c_pos: Option<u64> = None;
                        let mut tpos = s_start;
                        while tpos < s_end {
                            r.seek(SeekFrom::Start(tpos))?;
                            let Some((tid, ts_start, ts_end)) = read_ebml_element_hdr(r, s_end)? else {
                                break;
                            };
                            match tid {
                                0xF7 => track_num = Some(read_ebml_uint(r, ts_end - ts_start)?),
                                0xF1 => c_pos = Some(read_ebml_uint(r, ts_end - ts_start)?),
                                _ => {}
                            }
                            if ts_end <= tpos {
                                break;
                            }
                            tpos = ts_end;
                        }
                        if let Some(cp) = c_pos {
                            if any_cluster.is_none() {
                                any_cluster = Some(cp);
                            }
                            if video_track_num.is_some() && track_num == video_track_num {
                                preferred_cluster = Some(cp);
                            }
                        }
                    }
                    _ => {}
                }
                if s_end <= cpos {
                    break;
                }
                cpos = s_end;
            }
            if let Some(t) = cue_time {
                if let Some(cp) = preferred_cluster.or(any_cluster) {
                    index.insert(t, seg_data_start + cp);
                }
            }
        }
        if p_end <= pos {
            break;
        }
        pos = p_end;
    }
    Ok(())
}

fn read_cluster_timestamp<R: Read + Seek>(r: &mut R, start: u64, end: u64) -> Result<Option<u64>> {
    let mut pos = start;
    let limit = end.min(start + 128);
    while pos < limit {
        r.seek(SeekFrom::Start(pos))?;
        let Some((id, dstart, dend)) = read_ebml_element_hdr(r, end)? else {
            break;
        };
        if id == 0xE7 {
            return Ok(Some(read_ebml_uint(r, dend - dstart)?));
        }
        if id == 0xA3 || id == 0xA0 {
            break;
        }
        pos = dend;
    }
    Ok(None)
}

fn read_ebml_element_hdr<R: Read + Seek>(r: &mut R, limit: u64) -> Result<Option<(u32, u64, u64)>> {
    let cur = r.stream_position()?;
    if cur >= limit {
        return Ok(None);
    }
    let Some((id, _)) = read_ebml_vint(r, true)? else {
        return Ok(None);
    };
    let Some((size, is_unknown)) = read_ebml_vint(r, false)? else {
        return Ok(None);
    };
    let data_start = r.stream_position()?;
    let end = if is_unknown {
        limit
    } else {
        data_start.saturating_add(size).min(limit)
    };
    Ok(Some((id as u32, data_start, end)))
}

fn read_ebml_vint<R: Read>(r: &mut R, keep_marker: bool) -> Result<Option<(u64, bool)>> {
    let mut first = [0u8; 1];
    if r.read(&mut first)? == 0 {
        return Ok(None);
    }
    let b0 = first[0];
    if b0 == 0 {
        return Ok(None);
    }
    let len = b0.leading_zeros() as usize + 1;
    if len > 8 {
        return Ok(None);
    }
    let mask = if len == 8 { 0 } else { 0xFFu8 >> len };
    let mut val = u64::from(if keep_marker { b0 } else { b0 & mask });
    let mut all_ones = (b0 & mask) == mask;
    if len > 1 {
        let mut rest = [0u8; 7];
        r.read_exact(&mut rest[..len - 1])?;
        for &b in &rest[..len - 1] {
            val = (val << 8) | u64::from(b);
            if b != 0xFF {
                all_ones = false;
            }
        }
    }
    Ok(Some((val, !keep_marker && all_ones)))
}

fn read_ebml_uint<R: Read>(r: &mut R, len: u64) -> Result<u64> {
    let len = (len as usize).min(8);
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf[..len])?;
    let mut v = 0u64;
    for &b in &buf[..len] {
        v = (v << 8) | u64::from(b);
    }
    Ok(v)
}

fn extract_header_stripping_prefix(track: &matroska_demuxer::TrackEntry) -> Vec<u8> {
    let Some(encodings) = track.content_encodings() else {
        return Vec::new();
    };
    let mut entries: Vec<_> = encodings
        .iter()
        .filter(|e| (e.scope() & 1) != 0)
        .collect();
    entries.sort_by_key(|e| e.order());
    let mut out = Vec::new();
    for enc in entries.into_iter().rev() {
        if let matroska_demuxer::ContentEncodingValue::Compression(comp) = enc.encoding() {
            if comp.algo() == matroska_demuxer::ContentCompAlgo::Stripping {
                if let Some(settings) = comp.settings() {
                    out.extend_from_slice(settings);
                }
            }
        }
    }
    out
}

fn infer_audio_packet_duration_us(info: &AudioTrackInfo, data: &[u8]) -> i64 {
    match info.codec {
        AudioCodec::Opus if !data.is_empty() => {
            let toc = data[0];
            let cfg = toc >> 3;
            let frame_us = match cfg {
                12 | 16 | 20 | 24 | 28 => 10_000i64,
                13 | 17 | 21 | 25 | 29 => 20_000,
                14 | 18 | 22 | 26 | 30 => 40_000,
                15 | 19 | 23 | 27 | 31 => 60_000,
                0 | 4 | 8 => 10_000,
                1 | 5 | 9 => 20_000,
                2 | 6 | 10 => 40_000,
                3 | 7 | 11 => 60_000,
                _ => 20_000,
            };
            let frames_per_pkt = match toc & 0x03 {
                0 => 1,
                1 | 2 => 2,
                3 => data.get(1).map(|&b| i64::from(b & 0x3F).max(1)).unwrap_or(1),
                _ => 1,
            };
            frame_us * frames_per_pkt
        }
        AudioCodec::PcmS16Le
        | AudioCodec::PcmS16Be
        | AudioCodec::PcmS24Le
        | AudioCodec::PcmS24Be
        | AudioCodec::PcmS32Le
        | AudioCodec::PcmS32Be
        | AudioCodec::PcmF32Le
        | AudioCodec::PcmF32Be
        | AudioCodec::PcmF64Le
        | AudioCodec::PcmF64Be
        | AudioCodec::PcmU8 => {
            let bps = match info.codec {
                AudioCodec::PcmU8 => 1usize,
                AudioCodec::PcmS16Le | AudioCodec::PcmS16Be => 2,
                AudioCodec::PcmS24Le | AudioCodec::PcmS24Be => 3,
                AudioCodec::PcmS32Le
                | AudioCodec::PcmS32Be
                | AudioCodec::PcmF32Le
                | AudioCodec::PcmF32Be => 4,
                AudioCodec::PcmF64Le | AudioCodec::PcmF64Be => 8,
                _ => 2,
            };
            let frame_bytes = bps * usize::from(info.channels.max(1));
            if frame_bytes > 0 && info.sample_rate > 0 {
                let samples = data.len() / frame_bytes;
                return ((samples as i128 * 1_000_000) / i128::from(info.sample_rate)) as i64;
            }
            0
        }
        AudioCodec::Aac if info.sample_rate > 0 => {
            ((1024i128 * 1_000_000) / i128::from(info.sample_rate)) as i64
        }
        _ => 0,
    }
}

fn mkv_colour_to_matrix(
    colour: Option<&matroska_demuxer::Colour>,
    height: u32,
    bit_depth: u8,
) -> ColorMatrix {
    let Some(c) = colour else {
        return if bit_depth > 8 {
            ColorMatrix::Bt709Limited
        } else {
            color_matrix_from_cicp(0, 0, 0, false, height)
        };
    };
    let full = matches!(c.range(), Some(matroska_demuxer::Range::Full));
    let mc = match c.matrix_coefficients() {
        Some(matroska_demuxer::MatrixCoefficients::Bt709) => 1,
        Some(matroska_demuxer::MatrixCoefficients::Bt470bg)
        | Some(matroska_demuxer::MatrixCoefficients::Smpte170) => 6,
        Some(matroska_demuxer::MatrixCoefficients::Bt2020Ncl)
        | Some(matroska_demuxer::MatrixCoefficients::Bt2020Cl) => 9,
        _ => 0,
    };
    let tr = match c.transfer_characteristics() {
        Some(matroska_demuxer::TransferCharacteristics::Bt2100) => 16,
        Some(matroska_demuxer::TransferCharacteristics::Hlg) => 18,
        Some(matroska_demuxer::TransferCharacteristics::Bt709) => 1,
        _ => 0,
    };
    let pr = match c.primaries() {
        Some(matroska_demuxer::Primaries::Bt2020) => 9,
        Some(matroska_demuxer::Primaries::Bt709) => 1,
        Some(matroska_demuxer::Primaries::Bt601)
        | Some(matroska_demuxer::Primaries::Smpte170) => 6,
        _ => 0,
    };
    if bit_depth > 8 && mc == 0 && tr == 0 && pr == 0 {
        return if full {
            ColorMatrix::Bt709Full
        } else {
            ColorMatrix::Bt709Limited
        };
    }
    color_matrix_from_cicp(pr, tr, mc, full, height)
}

fn synthesize_aac_asc(sample_rate: u32, channels: u16) -> Vec<u8> {
    let sr_idx: u8 = match sample_rate {
        96_000 => 0,
        88_200 => 1,
        64_000 => 2,
        48_000 => 3,
        44_100 => 4,
        32_000 => 5,
        24_000 => 6,
        22_050 => 7,
        16_000 => 8,
        12_000 => 9,
        11_025 => 10,
        8_000 => 11,
        7_350 => 12,
        _ => 4,
    };
    let ch_cfg: u8 = match channels {
        8 => 7,
        n => (n as u8).clamp(1, 6),
    };
    // audioObjectType = 2 (AAC-LC)
    let b0 = (2u8 << 3) | (sr_idx >> 1);
    let b1 = ((sr_idx & 0x01) << 7) | (ch_cfg << 3);
    vec![b0, b1]
}

fn parse_mkv_audio_info(track: &matroska_demuxer::TrackEntry) -> Result<Option<AudioTrackInfo>> {
    let Some(audio) = track.audio() else {
        return Ok(None);
    };
    let bit_depth = audio.bit_depth().map(|b| b.get() as u32);
    let codec = match track.codec_id() {
        "A_AAC" | "A_AAC/MPEG2/MAIN" | "A_AAC/MPEG2/LC" | "A_AAC/MPEG2/LC/SBR"
        | "A_AAC/MPEG4/MAIN" | "A_AAC/MPEG4/LC" | "A_AAC/MPEG4/LC/SBR"
        | "A_AAC/MPEG4/LTP" => AudioCodec::Aac,
        "A_MPEG/L3" => AudioCodec::Mp3,
        "A_MPEG/L2" => AudioCodec::Mp2,
        "A_MPEG/L1" => AudioCodec::Mp1,
        "A_AC3" | "A_AC3/BSID9" | "A_AC3/BSID10" => AudioCodec::Ac3,
        "A_EAC3" => AudioCodec::Eac3,
        "A_FLAC" => AudioCodec::Flac,
        "A_VORBIS" => AudioCodec::Vorbis,
        "A_OPUS" => AudioCodec::Opus,
        "A_ALAC" => AudioCodec::Alac,
        "A_PCM/INT/LIT" => match bit_depth.unwrap_or(16) {
            8 => AudioCodec::PcmU8,
            16 => AudioCodec::PcmS16Le,
            24 => AudioCodec::PcmS24Le,
            32 => AudioCodec::PcmS32Le,
            _ => return Ok(None),
        },
        "A_PCM/INT/BIG" => match bit_depth.unwrap_or(16) {
            16 => AudioCodec::PcmS16Be,
            24 => AudioCodec::PcmS24Be,
            32 => AudioCodec::PcmS32Be,
            _ => return Ok(None),
        },
        "A_PCM/FLOAT/IEEE" => match bit_depth.unwrap_or(32) {
            32 => AudioCodec::PcmF32Le,
            64 => AudioCodec::PcmF64Le,
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };

    let sample_rate = audio.sampling_frequency().round() as u32;
    let channels = audio.channels().get() as u16;
    let raw_priv = track.codec_private().unwrap_or(&[]);
    let extra_data = match codec {
        AudioCodec::Vorbis => unpack_mkv_vorbis_extradata(raw_priv)?,
        AudioCodec::Flac => unpack_mkv_flac_extradata(raw_priv)?,
        AudioCodec::Aac if raw_priv.is_empty() => synthesize_aac_asc(sample_rate, channels),
        _ => raw_priv.to_vec(),
    };

    Ok(Some(AudioTrackInfo {
        codec,
        sample_rate,
        channels,
        bits_per_sample: bit_depth,
        extra_data,
        codec_delay_ns: track.codec_delay().unwrap_or(0),
        seek_pre_roll_ns: track.seek_pre_roll().unwrap_or(0),
    }))
}

fn unpack_mkv_vorbis_extradata(priv_data: &[u8]) -> Result<Vec<u8>> {
    if priv_data.is_empty() {
        return Err(NvdecError::InvalidContainer("empty MKV Vorbis CodecPrivate".into()));
    }
    let count_minus_1 = priv_data[0] as usize;
    let mut pos = 1usize;
    let mut lengths = Vec::with_capacity(count_minus_1 + 1);
    for _ in 0..count_minus_1 {
        let mut len = 0usize;
        while pos < priv_data.len() {
            let b = priv_data[pos];
            pos += 1;
            len += usize::from(b);
            if b < 255 {
                break;
            }
        }
        lengths.push(len);
    }
    let mut packets = Vec::with_capacity(count_minus_1 + 1);
    for len in lengths {
        if pos + len > priv_data.len() {
            return Err(NvdecError::InvalidContainer("truncated MKV Vorbis header".into()));
        }
        packets.push(&priv_data[pos..pos + len]);
        pos += len;
    }
    if pos < priv_data.len() {
        packets.push(&priv_data[pos..]);
    }
    let mut ident: Option<&[u8]> = None;
    let mut setup: Option<&[u8]> = None;
    for pkt in packets {
        match pkt.first().copied() {
            Some(1) => ident = Some(pkt),
            Some(5) => setup = Some(pkt),
            _ => {}
        }
    }
    let (Some(i), Some(s)) = (ident, setup) else {
        return Err(NvdecError::InvalidContainer(
            "MKV Vorbis CodecPrivate missing ident or setup header".into(),
        ));
    };
    let mut out = Vec::with_capacity(i.len() + s.len());
    out.extend_from_slice(i);
    out.extend_from_slice(s);
    Ok(out)
}

fn unpack_mkv_flac_extradata(priv_data: &[u8]) -> Result<Vec<u8>> {
    if priv_data.len() == 34 {
        return Ok(priv_data.to_vec());
    }
    if priv_data.len() < 42 || &priv_data[..4] != b"fLaC" {
        return Err(NvdecError::InvalidContainer(
            "invalid MKV FLAC CodecPrivate".into(),
        ));
    }
    // Extract the 34-byte STREAMINFO metadata block.
    Ok(priv_data[8..42].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_avcc_to_annexb_conversion() {
        // avcC: version=1, profile=100, compat=0, level=30, len_size=4 (0xFF),
        // 1 SPS [0x67, 0x64, 0x00, 0x1e], 1 PPS [0x68, 0xeb, 0xe3]
        let avcc = [
            0x01, 0x64, 0x00, 0x1e, 0xFF, 0xE1, 0x00, 0x04, 0x67, 0x64, 0x00, 0x1e, 0x01, 0x00,
            0x03, 0x68, 0xeb, 0xe3,
        ];
        let parsed = parse_avcc(&avcc).expect("parse avcC");
        assert_eq!(parsed.nal_length_size, 4);
        assert_eq!(
            parsed.extradata_annexb,
            vec![
                0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x1e, 0x00, 0x00, 0x00, 0x01, 0x68,
                0xeb, 0xe3
            ]
        );

        let pkt = [0x00, 0x00, 0x00, 0x03, 0x65, 0x88, 0x84];
        let (annexb, is_idr) =
            convert_packet_to_annexb(VideoCodec::H264, &pkt, 4, &parsed.extradata_annexb, true)
                .expect("convert packet");
        assert!(is_idr);
        assert!(annexb.starts_with(&parsed.extradata_annexb));
        assert!(annexb.ends_with(&[0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84]));
    }

    #[test]
    fn test_hvcc_to_annexb_conversion() {
        let mut hvcc = vec![0u8; 23];
        hvcc[0] = 1;
        hvcc[17] = 0xF8 | 2; // 10-bit (5 reserved 1-bits + bitDepthLumaMinus8 = 2)
        hvcc[21] = 0xFF; // nal_length_size = 4
        hvcc[22] = 2; // 2 arrays: VPS + SPS
        // Array 1: VPS (type 32), 1 NALU len 2
        hvcc.extend_from_slice(&[0xA0, 0x00, 0x01, 0x00, 0x02, 0x40, 0x01]);
        // Array 2: SPS (type 33), 1 NALU len 2
        hvcc.extend_from_slice(&[0xA1, 0x00, 0x01, 0x00, 0x02, 0x42, 0x01]);

        let parsed = parse_hvcc(&hvcc).expect("parse hvcC");
        assert_eq!(parsed.bit_depth, 10);
        assert_eq!(parsed.nal_length_size, 4);
        assert_eq!(
            parsed.extradata_annexb,
            vec![0, 0, 0, 1, 0x40, 0x01, 0, 0, 0, 1, 0x42, 0x01]
        );
    }

    #[test]
    fn test_dops_to_opus_head_endianness() {
        // dOps: version=0, ch=2, pre_skip=312 (0x0138 BE), rate=48000 (0x0000BB80 BE), gain=0, family=0
        let dops = [0x00, 0x02, 0x01, 0x38, 0x00, 0x00, 0xBB, 0x80, 0x00, 0x00, 0x00];
        let head = dops_to_opus_head(&dops).expect("convert dOps");
        assert_eq!(&head[..8], b"OpusHead");
        assert_eq!(head[8], 1); // RFC 7845 version 1
        assert_eq!(head[9], 2); // stereo
        assert_eq!(u16::from_le_bytes([head[10], head[11]]), 312);
        assert_eq!(u32::from_le_bytes([head[12], head[13], head[14], head[15]]), 48_000);
    }
}
