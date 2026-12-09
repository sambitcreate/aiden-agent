//! Voice audio PCM16 IPC codec validation (`main/handlers/voice-codec.ts`).

/// Maximum PCM16 samples accepted for a single on-device transcription (30 minutes at 16 kHz).
pub const MAX_PCM_SAMPLES: usize = 30 * 60 * 16_000;

/// Decode raw native-endian PCM16 bytes into an aligned `Vec<i16>`.
///
/// # Errors
/// Rejects empty, odd-length, or over-long audio buffers with the TS error copy.
pub fn pcm16_from_bytes(bytes: &[u8], max_samples: usize) -> Result<Vec<i16>, String> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return Err("Invalid on-device audio.".into());
    }
    if bytes.len() > max_samples.saturating_mul(2) {
        return Err("The recording is too long for on-device transcription.".into());
    }
    let mut samples = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.as_chunks::<2>().0 {
        samples.push(i16::from_ne_bytes([chunk[0], chunk[1]]));
    }
    Ok(samples)
}

/// Untyped IPC payload input for `pcm16_from_ipc`.
pub enum PcmIpcPayload<'a> {
    /// Raw byte buffer (`ArrayBuffer`, `Uint8Array`, `Buffer`).
    Bytes(&'a [u8]),
    /// Non-binary or unsupported typed array (`string`, `Array`, `null`, `Float32Array`, etc.).
    Invalid,
}

/// Validate and decode an untyped IPC audio payload into aligned `i16` samples.
///
/// # Errors
/// Rejects non-binary, empty, odd-length, and over-long audio.
pub fn pcm16_from_ipc(payload: PcmIpcPayload<'_>, max_samples: usize) -> Result<Vec<i16>, String> {
    match payload {
        PcmIpcPayload::Bytes(bytes) => pcm16_from_bytes(bytes, max_samples),
        PcmIpcPayload::Invalid => Err("Invalid on-device audio.".into()),
    }
}
