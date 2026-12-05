//! `utils/estimate.js` and `api/simple-options.js`: context estimates, output caps, thinking
//! budgets and sampling parameters. Lengths are UTF-16 code units, as in JavaScript.

use aiden_json::{Object, Value};

use crate::models::clamp_thinking_level;
use crate::transcript::system_message_text;
use crate::types::{Content, Message, MessageContent, Model, StopReason, ThinkingBudgets, Tool, ToolReference, Usage};

const CHARS_PER_TOKEN: f64 = 3.5;
const ESTIMATED_IMAGE_CHARS: f64 = 4800.0;
const CONTEXT_SAFETY_TOKENS: f64 = 4096.0;
const CONTEXT_SAFETY_RATIO: f64 = 0.15;
const MIN_OUTPUT_WITH_RATIO_MARGIN: f64 = 32768.0;
const MIN_MAX_TOKENS: f64 = 1.0;
/// `MIN_ANSWER_TOKENS`.
pub const MIN_ANSWER_TOKENS: f64 = 1024.0;
/// `DEFAULT_THINKING_BUDGETS` (minimal, low, medium, high).
pub const DEFAULT_THINKING_BUDGETS: [f64; 4] = [1024.0, 2048.0, 8192.0, 16384.0];

fn js_len(text: &str) -> f64 {
    text.encode_utf16().count() as f64
}

fn json_len<T: serde::Serialize>(value: &T) -> f64 {
    match aiden_json::to_value(value) {
        Ok(v) => js_len(&aiden_json::to_string(&v)),
        Err(_) => js_len("[unserializable]"),
    }
}

/// `calculateContextTokens(usage)`.
pub fn context_tokens_of_usage(usage: &Usage) -> f64 {
    if usage.total_tokens != 0.0 {
        usage.total_tokens
    } else {
        usage.input + usage.output + usage.cache_read + usage.cache_write
    }
}

/// `estimateTextTokens(text)`.
pub fn estimate_text_tokens(text: &str) -> f64 {
    (js_len(text) / CHARS_PER_TOKEN).ceil()
}

fn content_chars(content: &[Content]) -> f64 {
    content
        .iter()
        .map(|b| match b {
            Content::Text(t) => js_len(&t.text),
            _ => ESTIMATED_IMAGE_CHARS,
        })
        .sum()
}

fn tools_tokens<T: serde::Serialize>(tools: Option<&Vec<T>>) -> f64 {
    match tools {
        Some(tools) if !tools.is_empty() => (json_len(tools) / CHARS_PER_TOKEN).ceil(),
        _ => 0.0,
    }
}

/// `estimateMessageTokens(message)`.
pub fn estimate_message_tokens(message: &Message) -> f64 {
    match message {
        Message::System(m) => {
            estimate_text_tokens(&system_message_text(m))
                + tools_tokens::<Tool>(m.tools_added.as_ref())
                + tools_tokens::<ToolReference>(m.tools_removed.as_ref())
        }
        Message::User(m) => match &m.content {
            MessageContent::Text(t) => (js_len(t) / CHARS_PER_TOKEN).ceil(),
            MessageContent::Blocks(b) => (content_chars(b) / CHARS_PER_TOKEN).ceil(),
        },
        Message::ToolResult(m) => (content_chars(&m.content) / CHARS_PER_TOKEN).ceil(),
        Message::Assistant(m) => {
            let chars: f64 = m
                .content
                .iter()
                .map(|b| match b {
                    Content::Text(t) => js_len(&t.text),
                    Content::Thinking(t) => js_len(&t.thinking),
                    Content::ToolCall(c) => {
                        js_len(&c.name) + js_len(&aiden_json::to_string(&Value::Object(c.arguments.clone())))
                    }
                    Content::Image(_) => js_len("undefined"),
                })
                .sum();
            (chars / CHARS_PER_TOKEN).ceil()
        }
    }
}

