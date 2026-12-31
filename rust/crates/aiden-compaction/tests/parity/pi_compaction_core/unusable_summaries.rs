//! port-of: main/services/pi-compaction-core.test.ts
//!
//! A summary that is cut off or empty never takes the place of the conversation. Main stores both
//! (pi-compaction-core.test.ts:1165-1181 and :1245-1262); the Rust app does not, on purpose.

use super::*;

async fn leaves_the_conversation_as_it_was(name: &str, summary: AssistantMessage, reason: &str) {
    let model = fixture_model();
    let faux = FauxModel::with_model(model.clone(), Vec::new());
    faux.set_summaries(vec![summary]);
    let session = memory_session(name);
    let last = append_compressible_history(&session, &model, "one", 10.0).await;
    let before = session.build_context().await.unwrap().messages;
    let built = coordinator(&session, &faux, &model, TIGHT, ProviderRetry::default()).unwrap();

    let result = built.coordinator.check(&last, &[]).await.unwrap();

    assert!(!result.compacted, "{name}");
    assert_eq!(result.failure_code, Some(CompactionFailure::CompactionFailed), "{name}");
    assert!(result.error_message.unwrap_or_default().contains(reason), "{name}");
    assert_eq!(compaction_count(&session).await, 0, "{name}");
    assert_eq!(session.build_context().await.unwrap().messages, before, "{name}");
}

/// ts: an empty successful summary follows current upstream checkpoint semantics
///
/// Main stores it (:1180); here it fails and nothing is stored.
#[tokio::test(start_paused = true)]
async fn an_empty_successful_summary_is_not_stored() {
    for (name, text) in [("empty-summary", ""), ("blank-summary", " \n\t\n")] {
        leaves_the_conversation_as_it_was(name, reply(text, StopReason::Stop), "produced no text").await;
    }
}

/// ts: a length-stopped summary follows current upstream checkpoint semantics
///
/// Main stores it (:1261); here it fails and nothing is stored.
#[tokio::test(start_paused = true)]
async fn a_length_stopped_summary_is_not_stored() {
    let cut_off = reply(&structured_summary("truncated"), StopReason::Length);
    leaves_the_conversation_as_it_was("length-stopped-summary", cut_off, "hit the token limit").await;
}

/// Rust-only: Pi stores this one too (compaction.js reads only `error` and `aborted`).
#[tokio::test(start_paused = true)]
async fn a_summary_that_ends_with_a_tool_call_is_not_stored() {
    let asking = reply("Let me look at the open files first.", StopReason::ToolUse);
    leaves_the_conversation_as_it_was("tool-use-summary", asking, "asked for a tool").await;
}
