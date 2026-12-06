//! `main/services/chat-turn-admission.ts`: the owner that keeps one chat's append-to-generation
//! critical section.
//!
//! A lease can cross awaits while a user message is persisted, then hand off synchronously to
//! generation registration. The owner applies the pure [`transition_chat_turn`] events, keeps the
//! per-pool turn and byte counters, runs the release callbacks exactly once, and expires a lease
//! that is never released through [`LeaseTimers`].
//!
//! The TS class relies on JavaScript's single-threaded callback order: a committing transition
//! installs its new state before running effects, so a release callback that re-enters sees the
//! new state. Here the expiry can fire on a timer thread while the caller settles or reserves, so
//! every check-then-act (reading a pool and charging it, reading a state and committing the next
//! one, checking a chat and inserting its lease) runs inside one reentrant admission gate. The
//! gate is reentrant so a release callback can call back into the admission on the same thread,
//! exactly as a TS callback can.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;

use super::lifecycle::{
    ChatTurnEffect, ChatTurnEvent, ChatTurnLifecycle, ChatTurnPool, ChatTurnPoolName, ChatTurnRejection,
    ChatTurnSkillCustody, ChatTurnSkillCustodyEvent, ChatTurnTransition, INITIAL_CHAT_TURN_LIFECYCLE,
    can_prepare_chat_turn_skill, chat_turn_skill_bytes, holds_chat_turn_authority, is_chat_turn_ready_for_handoff,
    transition_chat_turn, transition_chat_turn_skill_custody,
};

/// `SLASH_LIMITS.formattedInvocationBytes` (`renderer/shared/slash-commands.ts`).
pub const FORMATTED_INVOCATION_BYTES: f64 = 1024.0 * 1024.0;

/// `DEFAULT_LEASE_TTL_MS`.
pub const DEFAULT_LEASE_TTL_MS: f64 = 60_000.0;
/// `DEFAULT_MAX_PREPARED_TURNS`.
pub const DEFAULT_MAX_PREPARED_TURNS: f64 = 16.0;
/// `DEFAULT_MAX_PREPARED_BYTES`.
pub const DEFAULT_MAX_PREPARED_BYTES: f64 = 8.0 * 1024.0 * 1024.0;
/// `DEFAULT_MAX_APPEND_TURNS`.
pub const DEFAULT_MAX_APPEND_TURNS: f64 = 16.0;
/// `DEFAULT_MAX_APPEND_BYTES`.
pub const DEFAULT_MAX_APPEND_BYTES: f64 = 64.0 * 1024.0 * 1024.0;

/// `ChatTurnAdmissionOptions`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatTurnAdmissionOptions {
    /// Lease lifetime before an unreleased lease is revoked.
    pub lease_ttl_ms: f64,
    /// Skill pool turn limit.
    pub max_prepared_turns: f64,
    /// Skill pool byte limit.
    pub max_prepared_bytes: f64,
    /// Append pool turn limit.
    pub max_append_turns: f64,
    /// Append pool byte limit.
    pub max_append_bytes: f64,
}

impl Default for ChatTurnAdmissionOptions {
    fn default() -> Self {
        Self {
            lease_ttl_ms: DEFAULT_LEASE_TTL_MS,
            max_prepared_turns: DEFAULT_MAX_PREPARED_TURNS,
            max_prepared_bytes: DEFAULT_MAX_PREPARED_BYTES,
            max_append_turns: DEFAULT_MAX_APPEND_TURNS,
            max_append_bytes: DEFAULT_MAX_APPEND_BYTES,
        }
    }
}

/// `PreparedSkillInvocation` (`main/services/skill-invocation-turn.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedSkillInvocation {
    /// The formatted prompt handed to the generation.
    pub formatted_prompt: String,
    /// `SkillProvenanceV1`.
    pub provenance: aiden_shared::skill_provenance::SkillProvenanceV1,
    /// The workspace the skill was selected in.
    pub workspace_id: String,
    /// The saved user message that invoked it.
    pub user_message_id: String,
}

