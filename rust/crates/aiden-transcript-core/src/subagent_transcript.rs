//! Helper conversation transcripts (`renderer/shared/subagent-transcript.ts`) and lightweight
//! subagent snapshot/reference validation helpers used by `LiveReplyStream` and transcript views.

use aiden_json::{Object, Value};
use aiden_protocol::{AgentStep, AgentStepStatus, AgentThinkingStep, AgentToolStep};
use indexmap::IndexMap;

/// `SUBAGENT_TRANSCRIPT_VERSION`.
pub const SUBAGENT_TRANSCRIPT_VERSION: u64 = 1;
/// Saved size cap per helper, measured as UTF-8 JSON (`MAX_SUBAGENT_TRANSCRIPT_BYTES`).
pub const MAX_SUBAGENT_TRANSCRIPT_BYTES: usize = 2 * 1024 * 1024;
/// Maximum entries per transcript (`MAX_SUBAGENT_TRANSCRIPT_ENTRIES`).
pub const MAX_SUBAGENT_TRANSCRIPT_ENTRIES: usize = 600;
/// Maximum UTF-16 code units per entry text (`MAX_SUBAGENT_TRANSCRIPT_TEXT_CHARS`).
pub const MAX_SUBAGENT_TRANSCRIPT_TEXT_CHARS: usize = 200_000;
/// Maximum steps per message entry (`MAX_GENERATION_TIMELINE_STEPS`).
pub const MAX_GENERATION_TIMELINE_STEPS: usize = 256;
/// Maximum live helper transcripts kept per stream (`MAX_LIVE_SUBAGENT_TRANSCRIPTS`).
pub const MAX_LIVE_SUBAGENT_TRANSCRIPTS: usize = 16;
/// `SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_MARKER`.
pub const SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_MARKER: &str = "[Earlier text removed to save space.]";
/// `SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX`.
pub const SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX: &str = "[Earlier text removed to save space.]\n";

const MAX_REVISION: u64 = (1u64 << 53) - 2;

/// `isSafeSubagentIdentifier` (`renderer/shared/subagent-runs.ts`): 1–128 chars `[A-Za-z0-9._:-]`,
/// no `..`, not starting with `.` or `-`? Actually TS regex is `/^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/`
/// without path traversal (`..`). Let's check exact rules: alphanumeric/dot/underscore/colon/hyphen,
/// non-empty, <= 128 chars, no `..`, no `/`, no `\`.
pub fn is_safe_subagent_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.contains("..")
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// One entry in a helper's saved or streamed conversation (`SubagentTranscriptEntry`).
#[derive(Debug, Clone, PartialEq)]
pub enum SubagentTranscriptEntry {
    Task { text: String, previous_run_id: Option<String> },
    Message { text: String, steps: Vec<AgentStep>, started_at: f64, finished_at: Option<f64> },
}

impl SubagentTranscriptEntry {
    pub fn text(&self) -> &str {
        match self {
            Self::Task { text, .. } | Self::Message { text, .. } => text,
        }
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        match self {
            Self::Task { text, previous_run_id } => {
                obj.insert("kind", Value::from("task"));
                obj.insert("text", Value::from(text.as_str()));
                if let Some(prev) = previous_run_id {
                    obj.insert("previousRunId", Value::from(prev.as_str()));
                }
            }
            Self::Message { text, steps, started_at, finished_at } => {
                obj.insert("kind", Value::from("message"));
                obj.insert("text", Value::from(text.as_str()));
                let step_vals: Vec<Value> = steps.iter().filter_map(|s| aiden_json::to_value(s).ok()).collect();
                obj.insert("steps", Value::Array(step_vals));
                obj.insert("startedAt", Value::from(*started_at));
                if let Some(fin) = finished_at {
                    obj.insert("finishedAt", Value::from(*fin));
                }
            }
        }
        Value::Object(obj)
    }
}

/// `SubagentTranscriptV1`.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentTranscriptV1 {
    pub version: u64,
    pub run_id: String,
    pub revision: u64,
    pub trimmed: bool,
    pub entries: Vec<SubagentTranscriptEntry>,
}

