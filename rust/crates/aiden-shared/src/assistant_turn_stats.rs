//! `renderer/shared/assistant-turn-stats.ts`: the content-free footer under an assistant turn.

use aiden_json::{Object, Value, js_number_to_string, js_round, js_to_fixed};
use aiden_protocol::{GenerationTimeline, GenerationTimelineStatus};

use crate::js::{is_safe_integer, locale_integer, trim};

/// `ASSISTANT_TURN_STATS_VERSION`.
pub const ASSISTANT_TURN_STATS_VERSION: u8 = 1;

const MAX_TOKEN_COUNT: f64 = 1_000_000_000_000.0;
const MAX_REQUESTS: f64 = 100_000.0;
const MAX_TURN_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1_000.0;

/// `AssistantTurnUsageV1`: provider-reported totals summed over one turn.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AssistantTurnUsageV1 {
    /// Input tokens.
    pub input: f64,
    /// Output tokens.
    pub output: f64,
    /// Cache-read tokens.
    pub cache_read: f64,
    /// Cache-write tokens.
    pub cache_write: f64,
    /// Total tokens.
    pub total: f64,
    /// Requests that reported usage.
    pub requests: f64,
}

/// `AssistantTurnStatsV1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AssistantTurnStatsV1 {
    /// Epoch milliseconds.
    pub started_at: f64,
    /// Epoch milliseconds.
    pub finished_at: f64,
    /// Absent when the provider reported nothing.
    pub usage: Option<AssistantTurnUsageV1>,
}

impl AssistantTurnStatsV1 {
    /// The stored JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("version", Value::Number(f64::from(ASSISTANT_TURN_STATS_VERSION)));
        out.insert("startedAt", Value::Number(self.started_at));
        out.insert("finishedAt", Value::Number(self.finished_at));
        if let Some(usage) = self.usage {
            let mut u = Object::new();
            for (k, v) in [
                ("input", usage.input),
                ("output", usage.output),
                ("cacheRead", usage.cache_read),
                ("cacheWrite", usage.cache_write),
                ("total", usage.total),
                ("requests", usage.requests),
            ] {
                u.insert(k, Value::Number(v));
            }
            out.insert("usage", Value::Object(u));
        }
        Value::Object(out)
    }
}

/// `TurnUsageSample`: one request's reported usage.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TurnUsageSample {
    /// Input tokens.
    pub input: f64,
    /// Output tokens.
    pub output: f64,
    /// Cache-read tokens.
    pub cache_read: f64,
    /// Cache-write tokens.
    pub cache_write: f64,
    /// Total tokens.
    pub total: f64,
}

/// `addTurnUsage`: fold one request into the running total. No sample keeps the total as is.
pub fn add_turn_usage(
    total: Option<AssistantTurnUsageV1>,
    sample: Option<&TurnUsageSample>,
) -> Option<AssistantTurnUsageV1> {
    let Some(sample) = sample else { return total };
    let clamp = |v: f64| if v.is_finite() && v > 0.0 { v.floor().min(MAX_TOKEN_COUNT) } else { 0.0 };
    let base = total.unwrap_or_default();
    Some(AssistantTurnUsageV1 {
        input: (base.input + clamp(sample.input)).min(MAX_TOKEN_COUNT),
        output: (base.output + clamp(sample.output)).min(MAX_TOKEN_COUNT),
        cache_read: (base.cache_read + clamp(sample.cache_read)).min(MAX_TOKEN_COUNT),
        cache_write: (base.cache_write + clamp(sample.cache_write)).min(MAX_TOKEN_COUNT),
        total: (base.total + clamp(sample.total)).min(MAX_TOKEN_COUNT),
        requests: (base.requests + 1.0).min(MAX_REQUESTS),
    })
}

fn count(value: Option<&Value>, max: f64) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n >= 0.0 && *n <= max)
}

fn timestamp(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0)
}

/// `parseAssistantTurnStatsV1`: strict replay; anything malformed drops the whole record, and
/// unknown keys are never carried forward.
pub fn parse_assistant_turn_stats_v1(value: &Value) -> Option<AssistantTurnStatsV1> {
    let record = value.as_object()?;
    if record.get("version").and_then(Value::as_f64) != Some(f64::from(ASSISTANT_TURN_STATS_VERSION)) {
        return None;
    }
    let started_at = timestamp(record.get("startedAt"))?;
    let finished_at = timestamp(record.get("finishedAt"))?;
    if finished_at < started_at || finished_at - started_at > MAX_TURN_MS {
        return None;
    }
    let mut stats = AssistantTurnStatsV1 { started_at, finished_at, usage: None };
    let Some(usage) = record.get("usage") else { return Some(stats) };
    let tokens = usage.as_object()?;
    let requests = count(tokens.get("requests"), MAX_REQUESTS)?;
    if requests == 0.0 {
        return None;
    }
    stats.usage = Some(AssistantTurnUsageV1 {
        input: count(tokens.get("input"), MAX_TOKEN_COUNT)?,
        output: count(tokens.get("output"), MAX_TOKEN_COUNT)?,
        cache_read: count(tokens.get("cacheRead"), MAX_TOKEN_COUNT)?,
        cache_write: count(tokens.get("cacheWrite"), MAX_TOKEN_COUNT)?,
        total: count(tokens.get("total"), MAX_TOKEN_COUNT)?,
        requests,
    });
    Some(stats)
}