/// A refused lease operation, with the copy the caller shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChatTurnError {
    /// `Too many messages are waiting to be saved. Try again in a moment.`
    #[error("Too many messages are waiting to be saved. Try again in a moment.")]
    AppendCapacity,
    /// `This message turn is no longer available.`
    #[error("This message turn is no longer available.")]
    AppendUnavailable,
    /// `Too many skill messages are waiting to start. Try again in a moment.`
    #[error("Too many skill messages are waiting to start. Try again in a moment.")]
    SkillCapacity,
    /// `This skill turn is no longer available.`
    #[error("This skill turn is no longer available.")]
    SkillUnavailable,
    /// A release callback failed; its error reaches the caller after the accounting is finished.
    #[error("{0}")]
    ReleaseCallback(String),
}

/// One scheduled expiry.
pub type LeaseTimerId = u64;

/// Schedules a revoked lease when it is never released. The desktop supplies its runtime's timers;
/// tests supply a fake so no wall clock is involved.
pub trait LeaseTimers: Send + Sync {
    /// Runs `callback` after `delay_ms`. The callback must be safe to drop without running it.
    fn schedule(&self, delay_ms: f64, callback: Box<dyn FnOnce() + Send + Sync>) -> LeaseTimerId;
    /// Stops a scheduled callback. Idempotent.
    fn cancel(&self, id: LeaseTimerId);
}

type TimerSlots = Arc<Mutex<HashMap<LeaseTimerId, std::sync::mpsc::Sender<()>>>>;

/// The default [`LeaseTimers`]: one detached thread per pending expiry, woken by cancellation.
pub struct ThreadLeaseTimers {
    next: AtomicU64,
    slots: TimerSlots,
}

impl Default for ThreadLeaseTimers {
    fn default() -> Self {
        Self { next: AtomicU64::new(0), slots: Arc::default() }
    }
}

impl ThreadLeaseTimers {
    /// A fresh timer set.
    pub fn new() -> Self {
        Self::default()
    }
}

impl LeaseTimers for ThreadLeaseTimers {
    fn schedule(&self, delay_ms: f64, callback: Box<dyn FnOnce() + Send + Sync>) -> LeaseTimerId {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        lock(&self.slots).insert(id, tx);
        let slots = self.slots.clone();
        let millis = if delay_ms.is_finite() && delay_ms > 0.0 { delay_ms.min(u64::MAX as f64) as u64 } else { 0 };
        std::thread::spawn(move || {
            if rx.recv_timeout(std::time::Duration::from_millis(millis))
                == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            {
                lock(&slots).remove(&id);
                callback();
            }
        });
        id
    }

    fn cancel(&self, id: LeaseTimerId) {
        lock(&self.slots).remove(&id);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A reentrant gate: one thread at a time runs admission transitions, and that thread may
/// re-enter from a release or registration callback.
#[derive(Default)]
struct Gate {
    holder: Mutex<(Option<ThreadId>, usize)>,
    free: Condvar,
}

struct GateGuard<'a>(&'a Gate);

impl Gate {
    fn enter(&self) -> GateGuard<'_> {
        let me = std::thread::current().id();
        let mut holder = lock(&self.holder);
        loop {
            match holder.0 {
                None => {
                    *holder = (Some(me), 1);
                    break;
                }
                Some(thread) if thread == me => {
                    holder.1 += 1;
                    break;
                }
                Some(_) => holder = self.free.wait(holder).unwrap_or_else(std::sync::PoisonError::into_inner),
            }
        }
        GateGuard(self)
    }
}

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        let mut holder = lock(&self.0.holder);
        holder.1 = holder.1.saturating_sub(1);
        if holder.1 == 0 {
            holder.0 = None;
            self.0.free.notify_one();
        }
    }
}

type ReleaseCallback = Box<dyn FnMut() -> Result<(), String> + Send + Sync>;

struct TurnData {
    lifecycle: ChatTurnLifecycle,
    prepared_skill_invocation: Option<PreparedSkillInvocation>,
    release_callbacks: Vec<ReleaseCallback>,
    /// A release callback's failure, held until pending work settles.
    release_failure: Option<String>,
    expiry: Option<LeaseTimerId>,
}

struct TurnRecord {
    chat_id: String,
    turn_id: String,
    owner_id: String,
    data: Mutex<TurnData>,
}

#[derive(Default)]
struct Counters {
    skill_turns: f64,
    skill_bytes: f64,
    append_turns: f64,
    append_bytes: f64,
}

