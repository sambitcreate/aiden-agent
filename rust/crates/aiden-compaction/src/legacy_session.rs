//! `main/services/pi-legacy-session.ts`: the independent Pi v3 JSONL decoder, its active branch,
//! provider-neutral context reconstruction, and the v4 conversion projection the migration
//! verifier and `migratePiSessionJournal` share. No Pi session implementation is imported: the
//! decoder accepts exactly the entry shapes Pi v0.80 wrote and reports a torn final line without
//! repairing it.

use std::collections::{BTreeMap, BTreeSet};

use aiden_agent_core::AgentMessage;
use aiden_json::{Object, Value};

use crate::migration::parse_js_date;

/// One decoded Pi v3 session header.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacySessionHeader {
    /// `id`.
    pub id: String,
    /// `timestamp` (ISO 8601).
    pub timestamp: String,
    /// `cwd`.
    pub cwd: String,
    /// `parentSession`.
    pub parent_session: Option<String>,
    /// `metadata`.
    pub metadata: Option<Value>,
}

/// A decoded Pi v3 journal.
#[derive(Debug, Clone)]
pub struct LegacyPiSession {
    /// The header.
    pub header: LegacySessionHeader,
    /// Entries in file order (leaf markers included).
    pub entries: Vec<Value>,
    /// The active leaf (`leaf` entries set it; every other entry becomes it).
    pub leaf_id: Option<String>,
    /// The final record was an incomplete JSON value and was not repaired.
    pub torn_final_line: bool,
}

/// The provider-neutral context Pi v0.80 owns in a v3 journal.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyPiContext {
    /// Thinking level (`off` by default).
    pub thinking_level: String,
    /// Current model.
    pub model: Option<(String, String)>,
    /// Active tool names.
    pub active_tool_names: Option<Vec<String>>,
    /// Model messages.
    pub messages: Vec<AgentMessage>,
}

/// The migration projection and both sides' context evidence.
#[derive(Debug, Clone)]
pub struct LegacyPiMigrationProjection {
    /// Projected v4 entries (compactions carry `retainedTail` instead of `firstKeptEntryId`).
    pub entries: Vec<Value>,
    /// Context the v3 journal produced.
    pub source_context: LegacyPiContext,
    /// Context the projected entries produce.
    pub target_context: LegacyPiContext,
}

/// The counts of what the in-memory conversion would change (`changes` of the TS receipt).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyPiMigrationChanges {
    /// Compaction entries whose retained tail is materialized.
    pub materialized_retained_tail_checkpoints: usize,
    /// `custom` entries preserved as-is.
    pub preserved_custom_entries: usize,
    /// `model_change` entries preserved as-is.
    pub preserved_model_changes: usize,
    /// Entries off the active branch preserved as-is.
    pub preserved_abandoned_entries: usize,
}

/// `LegacyPiMigrationVerification`: counts and hashes only (no journal content).
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyPiMigrationVerification {
    /// Always `pi-session-v3`.
    pub format: &'static str,
    /// Always `pi-session-v4`.
    pub target_format: &'static str,
    /// Source sha256.
    pub source_sha256: String,
    /// Session id.
    pub session_id: String,
    /// Every entry.
    pub entry_count: usize,
    /// The active branch's entries.
    pub active_branch_entry_count: usize,
    /// `message` entries.
    pub message_count: usize,
    /// `custom` entries.
    pub custom_entry_count: usize,
    /// `compaction` entries.
    pub compaction_count: usize,
    /// Entries off the active branch.
    pub abandoned_entry_count: usize,
    /// The final record was torn.
    pub torn_final_line: bool,
    /// The conversion always rewrites the journal (`wouldChange`).
    pub would_change: bool,
    /// What the conversion changes.
    pub changes: LegacyPiMigrationChanges,
    /// Always `context_parity`.
    pub validation: &'static str,
}

const LEGACY_SESSION_VERSION: f64 = 3.0;

fn record(value: &Value) -> Option<&Object> {
    value.as_object()
}

