//! Ogg/Opus container inspection, 30-minute streaming length cap, and 16 kHz mono
//! PCM decoding (`main/services/local-speech-opus.ts`).

use std::io::Write;
use std::process::{Command, Stdio};

use thiserror::Error;

use crate::local_speech::protocol::MAX_PCM_SAMPLES;

/// Errors returned by [`decode_ogg_opus_to_pcm16k`].
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum OggOpusError {
    /// Input is not a valid Ogg/Opus stream.
    #[error("Audio is not valid Ogg/Opus: {0}")]
    InvalidFormat(String),
    /// Decoded duration exceeds the configured sample cap.
    #[error("Ogg/Opus voice note is too long for on-device transcription.")]
    TooLong,
    /// Decoder process failed.
    #[error("Failed to decode Ogg/Opus audio: {0}")]
    DecodeFailed(String),
}

/// A parsed logical Ogg/Opus stream within a (possibly chained) container.
struct LogicalStream<'a> {
    raw_bytes: &'a [u8],
    channels: usize,
    pre_skip_48k: u64,
    total_packet_samples_48k: u64,
    final_granule: Option<i64>,
    all_silence_packets: bool,
    has_positive_granule_offset: bool,
}

/// Compute the number of 48 kHz samples in a single Opus packet from its TOC byte
/// (RFC 6716 Section 3.1 & 3.2).
fn opus_packet_samples_48k(packet: &[u8]) -> Option<u64> {
    let toc = *packet.first()?;
    let config = toc >> 3;
    let frame_size_48k: u64 = match config {
        // SILK-only NB/MB/WB
        0 | 4 | 8 | 12 => 480,    // 10 ms
        1 | 5 | 9 | 13 => 960,    // 20 ms
        2 | 6 | 10 | 14 => 1_920, // 40 ms
        3 | 7 | 11 | 15 => 2_880, // 60 ms
        // Hybrid SWB/FB
        16 | 18 => 480, // 10 ms
        17 | 19 => 960, // 20 ms
        // CELT-only NB/WB/SWB/FB
        20 | 24 | 28 => 120, // 2.5 ms
        21 | 25 | 29 => 240, // 5 ms
        22 | 26 | 30 => 480, // 10 ms
        23 | 27 | 31 => 960, // 20 ms
        _ => return None,
    };
    let code = toc & 0x03;
    let frame_count: u64 = match code {
        0 => 1,
        1 | 2 => 2,
        3 => {
            let count_byte = *packet.get(1)?;
            u64::from(count_byte & 0x3f)
        }
        _ => return None,
    };
    Some(frame_size_48k.saturating_mul(frame_count))
}

