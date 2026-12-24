//! `api/openai-completions-reasoning.js`: the replay data of a reply's reasoning, kept in the
//! thinking block's `thinkingSignature`, plus `utils/openrouter-finish-reason.js`.

use aiden_json::{Object, Value};

use crate::types::{AssistantMessage, Content, StopReason, ThinkingContent, ToolCall};

/// `OPENAI_COMPLETIONS_REASONING_FIELDS`: assistant message fields that carry plain reasoning
/// text, in the order the stream prefers them.
pub(super) const REASONING_FIELDS: [&str; 3] = ["reasoning_content", "reasoning", "reasoning_text"];

/// One decoded `thinkingSignature`.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ReasoningReplay {
    /// The reply carried plain text in this field.
    Field(String),
    /// `reasoning_details` entries.
    Details(Vec<Value>),
    /// Copilot's `reasoning_opaque`, with the field its text arrived in.
    Opaque { field: Option<String>, opaque: String },
}

impl ReasoningReplay {
    /// The plain reasoning field to replay the text in.
    pub(super) fn field(&self) -> Option<&str> {
        match self {
            Self::Field(field) => Some(field),
            Self::Opaque { field, .. } => field.as_deref(),
            Self::Details(_) => None,
        }
    }

    /// `encodeThinkingSignature(signature)`.
    pub(super) fn encode(&self) -> String {
        match self {
            Self::Field(field) => field.clone(),
            Self::Details(details) => aiden_json::to_string(&Value::Array(details.clone())),
            Self::Opaque { field, opaque } => {
                let mut out = Object::new();
                if let Some(field) = field {
                    out.insert("field", Value::from(field.as_str()));
                }
                out.insert("reasoning_opaque", Value::from(opaque.as_str()));
                aiden_json::to_string(&Value::Object(out))
            }
        }
    }

    /// `decodeThinkingSignature(signature)`: `None` when it is empty or not a known format.
    fn decode(signature: Option<&str>) -> Option<Self> {
        let signature = signature?;
        if REASONING_FIELDS.contains(&signature) {
            return Some(Self::Field(signature.to_owned()));
        }
        if signature.starts_with('[') {
            let parsed = aiden_json::parse(signature).ok()?;
            let details = parsed.as_array()?;
            return (!details.is_empty() && details.iter().all(is_reasoning_detail))
                .then(|| Self::Details(details.clone()));
        }
        if !signature.starts_with('{') {
            return None;
        }
        let parsed = aiden_json::parse(signature).ok()?;
        let opaque = parsed.get("reasoning_opaque").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
        let field = match parsed.get("field") {
            None => None,
            Some(field) => Some(field.as_str().filter(|f| REASONING_FIELDS.contains(f))?.to_owned()),
        };
        Some(Self::Opaque { field, opaque })
    }

    /// `resolveReasoningReplay(thinkingBlocks, toolCalls)`: the first `reasoning_details` (or, for
    /// older sessions, the encrypted details on the tool calls), else the latest Copilot
    /// `reasoning_opaque`, else the reasoning field of the first thinking block with text.
    pub(super) fn resolve(thinking: &[&ThinkingContent], calls: &[&ToolCall]) -> Option<Self> {
        let signatures: Vec<Option<Self>> =
            thinking.iter().map(|block| Self::decode(block.thinking_signature.as_deref())).collect();
        if let Some(details) = signatures.iter().flatten().find(|s| matches!(s, Self::Details(_))) {
            return Some(details.clone());
        }
        let legacy: Vec<Value> =
            calls.iter().filter_map(|call| legacy_detail(call.thought_signature.as_deref())).collect();
        if !legacy.is_empty() {
            return Some(Self::Details(legacy));
        }
        if let Some(opaque) = signatures.iter().flatten().rfind(|s| matches!(s, Self::Opaque { .. })) {
            return Some(opaque.clone());
        }
        let first_with_text = thinking.iter().position(|block| !block.thinking.trim().is_empty())?;
        signatures.into_iter().nth(first_with_text).flatten().filter(|s| matches!(s, Self::Field(_)))
    }
}

fn has_valid_common_fields(detail: &Object) -> bool {
    detail.get("id").is_none_or(|v| v.is_null() || v.as_str().is_some())
        && detail.get("format").is_none_or(|v| v.as_str().is_some())
        && detail.get("index").is_none_or(|v| v.as_f64().is_some())
}

