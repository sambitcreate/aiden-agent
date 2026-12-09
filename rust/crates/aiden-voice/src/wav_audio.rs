//! WAV audio encoding (`renderer/lib/wav-audio.ts`) and cloud chunk planning
//! (`renderer/lib/cloud-transcription-chunks.ts`).

/// Sample rate for cloud chunked recordings (16 kHz mono).
pub const CLOUD_CHUNK_SAMPLE_RATE: usize = 16_000;
/// Recordings up to 60 seconds go as one request.
pub const CLOUD_CHUNK_THRESHOLD_SECONDS: usize = 60;
/// Minimum chunk length in seconds when searching for a quiet cut.
pub const CLOUD_CHUNK_MIN_SECONDS: usize = 45;
/// Maximum chunk length in seconds.
pub const CLOUD_CHUNK_MAX_SECONDS: usize = 90;
/// Quietest window length inside the search range (ms).
pub const CLOUD_CHUNK_WINDOW_MS: usize = 300;
const CLOUD_CHUNK_HOP_MS: usize = 50;
const CLOUD_CHUNK_MIN_TAIL_SECONDS: usize = 10;

/// Encode 16-bit mono PCM samples into a RIFF/WAVE byte buffer.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn encode_mono_int16_wav(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36u32.saturating_add(data_bytes)).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate.saturating_mul(2)).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

/// Reads a RIFF/WAVE recording (PCM 16-bit, or 32-bit float) into 16 kHz mono PCM16: the
/// local engines take `{ kind: "pcm16" }` audio (`transcribeLocalPcm16`). Channels are
/// averaged and other rates are resampled linearly.
///
/// # Errors
/// Not a RIFF/WAVE file, or a format other than PCM16 / float32.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn decode_wav_to_pcm16_16k(bytes: &[u8]) -> Result<Vec<i16>, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("The recording is not a WAV file.".to_owned());
    }
    let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let mut format = None;
    let mut data: Option<&[u8]> = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32_at(at + 4) as usize;
        let body = at + 8;
        let end = body.saturating_add(len).min(bytes.len());
        if id == b"fmt " && end >= body + 16 {
            // (tag, channels, rate, bits); WAVE_FORMAT_EXTENSIBLE keeps the real tag in the sub-format.
            let mut tag = u16_at(body);
            if tag == 0xFFFE && end >= body + 26 {
                tag = u16_at(body + 24);
            }
            format = Some((tag, u16_at(body + 2).max(1), u32_at(body + 4), u16_at(body + 14)));
        } else if id == b"data" {
            data = Some(&bytes[body..end]);
        }
        at = body.saturating_add(len).saturating_add(len & 1);
    }
    let (Some((tag, channels, rate, bits)), Some(data)) = (format, data) else {
        return Err("The recording has no audio.".to_owned());
    };
    let frame_values: Vec<f32> = match (tag, bits) {
        (1, 16) => data.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0).collect(),
        (3, 32) => data.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect(),
        _ => return Err(format!("Unsupported WAV format (tag {tag}, {bits}-bit).")),
    };
    let channels = usize::from(channels);
    let mono: Vec<f32> =
        frame_values.chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32).collect();
    let resampled = if rate == 16_000 || rate == 0 || mono.is_empty() {
        mono
    } else {
        let ratio = f64::from(rate) / 16_000.0;
        let out_len = ((mono.len() as f64) / ratio).floor() as usize;
        (0..out_len)
            .map(|i| {
                let pos = i as f64 * ratio;
                let left = pos.floor() as usize;
                let right = (left + 1).min(mono.len() - 1);
                let t = (pos - left as f64) as f32;
                mono[left] * (1.0 - t) + mono[right] * t
            })
            .collect()
    };
    Ok(resampled.into_iter().map(|v| (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16).collect())
}

/// One sample-index slice planned for cloud transcription.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloudChunk {
    /// Inclusive start sample index.
    pub start: usize,
    /// Exclusive end sample index.
    pub end: usize,
}