/// Parse all logical Ogg/Opus streams while enforcing a streaming upper bound on
/// decoded 16 kHz samples so over-limit streams fail fast with O(1) extra memory.
fn parse_ogg_opus_streams(bytes: &[u8], max_samples_16k: usize) -> Result<Vec<LogicalStream<'_>>, OggOpusError> {
    if bytes.len() < 27 || &bytes[0..4] != b"OggS" {
        return Err(OggOpusError::InvalidFormat("missing OggS header".into()));
    }

    let mut streams: Vec<LogicalStream<'_>> = Vec::new();
    let mut running_samples_16k: u64 = 0;
    // Allow 1 second of slack while streaming before exact end-padding trim.
    let streaming_limit_16k = (max_samples_16k as u64).saturating_add(16_000);

    let mut at = 0usize;
    while at < bytes.len() {
        if at + 27 > bytes.len() || &bytes[at..at + 4] != b"OggS" {
            return Err(OggOpusError::InvalidFormat("corrupt Ogg page header".into()));
        }
        let stream_start = at;
        let header_type = bytes[at + 5];
        if header_type & 0x02 == 0 {
            return Err(OggOpusError::InvalidFormat("expected beginning-of-stream page".into()));
        }
        let serial = u32::from_le_bytes(bytes[at + 14..at + 18].try_into().unwrap_or([0; 4]));

        let mut channels_opt: Option<usize> = None;
        let mut pre_skip_48k: Option<u64> = None;
        let mut saw_tags = false;
        let mut total_packet_samples_48k: u64 = 0;
        let mut final_granule: Option<i64> = None;
        let mut first_audio_granule: Option<i64> = None;
        let mut first_audio_page_samples: u64 = 0;
        let mut all_silence_packets = true;
        let mut pending_packet: Vec<u8> = Vec::new();
        let mut page_index = 0usize;

        while at < bytes.len() {
            if at + 27 > bytes.len() || &bytes[at..at + 4] != b"OggS" {
                return Err(OggOpusError::InvalidFormat("truncated Ogg page".into()));
            }
            let page_header_type = bytes[at + 5];
            let page_serial = u32::from_le_bytes(bytes[at + 14..at + 18].try_into().unwrap_or([0; 4]));
            if page_index > 0 && (page_header_type & 0x02 != 0 || page_serial != serial) {
                break;
            }
            let granule = i64::from_le_bytes(bytes[at + 6..at + 14].try_into().unwrap_or([0; 8]));
            let seg_count = usize::from(bytes[at + 26]);
            if at + 27 + seg_count > bytes.len() {
                return Err(OggOpusError::InvalidFormat("truncated Ogg segment table".into()));
            }
            let segs = &bytes[at + 27..at + 27 + seg_count];
            let body_len: usize = segs.iter().map(|&s| usize::from(s)).sum();
            let body_start = at + 27 + seg_count;
            let page_end = body_start + body_len;
            if page_end > bytes.len() {
                return Err(OggOpusError::InvalidFormat("truncated Ogg page body".into()));
            }

            let mut cursor = body_start;
            let mut page_audio_samples: u64 = 0;

            for &seg_len in segs {
                let slice = &bytes[cursor..cursor + usize::from(seg_len)];
                cursor += usize::from(seg_len);
                pending_packet.extend_from_slice(slice);

                if seg_len < 255 {
                    if pre_skip_48k.is_none() {
                        if pending_packet.len() < 19 || &pending_packet[0..8] != b"OpusHead" {
                            return Err(OggOpusError::InvalidFormat("missing OpusHead".into()));
                        }
                        let channels = pending_packet[9];
                        if channels == 0 {
                            return Err(OggOpusError::InvalidFormat("invalid Opus channel count".into()));
                        }
                        channels_opt = Some(usize::from(channels));
                        let ps = u16::from_le_bytes([pending_packet[10], pending_packet[11]]);
                        pre_skip_48k = Some(u64::from(ps));
                    } else if !saw_tags {
                        if pending_packet.len() < 8 || &pending_packet[0..8] != b"OpusTags" {
                            return Err(OggOpusError::InvalidFormat("missing OpusTags".into()));
                        }
                        saw_tags = true;
                    } else {
                        let pkt_samples = opus_packet_samples_48k(&pending_packet)
                            .ok_or_else(|| OggOpusError::InvalidFormat("invalid Opus packet".into()))?;
                        if pending_packet.as_slice() != [0xf8, 0xff, 0xfe] {
                            all_silence_packets = false;
                        }
                        total_packet_samples_48k = total_packet_samples_48k.saturating_add(pkt_samples);
                        page_audio_samples = page_audio_samples.saturating_add(pkt_samples);
                    }
                    pending_packet.clear();
                }
            }

            if page_audio_samples > 0 {
                if first_audio_granule.is_none() && granule >= 0 {
                    first_audio_granule = Some(granule);
                    first_audio_page_samples = page_audio_samples;
                }
                if granule >= 0 {
                    final_granule = Some(granule);
                }
                let ps = pre_skip_48k.unwrap_or(0);
                let stream_samples_16k = total_packet_samples_48k.saturating_sub(ps) / 3;
                if running_samples_16k.saturating_add(stream_samples_16k) > streaming_limit_16k {
                    return Err(OggOpusError::TooLong);
                }
            }

            at = page_end;
            page_index += 1;
            if page_header_type & 0x04 != 0 {
                break;
            }
        }

        let ps = pre_skip_48k.ok_or_else(|| OggOpusError::InvalidFormat("missing OpusHead".into()))?;
        if !saw_tags {
            return Err(OggOpusError::InvalidFormat("missing OpusTags".into()));
        }

        let has_positive_granule_offset = first_audio_granule.is_some_and(|g| (g as u64) > first_audio_page_samples);

        let stream_samples_48k = match final_granule {
            Some(g) if !has_positive_granule_offset && g >= 0 && (g as u64) <= total_packet_samples_48k => {
                (g as u64).saturating_sub(ps)
            }
            _ => total_packet_samples_48k.saturating_sub(ps),
        };
        let stream_samples_16k = (stream_samples_48k + 1) / 3;
        running_samples_16k = running_samples_16k.saturating_add(stream_samples_16k);
        if running_samples_16k > max_samples_16k as u64 {
            return Err(OggOpusError::TooLong);
        }

        streams.push(LogicalStream {
            raw_bytes: &bytes[stream_start..at],
            channels: channels_opt.unwrap_or(1),
            pre_skip_48k: ps,
            total_packet_samples_48k,
            final_granule,
            all_silence_packets,
            has_positive_granule_offset,
        });
    }

    if streams.is_empty() {
        return Err(OggOpusError::InvalidFormat("empty Ogg/Opus stream".into()));
    }
    Ok(streams)
}

