//! Attended tool-loop guard (`main/services/assistant/tool-loop-guard.ts`).
//!
//! Converts repeated, refused or cancelled attended tool failures into one final text-only
//! recovery turn, and ends the run if the model still calls tools afterwards. Only digests of
//! validated arguments are retained; arguments and provider error text are never stored.

use std::collections::HashMap;

use aiden_agent_core::{AgentContext, AgentMessage, AgentToolResultMessage, CompletedTurn, TurnAction};
use aiden_json::Value;
use sha2::{Digest as _, Sha256};

/// `MAX_CONSECUTIVE_ATTENDED_TOOL_ERROR_TURNS`.
pub const MAX_CONSECUTIVE_ATTENDED_TOOL_ERROR_TURNS: u32 = 2;
/// `MAX_ATTENDED_TOOL_FAILURES`.
pub const MAX_ATTENDED_TOOL_FAILURES: u32 = 8;
/// `ATTENDED_TOOL_FAILURE_RECOVERY_REPLY`.
pub const ATTENDED_TOOL_FAILURE_RECOVERY_REPLY: &str =
    "I couldn't complete that action. Review the requested details and permissions before trying again.";

/// `attendedToolRecoveryMessage()`.
pub fn attended_tool_recovery_message() -> String {
    format!(
        "[Aiden host guard] Tool recovery reached its failure or permission limit. Do not call or imitate any tool again in this response. Reply with exactly this text and nothing else: \"{ATTENDED_TOOL_FAILURE_RECOVERY_REPLY}\""
    )
}

/// `AttendedToolErrorState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttendedToolErrorState {
    /// Failure category/name/digest keys and their counts.
    pub failures: HashMap<String, u32>,
    /// Every failed result seen.
    pub total_failures: u32,
    /// A terminal failure or limit was reached.
    pub should_stop: bool,
}

/// One assistant tool call as the guard sees it (`{id, name, arguments}`).
#[derive(Debug, Clone, PartialEq)]
pub struct AttendedToolCall {
    /// Tool call id.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Raw provider arguments.
    pub arguments: Value,
    /// Digest recorded at Pi's validated-argument boundary.
    pub executed_digest: Option<Option<String>>,
}

impl AttendedToolCall {
    /// A call without a recorded validated-argument digest.
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self { id: id.into(), name: name.into(), arguments, executed_digest: None }
    }
}

/// `recordAttendedToolArguments`: store the digest of the validated arguments for `call`.
pub fn record_attended_tool_arguments(call: &mut AttendedToolCall, arguments: &Value) {
    call.executed_digest = Some(argument_digest(arguments));
}

fn bounded_json(value: &Value, nodes: &mut usize, depth: usize) -> Option<Value> {
    if depth > 24 || *nodes > 2048 {
        return None;
    }
    *nodes += 1;
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Some(value.clone()),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(bounded_json(item, nodes, depth + 1)?);
            }
            Some(Value::Array(out))
        }
        Value::Object(object) => {
            let mut out = aiden_json::Object::new();
            for (key, item) in object.iter() {
                out.insert(key.as_str(), bounded_json(item, nodes, depth + 1)?);
            }
            Some(Value::Object(out))
        }
    }
}

