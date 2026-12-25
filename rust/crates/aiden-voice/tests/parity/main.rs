//! 1:1 parity tests for `aiden-voice`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity,
    clippy::bool_assert_comparison,
    clippy::let_underscore_must_use,
    clippy::chunks_exact_to_as_chunks,
    clippy::new_ret_no_self,
    reason = "parity test harness helpers"
)]

mod cloud_transcription_routing;
mod dictation_cleanup_core;
mod dictation_coordinator;
mod dictation_dictionary;
mod dictation_history;
mod dictation_history_core;
mod dictation_history_handler;
mod dictation_hold_settings;
mod dictation_hotkey;
mod dictation_insertion;
mod dictation_key_state;
mod dictation_keycode;
mod dictation_operation_gate;
mod dictation_paste;
mod dictation_paste_linux_core;
mod dictation_platform;
mod dictation_preferences;
mod dictation_sounds;
mod dictation_vad;
mod dictation_vocabulary;
mod dictation_voice_check;
mod gemini_recorded_retry;
mod history_stores;
mod linux_dictation_portal;
mod local_speech_catalog;
mod local_speech_downloads;
mod local_speech_engine;
mod local_speech_idle_unload;
mod local_speech_lane;
mod local_speech_live_core;
mod local_speech_model_state;
mod local_speech_process_core;
mod local_speech_protocol;
mod local_speech_transcribe_cpp;
mod local_speech_vad;
mod local_speech_worker_core;
mod local_speech_worker_host;
mod local_voice_preload;
mod slow_model_load;
mod transcription_core;
mod transcription_usage;
mod voice_codec;
