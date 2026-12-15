//! Linked Open Work execution inspection, per-input Stop, and evidence reading
//! (`main/services/bot-open-work/stop.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Inspection result for a linked submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotLinkedWorkInspection {
    /// Queued in inbox.
    Queued,
    /// Actively running.
    Running {
        /// Task id.
        task_id: String,
        /// All input submission ids in this run.
        input_submission_ids: Vec<String>,
    },
    /// Interrupted (paused scheduler).
    Interrupted {
        /// Task id.
        task_id: String,
        /// All input submission ids in this run.
        input_submission_ids: Vec<String>,
    },
    /// Terminal (`done` or `unanswered`).
    Terminal {
        /// Optional terminal answer entry id.
        result_entry_id: Option<String>,
        /// Whether stopped/aborted.
        stopped: bool,
    },
    /// Submission missing or belongs to another conversation.
    Missing,
}

/// Outcome of a single-source linked Stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotLinkedWorkStopOutcome {
    /// Stopped/aborted.
    Stopped,
    /// Already finished normally.
    AlreadyFinished,
    /// Not running or missing.
    NotRunning,
    /// Active run contains multiple inputs; refused per-input Stop.
    MixedInputs,
    /// Stop could not be confirmed (e.g. paused scheduler).
    Uncertain,
}

impl BotLinkedWorkStopOutcome {
    /// Wire state string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::AlreadyFinished => "already_finished",
            Self::NotRunning => "not_running",
            Self::MixedInputs => "mixed_inputs",
            Self::Uncertain => "uncertain",
        }
    }
}

/// Bounded evidence text read from an owned submission's source or terminal result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotLinkedWorkEvidence {
    /// Submission id.
    pub submission_id: String,
    /// Entry id.
    pub entry_id: String,
    /// Bounded UTF-8 text (max 32 KiB).
    pub text: String,
    /// Whether `text` was truncated.
    pub truncated: bool,
    /// Optional timestamp.
    pub created_at: Option<i64>,
}

/// Execution port used by [`crate::open_work::BotOpenWorkService`].
pub trait BotLinkedWorkExecutionPort: Send + Sync {
    /// Inspect linked execution for `(bot_id, submission_id)`.
    fn inspect(&self, bot_id: &str, submission_id: &str) -> Result<BotLinkedWorkInspection, String>;
    /// Stop linked execution for `(bot_id, submission_id)`.
    fn stop(
        &self,
        bot_id: &str,
        submission_id: &str,
        intent_id: Option<&str>,
    ) -> Result<BotLinkedWorkStopOutcome, String>;
    /// Read bounded evidence (`"source"` or `"result"`).
    fn evidence(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _kind: &str,
    ) -> Result<Option<BotLinkedWorkEvidence>, String> {
        Ok(None)
    }
}

/// Options for [`stop_linked_bot_work`].
pub struct BotLinkedWorkStopOptions<'a> {
    /// Stable stop intent id for idempotent boundary write.
    pub intent_id: Option<&'a str>,
    /// Callback deciding whether queued inputs may continue after stopping the active one.
    pub may_continue: Option<&'a dyn Fn() -> bool>,
}

// ---------------------------------------------------------------------------
// Deterministic in-process LinkedWorkHarness mirroring Pi Durable semantics
// ---------------------------------------------------------------------------

/// Status of a submission in [`LinkedWorkHarness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessSubmissionStatus {
    /// Waiting in inbox.
    Queued,
    /// Placed in active run.
    Placed,
    /// Finished with answer.
    Done,
    /// Aborted or spending-refused.
    Unanswered,
}

/// Persisted submission record in [`LinkedWorkHarness`].
#[derive(Debug, Clone)]
pub struct HarnessSubmission {
    /// Submission id.
    pub id: u64,
    /// Conversation id.
    pub conversation_id: u64,
    /// Request id.
    pub request_id: String,
    /// Status.
    pub status: HarnessSubmissionStatus,
    /// Reason if unanswered (`"aborted"` / `"spending"`).
    pub reason: Option<String>,
    /// Original user entry id.
    pub entry_id: u64,
    /// Terminal answer entry id.
    pub answer_entry_id: Option<u64>,
}

