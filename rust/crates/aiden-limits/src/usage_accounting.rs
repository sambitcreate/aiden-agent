//! Port of `main/services/usage-accounting.ts` and `ttsUsageRecord` (`tts/service.ts`): turning
//! provider usage into privacy-safe [`UsageRequestRecord`]s.

use aiden_json::Value;
use aiden_pi_ai::{AssistantMessage, Model, StopReason, Usage};
use aiden_provider_prefs::helpers::is_local_provider_deployment;

use crate::usage_store::{UsageCostStatus, UsageRequestRecord, UsageRequestStatus, UsageTokens, empty_usage_tokens};

fn positive_integer(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) if n.is_finite() && *n > 0.0 => n.floor(),
        _ => 0.0,
    }
}

fn positive(n: f64) -> f64 {
    if n.is_finite() && n > 0.0 { n.floor() } else { 0.0 }
}

fn or(a: f64, b: impl FnOnce() -> f64) -> f64 {
    if a != 0.0 { a } else { b() }
}

/// `openAITranscriptionTokens`.
pub fn openai_transcription_tokens(value: &Value) -> Option<UsageTokens> {
    if !matches!(value, Value::Object(_) | Value::Array(_))
        || value.get("type").and_then(Value::as_str) == Some("duration")
    {
        return None;
    }
    let input = positive_integer(value.get("input_tokens"));
    let output = positive_integer(value.get("output_tokens"));
    let total = or(positive_integer(value.get("total_tokens")), || input + output);
    if total == 0.0 && input == 0.0 && output == 0.0 {
        return None;
    }
    Some(UsageTokens { input, output, cache_read: 0.0, cache_write: 0.0, cache_write_1h: None, reasoning: 0.0, total })
}

/// `geminiTranscriptionTokens`: Gemini's prompt count already includes cached content.
pub fn gemini_transcription_tokens(value: &Value) -> Option<UsageTokens> {
    if !matches!(value, Value::Object(_) | Value::Array(_)) {
        return None;
    }
    let count =
        |camel: &str, snake: &str| or(positive_integer(value.get(camel)), || positive_integer(value.get(snake)));
    let prompt = count("promptTokenCount", "total_input_tokens");
    let cache_read = count("cachedContentTokenCount", "total_cached_tokens");
    let input = (prompt - cache_read).max(0.0);
    let reasoning = count("thoughtsTokenCount", "total_thought_tokens");
    let output = or(positive_integer(value.get("candidatesTokenCount")), || {
        or(positive_integer(value.get("responseTokenCount")), || positive_integer(value.get("total_output_tokens")))
    }) + reasoning;
    let total = or(count("totalTokenCount", "total_tokens"), || prompt + output);
    if total == 0.0 && prompt == 0.0 && output == 0.0 && cache_read == 0.0 {
        return None;
    }
    Some(UsageTokens { input, output, cache_read, cache_write: 0.0, cache_write_1h: None, reasoning, total })
}