struct Inner {
    turns: Mutex<HashMap<String, Arc<TurnRecord>>>,
    reconciliation_required_owners: Mutex<HashSet<String>>,
    counters: Mutex<Counters>,
    options: ChatTurnAdmissionOptions,
    timers: Arc<dyn LeaseTimers>,
    gate: Gate,
}

impl Inner {
    fn pool(&self, name: ChatTurnPoolName) -> ChatTurnPool {
        let counters = lock(&self.counters);
        match name {
            ChatTurnPoolName::Append => ChatTurnPool {
                turns: counters.append_turns,
                bytes: counters.append_bytes,
                max_turns: self.options.max_append_turns,
                max_bytes: self.options.max_append_bytes,
            },
            ChatTurnPoolName::Skill => ChatTurnPool {
                turns: counters.skill_turns,
                bytes: counters.skill_bytes,
                max_turns: self.options.max_prepared_turns,
                max_bytes: self.options.max_prepared_bytes,
            },
        }
    }

    fn charge(&self, name: ChatTurnPoolName, turns: f64, bytes: f64) {
        let mut counters = lock(&self.counters);
        match name {
            ChatTurnPoolName::Append => {
                counters.append_turns += turns;
                counters.append_bytes += bytes;
            }
            ChatTurnPoolName::Skill => {
                counters.skill_turns += turns;
                counters.skill_bytes += bytes;
            }
        }
    }

    fn finalize(&self, record: &Arc<TurnRecord>) {
        let mut turns = lock(&self.turns);
        let remove = turns.get(&record.chat_id).is_some_and(|current| Arc::ptr_eq(current, record));
        if !remove {
            return;
        }
        turns.remove(&record.chat_id);
        drop(turns);
        let expiry = lock(&record.data).expiry.take();
        if let Some(expiry) = expiry {
            self.timers.cancel(expiry);
        }
    }

    fn run_release_callbacks(&self, record: &Arc<TurnRecord>) -> Option<String> {
        let (callbacks, expiry) = {
            let mut data = lock(&record.data);
            (std::mem::take(&mut data.release_callbacks), data.expiry.take())
        };
        if let Some(expiry) = expiry {
            self.timers.cancel(expiry);
        }
        let mut failure = None;
        for mut callback in callbacks {
            if let Err(error) = callback() {
                failure.get_or_insert(error);
            }
        }
        failure
    }

    /// Apply one event and execute its effects, in order.
    fn commit(&self, record: &Arc<TurnRecord>, event: ChatTurnEvent) -> Result<ChatTurnTransition, ChatTurnError> {
        let _gate = self.gate.enter();
        // A callback below can re-enter with another event, so the new state must already be in
        // place.
        let transition = {
            let mut data = lock(&record.data);
            let transition = transition_chat_turn(data.lifecycle, event);
            data.lifecycle = transition.state;
            transition
        };
        let mut failure = None;
        for effect in &transition.effects {
            match effect {
                ChatTurnEffect::Budget { pool, turns, bytes } => self.charge(*pool, *turns, *bytes),
                ChatTurnEffect::Revoked => failure = self.run_release_callbacks(record),
                ChatTurnEffect::Finalize => self.finalize(record),
            }
        }
        // A failing callback must not strand the chat: its accounting is finished first, and the
        // failure then reaches the caller. Pending work holds the failure until it has settled.
        let mut data = lock(&record.data);
        let Some(error) = failure.or_else(|| data.release_failure.take()) else { return Ok(transition) };
        if data.lifecycle.preparation == super::lifecycle::Preparation::Pending {
            data.release_failure = Some(error);
            return Ok(transition);
        }
        Err(ChatTurnError::ReleaseCallback(error))
    }
}

/// `releaseSkillReservation`: a generation's handle on the skill charge it took over at handoff.
/// Cheap to clone; every call refunds at most once, in every order of release and registration.
#[derive(Clone)]
pub struct SkillReservationRelease {
    inner: Arc<Inner>,
    custody: Arc<Mutex<ChatTurnSkillCustody>>,
    held_bytes: Option<f64>,
}

impl std::fmt::Debug for SkillReservationRelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkillReservationRelease").field("held_bytes", &self.held_bytes).finish_non_exhaustive()
    }
}

