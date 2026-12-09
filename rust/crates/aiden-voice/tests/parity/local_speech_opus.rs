//! Parity tests for `main/services/local-speech-opus.test.ts`.
//! port-of: main/services/local-speech-opus.test.ts

use std::fs;
use std::path::PathBuf;

use aiden_voice::local_speech::opus::{OggOpusError, decode_ogg_opus_to_pcm16k};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").join("main/services/fixtures").join(name)
}

fn rms(samples: &[f32], from: usize, to: usize) -> f32 {
    let sum: f32 = samples[from..to].iter().map(|s| s * s).sum();
    (sum / (to - from) as f32).sqrt()
}

fn zero_crossings(samples: &[f32], from: usize, to: usize) -> usize {
    let mut count = 0;
    for i in (from + 1)..to {
        if (samples[i - 1] < 0.0) != (samples[i] < 0.0) {
            count += 1;
        }
    }
    count
}

const SILENCE_PACKET: [u8; 3] = [0xf8, 0xff, 0xfe];
const PACKET_48K_SAMPLES: i64 = 960;
const PRE_SKIP_48K: u16 = 312;
const PACKETS_PER_PAGE: usize = 200;

fn ogg_crc(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (idx, slot) in table.iter_mut().enumerate() {
        let mut reg = (idx as u32) << 24;
        for _ in 0..8 {
            reg = if reg & 0x8000_0000 != 0 { (reg << 1) ^ 0x04c1_1db7 } else { reg << 1 };
        }
        *slot = reg;
    }
    let mut crc = 0u32;
    for &b in bytes {
        crc = (crc << 8) ^ table[(((crc >> 24) ^ u32::from(b)) & 0xff) as usize];
    }
    crc
}

fn ogg_page(packets: &[&[u8]], serial: u32, sequence: u32, granule: i64, header_type: u8) -> Vec<u8> {
    let mut segments = Vec::new();
    for pkt in packets {
        let mut rem = pkt.len();
        while rem >= 255 {
            segments.push(255u8);
            rem -= 255;
        }
        segments.push(rem as u8);
    }
    let body_len: usize = packets.iter().map(|p| p.len()).sum();
    let header_len = 27 + segments.len();
    let mut out = vec![0u8; header_len + body_len];
    out[0..4].copy_from_slice(b"OggS");
    out[5] = header_type;
    out[6..14].copy_from_slice(&granule.to_le_bytes());
    out[14..18].copy_from_slice(&serial.to_le_bytes());
    out[18..22].copy_from_slice(&sequence.to_le_bytes());
    out[26] = segments.len() as u8;
    out[27..header_len].copy_from_slice(&segments);
    let mut pos = header_len;
    for pkt in packets {
        out[pos..pos + pkt.len()].copy_from_slice(pkt);
        pos += pkt.len();
    }
    let crc = ogg_crc(&out);
    out[22..26].copy_from_slice(&crc.to_le_bytes());
    out
}

fn opus_head(channels: u8, pre_skip: u16) -> Vec<u8> {
    let mut head = vec![0u8; 19];
    head[0..8].copy_from_slice(b"OpusHead");
    head[8] = 1;
    head[9] = channels;
    head[10..12].copy_from_slice(&pre_skip.to_le_bytes());
    head[12..16].copy_from_slice(&48_000u32.to_le_bytes());
    head
}

fn opus_tags() -> Vec<u8> {
    let vendor = b"aiden-test";
    let mut tags = vec![0u8; 8 + 4 + vendor.len() + 4];
    tags[0..8].copy_from_slice(b"OpusTags");
    tags[8..12].copy_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags[12..12 + vendor.len()].copy_from_slice(vendor);
    tags
}

fn silence_ogg_opus(packet_count: usize, serial: u32, declare_granules: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let head = opus_head(1, PRE_SKIP_48K);
    let tags = opus_tags();
    out.extend_from_slice(&ogg_page(&[&head], serial, 0, 0, 0x02));
    out.extend_from_slice(&ogg_page(&[&tags], serial, 1, 0, 0x00));
    let mut seq = 2u32;
    let mut first = 0usize;
    while first < packet_count {
        let count = PACKETS_PER_PAGE.min(packet_count - first);
        let last = first + count == packet_count;
        let granule = if declare_granules { ((first + count) as i64) * PACKET_48K_SAMPLES } else { -1 };
        let pkts: Vec<&[u8]> = vec![&SILENCE_PACKET[..]; count];
        out.extend_from_slice(&ogg_page(&pkts, serial, seq, granule, if last { 0x04 } else { 0x00 }));
        seq += 1;
        first += count;
    }
    out
}

fn shift_ogg_granules(bytes: &[u8], offset: i64) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut at = 0usize;
    while at + 27 <= out.len() {
        assert_eq!(&out[at..at + 4], b"OggS");
        let seg_count = usize::from(out[at + 26]);
        let body_len: usize = out[at + 27..at + 27 + seg_count].iter().map(|&s| usize::from(s)).sum();
        let page_end = at + 27 + seg_count + body_len;
        let seq = u32::from_le_bytes(out[at + 18..at + 22].try_into().unwrap());
        let granule = i64::from_le_bytes(out[at + 6..at + 14].try_into().unwrap());
        if seq >= 2 && granule != -1 {
            out[at + 6..at + 14].copy_from_slice(&(granule + offset).to_le_bytes());
            out[at + 22..at + 26].copy_from_slice(&0u32.to_le_bytes());
            let crc = ogg_crc(&out[at..page_end]);
            out[at + 22..at + 26].copy_from_slice(&crc.to_le_bytes());
        }
        at = page_end;
    }
    out
}

