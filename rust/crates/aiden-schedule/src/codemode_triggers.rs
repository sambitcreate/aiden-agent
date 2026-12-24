//! Transactional zero-token codemode watch & MCP push event dispatch helpers
//! (`main/services/scheduled-task-triggers.ts`, PR #1084).
//!
//! Enforces per-task `minGapMs` (5m), `perDay` (48/day), `seenEventIds` deduplication,
//! `expiresAt` completion, and commits codemode state + `{ done: true }` strictly AFTER
//! wake delivery succeeds (`success` or `silent`).

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::codemode::ScheduledCodemodeOutcome;
use crate::link_trigger::merge_link_batches;
use crate::mcp_push::McpPushEventEnvelope;
use crate::trigger::{
    CODEMODE_MAX_EVERY_SECONDS, CODEMODE_MIN_EVERY_MINUTES, CODEMODE_MIN_EVERY_SECONDS, ScheduledTaskTrigger,
    ScheduledTaskWatchSource, TRIGGER_EVENT_TEXT_CHARS, TRIGGER_MIN_GAP_MS, TRIGGER_PER_DAY_LIMIT,
};
use crate::trigger_book::{DayCount, TASK_TRIGGER_PAYLOAD_CHARS};
use crate::types::{ScheduledRun, ScheduledRunResult};

pub(crate) fn day_key(now_ms: u64, time_zone: &str) -> String {
    let secs = (now_ms / 1_000) as i64;
    crate::tz::to_local_datetime(time_zone, secs)
        .or_else(|| crate::tz::to_local_datetime("UTC", secs))
        .map(|local| format!("{:04}-{:02}-{:02}", local.year(), u8::from(local.month()), local.day()))
        .unwrap_or_default()
}

pub(crate) fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

pub(crate) fn combine_held(link: bool, older: &str, newer: Option<&str>) -> String {
    let combined = match newer {
        Some(newer) if link => merge_link_batches(older, newer, TASK_TRIGGER_PAYLOAD_CHARS),
        Some(newer) => format!("{newer}\n\nAn earlier change that wasn't delivered yet:\n{older}"),
        None => older.to_owned(),
    };
    combined.chars().take(TASK_TRIGGER_PAYLOAD_CHARS).collect()
}

pub(crate) fn watch_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Compute the polling interval in milliseconds for a codemode watch trigger.
pub fn codemode_watch_interval_ms(trigger: &ScheduledTaskTrigger) -> Option<u64> {
    let ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Codemode { .. },
        every_minutes,
        every_seconds,
        ..
    } = trigger
    else {
        return None;
    };
    if let Some(secs) = every_seconds {
        let clamped = (*secs).clamp(CODEMODE_MIN_EVERY_SECONDS, CODEMODE_MAX_EVERY_SECONDS);
        Some(u64::from(clamped) * 1_000)
    } else {
        let clamped = (*every_minutes).max(CODEMODE_MIN_EVERY_MINUTES);
        Some(u64::from(clamped) * 60_000)
    }
}

/// Whether a wake run actually delivered (`success` or `silent`).
pub fn wake_delivered(run: Option<&ScheduledRun>) -> bool {
    matches!(run.map(|r| r.result), Some(ScheduledRunResult::Success | ScheduledRunResult::Silent))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

/// Format a codemode wake outcome into bounded event payload text (`<= 24,000` chars).
pub fn format_codemode_wake_payload(outcome: &ScheduledCodemodeOutcome) -> Option<String> {
    let ScheduledCodemodeOutcome::Ok { woke: true, wake_prompt, wake_summary, .. } = outcome else {
        return None;
    };
    let text = wake_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| wake_summary.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("Codemode check requested a wake.");
    Some(truncate_chars(text, TRIGGER_EVENT_TEXT_CHARS))
}

/// Format an [`McpPushEventEnvelope`] into bounded event payload text (`<= 24,000` chars).
pub fn format_mcp_event_payload(envelope: &McpPushEventEnvelope) -> String {
    let mut header = vec![format!("MCP push event: {}", envelope.method), format!("Server: {}", envelope.server_id)];
    if let Some(uri) = &envelope.resource_uri {
        header.push(format!("Resource: {uri}"));
    }
    let body = serde_json::to_string_pretty(&envelope.data).unwrap_or_else(|_| "{}".to_owned());
    truncate_chars(&format!("{}\n\n{body}", header.join("\n")), TRIGGER_EVENT_TEXT_CHARS)
}

/// Persisted transactional state for one codemode watch or MCP event task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransactionalTriggerState {
    pub state: Option<Value>,
    pub runs: u64,
    pub last_run_at: Option<i64>,
    pub day: Option<DayCount>,
    pub seen_event_ids: Vec<String>,
    pub mcp_cursor: Option<String>,
}

