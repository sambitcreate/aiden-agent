//! Subagent transcript recorder, on-disk transcript store, and supervisor recordings manager
//! (`subagent-transcript-recorder.ts`, `subagent-transcript-store.ts`,
//! `SubagentTranscriptRecordings` from `subagent-supervisor-core.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use rustix::fs::{Mode, OFlags, fchmod, openat};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::safe_text::{is_safe_subagent_identifier, sanitize_subagent_text};
use crate::wire::{
    MAX_SUBAGENT_TRANSCRIPT_BYTES, SUBAGENT_TRANSCRIPT_VERSION, SubagentTranscriptChange, SubagentTranscriptEntry,
    SubagentTranscriptUpdateV1, SubagentTranscriptV1, parse_subagent_transcript, trim_subagent_transcript_to_bytes,
    validate_subagent_transcript,
};

pub const SUBAGENT_TRANSCRIPTS_DIRECTORY: &str = "subagent-transcripts";
pub const SUBAGENT_TRANSCRIPT_RETRIES_BEFORE_PAUSE: usize = 5;
pub const SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS: usize = 3;
pub const DEFAULT_TRANSCRIPT_FLUSH_INTERVAL_MS: u64 = 250;
pub const DEFAULT_TRANSCRIPT_MAX_PER_CHAT: usize = 512;
const STALE_TMP_AGE_MS: i64 = 60_000;

/// Returns the prefix of streamed text safe to publish before a turn finishes (`streamingVisibleText`):
/// holds back any trailing unfinished word (so partial API keys like `sk-pro` are never streamed
/// before redaction) and holds back any open/incomplete `-----BEGIN ...` PEM key block.
pub fn streaming_visible_text(text: &str) -> &str {
    // 1. Check for an unclosed PEM header or truncated `-----BEG` prefix.
    if let Some(pem_start) = find_unclosed_pem_start(text) {
        return &text[..pem_start];
    }
    // 2. Hold back any unfinished trailing word (after the last whitespace).
    if text.is_empty() {
        return text;
    }
    let last_char = text.chars().next_back().unwrap_or(' ');
    if last_char.is_whitespace() {
        return text;
    }
    match text.rfind(char::is_whitespace) {
        Some(idx) => {
            let ws_len = text[idx..].chars().next().map_or(1, char::len_utf8);
            &text[..idx + ws_len]
        }
        None => "",
    }
}

fn find_unclosed_pem_start(text: &str) -> Option<usize> {
    let mut search_from = 0usize;
    while let Some(rel) = text[search_from..].find("-----") {
        let pos = search_from + rel;
        let tail = &text[pos..];
        if let Some(after_begin) = tail.strip_prefix("-----BEGIN ") {
            if let Some(dash_end) = after_begin.find("-----") {
                let header = &after_begin[..dash_end];
                if !header.contains('\n') {
                    let body_start = 11 + dash_end + 5;
                    let end_marker = format!("-----END {header}-----");
                    if let Some(end_rel) = tail[body_start..].find(&end_marker) {
                        search_from = pos + body_start + end_rel + end_marker.len();
                        continue;
                    }
                    return Some(pos);
                }
            } else {
                return Some(pos);
            }
        } else {
            // Partial `-----BEG...` right at the end of the buffer.
            let prefix = "-----BEGIN ";
            if prefix.starts_with(tail) {
                return Some(pos);
            }
        }
        search_from = pos + 5;
    }
    None
}

/// Finish status for closing a transcript recorder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentTranscriptFinishStatus {
    Completed,
    Failed,
    Cancelled,
}

/// Sink receiving persisted transcript snapshots and live delta updates (`SubagentTranscriptSink`).
pub trait SubagentTranscriptSink: Send + Sync {
    fn persist<'a>(
        &'a self,
        transcript: SubagentTranscriptV1,
        is_final: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

    fn publish(&self, _update: SubagentTranscriptUpdateV1) {}
}

/// Simplified agent event shape observed by `SubagentTranscriptRecorder::observe`.
#[derive(Debug, Clone)]
pub enum SubagentObservedEvent {
    MessageStart,
    ThinkingStart,
    ThinkingEnd,
    TextDelta(String),
    ToolCallStart { id: String, name: String },
    MessageEnd { text: String },
    ToolExecutionStart { tool_call_id: String, tool_name: String, args: serde_json::Value },
    ToolExecutionUpdate { tool_call_id: String },
    ToolExecutionEnd { tool_call_id: String, is_error: bool, line_changes: Option<(u32, u32)> },
}