fn non_empty(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|text| !text.is_empty())
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|number| number.is_finite())
}

fn optional_boolean(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(Value::Bool(_)) => true,
        Some(_) => false,
    }
}

fn string_array(value: Option<&Value>) -> Option<&Vec<Value>> {
    value.and_then(Value::as_array).filter(|items| items.iter().all(|item| item.as_str().is_some()))
}

fn text_or_image_part(value: &Value) -> bool {
    let Some(part) = record(value) else { return false };
    match part.get("type").and_then(Value::as_str) {
        Some("text") => part.get("text").and_then(Value::as_str).is_some(),
        Some("image") => {
            part.get("data").and_then(Value::as_str).is_some() && non_empty(part.get("mimeType")).is_some()
        }
        _ => false,
    }
}

fn assistant_part(value: &Value) -> bool {
    let Some(part) = record(value) else { return false };
    match part.get("type").and_then(Value::as_str) {
        Some("text") => part.get("text").and_then(Value::as_str).is_some(),
        Some("thinking") => {
            part.get("thinking").and_then(Value::as_str).is_some() && optional_boolean(part.get("redacted"))
        }
        Some("toolCall") => {
            non_empty(part.get("id")).is_some()
                && non_empty(part.get("name")).is_some()
                && part.get("arguments").and_then(record).is_some()
        }
        _ => false,
    }
}

fn message_content(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(_)) => true,
        Some(Value::Array(parts)) => parts.iter().all(text_or_image_part),
        _ => false,
    }
}

fn valid_usage(value: Option<&Value>) -> bool {
    let Some(usage) = value.and_then(record) else { return false };
    let Some(cost) = usage.get("cost").and_then(record) else { return false };
    ["input", "output", "cacheRead", "cacheWrite", "totalTokens"].iter().all(|key| finite(usage.get(key)).is_some())
        && ["input", "output", "cacheRead", "cacheWrite", "total"].iter().all(|key| finite(cost.get(key)).is_some())
}

fn valid_legacy_agent_message(value: &Value) -> bool {
    let Some(message) = record(value) else { return false };
    if finite(message.get("timestamp")).is_none() {
        return false;
    }
    match message.get("role").and_then(Value::as_str) {
        Some("user") => message_content(message.get("content")),
        Some("assistant") => {
            message.get("content").and_then(Value::as_array).is_some_and(|parts| parts.iter().all(assistant_part))
                && non_empty(message.get("api")).is_some()
                && non_empty(message.get("provider")).is_some()
                && non_empty(message.get("model")).is_some()
                && valid_usage(message.get("usage"))
                && matches!(
                    message.get("stopReason").and_then(Value::as_str),
                    Some("stop" | "length" | "toolUse" | "error" | "aborted")
                )
        }
        Some("toolResult") => {
            non_empty(message.get("toolCallId")).is_some()
                && non_empty(message.get("toolName")).is_some()
                && message
                    .get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|parts| parts.iter().all(text_or_image_part))
                && message.get("isError").and_then(Value::as_bool).is_some()
                && match message.get("addedToolNames") {
                    None => true,
                    Some(Value::Array(names)) => names.iter().all(|name| name.as_str().is_some()),
                    Some(_) => false,
                }
        }
        Some("bashExecution") => {
            message.get("command").and_then(Value::as_str).is_some()
                && message.get("output").and_then(Value::as_str).is_some()
                && message.get("exitCode").is_none_or(|value| finite(Some(value)).is_some())
                && message.get("cancelled").and_then(Value::as_bool).is_some()
                && message.get("truncated").and_then(Value::as_bool).is_some()
        }
        Some("custom") => {
            non_empty(message.get("customType")).is_some()
                && message_content(message.get("content"))
                && message.get("display").and_then(Value::as_bool).is_some()
        }
        Some("branchSummary") => {
            message.get("summary").and_then(Value::as_str).is_some() && non_empty(message.get("fromId")).is_some()
        }
        Some("compactionSummary") => {
            message.get("summary").and_then(Value::as_str).is_some() && finite(message.get("tokensBefore")).is_some()
        }
        _ => false,
    }
}

