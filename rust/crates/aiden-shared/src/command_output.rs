//! Live command output view state, bounded UTF-8 tail trimming, wire parsers, and streaming
//! credential redaction (`renderer/shared/command-output.ts`, `main/shared/command-output-redaction.ts`).
//!
//! Redaction always runs before tail buffering or truncation so a secret split across stdout/stderr
//! chunks or spanning a multiline private-key block cannot leak into the activity feed.

use std::sync::LazyLock;

use aiden_json::Value;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::redaction::{RedactOptions, redact_text};

/// Maximum UTF-8 bytes retained per command output tail (`MAX_COMMAND_TAIL_BYTES`, 64 KiB).
pub const MAX_COMMAND_TAIL_BYTES: usize = 64 * 1024;
/// Replacement marker for single-line secrets in command output.
pub const REDACTED: &str = "[REDACTED]";
/// Replacement marker for PEM / PuTTY private-key blocks in command output.
pub const REDACTED_PRIVATE_KEY: &str = "[REDACTED PRIVATE KEY]";

const MAX_OPEN_LINE_BYTES: usize = 8 * 1024;
const MAX_PEM_END_CARRY_BYTES: usize = 128;

/// Whether `value` is a canonical public tool call id (`^call-[1-9]\d*$`).
pub fn is_valid_command_tool_call_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("call-") else {
        return false;
    };
    let mut bytes = rest.bytes();
    matches!(bytes.next(), Some(b'1'..=b'9')) && bytes.all(|b| b.is_ascii_digit())
}

/// Lifecycle state of one command output panel (`CommandOutputStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandOutputStatus {
    Live,
    Finished,
    Evicted,
    Unavailable,
}

impl CommandOutputStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Finished => "finished",
            Self::Evicted => "evicted",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "live" => Some(Self::Live),
            "finished" => Some(Self::Finished),
            "evicted" => Some(Self::Evicted),
            "unavailable" => Some(Self::Unavailable),
            _ => None,
        }
    }
}

/// Wire frame kind delivered to an active subscriber (`CommandOutputFrameKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandOutputFrameKind {
    Replace,
    Append,
    Finished,
    Evicted,
}

impl CommandOutputFrameKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Append => "append",
            Self::Finished => "finished",
            Self::Evicted => "evicted",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "replace" => Some(Self::Replace),
            "append" => Some(Self::Append),
            "finished" => Some(Self::Finished),
            "evicted" => Some(Self::Evicted),
            _ => None,
        }
    }
}

/// One coalesced live command output frame (`CommandOutputFrame`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandOutputFrame {
    pub stream_id: String,
    pub tool_call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    pub kind: CommandOutputFrameKind,
    pub text: String,
    pub truncated: bool,
    pub finished: bool,
}

/// Initial snapshot returned when subscribing to a command (`CommandOutputSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandOutputSnapshot {
    pub stream_id: String,
    pub tool_call_id: String,
    pub status: CommandOutputStatus,
    pub text: String,
    pub truncated: bool,
    pub finished: bool,
}

/// UI state rendered by an expanded `run_command` row (`CommandOutputViewState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutputViewState {
    pub text: String,
    pub truncated: bool,
    pub finished: bool,
    pub status: CommandOutputStatus,
    pub loaded: bool,
}

impl Default for CommandOutputViewState {
    fn default() -> Self {
        initial_command_output_view_state()
    }
}

/// Result of [`trim_command_output_tail`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimmedCommandOutput {
    pub text: String,
    pub bytes: usize,
    pub trimmed: bool,
}

