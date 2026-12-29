//! Production Bot compaction runner wired to real [`DurableConversation`] and
//! `aiden_bots::memory::compaction` (`main/services/bot-memory/compaction.ts`).

use std::sync::Arc;

use aiden_bots::memory::compaction::{
    BotCompaction, BotCompactionOffer, BotCompactionSteering, CompactionContext, pi_summarization_system_prompt,
    serialize_for_summary,
};
use aiden_bots::memory::service::BotMemoryRuntime;
use aiden_bots::memory::store::LoadedBotMemory;
use aiden_bots::memory::transcript::{
    CancelSignal, ContentPart, EntryData, EntryRecord as MemoryEntryRecord, MemoryConversation, MemoryReviewModel,
    Message, MessageContent, MessageRole, ModelRequest, StopReason, SubmissionRecord as MemorySubmissionRecord,
};
use aiden_bots::memory::types::{BOT_MEMORY_REVIEW_ENTRY_KIND, BotMemoryReviewEntryData};
use serde_json::{Value, json};

use crate::durable_harness::{DurableConversation, DurableRegistry, EntryRecord as DurableEntryRecord, EntryScanOrder};

/// Default context window size matching Pi Durable's 200k-token budget.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 200_000;

/// Compaction threshold & retention settings for a [`DurableConversation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurableCompactionSettings {
    pub enabled: bool,
    pub reserve_tokens: usize,
    pub keep_recent_tokens: usize,
    pub context_window: usize,
}

impl Default for DurableCompactionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            reserve_tokens: 16_384,
            keep_recent_tokens: 20_000,
            context_window: DEFAULT_CONTEXT_WINDOW_TOKENS,
        }
    }
}

/// Convert a [`DurableEntryRecord`] from SQLite storage into a [`MemoryEntryRecord`].
pub fn durable_to_memory_entry(entry: &DurableEntryRecord) -> MemoryEntryRecord {
    let data = entry.data.as_ref().map(|v| parse_entry_data(&entry.kind, v));
    let messages: Vec<Message> = entry.model.iter().filter_map(value_to_memory_message).collect();
    MemoryEntryRecord::new(entry.id.to_string(), entry.kind.clone(), data, messages)
}

fn parse_entry_data(kind: &str, value: &Value) -> EntryData {
    match kind {
        "aiden.bot-notice" => {
            if let Some(notice) = value.get("notice").and_then(Value::as_str) {
                return EntryData::Notice {
                    notice: notice.to_owned(),
                    label: value.get("label").and_then(Value::as_str).map(str::to_owned),
                    request_id: value.get("requestId").and_then(Value::as_str).map(str::to_owned),
                };
            }
            EntryData::Json(value.clone())
        }
        "aiden.peer-input" => EntryData::PeerInput {
            peer_request_id: value.get("peerRequestId").and_then(Value::as_str).map(str::to_owned),
        },
        "aiden.bot-message-input" => EntryData::BotMessageInput,
        k if k == BOT_MEMORY_REVIEW_ENTRY_KIND => serde_json::from_value::<BotMemoryReviewEntryData>(value.clone())
            .map(EntryData::Review)
            .unwrap_or_else(|_| EntryData::Json(value.clone())),
        _ => EntryData::Json(value.clone()),
    }
}

fn entry_data_to_value(data: &EntryData) -> Option<Value> {
    match data {
        EntryData::None => None,
        EntryData::Notice { notice, label, request_id } => {
            let mut map = serde_json::Map::new();
            map.insert("notice".to_owned(), Value::String(notice.clone()));
            if let Some(l) = label {
                map.insert("label".to_owned(), Value::String(l.clone()));
            }
            if let Some(r) = request_id {
                map.insert("requestId".to_owned(), Value::String(r.clone()));
            }
            Some(Value::Object(map))
        }
        EntryData::PeerInput { peer_request_id } => {
            let mut map = serde_json::Map::new();
            if let Some(r) = peer_request_id {
                map.insert("peerRequestId".to_owned(), Value::String(r.clone()));
            }
            Some(Value::Object(map))
        }
        EntryData::BotMessageInput => Some(json!({})),
        EntryData::Review(review) => serde_json::to_value(review).ok(),
        EntryData::Json(v) => Some(v.clone()),
    }
}