impl SubagentTranscriptV1 {
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::from(self.version as f64));
        obj.insert("runId", Value::from(self.run_id.as_str()));
        obj.insert("revision", Value::from(self.revision as f64));
        obj.insert("trimmed", Value::Bool(self.trimmed));
        obj.insert("entries", Value::Array(self.entries.iter().map(SubagentTranscriptEntry::to_value).collect()));
        Value::Object(obj)
    }
}

/// `SubagentTranscriptChange`.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentTranscriptChange {
    pub index: usize,
    pub entry: SubagentTranscriptEntry,
}

impl SubagentTranscriptChange {
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("index", Value::from(self.index as f64));
        obj.insert("entry", self.entry.to_value());
        Value::Object(obj)
    }
}

/// `SubagentTranscriptUpdateV1`.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentTranscriptUpdateV1 {
    pub version: u64,
    pub run_id: String,
    pub base_revision: u64,
    pub revision: u64,
    pub trimmed: bool,
    pub entry_count: usize,
    pub changes: Vec<SubagentTranscriptChange>,
}

impl SubagentTranscriptUpdateV1 {
    pub fn to_value(&self) -> Value {
        let mut obj = Object::new();
        obj.insert("version", Value::from(self.version as f64));
        obj.insert("runId", Value::from(self.run_id.as_str()));
        obj.insert("baseRevision", Value::from(self.base_revision as f64));
        obj.insert("revision", Value::from(self.revision as f64));
        obj.insert("trimmed", Value::Bool(self.trimmed));
        obj.insert("entryCount", Value::from(self.entry_count as f64));
        obj.insert("changes", Value::Array(self.changes.iter().map(SubagentTranscriptChange::to_value).collect()));
        Value::Object(obj)
    }
}

/// `SubagentTranscriptNotification`.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentTranscriptNotification {
    pub stream_id: String,
    pub update: SubagentTranscriptUpdateV1,
}

/// `LiveSubagentTranscripts`: ordered map (oldest first, newest last) of run id -> folded update.
pub type LiveSubagentTranscripts = IndexMap<String, SubagentTranscriptUpdateV1>;

/// `MergedSubagentTranscript`.
#[derive(Debug, Clone, PartialEq)]
pub struct MergedSubagentTranscript {
    pub transcript: Option<SubagentTranscriptV1>,
    pub complete: bool,
}

/// `SubagentHistoryDetailWithTranscriptV1`: parsed detail object + optional validated transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentHistoryDetailWithTranscriptV1 {
    pub snapshot: Value,
    pub effects: Vec<Value>,
    pub transcript: Option<SubagentTranscriptV1>,
}

fn has_exact_keys(obj: &Object, required: &[&str], optional: &[&str]) -> bool {
    if !required.iter().all(|k| obj.contains_key(k)) {
        return false;
    }
    obj.keys().all(|k| required.contains(&k.as_str()) || optional.contains(&k.as_str()))
}

fn safe_u64(value: Option<&Value>, min: u64, max: u64) -> Option<u64> {
    let n = value?.as_f64()?;
    if !n.is_finite() || n.fract() != 0.0 || n < min as f64 || n > max as f64 {
        return None;
    }
    Some(n as u64)
}

fn finite_timestamp(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    if n.is_finite() && n >= 0.0 { Some(n) } else { None }
}

fn bounded_text(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if s.encode_utf16().count() <= MAX_SUBAGENT_TRANSCRIPT_TEXT_CHARS { Some(s.to_owned()) } else { None }
}

fn is_safe_relative_target(target: &str) -> bool {
    if target.is_empty() || target.len() > 260 {
        return false;
    }
    if target.starts_with('/') || target.starts_with('~') || target.starts_with('\\') {
        return false;
    }
    if target.len() >= 2 && target.as_bytes()[0].is_ascii_alphabetic() && target.as_bytes()[1] == b':' {
        return false;
    }
    if target.split(['/', '\\']).any(|seg| seg == "..") {
        return false;
    }
    true
}

fn parse_step_status(value: Option<&Value>) -> Option<AgentStepStatus> {
    match value?.as_str()? {
        "pending" => Some(AgentStepStatus::Pending),
        "awaiting_approval" => Some(AgentStepStatus::AwaitingApproval),
        "running" => Some(AgentStepStatus::Running),
        "completed" => Some(AgentStepStatus::Completed),
        "failed" => Some(AgentStepStatus::Failed),
        "blocked" => Some(AgentStepStatus::Blocked),
        "cancelled" => Some(AgentStepStatus::Cancelled),
        _ => None,
    }
}