/// Trim a UTF-8 string from the front so its encoded byte length is at most `max_bytes`,
/// advancing to a valid UTF-8 character boundary so multi-byte code points are never split.
pub fn trim_command_output_tail(text: &str, max_bytes: usize) -> TrimmedCommandOutput {
    if text.len() <= max_bytes {
        return TrimmedCommandOutput { text: text.to_owned(), bytes: text.len(), trimmed: false };
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let sliced = &text[start..];
    TrimmedCommandOutput { text: sliced.to_owned(), bytes: sliced.len(), trimmed: true }
}

/// Initial empty state before a snapshot or first frame arrives.
pub fn initial_command_output_view_state() -> CommandOutputViewState {
    CommandOutputViewState {
        text: String::new(),
        truncated: false,
        finished: false,
        status: CommandOutputStatus::Live,
        loaded: false,
    }
}

/// Apply an initial subscribe snapshot; ignored once a frame has already loaded state.
pub fn apply_command_output_snapshot(
    prev: &CommandOutputViewState,
    snapshot: &CommandOutputSnapshot,
    max_bytes: usize,
) -> CommandOutputViewState {
    if prev.loaded {
        return prev.clone();
    }
    let bounded = trim_command_output_tail(&snapshot.text, max_bytes);
    CommandOutputViewState {
        text: bounded.text,
        truncated: snapshot.truncated || bounded.trimmed,
        finished: snapshot.finished,
        status: snapshot.status,
        loaded: true,
    }
}

/// Apply one streamed frame onto `prev`, keeping the tail bounded to `max_bytes`.
pub fn apply_command_output_frame(
    prev: &CommandOutputViewState,
    frame: &CommandOutputFrame,
    max_bytes: usize,
) -> CommandOutputViewState {
    match frame.kind {
        CommandOutputFrameKind::Evicted => CommandOutputViewState {
            text: prev.text.clone(),
            truncated: prev.truncated || frame.truncated,
            finished: true,
            status: CommandOutputStatus::Evicted,
            loaded: true,
        },
        CommandOutputFrameKind::Replace => {
            let bounded = trim_command_output_tail(&frame.text, max_bytes);
            CommandOutputViewState {
                text: bounded.text,
                truncated: frame.truncated || bounded.trimmed,
                finished: frame.finished,
                status: if frame.finished { CommandOutputStatus::Finished } else { CommandOutputStatus::Live },
                loaded: true,
            }
        }
        CommandOutputFrameKind::Append | CommandOutputFrameKind::Finished => {
            let combined =
                if frame.text.is_empty() { prev.text.clone() } else { format!("{}{}", prev.text, frame.text) };
            let bounded = trim_command_output_tail(&combined, max_bytes);
            let finished = frame.kind == CommandOutputFrameKind::Finished || prev.finished || frame.finished;
            CommandOutputViewState {
                text: bounded.text,
                truncated: prev.truncated || frame.truncated || bounded.trimmed,
                finished,
                status: if finished { CommandOutputStatus::Finished } else { CommandOutputStatus::Live },
                loaded: true,
            }
        }
    }
}

/// Placeholder text shown when an expanded `run_command` panel has no output text yet.
pub const fn empty_command_output_label(output: &CommandOutputViewState) -> &'static str {
    if !output.loaded {
        return "Loading output…";
    }
    match output.status {
        CommandOutputStatus::Evicted => "Command output is no longer buffered.",
        CommandOutputStatus::Unavailable => "Output is no longer available.",
        CommandOutputStatus::Finished => "Command finished with no output.",
        CommandOutputStatus::Live => "No output yet.",
    }
}

/// Validate a raw JSON wire payload as a [`CommandOutputFrame`].
pub fn parse_command_output_frame(value: &Value) -> Option<CommandOutputFrame> {
    let record = value.as_object()?;
    let stream_id = record.get("streamId").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let tool_call_id = record.get("toolCallId").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let kind = record.get("kind").and_then(Value::as_str).and_then(CommandOutputFrameKind::parse)?;
    let text = record.get("text").and_then(Value::as_str)?;
    let truncated = record.get("truncated").and_then(Value::as_bool)?;
    let finished = record.get("finished").and_then(Value::as_bool)?;
    let subscription_id = match record.get("subscriptionId") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_str().filter(|s| !s.is_empty())?.to_owned()),
    };
    Some(CommandOutputFrame {
        stream_id: stream_id.to_owned(),
        tool_call_id: tool_call_id.to_owned(),
        subscription_id,
        kind,
        text: text.to_owned(),
        truncated,
        finished,
    })
}

/// Validate a raw JSON wire payload as a [`CommandOutputSnapshot`].
pub fn parse_command_output_snapshot(value: &Value) -> Option<CommandOutputSnapshot> {
    let record = value.as_object()?;
    let stream_id = record.get("streamId").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let tool_call_id = record.get("toolCallId").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let status = record.get("status").and_then(Value::as_str).and_then(CommandOutputStatus::parse)?;
    let text = record.get("text").and_then(Value::as_str)?;
    let truncated = record.get("truncated").and_then(Value::as_bool)?;
    let finished = record.get("finished").and_then(Value::as_bool)?;
    Some(CommandOutputSnapshot {
        stream_id: stream_id.to_owned(),
        tool_call_id: tool_call_id.to_owned(),
        status,
        text: text.to_owned(),
        truncated,
        finished,
    })
}

struct KeyBlockPatterns {
    pem_begin: Regex,
    pem_end: Regex,
    putty_header: Regex,
}