fn parse_header(value: &Value) -> Result<LegacySessionHeader, String> {
    let Some(candidate) = record(value) else {
        return Err("The legacy Pi journal has an invalid v3 session header.".into());
    };
    if candidate.get("type").and_then(Value::as_str) != Some("session")
        || candidate.get("version").and_then(Value::as_f64) != Some(LEGACY_SESSION_VERSION)
        || non_empty(candidate.get("id")).is_none()
        || non_empty(candidate.get("timestamp")).is_none()
        || non_empty(candidate.get("cwd")).is_none()
    {
        return Err("The legacy Pi journal has an invalid v3 session header.".into());
    }
    if let Some(parent) = candidate.get("parentSession")
        && parent.as_str().is_none()
    {
        return Err("The legacy Pi journal has an invalid parent session path.".into());
    }
    let metadata = match candidate.get("metadata") {
        None => None,
        Some(value) => Some(Value::Object(
            record(value).ok_or_else(|| "The legacy Pi journal has invalid metadata.".to_owned())?.clone(),
        )),
    };
    Ok(LegacySessionHeader {
        id: non_empty(candidate.get("id")).unwrap_or_default().to_owned(),
        timestamp: non_empty(candidate.get("timestamp")).unwrap_or_default().to_owned(),
        cwd: non_empty(candidate.get("cwd")).unwrap_or_default().to_owned(),
        parent_session: candidate.get("parentSession").and_then(Value::as_str).map(str::to_owned),
        metadata,
    })
}

fn parse_entry(value: &Value, line_number: usize) -> Result<Value, String> {
    let Some(candidate) = record(value) else {
        return Err(format!("The legacy Pi journal has an invalid entry on line {line_number}."));
    };
    let invalid = || {
        format!(
            "The legacy Pi journal has an invalid or unsupported {} entry on line {line_number}.",
            candidate.get("type").and_then(Value::as_str).unwrap_or("")
        )
    };
    if non_empty(candidate.get("type")).is_none()
        || non_empty(candidate.get("id")).is_none()
        || !matches!(candidate.get("parentId"), Some(Value::Null) | Some(Value::String(_)))
        || non_empty(candidate.get("timestamp")).is_none()
    {
        return Err(format!("The legacy Pi journal has an invalid entry on line {line_number}."));
    }
    let valid_content = |value: Option<&Value>| match value {
        Some(Value::String(_)) => true,
        Some(Value::Array(parts)) => {
            parts.iter().all(|part| record(part).and_then(|part| non_empty(part.get("type"))).is_some())
        }
        _ => false,
    };
    let shape_valid = match candidate.get("type").and_then(Value::as_str) {
        Some("message") => candidate.get("message").is_some_and(valid_legacy_agent_message),
        Some("thinking_level_change") => non_empty(candidate.get("thinkingLevel")).is_some(),
        Some("model_change") => {
            non_empty(candidate.get("provider")).is_some() && non_empty(candidate.get("modelId")).is_some()
        }
        Some("active_tools_change") => string_array(candidate.get("activeToolNames")).is_some(),
        Some("compaction") => {
            candidate.get("summary").and_then(Value::as_str).is_some()
                && non_empty(candidate.get("firstKeptEntryId")).is_some()
                && finite(candidate.get("tokensBefore")).is_some_and(|tokens| tokens >= 0.0)
                && optional_boolean(candidate.get("fromHook"))
        }
        Some("branch_summary") => {
            non_empty(candidate.get("fromId")).is_some()
                && candidate.get("summary").and_then(Value::as_str).is_some()
                && optional_boolean(candidate.get("fromHook"))
        }
        Some("custom") => non_empty(candidate.get("customType")).is_some(),
        Some("custom_message") => {
            non_empty(candidate.get("customType")).is_some()
                && valid_content(candidate.get("content"))
                && candidate.get("display").and_then(Value::as_bool).is_some()
        }
        Some("label") => {
            non_empty(candidate.get("targetId")).is_some()
                && candidate.get("label").is_none_or(|label| label.as_str().is_some())
        }
        Some("session_info") => candidate.get("name").is_none_or(|name| name.as_str().is_some()),
        Some("leaf") => matches!(candidate.get("targetId"), Some(Value::Null) | Some(Value::String(_))),
        _ => false,
    };
    if !shape_valid {
        return Err(invalid());
    }
    Ok(value.clone())
}