impl SkillReservationRelease {
    fn advance(&self, event: ChatTurnSkillCustodyEvent) {
        let _gate = self.inner.gate.enter();
        let mut custody = lock(&self.custody);
        let (next, refund) = transition_chat_turn_skill_custody(*custody, event);
        *custody = next;
        if refund && let Some(bytes) = self.held_bytes {
            self.inner.charge(ChatTurnPoolName::Skill, -1.0, -bytes);
        }
    }

    /// The generation finished with the prompt: refund its skill charge (at most once).
    pub fn release(&self) {
        self.advance(ChatTurnSkillCustodyEvent::ReleaseRequested);
    }
}

/// Why a [`ChatTurnAdmission::handoff`] did not complete.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HandoffFailure<E> {
    /// The lease's own accounting refused or reported the handoff.
    #[error(transparent)]
    Turn(#[from] ChatTurnError),
    /// The generation registration failed; the lease stayed intact.
    #[error("{0}")]
    Registration(E),
}

/// `ChatTurnAdmission`: owns the append-to-generation critical section for every chat. Cheap to
/// clone; clones share the same counters and leases.
#[derive(Clone)]
pub struct ChatTurnAdmission(Arc<Inner>);

impl std::fmt::Debug for ChatTurnAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatTurnAdmission").field("options", &self.0.options).finish_non_exhaustive()
    }
}

/// `ChatTurnLease`: one chat's turn, from append admission to generation handoff.
#[derive(Clone)]
pub struct ChatTurnLease(Arc<LeaseShared>);

struct LeaseShared {
    inner: Arc<Inner>,
    record: Arc<TurnRecord>,
}

impl std::fmt::Debug for ChatTurnLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatTurnLease")
            .field("chat_id", &self.0.record.chat_id)
            .field("turn_id", &self.0.record.turn_id)
            .field("owner_id", &self.0.record.owner_id)
            .finish_non_exhaustive()
    }
}

impl ChatTurnLease {
    /// `lease.chatId`.
    pub fn chat_id(&self) -> &str {
        &self.0.record.chat_id
    }

    /// `lease.turnId`.
    pub fn turn_id(&self) -> &str {
        &self.0.record.turn_id
    }

    /// `lease.ownerId`.
    pub fn owner_id(&self) -> &str {
        &self.0.record.owner_id
    }

    /// Events from a lease that no longer occupies the chat are ignored.
    fn current_record(&self) -> Option<Arc<TurnRecord>> {
        let record = lock(&self.0.inner.turns).get(&self.0.record.chat_id).cloned()?;
        Arc::ptr_eq(&record, &self.0.record).then_some(record)
    }

    /// Reads the pool and commits the reservation as one step, so concurrent leases cannot both
    /// pass the limit check.
    fn reserve(
        &self,
        pool: ChatTurnPoolName,
        event: impl FnOnce(ChatTurnPool) -> ChatTurnEvent,
    ) -> Result<Option<ChatTurnRejection>, ChatTurnError> {
        let _gate = self.0.inner.gate.enter();
        match self.current_record() {
            Some(record) => Ok(self.0.inner.commit(&record, event(self.0.inner.pool(pool)))?.rejected),
            None => Ok(Some(ChatTurnRejection::Unavailable)),
        }
    }

    /// `lease.isActive()`.
    pub fn is_active(&self) -> bool {
        self.current_record().is_some_and(|record| holds_chat_turn_authority(&lock(&record.data).lifecycle))
    }

    /// `lease.reserveAppendPayload(bytes)`.
    pub fn reserve_append_payload(&self, bytes: f64) -> Result<(), ChatTurnError> {
        match self.reserve(ChatTurnPoolName::Append, |pool| ChatTurnEvent::ReserveAppend { bytes, pool })? {
            Some(ChatTurnRejection::Capacity) => Err(ChatTurnError::AppendCapacity),
            Some(_) => Err(ChatTurnError::AppendUnavailable),
            None => Ok(()),
        }
    }