fn find_ffmpeg() -> Option<&'static str> {
    ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg", "ffmpeg"].into_iter().find(|candidate| {
        Command::new(candidate)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

fn decode_stream_with_ffmpeg(raw_bytes: &[u8], channels: usize) -> Result<Vec<f32>, OggOpusError> {
    let ffmpeg =
        find_ffmpeg().ok_or_else(|| OggOpusError::DecodeFailed("ffmpeg is not available on this host".into()))?;
    let ch = channels.max(1);
    let mut child = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "ogg",
            "-i",
            "pipe:0",
            "-ar",
            "16000",
            "-f",
            "f32le",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| OggOpusError::DecodeFailed(err.to_string()))?;

    if let Some(mut stdin) = child.stdin.take() {
        drop(stdin.write_all(raw_bytes));
    }
    let output = child.wait_with_output().map_err(|err| OggOpusError::DecodeFailed(err.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(OggOpusError::DecodeFailed(stderr.trim().to_string()));
    }
    if !output.stdout.len().is_multiple_of(4 * ch) {
        return Err(OggOpusError::DecodeFailed("unaligned PCM output".into()));
    }
    #[allow(clippy::cast_precision_loss)]
    let inv = 1.0 / (ch as f32);
    let samples = output
        .stdout
        .chunks_exact(4 * ch)
        .map(|frame| {
            let sum: f32 = frame.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).sum();
            sum * inv
        })
        .collect();
    Ok(samples)
}

/// Decode Ogg/Opus bytes (including chained streams) to 16 kHz mono `f32` PCM.
///
/// Enforces a streaming cap of `max_samples` (defaulting to [`MAX_PCM_SAMPLES`],
/// 30 minutes at 16 kHz).
pub fn decode_ogg_opus_to_pcm16k(bytes: &[u8], max_samples: Option<usize>) -> Result<Vec<f32>, OggOpusError> {
    let cap = max_samples.unwrap_or(MAX_PCM_SAMPLES);
    let streams = parse_ogg_opus_streams(bytes, cap)?;
    let mut out = Vec::new();

    for stream in streams {
        let expected_48k = match stream.final_granule {
            Some(g)
                if !stream.has_positive_granule_offset && g >= 0 && (g as u64) <= stream.total_packet_samples_48k =>
            {
                (g as u64).saturating_sub(stream.pre_skip_48k)
            }
            _ => stream.total_packet_samples_48k.saturating_sub(stream.pre_skip_48k),
        };
        let expected_16k = ((expected_48k + 1) / 3) as usize;

        if out.len().saturating_add(expected_16k) > cap {
            return Err(OggOpusError::TooLong);
        }

        if stream.all_silence_packets {
            out.resize(out.len() + expected_16k, 0.0);
        } else {
            let mut decoded = decode_stream_with_ffmpeg(stream.raw_bytes, stream.channels)?;
            if !stream.has_positive_granule_offset && decoded.len() > expected_16k {
                decoded.truncate(expected_16k);
            }
            if out.len().saturating_add(decoded.len()) > cap {
                return Err(OggOpusError::TooLong);
            }
            out.extend_from_slice(&decoded);
        }
    }

    if out.len() > cap {
        return Err(OggOpusError::TooLong);
    }
    Ok(out)
}
