//! `pi-vcc/history.ts`: the source messages of one branch, made safe for the compiler.

use std::collections::HashSet;
use std::sync::LazyLock;

use aiden_agent_core::{AgentMessage, BranchSummaryMessage};
use aiden_agent_runtime::session::{EntryKind, SessionEntry};
use aiden_json::{Object, Value};
use aiden_pi_ai::{Content, MessageContent, StopReason};
use sha2::{Digest, Sha256};

use super::blocks::{Part, SafeMessage};
use super::text::{Pattern, pattern, replace_all};
use super::{Sanitizer, VccFailureCode};
use crate::engine::Preparation;

const MAX_BRANCH_ENTRIES: usize = 100_000;
const ENCODED_RUN: usize = 1_024;

/// `HistoryArchive`.
#[derive(Debug, Default)]
pub(super) struct Archive {
    /// `(reference, message)` in order.
    pub messages: Vec<(String, AgentMessage)>,
    /// Summaries carried forward as they are.
    pub opaque: Vec<String>,
}

fn fingerprint(message: &AgentMessage) -> [u8; 32] {
    let json = aiden_json::to_value(message).map(|value| aiden_json::to_string(&value)).unwrap_or_default();
    Sha256::digest(json.as_bytes()).into()
}

/// `archiveFromBranch(branch)`: only the caller's active branch.
pub(super) fn archive_of(branch: &[SessionEntry]) -> Result<Archive, VccFailureCode> {
    if branch.len() > MAX_BRANCH_ENTRIES {
        return Err(VccFailureCode::HistoryLimit);
    }
    let mut out = Archive::default();
    let mut known = HashSet::new();
    for entry in branch {
        match &entry.kind {
            EntryKind::Message { message } => {
                known.insert(fingerprint(message));
                out.messages.push((entry.id.clone(), message.clone()));
            }
            EntryKind::Compaction { summary, retained_tail, details, .. } => {
                // Without source messages before it, or written by another engine, the summary
                // cannot be rebuilt from its kept tail: the newest one is carried forward.
                let ours = details.as_ref().and_then(|d| d.get("engine")).and_then(Value::as_str) == Some("vcc");
                if !summary.trim().is_empty() && (out.messages.is_empty() || !ours) {
                    out.opaque = vec![summary.clone()];
                }
                for (index, message) in retained_tail.iter().enumerate() {
                    if known.insert(fingerprint(message)) {
                        out.messages.push((format!("{}:retained:{index}", entry.id), message.clone()));
                    }
                }
            }
            EntryKind::BranchSummary { summary, from_id, .. } if !summary.trim().is_empty() => {
                let message = AgentMessage::BranchSummary(BranchSummaryMessage {
                    summary: summary.clone(),
                    from_id: from_id.clone(),
                    timestamp: entry.timestamp,
                });
                known.insert(fingerprint(&message));
                out.messages.push((entry.id.clone(), message));
            }
            EntryKind::BranchSummary { .. } | EntryKind::Custom { .. } => {}
        }
    }
    Ok(out)
}

/// `sourceForPreparation(branch, preparation)`: the archive before the retained tail. An unknown
/// boundary fails instead of summarizing retained content twice.
pub(super) fn source_of(branch: &[SessionEntry], preparation: &Preparation) -> Result<Archive, VccFailureCode> {
    let mut archive = archive_of(branch)?;
    let tail = &preparation.retained_tail;
    let start = archive.messages.len().checked_sub(tail.len()).ok_or(VccFailureCode::UnsafeBoundary)?;
    if archive.messages[start..].iter().zip(tail).any(|((_, kept), message)| kept != message) {
        return Err(VccFailureCode::UnsafeBoundary);
    }
    archive.messages.truncate(start);
    let stated = archive.messages.iter().filter_map(|(_, message)| match message {
        AgentMessage::CompactionSummary(m) => Some(m.summary.clone()),
        AgentMessage::BranchSummary(m) => Some(m.summary.clone()),
        _ => None,
    });
    archive.opaque.extend(stated);
    Ok(archive)
}

fn is_payload(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-')
}