fn key_block_patterns() -> &'static KeyBlockPatterns {
    static PATTERNS: LazyLock<KeyBlockPatterns> = LazyLock::new(|| KeyBlockPatterns {
        pem_begin: Regex::new(r"(?i)-----BEGIN (?:[^-\r\n]+ )?PRIVATE KEY(?: BLOCK)?-----")
            .unwrap_or_else(|_| unreachable!()),
        pem_end: Regex::new(r"(?i)-----END (?:[^-\r\n]+ )?PRIVATE KEY(?: BLOCK)?-----")
            .unwrap_or_else(|_| unreachable!()),
        putty_header: Regex::new(r"(?i)PuTTY-User-Key-File-[123]:").unwrap_or_else(|_| unreachable!()),
    });
    &PATTERNS
}

/// Redact single-line secrets (URL userinfo/query secrets, env/config secret assignments,
/// Bearer/Basic schemes, vendor credential tokens, and registered runtime secrets). Idempotent.
pub fn redact_command_output_line(line: &str) -> String {
    if line.is_empty() {
        return String::new();
    }
    redact_text(
        line,
        &RedactOptions {
            placeholder: REDACTED,
            preserve_auth_scheme: true,
            redact_urls: true,
            include_registered_secrets: true,
            ..RedactOptions::default()
        },
    )
}

/// Incremental update returned by [`CommandOutputRedactor::push`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutputRedactionStep {
    /// Nothing visible to append (for example, suppressed lines inside a private-key block).
    Noop,
    /// Append `text` to the command's redacted buffer.
    Append(String),
    /// Replace the trailing `remove_chars` Unicode scalar values of the redacted buffer with
    /// `text` (used when a secret or PEM marker was split across chunk boundaries).
    RewriteSuffix { remove_chars: usize, text: String },
}

/// Stateful streaming redactor for one command output stream (`CommandOutputRedactor`).
///
/// Tracks multiline PEM and PuTTY private-key blocks and the current incomplete line so secrets
/// or key headers split across arbitrary stdout/stderr chunks are redacted before buffering or
/// truncation.
#[derive(Debug, Default, Clone)]
pub struct CommandOutputRedactor {
    in_private_key_block: bool,
    in_putty_key_block: bool,
    open_line_raw: String,
    open_line_emitted: String,
}