/// Options for `SubagentTranscriptRecorder`.
pub struct SubagentTranscriptRecorderOptions {
    pub run_id: String,
    pub task: String,
    pub previous_run_id: Option<String>,
    pub sink: Arc<dyn SubagentTranscriptSink>,
    pub on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
    pub max_bytes: usize,
    pub interval_ms: u64,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl SubagentTranscriptRecorderOptions {
    pub fn new(run_id: impl Into<String>, task: impl Into<String>, sink: Arc<dyn SubagentTranscriptSink>) -> Self {
        Self {
            run_id: run_id.into(),
            task: task.into(),
            previous_run_id: None,
            sink,
            on_error: None,
            max_bytes: MAX_SUBAGENT_TRANSCRIPT_BYTES,
            interval_ms: DEFAULT_TRANSCRIPT_FLUSH_INTERVAL_MS,
            now: None,
        }
    }
}

#[derive(Debug, Clone)]
struct RecorderMessageState {
    raw_text: String,
    visible_text: String,
    steps: Vec<serde_json::Value>,
    tool_step_index: HashMap<String, usize>,
    started_at: i64,
    finished_at: Option<i64>,
    trimmed_front_marker: bool,
    /// `GenerationTimelineProjector.toolSequence` / `thinkingSequence` (one projector per message).
    tool_sequence: u32,
    thinking_sequence: u32,
}

struct RecorderState {
    run_id: String,
    task_entry: SubagentTranscriptEntry,
    messages: Vec<RecorderMessageState>,
    trimmed: bool,
    dirty: bool,
    finished: bool,
    persisted_revision: u64,
    last_persisted_entries: Vec<SubagentTranscriptEntry>,
    last_save_at_ms: i64,
    consecutive_failures: usize,
    error_reported_in_run: bool,
    paused_until_change: bool,
    save_in_flight: bool,
    pending_retry_at_ms: Option<i64>,
    blocked_tool_calls: HashSet<String>,
}

/// Human-friendly tool label matching `subagent-transcript-recorder.ts`.
pub fn tool_display_label(tool_name: &str) -> String {
    match tool_name {
        "read_file" | "read" => "Read file".to_owned(),
        "edit_file" | "edit" => "Edit file".to_owned(),
        "write_file" | "write" => "Write file".to_owned(),
        "list_dir" | "ls" => "List directory".to_owned(),
        "grep" | "search_files" => "Search files".to_owned(),
        "find_files" | "glob" => "Find files".to_owned(),
        "bash" | "shell" | "run_command" => "Run command".to_owned(),
        other => other.to_owned(),
    }
}

fn extract_tool_target(tool_name: &str, args: &serde_json::Value) -> Option<String> {
    let raw = match tool_name {
        "read_file" | "read" | "edit_file" | "edit" | "write_file" | "write" | "list_dir" | "ls" => {
            args.get("path").and_then(serde_json::Value::as_str)
        }
        "grep" | "search_files" => {
            let pat = args.get("pattern").and_then(serde_json::Value::as_str);
            let path = args.get("path").and_then(serde_json::Value::as_str);
            match (pat, path) {
                (Some(p), Some(dir)) => {
                    let s = sanitize_subagent_text(&format!("{p} in {dir}"));
                    return Some(s);
                }
                (Some(p), None) => Some(p),
                (None, Some(dir)) => Some(dir),
                (None, None) => None,
            }
        }
        "bash" | "shell" | "run_command" => args.get("command").and_then(serde_json::Value::as_str),
        _ => args
            .get("path")
            .or_else(|| args.get("url"))
            .or_else(|| args.get("query"))
            .and_then(serde_json::Value::as_str),
    };
    raw.map(sanitize_subagent_text)
}

/// Throttled, credential-redacting, persist-before-publish transcript recorder
/// (`SubagentTranscriptRecorder`).
pub struct SubagentTranscriptRecorder {
    state: Mutex<RecorderState>,
    save_lock: AsyncMutex<()>,
    sink: Arc<dyn SubagentTranscriptSink>,
    on_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
    max_bytes: usize,
    interval_ms: u64,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl SubagentTranscriptRecorder {
    pub fn new(options: SubagentTranscriptRecorderOptions) -> Self {
        let now =
            options.now.unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())));
        let task_entry = SubagentTranscriptEntry::Task {
            text: sanitize_subagent_text(&options.task),
            previous_run_id: options.previous_run_id,
        };
        Self {
            state: Mutex::new(RecorderState {
                run_id: options.run_id,
                task_entry,
                messages: Vec::new(),
                trimmed: false,
                dirty: true,
                finished: false,
                persisted_revision: 0,
                last_persisted_entries: Vec::new(),
                last_save_at_ms: i64::MIN / 2,
                consecutive_failures: 0,
                error_reported_in_run: false,
                paused_until_change: false,
                save_in_flight: false,
                pending_retry_at_ms: None,
                blocked_tool_calls: HashSet::new(),
            }),
            save_lock: AsyncMutex::new(()),
            sink: options.sink,
            on_error: options.on_error,
            max_bytes: options.max_bytes.max(512),
            interval_ms: options.interval_ms,
            now,
        }
    }

    fn now_ms(&self) -> i64 {
        (self.now)().max(0)
    }

    pub fn message_started(&self) {
        let now = self.now_ms();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.finished {
            return;
        }
        if let Some(prev) = st.messages.last_mut()
            && prev.finished_at.is_none()
        {
            prev.finished_at = Some(now.max(prev.started_at));
        }
        st.messages.push(RecorderMessageState {
            raw_text: String::new(),
            visible_text: String::new(),
            steps: Vec::new(),
            tool_step_index: HashMap::new(),
            started_at: now,
            finished_at: None,
            trimmed_front_marker: false,
            tool_sequence: 0,
            thinking_sequence: 0,
        });
        st.dirty = true;
        st.paused_until_change = false;
    }

    pub fn thinking_started(&self) {
        let now = self.now_ms();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.finished {
            return;
        }
        if st.messages.is_empty() {
            st.messages.push(RecorderMessageState {
                raw_text: String::new(),
                visible_text: String::new(),
                steps: Vec::new(),
                tool_step_index: HashMap::new(),
                started_at: now,
                finished_at: None,
                trimmed_front_marker: false,
                tool_sequence: 0,
                thinking_sequence: 0,
            });
        }
        let Some(msg) = st.messages.last_mut() else {
            return;
        };
        let order = msg.steps.len();
        let content_offset = msg.visible_text.chars().count();
        msg.thinking_sequence += 1;
        msg.steps.push(serde_json::json!({
            "id": format!("think-{}", msg.thinking_sequence),
            "kind": "thinking",
            "order": order,
            "contentOffset": content_offset,
            "startedAt": now,
            "updatedAt": now,
            "durationMs": 0,
        }));
        st.dirty = true;
        st.paused_until_change = false;
    }

    pub fn thinking_ended(&self) {
        let now = self.now_ms();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.finished {
            return;
        }
        if let Some(msg) = st.messages.last_mut()
            && let Some(step) =
                msg.steps.iter_mut().rev().find(|s| s.get("kind").and_then(|k| k.as_str()) == Some("thinking"))
            && let Some(obj) = step.as_object_mut()
        {
            let started = obj.get("startedAt").and_then(serde_json::Value::as_i64).unwrap_or(now);
            obj.insert("finishedAt".to_owned(), serde_json::Value::from(now));
            obj.insert("updatedAt".to_owned(), serde_json::Value::from(now));
            obj.insert("durationMs".to_owned(), serde_json::Value::from((now - started).max(0)));
            st.dirty = true;
            st.paused_until_change = false;
        }
    }

    pub fn text_delta(&self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let now = self.now_ms();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.finished {
            return;
        }
        if st.messages.is_empty() {
            st.messages.push(RecorderMessageState {
                raw_text: String::new(),
                visible_text: String::new(),
                steps: Vec::new(),
                tool_step_index: HashMap::new(),
                started_at: now,
                finished_at: None,
                trimmed_front_marker: false,
                tool_sequence: 0,
                thinking_sequence: 0,
            });
        }
        let Some(msg) = st.messages.last_mut() else {
            return;
        };
        msg.raw_text.push_str(delta);
        let vis = sanitize_subagent_text(streaming_visible_text(&msg.raw_text));
        if vis != msg.visible_text {
            msg.visible_text = vis;
            st.dirty = true;
            st.paused_until_change = false;
        } else {
            // Raw text changed (might become visible on flush/finish).
            st.paused_until_change = false;
        }
    }

    pub fn message_ended(&self, final_text: &str) {
        let now = self.now_ms();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.finished {
            return;
        }
        let Some(msg) = st.messages.last_mut() else {
            return;
        };
        let sanitized = sanitize_subagent_text(final_text).trim_end().to_owned();
        let prev_visible = msg.visible_text.trim_end().to_owned();
        msg.raw_text = final_text.to_owned();
        let changed = sanitized != prev_visible;
        msg.visible_text = sanitized;
        if msg.finished_at.is_none() {
            msg.finished_at = Some(now.max(msg.started_at));
        }
        // Re-anchor any tool steps that were started after text finished.
        let text_len = msg.visible_text.chars().count();
        for step in &mut msg.steps {
            if step.get("kind").and_then(|k| k.as_str()) == Some("tool")
                && let Some(obj) = step.as_object_mut()
            {
                let cur = obj.get("contentOffset").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
                if cur > text_len {
                    obj.insert("contentOffset".to_owned(), serde_json::Value::from(text_len));
                }
            }
        }
        if changed {
            st.dirty = true;
            st.paused_until_change = false;
        }
    }

    pub fn tool_call_pending(&self, tool_call_id: &str, tool_name: &str) {
        let now = self.now_ms();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.finished {
            return;
        }
        if st.messages.is_empty() {
            st.messages.push(RecorderMessageState {
                raw_text: String::new(),
                visible_text: String::new(),
                steps: Vec::new(),
                tool_step_index: HashMap::new(),
                started_at: now,
                finished_at: None,
                trimmed_front_marker: false,
                tool_sequence: 0,
                thinking_sequence: 0,
            });
        }
        let Some(msg) = st.messages.last_mut() else {
            return;
        };
        if msg.tool_step_index.contains_key(tool_call_id) {
            return;
        }
        let order = msg.steps.len();
        let content_offset = msg.visible_text.chars().count();
        msg.tool_sequence += 1;
        let step = serde_json::json!({
            "id": format!("tool-{}", msg.tool_sequence),
            "kind": "tool",
            "order": order,
            "toolCallId": format!("call-{}", msg.tool_sequence),
            "toolName": tool_name,
            "contentOffset": content_offset,
            "label": tool_display_label(tool_name),
            "status": "pending",
            "startedAt": now,
            "updatedAt": now,
        });
        msg.tool_step_index.insert(tool_call_id.to_owned(), order);
        msg.steps.push(step);
        st.dirty = true;
        st.paused_until_change = false;
    }

    pub fn tool_started(&self, tool_call_id: &str, tool_name: &str, args: &serde_json::Value) {
        let now = self.now_ms();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.finished {
            return;
        }
        if st.messages.is_empty() {
            st.messages.push(RecorderMessageState {
                raw_text: String::new(),
                visible_text: String::new(),
                steps: Vec::new(),
                tool_step_index: HashMap::new(),
                started_at: now,
                finished_at: None,
                trimmed_front_marker: false,
                tool_sequence: 0,
                thinking_sequence: 0,
            });
        }
        let Some(msg) = st.messages.last_mut() else {
            return;
        };
        let label = tool_display_label(tool_name);
        let target = extract_tool_target(tool_name, args);
        if let Some(&idx) = msg.tool_step_index.get(tool_call_id)
            && let Some(step) = msg.steps.get_mut(idx)
            && let Some(obj) = step.as_object_mut()
        {
            obj.insert("toolName".to_owned(), serde_json::Value::from(tool_name));
            obj.insert("label".to_owned(), serde_json::Value::from(label));
            obj.insert("status".to_owned(), serde_json::Value::from("running"));
            obj.insert("updatedAt".to_owned(), serde_json::Value::from(now));
            match target {
                Some(t) => {
                    obj.insert("target".to_owned(), serde_json::Value::from(t));
                }
                None => {
                    obj.remove("target");
                }
            }
            st.dirty = true;
            st.paused_until_change = false;
            return;
        }
        let order = msg.steps.len();
        let content_offset = if msg.raw_text.is_empty() {
            msg.visible_text.chars().count()
        } else {
            sanitize_subagent_text(&msg.raw_text).trim_end().chars().count()
        };
        msg.tool_sequence += 1;
        let mut obj = serde_json::Map::new();
        obj.insert("id".to_owned(), serde_json::Value::from(format!("tool-{}", msg.tool_sequence)));
        obj.insert("kind".to_owned(), serde_json::Value::from("tool"));
        obj.insert("order".to_owned(), serde_json::Value::from(order));
        obj.insert("toolCallId".to_owned(), serde_json::Value::from(format!("call-{}", msg.tool_sequence)));
        obj.insert("contentOffset".to_owned(), serde_json::Value::from(content_offset));
        obj.insert("toolName".to_owned(), serde_json::Value::from(tool_name));
        obj.insert("label".to_owned(), serde_json::Value::from(label));
        if let Some(t) = target {
            obj.insert("target".to_owned(), serde_json::Value::from(t));
        }
        obj.insert("status".to_owned(), serde_json::Value::from("running"));
        obj.insert("startedAt".to_owned(), serde_json::Value::from(now));
        obj.insert("updatedAt".to_owned(), serde_json::Value::from(now));
        msg.tool_step_index.insert(tool_call_id.to_owned(), order);
        msg.steps.push(serde_json::Value::Object(obj));
        st.dirty = true;
        st.paused_until_change = false;
    }

    pub fn tool_finished(&self, tool_call_id: &str, status: &str, line_changes: Option<(u32, u32)>) {
        let now = self.now_ms();
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.finished {
            return;
        }
        for msg in st.messages.iter_mut().rev() {
            if let Some(&idx) = msg.tool_step_index.get(tool_call_id)
                && let Some(step) = msg.steps.get_mut(idx)
                && let Some(obj) = step.as_object_mut()
            {
                obj.insert("status".to_owned(), serde_json::Value::from(status));
                obj.insert("updatedAt".to_owned(), serde_json::Value::from(now));
                obj.insert("finishedAt".to_owned(), serde_json::Value::from(now));
                if let Some((additions, deletions)) = line_changes {
                    obj.insert(
                        "lineChanges".to_owned(),
                        serde_json::json!({ "additions": additions, "deletions": deletions }),
                    );
                }
                st.dirty = true;
                st.paused_until_change = false;
                return;
            }
        }
    }

    /// Marks a tool call as refused by a pre-execution approval/policy gate so its error
    /// completion renders as `"blocked"` rather than `"failed"`.
    pub fn mark_tool_blocked(&self, tool_call_id: &str) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.blocked_tool_calls.insert(tool_call_id.to_owned());
    }

    /// Observes a Pi/agent event directly (`SubagentTranscriptRecorder.observe`).
    pub fn observe(&self, event: &SubagentObservedEvent) {
        self.observe_with_cancel(event, false);
    }

    /// Observes an agent event while knowing whether the child is currently being cancelled.
    pub fn observe_with_cancel(&self, event: &SubagentObservedEvent, cancelling: bool) {
        match event {
            SubagentObservedEvent::MessageStart => self.message_started(),
            SubagentObservedEvent::ThinkingStart => self.thinking_started(),
            SubagentObservedEvent::ThinkingEnd => self.thinking_ended(),
            SubagentObservedEvent::TextDelta(d) => self.text_delta(d),
            SubagentObservedEvent::ToolCallStart { id, name } => {
                self.tool_call_pending(id, name);
            }
            SubagentObservedEvent::MessageEnd { text } => self.message_ended(text),
            SubagentObservedEvent::ToolExecutionStart { tool_call_id, tool_name, args } => {
                self.tool_started(tool_call_id, tool_name, args)
            }
            SubagentObservedEvent::ToolExecutionUpdate { .. } => {}
            SubagentObservedEvent::ToolExecutionEnd { tool_call_id, is_error, line_changes } => {
                let was_blocked = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .blocked_tool_calls
                    .remove(tool_call_id);
                let status = if was_blocked {
                    "blocked"
                } else if *is_error && cancelling {
                    "cancelled"
                } else if *is_error {
                    "failed"
                } else {
                    "completed"
                };
                self.tool_finished(tool_call_id, status, *line_changes)
            }
        }
    }

    /// Performs a throttled persistence tick (call after advancing clock or on interval).
    /// Returns `true` if a save was attempted.
    pub async fn tick(&self) -> bool {
        let now = self.now_ms();
        let should_run = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.finished || !st.dirty || st.paused_until_change || st.save_in_flight {
                return false;
            }
            if let Some(retry_at) = st.pending_retry_at_ms {
                now >= retry_at
            } else {
                st.persisted_revision == 0 || (now - st.last_save_at_ms) >= self.interval_ms as i64
            }
        };
        if !should_run {
            return false;
        }
        self.save_once(false).await;
        true
    }

    /// Whether `finish` has run (no further saves will happen).
    pub fn is_finished(&self) -> bool {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).finished
    }

    /// Returns whether a retry or throttle timer is currently pending.
    pub fn has_pending_save(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        !st.finished && st.dirty && !st.paused_until_change && !st.save_in_flight
    }

    async fn save_once(&self, is_final: bool) -> bool {
        let _guard = self.save_lock.lock().await;
        let (candidate, base_revision, prev_entries) = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.save_in_flight {
                return false;
            }
            if !is_final && !st.dirty {
                return false;
            }
            st.save_in_flight = true;
            st.dirty = false;
            let entries = build_entries(&st, is_final);
            let next_rev = st.persisted_revision + 1;
            let raw = SubagentTranscriptV1 {
                version: SUBAGENT_TRANSCRIPT_VERSION,
                run_id: st.run_id.clone(),
                revision: next_rev,
                trimmed: st.trimmed,
                entries,
            };
            let trimmed = trim_subagent_transcript_to_bytes(&raw, self.max_bytes);
            if trimmed.trimmed {
                st.trimmed = true;
                apply_trimmed_back(&mut st, &trimmed);
            }
            (trimmed, st.persisted_revision, st.last_persisted_entries.clone())
        };

        let result = self.sink.persist(candidate.clone(), is_final).await;
        let now = self.now_ms();

        let update_to_publish = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.save_in_flight = false;
            match result {
                Ok(()) => {
                    st.persisted_revision = candidate.revision;
                    st.last_save_at_ms = now;
                    st.consecutive_failures = 0;
                    st.error_reported_in_run = false;
                    st.paused_until_change = false;
                    st.pending_retry_at_ms = None;
                    let changes = diff_entries(&prev_entries, &candidate.entries);
                    st.last_persisted_entries = candidate.entries.clone();
                    Some(SubagentTranscriptUpdateV1 {
                        version: SUBAGENT_TRANSCRIPT_VERSION,
                        run_id: candidate.run_id.clone(),
                        base_revision,
                        revision: candidate.revision,
                        trimmed: candidate.trimmed,
                        entry_count: candidate.entries.len(),
                        changes,
                    })
                }
                Err(err) => {
                    st.dirty = true;
                    st.consecutive_failures += 1;
                    if is_final || !st.error_reported_in_run {
                        st.error_reported_in_run = true;
                        if let Some(ref cb) = self.on_error {
                            cb(err);
                        }
                    }
                    if !is_final {
                        if st.consecutive_failures >= SUBAGENT_TRANSCRIPT_RETRIES_BEFORE_PAUSE {
                            st.paused_until_change = true;
                            st.pending_retry_at_ms = None;
                        } else {
                            let backoff =
                                (self.interval_ms.max(1) << (st.consecutive_failures.min(4) as u32)).min(5_000) as i64;
                            st.pending_retry_at_ms = Some(now + backoff);
                        }
                    }
                    None
                }
            }
        };

        if let Some(update) = update_to_publish {
            self.sink.publish(update);
            true
        } else {
            false
        }
    }

    /// Finalizes the transcript, marking any unfinished tools `cancelled`/`failed`, and retries
    /// the final save up to `SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS` times.
    pub async fn finish(&self, status: SubagentTranscriptFinishStatus) {
        let now = self.now_ms();
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.finished {
                return;
            }
            st.finished = true;
            st.dirty = true;
            st.paused_until_change = false;
            let unfinished_tool_status = match status {
                SubagentTranscriptFinishStatus::Cancelled => "cancelled",
                SubagentTranscriptFinishStatus::Failed => "failed",
                SubagentTranscriptFinishStatus::Completed => "completed",
            };
            for msg in &mut st.messages {
                if !msg.raw_text.is_empty() {
                    msg.visible_text = sanitize_subagent_text(&msg.raw_text).trim_end().to_owned();
                }
                if msg.finished_at.is_none() {
                    msg.finished_at = Some(now.max(msg.started_at));
                }
                let text_len = msg.visible_text.chars().count();
                for step in &mut msg.steps {
                    if step.get("kind").and_then(|k| k.as_str()) == Some("tool")
                        && let Some(obj) = step.as_object_mut()
                    {
                        let cur_status = obj.get("status").and_then(serde_json::Value::as_str).unwrap_or("");
                        if cur_status == "running" || cur_status == "pending" {
                            obj.insert("status".to_owned(), serde_json::Value::from(unfinished_tool_status));
                            obj.insert("updatedAt".to_owned(), serde_json::Value::from(now));
                            obj.insert("finishedAt".to_owned(), serde_json::Value::from(now));
                        }
                        let off = obj.get("contentOffset").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
                        if off > text_len {
                            obj.insert("contentOffset".to_owned(), serde_json::Value::from(text_len));
                        }
                    }
                }
            }
        }

        let mut last_err: Option<String> = None;
        for attempt in 0..SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS {
            let ok = self.save_final_attempt(&mut last_err).await;
            if ok {
                return;
            }
            if attempt + 1 < SUBAGENT_TRANSCRIPT_FINAL_SAVE_ATTEMPTS && self.interval_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(self.interval_ms.min(50))).await;
            }
        }
        if let Some(err) = last_err
            && let Some(ref cb) = self.on_error
        {
            cb(err);
        }
    }

    async fn save_final_attempt(&self, last_err: &mut Option<String>) -> bool {
        let _guard = self.save_lock.lock().await;
        let (candidate, base_revision, prev_entries) = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let entries = build_entries(&st, true);
            let next_rev = st.persisted_revision + 1;
            let raw = SubagentTranscriptV1 {
                version: SUBAGENT_TRANSCRIPT_VERSION,
                run_id: st.run_id.clone(),
                revision: next_rev,
                trimmed: st.trimmed,
                entries,
            };
            let trimmed = trim_subagent_transcript_to_bytes(&raw, self.max_bytes);
            if trimmed.trimmed {
                st.trimmed = true;
                apply_trimmed_back(&mut st, &trimmed);
            }
            (trimmed, st.persisted_revision, st.last_persisted_entries.clone())
        };
        match self.sink.persist(candidate.clone(), true).await {
            Ok(()) => {
                let changes = diff_entries(&prev_entries, &candidate.entries);
                {
                    let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    st.persisted_revision = candidate.revision;
                    st.last_persisted_entries = candidate.entries.clone();
                    st.dirty = false;
                }
                self.sink.publish(SubagentTranscriptUpdateV1 {
                    version: SUBAGENT_TRANSCRIPT_VERSION,
                    run_id: candidate.run_id,
                    base_revision,
                    revision: candidate.revision,
                    trimmed: candidate.trimmed,
                    entry_count: candidate.entries.len(),
                    changes,
                });
                true
            }
            Err(err) => {
                *last_err = Some(err);
                false
            }
        }
    }
}

