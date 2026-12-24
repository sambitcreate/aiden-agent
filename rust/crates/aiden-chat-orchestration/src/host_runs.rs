//! `main/services/host-run-registry.ts` (the attention half): every generation run the host
//! started, whoever started it, with the approval and question prompts it is waiting on.
//!
//! The full registry journals each run's events for paired devices. The desktop window needs the
//! attention view of it: which run a chat is on, what it is waiting for and since when, and a
//! change notification the Inbox and Dock badge can listen to. Events are still sequenced and the
//! prompt payloads bounded, as the TS registry does, so a prompt cannot grow without bound.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_composer_core::ask_user_question::{AskUserQuestion, parse_ask_user_questions};
use aiden_json::{Object, Value};

/// `MAX_PROMPT_ID_LENGTH`.
pub const MAX_PROMPT_ID_LENGTH: usize = 128;
/// `MAX_APPROVAL_SUMMARY_LENGTH`.
pub const MAX_APPROVAL_SUMMARY_LENGTH: usize = 2_000;
/// `DEFAULT_MAX_RUNS`.
pub const DEFAULT_MAX_RUNS: usize = 128;
/// `DEFAULT_TERMINAL_RETENTION_MS`.
pub const DEFAULT_TERMINAL_RETENTION_MS: f64 = 10.0 * 60.0 * 1_000.0;
/// `DEFAULT_MAX_RESOLUTIONS`.
pub const DEFAULT_MAX_RESOLUTIONS: usize = 512;
/// `DEFAULT_RESOLUTION_RETENTION_MS`.
pub const DEFAULT_RESOLUTION_RETENTION_MS: f64 = 10.0 * 60.0 * 1_000.0;
/// The default approval summary when the caller sent none (`"Aiden needs approval."`).
pub const DEFAULT_APPROVAL_SUMMARY: &str = "Aiden needs approval.";

/// `HostRunOrigin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRunOrigin {
    /// The desktop window's composer.
    Renderer,
    /// A paired device.
    Remote,
    /// A headless run (`aiden serve`, a routine).
    Headless,
}

impl HostRunOrigin {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Renderer => "renderer",
            Self::Remote => "remote",
            Self::Headless => "headless",
        }
    }

    /// `parseHostRunOrigin`-style lenient parse; an unknown spelling is a renderer run.
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("remote") => Self::Remote,
            Some("headless") => Self::Headless,
            _ => Self::Renderer,
        }
    }
}

/// `HostRunState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRunState {
    /// Running, waiting on nothing.
    Working,
    /// Waiting on an approval.
    NeedsApproval,
    /// Waiting on an answer.
    NeedsInput,
    /// Finished normally.
    Done,
    /// Failed.
    Failed,
    /// Cancelled by a person or a lifecycle.
    Cancelled,
}

impl HostRunState {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::NeedsApproval => "needs_approval",
            Self::NeedsInput => "needs_input",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether the run is over.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// `HostRunSummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostRunSummary {
    /// The run.
    pub run_id: String,
    /// Its chat.
    pub chat_id: String,
    /// Who started it.
    pub origin: HostRunOrigin,
    /// Its state.
    pub state: HostRunState,
    /// When it started (epoch ms).
    pub started_at: f64,
    /// When it last changed (epoch ms).
    pub updated_at: f64,
    /// Its newest event sequence.
    pub last_sequence: f64,
    /// Pending approval ids, arrival order.
    pub pending_approval_ids: Vec<String>,
    /// Pending question ids, arrival order.
    pub pending_question_ids: Vec<String>,
}

/// A prompt still waiting for an answer, as it was journaled (`HostRunPendingPrompt`).
#[derive(Debug, Clone, PartialEq)]
pub struct HostRunPendingPrompt {
    /// `approval_required` or `question_required`.
    pub r#type: String,
    /// The bounded journaled payload.
    pub payload: Object,
}