/// `decodeLegacyPiSession`: parse the header and every complete entry; report a torn tail.
pub fn decode_legacy_pi_session(contents: &str) -> Result<LegacyPiSession, String> {
    let non_empty_lines: Vec<(usize, &str)> = contents
        .split('\n')
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| (index + 1, line))
        .collect();
    let Some((_, first)) = non_empty_lines.first() else {
        return Err("The legacy Pi journal is empty.".into());
    };
    let header_value =
        aiden_json::parse(first).map_err(|_| "The legacy Pi journal header is not valid JSON.".to_owned())?;
    let header = parse_header(&header_value)?;
    let mut entries: Vec<Value> = Vec::new();
    let mut by_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut leaf_id: Option<String> = None;
    let mut torn_final_line = false;
    for (position, (line_number, line)) in non_empty_lines.iter().enumerate().skip(1) {
        let parsed = match aiden_json::parse(line) {
            Ok(parsed) => parsed,
            Err(_) => {
                let is_incomplete_last_record =
                    position == non_empty_lines.len() - 1 && !line.trim_end().ends_with('}');
                if !is_incomplete_last_record {
                    return Err(format!("The legacy Pi journal has invalid JSON on line {line_number}."));
                }
                torn_final_line = true;
                break;
            }
        };
        let entry = parse_entry(&parsed, *line_number)?;
        let id = entry.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        if by_id.contains_key(&id) {
            return Err(format!("The legacy Pi journal repeats entry id {id}."));
        }
        if let Some(parent) = entry.get("parentId").and_then(Value::as_str)
            && !by_id.contains_key(parent)
        {
            return Err(format!("The legacy Pi journal entry {id} has a missing parent."));
        }
        entries.push(entry.clone());
        by_id.insert(id.clone(), entries.len() - 1);
        leaf_id = if entry.get("type").and_then(Value::as_str) == Some("leaf") {
            entry.get("targetId").and_then(Value::as_str).map(str::to_owned)
        } else {
            Some(id)
        };
    }
    if let Some(leaf) = &leaf_id
        && !by_id.contains_key(leaf)
    {
        return Err("The legacy Pi journal points at a missing active leaf.".into());
    }
    Ok(LegacyPiSession { header, entries, leaf_id, torn_final_line })
}

fn entry_id(entry: &Value) -> &str {
    entry.get("id").and_then(Value::as_str).unwrap_or("")
}

fn entry_parent(entry: &Value) -> Option<&str> {
    entry.get("parentId").and_then(Value::as_str)
}

fn entry_type(entry: &Value) -> &str {
    entry.get("type").and_then(Value::as_str).unwrap_or("")
}

/// `legacyPiActiveBranch`: the root-to-leaf path in oldest-first order.
pub fn legacy_pi_active_branch(session: &LegacyPiSession) -> Result<Vec<Value>, String> {
    let Some(leaf) = &session.leaf_id else { return Ok(Vec::new()) };
    let by_id: BTreeMap<&str, &Value> = session.entries.iter().map(|entry| (entry_id(entry), entry)).collect();
    let mut branch: Vec<Value> = Vec::new();
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut current = by_id.get(leaf.as_str()).copied();
    while let Some(entry) = current {
        if !visited.insert(entry_id(entry)) {
            return Err("The legacy Pi journal contains a parent cycle.".into());
        }
        branch.insert(0, entry.clone());
        current = match entry_parent(entry) {
            Some(parent) => by_id.get(parent).copied(),
            None => None,
        };
        if branch[0].get("parentId").and_then(Value::as_str).is_some() && current.is_none() {
            return Err("The legacy Pi journal active branch has a missing parent.".into());
        }
    }
    Ok(branch)
}