/// `isOpenAIReasoningDetail(detail)`: a well-formed `reasoning_details` entry.
fn is_reasoning_detail(detail: &Value) -> bool {
    let Some(o) = detail.as_object().filter(|o| has_valid_common_fields(o)) else { return false };
    let text = |key: &str| o.get(key).and_then(Value::as_str).is_some();
    match o.get("type").and_then(Value::as_str) {
        Some("reasoning.summary") => text("summary"),
        Some("reasoning.encrypted") => text("data"),
        Some("reasoning.text") => {
            text("text") && o.get("signature").is_none_or(|v| v.is_null() || v.as_str().is_some())
        }
        _ => false,
    }
}

/// `parseOpenAIReasoningDetail(detail)`: a streamed delta, with a signature-only `reasoning.text`
/// given an empty `text`.
pub(super) fn parse_reasoning_detail(detail: &Value) -> Option<Value> {
    if is_reasoning_detail(detail) {
        return Some(detail.clone());
    }
    let o = detail.as_object().filter(|o| has_valid_common_fields(o))?;
    let signature_only = o.get("type").and_then(Value::as_str) == Some("reasoning.text")
        && o.get("text").is_none_or(Value::is_null)
        && o.get("signature").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    signature_only.then(|| {
        let mut normalized = o.clone();
        normalized.insert("text", Value::from(""));
        Value::Object(normalized)
    })
}

/// `decodeLegacyToolCallReasoningDetail(thoughtSignature)`: the encrypted entry older sessions
/// stored on a tool call before details moved to the thinking block.
fn legacy_detail(signature: Option<&str>) -> Option<Value> {
    let parsed = aiden_json::parse(signature.filter(|s| s.starts_with('{'))?).ok()?;
    let filled = |key: &str| parsed.get(key).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let ok = is_reasoning_detail(&parsed)
        && parsed.get("type").and_then(Value::as_str) == Some("reasoning.encrypted")
        && filled("id")
        && filled("data");
    ok.then_some(parsed)
}

/// `appendOpenAIReasoningDetail(details, detail)`: consecutive text and summary deltas of one
/// entry merge; entries with a different `index` and encrypted entries stay discrete.
pub(super) fn append_reasoning_detail(details: &mut Vec<Value>, detail: Value) {
    let kind = detail.get("type").and_then(Value::as_str);
    if let Some(Value::Object(last)) = details.last_mut() {
        let same_index = match (detail.get("index"), last.get("index")) {
            (Some(next), Some(previous)) => next == previous,
            _ => true,
        };
        let merge_field = match kind {
            Some("reasoning.text") => Some("text"),
            Some("reasoning.summary") => Some("summary"),
            _ => None,
        }
        .filter(|_| same_index && last.get("type").and_then(Value::as_str) == kind);
        if let Some(field) = merge_field {
            let add = detail.get(field).and_then(Value::as_str).unwrap_or("");
            let joined = format!("{}{add}", last.get(field).and_then(Value::as_str).unwrap_or(""));
            last.insert(field, Value::from(joined));
            let empty = |v: Option<&Value>| v.and_then(Value::as_str).is_none_or(str::is_empty);
            if field == "text" && !empty(detail.get("signature")) && empty(last.get("signature")) {
                fill(last, &detail, "signature");
            }
            if last.get("id").is_none_or(Value::is_null) {
                fill(last, &detail, "id");
            }
            if empty(last.get("format")) {
                fill(last, &detail, "format");
            }
            if last.get("index").is_none_or(Value::is_null) {
                fill(last, &detail, "index");
            }
            return;
        }
    }
    details.push(detail);
}

fn fill(target: &mut Object, source: &Value, key: &str) {
    if let Some(value) = source.get(key) {
        target.insert(key, value.clone());
    }
}