fn one_decimal(n: f64) -> String {
    let fixed = js_to_fixed(n, 1);
    fixed.strip_suffix(".0").map(str::to_owned).unwrap_or(fixed)
}

/// `formatTokenCount`: "830", "12.4k", "1.2M".
pub fn format_token_count(value: f64) -> String {
    if value < 1_000.0 {
        return js_number_to_string(value);
    }
    if value < 999_500.0 {
        let thousands = value / 1_000.0;
        let n = if thousands < 100.0 { one_decimal(thousands) } else { js_number_to_string(js_round(thousands)) };
        return format!("{n}k");
    }
    let millions = value / 1_000_000.0;
    let n = if millions < 100.0 { one_decimal(millions) } else { js_number_to_string(js_round(millions)) };
    format!("{n}M")
}

/// `formatTurnDuration`: "0.8s", "12s", "3m 5s", "1h 2m".
pub fn format_turn_duration(duration_ms: f64) -> String {
    if duration_ms < 10_000.0 {
        return format!("{}s", one_decimal((js_round(duration_ms / 100.0) / 10.0).max(0.1)));
    }
    let seconds = js_round(duration_ms / 1_000.0);
    if seconds < 60.0 {
        return format!("{}s", js_number_to_string(seconds));
    }
    let minutes = (seconds / 60.0).floor();
    if minutes < 60.0 {
        let remainder = seconds % 60.0;
        return if remainder != 0.0 { format!("{minutes}m {remainder}s") } else { format!("{minutes}m") };
    }
    let hours = (minutes / 60.0).floor();
    let remainder = minutes % 60.0;
    if remainder != 0.0 { format!("{hours}h {remainder}m") } else { format!("{hours}h") }
}

/// `TurnFooterItem["kind"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnFooterKind {
    /// How long the turn took.
    Duration,
    /// The model.
    Model,
    /// Token usage.
    Tokens,
}

/// `TurnFooterItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFooterItem {
    /// Which fact.
    pub kind: TurnFooterKind,
    /// Compact visible text.
    pub text: String,
    /// Full sentence for assistive technology and the hover title.
    pub description: String,
}

/// `turnFooterItems`: the footer's facts in reading order, each only when actually known.
pub fn turn_footer_items(
    turn_stats: Option<&AssistantTurnStatsV1>,
    timeline: Option<&GenerationTimeline>,
    model: Option<&str>,
) -> Vec<TurnFooterItem> {
    let mut items = Vec::new();
    let bounds = match (turn_stats, timeline) {
        (Some(stats), _) => Some((stats.started_at, stats.finished_at)),
        (None, Some(t)) if t.status != GenerationTimelineStatus::Running => t.finished_at.map(|f| (t.started_at, f)),
        _ => None,
    };
    if let Some((started, finished)) = bounds.filter(|(s, f)| f >= s) {
        let text = format_turn_duration(finished - started);
        items.push(TurnFooterItem { kind: TurnFooterKind::Duration, description: format!("Took {text}"), text });
    }
    if let Some(model) = model.map(trim).filter(|m| !m.is_empty()) {
        items.push(TurnFooterItem {
            kind: TurnFooterKind::Model,
            text: model.to_owned(),
            description: format!("Model {model}"),
        });
    }
    if let Some(usage) = turn_stats.and_then(|s| s.usage).filter(|u| u.total > 0.0) {
        let read = usage.input + usage.cache_read + usage.cache_write;
        let text = format!("{} in · {} out", format_token_count(read), format_token_count(usage.output));
        let cached = if usage.cache_read > 0.0 {
            format!(", {} from cache", locale_integer(usage.cache_read))
        } else {
            String::new()
        };
        let requests =
            if usage.requests == 1.0 { "1 request".to_owned() } else { format!("{} requests", usage.requests) };
        items.push(TurnFooterItem {
            kind: TurnFooterKind::Tokens,
            text,
            description: format!(
                "{} input tokens{cached}, {} output tokens across {requests}",
                locale_integer(read),
                locale_integer(usage.output)
            ),
        });
    }
    items
}