/// ts: Ogg/Opus decodes to 16 kHz mono with channels averaged
#[test]
fn ogg_opus_decodes_to_16khz_mono_with_channels_averaged() {
    let bytes = fs::read(fixture_path("voice-note-440hz-left.ogg")).unwrap();
    let samples = decode_ogg_opus_to_pcm16k(&bytes, None).unwrap();
    assert_eq!(samples.length_or_len(), 16_000);
    let from = 2_000;
    let to = 14_000;
    let seconds = (to - from) as f64 / 16_000.0;
    let freq = zero_crossings(&samples, from, to) as f64 / 2.0 / seconds;
    assert!((freq - 440.0).abs() < 10.0, "frequency {freq}");
    let level = rms(&samples, from, to);
    assert!(level > 0.035 && level < 0.055, "rms {level}");
}

trait LenExt {
    fn length_or_len(&self) -> usize;
}
impl LenExt for Vec<f32> {
    fn length_or_len(&self) -> usize {
        self.len()
    }
}

/// ts: a chained file decodes each stream to its exact length
#[test]
fn a_chained_file_decodes_each_stream_to_its_exact_length() {
    let first = fs::read(fixture_path("voice-note-440hz-left.ogg")).unwrap();
    let second = fs::read(fixture_path("voice-note-880hz-half-second.ogg")).unwrap();
    let mut chained = Vec::with_capacity(first.len() + second.len());
    chained.extend_from_slice(&first);
    chained.extend_from_slice(&second);
    let samples = decode_ogg_opus_to_pcm16k(&chained, None).unwrap();
    assert_eq!(samples.len(), 16_000 + 8_000);
    let second_hz = zero_crossings(&samples, 18_000, 23_000) as f64 / 2.0 / (5_000.0 / 16_000.0);
    assert!((second_hz - 880.0).abs() < 20.0, "second stream frequency {second_hz}");
}

/// ts: bytes that are not Ogg/Opus are rejected
#[test]
fn bytes_that_are_not_ogg_opus_are_rejected() {
    let err = decode_ogg_opus_to_pcm16k(&vec![7u8; 4_096], None).unwrap_err();
    assert!(err.to_string().contains("Ogg/Opus"), "{err}");
}

/// ts: a note whose granules start at a positive offset still decodes to its real length
#[test]
fn a_note_whose_granules_start_at_a_positive_offset_still_decodes_to_its_real_length() {
    let original = fs::read(fixture_path("voice-note-440hz-left.ogg")).unwrap();
    let shifted = shift_ogg_granules(&original, 30 * 60 * 48_000 + 1_000);
    let reference = decode_ogg_opus_to_pcm16k(&original, None).unwrap();
    let samples = decode_ogg_opus_to_pcm16k(&shifted, None).unwrap();
    assert_eq!(reference.len(), 16_000);
    assert!((15_000..=17_000).contains(&samples.len()), "shifted length {}", samples.len());
    assert_eq!(&samples[..reference.len()], &reference[..]);
}

/// ts: a note declared past the cap is rejected by the streaming length checks
#[test]
fn a_note_declared_past_the_cap_is_rejected_by_streaming_length_checks() {
    let bytes = silence_ogg_opus(90_001, 1, true);
    let err = decode_ogg_opus_to_pcm16k(&bytes, Some(16_000 * 60 * 30)).unwrap_err();
    assert_eq!(err, OggOpusError::TooLong);
}

/// ts: decoding stops once the running total passes the cap, even without declared granules
#[test]
fn decoding_stops_once_running_total_passes_cap_without_declared_granules() {
    let bytes = silence_ogg_opus(60, 1, false);
    let err = decode_ogg_opus_to_pcm16k(&bytes, Some(8_000)).unwrap_err();
    assert_eq!(err, OggOpusError::TooLong);
}

/// ts: the cap is inclusive: a one-second note decodes at exactly the cap and fails one sample below it
#[test]
fn the_cap_is_inclusive_at_exact_length_and_fails_one_sample_below() {
    let bytes = fs::read(fixture_path("voice-note-440hz-left.ogg")).unwrap();
    assert_eq!(decode_ogg_opus_to_pcm16k(&bytes, Some(16_000)).unwrap().len(), 16_000);
    assert_eq!(decode_ogg_opus_to_pcm16k(&bytes, Some(15_999)).unwrap_err(), OggOpusError::TooLong);
}

/// ts: a short silence note declared by granule decodes to its exact length
#[test]
fn a_short_silence_note_declared_by_granule_decodes_to_its_exact_length() {
    let samples = decode_ogg_opus_to_pcm16k(&silence_ogg_opus(50, 1, true), None).unwrap();
    assert_eq!(samples.len(), ((50 * 960 - 312) * 16_000 + 24_000) / 48_000);
}

/// ts: a note with no granule positions is stopped by the running cap while streaming, not by its packet count
#[test]
fn a_note_with_no_granule_positions_is_stopped_by_running_cap_fast() {
    let bytes = silence_ogg_opus(400_000, 1, false);
    let err = decode_ogg_opus_to_pcm16k(&bytes, None).unwrap_err();
    assert_eq!(err, OggOpusError::TooLong);
}
