//! Per-response usage port (`UsageRecorder`), shaped after `main/services/usage-store-core.ts`
//! and `main/services/usage-accounting.ts`.
//!
//! [`GenerationService`](crate::GenerationService) calls [`UsageRecorder::record`] once per
//! provider response. The default implementation is [`NoopUsageRecorder`]; desktop and
//! `aiden serve` plug `aiden-limits`' `UsageStore` into it via
//! [`GenerationService::with_usage_recorder`](crate::GenerationService::with_usage_recorder).

use aiden_pi_ai::{AssistantMessage, Model, StopReason, Usage};

/// `UsageRequestStatus` (`usage-store-core.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseUsageStatus {
    /// Completed normally (or `toolUse`).
    Completed,
    /// Provider or length error.
    Failed,
    /// Aborted.
    Cancelled,
}

/// `UsageCostStatus` (`usage-store-core.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseCostStatus {
    /// The provider reported a price (or model has pricing).
    Reported,
    /// Unknown cost on a hosted model.
    Unavailable,
    /// Local deployment: no cost.
    NotApplicable,
}

/// `UsageTokenBreakdown` (`usage-store-core.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ResponseUsageTokens {
    /// Input tokens.
    pub input: f64,
    /// Output tokens.
    pub output: f64,
    /// Cache-read tokens.
    pub cache_read: f64,
    /// Cache-write tokens.
    pub cache_write: f64,
    /// One-hour cache-write tokens, when positive.
    pub cache_write_1h: Option<f64>,
    /// Reasoning tokens.
    pub reasoning: f64,
    /// Total tokens.
    pub total: f64,
}

/// One provider response's accounting record (`UsageRequestRecord` shape in
/// `main/services/usage-store-core.ts`), emitted once per provider response.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseUsage {
    /// Epoch milliseconds of the response.
    pub timestamp: f64,
    /// Request source (e.g. `"chat"`).
    pub source: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id (prefers `response_model` when present).
    pub model_id: String,
    /// Model display label.
    pub model_label: String,
    /// Whether the provider runs locally.
    pub local: bool,
    /// Outcome status.
    pub status: ResponseUsageStatus,
    /// Reported token breakdown, or `None` when the provider reported no tokens.
    pub tokens: Option<ResponseUsageTokens>,
    /// Cost status.
    pub cost_status: ResponseCostStatus,
    /// Cost in US dollars.
    pub cost_usd: Option<f64>,
}

fn positive_integer(n: f64) -> f64 {
    if n.is_finite() && n > 0.0 { n.floor() } else { 0.0 }
}

/// `reportedTokens(usage)` (`usage-accounting.ts`): `None` when nothing was reported.
pub fn reported_tokens(usage: &Usage) -> Option<ResponseUsageTokens> {
    let cache_write_1h = positive_integer(usage.cache_write_1h.unwrap_or(0.0));
    let mut tokens = ResponseUsageTokens {
        input: positive_integer(usage.input),
        output: positive_integer(usage.output),
        cache_read: positive_integer(usage.cache_read),
        cache_write: positive_integer(usage.cache_write),
        cache_write_1h: (cache_write_1h > 0.0).then_some(cache_write_1h),
        reasoning: positive_integer(usage.reasoning.unwrap_or(0.0)),
        total: positive_integer(usage.total_tokens),
    };
    let reported = tokens.total > 0.0
        || tokens.input > 0.0
        || tokens.output > 0.0
        || tokens.cache_read > 0.0
        || tokens.cache_write > 0.0
        || tokens.reasoning > 0.0;
    if !reported {
        return None;
    }
    if tokens.total == 0.0 {
        tokens.total = tokens.input + tokens.output + tokens.cache_read + tokens.cache_write;
    }
    Some(tokens)
}

fn model_has_pricing(model: &Model) -> bool {
    let positive = |v: f64| v.is_finite() && v > 0.0;
    let base = [model.cost.input, model.cost.output, model.cost.cache_read, model.cost.cache_write];
    base.into_iter().any(positive)
        || model
            .cost
            .tiers
            .iter()
            .flatten()
            .any(|t| [t.input, t.output, t.cache_read, t.cache_write].into_iter().any(positive))
}

fn status_for(message: &AssistantMessage, source: &str) -> ResponseUsageStatus {
    match message.stop_reason {
        StopReason::Aborted => ResponseUsageStatus::Cancelled,
        StopReason::Error => ResponseUsageStatus::Failed,
        StopReason::Length if source != "cache-warm" => ResponseUsageStatus::Failed,
        _ => ResponseUsageStatus::Completed,
    }
}

impl ResponseUsage {
    /// Builds a [`ResponseUsage`] from a finished provider [`AssistantMessage`] (`assistantUsageRecord`).
    pub fn from_assistant(
        message: &AssistantMessage,
        model: &Model,
        local: bool,
        source: &str,
        fallback_timestamp_ms: f64,
    ) -> Self {
        let response_model = message.response_model.as_deref().map(aiden_shared::js::trim).filter(|m| !m.is_empty());
        let model_label_fallback = if model.name.is_empty() { model.id.as_str() } else { model.name.as_str() };
        // `responseModel || input.model.id`: the request's model, not the message's echo of it.
        let model_id = response_model.unwrap_or(model.id.as_str());
        let model_label = response_model.unwrap_or(model_label_fallback);
        let provider_id = if message.provider.is_empty() { model.provider.as_str() } else { message.provider.as_str() };
        let total_cost = message.usage.cost.total;
        let cost_usd = if total_cost.is_finite() { total_cost.max(0.0) } else { 0.0 };
        let timestamp = if message.timestamp.is_finite() && message.timestamp > 0.0 {
            message.timestamp
        } else {
            fallback_timestamp_ms
        };
        Self {
            timestamp,
            source: source.to_owned(),
            provider_id: provider_id.to_owned(),
            model_id: model_id.to_owned(),
            model_label: model_label.to_owned(),
            local,
            status: status_for(message, source),
            tokens: reported_tokens(&message.usage),
            cost_status: if local {
                ResponseCostStatus::NotApplicable
            } else if cost_usd > 0.0 || model_has_pricing(model) {
                ResponseCostStatus::Reported
            } else {
                ResponseCostStatus::Unavailable
            },
            cost_usd: Some(cost_usd),
        }
    }
}

/// Port called once per provider response by [`GenerationService`](crate::GenerationService).
///
/// Implementations must be non-blocking or fast: the agent loop's event listener calls [`Self::record`]
/// synchronously at `MessageEnd`.
pub trait UsageRecorder: Send + Sync {
    /// Records one provider response's usage.
    fn record(&self, usage: &ResponseUsage);
}

/// Default no-op [`UsageRecorder`].
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopUsageRecorder;

impl UsageRecorder for NoopUsageRecorder {
    fn record(&self, _usage: &ResponseUsage) {}
}
