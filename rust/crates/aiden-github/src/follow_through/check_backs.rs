//! Port of `main/services/follow-through/check-backs.ts` and `check-back-tool.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::wake_up_time::{WAKE_UP_INVALID_TIME_MESSAGE, WakeUpWhen, check_back_clock, resolve_wake_up_time};
use super::{AgentNoticeOutcome, AgentNoticeSource, AgentNoticeTone, AgentNoticeV1, agent_notice};

pub const CHECK_BACK_TOOL_NAME: &str = "check_back";
pub const CHECK_BACK_MIN_MINUTES: i64 = 1;
pub const CHECK_BACK_MAX_MINUTES: i64 = 24 * 60;
pub const CHECK_BACK_MAX_PENDING_PER_CHAT: usize = 3;
pub const CHECK_BACK_MAX_PENDING_TOTAL: usize = 20;
pub const CHECK_BACK_NOTE_CHARS: usize = 500;
pub const CHECK_BACK_LATE_WINDOW_MS: i64 = 2 * 60 * 60 * 1_000;

const LATE_AFTER_MS: i64 = 2 * 60_000;
const FINISHED_RETENTION_MS: i64 = 24 * 60 * 60_000;
const MAX_TIMER_MS: i64 = 60 * 60_000;
const RETRY_AFTER_FAILURE_MS: i64 = 60_000;
const RETRY_AFTER_DROP_MS: i64 = 60_000;
const MAX_DELIVERY_ATTEMPTS: usize = 3;
const SHUTDOWN_DRAIN_MS: u64 = 2_000;
const OFF_MESSAGE: &str = "Check-backs are off in Settings → Approvals & Automation → Scheduled tasks. Do the work now, or tell the person what to look at later.";