fn build_entries(st: &RecorderState, _is_final: bool) -> Vec<SubagentTranscriptEntry> {
    let mut entries = Vec::with_capacity(1 + st.messages.len());
    entries.push(st.task_entry.clone());
    for msg in &st.messages {
        let text = msg.visible_text.trim_end().to_owned();
        // A step opened while streamed text still ended in whitespace anchors past the trimmed
        // text; readers require `contentOffset <= text.length` (`parseGenerationTimeline`).
        let text_len = text.encode_utf16().count();
        let steps = msg
            .steps
            .iter()
            .cloned()
            .map(|mut step| {
                if let Some(obj) = step.as_object_mut()
                    && obj
                        .get("contentOffset")
                        .and_then(serde_json::Value::as_u64)
                        .is_some_and(|n| n as usize > text_len)
                {
                    obj.insert("contentOffset".to_owned(), serde_json::Value::from(text_len));
                }
                step.into()
            })
            .collect();
        entries.push(SubagentTranscriptEntry::Message {
            text,
            steps,
            started_at: msg.started_at,
            finished_at: msg.finished_at,
        });
    }
    entries
}

/// Persists trimmed drops back into the recorder's in-memory messages so removed content never
/// reappears on later saves.
fn apply_trimmed_back(st: &mut RecorderState, trimmed: &SubagentTranscriptV1) {
    for (idx, entry) in trimmed.entries.iter().skip(1).enumerate() {
        if let (Some(msg), SubagentTranscriptEntry::Message { text, steps, .. }) = (st.messages.get_mut(idx), entry) {
            if steps.len() < msg.steps.len() {
                msg.steps = steps.iter().filter_map(|v| serde_json::to_value(v).ok()).collect();
                msg.tool_step_index.clear();
            }
            if text != &msg.visible_text {
                msg.visible_text = text.clone();
                msg.trimmed_front_marker = true;
            }
        }
    }
}

