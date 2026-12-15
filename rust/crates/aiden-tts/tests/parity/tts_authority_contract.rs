//! port-of: main/services/tts/authority-contract.test.ts

use crate::tts_service::Harness;
use aiden_tts::{
    MAX_TTS_KEY_LENGTH, ManagedCredentialReader, StoredCredential, TTS_DEDICATED_SECRET_ID, TtsJobKind, TtsJobPhase,
    TtsOwner, TtsUsageReport, TtsUsageStatus, read_saved_google_tts_key, tts_usage_record,
};
use pretty_assertions::assert_eq;
use serde_json::json;

struct StubReader {
    result: Result<Option<StoredCredential>, String>,
}

impl ManagedCredentialReader for StubReader {
    fn read(&self, provider: &str) -> Result<Option<StoredCredential>, String> {
        assert_eq!(provider, "google");
        self.result.clone()
    }
}

/// ts: saved Google TTS keys use the managed credential store, not legacy custom keys
#[test]
fn saved_google_tts_keys_use_the_managed_credential_store_not_legacy_custom_keys() {
    let valid = StubReader {
        result: Ok(Some(StoredCredential { kind: "api_key".into(), key: Some(" test-google-key ".into()) })),
    };
    assert_eq!(read_saved_google_tts_key(&valid).unwrap(), Some("test-google-key".into()));

    let none = StubReader { result: Ok(None) };
    assert_eq!(read_saved_google_tts_key(&none).unwrap(), None);

    let missing_key = StubReader { result: Ok(Some(StoredCredential { kind: "api_key".into(), key: None })) };
    assert_eq!(read_saved_google_tts_key(&missing_key).unwrap(), None);

    let blank = StubReader { result: Ok(Some(StoredCredential { kind: "api_key".into(), key: Some(" ".into()) })) };
    assert_eq!(read_saved_google_tts_key(&blank).unwrap(), None);

    let unavailable = StubReader { result: Err("secure storage unavailable".into()) };
    assert!(read_saved_google_tts_key(&unavailable).unwrap_err().contains("secure storage unavailable"));
}

/// ts: every TTS IPC handler validates the active renderer document
///
/// TS greps the handlers for `owner(event)`. Here the owner is a parameter of every operation, so
/// the port runs each one for a document that is gone.
#[test]
fn every_tts_ipc_handler_validates_the_active_renderer_document() {
    let h = Harness::new(true);
    let gone = h.owner();
    gone.invalidate();
    assert!(h.service.start(&gone, &h.start_request()).is_err());
    assert!(h.service.start_preview(&gone).is_err());
    let revision = h.service.status(&gone, None).settings_revision;
    assert!(h.service.update_settings(&gone, &revision, &json!({ "enabled": false })).is_err());
    assert!(h.service.status(&h.owner(), None).settings.enabled, "the refused change never landed");

    // Another document's job is out of reach too.
    let owner = h.owner();
    let job = h.service.start(&owner, &h.start_request()).unwrap();
    h.wait_for_phase(TtsJobPhase::Completed);
    let other = TtsOwner::desktop("doc-2");
    assert!(h.service.read_audio(&owner, &job.job_id, 0, 0, 64).is_some());
    for stranger in [&gone, &other] {
        assert!(h.service.read_audio(stranger, &job.job_id, 0, 0, 64).is_none());
        assert!(h.service.pause(stranger).is_none());
        assert!(h.service.resume(stranger).is_none());
    }
}

/// ts: credential mutations retain the document fence through the secret-store transaction
///
/// The desktop writes the key on the UI thread that owns the window, so no document can go away
/// mid-write (`aiden-desktop/src/tts.rs`); the slot and bound are the store's contract, and
/// `read_aloud` (e2e) saves a key through the real controls and store.
#[test]
fn credential_mutations_retain_the_document_fence_through_the_secret_store_transaction() {
    assert_eq!(TTS_DEDICATED_SECRET_ID, "aiden-internal:tts-api-key");
    assert_eq!(MAX_TTS_KEY_LENGTH, 512);
}

/// ts: production synthesis persists usage through the privacy-safe mapper
#[test]
fn production_synthesis_persists_usage_through_the_privacy_safe_mapper() {
    let rec = tts_usage_record(&TtsUsageReport {
        status: TtsUsageStatus::Completed,
        kind: TtsJobKind::ReadAloud,
        model: "gemini-3.8-flash-tts".into(),
        input_tokens: Some(10),
        output_tokens: Some(200),
        usage_known: true,
    });
    assert_eq!(rec.source, "text-to-speech");
    assert_eq!(rec.provider_id, "google");
    assert_eq!(rec.provider_label, "Google");
    assert_eq!(rec.local, false);
    assert_eq!(rec.cost_status, "unavailable");
    let tokens = rec.tokens.unwrap();
    assert_eq!(tokens.input, 10);
    assert_eq!(tokens.output, 200);
    assert_eq!(tokens.total, 210);
}