/// `estimateContextTokens(messages).tokens`.
pub fn estimate_context_tokens(messages: &[Message]) -> f64 {
    let mut latest_prefix = f64::NEG_INFINITY;
    let mut usage_info: Option<(f64, usize)> = None;
    for (i, message) in messages.iter().enumerate() {
        if let Message::Assistant(a) = message {
            let applies = a.timestamp >= latest_prefix;
            let tokens = context_tokens_of_usage(&a.usage);
            if applies && !matches!(a.stop_reason, StopReason::Aborted | StopReason::Error) && tokens > 0.0 {
                usage_info = Some((tokens, i));
            }
        }
        latest_prefix = latest_prefix.max(message.timestamp());
    }
    match usage_info {
        Some((tokens, index)) => tokens + messages[index + 1..].iter().map(estimate_message_tokens).sum::<f64>(),
        None => messages.iter().map(estimate_message_tokens).sum(),
    }
}

/// `clampMaxTokensToContext(model, context, maxTokens)`.
pub fn clamp_max_tokens_to_context(model: &Model, messages: &[Message], max_tokens: f64) -> f64 {
    if model.context_window <= 0.0 {
        return MIN_MAX_TOKENS.max(max_tokens);
    }
    let input = estimate_context_tokens(messages);
    let margin = CONTEXT_SAFETY_TOKENS.max((input * CONTEXT_SAFETY_RATIO).ceil());
    let mut room = model.context_window - input - margin;
    if room < MIN_OUTPUT_WITH_RATIO_MARGIN {
        room = MIN_OUTPUT_WITH_RATIO_MARGIN.min(model.context_window - input - CONTEXT_SAFETY_TOKENS);
    }
    max_tokens.min(MIN_MAX_TOKENS.max(room))
}

/// `resolveSamplingParams(model, thinkingLevel, requestParams)`.
pub fn resolve_sampling_params(model: &Model, thinking_level: &str, request: Option<&Object>) -> Option<Object> {
    let level = clamp_thinking_level(model, thinking_level);
    let by_level =
        model.sampling_params_by_thinking_level.as_ref().and_then(|m| m.get(level)).and_then(Value::as_object);
    if model.sampling_params.is_none() && by_level.is_none() && request.is_none() {
        return None;
    }
    let mut merged = Object::new();
    for source in [model.sampling_params.as_ref(), by_level, request].into_iter().flatten() {
        for (k, v) in source {
            merged.insert(k.clone(), v.clone());
        }
    }
    Some(merged)
}

/// `clampReasoning(effort)`.
pub fn clamp_reasoning(effort: &str) -> &str {
    if effort == "xhigh" || effort == "max" { "high" } else { effort }
}

/// `thinkingBudgetForLevel(level, customBudgets)`.
pub fn thinking_budget_for_level(level: &str, custom: Option<&ThinkingBudgets>) -> f64 {
    let [minimal, low, medium, high] = DEFAULT_THINKING_BUDGETS;
    let pick = |custom: Option<f64>, default: f64| custom.unwrap_or(default);
    let c = custom.cloned().unwrap_or_default();
    match clamp_reasoning(level) {
        "minimal" => pick(c.minimal, minimal),
        "low" => pick(c.low, low),
        "medium" => pick(c.medium, medium),
        "high" => pick(c.high, high),
        // `budgets[level]` is undefined for other levels; arithmetic on it is NaN in pi.
        _ => f64::NAN,
    }
}

/// `clampThinkingBudgetToAnswerRoom(budget, ceiling)`.
pub fn clamp_thinking_budget_to_answer_room(budget: f64, ceiling: f64) -> f64 {
    budget.min(0.0_f64.max(ceiling - MIN_ANSWER_TOKENS))
}

/// `adjustMaxTokensForThinking(base, modelMax, level, budgets)` -> `(maxTokens, thinkingBudget)`.
pub fn adjust_max_tokens_for_thinking(
    base_max_tokens: Option<f64>,
    model_max_tokens: f64,
    level: &str,
    custom: Option<&ThinkingBudgets>,
) -> (f64, f64) {
    let mut budget = thinking_budget_for_level(level, custom);
    let max_tokens = match base_max_tokens {
        None => model_max_tokens,
        Some(base) => (base + budget).min(model_max_tokens),
    };
    if max_tokens <= budget {
        budget = clamp_thinking_budget_to_answer_room(budget, max_tokens);
    }
    (max_tokens, budget)
}
