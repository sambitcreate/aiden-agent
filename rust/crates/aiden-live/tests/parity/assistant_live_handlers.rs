//! port-of: main/handlers/assistant-live-start.test.ts

use aiden_live::assistant_live_handlers::invoke_assistant_live_start;
use aiden_live::gemini_live::protocol::{GeminiLiveConnectionError, GeminiLiveConnectionErrorCode};
use aiden_live::gemini_live::service::{AssistantLiveSnapshot, GeminiLiveStartError, LiveStartFailure};

/// ts: Assistant Live handler boundary replaces unexpected service detail with one fixed rejection
#[tokio::test]
async fn assistant_live_handler_boundary_replaces_unexpected_service_detail_with_one_fixed_rejection() {
    let result = invoke_assistant_live_start(|| async {
        Err::<AssistantLiveSnapshot, _>(LiveStartFailure::Other(
            "wss://provider.example KEY_SENTINEL HANDLER_SENTINEL".to_owned(),
        ))
    })
    .await;
    let error = result.unwrap_err();
    assert_eq!(error, GeminiLiveStartError::new("live_start_failed"));
    assert_eq!(error.reason, "live_start_failed");
    assert_eq!(error.message, "The Live session could not start.");
    assert!(!error.message.contains("provider.example"));
    assert!(!error.message.contains("KEY_SENTINEL"));
    assert!(!error.message.contains("HANDLER_SENTINEL"));
}

/// ts: Assistant Live handler boundary preserves already-safe eligibility rejections
#[tokio::test]
async fn assistant_live_handler_boundary_preserves_already_safe_eligibility_rejections() {
    let expected = GeminiLiveStartError::new("missing_google_credential");
    let result = invoke_assistant_live_start(|| {
        let expected = expected.clone();
        async move { Err::<AssistantLiveSnapshot, _>(LiveStartFailure::Start(expected)) }
    })
    .await;
    assert_eq!(result.unwrap_err(), expected);
}

/// ts: Assistant Live handler maps provider failures to fixed actionable messages
#[tokio::test]
async fn assistant_live_handler_maps_provider_failures_to_fixed_actionable_messages() {
    for (code, reason) in [
        (GeminiLiveConnectionErrorCode::Authentication, "google_live_authentication_failed"),
        (GeminiLiveConnectionErrorCode::Quota, "google_live_quota_exceeded"),
        (GeminiLiveConnectionErrorCode::ModelUnavailable, "google_live_model_unavailable"),
        (GeminiLiveConnectionErrorCode::ServiceUnavailable, "google_live_service_unavailable"),
        (GeminiLiveConnectionErrorCode::UnsupportedConfiguration, "google_live_configuration_unsupported"),
        (GeminiLiveConnectionErrorCode::Network, "google_live_network_failed"),
    ] {
        let result = invoke_assistant_live_start(|| async {
            Err::<AssistantLiveSnapshot, _>(LiveStartFailure::Connection(GeminiLiveConnectionError { code }))
        })
        .await;
        assert_eq!(result.unwrap_err().reason, reason);
    }
}