fn diff_entries(prev: &[SubagentTranscriptEntry], next: &[SubagentTranscriptEntry]) -> Vec<SubagentTranscriptChange> {
    let mut out = Vec::new();
    for (idx, entry) in next.iter().enumerate() {
        if prev.get(idx) != Some(entry) {
            out.push(SubagentTranscriptChange { index: idx, entry: entry.clone() });
        }
    }
    out
}

// ============================================================================
// On-disk SubagentTranscriptStore
// ============================================================================

/// Options for `SubagentTranscriptStore`.
pub struct SubagentTranscriptStoreOptions {
    pub max_per_chat: usize,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl Default for SubagentTranscriptStoreOptions {
    fn default() -> Self {
        Self { max_per_chat: DEFAULT_TRANSCRIPT_MAX_PER_CHAT, now: None }
    }
}

/// Private per-chat transcript store (`createSubagentTranscriptStore`).
/// Stores `subagent-transcripts/<sha256(chatId)>/<runId>.json` with `0o700`/`0o600` modes,
/// `O_NOFOLLOW`, bounded per-chat pruning, stale `.tmp` cleanup, and chat deletion fencing.
pub struct SubagentTranscriptStore {
    root_dir: PathBuf,
    max_per_chat: usize,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    deleted_chats: Mutex<HashSet<String>>,
}

impl SubagentTranscriptStore {
    pub fn new(user_data_dir: impl Into<PathBuf>, options: SubagentTranscriptStoreOptions) -> Self {
        let now =
            options.now.unwrap_or_else(|| Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())));
        Self {
            root_dir: user_data_dir.into().join(SUBAGENT_TRANSCRIPTS_DIRECTORY),
            max_per_chat: options.max_per_chat.max(1),
            now,
            deleted_chats: Mutex::new(HashSet::new()),
        }
    }

    fn chat_bucket(&self, chat_id: &str) -> PathBuf {
        let mut h = Sha256::new();
        h.update(chat_id.as_bytes());
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        self.root_dir.join(hex)
    }

    fn is_deleted(&self, chat_id: &str) -> bool {
        self.deleted_chats.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(chat_id)
    }

    pub async fn write(&self, chat_id: &str, transcript: &SubagentTranscriptV1) -> Result<(), String> {
        if !is_safe_subagent_identifier(chat_id)
            || !is_safe_subagent_identifier(&transcript.run_id)
            || validate_subagent_transcript(transcript).is_none()
        {
            return Err("Invalid subagent transcript or identifier.".to_owned());
        }
        if self.is_deleted(chat_id) {
            return Ok(());
        }
        let bucket = self.chat_bucket(chat_id);
        std::fs::create_dir_all(&self.root_dir).map_err(|e| e.to_string())?;
        set_private_dir_mode(&self.root_dir)?;
        std::fs::create_dir_all(&bucket).map_err(|e| e.to_string())?;
        set_private_dir_mode(&bucket)?;

        let payload = serde_json::to_vec(transcript).map_err(|e| e.to_string())?;
        if payload.len() > MAX_SUBAGENT_TRANSCRIPT_BYTES {
            return Err("Subagent transcript exceeds maximum size.".to_owned());
        }
        let tmp_name = format!(".{}.json.{}.tmp", transcript.run_id, Uuid::new_v4());
        let tmp_path = bucket.join(&tmp_name);
        let target_path = bucket.join(format!("{}.json", transcript.run_id));
        let fd = openat(
            rustix::fs::CWD,
            &tmp_path,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map_err(|e| e.to_string())?;
        let mut file = std::fs::File::from(fd);
        file.write_all(&payload).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);

        // Re-check chat deletion fence right before publish.
        if self.is_deleted(chat_id) {
            drop(std::fs::remove_file(&tmp_path));
            return Ok(());
        }
        std::fs::rename(&tmp_path, &target_path).map_err(|e| {
            drop(std::fs::remove_file(&tmp_path));
            e.to_string()
        })?;
        // Best-effort cleanup of stale .tmp files and per-chat count cap.
        drop(self.prune_bucket(&bucket));
        Ok(())
    }

    pub async fn read(&self, chat_id: &str, run_id: &str) -> Result<Option<SubagentTranscriptV1>, String> {
        if !is_safe_subagent_identifier(chat_id) || !is_safe_subagent_identifier(run_id) {
            return Ok(None);
        }
        if self.is_deleted(chat_id) {
            return Ok(None);
        }
        let target = self.chat_bucket(chat_id).join(format!("{run_id}.json"));
        let fd = match openat(
            rustix::fs::CWD,
            &target,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(_) => return Ok(None),
        };
        let mut file = std::fs::File::from(fd);
        let mut bytes = Vec::new();
        if std::io::Read::read_to_end(&mut file, &mut bytes).is_err() || bytes.len() > MAX_SUBAGENT_TRANSCRIPT_BYTES {
            return Ok(None);
        }
        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return Ok(None);
        };
        let Some(parsed) = parse_subagent_transcript(&val) else {
            return Ok(None);
        };
        if parsed.run_id != run_id {
            return Ok(None);
        }
        Ok(Some(parsed))
    }

    pub async fn delete_chat(&self, chat_id: &str) -> Result<(), String> {
        if !is_safe_subagent_identifier(chat_id) {
            return Ok(());
        }
        self.deleted_chats.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(chat_id.to_owned());
        let bucket = self.chat_bucket(chat_id);
        match std::fs::remove_dir_all(&bucket) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn prune_bucket(&self, bucket: &Path) -> Result<(), String> {
        let now_ms = (self.now)();
        let entries = std::fs::read_dir(bucket).map_err(|e| e.to_string())?;
        let mut transcripts: Vec<(PathBuf, i64)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as i64);
            if name.starts_with('.') && name.ends_with(".tmp") {
                if now_ms - mtime_ms >= STALE_TMP_AGE_MS {
                    drop(std::fs::remove_file(&path));
                }
            } else if name.ends_with(".json") {
                transcripts.push((path, mtime_ms));
            }
        }
        if transcripts.len() > self.max_per_chat {
            transcripts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (stale_path, _) in transcripts.into_iter().skip(self.max_per_chat) {
                drop(std::fs::remove_file(stale_path));
            }
        }
        Ok(())
    }
}

