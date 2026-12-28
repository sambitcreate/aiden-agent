//! Branch summaries, ported from the frozen legacy harness
//! (`harness/compaction/branch-summarization.js`): `prepareBranchEntries` and
//! `generateBranchSummary` with byte-identical prompts. Aiden uses it for a fork's summary of
//! what its source chat did after the fork point (`fork-summary-service.ts`).
//!
//! The request goes through the same summary transport, serialization, file-operation
//! extraction and response handling as compaction ([`crate::engine`]); a branch summary has no
//! retry policy (pi's `retryAssistantCall` with `retry` undefined returns the first reply).
//!
//! `branch_summary` entries carrying `details: { readFiles, modifiedFiles }` contribute their
//! earlier file lists to [`prepare_branch_entries`], matching pi's branch summarization.

use std::sync::LazyLock;

use aiden_agent_core::{AgentMessage, BranchSummaryMessage, CancelSignal, convert_to_llm};
use aiden_agent_runtime::session::{EntryKind, SessionEntry};
use aiden_core::IdSource;
use aiden_pi_ai::{Model, Usage};
use fancy_regex::Regex;

use crate::engine::{
    FileOps, SummaryPrompt, SummaryRequestContext, SummaryRetryCallbacks, SummaryRetryPolicy,
    compaction_summary_message, compute_file_lists, estimate_tokens, extract_file_ops, format_file_operations,
    serialize_conversation,
};
use crate::prompts::SUMMARIZATION_SYSTEM_PROMPT;
use crate::summary_runtime::SummaryRuntimePort;

/// `BRANCH_SUMMARY_PREAMBLE`.
pub const BRANCH_SUMMARY_PREAMBLE: &str =
    "The user explored a different conversation branch before returning here.\nSummary of that exploration:\n\n";

/// `BRANCH_SUMMARY_PROMPT`.
pub const BRANCH_SUMMARY_PROMPT: &str = r#"Create a structured summary of this conversation branch for context when returning later.

Use this EXACT format:

## Goal
[What was the user trying to accomplish in this branch?]

## Constraints & Preferences
- [Any constraints, preferences, or requirements mentioned]
- [Or "(none)" if none were mentioned]

## Progress
### Done
- [x] [Completed tasks/changes]

### In Progress
- [ ] [Work that was started but not finished]

### Blocked
- [Issues preventing progress, if any]

## Key Decisions
- **[Decision]**: [Brief rationale]

## Next Steps
1. [What should happen next to continue this work]

Keep each section concise. Preserve exact file paths, function names, and error messages."#;

/// `generateBranchSummary`'s default `reserveTokens`.
pub const DEFAULT_BRANCH_RESERVE_TOKENS: f64 = 16_384.0;

/// The output cap of a branch summary request (`createSummaryRequestOptions({ maxTokens: 2048 })`).
pub const BRANCH_SUMMARY_MAX_TOKENS: f64 = 2_048.0;

/// What `prepareBranchEntries` returns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BranchPreparation {
    /// The messages to summarize, oldest first.
    pub messages: Vec<AgentMessage>,
    /// File operations in their tool calls.
    pub file_ops: FileOps,
    /// Their estimated tokens.
    pub total_tokens: f64,
}

/// `getMessageFromEntry`: tool results and custom entries never reach a branch summary.
fn branch_message(entry: &SessionEntry) -> Option<AgentMessage> {
    match &entry.kind {
        EntryKind::Message { message: AgentMessage::ToolResult(_) } => None,
        EntryKind::Message { message } => Some(message.clone()),
        EntryKind::BranchSummary { summary, from_id, .. } => Some(AgentMessage::BranchSummary(BranchSummaryMessage {
            summary: summary.clone(),
            from_id: from_id.clone(),
            timestamp: entry.timestamp,
        })),
        EntryKind::Compaction { summary, tokens_before, .. } => {
            Some(compaction_summary_message(summary, *tokens_before, entry.timestamp))
        }
        EntryKind::Custom { .. } => None,
    }
}