    /// `lease.reserveSkillPreparation()`: reserves the largest formatted invocation.
    pub fn reserve_skill_preparation(&self) -> Result<(), ChatTurnError> {
        match self.reserve(ChatTurnPoolName::Skill, |pool| ChatTurnEvent::ReserveSkill {
            bytes: FORMATTED_INVOCATION_BYTES,
            pool,
        })? {
            Some(ChatTurnRejection::Capacity) => Err(ChatTurnError::SkillCapacity),
            Some(_) => Err(ChatTurnError::SkillUnavailable),
            None => Ok(()),
        }
    }

    /// `lease.prepareSkillInvocation(invocation)`.
    pub fn prepare_skill_invocation(&self, invocation: PreparedSkillInvocation) -> Result<(), ChatTurnError> {
        let _gate = self.0.inner.gate.enter();
        let Some(record) = self.current_record() else {
            return Err(ChatTurnError::SkillUnavailable);
        };
        // The payload is measured only for a turn that can still accept it.
        if !can_prepare_chat_turn_skill(&lock(&record.data).lifecycle) {
            return Err(ChatTurnError::SkillUnavailable);
        }
        let bytes = invocation.formatted_prompt.len() as f64;
        match self.0.inner.commit(&record, ChatTurnEvent::PrepareSkill { bytes })?.rejected {
            Some(ChatTurnRejection::Capacity) => return Err(ChatTurnError::SkillCapacity),
            Some(_) => return Err(ChatTurnError::SkillUnavailable),
            None => {}
        }
        lock(&record.data).prepared_skill_invocation = Some(invocation);
        Ok(())
    }

    /// `lease.settleAsyncWork(options)`: marks work ready for handoff. A cached first-send receipt
    /// stays charged until release.
    pub fn settle_async_work(&self, retain_append_payload_until_release: bool) -> Result<(), ChatTurnError> {
        let _gate = self.0.inner.gate.enter();
        let Some(record) = self.current_record() else { return Ok(()) };
        self.0.inner.commit(&record, ChatTurnEvent::Settle { retain_append: retain_append_payload_until_release })?;
        Ok(())
    }

    /// `lease.onReleased(cleanup)`: runs at once on a released lease. A failing callback is
    /// reported as [`ChatTurnError::ReleaseCallback`].
    pub fn on_released(
        &self,
        mut cleanup: impl FnMut() -> Result<(), String> + Send + Sync + 'static,
    ) -> Result<(), ChatTurnError> {
        let _gate = self.0.inner.gate.enter();
        if !self.is_active() {
            return cleanup().map_err(ChatTurnError::ReleaseCallback);
        }
        lock(&self.0.record.data).release_callbacks.push(Box::new(cleanup));
        Ok(())
    }

    /// `lease.release()`: revokes the lease and runs its release callbacks.
    pub fn release(&self) -> Result<(), ChatTurnError> {
        let _gate = self.0.inner.gate.enter();
        let Some(record) = self.current_record() else { return Ok(()) };
        self.0.inner.commit(&record, ChatTurnEvent::Revoke)?;
        Ok(())
    }
}

impl ChatTurnAdmission {
    /// A fresh admission over the default timers.
    pub fn new(options: ChatTurnAdmissionOptions) -> Self {
        Self::with_timers(options, Arc::new(ThreadLeaseTimers::new()))
    }

    /// A fresh admission over `timers`.
    pub fn with_timers(options: ChatTurnAdmissionOptions, timers: Arc<dyn LeaseTimers>) -> Self {
        Self(Arc::new(Inner {
            turns: Mutex::new(HashMap::new()),
            reconciliation_required_owners: Mutex::new(HashSet::new()),
            counters: Mutex::new(Counters::default()),
            options,
            timers,
            gate: Gate::default(),
        }))
    }

