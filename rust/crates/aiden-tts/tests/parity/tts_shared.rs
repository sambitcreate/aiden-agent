//! port-of: renderer/shared/tts.test.ts

use aiden_tts::{
    TTS_LIMITS, TtsAudioRetention, TtsCredentialSource, TtsDeliveryPreferences, TtsDeliveryPreset, TtsModelId,
    TtsReadingPreferences, TtsSelectedVoice, TtsSettingsPatch, TtsSourceRef, TtsVoiceKind, default_tts_settings,
    normalize_tts_settings, parse_tts_settings_patch, parse_tts_source_ref, parse_tts_start_request,
};
use pretty_assertions::assert_eq;
use serde_json::json;

/// ts: defaults are disabled, saved-google, flash, no voice, code off
#[test]
fn defaults_are_disabled_saved_google_flash_no_voice_code_off() {
    let defaults = default_tts_settings();
    assert_eq!(defaults.version, 1);
    assert_eq!(defaults.enabled, false);
    assert_eq!(defaults.credential_source, TtsCredentialSource::SavedGoogle);
    assert_eq!(defaults.model, TtsModelId::Gemini38FlashTts);
    assert_eq!(defaults.selected_voice, None);
    assert_eq!(defaults.reading, TtsReadingPreferences { inline_code: true, fenced_code: false });
    assert_eq!(defaults.audio_retention, TtsAudioRetention::Session);
}

/// ts: normalizeTtsSettings canonicalizes corrupt and future documents
#[test]
fn normalize_tts_settings_canonicalizes_corrupt_and_future_documents() {
    assert_eq!(normalize_tts_settings(None), default_tts_settings());
    assert_eq!(normalize_tts_settings(Some(&json!("junk"))), default_tts_settings());
    assert_eq!(normalize_tts_settings(Some(&json!({ "version": 1, "enabled": "yes" }))), default_tts_settings());
    let normalized = normalize_tts_settings(Some(&json!({
        "version": 1,
        "enabled": true,
        "model": "not-a-model",
        "credentialSource": "elsewhere",
        "delivery": { "preset": "wild", "note": "x".repeat(500) },
        "selectedVoice": { "kind": "mystery", "localVoiceId": "" },
    })));
    assert_eq!(normalized.model, TtsModelId::Gemini38FlashTts);
    assert_eq!(normalized.credential_source, TtsCredentialSource::SavedGoogle);
    assert_eq!(normalized.delivery.preset, TtsDeliveryPreset::Neutral);
    assert_eq!(normalized.delivery.note.len(), TTS_LIMITS.delivery_note_max_chars);
    assert_eq!(normalized.selected_voice, None);
}

/// ts: normalizeTtsSettings keeps valid selections intact
#[test]
fn normalize_tts_settings_keeps_valid_selections_intact() {
    let settings = normalize_tts_settings(Some(&json!({
        "version": 1,
        "enabled": true,
        "credentialSource": "dedicated",
        "model": "gemini-3.8-flash-lite-tts",
        "selectedVoice": { "kind": "replicated", "localVoiceId": "voices/abc" },
        "delivery": { "preset": "calm", "note": "slower" },
        "reading": { "inlineCode": false, "fencedCode": true },
    })));
    assert_eq!(settings.enabled, true);
    assert_eq!(settings.credential_source, TtsCredentialSource::Dedicated);
    assert_eq!(settings.model, TtsModelId::Gemini38FlashLiteTts);
    assert_eq!(
        settings.selected_voice,
        Some(TtsSelectedVoice { kind: TtsVoiceKind::Replicated, local_voice_id: "voices/abc".to_owned() })
    );
    assert_eq!(
        settings.delivery,
        TtsDeliveryPreferences { preset: TtsDeliveryPreset::Calm, note: "slower".to_owned() }
    );
    assert_eq!(settings.reading, TtsReadingPreferences { inline_code: false, fenced_code: true });
}