fn value_to_memory_message(value: &Value) -> Option<Message> {
    let role = match value.get("role").and_then(Value::as_str)? {
        "user" => MessageRole::User,
        "assistant" => MessageRole::Assistant,
        "toolResult" => MessageRole::ToolResult,
        "system" => MessageRole::System,
        _ => return None,
    };
    let content = match value.get("content") {
        Some(Value::String(s)) => MessageContent::Text(s.clone()),
        Some(Value::Array(items)) => {
            let mut parts = Vec::new();
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            parts.push(ContentPart::Text { text: t.to_owned() });
                        }
                    }
                    Some("thinking") => {
                        if let Some(t) = item.get("thinking").and_then(Value::as_str) {
                            parts.push(ContentPart::Thinking { thinking: t.to_owned() });
                        }
                    }
                    Some("toolCall") => {
                        let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                        let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                        let arguments = item.get("arguments").cloned().unwrap_or_else(|| json!({}));
                        parts.push(ContentPart::ToolCall { id, name, arguments });
                    }
                    _ => {}
                }
            }
            if parts.len() == 1 && role == MessageRole::User {
                if let ContentPart::Text { text } = &parts[0] {
                    MessageContent::Text(text.clone())
                } else {
                    MessageContent::Parts(parts)
                }
            } else {
                MessageContent::Parts(parts)
            }
        }
        _ => MessageContent::Text(String::new()),
    };
    let stop_reason = value.get("stopReason").and_then(Value::as_str).map(|s| match s {
        "toolUse" => StopReason::ToolUse,
        "error" => StopReason::Error,
        "aborted" => StopReason::Aborted,
        _ => StopReason::Stop,
    });
    Some(Message {
        role,
        content,
        timestamp: value.get("timestamp").and_then(Value::as_i64),
        tool_call_id: value.get("toolCallId").and_then(Value::as_str).map(str::to_owned),
        tool_name: value.get("toolName").and_then(Value::as_str).map(str::to_owned),
        is_error: value.get("isError").and_then(Value::as_bool).unwrap_or(false),
        stop_reason,
        error_message: value.get("errorMessage").and_then(Value::as_str).map(str::to_owned),
        usage_tokens: None,
        output_tokens: None,
    })
}

fn memory_message_to_value(message: &Message) -> Value {
    let role = match message.role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::ToolResult => "toolResult",
        MessageRole::System => "system",
    };
    let content = match &message.content {
        MessageContent::Text(t) => json!([{ "type": "text", "text": t }]),
        MessageContent::Parts(parts) => Value::Array(
            parts
                .iter()
                .map(|p| match p {
                    ContentPart::Text { text } => json!({ "type": "text", "text": text }),
                    ContentPart::Thinking { thinking } => json!({ "type": "thinking", "thinking": thinking }),
                    ContentPart::ToolCall { id, name, arguments } => {
                        json!({ "type": "toolCall", "id": id, "name": name, "arguments": arguments })
                    }
                })
                .collect(),
        ),
    };
    let mut obj = serde_json::Map::new();
    obj.insert("role".to_owned(), Value::String(role.to_owned()));
    obj.insert("content".to_owned(), content);
    if let Some(ts) = message.timestamp {
        obj.insert("timestamp".to_owned(), json!(ts));
    }
    if let Some(ref id) = message.tool_call_id {
        obj.insert("toolCallId".to_owned(), json!(id));
    }
    if let Some(ref name) = message.tool_name {
        obj.insert("toolName".to_owned(), json!(name));
    }
    if message.is_error {
        obj.insert("isError".to_owned(), json!(true));
    }
    if let Some(sr) = message.stop_reason {
        let s = match sr {
            StopReason::Stop => "stop",
            StopReason::ToolUse => "toolUse",
            StopReason::Error => "error",
            StopReason::Aborted => "aborted",
            StopReason::Length => "length",
            StopReason::Deferred => "deferred",
        };
        obj.insert("stopReason".to_owned(), json!(s));
    }
    Value::Object(obj)
}

/// Production [`MemoryConversation`] adapter backed by a real SQLite [`DurableConversation`].
#[derive(Clone)]
pub struct DurableMemoryConversation(pub DurableConversation);