/// `readOpenRouterNativeFinishReason(choice)`.
pub(super) fn native_finish_reason(choice: &Value) -> Option<String> {
    choice.get("native_finish_reason").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// `applyOpenRouterNativeFinishReason(message, finishReason, nativeReason)`: records a native
/// reason that differs from `finish`. The stop reason itself is unchanged, and the error message
/// keeps its prefix, which retry matching relies on.
pub(super) fn apply_native_finish_reason(message: &mut AssistantMessage, finish: &str, native: &str) {
    if native == finish {
        return;
    }
    message.raw_stop_reason = Some(format!("{finish}.{native}"));
    if message.stop_reason == StopReason::Error
        && let Some(error) = message.error_message.as_mut().filter(|e| !e.is_empty())
    {
        error.push_str(&format!(" (native_finish_reason: {native})"));
    }
}

/// `flagOpenRouterEmptyStop(message, nativeReason)`: OpenRouter reports Gemini's transient
/// `MALFORMED_RESPONSE` as `stop` once reasoning has streamed. With no visible output that is a
/// retryable error, not a silent end of the turn.
pub(super) fn flag_empty_stop(message: &mut AssistantMessage, native: &str) {
    let visible = |block: &Content| match block {
        Content::ToolCall(_) => true,
        Content::Text(text) => !text.text.trim().is_empty(),
        _ => false,
    };
    if message.stop_reason != StopReason::Stop
        || !native.eq_ignore_ascii_case("malformed_response")
        || message.content.iter().any(visible)
    {
        return;
    }
    message.stop_reason = StopReason::Error;
    message.error_message = Some(format!("OpenRouter returned an empty response (native_finish_reason: {native})"));
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    fn thinking(text: &str, signature: &str) -> ThinkingContent {
        ThinkingContent { thinking: text.to_owned(), thinking_signature: Some(signature.to_owned()), redacted: None }
    }

    fn call(signature: &str) -> ToolCall {
        ToolCall {
            id: "t1".to_owned(),
            name: "read_file".to_owned(),
            arguments: Object::new(),
            thought_signature: Some(signature.to_owned()),
            namespace: None,
            arguments_error: None,
        }
    }

    #[test]
    fn replay_prefers_details_then_opaque_then_the_plain_field() {
        let encrypted = r#"{"type":"reasoning.encrypted","id":"rs_1","data":"ENC"}"#;
        let field = thinking("Hm.", "reasoning_content");
        let opaque = thinking("", r#"{"reasoning_opaque":"OPQ"}"#);
        let details = thinking("", &format!("[{encrypted}]"));
        let resolve = |blocks: &[&ThinkingContent], calls: &[&ToolCall]| {
            ReasoningReplay::resolve(blocks, calls).map(|replay| replay.encode())
        };
        assert_eq!(resolve(&[&field, &opaque, &details], &[]), Some(format!("[{encrypted}]")));
        assert_eq!(resolve(&[&field, &opaque], &[]).as_deref(), Some(r#"{"reasoning_opaque":"OPQ"}"#));
        assert_eq!(resolve(&[&field], &[]).as_deref(), Some("reasoning_content"));
        // Sessions from before 1.8 kept the encrypted entry on the tool call.
        assert_eq!(resolve(&[&field, &opaque], &[&call(encrypted)]), Some(format!("[{encrypted}]")));
        // Another protocol's signature is not replayed as a field, and blank text has none.
        for other in [thinking("Hm.", "sig-AAA"), thinking("Hm.", r#"[{"type":"x"}]"#), thinking(" ", "reasoning")] {
            assert_eq!(resolve(&[&other], &[]), None, "{other:?}");
        }
    }

    #[test]
    fn streamed_text_details_merge_and_a_late_signature_is_kept() {
        let mut details = Vec::new();
        for delta in [
            json!({ "type": "reasoning.text", "text": "Add ", "index": 0 }),
            json!({ "type": "reasoning.text", "text": "it.", "index": 0 }),
            json!({ "type": "reasoning.text", "signature": "SIG", "index": 0 }),
            json!({ "type": "reasoning.text", "text": "Next.", "index": 1 }),
        ] {
            append_reasoning_detail(&mut details, parse_reasoning_detail(&delta).unwrap());
        }
        assert_eq!(
            details,
            [
                json!({ "type": "reasoning.text", "text": "Add it.", "index": 0, "signature": "SIG" }),
                json!({ "type": "reasoning.text", "text": "Next.", "index": 1 }),
            ]
        );
        assert_eq!(parse_reasoning_detail(&json!({ "type": "reasoning.text" })), None);
    }
}