/// Persisted entry in [`LinkedWorkHarness`].
#[derive(Debug, Clone)]
pub struct HarnessEntry {
    /// Entry id.
    pub id: u64,
    /// Entry kind.
    pub kind: String,
    /// Role (`"user"` or `"assistant"`).
    pub role: String,
    /// Text content.
    pub text: String,
    /// Timestamp.
    pub timestamp: i64,
}

/// Task record in [`LinkedWorkHarness`].
#[derive(Debug, Clone)]
pub struct HarnessTask {
    /// Task id.
    pub id: u64,
    /// Task kind (`"run"` or `"compaction"`).
    pub kind: String,
    /// Status (`"running"`, `"pending"`, `"terminal"`).
    pub status: String,
    /// Whether abort was requested.
    pub abort_requested: bool,
    /// Input submission ids bound to this run.
    pub input_submission_ids: Vec<u64>,
}

struct HarnessInner {
    scheduling: String, // "running" | "paused"
    next_id: u64,
    submissions: HashMap<u64, HarnessSubmission>,
    entries: HashMap<u64, HarnessEntry>,
    tasks: HashMap<u64, HarnessTask>,
    active_run_by_conv: HashMap<u64, u64>, // conv_id -> task_id
    inbox_by_conv: HashMap<u64, Vec<u64>>, // conv_id -> queued submission ids
    write_requests: HashSet<String>,
    model_calls: usize,
    answers: Vec<String>,
    spending_refusal: Arc<Mutex<Option<String>>>,
}

/// Deterministic in-memory harness modelling Pi Durable's run/inbox/compaction/pause lifecycle.
#[derive(Clone)]
pub struct LinkedWorkHarness {
    inner: Arc<Mutex<HarnessInner>>,
}