fn parse_steps(value: Option<&Value>, text_utf16_len: usize) -> Option<Vec<AgentStep>> {
    let arr = value?.as_array()?;
    if arr.len() > MAX_GENERATION_TIMELINE_STEPS {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for (idx, raw) in arr.iter().enumerate() {
        let obj = raw.as_object()?;
        let kind = obj.get("kind").and_then(Value::as_str)?;
        let order = safe_u64(obj.get("order"), 0, MAX_GENERATION_TIMELINE_STEPS as u64)?;
        if order as usize != idx {
            return None;
        }
        let id = obj.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
        let started_at = finite_timestamp(obj.get("startedAt"))?;
        let updated_at = finite_timestamp(obj.get("updatedAt"))?;
        let finished_at = match obj.get("finishedAt") {
            None => None,
            Some(v) => Some(finite_timestamp(Some(v))?),
        };
        let content_offset = match obj.get("contentOffset") {
            None => None,
            Some(v) => {
                let n = finite_timestamp(Some(v))?;
                if n.fract() != 0.0 || n > text_utf16_len as f64 {
                    return None;
                }
                Some(n)
            }
        };
        match kind {
            "tool" => {
                const REQ: [&str; 9] =
                    ["id", "order", "kind", "toolCallId", "toolName", "label", "status", "startedAt", "updatedAt"];
                const OPT: [&str; 6] =
                    ["finishedAt", "contentOffset", "target", "detail", "stoppedByUser", "lineChanges"];
                if !has_exact_keys(obj, &REQ, &OPT) {
                    return None;
                }
                let label = obj.get("label").and_then(Value::as_str).filter(|s| !s.is_empty())?;
                let status = parse_step_status(obj.get("status"))?;
                let tool_call_id = obj.get("toolCallId").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
                let tool_name = obj.get("toolName").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_owned();
                let target = match obj.get("target") {
                    None => None,
                    Some(v) => {
                        let s = v.as_str()?;
                        if !is_safe_relative_target(s) {
                            return None;
                        }
                        Some(aiden_json::JsString::from(s))
                    }
                };
                let detail = match obj.get("detail") {
                    None => None,
                    Some(v) => Some(aiden_json::JsString::from(v.as_str()?)),
                };
                let stopped_by_user = match obj.get("stoppedByUser") {
                    None => None,
                    Some(v) => Some(v.as_bool()?),
                };
                let line_changes = match obj.get("lineChanges") {
                    None => None,
                    Some(v) => Some(aiden_json::from_value_ref(v).ok()?),
                };
                out.push(AgentStep::Tool(AgentToolStep {
                    id,
                    order: order as f64,
                    tool_call_id,
                    tool_name,
                    label: aiden_json::JsString::from(label),
                    target,
                    detail,
                    status,
                    started_at,
                    updated_at,
                    finished_at,
                    line_changes,
                    stopped_by_user,
                    content_offset,
                    extra: IndexMap::new(),
                }));
            }
            "thinking" => {
                const REQ: [&str; 5] = ["id", "order", "kind", "startedAt", "updatedAt"];
                const OPT: [&str; 5] =
                    ["finishedAt", "contentOffset", "reasoningStartOffset", "reasoningEndOffset", "durationMs"];
                if !has_exact_keys(obj, &REQ, &OPT) {
                    return None;
                }
                out.push(AgentStep::Thinking(AgentThinkingStep {
                    id,
                    order: order as f64,
                    started_at,
                    updated_at,
                    finished_at,
                    content_offset,
                    reasoning_start_offset: obj.get("reasoningStartOffset").and_then(Value::as_f64),
                    reasoning_end_offset: obj.get("reasoningEndOffset").and_then(Value::as_f64),
                    duration_ms: obj.get("durationMs").and_then(Value::as_f64),
                    extra: IndexMap::new(),
                }));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn parse_entry(value: &Value, index: usize) -> Option<SubagentTranscriptEntry> {
    let obj = value.as_object()?;
    if index == 0 {
        if !has_exact_keys(obj, &["kind", "text"], &["previousRunId"]) {
            return None;
        }
        if obj.get("kind").and_then(Value::as_str) != Some("task") {
            return None;
        }
        let previous_run_id = match obj.get("previousRunId") {
            None => None,
            Some(v) => {
                let s = v.as_str()?;
                if !is_safe_subagent_identifier(s) {
                    return None;
                }
                Some(s.to_owned())
            }
        };
        let text = bounded_text(obj.get("text"))?;
        return Some(SubagentTranscriptEntry::Task { text, previous_run_id });
    }
    if !has_exact_keys(obj, &["kind", "text", "steps", "startedAt"], &["finishedAt"]) {
        return None;
    }
    if obj.get("kind").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let text = bounded_text(obj.get("text"))?;
    let started_at = finite_timestamp(obj.get("startedAt"))?;
    let finished_at = match obj.get("finishedAt") {
        None => None,
        Some(v) => {
            let fin = finite_timestamp(Some(v))?;
            if fin < started_at {
                return None;
            }
            Some(fin)
        }
    };
    let steps = parse_steps(obj.get("steps"), text.encode_utf16().count())?;
    Some(SubagentTranscriptEntry::Message { text, steps, started_at, finished_at })
}

/// `parseSubagentTranscript`.
pub fn parse_subagent_transcript(value: &Value) -> Option<SubagentTranscriptV1> {
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &["version", "runId", "revision", "trimmed", "entries"], &[]) {
        return None;
    }
    safe_u64(obj.get("version"), SUBAGENT_TRANSCRIPT_VERSION, SUBAGENT_TRANSCRIPT_VERSION)?;
    let run_id = obj.get("runId").and_then(Value::as_str)?;
    if !is_safe_subagent_identifier(run_id) {
        return None;
    }
    let revision = safe_u64(obj.get("revision"), 1, MAX_REVISION)?;
    let trimmed = obj.get("trimmed").and_then(Value::as_bool)?;
    let raw_entries = obj.get("entries").and_then(Value::as_array)?;
    if raw_entries.is_empty() || raw_entries.len() > MAX_SUBAGENT_TRANSCRIPT_ENTRIES {
        return None;
    }
    let mut entries = Vec::with_capacity(raw_entries.len());
    for (idx, raw) in raw_entries.iter().enumerate() {
        entries.push(parse_entry(raw, idx)?);
    }
    Some(SubagentTranscriptV1 {
        version: SUBAGENT_TRANSCRIPT_VERSION,
        run_id: run_id.to_owned(),
        revision,
        trimmed,
        entries,
    })
}

/// `parseSubagentTranscriptUpdate`.
pub fn parse_subagent_transcript_update(value: &Value) -> Option<SubagentTranscriptUpdateV1> {
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &["version", "runId", "baseRevision", "revision", "trimmed", "entryCount", "changes"], &[])
    {
        return None;
    }
    safe_u64(obj.get("version"), SUBAGENT_TRANSCRIPT_VERSION, SUBAGENT_TRANSCRIPT_VERSION)?;
    let run_id = obj.get("runId").and_then(Value::as_str)?;
    if !is_safe_subagent_identifier(run_id) {
        return None;
    }
    let base_revision = safe_u64(obj.get("baseRevision"), 0, MAX_REVISION)?;
    let revision = safe_u64(obj.get("revision"), 0, MAX_REVISION)?;
    if revision <= base_revision {
        return None;
    }
    let trimmed = obj.get("trimmed").and_then(Value::as_bool)?;
    let entry_count = safe_u64(obj.get("entryCount"), 1, MAX_SUBAGENT_TRANSCRIPT_ENTRIES as u64)? as usize;
    let raw_changes = obj.get("changes").and_then(Value::as_array)?;
    if raw_changes.len() > entry_count {
        return None;
    }
    let mut changes = Vec::with_capacity(raw_changes.len());
    let mut previous_index: Option<usize> = None;
    for raw in raw_changes {
        let ch = raw.as_object()?;
        if !has_exact_keys(ch, &["index", "entry"], &[]) {
            return None;
        }
        let index = safe_u64(ch.get("index"), 0, (entry_count - 1) as u64)? as usize;
        if previous_index.is_some_and(|prev| index <= prev) {
            return None;
        }
        let entry = parse_entry(ch.get("entry")?, index)?;
        changes.push(SubagentTranscriptChange { index, entry });
        previous_index = Some(index);
    }
    Some(SubagentTranscriptUpdateV1 {
        version: SUBAGENT_TRANSCRIPT_VERSION,
        run_id: run_id.to_owned(),
        base_revision,
        revision,
        trimmed,
        entry_count,
        changes,
    })
}

/// `parseSubagentTranscriptNotification`.
pub fn parse_subagent_transcript_notification(value: &Value) -> Option<SubagentTranscriptNotification> {
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &["streamId", "update"], &[]) {
        return None;
    }
    let stream_id = obj.get("streamId").and_then(Value::as_str)?;
    if stream_id.is_empty() || stream_id.len() > 256 {
        return None;
    }
    let update = parse_subagent_transcript_update(obj.get("update")?)?;
    Some(SubagentTranscriptNotification { stream_id: stream_id.to_owned(), update })
}

/// `accumulateSubagentTranscriptUpdate`.
pub fn accumulate_subagent_transcript_update(
    live: Option<&SubagentTranscriptUpdateV1>,
    update: SubagentTranscriptUpdateV1,
) -> SubagentTranscriptUpdateV1 {
    let Some(live) = live else {
        return update;
    };
    if live.run_id != update.run_id {
        return update;
    }
    if update.revision <= live.revision {
        return live.clone();
    }
    if update.base_revision > live.revision {
        return update;
    }
    let mut by_index = std::collections::BTreeMap::<usize, SubagentTranscriptEntry>::new();
    for ch in &live.changes {
        if ch.index < update.entry_count {
            by_index.insert(ch.index, ch.entry.clone());
        }
    }
    for ch in update.changes {
        by_index.insert(ch.index, ch.entry);
    }
    SubagentTranscriptUpdateV1 {
        version: SUBAGENT_TRANSCRIPT_VERSION,
        run_id: update.run_id,
        base_revision: live.base_revision,
        revision: update.revision,
        trimmed: live.trimmed || update.trimmed,
        entry_count: update.entry_count,
        changes: by_index.into_iter().map(|(index, entry)| SubagentTranscriptChange { index, entry }).collect(),
    }
}

/// `foldLiveSubagentTranscript`. Returns `true` when the map changed.
pub fn fold_live_subagent_transcript(live: &mut LiveSubagentTranscripts, update: SubagentTranscriptUpdateV1) -> bool {
    let run_id = update.run_id.clone();
    let existing = live.get(&run_id);
    if existing.is_some_and(|e| update.revision <= e.revision) {
        return false;
    }
    let folded = accumulate_subagent_transcript_update(existing, update);
    live.shift_remove(&run_id);
    live.insert(run_id, folded);
    while live.len() > MAX_LIVE_SUBAGENT_TRANSCRIPTS {
        live.shift_remove_index(0);
    }
    true
}

/// `mergeSubagentTranscript`.
pub fn merge_subagent_transcript(
    saved: Option<&SubagentTranscriptV1>,
    live: Option<&SubagentTranscriptUpdateV1>,
) -> MergedSubagentTranscript {
    let Some(live) = live else {
        return MergedSubagentTranscript { transcript: saved.cloned(), complete: true };
    };
    if let Some(base) = saved
        && (live.run_id != base.run_id || base.revision >= live.revision)
    {
        return MergedSubagentTranscript { transcript: Some(base.clone()), complete: true };
    }
    let base_rev = saved.map_or(0, |b| b.revision);
    if live.base_revision > base_rev {
        return MergedSubagentTranscript { transcript: saved.cloned(), complete: false };
    }
    let mut entries: Vec<Option<SubagentTranscriptEntry>> = vec![None; live.entry_count];
    if let Some(base) = saved {
        for (idx, entry) in base.entries.iter().take(live.entry_count).enumerate() {
            entries[idx] = Some(entry.clone());
        }
    }
    for ch in &live.changes {
        if ch.index < entries.len() {
            entries[ch.index] = Some(ch.entry.clone());
        }
    }
    if entries.iter().any(Option::is_none) {
        return MergedSubagentTranscript { transcript: saved.cloned(), complete: false };
    }
    let built = SubagentTranscriptV1 {
        version: SUBAGENT_TRANSCRIPT_VERSION,
        run_id: live.run_id.clone(),
        revision: live.revision,
        trimmed: saved.is_some_and(|b| b.trimmed) || live.trimmed,
        entries: entries.into_iter().flatten().collect(),
    };
    match parse_subagent_transcript(&built.to_value()) {
        Some(valid) => MergedSubagentTranscript { transcript: Some(valid), complete: true },
        None => MergedSubagentTranscript { transcript: saved.cloned(), complete: false },
    }
}

/// `subagentTranscriptEntryBytes`.
pub fn subagent_transcript_entry_bytes(entry: &SubagentTranscriptEntry) -> usize {
    aiden_json::to_string(&entry.to_value()).len()
}

/// `subagentTranscriptBytes`.
pub fn subagent_transcript_bytes(transcript: &SubagentTranscriptV1) -> usize {
    aiden_json::to_string(&transcript.to_value()).len()
}

/// `trimmedTextBody`.
pub fn trimmed_text_body(text: &str) -> &str {
    text.strip_prefix(SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX).unwrap_or(text)
}

/// `trimmedStepOffset`.
pub fn trimmed_step_offset(offset: usize, removed: usize) -> usize {
    if offset <= removed { 0 } else { SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX.len() + (offset - removed) }
}

fn renumber_steps(steps: &[AgentStep]) -> Vec<AgentStep> {
    steps
        .iter()
        .enumerate()
        .map(|(i, s)| match s {
            AgentStep::Tool(t) => AgentStep::Tool(AgentToolStep { order: i as f64, ..t.clone() }),
            AgentStep::Thinking(t) => AgentStep::Thinking(AgentThinkingStep { order: i as f64, ..t.clone() }),
        })
        .collect()
}

/// `trimSubagentTranscriptToBytes`.
pub fn trim_subagent_transcript_to_bytes(transcript: &SubagentTranscriptV1, max_bytes: usize) -> SubagentTranscriptV1 {
    let mut sizes: Vec<usize> = transcript.entries.iter().map(subagent_transcript_entry_bytes).collect();
    let commas = transcript.entries.len().saturating_sub(1);
    let envelope = |trimmed: bool| {
        let empty = SubagentTranscriptV1 {
            version: transcript.version,
            run_id: transcript.run_id.clone(),
            revision: transcript.revision,
            trimmed,
            entries: Vec::new(),
        };
        aiden_json::to_string(&empty.to_value()).len()
    };
    let mut entries_size: usize = sizes.iter().sum::<usize>() + commas;
    if envelope(transcript.trimmed) + entries_size <= max_bytes {
        return transcript.clone();
    }
    let mut entries = transcript.entries.clone();
    let fixed = envelope(true);
    let over = |entries_size: usize| (fixed + entries_size).saturating_sub(max_bytes);
    for idx in 1..entries.len() {
        if over(entries_size) == 0 {
            break;
        }
        loop {
            let cur_over = over(entries_size);
            if cur_over == 0 {
                break;
            }
            let next_entry = match &entries[idx] {
                SubagentTranscriptEntry::Message { text, steps, started_at, finished_at } if !steps.is_empty() => {
                    let avg = (sizes[idx] / (steps.len() + 1)).max(1);
                    let count = cur_over.div_ceil(avg).max(1).min(steps.len());
                    SubagentTranscriptEntry::Message {
                        text: text.clone(),
                        steps: renumber_steps(&steps[count..]),
                        started_at: *started_at,
                        finished_at: *finished_at,
                    }
                }
                _ => break,
            };
            let new_size = subagent_transcript_entry_bytes(&next_entry);
            entries_size = entries_size + new_size - sizes[idx];
            sizes[idx] = new_size;
            entries[idx] = next_entry;
        }
    }
    if entries.len() > 2 {
        for idx in 1..(entries.len() - 1) {
            if over(entries_size) == 0 {
                break;
            }
            let next_entry = match &entries[idx] {
                SubagentTranscriptEntry::Message { text, started_at, finished_at, .. }
                    if text != SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_MARKER =>
                {
                    SubagentTranscriptEntry::Message {
                        text: SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_MARKER.to_owned(),
                        steps: Vec::new(),
                        started_at: *started_at,
                        finished_at: *finished_at,
                    }
                }
                _ => continue,
            };
            let new_size = subagent_transcript_entry_bytes(&next_entry);
            entries_size = entries_size + new_size - sizes[idx];
            sizes[idx] = new_size;
            entries[idx] = next_entry;
        }
    }
    let last_idx = entries.len().saturating_sub(1);
    if over(entries_size) > 0
        && last_idx > 0
        && let SubagentTranscriptEntry::Message { text, steps, started_at, finished_at } = entries[last_idx].clone()
    {
        let original = trimmed_text_body(&text).to_owned();
        let original_prefix_len = text.len() - original.len();
        let mut body = original.clone();
        for _ in 0..8 {
            let cur_over = over(entries_size);
            if cur_over == 0 {
                break;
            }
            let keep = body.len().saturating_sub(cur_over + SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX.len());
            let mut start = body.len().saturating_sub(keep);
            while start < body.len() && !body.is_char_boundary(start) {
                start += 1;
            }
            body = body[start..].to_owned();
            let removed = original.len() - body.len();
            let next_steps = steps
                .iter()
                .map(|s| match s {
                    AgentStep::Tool(t) => AgentStep::Tool(AgentToolStep {
                        content_offset: t.content_offset.map(|o| {
                            trimmed_step_offset((o as usize).saturating_sub(original_prefix_len), removed) as f64
                        }),
                        ..t.clone()
                    }),
                    AgentStep::Thinking(t) => AgentStep::Thinking(AgentThinkingStep {
                        content_offset: t.content_offset.map(|o| {
                            trimmed_step_offset((o as usize).saturating_sub(original_prefix_len), removed) as f64
                        }),
                        ..t.clone()
                    }),
                })
                .collect();
            let next_entry = SubagentTranscriptEntry::Message {
                text: format!("{SUBAGENT_TRANSCRIPT_TRIMMED_TEXT_PREFIX}{body}"),
                steps: next_steps,
                started_at,
                finished_at,
            };
            let new_size = subagent_transcript_entry_bytes(&next_entry);
            entries_size = entries_size + new_size - sizes[last_idx];
            sizes[last_idx] = new_size;
            entries[last_idx] = next_entry;
            if keep == 0 {
                break;
            }
        }
    }
    SubagentTranscriptV1 {
        version: transcript.version,
        run_id: transcript.run_id.clone(),
        revision: transcript.revision,
        trimmed: true,
        entries,
    }
}

/// Lightweight validation of a subagent snapshot object for stream folding and history detail replies.
pub fn snapshot_run_id(snapshot: &Value) -> Option<&str> {
    let obj = snapshot.as_object()?;
    let run_id = obj.get("runId").and_then(Value::as_str)?;
    if !is_safe_subagent_identifier(run_id) {
        return None;
    }
    let gen_id = obj.get("generationId").and_then(Value::as_str)?;
    if !is_safe_subagent_identifier(gen_id) {
        return None;
    }
    Some(run_id)
}

/// `parseSubagentHistoryDetailWithTranscript`.
pub fn parse_subagent_history_detail_with_transcript(value: &Value) -> Option<SubagentHistoryDetailWithTranscriptV1> {
    let obj = value.as_object()?;
    if !has_exact_keys(obj, &["version", "snapshot", "effects"], &["transcript"]) {
        return None;
    }
    safe_u64(obj.get("version"), 1, 2)?;
    let snapshot = obj.get("snapshot")?;
    let snap_run_id = snapshot_run_id(snapshot)?;
    let effects = obj.get("effects").and_then(Value::as_array)?.clone();
    let transcript = match obj.get("transcript") {
        None => None,
        Some(raw) => {
            let parsed = parse_subagent_transcript(raw)?;
            if parsed.run_id != snap_run_id {
                return None;
            }
            Some(parsed)
        }
    };
    Some(SubagentHistoryDetailWithTranscriptV1 { snapshot: snapshot.clone(), effects, transcript })
}
