//! port-of: renderer/shared/voice-models.test.ts

use aiden_feature_voice::voice_settings::cloud_voice_model_label;
use aiden_tts::should_use_gemini_live_transcription;
use aiden_voice::transcription::{
    GEMINI_LIVE_TRANSCRIPTION_MODEL, GEMINI_TRANSCRIPTION_MODEL, GEMINI_VOICE_MODELS, OPENAI_VOICE_MODELS,
    resolve_cloud_voice_model,
};
use pretty_assertions::assert_eq;

/// ts: Gemini voice exposes only the dedicated 3.5 transcription models
#[test]
fn gemini_voice_exposes_only_the_dedicated_3_5_transcription_models() {
    assert_eq!(GEMINI_VOICE_MODELS, ["gemini-3.5-transcribe-live", "gemini-3.5-transcribe"]);
    assert_eq!(GEMINI_LIVE_TRANSCRIPTION_MODEL, "gemini-3.5-transcribe-live");
    assert_eq!(GEMINI_TRANSCRIPTION_MODEL, "gemini-3.5-transcribe");
}

/// ts: legacy Gemini voice selections upgrade to Gemini 3.5 Transcribe
#[test]
fn legacy_gemini_voice_selections_upgrade_to_gemini_3_5_transcribe() {
    for legacy in ["gemini-2.0-flash", "gemini-2.5-flash", "gemini-1.5-flash"] {
        assert_eq!(resolve_cloud_voice_model("gemini", Some(legacy)), GEMINI_LIVE_TRANSCRIPTION_MODEL);
    }
    assert_eq!(resolve_cloud_voice_model("gemini", Some(GEMINI_TRANSCRIPTION_MODEL)), GEMINI_TRANSCRIPTION_MODEL);
    assert_eq!(resolve_cloud_voice_model("openai", Some("gpt-4o-transcribe")), "gpt-4o-transcribe");
}

/// ts: legacy Gemini selections start Live capture at the recording boundary
#[test]
fn legacy_gemini_selections_start_live_capture_at_the_recording_boundary() {
    assert_eq!(should_use_gemini_live_transcription(Some("gemini"), Some("gemini-2.5-flash")), true);
    assert_eq!(should_use_gemini_live_transcription(Some("gemini"), Some("gemini-1.5-flash")), true);
    assert_eq!(should_use_gemini_live_transcription(Some("gemini"), Some(GEMINI_TRANSCRIPTION_MODEL)), false);
    assert_eq!(should_use_gemini_live_transcription(Some("openai"), Some("gemini-2.5-flash")), false);
}

/// ts: cloud transcription models have a readable name, and an unknown id reads as itself
#[test]
fn cloud_transcription_models_have_a_readable_name_and_an_unknown_id_reads_as_itself() {
    let labels: Vec<&str> =
        OPENAI_VOICE_MODELS.iter().chain(GEMINI_VOICE_MODELS.iter()).map(|m| cloud_voice_model_label(m)).collect();
    assert_eq!(
        labels,
        vec![
            "Whisper",
            "GPT-4o Transcribe",
            "GPT-4o mini Transcribe",
            "Gemini 3.5 Transcribe Live",
            "Gemini 3.5 Transcribe",
        ]
    );
    assert_eq!(cloud_voice_model_label("some-future-model"), "some-future-model");
}