/// Plan pause-aligned chunks of 45–90 seconds for recordings longer than 60 seconds.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
pub fn plan_cloud_chunks(samples: &[i16], sample_rate: usize) -> Vec<CloudChunk> {
    let total = samples.len();
    if total == 0 {
        return Vec::new();
    }
    if total <= CLOUD_CHUNK_THRESHOLD_SECONDS * sample_rate {
        return vec![CloudChunk { start: 0, end: total }];
    }
    let hop = (((CLOUD_CHUNK_HOP_MS as f64) / 1_000.0) * (sample_rate as f64)).round().max(1.0) as usize;
    let hops = total.div_ceil(hop);
    let mut energy = vec![0.0f64; hops + 1];
    for block in 0..hops {
        let mut sum = 0.0f64;
        let end = ((block + 1) * hop).min(total);
        for &s in &samples[block * hop..end] {
            let f = f64::from(s);
            sum += f * f;
        }
        energy[block + 1] = energy[block] + sum;
    }
    let window_hops = (CLOUD_CHUNK_WINDOW_MS / CLOUD_CHUNK_HOP_MS).max(1);
    let min_length = CLOUD_CHUNK_MIN_SECONDS * sample_rate;
    let max_length = CLOUD_CHUNK_MAX_SECONDS * sample_rate;
    let min_tail = CLOUD_CHUNK_MIN_TAIL_SECONDS * sample_rate;

    let mut chunks = Vec::new();
    let mut start = 0usize;
    while total.saturating_sub(start) > max_length {
        let from_hop = (start + min_length).div_ceil(hop);
        let max_end = (start + max_length).min(total.saturating_sub(min_tail));
        let window_samples = window_hops * hop;
        let mut cut = start + max_length;
        if max_end >= window_samples {
            let to_hop = (max_end - window_samples) / hop;
            if to_hop >= from_hop {
                let mut quietest = f64::INFINITY;
                for at in from_hop..=to_hop {
                    let level = energy[at + window_hops] - energy[at];
                    if level < quietest {
                        quietest = level;
                        cut = at * hop + window_samples / 2;
                    }
                }
            }
        }
        chunks.push(CloudChunk { start, end: cut });
        start = cut;
    }
    chunks.push(CloudChunk { start, end: total });
    chunks
}

/// Whether a cloud transcription error is worth one retry (429, 5xx, network).
#[must_use]
pub fn is_retryable_cloud_failure(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    if lower.contains("timed out") || lower.contains("cancel") {
        return false;
    }
    if let Some(rest) = message.split("Transcription failed: ").nth(1) {
        let code: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if code == "429" || (code.len() == 3 && code.starts_with('5')) {
            return true;
        }
    }
    lower.contains("fetch failed")
        || lower.contains("network")
        || lower.contains("econnreset")
        || lower.contains("econnrefused")
        || lower.contains("etimedout")
        || lower.contains("eai_again")
        || lower.contains("socket hang up")
}

/// The most header bytes [`WavStreamTail`] holds while it looks for the `data` chunk. CoreAudio
/// pads its WAVE header with a `FLLR` chunk so audio starts at 4 KiB; anything past this is not
/// a recording the tail can follow.
const MAX_WAV_STREAM_HEADER_BYTES: usize = 64 * 1024;

/// Follows a RIFF/WAVE file while a recorder is still writing it, turning each newly written
/// stretch into 16 kHz mono PCM16 (the live preview's input, `pcm16FromChunks`).
///
/// Feed it the file's bytes in order, from byte 0, in pieces of any size. It reads the chunk
/// list until the `data` chunk starts (a header may arrive in several pieces and may carry other
/// chunks first, such as CoreAudio's `FLLR` padding), ignores the data length the recorder has
/// not filled in yet, keeps partial frames for the next piece, averages channels and resamples
/// linearly across pieces, like [`decode_wav_to_pcm16_16k`] does for a whole file.
#[derive(Debug, Default)]
pub struct WavStreamTail {
    /// Header bytes (before the data chunk starts), then the partial frame left over.
    pending: Vec<u8>,
    format: Option<WavStreamFormat>,
    /// The resampler's read position, relative to `carry`.
    phase: f64,
    /// The last mono sample of the previous piece (the resampler's left neighbour).
    carry: Option<f32>,
    failed: bool,
}

#[derive(Clone, Copy, Debug)]
struct WavStreamFormat {
    float: bool,
    channels: usize,
    rate: u32,
    frame_bytes: usize,
}