/// Admission check enforcing `minGapMs` (5m), `perDay` (48/day), and `seenEventIds` deduplication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerWakeAdmission {
    Admitted,
    DuplicateEvent,
    RateLimitedGap,
    DailyCapReached,
}

impl TransactionalTriggerState {
    /// Check whether `event_id` can wake the model at `now_ms` (day `today_key`).
    pub fn check_admission(&self, event_id: &str, now_ms: i64, today_key: &str) -> TriggerWakeAdmission {
        if self.seen_event_ids.iter().any(|seen| seen == event_id) {
            return TriggerWakeAdmission::DuplicateEvent;
        }
        if let Some(last) = self.last_run_at
            && now_ms.saturating_sub(last) < TRIGGER_MIN_GAP_MS
        {
            return TriggerWakeAdmission::RateLimitedGap;
        }
        let count_today = self.day.as_ref().map_or(0, |d| d.count_for(today_key));
        if count_today >= TRIGGER_PER_DAY_LIMIT {
            return TriggerWakeAdmission::DailyCapReached;
        }
        TriggerWakeAdmission::Admitted
    }

    /// Commit wake bookkeeping + next codemode state ONLY after wake delivery succeeds.
    pub fn commit_delivered_wake(
        &mut self,
        event_id: &str,
        now_ms: i64,
        today_key: &str,
        next_state: Option<Value>,
        has_state: bool,
        cursor: Option<String>,
    ) {
        self.last_run_at = Some(now_ms);
        let next_count = self.day.as_ref().map_or(0, |d| d.count_for(today_key)) + 1;
        self.day = Some(DayCount { key: today_key.to_owned(), count: next_count });
        if !self.seen_event_ids.iter().any(|id| id == event_id) {
            self.seen_event_ids.push(event_id.to_owned());
            if self.seen_event_ids.len() > crate::trigger_book::SEEN_EVENT_IDS_MAX {
                let drop_count = self.seen_event_ids.len() - crate::trigger_book::SEEN_EVENT_IDS_MAX;
                self.seen_event_ids.drain(0..drop_count);
            }
        }
        if has_state {
            self.state = next_state;
        }
        self.runs = self.runs.saturating_add(1);
        if cursor.is_some() {
            self.mcp_cursor = cursor;
        }
    }

