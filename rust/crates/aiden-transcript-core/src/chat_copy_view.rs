//! Pure transcript copy / fork-eligibility view helpers (`renderer/lib/chat-copy-view.ts`).

use std::collections::HashSet;

use aiden_json::{Object, Value};
use aiden_protocol::{ChatMessage, ChatRole};
use aiden_shared::js::{is_js_whitespace, trim};

/// `MAX_VISIBLE_COPY_MESSAGES` (`renderer/shared/chat-copy-contract.ts`).
pub const MAX_VISIBLE_COPY_MESSAGES: usize = 10_000;
/// `MAX_VISIBLE_FORK_CHOICES`.
pub const MAX_VISIBLE_FORK_CHOICES: usize = 100;
/// `MAX_FORK_PREVIEW_CODE_UNITS`.
pub const MAX_FORK_PREVIEW_CODE_UNITS: usize = 256;
/// `MAX_FORK_QUERY_CODE_UNITS`.
pub const MAX_FORK_QUERY_CODE_UNITS: usize = 256;

/// Bounded UTF-16 prefix that never separates a surrogate pair (`boundedUnicodePrefix`).
#[must_use]
pub fn bounded_unicode_prefix(value: &str, max_code_units: usize) -> &str {
    if max_code_units == 0 {
        return "";
    }
    let mut utf16_units = 0usize;
    for (byte_idx, ch) in value.char_indices() {
        if utf16_units >= max_code_units {
            return &value[..byte_idx];
        }
        utf16_units += ch.len_utf16();
    }
    value
}

fn collapse_whitespace(value: &str) -> String {
    let mut out = String::new();
    let mut in_gap = false;
    for ch in value.chars() {
        if is_js_whitespace(ch) {
            in_gap = true;
        } else {
            if in_gap && !out.is_empty() {
                out.push(' ');
            }
            in_gap = false;
            out.push(ch);
        }
    }
    out
}

/// One settled turn offered as a fork point (`ForkTurnChoice`).
#[derive(Debug, Clone, PartialEq)]
pub struct ForkTurnChoice {
    /// The settled assistant reply a plain fork keeps.
    pub id: String,
    /// The prompt that opened this turn; Edit in fork cuts just before it.
    /// Absent when the chat cannot fork before a prompt (Bot chats).
    pub user_message_id: Option<String>,
    pub label: String,
    pub created_at: f64,
    pub turn_number: usize,
}

/// Options for [`fork_turn_eligibility`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForkTurnOptions {
    pub edit_in_fork: bool,
}

impl Default for ForkTurnOptions {
    fn default() -> Self {
        Self { edit_in_fork: true }
    }
}

/// Result of [`fork_turn_eligibility`].
#[derive(Debug, Clone, PartialEq)]
pub struct ForkTurnEligibility {
    pub turns: Vec<ForkTurnChoice>,
    pub clone_blocked: bool,
}

/// Computes eligible fork points up to `MAX_VISIBLE_COPY_MESSAGES` (`forkTurnEligibility`).
#[must_use]
pub fn fork_turn_eligibility(messages: &[ChatMessage], options: ForkTurnOptions) -> ForkTurnEligibility {
    let mut turns: Vec<ForkTurnChoice> = Vec::new();
    let mut latest_user_label: Option<String> = None;
    let mut latest_user_id: Option<String> = None;
    let mut visible_message_count = 0usize;

    for message in messages {
        if !matches!(message.role, ChatRole::User | ChatRole::Assistant) {
            continue;
        }
        visible_message_count += 1;
        if visible_message_count > MAX_VISIBLE_COPY_MESSAGES {
            return ForkTurnEligibility { turns, clone_blocked: true };
        }
        if message.role == ChatRole::User {
            let preview = collapse_whitespace(bounded_unicode_prefix(&message.content, MAX_FORK_PREVIEW_CODE_UNITS));
            latest_user_label = Some(if preview.is_empty() {
                "Attachment-only turn".to_owned()
            } else {
                preview.chars().take(96).collect()
            });
            latest_user_id = Some(message.id.clone());
        } else if let (Some(label), Some(user_id)) = (latest_user_label.as_ref(), latest_user_id.as_ref()) {
            turns.push(ForkTurnChoice {
                id: message.id.clone(),
                user_message_id: options.edit_in_fork.then(|| user_id.clone()),
                label: label.clone(),
                created_at: message.created_at,
                turn_number: turns.len() + 1,
            });
        }
    }

    ForkTurnEligibility { turns, clone_blocked: false }
}

/// Filters eligible fork choices by turn number or substring (`filterForkTurnChoices`).
#[must_use]
pub fn filter_fork_turn_choices(turns: &[ForkTurnChoice], raw_query: &str) -> Vec<ForkTurnChoice> {
    if raw_query.encode_utf16().count() > MAX_FORK_QUERY_CODE_UNITS {
        return Vec::new();
    }
    let query = trim(raw_query).to_lowercase();
    if let Some(exact) = turns.iter().find(|turn| turn.turn_number.to_string() == query) {
        return vec![exact.clone()];
    }
    let matches: Vec<ForkTurnChoice> = if query.is_empty() {
        turns.to_vec()
    } else {
        turns.iter().filter(|turn| turn.label.to_lowercase().contains(&query)).cloned().collect()
    };
    let start = matches.len().saturating_sub(MAX_VISIBLE_FORK_CHOICES);
    matches[start..].to_vec()
}

/// Plain-language provenance for a forked chat; the source may have been deleted (`forkedFromLabel`).
#[must_use]
pub fn forked_from_label(source_title: Option<&str>) -> String {
    let title = source_title.map(trim).unwrap_or("");
    if title.is_empty() {
        "Forked from a deleted chat".to_owned()
    } else {
        format!("Forked from \u{201C}{title}\u{201D}")
    }
}

/// Returns a copy of `chat` with its `forkedFrom` lineage replaced, or removed when `None` (`withForkLineage`).
#[must_use]
pub fn with_fork_lineage(chat: &Object, forked_from: Option<Value>) -> Object {
    let mut next = chat.clone();
    next.remove("forkedFrom");
    if let Some(lineage) = forked_from {
        next.insert("forkedFrom", lineage);
    }
    next
}

/// Settled messages whose fork leaves something in the source to summarize (`forkSummaryRows`).
#[must_use]
pub fn fork_summary_rows(messages: &[ChatMessage]) -> HashSet<String> {
    let mut eligible = HashSet::new();
    let mut earlier_prompt = false;
    for (index, message) in messages.iter().enumerate() {
        if message.role == ChatRole::Assistant && index + 1 < messages.len() {
            eligible.insert(message.id.clone());
        }
        if message.role == ChatRole::User {
            if earlier_prompt {
                eligible.insert(message.id.clone());
            }
            earlier_prompt = true;
        }
    }
    eligible
}