fn set_private_dir_mode(dir: &Path) -> Result<(), String> {
    let fd = openat(
        rustix::fs::CWD,
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    fchmod(&fd, Mode::from_raw_mode(0o700)).map_err(|e| e.to_string())?;
    Ok(())
}

pub type TranscriptUpdatePublisher = Arc<dyn Fn(SubagentTranscriptUpdateV1, &str) + Send + Sync>;

/// Sink adapter connecting a `SubagentTranscriptRecorder` to a `SubagentTranscriptStore` + optional
/// live update publisher (`createSubagentTranscriptFactory`).
pub struct StoreBackedTranscriptSink {
    pub store: Arc<SubagentTranscriptStore>,
    pub chat_id: String,
    pub publish_cb: Option<TranscriptUpdatePublisher>,
}

impl SubagentTranscriptSink for StoreBackedTranscriptSink {
    fn persist<'a>(
        &'a self,
        transcript: SubagentTranscriptV1,
        _is_final: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move { self.store.write(&self.chat_id, &transcript).await })
    }

    fn publish(&self, update: SubagentTranscriptUpdateV1) {
        if let Some(ref cb) = self.publish_cb {
            cb(update, &self.chat_id);
        }
    }
}

/// One helper conversation's final save still in progress (`pendingTranscriptSaves` entry). Settled
/// exactly once, like the TS promise: when the save finishes, or when its task is dropped because its
/// runtime shut down (TS `Promise.allSettled` never waits on a save that can no longer settle).
struct PendingTranscriptSave {
    done: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
}

