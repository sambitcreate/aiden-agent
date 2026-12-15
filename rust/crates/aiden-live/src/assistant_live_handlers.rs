//! Ported from main/handlers/assistant-live-start.test.ts and
//! main/handlers/assistant-live-status.test.ts (implementations:
//! `main/handlers/assistant-live-start.ts`, `main/handlers/assistant-live-status.ts`)

use std::future::Future;
use std::pin::Pin;

use crate::gemini_live::protocol::GeminiLiveProtocolFailure;
use crate::gemini_live::service::{
    AssistantLiveSnapshot, GeminiLiveStartError, LiveStartFailure, safe_gemini_live_start_error,
};

/// A boxed availability future.
pub type StatusFuture = Pin<Box<dyn Future<Output = Result<AssistantLiveSnapshot, String>> + Send>>;

/// Last defense before serializing a start rejection.
pub async fn invoke_assistant_live_start<F, Fut>(start: F) -> Result<AssistantLiveSnapshot, GeminiLiveStartError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<AssistantLiveSnapshot, LiveStartFailure>>,
{
    match start().await {
        Ok(snapshot) => Ok(snapshot),
        Err(error) => Err(safe_gemini_live_start_error(error)),
    }
}

fn unavailable_status() -> AssistantLiveSnapshot {
    AssistantLiveSnapshot {
        available: false,
        reason: "live_model_unverified".to_owned(),
        model: None,
        screen_share_allowed: None,
        session_id: None,
        state: "idle".to_owned(),
    }
}

/// Last defense before serializing a status result.
pub async fn invoke_assistant_live_status<F>(availability: F) -> AssistantLiveSnapshot
where
    F: FnOnce() -> StatusFuture,
{
    match availability().await {
        Ok(snapshot) => snapshot,
        Err(_) => unavailable_status(),
    }
}

/// Keeps the protocol failure import referenced for safe error conversion.
#[allow(dead_code, reason = "type anchor")]
pub fn _protocol_failure_anchor(failure: GeminiLiveProtocolFailure) -> LiveStartFailure {
    LiveStartFailure::Protocol(failure)
}