/// How a prompt settled (`HostRunPromptResolution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRunPromptResolution {
    /// An approval.
    Approval {
        /// `allow`, `deny`, `expired` or `cancelled`.
        decision: &'static str,
    },
    /// A question.
    Question {
        /// `answered`, `expired` or `cancelled`.
        outcome: &'static str,
    },
}

/// A recently resolved prompt (`HostRunResolvedPrompt`).
#[derive(Debug, Clone, PartialEq)]
pub struct HostRunResolvedPrompt {
    /// The run it belonged to.
    pub run_id: String,
    /// The prompt.
    pub prompt_id: String,
    /// How it settled.
    pub resolution: HostRunPromptResolution,
    /// When (epoch ms).
    pub resolved_at: f64,
}

/// The change listener (`onChange`).
pub type HostRunListener = Arc<dyn Fn(&HostRunSummary, bool) + Send + Sync>;

struct RunRecord {
    summary_ids: RunIds,
    started_at: f64,
    updated_at: f64,
    last_sequence: f64,
    state: HostRunState,
    origin: HostRunOrigin,
    pending_approval_ids: Vec<String>,
    pending_question_ids: Vec<String>,
    prompts: HashMap<String, HostRunPendingPrompt>,
    prompt_raised_at: HashMap<String, f64>,
}