impl LinkedWorkHarness {
    /// Create a new running harness with scripted model answers.
    pub fn new(answers: Vec<String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HarnessInner {
                scheduling: "running".to_owned(),
                next_id: 1,
                submissions: HashMap::new(),
                entries: HashMap::new(),
                tasks: HashMap::new(),
                active_run_by_conv: HashMap::new(),
                inbox_by_conv: HashMap::new(),
                write_requests: HashSet::new(),
                model_calls: 0,
                answers,
                spending_refusal: Arc::new(Mutex::new(None)),
            })),
        }
    }

    /// Set a spending refusal message (blocks subsequent queued runs before provider call).
    pub fn set_spending_refusal(&self, refusal: Option<String>) {
        *self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .spending_refusal
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = refusal;
    }

    /// Current scheduling state (`"running"` or `"paused"`).
    pub fn scheduling(&self) -> String {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).scheduling.clone()
    }

    /// Pause scheduler (simulating reopen of a persisted SQLite harness with pending tasks).
    pub fn pause(&self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).scheduling = "paused".to_owned();
    }

    /// Total model calls executed.
    pub fn model_calls(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).model_calls
    }

    /// Submit a user input (`when_busy`: `"followUp"` or `"steer"`).
    /// If `hold_running` is true, keeps the run in `running` state until `complete_active_run` or `stop_linked_bot_work`.
    pub fn submit_input(
        &self,
        conversation_id: u64,
        content: &str,
        request_id: &str,
        when_busy: Option<&str>,
        hold_running: bool,
    ) -> u64 {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let sub_id = st.next_id;
        st.next_id += 1;
        let entry_id = st.next_id;
        st.next_id += 1;
        st.entries.insert(
            entry_id,
            HarnessEntry {
                id: entry_id,
                kind: "pi.user".to_owned(),
                role: "user".to_owned(),
                text: content.to_owned(),
                timestamp: 1_000 + entry_id as i64,
            },
        );

        let active_task = st.active_run_by_conv.get(&conversation_id).copied();
        match active_task {
            Some(task_id) if when_busy == Some("steer") => {
                // Steer merges into the active run (mixed inputs!).
                st.submissions.insert(
                    sub_id,
                    HarnessSubmission {
                        id: sub_id,
                        conversation_id,
                        request_id: request_id.to_owned(),
                        status: HarnessSubmissionStatus::Placed,
                        reason: None,
                        entry_id,
                        answer_entry_id: None,
                    },
                );
                if let Some(task) = st.tasks.get_mut(&task_id) {
                    task.input_submission_ids.push(sub_id);
                }
            }
            Some(_) => {
                st.submissions.insert(
                    sub_id,
                    HarnessSubmission {
                        id: sub_id,
                        conversation_id,
                        request_id: request_id.to_owned(),
                        status: HarnessSubmissionStatus::Queued,
                        reason: None,
                        entry_id,
                        answer_entry_id: None,
                    },
                );
                st.inbox_by_conv.entry(conversation_id).or_default().push(sub_id);
            }
            None => {
                let task_id = st.next_id;
                st.next_id += 1;
                st.submissions.insert(
                    sub_id,
                    HarnessSubmission {
                        id: sub_id,
                        conversation_id,
                        request_id: request_id.to_owned(),
                        status: HarnessSubmissionStatus::Placed,
                        reason: None,
                        entry_id,
                        answer_entry_id: None,
                    },
                );
                st.model_calls += 1;
                st.tasks.insert(
                    task_id,
                    HarnessTask {
                        id: task_id,
                        kind: "run".to_owned(),
                        status: "running".to_owned(),
                        abort_requested: false,
                        input_submission_ids: vec![sub_id],
                    },
                );
                st.active_run_by_conv.insert(conversation_id, task_id);
                if !hold_running {
                    drop(st);
                    self.complete_active_run(conversation_id);
                }
            }
        }
        sub_id
    }

    /// Add a pending compaction task (for paused-reopen tests).
    pub fn add_pending_compaction(&self) -> u64 {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task_id = st.next_id;
        st.next_id += 1;
        st.tasks.insert(
            task_id,
            HarnessTask {
                id: task_id,
                kind: "compaction".to_owned(),
                status: "pending".to_owned(),
                abort_requested: false,
                input_submission_ids: Vec::new(),
            },
        );
        task_id
    }

    /// Append a context-reset write entry (does not erase original owned entries).
    pub fn write_context_reset(&self, text: &str) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entry_id = st.next_id;
        st.next_id += 1;
        st.entries.insert(
            entry_id,
            HarnessEntry {
                id: entry_id,
                kind: "proof.reset".to_owned(),
                role: "user".to_owned(),
                text: text.to_owned(),
                timestamp: 1_000 + entry_id as i64,
            },
        );
    }

    /// Complete the currently active run and drain queued follow-ups in order.
    pub fn complete_active_run(&self, conversation_id: u64) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task_id) = st.active_run_by_conv.remove(&conversation_id) {
            let answer_text = if st.answers.is_empty() { "done".to_owned() } else { st.answers.remove(0) };
            let ans_entry_id = st.next_id;
            st.next_id += 1;
            st.entries.insert(
                ans_entry_id,
                HarnessEntry {
                    id: ans_entry_id,
                    kind: "pi.assistant".to_owned(),
                    role: "assistant".to_owned(),
                    text: answer_text,
                    timestamp: 1_000 + ans_entry_id as i64,
                },
            );
            let inputs = if let Some(task) = st.tasks.get_mut(&task_id) {
                task.status = "terminal".to_owned();
                task.input_submission_ids.clone()
            } else {
                Vec::new()
            };
            for sid in inputs {
                if let Some(sub) = st.submissions.get_mut(&sid) {
                    sub.status = HarnessSubmissionStatus::Done;
                    sub.answer_entry_id = Some(ans_entry_id);
                }
            }
        }
        Self::drain_inbox_locked(&mut st, conversation_id);
    }

    fn drain_inbox_locked(st: &mut HarnessInner, conversation_id: u64) {
        if st.scheduling != "running" || st.active_run_by_conv.contains_key(&conversation_id) {
            return;
        }
        loop {
            let next_sub = st
                .inbox_by_conv
                .get_mut(&conversation_id)
                .and_then(|q| if q.is_empty() { None } else { Some(q.remove(0)) });
            let Some(sub_id) = next_sub else {
                break;
            };
            if st.spending_refusal.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                if let Some(sub) = st.submissions.get_mut(&sub_id) {
                    sub.status = HarnessSubmissionStatus::Unanswered;
                    sub.reason = Some("spending".to_owned());
                }
                continue;
            }
            st.model_calls += 1;
            let answer_text = if st.answers.is_empty() { "done".to_owned() } else { st.answers.remove(0) };
            let ans_entry_id = st.next_id;
            st.next_id += 1;
            st.entries.insert(
                ans_entry_id,
                HarnessEntry {
                    id: ans_entry_id,
                    kind: "pi.assistant".to_owned(),
                    role: "assistant".to_owned(),
                    text: answer_text,
                    timestamp: 1_000 + ans_entry_id as i64,
                },
            );
            if let Some(sub) = st.submissions.get_mut(&sub_id) {
                sub.status = HarnessSubmissionStatus::Done;
                sub.answer_entry_id = Some(ans_entry_id);
            }
        }
    }

    /// Read submission status.
    pub fn submission_status(&self, sub_id: u64) -> Option<HarnessSubmissionStatus> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).submissions.get(&sub_id).map(|s| s.status)
    }

    /// Read task record.
    pub fn get_task(&self, task_id: u64) -> Option<HarnessTask> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).tasks.get(&task_id).cloned()
    }
}