impl PendingTranscriptSave {
    fn new() -> Self {
        Self { done: std::sync::atomic::AtomicBool::new(false), notify: tokio::sync::Notify::new() }
    }

    fn settled(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::Acquire)
    }

    fn settle(&self) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
        self.notify.notify_waiters();
    }

    /// Waits until settled. The waiter is registered before the flag is read, so a settle between
    /// the read and the await is never lost.
    async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.settled() {
                return;
            }
            notified.await;
        }
    }
}

/// Removes a save from the process-wide set and settles it when its task ends, however it ends.
struct PendingTranscriptSaveGuard(Arc<PendingTranscriptSave>);

impl Drop for PendingTranscriptSaveGuard {
    fn drop(&mut self) {
        GLOBAL_PENDING_TRANSCRIPTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|n| !Arc::ptr_eq(n, &self.0));
        self.0.settle();
    }
}

/// Every helper conversation's final save still in progress, in any chat or Bot
/// (`pendingTranscriptSaves`).
static GLOBAL_PENDING_TRANSCRIPTS: std::sync::LazyLock<Mutex<Vec<Arc<PendingTranscriptSave>>>> =
    std::sync::LazyLock::new(|| Mutex::new(Vec::new()));

async fn wait_for_transcript_saves(pending: impl Fn() -> Vec<Arc<PendingTranscriptSave>>) {
    loop {
        let waiters = pending();
        if waiters.is_empty() {
            break;
        }
        for w in waiters {
            w.wait().await;
        }
    }
}