    /// `tryBegin(chatId, turnId, ownerId, generationBusy)`: one lease per chat, and none while the
    /// owner is fenced or the chat is already generating.
    pub fn try_begin(
        &self,
        chat_id: &str,
        turn_id: &str,
        owner_id: &str,
        generation_busy: bool,
    ) -> Option<ChatTurnLease> {
        let _gate = self.0.gate.enter();
        if generation_busy || lock(&self.0.turns).contains_key(chat_id) || self.requires_append_reconciliation(owner_id)
        {
            return None;
        }
        let record = Arc::new(TurnRecord {
            chat_id: chat_id.to_owned(),
            turn_id: turn_id.to_owned(),
            owner_id: owner_id.to_owned(),
            data: Mutex::new(TurnData {
                lifecycle: INITIAL_CHAT_TURN_LIFECYCLE,
                prepared_skill_invocation: None,
                release_callbacks: Vec::new(),
                release_failure: None,
                expiry: None,
            }),
        });
        lock(&self.0.turns).insert(chat_id.to_owned(), record.clone());
        let lease = ChatTurnLease(Arc::new(LeaseShared { inner: self.0.clone(), record: record.clone() }));
        let weak = Arc::downgrade(&record);
        let inner = self.0.clone();
        let expiry = self.0.timers.schedule(
            self.0.options.lease_ttl_ms,
            Box::new(move || {
                if let Some(record) = weak.upgrade() {
                    drop(inner.commit(&record, ChatTurnEvent::Revoke));
                }
            }),
        );
        lock(&record.data).expiry = Some(expiry);
        Some(lease)
    }

    /// `isAdmitted(chatId)`.
    pub fn is_admitted(&self, chat_id: &str) -> bool {
        lock(&self.0.turns).contains_key(chat_id)
    }

    /// Fails closed for the lifetime of a renderer document after storage could not determine
    /// whether an append crossed its durability barrier.
    pub fn mark_append_reconciliation_required(&self, owner_id: &str) {
        if !owner_id.is_empty() {
            lock(&self.0.reconciliation_required_owners).insert(owner_id.to_owned());
        }
    }

    /// `requiresAppendReconciliation(ownerId)`.
    pub fn requires_append_reconciliation(&self, owner_id: &str) -> bool {
        lock(&self.0.reconciliation_required_owners).contains(owner_id)
    }

    /// `clearAppendReconciliationRequired(ownerId)`.
    pub fn clear_append_reconciliation_required(&self, owner_id: &str) {
        lock(&self.0.reconciliation_required_owners).remove(owner_id);
    }