fn parse_submission_id(source: &str) -> Option<u64> {
    if source.is_empty() || source.starts_with('0') || !source.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    source.parse::<u64>().ok()
}

/// Passive inspection: reading a receipt never resumes a paused scheduler.
pub fn inspect_linked_bot_work(
    harness: &LinkedWorkHarness,
    conversation_id: u64,
    source: &str,
) -> BotLinkedWorkInspection {
    let Some(id) = parse_submission_id(source) else {
        return BotLinkedWorkInspection::Missing;
    };
    let st = harness.inner.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sub) = st.submissions.get(&id) else {
        return BotLinkedWorkInspection::Missing;
    };
    if sub.conversation_id != conversation_id {
        return BotLinkedWorkInspection::Missing;
    }
    match sub.status {
        HarnessSubmissionStatus::Queued => BotLinkedWorkInspection::Queued,
        HarnessSubmissionStatus::Done => BotLinkedWorkInspection::Terminal {
            result_entry_id: sub.answer_entry_id.map(|e| e.to_string()),
            stopped: false,
        },
        HarnessSubmissionStatus::Unanswered => BotLinkedWorkInspection::Terminal {
            result_entry_id: None,
            stopped: sub.reason.as_deref() == Some("aborted"),
        },
        HarnessSubmissionStatus::Placed => {
            let Some(&task_id) = st.active_run_by_conv.get(&conversation_id) else {
                return BotLinkedWorkInspection::Missing;
            };
            let Some(task) = st.tasks.get(&task_id) else {
                return BotLinkedWorkInspection::Missing;
            };
            if !task.input_submission_ids.contains(&id) {
                return BotLinkedWorkInspection::Missing;
            }
            let ids = task.input_submission_ids.iter().map(u64::to_string).collect();
            if st.scheduling == "paused" {
                BotLinkedWorkInspection::Interrupted { task_id: task_id.to_string(), input_submission_ids: ids }
            } else {
                BotLinkedWorkInspection::Running { task_id: task_id.to_string(), input_submission_ids: ids }
            }
        }
    }
}