fn legacy_context_entries(branch: &[Value]) -> Result<Vec<Value>, String> {
    let mut compaction: Option<usize> = None;
    for (index, entry) in branch.iter().enumerate() {
        if entry_type(entry) == "compaction" {
            compaction = Some(index);
        }
    }
    let Some(compaction_index) = compaction else { return Ok(branch.to_vec()) };
    let first_kept = branch[compaction_index]
        .get("firstKeptEntryId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "The legacy Pi compaction is missing firstKeptEntryId.".to_owned())?;
    let mut retained = vec![branch[compaction_index].clone()];
    let mut found_first_kept = false;
    for entry in &branch[..compaction_index] {
        if entry_id(entry) == first_kept {
            found_first_kept = true;
        }
        if found_first_kept {
            retained.push(entry.clone());
        }
    }
    if !found_first_kept {
        return Err("The legacy Pi compaction retained boundary is not on its active branch.".into());
    }
    retained.extend_from_slice(&branch[compaction_index + 1..]);
    Ok(retained)
}

fn entry_timestamp(entry: &Value) -> Result<f64, String> {
    let text = entry
        .get("timestamp")
        .and_then(Value::as_str)
        .ok_or_else(|| "The legacy Pi journal has an invalid entry timestamp.".to_owned())?;
    parse_js_date(text).ok_or_else(|| "The legacy Pi journal has an invalid entry timestamp.".to_owned())
}

fn message_value(value: &Value, subject: &str) -> Result<AgentMessage, String> {
    aiden_json::from_value(value.clone())
        .map_err(|_| format!("The legacy Pi journal has an invalid {subject} message."))
}

fn messages_from_legacy_context_entries(entries: &[Value]) -> Result<Vec<AgentMessage>, String> {
    let mut messages = Vec::new();
    for entry in entries {
        match entry_type(entry) {
            "message" => {
                let message = entry
                    .get("message")
                    .cloned()
                    .ok_or_else(|| "The legacy Pi journal has an invalid message entry.".to_owned())?;
                messages.push(message_value(&message, "entry")?);
            }
            "custom_message" => {
                let mut object = Object::new();
                object.insert("role", Value::from("custom"));
                object.insert("customType", entry.get("customType").cloned().unwrap_or(Value::Null));
                object.insert("content", entry.get("content").cloned().unwrap_or(Value::Null));
                object.insert("display", entry.get("display").cloned().unwrap_or(Value::Null));
                if let Some(details) = entry.get("details") {
                    object.insert("details", details.clone());
                }
                object.insert("timestamp", Value::Number(entry_timestamp(entry)?));
                messages.push(message_value(&Value::Object(object), "custom")?);
            }
            "compaction" => {
                let mut object = Object::new();
                object.insert("role", Value::from("compactionSummary"));
                object.insert("summary", entry.get("summary").cloned().unwrap_or(Value::Null));
                object.insert("tokensBefore", entry.get("tokensBefore").cloned().unwrap_or(Value::Null));
                object.insert("timestamp", Value::Number(entry_timestamp(entry)?));
                messages.push(message_value(&Value::Object(object), "compaction summary")?);
            }
            "branch_summary"
                if entry.get("summary").and_then(Value::as_str).is_some_and(|summary| !summary.is_empty()) =>
            {
                let mut object = Object::new();
                object.insert("role", Value::from("branchSummary"));
                object.insert("summary", entry.get("summary").cloned().unwrap_or(Value::Null));
                object.insert("fromId", entry.get("fromId").cloned().unwrap_or(Value::Null));
                object.insert("timestamp", Value::Number(entry_timestamp(entry)?));
                messages.push(message_value(&Value::Object(object), "branch summary")?);
            }
            _ => {}
        }
    }
    Ok(messages)
}

fn context_state_from_branch(branch: &[Value]) -> (String, Option<(String, String)>, Option<Vec<String>>) {
    let mut thinking_level = "off".to_owned();
    let mut model: Option<(String, String)> = None;
    let mut active_tool_names: Option<Vec<String>> = None;
    for entry in branch {
        match entry_type(entry) {
            "thinking_level_change" => {
                if let Some(level) = entry.get("thinkingLevel").and_then(Value::as_str) {
                    thinking_level = level.to_owned();
                }
            }
            "model_change" => {
                if let (Some(provider), Some(model_id)) =
                    (entry.get("provider").and_then(Value::as_str), entry.get("modelId").and_then(Value::as_str))
                {
                    model = Some((provider.to_owned(), model_id.to_owned()));
                }
            }
            "message" => {
                let message = entry.get("message");
                if message.and_then(|m| m.get("role")).and_then(Value::as_str) == Some("assistant")
                    && let (Some(provider), Some(model_id)) = (
                        message.and_then(|m| m.get("provider")).and_then(Value::as_str),
                        message.and_then(|m| m.get("model")).and_then(Value::as_str),
                    )
                {
                    model = Some((provider.to_owned(), model_id.to_owned()));
                }
            }
            "active_tools_change" => {
                if let Some(Value::Array(names)) = entry.get("activeToolNames") {
                    active_tool_names =
                        Some(names.iter().filter_map(|name| name.as_str().map(str::to_owned)).collect());
                }
            }
            _ => {}
        }
    }
    (thinking_level, model, active_tool_names)
}

/// `buildLegacyPiContextState`: Pi's complete v0.80 provider-neutral context and state.
pub fn build_legacy_pi_context_state(session: &LegacyPiSession) -> Result<LegacyPiContext, String> {
    let branch = legacy_pi_active_branch(session)?;
    let entries = legacy_context_entries(&branch)?;
    let (thinking_level, model, active_tool_names) = context_state_from_branch(&branch);
    Ok(LegacyPiContext {
        thinking_level,
        model,
        active_tool_names,
        messages: messages_from_legacy_context_entries(&entries)?,
    })
}

/// `materializedRetainedTail`: the messages a compaction entry's retained boundary owns.
fn materialized_retained_tail(entry: &Value, by_id: &BTreeMap<&str, &Value>) -> Result<Vec<AgentMessage>, String> {
    if entry_type(entry) != "compaction" {
        return Ok(Vec::new());
    }
    let first_kept = entry
        .get("firstKeptEntryId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "The legacy Pi compaction is missing firstKeptEntryId.".to_owned())?;
    let mut reverse: Vec<Value> = Vec::new();
    let mut current = entry_parent(entry).and_then(|parent| by_id.get(parent).copied());
    while let Some(candidate) = current {
        reverse.push(candidate.clone());
        if entry_id(candidate) == first_kept {
            reverse.reverse();
            return messages_from_legacy_context_entries(&reverse);
        }
        current = entry_parent(candidate).and_then(|parent| by_id.get(parent).copied());
    }
    Err("The legacy Pi compaction retained boundary is not reachable.".into())
}

fn projected_active_branch(entries: &[Value], leaf_id: Option<&str>) -> Result<Vec<Value>, String> {
    let Some(leaf) = leaf_id else { return Ok(Vec::new()) };
    let by_id: BTreeMap<&str, &Value> = entries.iter().map(|entry| (entry_id(entry), entry)).collect();
    let mut branch: Vec<Value> = Vec::new();
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut current = by_id.get(leaf).copied();
    while let Some(entry) = current {
        if !visited.insert(entry_id(entry)) {
            return Err("The projected Pi v4 session has a parent cycle.".into());
        }
        branch.insert(0, entry.clone());
        current = entry_parent(entry).and_then(|parent| by_id.get(parent).copied());
        if branch[0].get("parentId").and_then(Value::as_str).is_some() && current.is_none() {
            return Err("The projected Pi v4 active branch has a missing parent.".into());
        }
    }
    Ok(branch)
}

/// `buildProjectedPiV4Context`: independently rebuild the projected journal's context.
pub fn build_projected_pi_v4_context(entries: &[Value], leaf_id: Option<&str>) -> Result<LegacyPiContext, String> {
    let branch = projected_active_branch(entries, leaf_id)?;
    let checkpoint_index = branch.iter().rposition(|entry| entry_type(entry) == "compaction");
    let (thinking_level, model, active_tool_names) = context_state_from_branch(&branch);
    let Some(checkpoint_index) = checkpoint_index else {
        return Ok(LegacyPiContext {
            thinking_level,
            model,
            active_tool_names,
            messages: messages_from_legacy_context_entries(&branch)?,
        });
    };
    let checkpoint = &branch[checkpoint_index];
    let retained_tail = checkpoint
        .get("retainedTail")
        .and_then(Value::as_array)
        .ok_or_else(|| "The projected Pi v4 checkpoint is missing retainedTail.".to_owned())?;
    let mut messages = messages_from_legacy_context_entries(std::slice::from_ref(checkpoint))?;
    for message in retained_tail {
        messages.push(message_value(message, "retained tail")?);
    }
    messages.extend(messages_from_legacy_context_entries(&branch[checkpoint_index + 1..])?);
    Ok(LegacyPiContext { thinking_level, model, active_tool_names, messages })
}

/// `projectLegacyPiMigration`: the in-memory conversion projection and both contexts.
pub fn project_legacy_pi_migration(session: &LegacyPiSession) -> Result<LegacyPiMigrationProjection, String> {
    let by_id: BTreeMap<&str, &Value> = session.entries.iter().map(|entry| (entry_id(entry), entry)).collect();
    let mut entries = Vec::with_capacity(session.entries.len());
    for entry in &session.entries {
        if entry_type(entry) != "compaction" {
            entries.push(entry.clone());
            continue;
        }
        let Some(object) = entry.as_object() else { continue };
        let mut checkpoint = object.clone();
        checkpoint.remove("firstKeptEntryId");
        let tail = materialized_retained_tail(entry, &by_id)?;
        let tail = aiden_json::to_value(&tail).map_err(|error| error.to_string())?;
        checkpoint.insert("retainedTail", tail);
        entries.push(Value::Object(checkpoint));
    }
    let source_context = build_legacy_pi_context_state(session)?;
    let target_context = build_projected_pi_v4_context(&entries, session.leaf_id.as_deref())?;
    Ok(LegacyPiMigrationProjection { entries, source_context, target_context })
}

/// `verifyLegacyPiMigration`: counts, the source hash, and a context-parity guarantee.
pub fn verify_legacy_pi_migration(contents: &str) -> Result<LegacyPiMigrationVerification, String> {
    let session = decode_legacy_pi_session(contents)?;
    let branch = legacy_pi_active_branch(&session)?;
    let active_ids: BTreeSet<&str> = branch.iter().map(entry_id).collect();
    let projection = project_legacy_pi_migration(&session)?;
    if projection.source_context != projection.target_context {
        return Err("The projected Pi v4 migration changes provider context.".into());
    }
    let abandoned_entry_count = session.entries.iter().filter(|entry| !active_ids.contains(entry_id(entry))).count();
    let count =
        |entry_type_name: &str| session.entries.iter().filter(|entry| entry_type(entry) == entry_type_name).count();
    Ok(LegacyPiMigrationVerification {
        format: "pi-session-v3",
        target_format: "pi-session-v4",
        source_sha256: crate::session_migration::sha256_hex(contents.as_bytes()),
        session_id: session.header.id.clone(),
        entry_count: session.entries.len(),
        active_branch_entry_count: branch.len(),
        message_count: count("message"),
        custom_entry_count: count("custom"),
        compaction_count: count("compaction"),
        abandoned_entry_count,
        torn_final_line: session.torn_final_line,
        would_change: true,
        changes: LegacyPiMigrationChanges {
            materialized_retained_tail_checkpoints: count("compaction"),
            preserved_custom_entries: count("custom"),
            preserved_model_changes: count("model_change"),
            preserved_abandoned_entries: abandoned_entry_count,
        },
        validation: "context_parity",
    })
}
