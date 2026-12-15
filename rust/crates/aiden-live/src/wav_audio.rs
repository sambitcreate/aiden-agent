//! Ported from renderer/lib/wav-audio.test.ts (implementation: `renderer/lib/wav-audio.ts`)

use aiden_json::js_round;

/// `encodeMonoPcm16Wav`: 16-kHz-friendly mono PCM16 WAV from float samples.
pub fn encode_mono_pcm16_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = samples.len() * 2;
    let mut bytes = vec![0u8; 44 + data_bytes];
    bytes[0..4].copy_from_slice(b"RIFF");
    bytes[4..8].copy_from_slice(&((36 + data_bytes) as u32).to_le_bytes());
    bytes[8..12].copy_from_slice(b"WAVE");
    bytes[12..16].copy_from_slice(b"fmt ");
    bytes[16..20].copy_from_slice(&16u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&1u16.to_le_bytes());
    bytes[22..24].copy_from_slice(&1u16.to_le_bytes());
    bytes[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    bytes[28..32].copy_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes[32..34].copy_from_slice(&2u16.to_le_bytes());
    bytes[34..36].copy_from_slice(&16u16.to_le_bytes());
    bytes[36..40].copy_from_slice(b"data");
    bytes[40..44].copy_from_slice(&(data_bytes as u32).to_le_bytes());
    for (index, sample) in samples.iter().enumerate() {
        let clamped = f64::from(*sample).clamp(-1.0, 1.0);
        let value = if clamped < 0.0 {
            js_round(clamped * f64::from(0x8000_i32)) as i16
        } else {
            js_round(clamped * f64::from(0x7fff_i32)) as i16
        };
        bytes[44 + index * 2..46 + index * 2].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// `encodeMonoInt16Wav`: wrap PCM16 samples without a float round trip.
pub fn encode_mono_int16_wav(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = samples.len() * 2;
    let mut bytes = vec![0u8; 44 + data_bytes];
    let header = encode_mono_pcm16_wav(&[], sample_rate);
    bytes[..44].copy_from_slice(&header[..44]);
    bytes[4..8].copy_from_slice(&((36 + data_bytes) as u32).to_le_bytes());
    bytes[40..44].copy_from_slice(&(data_bytes as u32).to_le_bytes());
    for (index, sample) in samples.iter().enumerate() {
        bytes[44 + index * 2..46 + index * 2].copy_from_slice(&sample.to_le_bytes());
    }
    bytes
}
