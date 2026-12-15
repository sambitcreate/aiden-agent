//! port-of: renderer/lib/wav-audio.test.ts

use aiden_live::wav_audio::{encode_mono_int16_wav, encode_mono_pcm16_wav};

fn u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn i16_le(bytes: &[u8], offset: usize) -> i16 {
    i16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

/// ts: encodes supported 16 kHz mono PCM16 WAV with a correct header
#[test]
fn encodes_supported_16_khz_mono_pcm16_wav_with_a_correct_header() {
    let bytes = encode_mono_pcm16_wav(&[-1.0, 0.0, 1.0], 16_000);
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(u16_le(&bytes, 20), 1);
    assert_eq!(u16_le(&bytes, 22), 1);
    assert_eq!(u32_le(&bytes, 24), 16_000);
    assert_eq!(u16_le(&bytes, 34), 16);
    assert_eq!(u32_le(&bytes, 40), 6);
    assert_eq!([i16_le(&bytes, 44), i16_le(&bytes, 46), i16_le(&bytes, 48)], [-32768, 0, 32767]);
}

/// ts: wraps PCM16 samples in a WAV without changing them
#[test]
fn wraps_pcm16_samples_in_a_wav_without_changing_them() {
    let samples = [-32768i16, -1, 0, 1, 32767];
    let bytes = encode_mono_int16_wav(&samples, 16_000);
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(u32_le(&bytes, 4), 36 + 10);
    assert_eq!(u32_le(&bytes, 24), 16_000);
    assert_eq!(u32_le(&bytes, 40), 10);
    let decoded: Vec<i16> = (0..samples.len()).map(|index| i16_le(&bytes, 44 + index * 2)).collect();
    assert_eq!(decoded, samples);
}
