//! port-of: main/services/generation-emergency-outcome.test.ts

use aiden_chat_orchestration::generation::{GenerationEmergencyProjection, generation_emergency_user_error};

/// ts: irreducible active context returns stable remediation instead of ordinary success
#[test]
fn irreducible_active_context_returns_stable_remediation_instead_of_ordinary_success() {
    assert_eq!(
        generation_emergency_user_error(Some(&GenerationEmergencyProjection::ActivePayloadReplaced {
            category: "active_context_too_large",
            requires_durable_checkpoint: false,
        })),
        Some(
            "The active request is too large for this model context. Retry with a larger-context model or fewer/lower-size attachments."
        ),
    );
    assert_eq!(
        generation_emergency_user_error(Some(&GenerationEmergencyProjection::ActivePayloadReduced {
            truncated_tool_results: 1,
            compacted_tool_results: 0,
            reduced_assistant_payloads: 0,
            requires_durable_checkpoint: false,
        })),
        None,
    );
}
