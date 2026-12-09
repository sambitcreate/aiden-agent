//! port-of: main/handlers/voice-codec.test.ts

use aiden_voice::voice_codec::{MAX_PCM_SAMPLES, PcmIpcPayload, pcm16_from_ipc};

/// ts: pcm16FromIpc reads ArrayBuffer and Uint8Array audio as Int16 samples
#[test]
fn pcm16_from_ipc_reads_array_buffer_and_uint8_array_audio_as_int16_samples() {
    let source: [i16; 5] = [-32_768, -1, 0, 1, 32_767];
    let bytes: Vec<u8> = source.iter().flat_map(|s| s.to_ne_bytes()).collect();
    let decoded = pcm16_from_ipc(PcmIpcPayload::Bytes(&bytes), MAX_PCM_SAMPLES).unwrap();
    assert_eq!(decoded, source);
}

/// ts: pcm16FromIpc copies unaligned byte views instead of throwing
#[test]
fn pcm16_from_ipc_copies_unaligned_byte_views_instead_of_throwing() {
    let mut backing = [0u8; 5];
    let raw: Vec<u8> = [7i16, -7i16].iter().flat_map(|s| s.to_ne_bytes()).collect();
    backing[1..5].copy_from_slice(&raw);
    assert_eq!(pcm16_from_ipc(PcmIpcPayload::Bytes(&backing[1..5]), MAX_PCM_SAMPLES).unwrap(), vec![7, -7]);
}

/// ts: pcm16FromIpc rejects non-binary, empty, odd-length and over-long audio
#[test]
fn pcm16_from_ipc_rejects_non_binary_empty_odd_length_and_over_long_audio() {
    assert!(pcm16_from_ipc(PcmIpcPayload::Invalid, MAX_PCM_SAMPLES).unwrap_err().contains("Invalid on-device audio"));
    assert!(
        pcm16_from_ipc(PcmIpcPayload::Bytes(&[]), MAX_PCM_SAMPLES).unwrap_err().contains("Invalid on-device audio")
    );
    assert!(
        pcm16_from_ipc(PcmIpcPayload::Bytes(&[0, 1, 2]), MAX_PCM_SAMPLES)
            .unwrap_err()
            .contains("Invalid on-device audio")
    );
    assert!(pcm16_from_ipc(PcmIpcPayload::Bytes(&[0; 8]), 3).unwrap_err().contains("too long"));
    assert_eq!(pcm16_from_ipc(PcmIpcPayload::Bytes(&[0; 6]), 3).unwrap().len(), 3);
}