impl CommandOutputRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Redact a complete buffer in one shot.
    pub fn redact_text(text: &str) -> String {
        let mut redactor = Self::new();
        match redactor.push(text) {
            CommandOutputRedactionStep::Noop => String::new(),
            CommandOutputRedactionStep::Append(text) | CommandOutputRedactionStep::RewriteSuffix { text, .. } => text,
        }
    }

    /// Feed one decoded chunk and return the redacted delta to apply to the tail buffer.
    pub fn push(&mut self, chunk: &str) -> CommandOutputRedactionStep {
        if chunk.is_empty() {
            return CommandOutputRedactionStep::Noop;
        }
        let mut remove_chars: Option<usize> = None;
        let mut out = String::new();
        let mut cursor = 0;

        while cursor < chunk.len() {
            if let Some(rel_nl) = chunk[cursor..].find('\n') {
                let end = cursor + rel_nl + 1;
                let segment = &chunk[cursor..end];
                cursor = end;

                let mut raw_line = std::mem::take(&mut self.open_line_raw);
                raw_line.push_str(segment);
                let prev_emitted = std::mem::take(&mut self.open_line_emitted);

                let redacted_line = self.process_line(&raw_line, true);
                if prev_emitted.is_empty() {
                    out.push_str(&redacted_line);
                } else if let Some(rest) = redacted_line.strip_prefix(&prev_emitted) {
                    out.push_str(rest);
                } else {
                    remove_chars = Some(prev_emitted.chars().count());
                    out = redacted_line;
                }
            } else {
                let segment = &chunk[cursor..];
                cursor = chunk.len();
                let prev_emitted = std::mem::take(&mut self.open_line_emitted);
                let mut raw_line = std::mem::take(&mut self.open_line_raw);
                raw_line.push_str(segment);

                if self.in_private_key_block || self.in_putty_key_block {
                    let (emitted, remainder_raw) = self.process_inside_key_block(&raw_line, false);
                    if self.in_private_key_block || self.in_putty_key_block {
                        self.open_line_raw = trim_command_output_tail(&raw_line, MAX_PEM_END_CARRY_BYTES).text;
                        self.open_line_emitted.clear();
                    } else {
                        self.open_line_raw = remainder_raw;
                        self.open_line_emitted = emitted.clone();
                        out.push_str(&emitted);
                    }
                } else {
                    let redacted_partial = self.process_outside_key_block(&raw_line, false);
                    if self.in_private_key_block || self.in_putty_key_block {
                        self.open_line_raw.clear();
                        self.open_line_emitted.clear();
                    } else if raw_line.len() > MAX_OPEN_LINE_BYTES {
                        self.open_line_raw.clear();
                        self.open_line_emitted.clear();
                    } else {
                        self.open_line_raw = raw_line;
                        self.open_line_emitted = redacted_partial.clone();
                    }
                    if prev_emitted.is_empty() {
                        out.push_str(&redacted_partial);
                    } else if let Some(rest) = redacted_partial.strip_prefix(&prev_emitted) {
                        out.push_str(rest);
                    } else {
                        remove_chars = Some(prev_emitted.chars().count());
                        out = redacted_partial;
                    }
                }
            }
        }

        if let Some(count) = remove_chars {
            CommandOutputRedactionStep::RewriteSuffix { remove_chars: count, text: out }
        } else if out.is_empty() {
            CommandOutputRedactionStep::Noop
        } else {
            CommandOutputRedactionStep::Append(out)
        }
    }

    fn process_line(&mut self, line: &str, is_complete_line: bool) -> String {
        if self.in_private_key_block || self.in_putty_key_block {
            self.process_inside_key_block(line, is_complete_line).0
        } else {
            self.process_outside_key_block(line, is_complete_line)
        }
    }

    fn process_inside_key_block(&mut self, line: &str, is_complete_line: bool) -> (String, String) {
        if self.in_private_key_block {
            let Some(end_match) = key_block_patterns().pem_end.find(line) else {
                return (String::new(), String::new());
            };
            self.in_private_key_block = false;
            let after = &line[end_match.end()..];
            if after.is_empty() || after == "\n" || after == "\r\n" {
                return (String::new(), String::new());
            }
            return (self.process_outside_key_block(after, is_complete_line), after.to_owned());
        }
        if self.in_putty_key_block {
            if is_complete_line && (line == "\n" || line == "\r\n") {
                self.in_putty_key_block = false;
                return (line.to_owned(), String::new());
            }
            return (String::new(), String::new());
        }
        (String::new(), String::new())
    }

    fn process_outside_key_block(&mut self, line: &str, is_complete_line: bool) -> String {
        let patterns = key_block_patterns();
        let pem_begin = patterns.pem_begin.find(line);
        let putty_begin = patterns.putty_header.find(line);

        if let Some(pem) = pem_begin
            && putty_begin.is_none_or(|putty| pem.start() <= putty.start())
        {
            let before = redact_command_output_line(&line[..pem.start()]);
            let after_begin = &line[pem.end()..];
            if let Some(same_line_end) = patterns.pem_end.find(after_begin) {
                let after_end = &after_begin[same_line_end.end()..];
                return format!(
                    "{before}{REDACTED_PRIVATE_KEY}{}",
                    self.process_outside_key_block(after_end, is_complete_line)
                );
            }
            self.in_private_key_block = true;
            let suffix = if is_complete_line && line.ends_with('\n') { "\n" } else { "" };
            return format!("{before}{REDACTED_PRIVATE_KEY}{suffix}");
        }

        if let Some(putty) = putty_begin {
            let before = redact_command_output_line(&line[..putty.start()]);
            self.in_putty_key_block = true;
            let suffix = if is_complete_line && line.ends_with('\n') { "\n" } else { "" };
            return format!("{before}{REDACTED_PRIVATE_KEY}{suffix}");
        }

        redact_command_output_line(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_redaction(buf: &mut String, step: CommandOutputRedactionStep) {
        match step {
            CommandOutputRedactionStep::Noop => {}
            CommandOutputRedactionStep::Append(text) => buf.push_str(&text),
            CommandOutputRedactionStep::RewriteSuffix { remove_chars, text } => {
                let keep = buf.chars().count().saturating_sub(remove_chars);
                let byte_end = buf.char_indices().nth(keep).map_or(buf.len(), |(idx, _)| idx);
                buf.truncate(byte_end);
                buf.push_str(&text);
            }
        }
    }

    #[test]
    fn valid_command_tool_call_id_matches_canonical_pattern() {
        assert!(is_valid_command_tool_call_id("call-1"));
        assert!(is_valid_command_tool_call_id("call-42"));
        assert!(!is_valid_command_tool_call_id("call-0"));
        assert!(!is_valid_command_tool_call_id("call-"));
        assert!(!is_valid_command_tool_call_id("tool_1"));
        assert!(!is_valid_command_tool_call_id("call-1a"));
    }

    #[test]
    fn trim_command_output_tail_respects_utf8_boundaries() {
        // Each emoji is 4 UTF-8 bytes; 3 emojis = 12 bytes.
        let s = "🎉🚀🔥";
        let trimmed = trim_command_output_tail(s, 6);
        assert!(trimmed.trimmed);
        assert_eq!(trimmed.text, "🔥");
        assert_eq!(trimmed.bytes, 4);
    }

    #[test]
    fn streaming_redactor_catches_secrets_split_across_chunks() {
        let mut redactor = CommandOutputRedactor::new();
        let mut out = String::new();
        for chunk in ["OPENAI_API_", "KEY=sk-proj-", "supersecret987654\n"] {
            let step = redactor.push(chunk);
            apply_redaction(&mut out, step);
        }
        assert_eq!(out, "OPENAI_API_KEY=[REDACTED]\n");
    }

    #[test]
    fn streaming_redactor_suppresses_multiline_pem_and_putty_blocks() {
        let mut redactor = CommandOutputRedactor::new();
        let mut out = String::new();
        for chunk in [
            "before\n-----BEGIN RSA ",
            "PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\nsecret-key-material\n-----END RSA ",
            "PRIVATE KEY-----\nafter\n",
        ] {
            let step = redactor.push(chunk);
            apply_redaction(&mut out, step);
        }
        assert_eq!(out, "before\n[REDACTED PRIVATE KEY]\nafter\n");

        let mut putty = CommandOutputRedactor::new();
        let mut putty_out = String::new();
        for chunk in [
            "PuTTY-User-Key-File-2: ssh-rsa\n",
            "Private-Lines: 1\n",
            "AAAAsecret\n",
            "\n",
            "done\n",
        ] {
            let step = putty.push(chunk);
            apply_redaction(&mut putty_out, step);
        }
        assert_eq!(putty_out, "[REDACTED PRIVATE KEY]\n\ndone\n");
    }

    #[test]
    fn streaming_redactor_masks_url_and_registered_runtime_secrets() {
        let _guard = crate::redaction::register_secret_values(
            "test-command-output",
            &["my-runtime-live-secret-9999"],
        );
        let line = "curl https://alice:s3cr3t@example.com/api?token=tok123456 && echo my-runtime-live-secret-9999\n";
        let redacted = CommandOutputRedactor::redact_text(line);
        assert!(!redacted.contains("s3cr3t"), "{redacted}");
        assert!(!redacted.contains("tok123456"), "{redacted}");
        assert!(!redacted.contains("my-runtime-live-secret-9999"), "{redacted}");
        assert!(redacted.contains("[REDACTED]"), "{redacted}");
    }

    #[test]
    fn view_state_reducer_applies_snapshots_and_frames_cleanly() {
        let state = initial_command_output_view_state();
        assert_eq!(empty_command_output_label(&state), "Loading output…");
        let snap = CommandOutputSnapshot {
            stream_id: "s-1".into(),
            tool_call_id: "call-1".into(),
            status: CommandOutputStatus::Live,
            text: "line 1\n".into(),
            truncated: false,
            finished: false,
        };
        let state = apply_command_output_snapshot(&state, &snap, MAX_COMMAND_TAIL_BYTES);
        assert_eq!(state.text, "line 1\n");
        assert!(state.loaded);
        let state = apply_command_output_frame(
            &state,
            &CommandOutputFrame {
                stream_id: "s-1".into(),
                tool_call_id: "call-1".into(),
                subscription_id: None,
                kind: CommandOutputFrameKind::Append,
                text: "line 2\n".into(),
                truncated: false,
                finished: true,
            },
            MAX_COMMAND_TAIL_BYTES,
        );
        assert_eq!(state.text, "line 1\nline 2\n");
        assert!(state.finished);
        assert_eq!(state.status, CommandOutputStatus::Finished);

        let evicted = apply_command_output_frame(
            &state,
            &CommandOutputFrame {
                stream_id: "s-1".into(),
                tool_call_id: "call-1".into(),
                subscription_id: None,
                kind: CommandOutputFrameKind::Evicted,
                text: String::new(),
                truncated: false,
                finished: true,
            },
            MAX_COMMAND_TAIL_BYTES,
        );
        assert_eq!(evicted.status, CommandOutputStatus::Evicted);
        assert_eq!(evicted.text, "line 1\nline 2\n");
    }
}