pub const CHECK_BACK_TOOL_DESCRIPTION: &str = concat!(
    "Promise to look at something again later in this chat, when you have told the person you will check back (a deploy, a long build, a reply you are waiting for). ",
    "At that minute Aiden posts your note into this chat and you answer it. ",
    "Use in_minutes (1-1440) or a local 24-hour time \"HH:MM\" within the next 24 hours, and a note of at most 500 characters saying exactly what to check. ",
    "At most 3 can be pending in a chat; the person sees each one and can cancel it. ",
    "When it fires nobody may be watching: that turn has no approvals, connectors, subagents or Computer Use, and cannot set another check-back. Only promise what you can do with your other tools (reading files, running commands, checking a URL). ",
    "For anything that repeats, suggest a scheduled task instead. Actions: set, list, cancel (by id from list)."
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckBackState {
    Pending,
    Claimed,
    Fired,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckBackView {
    pub id: String,
    pub fire_at: i64,
    pub note: String,
    pub set_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckBackRecord {
    pub id: String,
    pub chat_id: String,
    pub fire_at: i64,
    pub note: String,
    pub set_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_by_turn_id: Option<String>,
    pub state: CheckBackState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempts: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckBackFailureCode {
    InvalidTime,
    InvalidNote,
    TooManyPending,
    NotFound,
    Off,
    InvalidAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckBackOutcome<T> {
    Ok(T),
    Err { code: CheckBackFailureCode, message: String, pending: Option<Vec<CheckBackView>> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckBackPost {
    pub chat_id: String,
    pub notice: AgentNoticeV1,
    pub text: String,
    pub wake: bool,
}

pub type TimerCallback = Box<dyn FnOnce() + Send + 'static>;

pub trait CheckBackTimers: Send + Sync {
    fn set(&self, callback: TimerCallback, ms: u64) -> u64;
    fn clear(&self, handle: u64);
}

/// Default no-op timer driver for headless / poll-driven callers that call `rearm()` explicitly.
pub struct NullTimers {
    next: AtomicU64,
}

impl Default for NullTimers {
    fn default() -> Self {
        Self { next: AtomicU64::new(1) }
    }
}

impl CheckBackTimers for NullTimers {
    fn set(&self, _callback: TimerCallback, _ms: u64) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    fn clear(&self, _handle: u64) {}
}

pub type CheckBackFlushFn = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;
pub type CheckBackPostFn = Arc<dyn Fn(CheckBackPost) -> Result<AgentNoticeOutcome, String> + Send + Sync>;
pub type CheckBackEnabledFn = Arc<dyn Fn() -> Result<bool, String> + Send + Sync>;
pub type CheckBackRefusalFn = Arc<dyn Fn(&Value) -> Option<String> + Send + Sync>;
pub type CheckBackLogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct CheckBacksDeps {
    pub persist: Arc<dyn Fn(Vec<CheckBackRecord>) + Send + Sync>,
    pub flush: Option<CheckBackFlushFn>,
    pub post: CheckBackPostFn,
    pub on_change: Arc<dyn Fn(&str) + Send + Sync>,
    pub enabled: CheckBackEnabledFn,
    pub timezone: Arc<dyn Fn() -> String + Send + Sync>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub timers: Arc<dyn CheckBackTimers>,
    pub new_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    pub log: Option<CheckBackLogFn>,
}

fn view(record: &CheckBackRecord) -> CheckBackView {
    CheckBackView { id: record.id.clone(), fire_at: record.fire_at, note: record.note.clone(), set_at: record.set_at }
}

fn due_at(record: &CheckBackRecord) -> i64 {
    record.fire_at.max(record.retry_at.unwrap_or(0))
}

fn sentence(note: &str) -> String {
    if note.ends_with('.') || note.ends_with('!') || note.ends_with('?') { note.to_owned() } else { format!("{note}.") }
}

/// Parse one saved record, or `None` when invalid.
pub fn parse_check_back_record(value: &Value) -> Option<CheckBackRecord> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let chat_id = obj.get("chatId")?.as_str()?;
    if id.is_empty() || chat_id.is_empty() {
        return None;
    }
    let fire_at = obj.get("fireAt")?.as_f64()?;
    let set_at = obj.get("setAt")?.as_f64()?;
    if !fire_at.is_finite() || !set_at.is_finite() {
        return None;
    }
    let note_raw = obj.get("note")?.as_str()?;
    let note: String = note_raw.chars().take(CHECK_BACK_NOTE_CHARS).collect();
    let state = match obj.get("state")?.as_str()? {
        "pending" => CheckBackState::Pending,
        "claimed" => CheckBackState::Claimed,
        "fired" => CheckBackState::Fired,
        "cancelled" => CheckBackState::Cancelled,
        _ => return None,
    };
    let set_by_turn_id = obj.get("setByTurnId").and_then(Value::as_str).map(str::to_owned);
    let ended_at = obj.get("endedAt").and_then(Value::as_f64).filter(|v| v.is_finite()).map(|v| v as i64);
    let attempts = obj.get("attempts").and_then(Value::as_u64).filter(|&v| v > 0).and_then(|v| usize::try_from(v).ok());
    let retry_at = obj.get("retryAt").and_then(Value::as_f64).filter(|v| v.is_finite()).map(|v| v as i64);
    Some(CheckBackRecord {
        id: id.to_owned(),
        chat_id: chat_id.to_owned(),
        fire_at: fire_at as i64,
        note,
        set_at: set_at as i64,
        set_by_turn_id,
        state,
        ended_at,
        attempts,
        retry_at,
    })
}

struct State {
    records: Vec<CheckBackRecord>,
    timer: Option<u64>,
    stopped: bool,
    posting: HashSet<String>,
    in_flight: usize,
}

fn lock_state(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone)]
pub struct CheckBacks {
    deps: Arc<CheckBacksDeps>,
    state: Arc<Mutex<State>>,
    in_flight_cv: Arc<Condvar>,
    chat_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

impl CheckBacks {
    pub fn new(deps: CheckBacksDeps) -> Self {
        Self {
            deps: Arc::new(deps),
            state: Arc::new(Mutex::new(State {
                records: Vec::new(),
                timer: None,
                stopped: false,
                posting: HashSet::new(),
                in_flight: 0,
            })),
            in_flight_cv: Arc::new(Condvar::new()),
            chat_locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn chat_lock(&self, chat_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.chat_locks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(map.entry(chat_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))))
    }

    /// Restores saved records at launch, turns interrupted fires into cards, and arms the timer.
    pub fn restore(&self, saved: &[Value]) {
        let mut records: Vec<CheckBackRecord> = saved.iter().filter_map(parse_check_back_record).collect();
        let mut interrupted_posts = Vec::new();
        let now = (self.deps.now)();
        let zone = (self.deps.timezone)();
        for record in &mut records {
            if record.state == CheckBackState::Claimed {
                record.state = CheckBackState::Fired;
                record.ended_at = Some(now);
                interrupted_posts.push(Self::missed_post(record, &zone, MissedWhy::Interrupted));
            }
        }
        {
            let mut st = lock_state(&self.state);
            st.records = records;
            if !interrupted_posts.is_empty() {
                self.save_locked(&mut st);
            }
        }
        for post in interrupted_posts {
            if let Err(err) = (self.deps.post)(post)
                && let Some(log) = &self.deps.log
            {
                log(&format!("An interrupted check-back card was not saved: {err}"));
            }
        }
        self.rearm();
    }

    /// Check-backs still waiting in a chat, soonest first.
    pub fn list(&self, chat_id: &str) -> Vec<CheckBackView> {
        let st = lock_state(&self.state);
        Self::pending_in_locked(&st, chat_id).into_iter().map(view).collect()
    }

    /// Every pending check-back, soonest first.
    pub fn pending_all(&self) -> Vec<CheckBackView> {
        let st = lock_state(&self.state);
        let mut pending: Vec<&CheckBackRecord> =
            st.records.iter().filter(|r| r.state == CheckBackState::Pending).collect();
        pending.sort_by_key(|r| r.fire_at);
        pending.into_iter().map(view).collect()
    }

    pub fn set(
        &self,
        chat_id: &str,
        when: WakeUpWhen,
        note: &str,
        turn_id: Option<&str>,
    ) -> CheckBackOutcome<CheckBackView> {
        let trimmed = note.trim();
        let char_len = trimmed.chars().count();
        if trimmed.is_empty() || char_len > CHECK_BACK_NOTE_CHARS {
            return CheckBackOutcome::Err {
                code: CheckBackFailureCode::InvalidNote,
                message: format!(
                    "Write a note of 1 to {CHECK_BACK_NOTE_CHARS} characters saying what to look at when you check back."
                ),
                pending: None,
            };
        }
        let lock = self.chat_lock(chat_id);
        let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match (self.deps.enabled)() {
            Ok(true) => {}
            Ok(false) => {
                return CheckBackOutcome::Err {
                    code: CheckBackFailureCode::Off,
                    message: OFF_MESSAGE.into(),
                    pending: None,
                };
            }
            Err(err) => {
                return CheckBackOutcome::Err { code: CheckBackFailureCode::Off, message: err, pending: None };
            }
        }
        let created = {
            let mut st = lock_state(&self.state);
            if st.stopped {
                return CheckBackOutcome::Err {
                    code: CheckBackFailureCode::Off,
                    message: "Aiden is quitting.".into(),
                    pending: None,
                };
            }
            let at = (self.deps.now)();
            let zone = (self.deps.timezone)();
            let Some(resolved) = resolve_wake_up_time(&when, at, &zone) else {
                return CheckBackOutcome::Err {
                    code: CheckBackFailureCode::InvalidTime,
                    message: WAKE_UP_INVALID_TIME_MESSAGE.into(),
                    pending: None,
                };
            };
            let pending: Vec<CheckBackView> = Self::pending_in_locked(&st, chat_id).into_iter().map(view).collect();
            if pending.len() >= CHECK_BACK_MAX_PENDING_PER_CHAT {
                return CheckBackOutcome::Err {
                    code: CheckBackFailureCode::TooManyPending,
                    message: format!(
                        "This chat already has {} check-backs pending. Cancel one before setting another.",
                        pending.len()
                    ),
                    pending: Some(pending),
                };
            }
            let total = st.records.iter().filter(|r| r.state == CheckBackState::Pending).count();
            if total >= CHECK_BACK_MAX_PENDING_TOTAL {
                return CheckBackOutcome::Err {
                    code: CheckBackFailureCode::TooManyPending,
                    message: format!(
                        "Aiden already has {total} check-backs pending across your chats, the most it keeps. Cancel one in this chat or do the work now."
                    ),
                    pending: Some(pending),
                };
            }
            let id = match &self.deps.new_id {
                Some(gen_id) => gen_id(),
                None => {
                    let raw = Uuid::new_v4().simple().to_string();
                    format!("cb_{}", &raw[..12])
                }
            };
            let record = CheckBackRecord {
                id,
                chat_id: chat_id.to_owned(),
                fire_at: resolved.fire_at,
                note: trimmed.to_owned(),
                set_at: at,
                set_by_turn_id: turn_id.map(str::to_owned),
                state: CheckBackState::Pending,
                ended_at: None,
                attempts: None,
                retry_at: None,
            };
            let v = view(&record);
            st.records.push(record);
            self.save_locked(&mut st);
            self.arm_locked(&mut st, 0);
            v
        };
        (self.deps.on_change)(chat_id);
        CheckBackOutcome::Ok(created)
    }

    pub fn cancel(&self, chat_id: &str, id: &str) -> CheckBackOutcome<CheckBackView> {
        let lock = self.chat_lock(chat_id);
        let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let cancelled = {
            let mut st = lock_state(&self.state);
            let now = (self.deps.now)();
            let pos = st
                .records
                .iter()
                .position(|r| r.chat_id == chat_id && r.state == CheckBackState::Pending && r.id == id);
            let Some(idx) = pos else {
                let pending = Self::pending_in_locked(&st, chat_id).into_iter().map(view).collect();
                return CheckBackOutcome::Err {
                    code: CheckBackFailureCode::NotFound,
                    message: "No pending check-back in this chat has that id.".into(),
                    pending: Some(pending),
                };
            };
            st.records[idx].state = CheckBackState::Cancelled;
            st.records[idx].ended_at = Some(now);
            let v = view(&st.records[idx]);
            self.save_locked(&mut st);
            self.arm_locked(&mut st, 0);
            v
        };
        (self.deps.on_change)(chat_id);
        CheckBackOutcome::Ok(cancelled)
    }

    /// Cancel every pending check-back, plus any claimed one whose notice has not been handed to `post`.
    pub fn cancel_all(&self) -> usize {
        let (count, chats) = {
            let mut st = lock_state(&self.state);
            let now = (self.deps.now)();
            let mut chats = HashSet::new();
            let mut count = 0usize;
            let posting = st.posting.clone();
            for record in &mut st.records {
                let cancellable = record.state == CheckBackState::Pending
                    || (record.state == CheckBackState::Claimed && !posting.contains(&record.id));
                if !cancellable {
                    continue;
                }
                record.state = CheckBackState::Cancelled;
                record.ended_at = Some(now);
                chats.insert(record.chat_id.clone());
                count += 1;
            }
            if count > 0 {
                self.save_locked(&mut st);
            }
            self.arm_locked(&mut st, 0);
            (count, chats)
        };
        for chat_id in chats {
            (self.deps.on_change)(&chat_id);
        }
        count
    }

    /// A deleted chat drops its check-backs, fired ones included.
    pub fn delete_chat(&self, chat_id: &str) {
        let mut st = lock_state(&self.state);
        let before = st.records.len();
        st.records.retain(|r| r.chat_id != chat_id);
        if st.records.len() != before {
            self.save_locked(&mut st);
            self.arm_locked(&mut st, 0);
        }
    }

    /// Startup, wake from sleep or unlock: fire what is due and arm for the next.
    pub fn rearm(&self) {
        if lock_state(&self.state).stopped {
            return;
        }
        if let Err(err) = self.fire_due() {
            if let Some(log) = &self.deps.log {
                log(&format!("Check-backs could not fire: {err}"));
            }
            let mut st = lock_state(&self.state);
            self.arm_locked(&mut st, RETRY_AFTER_FAILURE_MS);
        }
    }

    /// Stop firing and wait up to `drain_ms` for in-flight deliveries to settle.
    pub fn shutdown(&self, drain_ms: Option<u64>) {
        let clock = SystemClock::new();
        let deadline = clock.monotonic() + Duration::from_millis(drain_ms.unwrap_or(SHUTDOWN_DRAIN_MS));
        let mut st = lock_state(&self.state);
        st.stopped = true;
        self.clear_locked(&mut st);
        while st.in_flight > 0 {
            let now = clock.monotonic();
            if now >= deadline {
                break;
            }
            let (next, res) =
                self.in_flight_cv.wait_timeout(st, deadline - now).unwrap_or_else(std::sync::PoisonError::into_inner);
            st = next;
            if res.timed_out() {
                break;
            }
        }
    }

    // ── Internals ────────────────────────────────────────────────────────

    fn pending_in_locked<'a>(st: &'a State, chat_id: &str) -> Vec<&'a CheckBackRecord> {
        let mut items: Vec<&CheckBackRecord> =
            st.records.iter().filter(|r| r.chat_id == chat_id && r.state == CheckBackState::Pending).collect();
        items.sort_by_key(|r| r.fire_at);
        items
    }

    fn save_locked(&self, st: &mut State) {
        let cutoff = (self.deps.now)() - FINISHED_RETENTION_MS;
        st.records.retain(|r| {
            r.state == CheckBackState::Pending
                || r.state == CheckBackState::Claimed
                || r.ended_at.unwrap_or(0) >= cutoff
        });
        (self.deps.persist)(st.records.clone());
    }

    fn clear_locked(&self, st: &mut State) {
        if let Some(handle) = st.timer.take() {
            self.deps.timers.clear(handle);
        }
    }

    fn arm_locked(&self, st: &mut State, min_delay: i64) {
        self.clear_locked(st);
        if st.stopped {
            return;
        }
        let next = st.records.iter().filter(|r| r.state == CheckBackState::Pending).min_by_key(|r| due_at(r));
        let Some(next) = next else {
            return;
        };
        let now = (self.deps.now)();
        let delay = (due_at(next) - now).max(min_delay).clamp(0, MAX_TIMER_MS) as u64;
        let me = self.clone();
        let handle = self.deps.timers.set(
            Box::new(move || {
                {
                    let mut s = lock_state(&me.state);
                    s.timer = None;
                }
                me.rearm();
            }),
            delay,
        );
        st.timer = Some(handle);
    }

    fn fire_due(&self) -> Result<(), String> {
        {
            let mut st = lock_state(&self.state);
            let now = (self.deps.now)();
            if !st.records.iter().any(|r| r.state == CheckBackState::Pending && due_at(r) <= now) {
                self.arm_locked(&mut st, 0);
                return Ok(());
            }
        }
        let enabled = (self.deps.enabled)()?;
        if lock_state(&self.state).stopped {
            return Ok(());
        }
        if !enabled {
            self.cancel_all();
            return Ok(());
        }

        let mut deliveries: Vec<(String, CheckBackPost)> = Vec::new();
        let mut missed_posts: Vec<CheckBackPost> = Vec::new();
        let mut touched_chats: HashSet<String> = HashSet::new();
        {
            let mut st = lock_state(&self.state);
            let now = (self.deps.now)();
            let zone = (self.deps.timezone)();
            let mut due_indices: Vec<usize> = st
                .records
                .iter()
                .enumerate()
                .filter(|(_, r)| r.state == CheckBackState::Pending && due_at(r) <= now)
                .map(|(i, _)| i)
                .collect();
            due_indices.sort_by_key(|&i| st.records[i].fire_at);
            for idx in due_indices {
                let record = &mut st.records[idx];
                touched_chats.insert(record.chat_id.clone());
                let late = now - record.fire_at;
                if late > CHECK_BACK_LATE_WINDOW_MS {
                    record.state = CheckBackState::Fired;
                    record.ended_at = Some(now);
                    missed_posts.push(Self::missed_post(record, &zone, MissedWhy::Missed));
                    continue;
                }
                record.state = CheckBackState::Claimed;
                let post = Self::fire_post(record, &zone, now, late > LATE_AFTER_MS);
                deliveries.push((record.id.clone(), post));
            }
            self.save_locked(&mut st);
            self.arm_locked(&mut st, 0);
        }
        for chat_id in touched_chats {
            (self.deps.on_change)(&chat_id);
        }
        for post in missed_posts {
            if let Err(err) = (self.deps.post)(post)
                && let Some(log) = &self.deps.log
            {
                log(&format!("A missed check-back card was not saved: {err}"));
            }
        }
        if deliveries.is_empty() {
            return Ok(());
        }
        if let Some(flush) = &self.deps.flush
            && let Err(err) = flush()
            && let Some(log) = &self.deps.log
        {
            log(&format!("Check-backs could not be saved before firing: {err}"));
        }
        let still_on = match (self.deps.enabled)() {
            Ok(v) => v,
            Err(err) => {
                let mut st = lock_state(&self.state);
                for (id, _) in &deliveries {
                    if let Some(rec) = st.records.iter_mut().find(|r| r.id == *id && r.state == CheckBackState::Claimed)
                    {
                        rec.state = CheckBackState::Pending;
                    }
                }
                self.save_locked(&mut st);
                return Err(err);
            }
        };
        if !still_on {
            self.cancel_all();
            return Ok(());
        }

        let going: Vec<(String, CheckBackPost)> = {
            let mut st = lock_state(&self.state);
            let mut going = Vec::new();
            for (id, post) in deliveries {
                if st.records.iter().any(|r| r.id == id && r.state == CheckBackState::Claimed) {
                    st.posting.insert(id.clone());
                    st.in_flight += 1;
                    going.push((id, post));
                }
            }
            going
        };
        if going.is_empty() {
            return Ok(());
        }

        std::thread::scope(|scope| {
            for (id, post) in going {
                let me = self.clone();
                scope.spawn(move || {
                    let outcome = match (me.deps.post)(post) {
                        Ok(o) => o,
                        Err(reason) => AgentNoticeOutcome::Dropped { reason, gone: false },
                    };
                    me.settle_delivery(&id, outcome);
                    let mut st = lock_state(&me.state);
                    st.posting.remove(&id);
                    st.in_flight = st.in_flight.saturating_sub(1);
                    if st.in_flight == 0 {
                        me.in_flight_cv.notify_all();
                    }
                });
            }
        });
        Ok(())
    }

    fn settle_delivery(&self, id: &str, outcome: AgentNoticeOutcome) {
        let mut undelivered_post: Option<CheckBackPost> = None;
        let chat_id: Option<String> = {
            let mut st = lock_state(&self.state);
            let now = (self.deps.now)();
            let zone = (self.deps.timezone)();
            let Some(idx) = st.records.iter().position(|r| r.id == id && r.state == CheckBackState::Claimed) else {
                return;
            };
            let chat_id = st.records[idx].chat_id.clone();
            match outcome {
                AgentNoticeOutcome::Delivered | AgentNoticeOutcome::Queued | AgentNoticeOutcome::Recorded => {
                    st.records[idx].state = CheckBackState::Fired;
                    st.records[idx].ended_at = Some(now);
                }
                AgentNoticeOutcome::Dropped { gone: true, .. } => {
                    st.records[idx].state = CheckBackState::Cancelled;
                    st.records[idx].ended_at = Some(now);
                }
                AgentNoticeOutcome::Dropped { reason, gone: false } => {
                    let attempts = st.records[idx].attempts.unwrap_or(0) + 1;
                    st.records[idx].attempts = Some(attempts);
                    if attempts >= MAX_DELIVERY_ATTEMPTS {
                        if let Some(log) = &self.deps.log {
                            log(&format!("A check-back notice was not delivered after {attempts} attempts: {reason}"));
                        }
                        st.records[idx].state = CheckBackState::Fired;
                        st.records[idx].ended_at = Some(now);
                        undelivered_post = Some(Self::missed_post(&st.records[idx], &zone, MissedWhy::Undelivered));
                    } else {
                        if let Some(log) = &self.deps.log {
                            log(&format!("A check-back notice was not delivered and will be tried again: {reason}"));
                        }
                        st.records[idx].state = CheckBackState::Pending;
                        st.records[idx].retry_at = Some(now + RETRY_AFTER_DROP_MS);
                    }
                }
            }
            self.save_locked(&mut st);
            self.arm_locked(&mut st, 0);
            Some(chat_id)
        };
        if let Some(post) = undelivered_post
            && let Err(err) = (self.deps.post)(post)
            && let Some(log) = &self.deps.log
        {
            log(&format!("An undelivered check-back card was not saved: {err}"));
        }
        if let Some(chat_id) = chat_id {
            (self.deps.on_change)(&chat_id);
        }
    }

    fn fire_post(record: &CheckBackRecord, zone: &str, now: i64, late: bool) -> CheckBackPost {
        let due = check_back_clock(record.fire_at, zone);
        let set = check_back_clock(record.set_at, zone);
        let current = check_back_clock(now, zone);
        let lateness = ((now - record.fire_at) as f64 / 60_000.0).round() as i64;
        let title = if late { format!("Checking back (due {due})") } else { "Checking back".into() };
        let body = if late {
            format!(
                "You said you would check back at {due} (set at {set}): {} It is now {current}, so this check-back is {lateness} minutes late: the computer was asleep or Aiden was closed. Do what the note says if it still makes sense; if nothing is left to do, say so in one line.",
                sentence(&record.note)
            )
        } else {
            format!(
                "You said you would check back at {due} (set at {set}): {} It is now {current}. Do what the note says; if nothing is left to do, say so in one line.",
                sentence(&record.note)
            )
        };
        let notice = agent_notice(AgentNoticeSource::CheckBack, AgentNoticeTone::Info, &title, &record.note, false)
            .unwrap_or(AgentNoticeV1 {
                version: 1,
                source: AgentNoticeSource::CheckBack,
                tone: AgentNoticeTone::Info,
                title,
                summary: record.note.clone(),
                outside: None,
            });
        CheckBackPost {
            chat_id: record.chat_id.clone(),
            notice,
            text: format!("[Aiden follow-up: check-back]\n\n{body}"),
            wake: true,
        }
    }

    fn missed_post(record: &CheckBackRecord, zone: &str, why: MissedWhy) -> CheckBackPost {
        let due = check_back_clock(record.fire_at, zone);
        let set = check_back_clock(record.set_at, zone);
        let sent = sentence(&record.note);
        let (tone, title, header, body) = match why {
            MissedWhy::Undelivered => (
                AgentNoticeTone::Failure,
                format!("Check-back not delivered (due {due})"),
                "[Aiden follow-up: undelivered check-back]",
                format!(
                    "You said you would check back at {due} (set at {set}): {sent} Aiden tried {MAX_DELIVERY_ATTEMPTS} times but could not deliver this check-back to the chat, so it did not happen. If it still matters, bring it up when the person next writes."
                ),
            ),
            MissedWhy::Interrupted => (
                AgentNoticeTone::Info,
                format!("Check-back interrupted (due {due})"),
                "[Aiden follow-up: interrupted check-back]",
                format!(
                    "You said you would check back at {due} (set at {set}): {sent} Aiden quit while this check-back was being delivered, so it may not have finished. Look at the chat above before redoing anything; if it still matters, bring it up when the person next writes."
                ),
            ),
            MissedWhy::Missed => (
                AgentNoticeTone::Info,
                format!("Missed check-back (due {due})"),
                "[Aiden follow-up: missed check-back]",
                format!(
                    "You said you would check back at {due} (set at {set}): {sent} Aiden was not running or the computer was asleep then, so this check-back did not happen. If it still matters, bring it up when the person next writes."
                ),
            ),
        };
        let notice =
            agent_notice(AgentNoticeSource::CheckBack, tone, &title, &record.note, false).unwrap_or(AgentNoticeV1 {
                version: 1,
                source: AgentNoticeSource::CheckBack,
                tone,
                title,
                summary: record.note.clone(),
                outside: None,
            });
        CheckBackPost { chat_id: record.chat_id.clone(), notice, text: format!("{header}\n\n{body}"), wake: false }
    }
}

#[derive(Debug, Clone, Copy)]
enum MissedWhy {
    Missed,
    Interrupted,
    Undelivered,
}

// ── `check_back` agent tool ─────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckBackToolResult {
    pub text: String,
    pub fire_at: Option<i64>,
    pub is_error: bool,
}

pub struct CheckBackTool {
    pub chat_id: String,
    pub turn_id: Option<String>,
    pub check_backs: CheckBacks,
    pub timezone: Arc<dyn Fn() -> String + Send + Sync>,
    pub refusal: Option<CheckBackRefusalFn>,
}

impl CheckBackTool {
    fn model_view(&self, cb: &CheckBackView) -> Value {
        let zone = (self.timezone)();
        json!({
            "id": cb.id,
            "at": check_back_clock(cb.fire_at, &zone),
            "note": cb.note,
        })
    }

    pub fn execute(&self, params: &Value, aborted: Option<&AtomicBool>) -> Result<CheckBackToolResult, String> {
        if aborted.is_some_and(|a| a.load(Ordering::Acquire)) {
            return Err("The operation was aborted".into());
        }
        let action = params.get("action").and_then(Value::as_str).unwrap_or("");
        match action {
            "list" => {
                let pending: Vec<Value> =
                    self.check_backs.list(&self.chat_id).iter().map(|c| self.model_view(c)).collect();
                Ok(CheckBackToolResult {
                    text: json!({ "ok": true, "pending": pending }).to_string(),
                    fire_at: None,
                    is_error: false,
                })
            }
            "cancel" => {
                let Some(id) = params.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                    return Ok(CheckBackToolResult {
                        text: json!({
                            "ok": false,
                            "code": "not_found",
                            "message": "cancel needs the id of a pending check-back from list."
                        })
                        .to_string(),
                        fire_at: None,
                        is_error: true,
                    });
                };
                match self.check_backs.cancel(&self.chat_id, id) {
                    CheckBackOutcome::Ok(cancelled) => Ok(CheckBackToolResult {
                        text: json!({ "ok": true, "cancelled": self.model_view(&cancelled) }).to_string(),
                        fire_at: None,
                        is_error: false,
                    }),
                    CheckBackOutcome::Err { code, message, pending } => {
                        let pending_views: Vec<Value> =
                            pending.unwrap_or_default().iter().map(|c| self.model_view(c)).collect();
                        Ok(CheckBackToolResult {
                            text: json!({ "ok": false, "code": code, "message": message, "pending": pending_views })
                                .to_string(),
                            fire_at: None,
                            is_error: true,
                        })
                    }
                }
            }
            "set" => {
                if let Some(refusal) = &self.refusal
                    && let Some(msg) = refusal(params)
                {
                    return Err(msg);
                }
                let has_minutes = params.get("in_minutes").is_some_and(|v| !v.is_null());
                let has_at = params.get("at").is_some_and(|v| !v.is_null());
                if has_minutes == has_at {
                    return Ok(CheckBackToolResult {
                        text: json!({
                            "ok": false,
                            "code": "invalid_time",
                            "message": "Give exactly one of in_minutes or at."
                        })
                        .to_string(),
                        fire_at: None,
                        is_error: true,
                    });
                }
                let when = if has_minutes {
                    match params.get("in_minutes").and_then(Value::as_i64) {
                        Some(m) => WakeUpWhen::InMinutes(m),
                        None => {
                            return Ok(CheckBackToolResult {
                                text: json!({
                                    "ok": false,
                                    "code": "invalid_time",
                                    "message": "in_minutes is a whole number and at is \"HH:MM\"."
                                })
                                .to_string(),
                                fire_at: None,
                                is_error: true,
                            });
                        }
                    }
                } else {
                    match params.get("at").and_then(Value::as_str) {
                        Some(at) => WakeUpWhen::At(at.to_owned()),
                        None => {
                            return Ok(CheckBackToolResult {
                                text: json!({
                                    "ok": false,
                                    "code": "invalid_time",
                                    "message": "in_minutes is a whole number and at is \"HH:MM\"."
                                })
                                .to_string(),
                                fire_at: None,
                                is_error: true,
                            });
                        }
                    }
                };
                let note = params.get("note").and_then(Value::as_str).unwrap_or("");
                match self.check_backs.set(&self.chat_id, when, note, self.turn_id.as_deref()) {
                    CheckBackOutcome::Ok(cb) => Ok(CheckBackToolResult {
                        text: json!({
                            "ok": true,
                            "checkBack": self.model_view(&cb),
                            "message": "Set. The person sees it beside the chat and can cancel it. Tell them briefly when you will check back, then end your answer."
                        })
                        .to_string(),
                        fire_at: Some(cb.fire_at),
                        is_error: false,
                    }),
                    CheckBackOutcome::Err { code, message, pending } => {
                        let mut obj = json!({ "ok": false, "code": code, "message": message });
                        if let Some(p) = pending {
                            obj["pending"] = Value::Array(p.iter().map(|c| self.model_view(c)).collect());
                        }
                        Ok(CheckBackToolResult { text: obj.to_string(), fire_at: None, is_error: true })
                    }
                }
            }
            _ => Ok(CheckBackToolResult {
                text: json!({ "ok": false, "code": "invalid_action", "message": "Use set, list or cancel." })
                    .to_string(),
                fire_at: None,
                is_error: true,
            }),
        }
    }
}