impl WavStreamTail {
    /// A tail that has seen no bytes yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the header is read and audio is flowing.
    #[must_use]
    pub const fn streaming(&self) -> bool {
        self.format.is_some()
    }

    /// The next `bytes` of the file; returns the 16 kHz mono samples they complete.
    ///
    /// # Errors
    /// Not a RIFF/WAVE file, a format other than PCM16 / float32, or no `data` chunk within
    /// 64 KiB. After an error the tail stays failed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<i16>, String> {
        if self.failed {
            return Err("The recording can't be followed.".to_owned());
        }
        self.pending.extend_from_slice(bytes);
        if self.format.is_none() {
            match self.read_header() {
                Ok(Some((format, data_start))) => {
                    self.pending.drain(..data_start);
                    self.format = Some(format);
                }
                Ok(None) => return Ok(Vec::new()),
                Err(error) => {
                    self.failed = true;
                    self.pending.clear();
                    return Err(error);
                }
            }
        }
        let Some(format) = self.format else { return Ok(Vec::new()) };
        let whole = self.pending.len() - self.pending.len() % format.frame_bytes;
        let frames: Vec<u8> = self.pending.drain(..whole).collect();
        Ok(self.convert(format, &frames))
    }

    /// Parses the chunk list in `pending`; `Ok(None)` until the `data` chunk's header arrives.
    /// On success also returns where the audio starts in `pending`.
    fn read_header(&self) -> Result<Option<(WavStreamFormat, usize)>, String> {
        let b = &self.pending;
        if b.len() < 12 {
            return if b.iter().zip(b"RIFF").all(|(x, y)| x == y) {
                Ok(None)
            } else {
                Err("The recording is not a WAV file.".to_owned())
            };
        }
        if &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
            return Err("The recording is not a WAV file.".to_owned());
        }
        let u16_at = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        let u32_at = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let mut format = None;
        let mut at = 12;
        while at + 8 <= b.len() {
            let id = &b[at..at + 4];
            let len = u32_at(at + 4) as usize;
            let body = at + 8;
            if id == b"data" {
                let Some((tag, channels, rate, bits)) = format else {
                    return Err("The recording has no audio format.".to_owned());
                };
                let (float, sample_bytes) = match (tag, bits) {
                    (1, 16) => (false, 2),
                    (3, 32) => (true, 4),
                    _ => return Err(format!("Unsupported WAV format (tag {tag}, {bits}-bit).")),
                };
                let channels = usize::from(channels);
                return Ok(Some((
                    WavStreamFormat { float, channels, rate, frame_bytes: channels * sample_bytes },
                    body,
                )));
            }
            let end = body.saturating_add(len);
            if end > b.len() {
                break;
            }
            if id == b"fmt " && len >= 16 {
                let mut tag = u16_at(body);
                if tag == 0xFFFE && len >= 26 {
                    tag = u16_at(body + 24);
                }
                format = Some((tag, u16_at(body + 2).max(1), u32_at(body + 4), u16_at(body + 14)));
            }
            at = end.saturating_add(len & 1);
        }
        if b.len() > MAX_WAV_STREAM_HEADER_BYTES {
            return Err("The recording has no audio.".to_owned());
        }
        Ok(None)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::cast_sign_loss)]
    fn convert(&mut self, format: WavStreamFormat, frames: &[u8]) -> Vec<i16> {
        let sample = |b: &[u8]| {
            if format.float {
                f32::from_le_bytes([b[0], b[1], b[2], b[3]])
            } else {
                f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0
            }
        };
        let sample_bytes = format.frame_bytes / format.channels;
        let mono = frames
            .chunks_exact(format.frame_bytes)
            .map(|frame| frame.chunks_exact(sample_bytes).map(sample).sum::<f32>() / format.channels as f32);
        let to_i16 = |v: f32| (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        if format.rate == 16_000 || format.rate == 0 {
            if !format.float && format.channels == 1 {
                // The recorder's own format: the bytes are already the samples.
                return frames.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
            }
            return mono.map(to_i16).collect();
        }
        let ratio = f64::from(format.rate) / 16_000.0;
        let mut input: Vec<f32> = self.carry.into_iter().collect();
        input.extend(mono);
        let Some(&last) = input.last() else { return Vec::new() };
        let mut out = Vec::new();
        let mut pos = self.phase;
        while (pos.floor() as usize) + 1 < input.len() {
            let left = pos.floor() as usize;
            let t = (pos - left as f64) as f32;
            out.push(to_i16(input[left] * (1.0 - t) + input[left + 1] * t));
            pos += ratio;
        }
        // The last sample becomes index 0 of the next piece.
        self.phase = pos - (input.len() - 1) as f64;
        self.carry = Some(last);
        out
    }
}

