//! What a panel with live command output shows (`renderer/shared/command-output.ts`), and the
//! redaction of that output (`main/shared/command-output-redaction.ts`).
//!
//! The app and the panel are one process, so these types have no JSON form: live output never
//! enters a chat, a journal or Aiden Remote.

mod redaction;

pub use redaction::{
    CommandOutputRedactor, MAX_OPEN_LINE_CHARS, REDACTED, REDACTED_PRIVATE_KEY, redact_command_output_line,
};

/// Maximum UTF-8 bytes retained per command output tail (`MAX_COMMAND_TAIL_BYTES`, 64 KiB).
pub const MAX_COMMAND_TAIL_BYTES: usize = 64 * 1024;

/// Whether `value` is a canonical public tool call id (`^call-[1-9]\d*$`).
pub fn is_valid_command_tool_call_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("call-") else {
        return false;
    };
    let mut bytes = rest.bytes();
    matches!(bytes.next(), Some(b'1'..=b'9')) && bytes.all(|b| b.is_ascii_digit())
}

/// Lifecycle state of one command output panel (`CommandOutputStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutputStatus {
    Live,
    Finished,
    Evicted,
    Unavailable,
}

/// What a frame does to the panel (`CommandOutputFrameKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutputFrameKind {
    Replace,
    Append,
    Finished,
    Evicted,
    /// The command never ran here, so there is nothing to show. Main has no such frame.
    Unavailable,
}

/// One joined piece of news about a command (`CommandOutputFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutputFrame {
    pub stream_id: String,
    pub tool_call_id: String,
    pub kind: CommandOutputFrameKind,
    pub text: String,
    pub truncated: bool,
    pub finished: bool,
}

/// What a panel shows when it opens (`CommandOutputSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutputSnapshot {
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
        CommandOutputFrameKind::Evicted | CommandOutputFrameKind::Unavailable => CommandOutputViewState {
            text: prev.text.clone(),
            truncated: prev.truncated || frame.truncated,
            finished: true,
            status: match frame.kind {
                CommandOutputFrameKind::Evicted => CommandOutputStatus::Evicted,
                _ => CommandOutputStatus::Unavailable,
            },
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn view_state_reducer_applies_snapshots_and_frames_cleanly() {
        let state = initial_command_output_view_state();
        assert_eq!(empty_command_output_label(&state), "Loading output…");
        let snap = CommandOutputSnapshot {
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
