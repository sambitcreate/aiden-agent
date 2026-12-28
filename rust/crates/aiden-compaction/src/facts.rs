//! The memory-fact exclusion a summary must honour (`chat-frozen-state.ts`): every memory fact
//! line anywhere in the journal, the `<state_update>` blocks with their memory lines removed,
//! and a filter that refuses a summary which restates a fact.
//!
//! A compaction summary is permanent and outlives the facts it could quote, so no fact line in
//! a `<state_update>` reaches the summarizer; the head rebuilt after the compaction states the
//! facts still approved. The retained tail is kept as written and each turn's reading removes
//! what is no longer approved.

use std::sync::Arc;

use aiden_agent_core::{AgentMessage, CustomMessage};
use aiden_agent_runtime::session::{
    CompactionAppend, EntryKind, SessionContext, SessionEntry, SessionError, SessionPort, build_context_entries,
};
use aiden_json::Value;
use async_trait::async_trait;

/// `STATE_UPDATE_CUSTOM_TYPE`.
pub const STATE_UPDATE_CUSTOM_TYPE: &str = "aiden-state-update";

/// `MEMORY_LINE`: `^- \[memory:([^\]]*)\]`.
pub fn is_memory_line(line: &str) -> bool {
    line.strip_prefix("- [memory:").is_some_and(|rest| rest.contains(']'))
}

/// `memoryLines(block)`: the memory fact lines in a block, as the always-on block renders them.
pub fn memory_lines(block: &str) -> Vec<String> {
    block.split('\n').filter(|line| is_memory_line(line)).map(str::to_owned).collect()
}

