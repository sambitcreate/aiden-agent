//! port-of: main/services/generation-context.test.ts
//!
//! A history that goes on from a summary (v0.75.0 `generation-context.test.ts`).

use super::*;

/// rust-only: v0.75.0: projectChatContextPressure sets compacted when projected history includes a
/// compactionSummary
#[test]
fn the_pressure_says_when_the_history_goes_on_from_a_summary() {
    let opts = base_options();
    let plain = project_chat_context_pressure(&[user("hello")], &opts, 1_000.0);
    assert_eq!(plain.compacted, None);
    assert!(aiden_json::to_value(&plain).unwrap().get("compacted").is_none());

    let summary = AgentMessage::CompactionSummary(CompactionSummaryMessage {
        summary: "## Goal\nContinue work.".to_owned(),
        tokens_before: 50_000.0,
        timestamp: 500.0,
    });
    let history = [summary, user("next")];
    assert!(project_next_context_usage(&history, &opts).compacted);
    assert_eq!(project_chat_context_pressure(&history, &opts, 1_000.0).compacted, Some(true));
}