impl MemoryConversation for DurableMemoryConversation {
    fn entries(&self) -> Vec<MemoryEntryRecord> {
        self.0
            .entries(EntryScanOrder::Ascending, 100_000, None)
            .map(|page| page.items)
            .unwrap_or_default()
            .iter()
            .map(durable_to_memory_entry)
            .collect()
    }

    fn append_entry(&self, kind: &str, data: Option<EntryData>, model: Vec<Message>) -> MemoryEntryRecord {
        let data_val = data.as_ref().and_then(entry_data_to_value);
        let model_vals: Vec<Value> = model.iter().map(memory_message_to_value).collect();
        match self.0.append_entry(kind, data_val, model_vals) {
            Ok(rec) => durable_to_memory_entry(&rec),
            Err(_) => MemoryEntryRecord::new("0", kind, data, model),
        }
    }

    fn submission_by_request(&self, request_id: &str) -> Option<MemorySubmissionRecord> {
        let rec = self.0.submission_by_request(request_id).ok().flatten()?;
        Some(MemorySubmissionRecord {
            kind: rec.sub_type,
            entry: rec.entry.map(|id| id.to_string()),
            status: rec.status,
            answer: None,
        })
    }
}

/// Configuration for [`install_bot_compaction`] and [`compact_durable_conversation`].
pub struct DurableCompactionConfig {
    pub bot_id: String,
    pub settings: DurableCompactionSettings,
    pub base_system_prompt: String,
    pub memory: Option<Arc<dyn BotMemoryRuntime>>,
    pub memory_section: Option<Arc<dyn Fn(&LoadedBotMemory, bool) -> String + Send + Sync>>,
    pub before_compact: Option<BotCompactionSteering>,
    pub on_compact: Option<Arc<dyn Fn(&BotCompaction) + Send + Sync>>,
    pub fallback_summarizer: Option<MemoryReviewModel>,
    pub compaction_instructions: Option<String>,
}

fn estimate_message_tokens(message: &Message) -> usize {
    let chars = match &message.content {
        MessageContent::Text(t) => t.chars().count(),
        MessageContent::Parts(parts) => parts
            .iter()
            .map(|p| match p {
                ContentPart::Text { text } => text.chars().count(),
                ContentPart::Thinking { thinking } => thinking.chars().count(),
                ContentPart::ToolCall { name, arguments, .. } => {
                    name.len() + serde_json::to_string(arguments).unwrap_or_default().len()
                }
            })
            .sum(),
    };
    chars.div_ceil(4)
}

fn estimate_entries_tokens(entries: &[MemoryEntryRecord]) -> usize {
    entries.iter().flat_map(|e| e.model.iter().flatten()).map(estimate_message_tokens).sum()
}

fn select_cut(entries: &[MemoryEntryRecord], keep_recent_tokens: usize, start: usize) -> Option<usize> {
    let mut candidates: Vec<usize> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(first) = entry.model.as_ref().and_then(|m| m.first()) else {
            continue;
        };
        if matches!(first.role, MessageRole::Assistant | MessageRole::User) {
            candidates.push(index);
        }
    }
    let mut kept = 0usize;
    let mut cut: Option<usize> = None;
    for index in (start..entries.len()).rev() {
        let tokens: usize = entries[index].model.iter().flatten().map(estimate_message_tokens).sum();
        kept += tokens;
        if kept < keep_recent_tokens {
            continue;
        }
        cut = candidates.iter().copied().find(|candidate| *candidate >= index).or_else(|| candidates.last().copied());
        break;
    }
    let cut = cut?;
    if entries[start..cut].iter().any(|e| e.model.as_ref().is_some_and(|m| !m.is_empty())) { Some(cut) } else { None }
}

