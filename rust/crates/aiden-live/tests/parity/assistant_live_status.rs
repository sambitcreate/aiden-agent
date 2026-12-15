//! port-of: main/handlers/assistant-live-status.test.ts

use aiden_live::assistant_live_handlers::invoke_assistant_live_status;
use aiden_live::gemini_live::service::AssistantLiveSnapshot;

/// ts: Assistant Live status boundary normalizes sync and async service failures
#[tokio::test]
async fn assistant_live_status_boundary_normalizes_sync_and_async_service_failures() {
    for message in [
        "wss://provider.example KEY_SENTINEL SYNC_STATUS_SENTINEL",
        "wss://provider.example KEY_SENTINEL ASYNC_STATUS_SENTINEL",
    ] {
        let status = invoke_assistant_live_status(|| {
            Box::pin(async move { Err::<AssistantLiveSnapshot, String>(message.to_owned()) })
        })
        .await;
        assert_eq!(
            status,
            AssistantLiveSnapshot {
                available: false,
                reason: "live_model_unverified".to_owned(),
                model: None,
                screen_share_allowed: None,
                session_id: None,
                state: "idle".to_owned(),
            }
        );
        let json = aiden_json::to_string(&status.to_value());
        assert!(!json.contains("provider.example"));
        assert!(!json.contains("KEY_SENTINEL"));
        assert!(!json.contains("STATUS_SENTINEL"));
    }
}

/// ts: Assistant Live status boundary preserves a known safe status
#[tokio::test]
async fn assistant_live_status_boundary_preserves_a_known_safe_status() {
    let expected = AssistantLiveSnapshot {
        available: false,
        reason: "missing_google_credential".to_owned(),
        model: None,
        screen_share_allowed: None,
        session_id: None,
        state: "idle".to_owned(),
    };
    let actual = invoke_assistant_live_status({
        let expected = expected.clone();
        move || Box::pin(async move { Ok(expected) })
    })
    .await;
    assert_eq!(actual, expected);
}