/// `prepareBranchEntries(entries, tokenBudget)`: the newest messages that fit `token_budget`
/// (0 = no budget), with the file operations of every non-hook branch summary in `entries`
/// (collected in a first pass regardless of budget) plus every message kept in the budget loop.
pub fn prepare_branch_entries(entries: &[SessionEntry], token_budget: f64) -> BranchPreparation {
    let mut messages = Vec::new();
    let mut file_ops = FileOps::default();
    let mut total_tokens = 0.0;
    // First pass (`branch-summarization.ts`): collect structured file lists from all non-hook
    // `branch_summary` entries across the entire branch, independent of the token budget and
    // excluding `compaction` entries.
    for entry in entries {
        if let EntryKind::BranchSummary { details: Some(details), from_hook: false, .. } = &entry.kind {
            if let Some(read) = details.get("readFiles").and_then(aiden_json::Value::as_array) {
                for path in read.iter().filter_map(aiden_json::Value::as_str) {
                    file_ops.read.insert(path.to_owned());
                }
            }
            if let Some(modified) = details.get("modifiedFiles").and_then(aiden_json::Value::as_array) {
                for path in modified.iter().filter_map(aiden_json::Value::as_str) {
                    file_ops.edited.insert(path.to_owned());
                }
            }
        }
    }
    for entry in entries.iter().rev() {
        let Some(message) = branch_message(entry) else { continue };
        extract_file_ops(&message, &mut file_ops);
        let tokens = estimate_tokens(&message);
        if token_budget > 0.0 && total_tokens + tokens > token_budget {
            if matches!(entry.kind, EntryKind::Compaction { .. } | EntryKind::BranchSummary { .. })
                && total_tokens < token_budget * 0.9
            {
                messages.push(message);
                total_tokens += tokens;
            }
            break;
        }
        messages.push(message);
        total_tokens += tokens;
    }
    messages.reverse();
    BranchPreparation { messages, file_ops, total_tokens }
}

/// `generateBranchSummary` options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BranchSummaryOptions<'a> {
    /// `customInstructions`: the person's focus.
    pub custom_instructions: Option<&'a str>,
    /// `replaceInstructions`: use the custom instructions instead of the prompt.
    pub replace_instructions: bool,
    /// `reserveTokens`.
    pub reserve_tokens: f64,
}

impl Default for BranchSummaryOptions<'_> {
    fn default() -> Self {
        Self { custom_instructions: None, replace_instructions: false, reserve_tokens: DEFAULT_BRANCH_RESERVE_TOKENS }
    }
}

/// A finished branch summary.
#[derive(Debug, Clone, PartialEq)]
pub struct BranchSummaryResult {
    /// The preamble, the model's text and the file sections.
    pub summary: String,
    /// The request's usage (`None` when nothing was sent).
    pub usage: Option<Usage>,
    /// `readFiles`.
    pub read_files: Vec<String>,
    /// `modifiedFiles`.
    pub modified_files: Vec<String>,
}

/// `BranchSummaryError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct BranchSummaryError {
    /// `aborted` or `summarization_failed` (a transient provider error keeps compaction's code).
    pub code: &'static str,
    /// The message (`Branch summary failed: …`).
    pub message: String,
}

/// The transport and identity a branch summary request uses.
pub struct BranchSummaryRequest<'a> {
    /// The summary transport (accounting included).
    pub runtime: &'a dyn SummaryRuntimePort,
    /// Request ids.
    pub ids: &'a dyn IdSource,
    /// Cancellation.
    pub signal: &'a CancelSignal,
    /// Request timestamp.
    pub now: f64,
}

/// `generateBranchSummaryWithRequest`'s prompt for prepared messages.
pub fn branch_summary_prompt(messages: &[AgentMessage], options: &BranchSummaryOptions<'_>) -> SummaryPrompt {
    let conversation = serialize_conversation(&convert_to_llm(messages));
    let custom = options.custom_instructions.filter(|text| !text.is_empty());
    let instructions = match custom {
        Some(custom) if options.replace_instructions => custom.to_owned(),
        Some(custom) => format!("{BRANCH_SUMMARY_PROMPT}\n\nAdditional focus: {custom}"),
        None => BRANCH_SUMMARY_PROMPT.to_owned(),
    };
    SummaryPrompt {
        system_prompt: SUMMARIZATION_SYSTEM_PROMPT,
        text: format!("<conversation>\n{conversation}\n</conversation>\n\n{instructions}"),
        max_tokens: BRANCH_SUMMARY_MAX_TOKENS,
    }
}

/// `generateBranchSummary(entries, { model, customInstructions, … })`.
pub async fn generate_branch_summary(
    entries: &[SessionEntry],
    model: &Model,
    options: BranchSummaryOptions<'_>,
    request: BranchSummaryRequest<'_>,
) -> Result<BranchSummaryResult, BranchSummaryError> {
    let context_window = if model.context_window > 0.0 { model.context_window } else { 128_000.0 };
    let preparation = prepare_branch_entries(entries, context_window - options.reserve_tokens);
    if preparation.messages.is_empty() {
        return Ok(BranchSummaryResult {
            summary: "No content to summarize".to_owned(),
            usage: None,
            read_files: Vec::new(),
            modified_files: Vec::new(),
        });
    }
    let prompt = branch_summary_prompt(&preparation.messages, &options);
    let retry = SummaryRetryPolicy { enabled: false, max_retries: 0, base_delay_ms: 0.0 };
    let callbacks = SummaryRetryCallbacks::default();
    let context = SummaryRequestContext {
        runtime: request.runtime,
        ids: request.ids,
        retry: &retry,
        callbacks: &callbacks,
        model,
        custom_instructions: None,
        thinking_level: None,
        signal: request.signal,
        now: request.now,
        local_compiler: None,
    };
    let (text, usage) = crate::engine::request(&context, prompt, "Branch summary")
        .await
        .map_err(|error| BranchSummaryError { code: error.code, message: error.message })?;
    let (read_files, modified_files) = compute_file_lists(&preparation.file_ops);
    let mut summary = format!("{BRANCH_SUMMARY_PREAMBLE}{text}");
    summary.push_str(&format_file_operations(&read_files, &modified_files));
    Ok(BranchSummaryResult { summary, usage: Some(usage), read_files, modified_files })
}