    /// Commit silent check state (zero tokens spent, no wake triggered).
    pub fn commit_silent_check(&mut self, next_state: Option<Value>, has_state: bool, cursor: Option<String>) {
        if has_state {
            self.state = next_state;
        }
        self.runs = self.runs.saturating_add(1);
        if cursor.is_some() {
            self.mcp_cursor = cursor;
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodemodeWatchPersistedState {
    state: Option<Value>,
    runs: u64,
}

fn codemode_watch_state_path(state_dir: &std::path::Path, task_id: &str) -> std::path::PathBuf {
    let hash = watch_hash(task_id.as_bytes());
    state_dir.join(format!("codemode-{}.json", &hash[..32.min(hash.len())]))
}

fn load_codemode_watch_state(state_dir: &std::path::Path, task_id: &str) -> CodemodeWatchPersistedState {
    let path = codemode_watch_state_path(state_dir, task_id);
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_codemode_watch_state(state_dir: &std::path::Path, task_id: &str, state: &CodemodeWatchPersistedState) {
    drop(std::fs::create_dir_all(state_dir));
    let path = codemode_watch_state_path(state_dir, task_id);
    if let Ok(json) = serde_json::to_string(state) {
        drop(std::fs::write(&path, json));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            drop(std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)));
        }
    }
}

impl crate::triggers_runtime::Inner {
    /// Execute a zero-token JS codemode watch check (`ScheduledTaskWatchSource::Codemode`),
    /// committing state on silent checks immediately and on wake checks only after delivery.
    pub(crate) async fn check_codemode_watch(
        &self,
        routine: &crate::trigger_book::TaskTriggerRoutine,
        revision: u64,
        checked_at: u64,
        every: u64,
    ) -> crate::triggers_runtime::WatchCheckOutcome {
        use crate::trigger_book::{Mutation, PendingChange, TASK_TRIGGER_PAYLOAD_CHARS, WatchState};
        use crate::triggers_runtime::WatchCheckOutcome;

        if let Some(exp) = routine.task.expires_at
            && i64::try_from(checked_at).unwrap_or(i64::MAX) >= exp
        {
            self.deps.complete_codemode_task(&routine.id, i64::try_from(checked_at).unwrap_or(i64::MAX)).await;
            return WatchCheckOutcome::Skipped;
        }

        let state_dir = self.deps.check_state_dir().await;
        let saved = load_codemode_watch_state(&state_dir, &routine.id);
        let outcome = self
            .deps
            .run_codemode_watch(
                &routine.task,
                saved.state.clone(),
                saved.runs,
                i64::try_from(checked_at).unwrap_or(i64::MAX),
            )
            .await;

        match outcome {
            ScheduledCodemodeOutcome::Err { error, unavailable, .. } => {
                if unavailable {
                    drop(
                        self.store
                            .mutate(&routine.id, |fresh| {
                                if !fresh.enabled || fresh.revision != revision {
                                    return Mutation::quiet(());
                                }
                                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                                watch.last_check_at = Some(checked_at);
                                watch.next_check_at = Some(checked_at + every);
                                watch.last_result = Some("skipped".into());
                                watch.last_error = Some(error.chars().take(200).collect());
                                Mutation::persist(())
                            })
                            .await,
                    );
                    return WatchCheckOutcome::Skipped;
                }
                let bounded: String = error.chars().take(200).collect();
                self.record_error(routine, revision, &bounded, false, checked_at, every).await
            }
            ScheduledCodemodeOutcome::Ok { woke, wake_prompt, wake_summary, state, has_state, done, .. } => {
                let next_saved = CodemodeWatchPersistedState {
                    state: if has_state { state } else { saved.state },
                    runs: saved.runs.saturating_add(1),
                };
                if !woke {
                    save_codemode_watch_state(&state_dir, &routine.id, &next_saved);
                    drop(
                        self.store
                            .mutate(&routine.id, |fresh| {
                                if !fresh.enabled || fresh.revision != revision {
                                    return Mutation::quiet(());
                                }
                                let watch = fresh.watch.get_or_insert_with(WatchState::default);
                                watch.failures = 0;
                                watch.last_check_at = Some(checked_at);
                                watch.next_check_at = Some(checked_at + every);
                                watch.last_error = None;
                                watch.unsettled_failure = false;
                                watch.last_result = Some("no_change".into());
                                Mutation::persist(())
                            })
                            .await,
                    );
                    if done {
                        self.deps
                            .complete_codemode_task(&routine.id, i64::try_from(checked_at).unwrap_or(i64::MAX))
                            .await;
                    }
                    return WatchCheckOutcome::NoChange;
                }
                let payload = wake_prompt
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| wake_summary.as_deref().map(str::trim).filter(|s| !s.is_empty()))
                    .unwrap_or("Codemode check requested a wake.");
                let bounded_payload: String = payload.chars().take(TASK_TRIGGER_PAYLOAD_CHARS).collect();
                let event_id = format!("{}-{}", &watch_hash(bounded_payload.as_bytes())[..24], base36(checked_at));
                let decision = self
                    .store
                    .mutate(&routine.id, |fresh| {
                        if !fresh.enabled || fresh.revision != revision {
                            return Mutation::quiet(None);
                        }
                        let watch = fresh.watch.get_or_insert_with(WatchState::default);
                        watch.failures = 0;
                        watch.last_check_at = Some(checked_at);
                        watch.next_check_at = Some(checked_at + every);
                        watch.last_error = None;
                        watch.unsettled_failure = false;
                        watch.pending = Some(PendingChange {
                            event_id: event_id.clone(),
                            payload: bounded_payload.clone(),
                            revision: fresh.revision,
                            next_attempt_at: checked_at,
                        });
                        watch.last_result = Some("changed".into());
                        Mutation::persist(Some(WatchCheckOutcome::Changed))
                    })
                    .await
                    .ok()
                    .flatten()
                    .flatten();
                if decision != Some(WatchCheckOutcome::Changed) {
                    return WatchCheckOutcome::Skipped;
                }
                let Some(fresh) = self.store.list(&routine.id).await else {
                    return WatchCheckOutcome::Skipped;
                };
                let Some(pending) = fresh.watch.as_ref().and_then(|watch| watch.pending.clone()) else {
                    return WatchCheckOutcome::Skipped;
                };
                if self.deliver_pending(&fresh, pending).await {
                    save_codemode_watch_state(&state_dir, &routine.id, &next_saved);
                    if done {
                        self.deps
                            .complete_codemode_task(&routine.id, i64::try_from(checked_at).unwrap_or(i64::MAX))
                            .await;
                    }
                    WatchCheckOutcome::Changed
                } else {
                    WatchCheckOutcome::Skipped
                }
            }
        }
    }
}