/// ts: patch parsing rejects unknown, malformed, and secret-bearing fields
#[test]
fn patch_parsing_rejects_unknown_malformed_and_secret_bearing_fields() {
    assert!(
        parse_tts_settings_patch(&json!({ "apiKey": "AIza..." })).unwrap_err().0.contains("Invalid TTS settings patch")
    );
    assert!(parse_tts_settings_patch(&json!({ "enabled": "true" })).unwrap_err().0.contains("Invalid TTS enabled"));
    assert!(parse_tts_settings_patch(&json!({ "model": "gpt-5" })).unwrap_err().0.contains("Invalid TTS model"));
    assert!(
        parse_tts_settings_patch(&json!({ "selectedVoice": { "kind": "prebuilt", "localVoiceId": "" } }))
            .unwrap_err()
            .0
            .contains("Invalid TTS voice")
    );
    assert!(
        parse_tts_settings_patch(&json!({ "delivery": { "preset": "angry", "note": "" } }))
            .unwrap_err()
            .0
            .contains("Invalid TTS delivery")
    );
    assert!(
        parse_tts_settings_patch(&json!({ "reading": { "inlineCode": "yes", "fencedCode": false } }))
            .unwrap_err()
            .0
            .contains("Invalid TTS reading")
    );
    let parsed = parse_tts_settings_patch(&json!({ "enabled": false })).unwrap();
    assert_eq!(parsed, TtsSettingsPatch { enabled: Some(false), ..TtsSettingsPatch::default() });
}

/// ts: source reference and start request parsing is strict
#[test]
fn source_reference_and_start_request_parsing_is_strict() {
    assert!(parse_tts_source_ref(&json!({})).unwrap_err().0.contains("Invalid TTS source"));
    assert!(
        parse_tts_source_ref(&json!({ "chatId": "c", "messageId": "m", "sourceRevision": "" }))
            .unwrap_err()
            .0
            .contains("Invalid TTS source")
    );
    let src = parse_tts_source_ref(&json!({
        "chatId": "chat-1",
        "messageId": "msg-1",
        "sourceRevision": "rev-1",
    }))
    .unwrap();
    assert_eq!(
        src,
        TtsSourceRef {
            chat_id: "chat-1".to_owned(),
            message_id: "msg-1".to_owned(),
            source_revision: "rev-1".to_owned(),
        }
    );
    assert!(
        parse_tts_start_request(&json!({
            "requestId": "",
            "source": src,
            "settingsRevision": "r",
        }))
        .unwrap_err()
        .0
        .contains("Invalid TTS start")
    );
    let request = parse_tts_start_request(&json!({
        "requestId": "req",
        "source": src,
        "settingsRevision": "r",
    }))
    .unwrap();
    assert_eq!(request.request_id, "req");
    assert_eq!(request.source.chat_id, "chat-1");
}

/// ts: limits stay aligned with the reviewed plan values
#[test]
fn limits_stay_aligned_with_the_reviewed_plan_values() {
    assert_eq!(TTS_LIMITS.source_max_bytes, 1024 * 1024);
    assert_eq!(TTS_LIMITS.transcript_max_bytes, 128 * 1024);
    assert_eq!(TTS_LIMITS.segment_target_min_chars, 600);
    assert_eq!(TTS_LIMITS.segment_target_max_chars, 1200);
    assert_eq!(TTS_LIMITS.segment_max_bytes, 4 * 1024);
    assert_eq!(TTS_LIMITS.audio_read_max_bytes, 64 * 1024);
    assert_eq!(TTS_LIMITS.session_audio_max_bytes, 32 * 1024 * 1024);
    assert_eq!(TTS_LIMITS.preview_max_chars, 400);
}

/// ts: request parsing rejects extra transcript fields, nested secrets and inherited patches
#[test]
fn request_parsing_rejects_extra_transcript_fields_nested_secrets_and_inherited_patches() {
    let source = json!({ "chatId": "chat", "messageId": "message", "sourceRevision": "rev" });
    assert!(
        parse_tts_start_request(&json!({
            "requestId": "request",
            "source": source,
            "settingsRevision": "rev",
            "transcript": "renderer text",
        }))
        .is_err()
    );
    assert!(
        parse_tts_source_ref(&json!({
            "chatId": "chat",
            "messageId": "message",
            "sourceRevision": "rev",
            "content": "renderer text",
        }))
        .is_err()
    );
    assert!(
        parse_tts_settings_patch(&json!({
            "delivery": { "preset": "calm", "note": "", "apiKey": "secret" },
        }))
        .is_err()
    );
    assert!(
        parse_tts_settings_patch(&json!({
            "reading": { "inlineCode": true, "fencedCode": false, "transcript": "extra" },
        }))
        .is_err()
    );
    let proto: serde_json::Value = serde_json::from_str(r#"{"__proto__":{"enabled":true}}"#).unwrap();
    assert!(parse_tts_settings_patch(&proto).is_err());
}
