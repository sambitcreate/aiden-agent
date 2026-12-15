//! port-of: main/services/tts/gemini-wire.test.ts

use aiden_tts::{
    TTS_LIMITS, TtsErrorCode, TtsModelId, TtsSynthesisUsage, TtsSynthesisWireRequest, TtsVoiceKind, TtsWireAudioMime,
    build_tts_interaction_body, classify_tts_provider_error, parse_unary_synthesis_response,
    tts_starter_prebuilt_voices, validate_wav_container,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::HashSet;

fn base_req() -> TtsSynthesisWireRequest {
    TtsSynthesisWireRequest {
        model: TtsModelId::Gemini38FlashTts,
        transcript: "Hello there.".to_owned(),
        voice: "Kore".to_owned(),
        style: "calm delivery".to_owned(),
    }
}

fn wav_bytes(sample_rate: u32, channels: u16, extra_chunk: bool) -> Vec<u8> {
    let samples = vec![0u8; 32];
    let mut chunks = Vec::new();
    let mut fmt = [0u8; 16];
    fmt[0..2].copy_from_slice(&1u16.to_le_bytes());
    fmt[2..4].copy_from_slice(&channels.to_le_bytes());
    fmt[4..8].copy_from_slice(&sample_rate.to_le_bytes());
    fmt[14..16].copy_from_slice(&16u16.to_le_bytes());
    chunks.extend_from_slice(b"fmt ");
    chunks.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    chunks.extend_from_slice(&fmt);
    if extra_chunk {
        let list = b"INFO";
        chunks.extend_from_slice(b"LIST");
        chunks.extend_from_slice(&(list.len() as u32).to_le_bytes());
        chunks.extend_from_slice(list);
    }
    chunks.extend_from_slice(b"data");
    chunks.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    chunks.extend_from_slice(&samples);
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((4 + chunks.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(&chunks);
    out
}

fn synth_response(wav: &[u8], status: &str) -> serde_json::Value {
    json!({
        "status": status,
        "steps": [
            {
                "type": "model_output",
                "content": [
                    {
                        "type": "audio",
                        "mime_type": "audio/wav",
                        "data": BASE64.encode(wav),
                        "sample_rate": 24000,
                        "channels": 1,
                    }
                ]
            }
        ],
        "usage": { "total_input_tokens": 5, "total_output_tokens": 600 }
    })
}

/// ts: the interaction body carries the exact transcript, no history, tools, or system text
#[test]
fn the_interaction_body_carries_the_exact_transcript_no_history_tools_or_system_text() {
    let body = build_tts_interaction_body(&base_req()).unwrap();
    assert_eq!(body.model, TtsModelId::Gemini38FlashTts);
    assert_eq!(body.store, false);
    assert_eq!(body.stream, false);
    assert_eq!(body.input.len(), 1);
    assert_eq!(body.input[0].kind, "user_input");
    assert_eq!(body.input[0].content[0].kind, "text");
    assert_eq!(body.input[0].content[0].text, "Hello there.");
    let anns = body.input[0].content[0].annotations.as_ref().unwrap();
    assert_eq!(anns.len(), 1);
    assert_eq!(anns[0].kind, "speech_metadata");
    assert_eq!(anns[0].style, "calm delivery");
    let json_str = serde_json::to_string(&body).unwrap();
    assert!(!json_str.contains("previous_interaction"));
    assert!(!json_str.contains("tools"));
    assert!(!json_str.contains("system_instruction"));
    assert_eq!(body.generation_config.speech_config.speakers[0].voice, "Kore");
}

/// ts: the transcript appears exactly once and is never prefixed with instructions
#[test]
fn the_transcript_appears_exactly_once_and_is_never_prefixed_with_instructions() {
    let mut req = base_req();
    req.style = "say it calmly".into();
    let body = build_tts_interaction_body(&req).unwrap();
    let json_str = serde_json::to_string(&body).unwrap();
    assert_eq!(json_str.matches("Hello there.").count(), 1);
    assert!(!json_str.contains("say it calmly: Hello there"));
}

/// ts: empty style omits the annotation entirely
#[test]
fn empty_style_omits_the_annotation_entirely() {
    let mut req = base_req();
    req.style = String::new();
    let body = build_tts_interaction_body(&req).unwrap();
    assert_eq!(body.input[0].content[0].annotations, None);
}

/// ts: body builder rejects empty transcripts, oversized segments, and missing voices
#[test]
fn body_builder_rejects_empty_transcripts_oversized_segments_and_missing_voices() {
    let mut empty = base_req();
    empty.transcript = "  ".into();
    assert_eq!(build_tts_interaction_body(&empty).unwrap_err().code, TtsErrorCode::InvalidResponse);

    let mut big = base_req();
    big.transcript = "x".repeat(TTS_LIMITS.segment_max_bytes + 1);
    assert_eq!(build_tts_interaction_body(&big).unwrap_err().code, TtsErrorCode::ResponseTooLarge);

    let mut no_voice = base_req();
    no_voice.voice = String::new();
    assert_eq!(build_tts_interaction_body(&no_voice).unwrap_err().code, TtsErrorCode::VoiceUnavailable);
}

/// ts: WAV validation parses chunks, not a fixed 44-byte header
#[test]
fn wav_validation_parses_chunks_not_a_fixed_44_byte_header() {
    let with_list = validate_wav_container(&wav_bytes(24_000, 1, true)).unwrap();
    assert_eq!(with_list.sample_rate, 24_000);
    assert_eq!(with_list.channels, 1);
    assert_eq!(with_list.bits_per_sample, 16);
    assert_eq!(with_list.data_bytes, 32);

    let stereo = validate_wav_container(&wav_bytes(48_000, 2, false)).unwrap();
    assert_eq!(stereo.channels, 2);
    assert_eq!(stereo.sample_rate, 48_000);
}

/// ts: WAV validation rejects truncated, non-RIFF, and non-PCM containers
#[test]
fn wav_validation_rejects_truncated_non_riff_and_non_pcm_containers() {
    assert!(validate_wav_container(&[0u8; 8]).is_err());
    assert!(validate_wav_container(b"JUNKJUNKJUNKJUNKJUNKJUNK").unwrap_err().message.contains("not WAV"));
    let mut bad_format = wav_bytes(24_000, 1, false);
    bad_format[20..22].copy_from_slice(&3u16.to_le_bytes());
    assert!(validate_wav_container(&bad_format).unwrap_err().message.contains("16-bit PCM"));
    let truncated = &wav_bytes(24_000, 1, false)[..30];
    assert!(validate_wav_container(truncated).is_err());
}

/// ts: unary parsing returns validated WAV audio and reported usage
#[test]
fn unary_parsing_returns_validated_wav_audio_and_reported_usage() {
    let wav = wav_bytes(24_000, 1, false);
    let result = parse_unary_synthesis_response(&synth_response(&wav, "completed")).unwrap();
    assert_eq!(result.audio.mime_type, TtsWireAudioMime::AudioWav);
    assert_eq!(result.audio.sample_rate, 24_000);
    assert_eq!(result.audio.channels, 1);
    assert_eq!(result.usage, TtsSynthesisUsage { input_tokens: Some(5), output_tokens: Some(600) });
    assert_eq!(result.audio.bytes, wav);
}

/// ts: unary parsing falls back to output_audio without duplication
#[test]
fn unary_parsing_falls_back_to_output_audio_without_duplication() {
    let wav = wav_bytes(24_000, 1, false);
    let response = json!({
        "status": "completed",
        "output_audio": { "type": "audio", "mime_type": "audio/wav", "data": BASE64.encode(&wav) },
        "usage": {},
    });
    let result = parse_unary_synthesis_response(&response).unwrap();
    assert_eq!(result.audio.mime_type, TtsWireAudioMime::AudioWav);
    assert_eq!(result.usage, TtsSynthesisUsage { input_tokens: None, output_tokens: None });
}

/// ts: unary parsing rejects failures, incompletes, non-audio, and bad payloads
#[test]
fn unary_parsing_rejects_failures_incompletes_non_audio_and_bad_payloads() {
    assert_eq!(
        parse_unary_synthesis_response(&json!({ "status": "failed", "errors": [{ "code": 500 }] })).unwrap_err().code,
        TtsErrorCode::ProviderUnavailable
    );
    let incomplete = parse_unary_synthesis_response(&json!({ "status": "in_progress" })).unwrap_err();
    assert_eq!(incomplete.code, TtsErrorCode::ResponseIncomplete);
    assert_eq!(incomplete.generation_may_have_been_billed, true);

    assert_eq!(
        parse_unary_synthesis_response(&json!({ "status": "completed", "steps": [] })).unwrap_err().code,
        TtsErrorCode::InvalidResponse
    );
    assert!(
        parse_unary_synthesis_response(&json!({
            "status": "completed",
            "steps": [{ "type": "model_output", "content": [{ "type": "audio", "mime_type": "audio/wav", "data": "!!!" }] }]
        }))
        .is_err()
    );
    assert!(
        parse_unary_synthesis_response(&json!({
            "status": "completed",
            "steps": [{
                "type": "model_output",
                "content": [{ "type": "audio", "mime_type": "audio/mp3", "data": BASE64.encode(wav_bytes(24_000, 1, false)) }]
            }]
        }))
        .unwrap_err()
        .message
        .contains("Unexpected audio format")
    );
}

/// ts: provider errors collapse onto the closed union without leaking details
#[test]
fn provider_errors_collapse_onto_the_closed_union_without_leaking_details() {
    let cases = [
        ("API key not valid. Please pass a valid API key.", TtsErrorCode::InvalidCredential, false),
        ("Request failed with status 403", TtsErrorCode::PermissionDenied, false),
        ("Request failed with status 404", TtsErrorCode::NotFound, false),
        ("RESOURCE_EXHAUSTED for project 123", TtsErrorCode::Quota, true),
        ("Request failed with status 503", TtsErrorCode::ProviderUnavailable, true),
        ("fetch failed: ETIMEDOUT", TtsErrorCode::Network, true),
    ];
    for (raw, code, retryable) in cases {
        let classified = classify_tts_provider_error(raw);
        assert_eq!(classified.code, code);
        assert_eq!(classified.retryable, retryable);
        assert!(!classified.message.contains("123"));
        assert!(!classified.message.contains("SECRET"));
    }
}

/// ts: starter prebuilt voices are unique and valid
#[test]
fn starter_prebuilt_voices_are_unique_and_valid() {
    let voices = tts_starter_prebuilt_voices();
    let unique: HashSet<&str> = voices.iter().map(|v| v.provider_voice_id.as_str()).collect();
    assert_eq!(unique.len(), voices.len());
    for voice in &voices {
        assert_eq!(voice.kind, TtsVoiceKind::Prebuilt);
    }
}

/// ts: unary audio matches every playback client: only 24 kHz mono WAV
#[test]
fn unary_audio_matches_every_playback_client_only_24_khz_mono_wav() {
    for (sr, ch) in [(48_000, 1), (24_000, 2), (0, 1), (24_000, 0)] {
        let err = parse_unary_synthesis_response(&synth_response(&wav_bytes(sr, ch, false), "completed")).unwrap_err();
        assert!(err.message.contains("24 kHz mono"), "got: {}", err.message);
    }
    let err = parse_unary_synthesis_response(&json!({
        "status": "completed",
        "output_audio": {
            "mime_type": "audio/l16",
            "data": BASE64.encode([1u8, 2u8]),
            "sample_rate": 24000,
            "channels": 1,
        }
    }))
    .unwrap_err();
    assert!(err.message.contains("Unexpected audio format"));
}

/// ts: usage treats malformed or missing counts as unknown, preserving explicit zero
#[test]
fn usage_treats_malformed_or_missing_counts_as_unknown_preserving_explicit_zero() {
    let wav = wav_bytes(24_000, 1, false);
    for val in [json!(-1), json!(1.5), json!(null), json!("bad"), json!(9_007_199_254_740_992u64)] {
        let mut resp = synth_response(&wav, "completed");
        resp["usage"]["total_input_tokens"] = val;
        assert_eq!(parse_unary_synthesis_response(&resp).unwrap().usage.input_tokens, None);
    }
    let mut resp = synth_response(&wav, "completed");
    resp["usage"]["total_input_tokens"] = json!(0);
    assert_eq!(parse_unary_synthesis_response(&resp).unwrap().usage.input_tokens, Some(0));
}