#[cfg(test)]
mod wav_stream_tail_tests {
    use super::{WavStreamTail, decode_wav_to_pcm16_16k, encode_mono_int16_wav};

    fn ramp(n: usize) -> Vec<i16> {
        (0..n).map(|i| i16::try_from(i % 20_000).unwrap_or(0) - 10_000).collect()
    }

    /// A WAVE header like CoreAudio's: `fmt `, then a `FLLR` pad so audio starts at 4096.
    fn padded_header(rate: u32, channels: u16) -> Vec<u8> {
        let mut h = Vec::new();
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&0u32.to_le_bytes());
        h.extend_from_slice(b"WAVE");
        h.extend_from_slice(b"fmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&channels.to_le_bytes());
        h.extend_from_slice(&rate.to_le_bytes());
        h.extend_from_slice(&(rate * 2 * u32::from(channels)).to_le_bytes());
        h.extend_from_slice(&(2 * channels).to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        let pad = 4096 - h.len() - 8 - 8;
        h.extend_from_slice(b"FLLR");
        h.extend_from_slice(&u32::try_from(pad).unwrap().to_le_bytes());
        h.resize(h.len() + pad, 0);
        h.extend_from_slice(b"data");
        // The recorder fills the length in when it stops.
        h.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(h.len(), 4096);
        h
    }

    #[test]
    fn a_header_split_across_pieces_and_odd_byte_boundaries_yields_every_sample_once() {
        let samples = ramp(1_000);
        let file = encode_mono_int16_wav(&samples, 16_000);
        let mut tail = WavStreamTail::new();
        let mut out = Vec::new();
        for piece in file.chunks(7) {
            out.extend(tail.push(piece).unwrap());
        }
        assert!(tail.streaming());
        assert_eq!(out, samples);
    }

    #[test]
    fn a_padded_core_audio_header_is_skipped_rather_than_read_as_audio() {
        let samples = ramp(800);
        let mut file = padded_header(16_000, 1);
        for s in &samples {
            file.extend_from_slice(&s.to_le_bytes());
        }
        let mut tail = WavStreamTail::new();
        let mut out = tail.push(&file[..100]).unwrap();
        assert!(out.is_empty() && !tail.streaming(), "the pad has not finished arriving");
        out.extend(tail.push(&file[100..4097]).unwrap());
        out.extend(tail.push(&file[4097..]).unwrap());
        assert_eq!(out, samples);
    }

    #[test]
    fn stereo_48k_streams_match_the_whole_file_decode() {
        let frames = 4_800;
        let mut file = padded_header(48_000, 2);
        for i in 0..frames {
            let v = i16::try_from((i * 7) % 16_000).unwrap() - 8_000;
            file.extend_from_slice(&v.to_le_bytes());
            file.extend_from_slice(&v.to_le_bytes());
        }
        // What the file holds once the recorder stops and fills the data length in.
        let mut stopped = file.clone();
        let data_len = u32::try_from(file.len() - 4096).unwrap();
        stopped[4092..4096].copy_from_slice(&data_len.to_le_bytes());
        let whole = decode_wav_to_pcm16_16k(&stopped).unwrap();
        let mut tail = WavStreamTail::new();
        let mut out = Vec::new();
        for piece in file.chunks(333) {
            out.extend(tail.push(piece).unwrap());
        }
        assert_eq!(out.len(), whole.len());
        assert!(out.iter().zip(&whole).all(|(a, b)| (i32::from(*a) - i32::from(*b)).abs() <= 1));
    }

    #[test]
    fn a_file_that_is_not_wav_fails_and_stays_failed() {
        let mut tail = WavStreamTail::new();
        assert!(tail.push(b"ID3\x04").is_err());
        assert!(tail.push(&encode_mono_int16_wav(&[1, 2, 3], 16_000)).is_err());
    }
}