fn canonical(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        Value::Object(object) => {
            let mut keys: Vec<&str> = object.keys().map(|key| key.as_str()).collect();
            keys.sort_unstable();
            format!(
                "{{{}}}",
                keys.iter()
                    .map(|key| {
                        let item = object.get(key).unwrap_or(&Value::Null);
                        format!("{}:{}", aiden_json::to_string(&Value::from(*key)), canonical(item))
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        other => aiden_json::to_string(other),
    }
}

/// `argumentDigest(value)`: SHA-256 of the bounded canonical JSON, or `None` when oversized.
pub fn argument_digest(value: &Value) -> Option<String> {
    let bounded = bounded_json(value, &mut 0, 0)?;
    let text = canonical(&bounded);
    if text.len() > 16 * 1024 {
        return None;
    }
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Some(out)
}

fn sha256_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn result_text(result: &AgentToolResultMessage) -> String {
    let joined: String = result
        .content
        .iter()
        .filter_map(|part| match part {
            aiden_pi_ai::Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    // `.slice(0, 4096)` counts UTF-16 code units.
    let mut units = 0;
    joined
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 4096
        })
        .collect()
}

fn is_terminal_failure(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("user denied this action")
        || lower.contains("user declined this automation")
        || lower.contains("action was cancelled before approval")
        || lower.contains("operation aborted")
    {
        return true;
    }
    // `/authority.*revoked|approval.*cancelled/iu`: `.` stops at line terminators, so both words
    // sit on one line, in this order.
    lower
        .split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .any(|line| ordered_on_line(line, "authority", "revoked") || ordered_on_line(line, "approval", "cancelled"))
}

fn ordered_on_line(line: &str, first: &str, then: &str) -> bool {
    line.find(first).is_some_and(|start| line[start + first.len()..].contains(then))
}

fn is_invalid_failure(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("invalid") || lower.contains("validation") || lower.contains("malformed")
}

/// `advanceAttendedToolErrorState`: fold this turn's failed tool results into the run state.
pub fn advance_attended_tool_error_state(
    current: Option<&AttendedToolErrorState>,
    tool_results: &[AgentToolResultMessage],
    calls: &[AttendedToolCall],
) -> AttendedToolErrorState {
    if current.is_some_and(|state| state.should_stop) {
        return current.cloned().unwrap_or_default();
    }
    let mut failures = current.map(|state| state.failures.clone()).unwrap_or_default();
    let mut total_failures = current.map_or(0, |state| state.total_failures);
    let mut should_stop = current.is_some_and(|state| state.should_stop);
    for result in tool_results {
        if !result.is_error {
            continue;
        }
        total_failures += 1;
        let call = calls.iter().find(|call| call.id == result.tool_call_id);
        let text = result_text(result);
        // Closed categories only. Denial is terminal even if a provider changes arguments.
        let terminal = is_terminal_failure(&text);
        let category = if terminal {
            "denied"
        } else if is_invalid_failure(&text) {
            "invalid"
        } else {
            "failed"
        };
        let digest = match call {
            Some(call) => match &call.executed_digest {
                Some(digest) => digest.clone(),
                None => argument_digest(&call.arguments),
            },
            None => Some("unknown".to_owned()),
        };
        if terminal || total_failures >= MAX_ATTENDED_TOOL_FAILURES {
            should_stop = true;
        }
        // Oversized/unfingerprintable inputs count toward the total, never as an identical call.
        let Some(digest) = digest else {
            if should_stop {
                break;
            }
            continue;
        };
        let name = if !result.tool_name.is_empty() {
            result.tool_name.as_str()
        } else {
            call.map_or("unknown", |call| call.name.as_str())
        };
        let key = sha256_hex(&format!("{name}\0{category}\0{digest}"));
        let count = failures.get(&key).copied().unwrap_or(0) + 1;
        failures.insert(key, count);
        if terminal
            || count >= MAX_CONSECUTIVE_ATTENDED_TOOL_ERROR_TURNS
            || total_failures >= MAX_ATTENDED_TOOL_FAILURES
        {
            should_stop = true;
        }
        if should_stop {
            break;
        }
    }
    AttendedToolErrorState { failures, total_failures, should_stop }
}

/// `recoverAttendedToolErrorContext`: one final text-only turn with every tool removed.
pub fn recover_attended_tool_error_context(context: &AgentContext, timestamp: f64) -> AgentContext {
    let mut messages = context.messages.clone();
    messages.push(AgentMessage::user_text(attended_tool_recovery_message(), timestamp));
    AgentContext { messages, tools: Vec::new() }
}

/// `endRunAfterIgnoredToolRecovery`: end the run when the model calls tools after recovery.
pub fn end_run_after_ignored_tool_recovery(
    recovery_requested: impl Fn() -> bool + Send + Sync,
) -> impl Fn(&CompletedTurn) -> Option<TurnAction> + Send + Sync {
    move |turn: &CompletedTurn| (recovery_requested() && !turn.tool_results.is_empty()).then_some(TurnAction::End)
}