static FILE_SECTIONS: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used, reason = "a constant pattern")]
    Regex::new(r"(?:\n\n<(read-files|modified-files)>\n[\s\S]*?\n</\1>)+$").expect("file sections pattern")
});

/// The model's own text of a branch summary: pi frames it as a detour (the preamble) and
/// appends its file lists; a fork's card and context say what it really is
/// (`PI_BRANCH_PREAMBLE` / `PI_FILE_SECTIONS` in `fork-summary-service.ts`), trimmed.
pub fn branch_summary_text(summary: &str) -> String {
    let body = summary.strip_prefix(BRANCH_SUMMARY_PREAMBLE).unwrap_or(summary);
    let body = match FILE_SECTIONS.find(body) {
        Ok(Some(found)) => format!("{}{}", &body[..found.start()], &body[found.end()..]),
        _ => body.to_owned(),
    };
    js_trim(&body).to_owned()
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '\u{feff}' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fork_card_text_drops_pi_framing_and_file_sections() {
        let framed = format!(
            "{BRANCH_SUMMARY_PREAMBLE}Did things.\n\n<read-files>\na.md\n</read-files>\n\n<modified-files>\nb.md\n</modified-files>"
        );
        assert_eq!(branch_summary_text(&framed), "Did things.");
        assert_eq!(branch_summary_text("  plain  "), "plain");
        // A section in the middle of the text is the model's own and stays.
        let middle = "A\n\n<read-files>\nx\n</read-files>\n\nB";
        assert_eq!(branch_summary_text(middle), middle);
    }

    #[test]
    fn prepare_branch_entries_carries_file_lists_from_earlier_branch_summaries_across_budget_and_ignores_compaction_and_hooks()
     {
        let entries = vec![
            SessionEntry {
                id: "aiden-fork-summary-old".to_owned(),
                parent_id: None,
                timestamp: 1.0,
                kind: EntryKind::BranchSummary {
                    summary: "Older fork outside budget".to_owned(),
                    from_id: String::new(),
                    details: Some(aiden_json::json!({
                        "readFiles": ["src/older_read.rs", ""],
                        "modifiedFiles": ["src/older_mod.rs"],
                    })),
                    from_hook: false,
                },
            },
            SessionEntry {
                id: "hook-summary".to_owned(),
                parent_id: Some("aiden-fork-summary-old".to_owned()),
                timestamp: 2.0,
                kind: EntryKind::BranchSummary {
                    summary: "Hook summary".to_owned(),
                    from_id: String::new(),
                    details: Some(aiden_json::json!({
                        "readFiles": ["src/hook_ignored.rs"],
                        "modifiedFiles": ["src/hook_mod_ignored.rs"],
                    })),
                    from_hook: true,
                },
            },
            SessionEntry {
                id: "compaction-1".to_owned(),
                parent_id: Some("hook-summary".to_owned()),
                timestamp: 3.0,
                kind: EntryKind::Compaction {
                    summary: "Compacted".to_owned(),
                    retained_tail: Vec::new(),
                    tokens_before: 100.0,
                    details: Some(aiden_json::json!({
                        "readFiles": ["src/compaction_ignored.rs"],
                        "modifiedFiles": ["src/compaction_mod_ignored.rs"],
                    })),
                    usage: None,
                    from_hook: false,
                },
            },
            SessionEntry {
                id: "msg-large".to_owned(),
                parent_id: Some("compaction-1".to_owned()),
                timestamp: 4.0,
                kind: EntryKind::Message { message: AgentMessage::user_text("x".repeat(400), 4.0) },
            },
            SessionEntry {
                id: "msg-newest".to_owned(),
                parent_id: Some("msg-large".to_owned()),
                timestamp: 5.0,
                kind: EntryKind::Message { message: AgentMessage::user_text("hi", 5.0) },
            },
        ];
        // Tight budget keeps only msg-newest (breaks on msg-large before reaching older summary).
        let prep = prepare_branch_entries(&entries, 20.0);
        assert_eq!(prep.messages.len(), 1, "budget should cut off before the older branch summary");
        let (read, modified) = compute_file_lists(&prep.file_ops);
        assert_eq!(read, vec![String::new(), "src/older_read.rs".to_owned()]);
        assert_eq!(modified, vec!["src/older_mod.rs".to_owned()]);
        assert!(!read.iter().any(|p| p.contains("compaction") || p.contains("hook")));
        assert!(!modified.iter().any(|p| p.contains("compaction") || p.contains("hook")));
    }
}
