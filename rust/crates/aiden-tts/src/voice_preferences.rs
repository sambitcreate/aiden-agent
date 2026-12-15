//! Voice preference defaults (`renderer/shared/voice-preferences.ts`). The patch parsers live in
//! `aiden_settings_core::subparsers`, which `settings:set` runs.

/// `voiceTrimSilenceEnabled` (default on).
pub fn voice_trim_silence_enabled(value: Option<bool>) -> bool {
    value != Some(false)
}

/// `localVoicePreloadEnabled`: load the on-device model ahead of the first dictation (default on).
pub fn local_voice_preload_enabled(value: Option<bool>) -> bool {
    value != Some(false)
}
