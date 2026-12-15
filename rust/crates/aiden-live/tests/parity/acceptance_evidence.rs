//! port-of: main/services/gemini-live/acceptance-evidence.test.ts

use std::collections::HashMap;

use aiden_live::gemini_live::acceptance_evidence::{
    GEMINI_LIVE_ACCEPTANCE_EVIDENCE_ENV, GEMINI_LIVE_ACCEPTANCE_EVIDENCE_FILE, GeminiLiveAcceptanceEvidenceEvent,
    create_gemini_live_acceptance_evidence_recorder,
};

fn env(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// ts: app evidence recorder fails closed without exact opt-in and isolated userData path
#[test]
fn app_evidence_recorder_fails_closed_without_exact_opt_in_and_isolated_userdata_path() {
    let user_data = tempfile::tempdir().unwrap();
    let root = user_data.path().to_string_lossy().into_owned();
    let expected = format!("{root}/{GEMINI_LIVE_ACCEPTANCE_EVIDENCE_FILE}");
    assert!(
        create_gemini_live_acceptance_evidence_recorder(
            &env(&[(GEMINI_LIVE_ACCEPTANCE_EVIDENCE_ENV, &expected)]),
            &root,
            || 0
        )
        .is_none()
    );
    let other = format!("{root}/other.jsonl");
    assert!(
        create_gemini_live_acceptance_evidence_recorder(
            &env(&[("AIDEN_GEMINI_LIVE_REAL_ACCEPTANCE", "1"), (GEMINI_LIVE_ACCEPTANCE_EVIDENCE_ENV, &other)]),
            &root,
            || 0
        )
        .is_none()
    );
}

/// ts: app evidence is fixed, content-free, unique, and monotonic
#[test]
fn app_evidence_is_fixed_content_free_unique_and_monotonic() {
    let user_data = tempfile::tempdir().unwrap();
    let root = user_data.path().to_string_lossy().into_owned();
    let expected = format!("{root}/{GEMINI_LIVE_ACCEPTANCE_EVIDENCE_FILE}");
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(100));
    let clock_clone = std::sync::Arc::clone(&clock);
    let mut recorder = create_gemini_live_acceptance_evidence_recorder(
        &env(&[("AIDEN_GEMINI_LIVE_REAL_ACCEPTANCE", "1"), (GEMINI_LIVE_ACCEPTANCE_EVIDENCE_ENV, &expected)]),
        &root,
        move || clock_clone.load(std::sync::atomic::Ordering::SeqCst),
    )
    .expect("recorder");
    clock.store(125, std::sync::atomic::Ordering::SeqCst);
    recorder.record(GeminiLiveAcceptanceEvidenceEvent::Ready, "11111111-1111-4111-8111-111111111111");
    recorder.record(GeminiLiveAcceptanceEvidenceEvent::Ready, "11111111-1111-4111-8111-111111111111");
    clock.store(180, std::sync::atomic::Ordering::SeqCst);
    recorder.record(GeminiLiveAcceptanceEvidenceEvent::ProviderResponse, "22222222-2222-4222-8222-222222222222");
    recorder.record(GeminiLiveAcceptanceEvidenceEvent::ProviderResponse, "11111111-1111-4111-8111-111111111111");
    let contents = std::fs::read_to_string(&expected).unwrap();
    let lines: Vec<serde_json::Value> =
        contents.trim().split('\n').map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(
        lines,
        vec![
            serde_json::json!({ "event": "ready", "elapsedMs": 25, "sessionId": "11111111-1111-4111-8111-111111111111" }),
            serde_json::json!({ "event": "provider_response", "elapsedMs": 80, "sessionId": "11111111-1111-4111-8111-111111111111" }),
        ]
    );
    let lower = contents.to_lowercase();
    for forbidden in ["prompt", "transcript", "audio", "frame", "tool", "credential", "key"] {
        assert!(!lower.contains(forbidden), "{forbidden}");
    }
}