struct RunIds {
    run_id: String,
    chat_id: String,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `promptId(value)`: a non-empty string of at most [`MAX_PROMPT_ID_LENGTH`] characters.
pub fn prompt_id(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let length = text.encode_utf16().count();
    (length > 0 && length <= MAX_PROMPT_ID_LENGTH).then(|| text.to_owned())
}

fn bounded_text(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value?.as_str()?;
    let mut out = String::new();
    for (count, character) in text.chars().enumerate() {
        if count >= max {
            break;
        }
        let control = character.is_control() && !matches!(character, '\n' | '\t');
        out.push(if control { ' ' } else { character });
    }
    Some(out)
}

fn question_payload(payload: &Object, id: &str) -> Option<HostRunPendingPrompt> {
    let questions = parse_ask_user_questions(payload.get("questions")?)?;
    let tool_call_id = bounded_text(payload.get("toolCallId"), MAX_PROMPT_ID_LENGTH)?;
    if tool_call_id.is_empty() {
        return None;
    }
    let mut journaled = Object::new();
    journaled.insert("promptId", id.into());
    journaled.insert("questions", Value::Array(questions.iter().map(question_value).collect()));
    journaled.insert("toolCallId", tool_call_id.into());
    if let Some(deadline) = payload.get("expiresAt").and_then(Value::as_str) {
        journaled.insert("expiresAt", deadline.into());
    }
    Some(HostRunPendingPrompt { r#type: "question_required".to_owned(), payload: journaled })
}

/// One question as `chat:questionnaire` journals it (`AskUserQuestionV1`).
pub fn question_value(question: &AskUserQuestion) -> Value {
    let mut object = Object::new();
    object.insert("question", question.question.clone().into());
    object.insert("header", question.header.clone().into());
    object.insert("multiSelect", question.multi_select.into());
    object.insert(
        "options",
        Value::Array(
            question
                .options
                .iter()
                .map(|option| {
                    let mut entry = Object::new();
                    entry.insert("label", option.label.clone().into());
                    entry.insert("description", option.description.clone().into());
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
    Value::Object(object)
}

fn approval_payload(payload: &Object, id: &str) -> HostRunPendingPrompt {
    let mut journaled = Object::new();
    journaled.insert("approvalId", id.into());
    journaled.insert(
        "summary",
        bounded_text(payload.get("summary"), MAX_APPROVAL_SUMMARY_LENGTH)
            .filter(|summary| !summary.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_APPROVAL_SUMMARY.to_owned())
            .into(),
    );
    if let Some(tool_call_id) = bounded_text(payload.get("toolCallId"), MAX_PROMPT_ID_LENGTH) {
        journaled.insert("toolCallId", tool_call_id.into());
    }
    if let Some(tool_name) = bounded_text(payload.get("toolName"), 120) {
        journaled.insert("toolName", tool_name.into());
    }
    // `knownScopes(payload.scopes)` (`host-run-registry.ts:190`): preserve allowlisted scopes.
    if let Some(scopes) = payload.get("scopes").and_then(Value::as_array) {
        let mut known = Vec::new();
        for scope in scopes.iter().filter_map(Value::as_str) {
            if matches!(scope, "once" | "chat" | "workspace" | "always") && !known.iter().any(|s| s == scope) {
                known.push(scope.to_owned());
            }
        }
        if !known.is_empty() {
            journaled.insert("scopes", Value::Array(known.into_iter().map(Value::from).collect()));
        }
    }
    HostRunPendingPrompt { r#type: "approval_required".to_owned(), payload: journaled }
}

/// `HostRunRegistry`'s attention half.
pub struct HostRunRegistry {
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    runs: Mutex<BTreeMap<String, RunRecord>>,
    prompt_runs: Mutex<HashMap<String, String>>,
    resolutions: Mutex<Vec<(String, HostRunResolvedPrompt)>>,
    listeners: Arc<Mutex<Vec<(u64, HostRunListener)>>>,
    next_listener: std::sync::atomic::AtomicU64,
    max_runs: usize,
    max_resolutions: usize,
    resolution_retention_ms: f64,
    terminal_retention_ms: f64,
}

impl std::fmt::Debug for HostRunRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostRunRegistry").field("runs", &lock(&self.runs).len()).finish_non_exhaustive()
    }
}

/// `cancelledProjection`: a terminal event of a stopped run says so itself or in its timeline.
fn is_cancelled(payload: &Object) -> bool {
    payload.get("cancelled").and_then(Value::as_bool) == Some(true)
        || payload.get("timeline").and_then(|timeline| timeline.get("status")).and_then(Value::as_str)
            == Some("cancelled")
}

impl HostRunRegistry {
    /// A registry reading time from `now`.
    pub fn new(now: Arc<dyn Fn() -> f64 + Send + Sync>) -> Self {
        Self {
            now,
            runs: Mutex::default(),
            prompt_runs: Mutex::default(),
            resolutions: Mutex::default(),
            listeners: Arc::default(),
            next_listener: std::sync::atomic::AtomicU64::new(0),
            max_runs: DEFAULT_MAX_RUNS,
            max_resolutions: DEFAULT_MAX_RESOLUTIONS,
            resolution_retention_ms: DEFAULT_RESOLUTION_RETENTION_MS,
            terminal_retention_ms: DEFAULT_TERMINAL_RETENTION_MS,
        }
    }

    /// `maxRuns`: how many runs are kept before the oldest is dropped.
    pub fn with_max_runs(mut self, max_runs: usize) -> Self {
        self.max_runs = max_runs.max(1);
        self
    }

    fn now(&self) -> f64 {
        (self.now)()
    }

    /// `begin({ runId, chatId, origin })`.
    pub fn begin(&self, run_id: &str, chat_id: &str, origin: HostRunOrigin) {
        self.prune_expired();
        if lock(&self.runs).contains_key(run_id) {
            return;
        }
        while lock(&self.runs).len() >= self.max_runs {
            let Some(victim) = self.oldest_evictable() else { break };
            self.remove(&victim);
        }
        let now = self.now();
        let record = RunRecord {
            summary_ids: RunIds { run_id: run_id.to_owned(), chat_id: chat_id.to_owned() },
            started_at: now,
            updated_at: now,
            last_sequence: 1.0,
            state: HostRunState::Working,
            origin,
            pending_approval_ids: Vec::new(),
            pending_question_ids: Vec::new(),
            prompts: HashMap::new(),
            prompt_raised_at: HashMap::new(),
        };
        lock(&self.runs).insert(run_id.to_owned(), record);
        self.notify(run_id, false);
    }

    /// `publish(runId, channel, payload)`: an approval or question is journaled and waits; a
    /// terminal channel settles the run. Anything else only marks the run updated.
    pub fn publish(&self, run_id: &str, channel: &str, payload: &Value) {
        self.prune_expired();
        let Some(state) = lock(&self.runs).get(run_id).map(|run| run.state) else { return };
        if state.is_terminal() {
            return;
        }
        let payload = payload.as_object().cloned().unwrap_or_default();
        match channel {
            "chat:approval" => {
                let Some(id) = prompt_id(payload.get("approvalId")) else { return };
                if lock(&self.prompt_runs).contains_key(&id) {
                    return;
                }
                let prompt = approval_payload(&payload, &id);
                let now = self.now();
                {
                    let mut prompt_runs = lock(&self.prompt_runs);
                    prompt_runs.insert(id.clone(), run_id.to_owned());
                    if let Some(run) = lock(&self.runs).get_mut(run_id) {
                        run.pending_approval_ids.push(id.clone());
                        run.prompts.insert(id.clone(), prompt);
                        run.prompt_raised_at.insert(id.clone(), now);
                    }
                }
                self.commit(run_id, false);
            }
            "chat:questionnaire" => {
                let Some(id) = prompt_id(payload.get("promptId")) else { return };
                if lock(&self.prompt_runs).contains_key(&id) {
                    return;
                }
                let Some(prompt) = question_payload(&payload, &id) else { return };
                let now = self.now();
                {
                    let mut prompt_runs = lock(&self.prompt_runs);
                    prompt_runs.insert(id.clone(), run_id.to_owned());
                    if let Some(run) = lock(&self.runs).get_mut(run_id) {
                        run.pending_question_ids.push(id.clone());
                        run.prompts.insert(id.clone(), prompt);
                        run.prompt_raised_at.insert(id.clone(), now);
                    }
                }
                self.commit(run_id, false);
            }
            outcome => {
                let terminal = match outcome {
                    "chat:done" | "chat:error" if is_cancelled(&payload) => Some(HostRunState::Cancelled),
                    "chat:done" => Some(HostRunState::Done),
                    "chat:error" => Some(HostRunState::Failed),
                    _ => None,
                };
                let mut attention_changed = false;
                if let Some(state) = terminal {
                    let mut prompt_runs = lock(&self.prompt_runs);
                    if let Some(run) = lock(&self.runs).get_mut(run_id) {
                        for id in run.pending_approval_ids.iter().chain(run.pending_question_ids.iter()) {
                            prompt_runs.remove(id);
                        }
                        attention_changed =
                            !run.pending_approval_ids.is_empty() || !run.pending_question_ids.is_empty();
                        run.pending_approval_ids.clear();
                        run.pending_question_ids.clear();
                        run.prompts.clear();
                        run.prompt_raised_at.clear();
                        run.state = state;
                    }
                }
                self.commit(run_id, attention_changed);
            }
        }
    }

    /// `settle(runId)`: the run ended without reporting an outcome.
    pub fn settle(&self, run_id: &str) {
        let Some(state) = lock(&self.runs).get(run_id).map(|run| run.state) else { return };
        if state.is_terminal() {
            return;
        }
        let mut prompt_runs = lock(&self.prompt_runs);
        let mut attention_changed = false;
        if let Some(run) = lock(&self.runs).get_mut(run_id) {
            for id in run.pending_approval_ids.iter().chain(run.pending_question_ids.iter()) {
                prompt_runs.remove(id);
            }
            attention_changed = !run.pending_approval_ids.is_empty() || !run.pending_question_ids.is_empty();
            run.pending_approval_ids.clear();
            run.pending_question_ids.clear();
            run.prompts.clear();
            run.prompt_raised_at.clear();
            run.state = HostRunState::Failed;
        }
        drop(prompt_runs);
        self.commit(run_id, attention_changed);
    }

    /// `resolveAttention(id, resolution)`: the prompt was answered, withdrawn or expired.
    pub fn resolve_attention(&self, id: &str, resolution: Option<HostRunPromptResolution>) {
        let Some(run_id) = lock(&self.prompt_runs).remove(id) else { return };
        let removed = {
            let mut runs = lock(&self.runs);
            let Some(run) = runs.get_mut(&run_id) else { return };
            run.prompts.remove(id);
            run.prompt_raised_at.remove(id);
            let approval = run.pending_approval_ids.iter().position(|pending| pending == id);
            if let Some(index) = approval {
                run.pending_approval_ids.remove(index);
            }
            let question = run.pending_question_ids.iter().position(|pending| pending == id);
            if let Some(index) = question {
                run.pending_question_ids.remove(index);
            }
            approval.is_some() || question.is_some()
        };
        if !removed {
            return;
        }
        self.remember(&run_id, id, resolution);
        self.commit(&run_id, true);
    }

    /// `runForPrompt(id)`: the run a pending or recently resolved prompt belongs to.
    pub fn run_for_prompt(&self, id: &str) -> Option<String> {
        self.prune_resolutions();
        if let Some(run_id) = lock(&self.prompt_runs).get(id) {
            return Some(run_id.clone());
        }
        lock(&self.resolutions)
            .iter()
            .rev()
            .find(|(prompt_id, _)| prompt_id == id)
            .map(|(_, resolved)| resolved.run_id.clone())
    }

    /// `pendingPrompt(id)`: a prompt that is still waiting, as journaled.
    pub fn pending_prompt(&self, id: &str) -> Option<HostRunPendingPrompt> {
        let run_id = lock(&self.prompt_runs).get(id).cloned()?;
        lock(&self.runs).get(&run_id)?.prompts.get(id).cloned()
    }

    /// `promptRaisedAt(id)`: when a still-waiting prompt was raised (epoch ms).
    pub fn prompt_raised_at(&self, id: &str) -> Option<f64> {
        let run_id = lock(&self.prompt_runs).get(id).cloned()?;
        lock(&self.runs).get(&run_id)?.prompt_raised_at.get(id).copied()
    }

    /// `resolution(id)`: the remembered settlement of a recently resolved prompt.
    pub fn resolution(&self, id: &str) -> Option<HostRunResolvedPrompt> {
        self.prune_resolutions();
        lock(&self.resolutions)
            .iter()
            .rev()
            .find(|(prompt_id, _)| prompt_id == id)
            .map(|(_, resolved)| resolved.clone())
    }

    /// `summary(runId)`.
    pub fn summary(&self, run_id: &str) -> Option<HostRunSummary> {
        self.prune_expired();
        lock(&self.runs).get(run_id).map(summarize)
    }

    /// `currentRunForChat(chatId)`: the chat's newest run.
    pub fn current_run_for_chat(&self, chat_id: &str) -> Option<HostRunSummary> {
        self.prune_expired();
        let runs = lock(&self.runs);
        let mut newest: Option<&RunRecord> = None;
        for run in runs.values() {
            if run.summary_ids.chat_id != chat_id {
                continue;
            }
            let replace = match newest {
                None => true,
                Some(previous) => {
                    run.started_at > previous.started_at
                        || (run.started_at == previous.started_at
                            && run.summary_ids.run_id > previous.summary_ids.run_id)
                }
            };
            if replace {
                newest = Some(run);
            }
        }
        newest.map(summarize)
    }

    /// `list()`: every retained run.
    pub fn list(&self) -> Vec<HostRunSummary> {
        self.prune_expired();
        lock(&self.runs).values().map(summarize).collect()
    }

    /// `onChange(listener)`: returns the unsubscribe.
    pub fn on_change(&self, listener: HostRunListener) -> Box<dyn FnOnce() + Send> {
        let id = self.next_listener.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        lock(&self.listeners).push((id, listener));
        let listeners = Arc::clone(&self.listeners);
        Box::new(move || {
            lock(&listeners).retain(|(listener_id, _)| *listener_id != id);
        })
    }

    /// `remove(runId)` (the registry drops a run; listeners hear `removed`).
    pub fn remove(&self, run_id: &str) {
        let removed = lock(&self.runs).remove(run_id);
        if let Some(run) = removed {
            let summary = summarize(&run);
            let mut prompt_runs = lock(&self.prompt_runs);
            for id in run.prompts.keys() {
                prompt_runs.remove(id);
            }
            drop(prompt_runs);
            self.notify_with(&summary, true);
        }
    }

    fn remember(&self, run_id: &str, prompt_id: &str, resolution: Option<HostRunPromptResolution>) {
        let Some(resolution) = resolution else { return };
        let at = self.now();
        let resolved = HostRunResolvedPrompt {
            run_id: run_id.to_owned(),
            prompt_id: prompt_id.to_owned(),
            resolution,
            resolved_at: at,
        };
        let mut resolutions = lock(&self.resolutions);
        resolutions.retain(|(id, _)| id != prompt_id);
        resolutions.push((prompt_id.to_owned(), resolved));
        self.prune_resolutions_locked(&mut resolutions);
    }

    fn prune_resolutions(&self) {
        let mut resolutions = lock(&self.resolutions);
        self.prune_resolutions_locked(&mut resolutions);
    }

    fn prune_resolutions_locked(&self, resolutions: &mut Vec<(String, HostRunResolvedPrompt)>) {
        let cutoff = self.now() - self.resolution_retention_ms;
        resolutions.retain(|(_, resolved)| resolved.resolved_at >= cutoff);
        while resolutions.len() > self.max_resolutions {
            resolutions.remove(0);
        }
    }

    fn prune_expired(&self) {
        let cutoff = self.now() - self.terminal_retention_ms;
        let expired: Vec<String> = lock(&self.runs)
            .values()
            .filter(|run| run.state.is_terminal() && run.updated_at < cutoff)
            .map(|run| run.summary_ids.run_id.clone())
            .collect();
        for run_id in expired {
            self.remove(&run_id);
        }
        self.prune_resolutions();
    }

    /// The least recently changed ended run, else the least recently changed live one.
    fn oldest_evictable(&self) -> Option<String> {
        let runs = lock(&self.runs);
        let any_terminal = runs.values().any(|run| run.state.is_terminal());
        runs.values()
            .filter(|run| !any_terminal || run.state.is_terminal())
            .min_by(|left, right| left.updated_at.partial_cmp(&right.updated_at).unwrap_or(std::cmp::Ordering::Equal))
            .map(|run| run.summary_ids.run_id.clone())
    }

    /// Settle the run's state from its prompts, sequence the change and wake listeners.
    fn commit(&self, run_id: &str, attention_changed: bool) {
        let mut runs = lock(&self.runs);
        let Some(run) = runs.get_mut(run_id) else { return };
        let previous = run.state;
        run.last_sequence += 1.0;
        run.updated_at = self.now();
        if !run.state.is_terminal() {
            run.state = if !run.pending_approval_ids.is_empty() {
                HostRunState::NeedsApproval
            } else if !run.pending_question_ids.is_empty() {
                HostRunState::NeedsInput
            } else {
                HostRunState::Working
            };
        }
        // `publish` and `settle` set a terminal state before this runs, once per run, so a
        // terminal run here has just ended and its listeners must hear it.
        let state_changed = run.state != previous || run.state.is_terminal();
        drop(runs);
        if attention_changed || state_changed {
            self.notify(run_id, false);
        }
    }

    fn notify(&self, run_id: &str, removed: bool) {
        let summary = lock(&self.runs).get(run_id).map(summarize);
        if let Some(summary) = summary {
            self.notify_with(&summary, removed);
        }
    }

    fn notify_with(&self, summary: &HostRunSummary, removed: bool) {
        let listeners: Vec<HostRunListener> =
            lock(&self.listeners).iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            listener(summary, removed);
        }
    }
}

fn summarize(run: &RunRecord) -> HostRunSummary {
    HostRunSummary {
        run_id: run.summary_ids.run_id.clone(),
        chat_id: run.summary_ids.chat_id.clone(),
        origin: run.origin,
        state: run.state,
        started_at: run.started_at,
        updated_at: run.updated_at,
        last_sequence: run.last_sequence,
        pending_approval_ids: run.pending_approval_ids.clone(),
        pending_question_ids: run.pending_question_ids.clone(),
    }
}
