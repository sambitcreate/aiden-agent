//! 1:1 parity tests for `aiden-tts`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity,
    clippy::bool_assert_comparison,
    clippy::let_underscore_must_use,
    reason = "parity test harness helpers"
)]
mod cloud_transcription_chunks;
mod gemini_usage_scope;
mod tts_audio_store;
mod tts_authority_contract;
mod tts_client;
mod tts_gemini_provider_loopback;
mod tts_gemini_wire;
mod tts_player;
mod tts_service;
mod tts_shared;
mod tts_source;
mod tts_speech_text;
mod use_voice_recorder;
mod voice_language;
mod voice_preferences;
mod voice_provider;
mod voice_provider_resolution;
mod voice_recorder_core;
