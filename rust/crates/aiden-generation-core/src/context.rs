//! Context projection and emergency projection types (`main/services/generation-context.ts`).

use serde::{Deserialize, Serialize};

/// `GenerationEmergencyProjection`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GenerationEmergencyProjection {
    /// `none`.
    #[default]
    None,
    /// `history_removed`.
    HistoryRemoved {
        /// Historical messages removed from the outbound projection.
        #[serde(rename = "removedHistoryMessages")]
        removed_history_messages: usize,
        /// Whether a durable checkpoint is required before finishing.
        #[serde(rename = "requiresDurableCheckpoint")]
        requires_durable_checkpoint: bool,
    },
    /// `active_payload_reduced`.
    ActivePayloadReduced {
        /// Tool results whose text was truncated.
        #[serde(rename = "truncatedToolResults")]
        truncated_tool_results: usize,
        /// Tool results replaced with omission notices.
        #[serde(rename = "compactedToolResults")]
        compacted_tool_results: usize,
        /// Assistant messages whose reasoning or finished tool arguments were shortened.
        #[serde(rename = "reducedAssistantPayloads", default)]
        reduced_assistant_payloads: usize,
        /// Whether a durable checkpoint is required.
        #[serde(rename = "requiresDurableCheckpoint")]
        requires_durable_checkpoint: bool,
    },
    /// `active_payload_replaced`.
    ActivePayloadReplaced {
        /// `"active_context_too_large"`.
        category: String,
        /// Whether a durable checkpoint is required.
        #[serde(rename = "requiresDurableCheckpoint")]
        requires_durable_checkpoint: bool,
    },
}

impl GenerationEmergencyProjection {
    /// Whether no emergency action occurred.
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Whether a durable checkpoint is required (`history_removed`).
    pub fn requires_durable_checkpoint(&self) -> bool {
        matches!(self, Self::HistoryRemoved { requires_durable_checkpoint: true, .. })
    }
}

/// `NextContextUsageProjection`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NextContextUsageProjection {
    /// Total projected context tokens.
    pub context_tokens: f64,
    /// Projected transcript message tokens.
    pub message_tokens: f64,
    /// Static system prompt and declared tool schema tokens.
    pub static_tokens: f64,
    /// Provider usage tokens at the anchor, or 0 when unanchored.
    pub provider_usage_tokens: f64,
    /// Estimated tokens added after the usage anchor.
    pub added_after_usage_anchor_tokens: f64,
    /// Index of the authoritative assistant usage anchor, if any.
    pub usage_anchor_index: Option<usize>,
    /// Number of historical messages before the current user turn.
    pub compressible_history_messages: usize,
    /// Whether the projection crosses the compaction threshold.
    pub should_compact: bool,
    /// Whether the projected history includes a compaction summary.
    pub compacted: bool,
}
