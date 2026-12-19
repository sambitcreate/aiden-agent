//! Voice and dictation services for Aiden Agent.
//!
//! Covers global dictation (coordinator, hotkey, hold-to-talk, key state, keycode, platform,
//! paste, Linux portal, cleanup, dictionary, vocabulary, history, voice check), voice codec,
//! renderer dictation logic (insertion, operation gate, sounds, VAD), and local speech for
//! dictation (catalog, manual-only downloads, model state, protocol, VAD, Opus, lane, idle
//! unload, process core, transcribe.cpp, worker core/host, engine, preload).

#![forbid(unsafe_code)]

pub mod budget;
pub mod cleanup;
pub mod coordinator;
pub mod dictionary;
pub mod gemini_recorded_retry;
pub mod history;
pub mod history_store;
pub mod hold_settings;
pub mod hotkey;
pub mod insertion;
pub mod key_state;
pub mod keycode;
pub mod local_speech;
pub mod operation_gate;
pub mod paste;
pub mod paste_linux;
pub mod platform;
pub mod portal;
pub mod preferences;
pub mod slow_model_load;
pub mod sounds;
pub mod transcription;
pub mod vad;
pub mod vocabulary;
pub mod voice_check;
pub mod voice_codec;
pub mod wav_audio;