/// `reportedTokens(usage)`: `None` when the provider reported nothing.
pub fn reported_tokens(usage: Option<&Usage>) -> Option<UsageTokens> {
    let usage = usage?;
    let cache_write_1h = positive(usage.cache_write_1h.unwrap_or(0.0));
    let mut tokens = UsageTokens {
        input: positive(usage.input),
        output: positive(usage.output),
        cache_read: positive(usage.cache_read),
        cache_write: positive(usage.cache_write),
        cache_write_1h: (cache_write_1h > 0.0).then_some(cache_write_1h),
        reasoning: positive(usage.reasoning.unwrap_or(0.0)),
        total: positive(usage.total_tokens),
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

/// The provider fields accounting reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountingProvider {
    /// Id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Base URL.
    pub base_url: String,
    /// `"local"` / `"hosted"`.
    pub deployment: Option<String>,
}

/// `isLocalModelProvider`.
pub fn is_local_model_provider(provider: &AccountingProvider) -> bool {
    is_local_provider_deployment(provider.deployment.as_deref(), Some(provider.base_url.as_str()))
}

/// One secondary operation's usage report (`PiModelToolsHost.onUsage`).
#[derive(Debug, Clone, PartialEq)]
pub struct OperationUsage {
    /// Provider id.
    pub provider: String,
    /// Provider label.
    pub provider_label: String,
    /// Model id.
    pub model: String,
    /// Model label.
    pub model_label: String,
    /// Outcome.
    pub status: UsageRequestStatus,
    /// Usage, when reported.
    pub usage: Option<Usage>,
}

/// `modelOperationUsageRecord`: secondary operations count against their own provider.
pub fn model_operation_usage_record(
    record: &OperationUsage,
    providers: &[AccountingProvider],
    source: &str,
    local_override: bool,
) -> UsageRequestRecord {
    let local =
        local_override || providers.iter().find(|p| p.id == record.provider).is_some_and(is_local_model_provider);
    let cost = record.usage.as_ref().map(|u| u.cost.total);
    UsageRequestRecord {
        timestamp: None,
        source: source.into(),
        provider_id: record.provider.clone(),
        provider_label: record.provider_label.clone(),
        model_id: record.model.clone(),
        model_label: record.model_label.clone(),
        local,
        status: record.status,
        tokens: reported_tokens(record.usage.as_ref()),
        cost_status: if local {
            UsageCostStatus::NotApplicable
        } else if cost.is_some_and(|c| c.is_finite() && c > 0.0) {
            UsageCostStatus::Reported
        } else {
            UsageCostStatus::Unavailable
        },
        cost_usd: cost.filter(|c| c.is_finite()).map(|c| c.max(0.0)),
    }
}

fn model_has_pricing(model: &Model) -> bool {
    let base = [model.cost.input, model.cost.output, model.cost.cache_read, model.cost.cache_write];
    let positive = |v: &f64| v.is_finite() && *v > 0.0;
    base.iter().any(positive)
        || model
            .cost
            .tiers
            .iter()
            .flatten()
            .any(|t| [t.input, t.output, t.cache_read, t.cache_write].iter().any(positive))
}

fn status_for(message: &AssistantMessage, source: &str) -> UsageRequestStatus {
    match message.stop_reason {
        StopReason::Aborted => UsageRequestStatus::Cancelled,
        StopReason::Error => UsageRequestStatus::Failed,
        // Warming caps output at one token; reaching that cap succeeds.
        StopReason::Length if source != "cache-warm" => UsageRequestStatus::Failed,
        _ => UsageRequestStatus::Completed,
    }
}

/// `AssistantRequestUsageTracker`: the one provider request Pi's message lifecycle represents.
#[derive(Debug, Default)]
pub struct AssistantRequestUsageTracker {
    open: bool,
}

impl AssistantRequestUsageTracker {
    /// A request started.
    pub fn started(&mut self) {
        self.open = true;
    }

    /// Its message ended.
    pub fn ended(&mut self) {
        self.open = false;
    }

    /// Consume an open request exactly once for fallback cancellation accounting.
    pub fn take_unreported_cancellation(&mut self) -> bool {
        std::mem::replace(&mut self.open, false)
    }
}

/// `assistantUsageRecord`.
pub fn assistant_usage_record(
    message: &AssistantMessage,
    provider: &AccountingProvider,
    model: &Model,
    source: &str,
) -> UsageRequestRecord {
    let local = is_local_model_provider(provider);
    let response_model = message.response_model.as_deref().map(aiden_shared::js::trim).filter(|m| !m.is_empty());
    let total = message.usage.cost.total;
    let cost_usd = if total.is_finite() { total.max(0.0) } else { 0.0 };
    let model_label = if model.name.is_empty() { model.id.clone() } else { model.name.clone() };
    UsageRequestRecord {
        timestamp: Some(message.timestamp),
        source: source.into(),
        provider_id: provider.id.clone(),
        provider_label: provider.label.clone(),
        model_id: response_model.map_or_else(|| model.id.clone(), str::to_owned),
        model_label: response_model.map_or(model_label, str::to_owned),
        local,
        status: status_for(message, source),
        tokens: reported_tokens(Some(&message.usage)),
        cost_status: if local {
            UsageCostStatus::NotApplicable
        } else if cost_usd > 0.0 || model_has_pricing(model) {
            UsageCostStatus::Reported
        } else {
            UsageCostStatus::Unavailable
        },
        cost_usd: Some(cost_usd),
    }
}

/// `unreportedUsageRecord`.
#[allow(clippy::too_many_arguments)]
pub fn unreported_usage_record(
    source: &str,
    provider_id: &str,
    provider_label: &str,
    model_id: &str,
    model_label: Option<&str>,
    local: bool,
    status: UsageRequestStatus,
    timestamp: Option<f64>,
) -> UsageRequestRecord {
    UsageRequestRecord {
        timestamp,
        source: source.into(),
        provider_id: provider_id.into(),
        provider_label: provider_label.into(),
        model_id: model_id.into(),
        model_label: model_label.filter(|l| !l.is_empty()).unwrap_or(model_id).into(),
        local,
        status,
        tokens: None,
        cost_status: if local { UsageCostStatus::NotApplicable } else { UsageCostStatus::Unavailable },
        cost_usd: None,
    }
}

/// The usage source every transcription counts under.
pub const VOICE_TRANSCRIPTION_SOURCE: &str = "voice-transcription";

/// `recordTranscription`'s record: one request that sent recorded audio to `provider`. Unknown
/// usage stays unmetered, never zero.
pub fn transcription_usage_record(
    provider: &AccountingProvider,
    model: &str,
    status: UsageRequestStatus,
    tokens: Option<UsageTokens>,
) -> UsageRequestRecord {
    let local = is_local_model_provider(provider);
    UsageRequestRecord {
        tokens,
        ..unreported_usage_record(
            VOICE_TRANSCRIPTION_SOURCE,
            &provider.id,
            &provider.label,
            model,
            None,
            local,
            status,
            None,
        )
    }
}

/// The record of one on-device transcription.
pub fn local_transcription_usage_record(model: &str, status: UsageRequestStatus) -> UsageRequestRecord {
    unreported_usage_record(
        VOICE_TRANSCRIPTION_SOURCE,
        "local-voice",
        "On-device voice",
        model,
        None,
        true,
        status,
        None,
    )
}

/// `TtsUsageReport`.
#[derive(Debug, Clone, PartialEq)]
pub struct TtsUsageReport {
    /// Model.
    pub model: String,
    /// Outcome.
    pub status: UsageRequestStatus,
    /// Input tokens, when known.
    pub input_tokens: Option<f64>,
    /// Output tokens, when known.
    pub output_tokens: Option<f64>,
}

/// `ttsUsageRecord`: unknown usage stays unmetered, never zero.
pub fn tts_usage_record(report: &TtsUsageReport) -> UsageRequestRecord {
    let tokens = match (report.input_tokens, report.output_tokens) {
        (Some(input), Some(output)) => {
            Some(UsageTokens { input, output, total: input + output, ..empty_usage_tokens() })
        }
        _ => None,
    };
    UsageRequestRecord {
        timestamp: None,
        source: "text-to-speech".into(),
        provider_id: "google".into(),
        provider_label: "Google".into(),
        model_id: report.model.clone(),
        model_label: report.model.clone(),
        local: false,
        status: report.status,
        tokens,
        cost_status: UsageCostStatus::Unavailable,
        cost_usd: None,
    }
}