/// Base64-like runs of at least [`ENCODED_RUN`] characters, replaced.
fn without_encoded_payloads(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(is_payload) {
        out.push_str(&rest[..start]);
        let run = &rest[start..];
        let end = run.find(|c| !is_payload(c)).unwrap_or(run.len());
        let body = run[..end].trim_end_matches('=');
        let padded = end - body.len() <= 2;
        out.push_str(if body.len() >= ENCODED_RUN && padded && !body.contains('=') {
            "[encoded payload omitted]"
        } else {
            &run[..end]
        });
        rest = &run[end..];
    }
    out.push_str(rest);
    out
}

pub(super) fn safe_text(text: &str, sanitize: Sanitizer) -> String {
    static DATA_URL: Pattern = LazyLock::new(|| pattern(r"(?i)data:[^,\s]*;base64,[A-Za-z0-9+/=_-]+"));
    without_encoded_payloads(&replace_all(&DATA_URL, &sanitize(text), "[binary attachment omitted]"))
}

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace(['_', '-'], " ");
    matches!(
        key.as_str(),
        "authorization"
            | "cookie"
            | "password"
            | "secret"
            | "apikey"
            | "api key"
            | "accesstoken"
            | "access token"
            | "refreshtoken"
            | "refresh token"
    )
}

/// `safeValue(value)`.
fn safe_value(value: &Value, depth: usize, sanitize: Sanitizer) -> Value {
    if depth > 12 {
        return Value::from("[nested content omitted]");
    }
    match value {
        Value::String(text) => Value::from(safe_text(text.as_str(), sanitize)),
        Value::Array(items) => Value::Array(items.iter().map(|item| safe_value(item, depth + 1, sanitize)).collect()),
        Value::Object(record) => {
            let kind = record.get("type").and_then(Value::as_str);
            if kind == Some("Buffer") {
                return Value::from("[binary payload omitted]");
            }
            if matches!(kind, Some("image" | "audio")) || record.get("mimeType").is_some_and(|m| m.as_str().is_some()) {
                return Value::from("[binary attachment omitted]");
            }
            let mut out = Object::new();
            for (key, item) in record.iter() {
                let item = if is_secret_key(key) {
                    Value::from("[credential omitted]")
                } else {
                    safe_value(item, depth + 1, sanitize)
                };
                out.insert(key.clone(), item);
            }
            Value::Object(out)
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
    }
}

/// The name the compiler knows a tool by.
fn tool_name(name: &str) -> String {
    if name == "run_command" { "bash" } else { name }.to_owned()
}

fn safe_texts(blocks: &[Content], sanitize: Sanitizer) -> Vec<String> {
    blocks
        .iter()
        .filter_map(|block| match block {
            Content::Text(text) => Some(safe_text(&text.text, sanitize)),
            Content::Image(image) => Some(format!("[image: {}]", image.mime_type)),
            Content::Thinking(_) | Content::ToolCall(_) => None,
        })
        .collect()
}

/// `compilerMessage(message)`: no reasoning, signatures, provider metadata or binary data.
pub(super) fn compiler_message(message: &AgentMessage, sanitize: Sanitizer) -> Option<SafeMessage> {
    match message {
        AgentMessage::User(m) => Some(SafeMessage::User(match &m.content {
            MessageContent::Text(text) => vec![safe_text(text, sanitize)],
            MessageContent::Blocks(blocks) => safe_texts(blocks, sanitize),
        })),
        AgentMessage::Assistant(m) if matches!(m.stop_reason, StopReason::Error | StopReason::Aborted) => None,
        AgentMessage::Assistant(m) => Some(SafeMessage::Assistant(
            m.content
                .iter()
                .filter_map(|block| match block {
                    Content::ToolCall(call) => {
                        // Arguments that are themselves an attachment leave nothing to read.
                        let args = match safe_value(&Value::Object(call.arguments.clone()), 0, sanitize) {
                            Value::Object(args) => args,
                            _ => Object::new(),
                        };
                        Some(Part::ToolCall { name: tool_name(&call.name), args })
                    }
                    other => safe_texts(std::slice::from_ref(other), sanitize).pop().map(Part::Text),
                })
                .collect(),
        )),
        AgentMessage::ToolResult(m) => {
            Some(SafeMessage::ToolResult { name: tool_name(&m.tool_name), text: safe_texts(&m.content, sanitize) })
        }
        _ => None,
    }
}