/// Waits for every in-flight subagent transcript final save across all supervisors
/// (`flushPendingSubagentTranscripts`).
pub async fn flush_pending_subagent_transcripts() {
    wait_for_transcript_saves(|| {
        GLOBAL_PENDING_TRANSCRIPTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|w| !w.settled())
            .cloned()
            .collect()
    })
    .await;
}

/// Manages live transcript recorders across child runs so final saves run asynchronously without
/// delaying the child's result, while `flush()` waits for every in-flight final save
/// (`SubagentTranscriptRecordings`).
pub struct SubagentTranscriptRecordings {
    live: Mutex<HashMap<String, Arc<SubagentTranscriptRecorder>>>,
    pending: Mutex<Vec<Arc<PendingTranscriptSave>>>,
}

impl Default for SubagentTranscriptRecordings {
    fn default() -> Self {
        Self::new()
    }
}

impl SubagentTranscriptRecordings {
    pub fn new() -> Self {
        Self { live: Mutex::new(HashMap::new()), pending: Mutex::new(Vec::new()) }
    }

    pub fn register(&self, run_id: impl Into<String>, recorder: Arc<SubagentTranscriptRecorder>) {
        self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(run_id.into(), recorder);
    }

    /// Closes a child's recording asynchronously without blocking the caller.
    pub fn settle(&self, run_id: &str, status: SubagentTranscriptFinishStatus) {
        let recorder = self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(run_id);
        let Some(recorder) = recorder else {
            return;
        };
        let done = Arc::new(PendingTranscriptSave::new());
        {
            let mut pending = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            pending.retain(|n| !n.settled());
            pending.push(done.clone());
        }
        GLOBAL_PENDING_TRANSCRIPTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(done.clone());
        let guard = PendingTranscriptSaveGuard(done);
        tokio::spawn(async move {
            let _guard = guard;
            recorder.finish(status).await;
        });
    }

    /// Waits for every in-flight final save to finish, or up to `wait_ms` when bounded.
    pub async fn flush_with_wait(&self, wait_ms: Option<u64>) {
        let wait_all = wait_for_transcript_saves(|| {
            let mut guard = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.retain(|n| !n.settled());
            guard.clone()
        });
        match wait_ms {
            Some(ms) => {
                drop(tokio::time::timeout(std::time::Duration::from_millis(ms), wait_all).await);
            }
            None => wait_all.await,
        }
    }

    /// Waits for every in-flight final save to finish.
    pub async fn flush(&self) {
        self.flush_with_wait(None).await;
    }
}