fn pi_fallback_summary(model: &MemoryReviewModel, messages: &[Message]) -> Option<String> {
    let prompt = format!(
        "<conversation>\n{}\n</conversation>\n\n{}",
        serialize_for_summary(messages),
        "The messages above are a conversation to summarize. Create a structured context checkpoint summary."
    );
    let answer = model
        .model
        .complete_simple(ModelRequest {
            system_prompt: pi_summarization_system_prompt().to_owned(),
            messages: vec![Message::user(prompt)],
            tools: Vec::new(),
            max_tokens: 16_384,
            cache_retention: Some("none"),
            signal: CancelSignal::new(),
        })
        .ok()?;
    let text = answer.text_parts().join("\n").trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

/// Run one compaction (threshold or manual) on a real [`DurableConversation`].
pub fn compact_durable_conversation(
    conv: &DurableConversation,
    config: &DurableCompactionConfig,
    reason: &str,
    instructions: Option<&str>,
) -> Result<bool, String> {
    let active = conv.context(None).map_err(|e| e.to_string())?.entries;
    let mem_entries: Vec<MemoryEntryRecord> = active.iter().map(durable_to_memory_entry).collect();
    let start = usize::from(active.first().is_some_and(|e| e.head.is_some()));
    let Some(cut) = select_cut(&mem_entries, config.settings.keep_recent_tokens, start) else {
        return Ok(false);
    };
    let entries: Vec<MemoryEntryRecord> = mem_entries.iter().take(cut).cloned().collect();
    let messages: Vec<Message> = entries.iter().flat_map(|e| e.model.clone().unwrap_or_default()).collect();
    let first_kept_u64 = active.get(cut).map(|e| e.id);
    let effective_instructions = instructions.or(config.compaction_instructions.as_deref());
    let compaction = BotCompaction {
        reason: reason.to_owned(),
        entries: entries.clone(),
        messages: messages.clone(),
        first_kept: first_kept_u64.map(|id| id.to_string()),
        instructions: effective_instructions.map(ToOwned::to_owned),
    };
    if let Some(ref on_compact) = config.on_compact {
        on_compact(&compaction);
    }
    let offer = BotCompactionOffer {
        memory_offered: true,
        conversation: Some(Arc::new(DurableMemoryConversation(conv.clone()))),
    };
    let decision = match &config.before_compact {
        Some(steer) => steer(&config.bot_id, &compaction, &offer, &CompactionContext::default()),
        None => Ok(None),
    };
    let summary = match decision {
        Ok(Some(summary)) => Some(summary.summary),
        Ok(None) | Err(_) => config.fallback_summarizer.as_ref().and_then(|m| pi_fallback_summary(m, &messages)),
    };
    let Some(summary) = summary else {
        return Ok(false);
    };
    conv.append_compaction(first_kept_u64, Some(json!({ "reason": reason })), &summary).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Refresh `conv`'s system prompt with the latest Bot memory snapshot (when configured).
pub fn refresh_durable_memory_system_prompt(conv: &DurableConversation, config: &DurableCompactionConfig) {
    let mut prompt = config.base_system_prompt.clone();
    if let (Some(memory), Some(render)) = (&config.memory, &config.memory_section)
        && let Ok(loaded) = memory.snapshot(&config.bot_id)
    {
        let section = render(&loaded, true);
        if !section.is_empty() {
            if !prompt.is_empty() {
                prompt.push_str("\n\n");
            }
            prompt.push_str(&section);
        }
    }
    conv.set_system_prompt(Some(prompt));
}

/// Install threshold compaction + memory-snapshot system-prompt refresh onto a [`DurableRegistry`].
pub fn install_bot_compaction(registry: &DurableRegistry, config: Arc<DurableCompactionConfig>) {
    registry.on_before_request(Arc::new(move |conv, mut req, _entries| {
        let cfg = Arc::clone(&config);
        Box::pin(async move {
            if cfg.settings.enabled {
                let active = conv.context(None).map_err(|e| e.to_string())?.entries;
                let mem_entries: Vec<MemoryEntryRecord> = active.iter().map(durable_to_memory_entry).collect();
                let used = estimate_entries_tokens(&mem_entries) + cfg.base_system_prompt.len().div_ceil(4) + 64;
                let threshold = cfg.settings.context_window.saturating_sub(cfg.settings.reserve_tokens);
                if used > threshold {
                    let _ = compact_durable_conversation(&conv, &cfg, "threshold", None)?;
                    // Rebuild request messages from the newly compacted active context.
                    let updated = conv.context(None).map_err(|e| e.to_string())?.entries;
                    req.messages = updated.into_iter().flat_map(|e| e.model).collect();
                }
            }
            refresh_durable_memory_system_prompt(&conv, &cfg);
            Ok(req)
        })
    }));
}