    /// `owns(chatId, turnId, ownerId)`: the lease is settled and still this identity's.
    pub fn owns(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> bool {
        let record = lock(&self.0.turns).get(chat_id).cloned();
        record.is_some_and(|record| {
            is_chat_turn_ready_for_handoff(&lock(&record.data).lifecycle)
                && record.turn_id == turn_id
                && record.owner_id == owner_id
        })
    }

    /// `releaseMatching(chatId, turnId, ownerId)`, for callers that only need the answer. A
    /// failing release callback still finishes the accounting; use [`Self::try_release_matching`]
    /// to see its error.
    pub fn release_matching(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> bool {
        self.try_release_matching(chat_id, turn_id, owner_id).unwrap_or(true)
    }

    /// `releaseMatching(chatId, turnId, ownerId)`: a release callback's failure reaches the caller
    /// after the lease has been released, as the TS throw does.
    pub fn try_release_matching(&self, chat_id: &str, turn_id: &str, owner_id: &str) -> Result<bool, ChatTurnError> {
        let _gate = self.0.gate.enter();
        let Some(lease) = self.lease_of(chat_id) else { return Ok(false) };
        if lease.turn_id() != turn_id || lease.owner_id() != owner_id {
            return Ok(false);
        }
        lease.release()?;
        Ok(true)
    }

    /// `releaseChat(chatId)`, for callers that only need the answer; see
    /// [`Self::try_release_chat`].
    pub fn release_chat(&self, chat_id: &str) -> bool {
        self.try_release_chat(chat_id).unwrap_or(true)
    }

    /// `releaseChat(chatId)`: a release callback's failure reaches the caller.
    pub fn try_release_chat(&self, chat_id: &str) -> Result<bool, ChatTurnError> {
        let _gate = self.0.gate.enter();
        let Some(lease) = self.lease_of(chat_id) else { return Ok(false) };
        lease.release()?;
        Ok(true)
    }

    /// `releaseAll()`: every admitted chat. Every lease is released even when a callback fails;
    /// see [`Self::try_release_all`] for the first failure.
    pub fn release_all(&self) {
        drop(self.try_release_all());
    }

    /// `releaseAll()`: every admitted chat is released, then the first release callback failure
    /// reaches the caller.
    pub fn try_release_all(&self) -> Result<(), ChatTurnError> {
        let _gate = self.0.gate.enter();
        let chats: Vec<String> = lock(&self.0.turns).keys().cloned().collect();
        let mut failure = None;
        for lease in chats.iter().filter_map(|chat| self.lease_of(chat)) {
            if let Err(error) = lease.release() {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn lease_of(&self, chat_id: &str) -> Option<ChatTurnLease> {
        let record = lock(&self.0.turns).get(chat_id).cloned()?;
        Some(ChatTurnLease(Arc::new(LeaseShared { inner: self.0.clone(), record })))
    }

    /// Register generation ownership and release the matching append lease as one synchronous
    /// operation. A failing registration keeps the lease intact so the caller can fail closed or
    /// release it deliberately; its error is returned after the lease has recorded the failure.
    pub fn handoff<E>(
        &self,
        chat_id: &str,
        turn_id: &str,
        owner_id: &str,
        register_generation: impl FnOnce(Option<&PreparedSkillInvocation>, SkillReservationRelease) -> Result<(), E>,
    ) -> Result<bool, HandoffFailure<E>> {
        let _gate = self.0.gate.enter();
        let Some(record) = lock(&self.0.turns).get(chat_id).cloned() else { return Ok(false) };
        if record.turn_id != turn_id || record.owner_id != owner_id {
            return Ok(false);
        }
        let held_skill_bytes = chat_turn_skill_bytes(&lock(&record.data).lifecycle);
        if self.0.commit(&record, ChatTurnEvent::BeginRegistration)?.rejected.is_some() {
            return Ok(false);
        }
        let release = SkillReservationRelease {
            inner: self.0.clone(),
            custody: Arc::new(Mutex::new(if held_skill_bytes.is_some() {
                ChatTurnSkillCustody::Lease
            } else {
                ChatTurnSkillCustody::Released
            })),
            held_bytes: held_skill_bytes,
        };
        let prepared = lock(&record.data).prepared_skill_invocation.clone();
        if let Err(error) = register_generation(prepared.as_ref(), release.clone()) {
            release.advance(ChatTurnSkillCustodyEvent::RegistrationFailed);
            // TS throws a release-callback failure from this commit before the registration
            // error; the lease's accounting is complete either way.
            self.0.commit(&record, ChatTurnEvent::RegistrationFailed)?;
            return Err(HandoffFailure::Registration(error));
        }
        // The prompt remains charged after the append lease disappears because initialization
        // and the active Agent still retain its expanded bytes.
        release.advance(ChatTurnSkillCustodyEvent::Transferred);
        self.0.commit(&record, ChatTurnEvent::RegistrationSucceeded)?;
        Ok(true)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use super::*;

    #[test]
    fn release_all_releases_every_admitted_chat_and_runs_its_callbacks() {
        let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
        let released = Arc::new(AtomicUsize::new(0));
        for chat in ["chat-a", "chat-b"] {
            let lease = admission.try_begin(chat, "turn", "owner", false).expect("lease");
            let released = released.clone();
            lease
                .on_released(move || {
                    released.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .unwrap();
            lease.settle_async_work(false).unwrap();
        }
        admission.release_all();
        assert_eq!(released.load(Ordering::SeqCst), 2);
        assert!(!admission.is_admitted("chat-a"));
        assert!(!admission.is_admitted("chat-b"));
    }

    #[test]
    fn the_default_timers_revoke_an_unreleased_lease_on_their_own_thread() {
        let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions {
            lease_ttl_ms: 10.0,
            ..ChatTurnAdmissionOptions::default()
        });
        let lease = admission.try_begin("chat", "turn", "owner", false).expect("lease");
        lease.reserve_append_payload(4.0).unwrap();
        let (expired, fired) = std::sync::mpsc::channel();
        lease
            .on_released(move || {
                expired.send(()).ok();
                Ok(())
            })
            .unwrap();
        // The expiry runs the release callbacks on the timer's own thread.
        assert_eq!(fired.recv_timeout(Duration::from_secs(10)), Ok(()), "the expiry never fired");
        assert!(!lease.is_active());
        // Revoked but unsettled: the chat stays admitted until the admitted work settles.
        assert!(admission.is_admitted("chat"));
        lease.settle_async_work(false).unwrap();
        assert!(!admission.is_admitted("chat"));
    }
}