/// Abort only `source`'s task or queued input; never abort unrelated queued inputs or resume a paused harness.
pub fn stop_linked_bot_work(
    harness: &LinkedWorkHarness,
    conversation_id: u64,
    source: &str,
    options: BotLinkedWorkStopOptions<'_>,
) -> BotLinkedWorkStopOutcome {
    let Some(id) = parse_submission_id(source) else {
        return BotLinkedWorkStopOutcome::NotRunning;
    };
    let state = inspect_linked_bot_work(harness, conversation_id, source);
    match state {
        BotLinkedWorkInspection::Missing => BotLinkedWorkStopOutcome::NotRunning,
        BotLinkedWorkInspection::Terminal { stopped, .. } => {
            if stopped {
                BotLinkedWorkStopOutcome::Stopped
            } else {
                BotLinkedWorkStopOutcome::AlreadyFinished
            }
        }
        BotLinkedWorkInspection::Queued => {
            let mut st = harness.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(q) = st.inbox_by_conv.get_mut(&conversation_id) {
                q.retain(|&x| x != id);
            }
            if let Some(sub) = st.submissions.get_mut(&id) {
                sub.status = HarnessSubmissionStatus::Unanswered;
                sub.reason = Some("aborted".to_owned());
            }
            BotLinkedWorkStopOutcome::Stopped
        }
        BotLinkedWorkInspection::Running { task_id, input_submission_ids }
        | BotLinkedWorkInspection::Interrupted { task_id, input_submission_ids } => {
            if input_submission_ids.len() != 1 || input_submission_ids[0] != source {
                return BotLinkedWorkStopOutcome::MixedInputs;
            }
            let Ok(tid) = task_id.parse::<u64>() else {
                return BotLinkedWorkStopOutcome::Uncertain;
            };
            let mut st = harness.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(task) = st.tasks.get_mut(&tid) {
                task.abort_requested = true;
            }
            if st.scheduling != "running" {
                // Paused harness: abort is persisted, cleanup cannot run until person resumes.
                return BotLinkedWorkStopOutcome::Uncertain;
            }
            // Running harness: settle task as terminal + aborted.
            if let Some(task) = st.tasks.get_mut(&tid) {
                task.status = "terminal".to_owned();
            }
            st.active_run_by_conv.remove(&conversation_id);
            if let Some(sub) = st.submissions.get_mut(&id) {
                sub.status = HarnessSubmissionStatus::Unanswered;
                sub.reason = Some("aborted".to_owned());
            }
            if let Some(intent_id) = options.intent_id
                && options.may_continue.is_some_and(|f| f())
                && st.write_requests.insert(format!("open-work-stop:{intent_id}"))
            {
                LinkedWorkHarness::drain_inbox_locked(&mut st, conversation_id);
            }
            BotLinkedWorkStopOutcome::Stopped
        }
    }
}

/// Read only the original input or terminal answer of an exact owned submission.
pub fn read_linked_bot_work_evidence(
    harness: &LinkedWorkHarness,
    conversation_id: u64,
    source: &str,
    kind: &str,
) -> Option<BotLinkedWorkEvidence> {
    let id = parse_submission_id(source)?;
    let st = harness.inner.lock().unwrap_or_else(|e| e.into_inner());
    let sub = st.submissions.get(&id)?;
    if sub.conversation_id != conversation_id {
        return None;
    }
    let entry_id = match kind {
        "source" => Some(sub.entry_id),
        "result" if sub.status == HarnessSubmissionStatus::Done => sub.answer_entry_id,
        _ => None,
    }?;
    let entry = st.entries.get(&entry_id)?;
    let expected_role = if kind == "source" { "user" } else { "assistant" };
    if entry.role != expected_role {
        return None;
    }
    let mut bounded = String::new();
    let mut bytes = 0usize;
    for ch in entry.text.chars() {
        let len = ch.len_utf8();
        if bytes + len > 32 * 1024 {
            break;
        }
        bounded.push(ch);
        bytes += len;
    }
    let truncated = bounded.len() < entry.text.len();
    Some(BotLinkedWorkEvidence {
        submission_id: source.to_owned(),
        entry_id: entry_id.to_string(),
        text: bounded,
        truncated,
        created_at: (entry.timestamp >= 0).then_some(entry.timestamp),
    })
}