fn visit_lines(value: &Value, depth: usize, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            for line in memory_lines(text.as_str()) {
                if !out.contains(&line) {
                    out.push(line);
                }
            }
        }
        Value::Array(items) => {
            if depth >= 8 {
                return;
            }
            for item in items {
                visit_lines(item, depth + 1, out);
            }
        }
        Value::Object(map) => {
            if depth >= 8 {
                return;
            }
            for item in map.values() {
                visit_lines(item, depth + 1, out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// `memoryFactLinesInBranch(branch)`: every memory fact line anywhere in a session branch —
/// messages, state updates, tool results, custom entries and earlier summaries.
pub fn memory_fact_lines_in_branch(branch: &[SessionEntry]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in branch {
        if let Ok(value) = aiden_json::to_value(entry) {
            visit_lines(&value, 0, &mut out);
        }
    }
    out
}

/// `isStateUpdate(message)`.
pub fn is_state_update(message: &AgentMessage) -> bool {
    matches!(message, AgentMessage::Custom(CustomMessage { custom_type, .. }) if custom_type == STATE_UPDATE_CUSTOM_TYPE)
}

/// `withoutLines(text, kept)`: every memory line not in `kept`, and an "Added facts:" heading
/// whose fact line went with them.
fn without_lines(text: &str, kept: &[String]) -> String {
    let lines: Vec<&str> =
        text.split('\n').filter(|line| !is_memory_line(line) || kept.iter().any(|fact| fact == line)).collect();
    let mut out = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        if *line == "Added facts:" && !lines.get(index + 1).is_some_and(|next| is_memory_line(next)) {
            continue;
        }
        out.push(*line);
    }
    out.join("\n")
}

fn with_facts_kept(message: &AgentMessage, kept: &[String]) -> AgentMessage {
    let AgentMessage::Custom(custom) = message else { return message.clone() };
    if custom.custom_type != STATE_UPDATE_CUSTOM_TYPE {
        return message.clone();
    }
    let mut next = custom.clone();
    match &custom.content {
        aiden_pi_ai::MessageContent::Text(text) => {
            let filtered = without_lines(text, kept);
            if filtered == *text {
                return message.clone();
            }
            next.content = aiden_pi_ai::MessageContent::Text(filtered);
        }
        aiden_pi_ai::MessageContent::Blocks(blocks) => {
            let mut changed = false;
            let parts = blocks
                .iter()
                .map(|block| match block {
                    aiden_pi_ai::Content::Text(text) => {
                        let filtered = without_lines(&text.text, kept);
                        if filtered == text.text {
                            block.clone()
                        } else {
                            changed = true;
                            aiden_pi_ai::Content::text(filtered)
                        }
                    }
                    other => other.clone(),
                })
                .collect();
            if !changed {
                return message.clone();
            }
            next.content = aiden_pi_ai::MessageContent::Blocks(parts);
        }
    }
    AgentMessage::Custom(next)
}

/// `withoutMemoryFacts(messages)`: every memory fact line taken out of `<state_update>` blocks,
/// for a compaction's summary input.
pub fn without_memory_facts(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    messages.iter().map(|message| with_facts_kept(message, &[])).collect()
}

fn entry_without_facts(entry: &SessionEntry, kept: &[String]) -> SessionEntry {
    match &entry.kind {
        EntryKind::Message { message } => {
            let next = with_facts_kept(message, kept);
            if next == *message {
                return entry.clone();
            }
            let mut entry = entry.clone();
            entry.kind = EntryKind::Message { message: next };
            entry
        }
        EntryKind::Compaction { summary, retained_tail, tokens_before, details, usage, from_hook } => {
            let next: Vec<AgentMessage> = retained_tail.iter().map(|m| with_facts_kept(m, kept)).collect();
            if next == *retained_tail {
                return entry.clone();
            }
            let mut entry = entry.clone();
            entry.kind = EntryKind::Compaction {
                summary: summary.clone(),
                retained_tail: next,
                tokens_before: *tokens_before,
                details: details.clone(),
                usage: usage.clone(),
                from_hook: *from_hook,
            };
            entry
        }
        EntryKind::BranchSummary { .. } | EntryKind::Custom { .. } => entry.clone(),
    }
}

/// `withoutMemoryFactsBranch(branch)`: the branch with `without_memory_facts` applied to every
/// message and retained tail.
pub fn without_memory_facts_branch(branch: &[SessionEntry]) -> Vec<SessionEntry> {
    branch.iter().map(|entry| entry_without_facts(entry, &[])).collect()
}

/// The content text of a custom message.
fn custom_text(custom: &CustomMessage) -> String {
    custom.content.text("\n")
}

/// `withoutStatedMemoryFacts` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptSummary {
    /// The text without the lines that state a fact.
    pub text: String,
    /// A fact still appears across the kept lines.
    pub restated: bool,
}

const XML_ENTITIES: [(&str, char); 5] = [("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\'')];

fn unescaped_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            let mut j = i + 1;
            while j < chars.len() && j - i <= 10 && chars[j] != ';' {
                j += 1;
            }
            if j < chars.len() && chars[j] == ';' {
                let entity: String = chars[i + 1..j].iter().collect();
                let lower = entity.to_ascii_lowercase();
                let replacement = if let Some(hex) = lower.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else if let Some(dec) = lower.strip_prefix('#') {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    XML_ENTITIES.iter().find(|(name, _)| *name == lower).map(|(_, ch)| *ch)
                };
                if let Some(ch) = replacement {
                    out.push(ch);
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `comparable(text)`: XML-unescaped twice, NFKC, lower case, single-spaced and trimmed.
pub fn comparable(text: &str) -> String {
    let twice = unescaped_xml(&unescaped_xml(text));
    let mut out = String::with_capacity(twice.len());
    let mut last_space = false;
    for ch in twice.chars().flat_map(char::to_lowercase) {
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric()
}

/// `factPhrase(line)`: comparable, without the memory marker and the sentence-final punctuation.
pub fn fact_phrase(line: &str) -> String {
    let text = line.strip_prefix("- [memory:").and_then(|rest| rest.split_once(']').map(|(_, tail)| tail));
    let text = text.unwrap_or(line);
    let mut phrase = comparable(text);
    while phrase.chars().last().is_some_and(|ch| matches!(ch, '.' | '!' | '?' | ',' | ';' | ':' | '\u{3002}' | ' ')) {
        phrase.pop();
    }
    phrase
}

/// Whether `phrase` appears in `text` as a whole phrase: not inside a longer word on either side.
fn states_phrase(text: &str, phrase: &str) -> bool {
    if phrase.is_empty() {
        return false;
    }
    let hay: Vec<char> = text.chars().collect();
    let needle: Vec<char> = phrase.chars().collect();
    if needle.len() > hay.len() {
        return false;
    }
    for start in 0..=hay.len() - needle.len() {
        if hay[start..start + needle.len()] != needle {
            continue;
        }
        let before_ok = start == 0 || !is_word_char(hay[start - 1]);
        let after_ok = start + needle.len() == hay.len() || !is_word_char(hay[start + needle.len()]);
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

/// `withoutStatedMemoryFacts(text, facts)`: `text` without a line that could restate a memory
/// fact — every line with a `[memory:` marker, and every line stating one of `facts` as a whole
/// phrase. `restated` is true when a fact still appears across the kept lines.
pub fn without_stated_memory_facts(text: &str, facts: &[String]) -> KeptSummary {
    let mut phrases: Vec<String> = Vec::new();
    for fact in facts {
        let phrase = fact_phrase(fact);
        if !phrase.is_empty() && !phrases.contains(&phrase) {
            phrases.push(phrase);
        }
    }
    let kept: Vec<&str> = text
        .split('\n')
        .filter(|line| {
            let line_lower = unescaped_xml(line).to_lowercase();
            if line_lower.contains("[memory:") {
                return false;
            }
            let comparable_line = comparable(line);
            !phrases.iter().any(|phrase| states_phrase(&comparable_line, phrase))
        })
        .collect();
    let joined = comparable(&kept.join(" "));
    KeptSummary { text: kept.join("\n"), restated: phrases.iter().any(|phrase| states_phrase(&joined, phrase)) }
}

/// The text a custom message carries, used by hosts that journal a state update.
pub fn state_update_text(lines: &[&str]) -> String {
    let mut out = vec![
        "<state_update>".to_owned(),
        "This chat's state changed since the earlier context. These values replace the ones stated before:".to_owned(),
    ];
    out.extend(lines.iter().map(|line| (*line).to_owned()));
    out.push("</state_update>".to_owned());
    out.join("\n")
}

/// A hidden state-update message, as the host journals it after a prompt.
pub fn state_update_message(text: &str, timestamp: f64) -> AgentMessage {
    AgentMessage::Custom(CustomMessage {
        custom_type: STATE_UPDATE_CUSTOM_TYPE.to_owned(),
        content: aiden_pi_ai::MessageContent::Text(text.to_owned()),
        display: false,
        details: None,
        timestamp,
    })
}

/// The text of a custom message (`custom.content`).
pub fn custom_message_text(message: &AgentMessage) -> Option<String> {
    match message {
        AgentMessage::Custom(custom) => Some(custom_text(custom)),
        _ => None,
    }
}

/// `withoutForgottenFactsSession`: wraps a [`SessionPort`] so reads (`branch`, `entries`,
/// `build_context`) project out any memory fact line in `<state_update>` blocks not in
/// `approved_facts`, while writes go straight through to the underlying journal.
pub struct WithoutForgottenFactsSession {
    inner: Arc<dyn SessionPort>,
    kept: Vec<String>,
}

impl WithoutForgottenFactsSession {
    /// Wrap `inner`, keeping only the memory fact lines present in `approved_facts`.
    pub fn new(inner: Arc<dyn SessionPort>, approved_facts: Vec<String>) -> Self {
        Self { inner, kept: approved_facts }
    }

    /// Wrap `inner`, extracting `- [memory:...]` lines from a rendered memory block.
    pub fn from_memory_block(inner: Arc<dyn SessionPort>, memory_block: &str) -> Self {
        Self::new(inner, memory_lines(memory_block))
    }
}

#[async_trait]
impl SessionPort for WithoutForgottenFactsSession {
    fn session_id(&self) -> String {
        self.inner.session_id()
    }

    async fn append_message(&self, message: &AgentMessage) -> Result<String, SessionError> {
        self.inner.append_message(message).await
    }

    async fn append_compaction(&self, compaction: CompactionAppend) -> Result<String, SessionError> {
        self.inner.append_compaction(compaction).await
    }

    async fn append_branch_summary(&self, from_id: &str, summary: &str) -> Result<String, SessionError> {
        self.inner.append_branch_summary(from_id, summary).await
    }
    async fn append_branch_summary_with(
        &self,
        append: aiden_agent_runtime::session::BranchSummaryAppend,
    ) -> Result<String, SessionError> {
        self.inner.append_branch_summary_with(append).await
    }

    async fn append_custom_entry(&self, custom_type: &str, data: Value) -> Result<String, SessionError> {
        self.inner.append_custom_entry(custom_type, data).await
    }

    async fn build_context(&self) -> Result<SessionContext, SessionError> {
        let branch = self.branch().await?;
        Ok(SessionContext { messages: build_context_entries(&branch) })
    }

    async fn branch(&self) -> Result<Vec<SessionEntry>, SessionError> {
        let entries = self.inner.branch().await?;
        Ok(entries.iter().map(|entry| entry_without_facts(entry, &self.kept)).collect())
    }

    async fn entries(&self) -> Result<Vec<SessionEntry>, SessionError> {
        let entries = self.inner.entries().await?;
        Ok(entries.iter().map(|entry| entry_without_facts(entry, &self.kept)).collect())
    }

    async fn leaf_id(&self) -> Result<Option<String>, SessionError> {
        self.inner.leaf_id().await
    }

    async fn move_to(&self, id: Option<&str>) -> Result<(), SessionError> {
        self.inner.move_to(id).await
    }
}
