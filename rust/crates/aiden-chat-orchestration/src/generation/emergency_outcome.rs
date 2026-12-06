//! `main/services/generation-emergency-outcome.ts`: closed user-facing remediation for
//! request-local context projection outcomes.

use super::context::GenerationEmergencyProjection;

/// Closed user-facing remediation for request-local context projection outcomes.
pub fn generation_emergency_user_error(projection: Option<&GenerationEmergencyProjection>) -> Option<&'static str> {
    match projection {
        Some(GenerationEmergencyProjection::ActivePayloadReplaced { .. }) => Some(
            "The active request is too large for this model context. Retry with a larger-context model or fewer/lower-size attachments.",
        ),
        _ => None,
    }
}
