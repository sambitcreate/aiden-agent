//! Text and reasoning projection (`generation-runtime.ts`): which reasoning a provider may show,
//! the visible text and readable reasoning of a terminal Pi assistant message, and the
//! reconcile that replaces the current turn's streamed text with Pi's canonical projection.
//! Offsets count UTF-16 code units, as the TS strings do.

use aiden_pi_ai::{AssistantMessage, Content};

/// `ProviderDeploymentFields`: where a provider runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Deployment {
    /// A hosted API.
    Hosted,
    /// A model on this machine or network.
    Local,
}

/// `shouldExposeReasoning(provider, showLocalModelReasoning)`: hosted providers always show
/// readable reasoning; a local model's only when the setting is not off.
pub fn should_expose_reasoning(deployment: Deployment, show_local_model_reasoning: Option<bool>) -> bool {
    deployment != Deployment::Local || show_local_model_reasoning != Some(false)
}

/// `terminalAssistantText`: the text blocks joined with "".
pub fn terminal_assistant_text(message: &AssistantMessage) -> String {
    message.content.iter().filter_map(|c| if let Content::Text(t) = c { Some(t.text.as_str()) } else { None }).collect()
}

/// `terminalAssistantReasoning`: readable (non-redacted) thinking blocks joined with a blank line.
pub fn terminal_assistant_reasoning(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|c| match c {
            Content::Thinking(t) if t.redacted != Some(true) => Some(t.thinking.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `assistantTurnTextSeparator`: at least one paragraph break between two turns' prose.
pub fn assistant_turn_text_separator(previous: &str, next: &str) -> String {
    if previous.trim().is_empty() || next.trim().is_empty() {
        return String::new();
    }
    let trailing = previous.chars().rev().take_while(|c| *c == '\n').count();
    let leading = next.chars().take_while(|c| *c == '\n').count();
    "\n".repeat(2usize.saturating_sub(trailing + leading))
}

/// The UTF-16 length of `text`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, end)` in UTF-16 code units (a split surrogate pair keeps its high half out).
pub fn utf16_prefix(text: &str, end: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in text.chars() {
        units += c.len_utf16();
        if units > end {
            break;
        }
        out.push(c);
    }
    out
}

/// Streamed text and reasoning so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Accumulated {
    /// Visible text.
    pub full: String,
    /// Readable reasoning.
    pub reasoning: String,
}

/// Where the current assistant turn started, in UTF-16 units.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnStart {
    /// In `full`.
    pub full: usize,
    /// In `reasoning`.
    pub reasoning: usize,
}

/// `TerminalAssistantProjection`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalProjection {
    /// Visible text.
    pub full: String,
    /// Readable reasoning.
    pub reasoning: String,
    /// Either differs from what streamed.
    pub changed: bool,
}

/// `reconcileTerminalAssistantProjection`: replace only the current turn with Pi's terminal
/// projection, so persistence and the renderer stay exact. A turn that continues a cut-off reply
/// joins the previous text directly.
pub fn reconcile_terminal_assistant_projection(
    accumulated: &Accumulated,
    turn_start: TurnStart,
    message: &AssistantMessage,
    expose_reasoning: bool,
    continues_cut_off_reply: bool,
) -> TerminalProjection {
    let full_prefix = utf16_prefix(&accumulated.full, turn_start.full);
    let terminal_text = terminal_assistant_text(message);
    let separator = if continues_cut_off_reply {
        String::new()
    } else {
        assistant_turn_text_separator(&full_prefix, &terminal_text)
    };
    let full = format!("{full_prefix}{separator}{terminal_text}");
    let terminal_reasoning = if expose_reasoning { terminal_assistant_reasoning(message) } else { String::new() };
    let reasoning_prefix = utf16_prefix(&accumulated.reasoning, turn_start.reasoning);
    let reasoning = if terminal_reasoning.is_empty() {
        reasoning_prefix
    } else {
        let gap = if reasoning_prefix.trim().is_empty() { "" } else { "\n\n" };
        format!("{reasoning_prefix}{gap}{terminal_reasoning}")
    };
    let changed = full != accumulated.full || reasoning != accumulated.reasoning;
    TerminalProjection { full, reasoning, changed }
}
