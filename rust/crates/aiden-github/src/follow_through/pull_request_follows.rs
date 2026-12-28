//! Port of `main/services/follow-through/pull-request-follows.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use super::check_backs::{CheckBackTimers, NullTimers};
use super::pull_request_follow::{
    FOLLOW_POLL_SETTLED_MS, FollowNotice, NewFollowInput, PullRequestFollowRecord, checks_needing_logs,
    evaluate_follow, follow_key, follow_may_ask_for_changes, follow_may_probe, follow_read_failed, follow_stayed_quiet,
    follow_unavailable, follow_unchanged, follow_view, new_follow_record, stop_follow,
};
use super::pull_request_follow_github::{FollowProbe, FollowReadResult, FollowReader, FollowTarget};
use super::{
    FollowStartedBy, MAX_PULL_REQUEST_FOLLOWS_PER_CHAT, PullRequestFollowEndReason, PullRequestFollowState,
    PullRequestFollowView,
};
use crate::api::CancelToken;

pub const MAX_PULL_REQUEST_FOLLOWS: usize = 20;
pub const MAX_CONCURRENT_FOLLOW_POLLS: usize = 4;
const MAX_ENDED_PER_CHAT: usize = 3;
pub const FOLLOW_NUDGE_DEBOUNCE_MS: i64 = 5_000;
pub const FOLLOW_NUDGE_MAX_WAIT_MS: i64 = 30_000;
pub const FOLLOW_NUDGE_ACTION_INTERVAL_MS: i64 = 30_000;
pub const FOLLOW_NUDGE_AMBIENT_INTERVAL_MS: i64 = FOLLOW_POLL_SETTLED_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowNudgeKind {
    Action,
    Ambient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingNudge {
    first: i64,
    last: i64,
    interval: i64,
    generation: u64,
}

#[derive(Debug, Clone)]
pub struct StartFollowInput {
    pub chat_id: String,
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
    pub started_by: FollowStartedBy,
}

pub type FollowPostFn = Arc<dyn Fn(&str, FollowNotice) + Send + Sync>;
pub type FollowPersistFn = Arc<dyn Fn(Vec<PullRequestFollowRecord>) + Send + Sync>;
pub type FollowChangeFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type FollowAnsweringFn = Arc<dyn Fn(&str, i64) -> bool + Send + Sync>;
pub type FollowNowFn = Arc<dyn Fn() -> i64 + Send + Sync>;
pub type FollowLogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct PullRequestFollowsDeps {
    pub reader: Arc<dyn FollowReader>,
    pub post: FollowPostFn,
    pub persist: FollowPersistFn,
    pub on_change: Option<FollowChangeFn>,
    pub chat_was_answering: FollowAnsweringFn,
    pub now: FollowNowFn,
    pub log: Option<FollowLogFn>,
    pub timers: Arc<dyn CheckBackTimers>,
}

impl PullRequestFollowsDeps {
    pub fn default_timers() -> Arc<dyn CheckBackTimers> {
        Arc::new(NullTimers::default())
    }
}

struct NudgeTimerState {
    handle: u64,
    at: i64,
}

struct State {
    records: HashMap<String, PullRequestFollowRecord>,
    /// Generation counter per record id so we can detect stop/delete/replacement while in flight.
    generations: HashMap<String, u64>,
    next_gen: u64,
    closed: bool,
    paused_chats: HashSet<String>,
    polls_in_flight: HashMap<String, CancelToken>,
    nudges: HashMap<String, PendingNudge>,
    nudge_timer: Option<NudgeTimerState>,
    ticking_active: bool,
    kick_requested: bool,
}

fn lock_state(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn record_id(chat_id: &str, key: &str) -> String {
    format!("{chat_id}\u{0000}{key}")
}

#[derive(Clone)]
pub struct PullRequestFollows {
    deps: Arc<PullRequestFollowsDeps>,
    state: Arc<Mutex<State>>,
    tick_cv: Arc<Condvar>,
    done_cv: Arc<Condvar>,
}

impl PullRequestFollows {
    pub fn new(deps: PullRequestFollowsDeps) -> Self {
        Self {
            deps: Arc::new(deps),
            state: Arc::new(Mutex::new(State {
                records: HashMap::new(),
                generations: HashMap::new(),
                next_gen: 1,
                closed: false,
                paused_chats: HashSet::new(),
                polls_in_flight: HashMap::new(),
                nudges: HashMap::new(),
                nudge_timer: None,
                ticking_active: false,
                kick_requested: false,
            })),
            tick_cv: Arc::new(Condvar::new()),
            done_cv: Arc::new(Condvar::new()),
        }
    }

    pub fn restore(&self, records: &[PullRequestFollowRecord]) {
        let mut st = lock_state(&self.state);
        for rec in records {
            if rec.version != 1 || rec.chat_id.is_empty() || rec.repository.is_empty() {
                continue;
            }
            let id = record_id(&rec.chat_id, &follow_key(&rec.host, &rec.repository, rec.number));
            let gen_id = st.next_gen;
            st.next_gen += 1;
            st.records.insert(id.clone(), rec.clone());
            st.generations.insert(id, gen_id);
        }
    }

    pub fn list(&self, chat_id: &str) -> Vec<PullRequestFollowView> {
        let st = lock_state(&self.state);
        let mut items: Vec<&PullRequestFollowRecord> = st.records.values().filter(|r| r.chat_id == chat_id).collect();
        items.sort_by_key(|a| std::cmp::Reverse(a.started_at));
        items.into_iter().map(follow_view).collect()
    }

    pub fn all(&self) -> Vec<PullRequestFollowRecord> {
        lock_state(&self.state).records.values().cloned().collect()
    }

    /// Start following a PR, or return the existing view if already following.
    /// Does NOT block on network; callers invoke `kick()` / `kick_async()` to run due polls.
    pub fn follow(&self, input: StartFollowInput) -> Result<PullRequestFollowView, String> {
        let (view, all_records, chat_id) = {
            let mut st = lock_state(&self.state);
            if st.closed {
                return Err("Aiden is closing.".into());
            }
            let key = follow_key(&input.host, &input.repository, input.number);
            let id = record_id(&input.chat_id, &key);
            if let Some(existing) = st.records.get(&id)
                && existing.state == PullRequestFollowState::Following
            {
                return Ok(follow_view(existing));
            }
            let active_total = st.records.values().filter(|r| r.state == PullRequestFollowState::Following).count();
            let active_chat = st
                .records
                .values()
                .filter(|r| r.state == PullRequestFollowState::Following && r.chat_id == input.chat_id)
                .count();
            if active_chat >= MAX_PULL_REQUEST_FOLLOWS_PER_CHAT {
                return Err(format!(
                    "This chat already follows {MAX_PULL_REQUEST_FOLLOWS_PER_CHAT} pull requests. Stop one first."
                ));
            }
            if active_total >= MAX_PULL_REQUEST_FOLLOWS {
                return Err(format!("Aiden already follows {MAX_PULL_REQUEST_FOLLOWS} pull requests. Stop one first."));
            }
            let chat_id = input.chat_id.clone();
            let rec = new_follow_record(NewFollowInput {
                chat_id: input.chat_id,
                host: input.host,
                repository: input.repository,
                number: input.number,
                url: input.url,
                title: input.title,
                started_by: input.started_by,
                now: (self.deps.now)(),
            });
            let view = follow_view(&rec);
            let gen_id = st.next_gen;
            st.next_gen += 1;
            st.records.insert(id.clone(), rec);
            st.generations.insert(id, gen_id);
            Self::prune_ended_locked(&mut st, &chat_id);
            (view, st.records.values().cloned().collect::<Vec<_>>(), chat_id)
        };
        self.notify_changed(&chat_id, all_records);
        Ok(view)
    }

    pub fn stop(
        &self,
        chat_id: &str,
        host: &str,
        repository: &str,
        number: u64,
        reason: PullRequestFollowEndReason,
    ) -> bool {
        let all_records = {
            let mut st = lock_state(&self.state);
            let id = record_id(chat_id, &follow_key(host, repository, number));
            let Some(rec) = st.records.get(&id).cloned() else {
                return false;
            };
            if rec.state != PullRequestFollowState::Following {
                return false;
            }
            if let Some(cancel) = st.polls_in_flight.get(&id) {
                cancel.abort();
            }
            let next = stop_follow(&rec, reason, (self.deps.now)());
            let gen_id = st.next_gen;
            st.next_gen += 1;
            st.records.insert(id.clone(), next);
            st.generations.insert(id.clone(), gen_id);
            st.nudges.remove(&id);
            self.arm_nudge_timer_locked(&mut st);
            st.records.values().cloned().collect::<Vec<_>>()
        };
        self.notify_changed(chat_id, all_records);
        true
    }

    /// Suspend polling for `chat_ids` until the returned closure is called.
    pub fn pause_chats(&self, chat_ids: Vec<String>) -> Box<dyn FnOnce() + Send> {
        {
            let mut st = lock_state(&self.state);
            for c in &chat_ids {
                st.paused_chats.insert(c.clone());
            }
            for (id, cancel) in &st.polls_in_flight {
                if let Some(rec) = st.records.get(id)
                    && st.paused_chats.contains(&rec.chat_id)
                {
                    cancel.abort();
                }
            }
            self.arm_nudge_timer_locked(&mut st);
        }
        let me = self.clone();
        Box::new(move || {
            let mut st = lock_state(&me.state);
            for c in &chat_ids {
                st.paused_chats.remove(c);
            }
            me.arm_nudge_timer_locked(&mut st);
        })
    }

    pub fn delete_chat(&self, chat_id: &str) {
        let all_records = {
            let mut st = lock_state(&self.state);
            let ids: Vec<String> =
                st.records.iter().filter(|(_, r)| r.chat_id == chat_id).map(|(id, _)| id.clone()).collect();
            if ids.is_empty() {
                return;
            }
            for id in ids {
                if let Some(cancel) = st.polls_in_flight.get(&id) {
                    cancel.abort();
                }
                st.records.remove(&id);
                st.generations.remove(&id);
                st.nudges.remove(&id);
            }
            self.arm_nudge_timer_locked(&mut st);
            st.records.values().cloned().collect::<Vec<_>>()
        };
        self.notify_changed(chat_id, all_records);
    }

    pub fn shutdown(&self) {
        let mut st = lock_state(&self.state);
        st.closed = true;
        for cancel in st.polls_in_flight.values() {
            cancel.abort();
        }
        st.nudges.clear();
        self.arm_nudge_timer_locked(&mut st);
        self.tick_cv.notify_all();
    }

    pub fn nudge(&self, chat_id: &str, kind: FollowNudgeKind) -> usize {
        self.nudge_where(|rec| rec.chat_id == chat_id, kind)
    }

    pub fn nudge_matching<F>(&self, chat_id: &str, kind: FollowNudgeKind, which: F) -> usize
    where
        F: Fn(&PullRequestFollowRecord) -> bool,
    {
        self.nudge_where(|rec| rec.chat_id == chat_id && which(rec), kind)
    }

    /// `pullRequestBranchPushed`: a push Aiden made (the Push dialog or a paired device) landed in
    /// `repository`, the credential-free `host/owner/name` the push captured, so every chat's
    /// follows there look again soon. Without one the timed read still catches the change.
    pub fn nudge_after_push(&self, repository: Option<&str>) -> usize {
        let Some(selector) = repository.map(str::to_lowercase).filter(|selector| !selector.is_empty()) else {
            return 0;
        };
        self.nudge_where(
            |rec| format!("{}/{}", rec.host, rec.repository).to_lowercase() == selector,
            FollowNudgeKind::Action,
        )
    }

    pub fn nudge_all(&self, kind: FollowNudgeKind) -> usize {
        self.nudge_where(|_| true, kind)
    }

    /// How many follows have a nudge waiting (a look sooner than their regular poll).
    pub fn pending_nudges(&self) -> usize {
        lock_state(&self.state).nudges.len()
    }

    fn nudge_where<F>(&self, matcher: F, kind: FollowNudgeKind) -> usize
    where
        F: Fn(&PullRequestFollowRecord) -> bool,
    {
        let mut st = lock_state(&self.state);
        if st.closed {
            return 0;
        }
        let now = (self.deps.now)();
        let interval = match kind {
            FollowNudgeKind::Action => FOLLOW_NUDGE_ACTION_INTERVAL_MS,
            FollowNudgeKind::Ambient => FOLLOW_NUDGE_AMBIENT_INTERVAL_MS,
        };
        let ids: Vec<String> = st
            .records
            .iter()
            .filter(|(_, r)| r.state == PullRequestFollowState::Following && matcher(r))
            .map(|(id, _)| id.clone())
            .collect();
        let count = ids.len();
        for id in ids {
            let gen_id = st.next_gen;
            st.next_gen += 1;
            let next = match st.nudges.get(&id).copied() {
                Some(pending) => PendingNudge {
                    first: pending.first,
                    last: now,
                    interval: pending.interval.min(interval),
                    generation: gen_id,
                },
                None => PendingNudge { first: now, last: now, interval, generation: gen_id },
            };
            st.nudges.insert(id, next);
        }
        if count > 0 {
            self.arm_nudge_timer_locked(&mut st);
        }
        count
    }

    fn nudge_due_at(record: &PullRequestFollowRecord, nudge: PendingNudge) -> i64 {
        let debounce = (nudge.last + FOLLOW_NUDGE_DEBOUNCE_MS).min(nudge.first + FOLLOW_NUDGE_MAX_WAIT_MS);
        let min_interval = record.last_checked_at.map_or(i64::MIN, |t| t + nudge.interval);
        let hold = record.hold_until.unwrap_or(i64::MIN);
        debounce.max(min_interval).max(hold)
    }

    fn due_at(st: &State, id: &str, record: &PullRequestFollowRecord) -> i64 {
        match st.nudges.get(id).copied() {
            Some(nudge) => record.next_check_at.min(Self::nudge_due_at(record, nudge)),
            None => record.next_check_at,
        }
    }

    fn arm_nudge_timer_locked(&self, st: &mut State) {
        let mut soonest: Option<i64> = None;
        if !st.closed {
            let dead: Vec<String> = st
                .nudges
                .keys()
                .filter(|id| st.records.get(*id).is_none_or(|r| r.state != PullRequestFollowState::Following))
                .cloned()
                .collect();
            for id in dead {
                st.nudges.remove(&id);
            }
            for (id, nudge) in &st.nudges {
                if let Some(rec) = st.records.get(id) {
                    if st.paused_chats.contains(&rec.chat_id) {
                        continue;
                    }
                    let at = Self::nudge_due_at(rec, *nudge);
                    soonest = Some(soonest.map_or(at, |s| s.min(at)));
                }
            }
        }
        if st.nudge_timer.as_ref().map(|t| t.at) == soonest {
            return;
        }
        if let Some(prev) = st.nudge_timer.take() {
            self.deps.timers.clear(prev.handle);
        }
        let Some(at) = soonest else {
            return;
        };
        let delay = (at - (self.deps.now)()).max(0) as u64;
        let me = self.clone();
        let handle = self.deps.timers.set(
            Box::new(move || {
                {
                    let mut s = lock_state(&me.state);
                    s.nudge_timer = None;
                }
                me.kick_background();
            }),
            delay,
        );
        st.nudge_timer = Some(NudgeTimerState { handle, at });
    }

    /// Start a sweep in the background (used by nudge timers) if one is not already active.
    pub fn kick_background(&self) {
        let should_spawn = {
            let mut st = lock_state(&self.state);
            if st.closed {
                return;
            }
            if st.ticking_active {
                st.kick_requested = true;
                self.tick_cv.notify_all();
                return;
            }
            st.ticking_active = true;
            st.kick_requested = false;
            true
        };
        if should_spawn {
            let me = self.clone();
            std::thread::spawn(move || me.run_tick_loop());
        }
    }

    /// Run all due polls (up to `MAX_CONCURRENT_FOLLOW_POLLS` concurrently) and wait until settled.
    pub fn kick(&self) {
        let should_run = {
            let mut st = lock_state(&self.state);
            if st.closed {
                return;
            }
            if st.ticking_active {
                st.kick_requested = true;
                self.tick_cv.notify_all();
                while st.ticking_active {
                    st = self.done_cv.wait(st).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                return;
            }
            st.ticking_active = true;
            st.kick_requested = false;
            true
        };
        if should_run {
            self.run_tick_loop();
        }
    }

    fn run_tick_loop(&self) {
        loop {
            let to_spawn: Vec<(String, PullRequestFollowRecord, u64, CancelToken, i64)> = {
                let mut st = lock_state(&self.state);
                st.kick_requested = false;
                let mut batch = Vec::new();
                if !st.closed {
                    let now = (self.deps.now)();
                    let available = MAX_CONCURRENT_FOLLOW_POLLS.saturating_sub(st.polls_in_flight.len());
                    if available > 0 {
                        let mut due: Vec<(i64, String)> = st
                            .records
                            .iter()
                            .filter(|(id, rec)| {
                                !st.polls_in_flight.contains_key(*id)
                                    && rec.state == PullRequestFollowState::Following
                                    && !st.paused_chats.contains(&rec.chat_id)
                                    && Self::due_at(&st, id, rec) <= now
                            })
                            .map(|(id, rec)| (Self::due_at(&st, id, rec), id.clone()))
                            .collect();
                        due.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                        for (_, id) in due.into_iter().take(available) {
                            if st.closed {
                                break;
                            }
                            if let Some(rec) = st.records.get(&id).cloned() {
                                let gen_id = st.generations.get(&id).copied().unwrap_or(0);
                                let cancel = CancelToken::new();
                                st.polls_in_flight.insert(id.clone(), cancel.clone());
                                batch.push((id, rec, gen_id, cancel, now));
                            }
                        }
                    }
                }
                batch
            };

            for (id, rec, gen_id, cancel, started_at) in to_spawn {
                let me = self.clone();
                std::thread::spawn(move || {
                    me.run_poll(&id, rec, gen_id, cancel, started_at);
                });
            }

            let mut st = lock_state(&self.state);
            if st.kick_requested && !st.closed && st.polls_in_flight.len() < MAX_CONCURRENT_FOLLOW_POLLS {
                continue;
            }
            if st.polls_in_flight.is_empty() {
                st.ticking_active = false;
                self.arm_nudge_timer_locked(&mut st);
                self.done_cv.notify_all();
                return;
            }
            drop(self.tick_cv.wait(st).unwrap_or_else(std::sync::PoisonError::into_inner));
        }
    }

    fn run_poll(&self, id: &str, record: PullRequestFollowRecord, gen_id: u64, cancel: CancelToken, started_at: i64) {
        let served_gen = {
            let st = lock_state(&self.state);
            st.nudges.get(id).copied().filter(|n| Self::nudge_due_at(&record, *n) <= started_at).map(|n| n.generation)
        };

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.poll(id, &record, gen_id, &cancel)));

        if let Some(sgen) = served_gen {
            let mut st = lock_state(&self.state);
            if st.nudges.get(id).is_some_and(|n| n.generation == sgen) {
                st.nudges.remove(id);
            }
        }

        let err_msg = match result {
            Ok(Ok(())) => None,
            Ok(Err(msg)) => Some(msg),
            Err(_) => Some("panic".into()),
        };

        if let Some(msg) = err_msg {
            let closed = lock_state(&self.state).closed;
            if !cancel.is_aborted() && !closed {
                if let Some(log) = &self.deps.log {
                    log(&format!("A followed pull request could not be read: {msg}"));
                }
                let maybe_all = {
                    let mut st = lock_state(&self.state);
                    if st.generations.get(id).copied() == Some(gen_id) {
                        let failed = follow_read_failed(
                            &record,
                            "Aiden could not read this pull request.",
                            (self.deps.now)(),
                            None,
                        );
                        let new_gen = st.next_gen;
                        st.next_gen += 1;
                        st.records.insert(id.to_owned(), failed);
                        st.generations.insert(id.to_owned(), new_gen);
                        Some(st.records.values().cloned().collect::<Vec<_>>())
                    } else {
                        None
                    }
                };
                if let Some(all_records) = maybe_all {
                    self.notify_changed(&record.chat_id, all_records);
                }
            }
        }

        {
            let mut st = lock_state(&self.state);
            st.polls_in_flight.remove(id);
            self.arm_nudge_timer_locked(&mut st);
        }
        self.tick_cv.notify_all();
    }

    fn poll(
        &self,
        id: &str,
        record: &PullRequestFollowRecord,
        gen_id: u64,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        let probe = if follow_may_ask_for_changes(record) {
            Some(FollowProbe {
                etags: record.etags.clone(),
                skip_if_unchanged: follow_may_probe(record, (self.deps.now)()),
            })
        } else {
            None
        };
        let target = FollowTarget {
            host: record.host.clone(),
            repository: record.repository.clone(),
            number: record.number,
            head_sha: record.head_sha.clone(),
        };
        let read = self.deps.reader.read(&target, Some(cancel), probe.as_ref()).map_err(|e| e.to_string())?;

        if cancel.is_aborted() || lock_state(&self.state).generations.get(id).copied() != Some(gen_id) {
            return Ok(());
        }

        match read {
            FollowReadResult::Unchanged => {
                let admitted = probe.as_ref().is_some_and(|p| p.skip_if_unchanged);
                let next = follow_unchanged(record, (self.deps.now)(), admitted);
                self.commit_record(id, gen_id, &record.chat_id, next, Vec::new());
                return Ok(());
            }
            FollowReadResult::Gone { message } => {
                let next = follow_unavailable(record, &message, (self.deps.now)());
                self.commit_record(id, gen_id, &record.chat_id, next, Vec::new());
                return Ok(());
            }
            FollowReadResult::Retry { message, retry_at } => {
                let next = follow_read_failed(record, &message, (self.deps.now)(), retry_at);
                self.commit_record(id, gen_id, &record.chat_id, next, Vec::new());
                return Ok(());
            }
            FollowReadResult::Ok { mut observation, etags, probed_unchanged, .. } => {
                for comment in &mut observation.comments {
                    if comment.by_viewer && (self.deps.chat_was_answering)(&record.chat_id, comment.created_at) {
                        comment.own_echo = true;
                    }
                }
                let need_logs = checks_needing_logs(record, &observation);
                let logs: HashMap<String, String> = if need_logs.is_empty() {
                    HashMap::new()
                } else {
                    std::thread::scope(|scope| {
                        let handles: Vec<_> = need_logs
                            .iter()
                            .map(|check| {
                                let reader = Arc::clone(&self.deps.reader);
                                let host = &record.host;
                                let repo = &record.repository;
                                scope.spawn(move || {
                                    if cancel.is_aborted() {
                                        return None;
                                    }
                                    reader
                                        .job_log_tail(host, repo, check, Some(cancel))
                                        .map(|tail| (check.name.clone(), tail))
                                })
                            })
                            .collect();
                        let mut map = HashMap::new();
                        for h in handles {
                            if let Ok(Some((k, v))) = h.join() {
                                map.insert(k, v);
                            }
                        }
                        map
                    })
                };

                if cancel.is_aborted() || lock_state(&self.state).generations.get(id).copied() != Some(gen_id) {
                    return Ok(());
                }

                let now = (self.deps.now)();
                let eval = evaluate_follow(record, &observation, &logs, now);
                let eval = if probed_unchanged { follow_stayed_quiet(record, eval, now) } else { eval };
                let mut next = eval.record;
                if next.state == PullRequestFollowState::Following
                    && let Some(new_etags) = etags
                    && !new_etags.is_empty()
                {
                    next.etags = Some(new_etags);
                    next.etags_at = Some(now);
                } else {
                    next.etags = None;
                    next.etags_at = None;
                }
                self.commit_record(id, gen_id, &record.chat_id, next, eval.notices);
            }
        }
        Ok(())
    }

    fn commit_record(
        &self,
        id: &str,
        expected_gen: u64,
        chat_id: &str,
        next: PullRequestFollowRecord,
        notices: Vec<FollowNotice>,
    ) {
        let all_records = {
            let mut st = lock_state(&self.state);
            if st.generations.get(id).copied() != Some(expected_gen) {
                return;
            }
            let ended = next.state == PullRequestFollowState::Ended;
            let new_gen = st.next_gen;
            st.next_gen += 1;
            st.records.insert(id.to_owned(), next);
            st.generations.insert(id.to_owned(), new_gen);
            if ended {
                Self::prune_ended_locked(&mut st, chat_id);
            }
            st.records.values().cloned().collect::<Vec<_>>()
        };
        self.notify_changed(chat_id, all_records);
        for notice in notices {
            (self.deps.post)(chat_id, notice);
        }
    }

    fn prune_ended_locked(st: &mut State, chat_id: &str) {
        let mut ended: Vec<(String, i64)> = st
            .records
            .iter()
            .filter(|(_, r)| r.chat_id == chat_id && r.state == PullRequestFollowState::Ended)
            .map(|(id, r)| (id.clone(), r.ended_at.unwrap_or(0)))
            .collect();
        ended.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (id, _) in ended.into_iter().skip(MAX_ENDED_PER_CHAT) {
            st.records.remove(&id);
            st.generations.remove(&id);
        }
    }

    fn notify_changed(&self, chat_id: &str, all_records: Vec<PullRequestFollowRecord>) {
        (self.deps.persist)(all_records);
        if let Some(on_change) = &self.deps.on_change {
            on_change(chat_id);
        }
    }
}
