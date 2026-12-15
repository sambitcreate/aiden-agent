//! Bot plans service: `main/services/bot-plans/plans.ts`.
//!
//! One keyed serial per Bot, durable version-one records with hash-only ended receipts, one-use
//! operation permits, and an effect-admission fence that checks the plan again after every
//! awaited publication step.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};

use aiden_core::Clock as _;
use aiden_fs::StoreError;
use aiden_fs::durable::{WriteAtomic, WriteJson, write_json_atomic};

use super::coverage::{BotPlanCoverCheck, bot_plan_covered_items};
use super::lifecycle::{BotPlanEndReason, BotPlanRunEndPort};
use super::model::{
    BOT_PLAN_ENDED_SHOWN_MS, BOT_PLAN_MAX_MS, BotPlanDecision, BotPlanEndedStatus, BotPlanProposal,
    BotPlanRecordStatus, BotPlanStatus, BotPlanStepStatus, BotPlanStepView, BotPlanView, bot_plan_item_view,
    bot_session_directory, is_path_safe_bot_id, request_ids_intersect,
};
use super::runtime::{BotWorker, PlanError, PlanSignal, Task, lock_or_recover, result_channel, wait_condvar};
use super::store::{
    BOT_PLAN_FILE_VERSION, BOT_PLAN_HISTORY_MAX, BotPlanFile, BotPlanReceipt, BotPlanRecord, PlanReservation,
    bot_plan_file_value, is_bot_plan_proposal, parse_bot_plan_file,
};
use super::support::sha256_hex;
use super::validate::bot_plan_proposal_fingerprint;

/// `plans.json`.
pub const BOT_PLANS_FILE: &str = "plans.json";
/// The owner-ended sentinel error (`OwnerEnded`).
const OWNER_ENDED: &str = "The plan owner ended.";
/// One day of ended-record retention.
const ENDED_RETENTION_MS: i64 = 24 * 60 * 60_000;

/// `request()` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotPlanRequestResult {
    /// Approved.
    Approved {
        /// Only the original live waiter is fresh.
        fresh: bool,
        /// Expiry.
        expires_at: i64,
    },
    /// Declined with Not now.
    Declined,
    /// Ended (stopped, forgotten, expired, or an unavailable store).
    Ended,
}

impl BotPlanRequestResult {
    /// The TS status string.
    pub fn status(&self) -> &'static str {
        match self {
            Self::Approved { .. } => "approved",
            Self::Declined => "declined",
            Self::Ended => "ended",
        }
    }

    fn for_waiter(&self, original: bool) -> Self {
        match self {
            Self::Approved { fresh, expires_at } => {
                Self::Approved { fresh: original && *fresh, expires_at: *expires_at }
            }
            other => other.clone(),
        }
    }
}

/// `respond()` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotPlanRespondOutcome {
    /// Applied.
    Done,
    /// No matching waiting card or active plan.
    NotWaiting,
}

/// `BotPlanStepOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotPlanStepOutcome {
    /// Step marked.
    Marked,
    /// The final step finished the plan.
    Finished,
    /// No plan for the run.
    NoPlan,
    /// No such step.
    NoStep,
    /// Already done with the same status.
    AlreadyDone,
    /// Already skipped with the same status.
    AlreadySkipped,
}

/// The step status a mark sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotPlanStepMark {
    /// Done.
    Done,
    /// Skipped.
    Skipped,
}

impl BotPlanStepMark {
    fn status(self) -> BotPlanStepStatus {
        match self {
            Self::Done => BotPlanStepStatus::Done,
            Self::Skipped => BotPlanStepStatus::Skipped,
        }
    }
}

/// A one-use operation permit minted by `cover`.
pub struct BotPlanPermit {
    /// Bot id.
    pub bot_id: String,
    /// Plan id.
    pub plan_id: String,
    /// Host execution identity.
    pub execution_id: String,
    /// Host operation fingerprint.
    pub operation_fingerprint: String,
    issued: u64,
}

impl std::fmt::Debug for BotPlanPermit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BotPlanPermit")
            .field("bot_id", &self.bot_id)
            .field("plan_id", &self.plan_id)
            .field("execution_id", &self.execution_id)
            .field("operation_fingerprint", &self.operation_fingerprint)
            .finish_non_exhaustive()
    }
}

impl BotPlanPermit {
    fn clone_issued(&self) -> Self {
        Self {
            bot_id: self.bot_id.clone(),
            plan_id: self.plan_id.clone(),
            execution_id: self.execution_id.clone(),
            operation_fingerprint: self.operation_fingerprint.clone(),
            issued: self.issued,
        }
    }

    /// A structural copy that was never issued: the Rust equivalent of TS `{ ...permit }`.
    pub fn unissued_copy(&self) -> Self {
        Self {
            bot_id: self.bot_id.clone(),
            plan_id: self.plan_id.clone(),
            execution_id: self.execution_id.clone(),
            operation_fingerprint: self.operation_fingerprint.clone(),
            issued: 0,
        }
    }
}

/// `admit()` result.
#[derive(Debug)]
pub enum BotAdmitOutcome<T> {
    /// Refused.
    NotAdmitted,
    /// Admitted; `started` is the running effect.
    Admitted {
        /// The effect handle (the same handle for a replay of one reservation).
        started: StartedEffect<T>,
    },
}

/// A started effect. The same underlying effect is returned to a replay until it settles.
pub struct StartedEffect<T> {
    slot: Arc<EffectSlot>,
    marker: std::marker::PhantomData<fn() -> T>,
}

impl<T> Clone for StartedEffect<T> {
    fn clone(&self) -> Self {
        Self { slot: Arc::clone(&self.slot), marker: std::marker::PhantomData }
    }
}

impl<T> std::fmt::Debug for StartedEffect<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("StartedEffect").finish_non_exhaustive()
    }
}

impl<T> StartedEffect<T> {
    fn from_slot(slot: Arc<EffectSlot>) -> Self {
        Self { slot, marker: std::marker::PhantomData }
    }

    /// Whether both handles point at the same running effect.
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.slot, &other.slot)
    }
}

impl<T: Send + Sync + 'static> StartedEffect<T> {
    /// Wait for the effect result. Every handle and every replay sees the same settled value.
    pub fn wait(&self) -> Result<Arc<T>, PlanError> {
        let mut guard = lock_or_recover(&self.slot.result);
        loop {
            if let Some(result) = guard.clone() {
                return match result {
                    Ok(value) => Arc::downcast::<T>(value)
                        .map_err(|_| PlanError::new("The Bot plan effect returned an unexpected value.")),
                    Err(error) => Err(error),
                };
            }
            guard = wait_condvar(&self.slot.ready, guard);
        }
    }
}

struct EffectSlot {
    result: Mutex<Option<Result<Arc<dyn Any + Send + Sync>, PlanError>>>,
    ready: Condvar,
}

impl EffectSlot {
    fn new() -> Self {
        Self { result: Mutex::new(None), ready: Condvar::new() }
    }

    fn complete(&self, value: Result<Arc<dyn Any + Send + Sync>, PlanError>) {
        {
            let mut result = lock_or_recover(&self.result);
            *result = Some(value);
        }
        self.ready.notify_all();
    }
}

/// `BotPlanRequest`.
#[derive(Clone)]
pub struct BotPlanRequest {
    /// Bot id.
    pub bot_id: String,
    /// Plan id.
    pub plan_id: String,
    /// Tool call id.
    pub tool_call_id: String,
    /// The proposal to show.
    pub proposal: BotPlanProposal,
    /// Request ids the plan serves.
    pub request_ids: Vec<String>,
    /// Origin.
    pub from: Option<String>,
    /// Delivery deadline.
    pub deadline: Option<i64>,
    /// Owner signal.
    pub signal: Option<PlanSignal>,
}

impl BotPlanRequest {
    /// A request with the required fields.
    pub fn new(
        bot_id: impl Into<String>,
        plan_id: impl Into<String>,
        tool_call_id: impl Into<String>,
        proposal: BotPlanProposal,
        request_ids: Vec<String>,
    ) -> Self {
        Self {
            bot_id: bot_id.into(),
            plan_id: plan_id.into(),
            tool_call_id: tool_call_id.into(),
            proposal,
            request_ids,
            from: None,
            deadline: None,
            signal: None,
        }
    }
}

/// `knownBot(botId)`.
pub type KnownBotFn = Arc<dyn Fn(&str) -> Result<bool, PlanError> + Send + Sync>;
/// A plan change listener.
pub type PlanChangeListener = Arc<dyn Fn(&str) + Send + Sync>;
/// The clock.
pub type PlanClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;
/// `revalidate(botId, proposal)`.
pub type PlanRevalidateFn = Arc<dyn Fn(&str, &BotPlanProposal) -> Result<(), PlanError> + Send + Sync>;
/// `revokeAccess(botId, planId)`.
pub type PlanRevokeAccessFn = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// `BotPlansOptions`.
#[derive(Clone)]
pub struct BotPlansOptions {
    /// Profile directory (`<profile>/bots/<dir>/plans.json`).
    pub profile_dir: PathBuf,
    /// Whether the Bot still exists.
    pub known_bot: KnownBotFn,
    /// Time source (milliseconds).
    pub now: PlanClockFn,
    /// Revalidate a captured proposal immediately before publication/effects.
    pub revalidate: PlanRevalidateFn,
    /// Revoke a plan-owned access grant synchronously.
    pub revoke_access: PlanRevokeAccessFn,
}

impl BotPlansOptions {
    /// Options with the system clock.
    pub fn new(
        profile_dir: impl Into<PathBuf>,
        known_bot: impl Fn(&str) -> Result<bool, PlanError> + Send + Sync + 'static,
        revalidate: impl Fn(&str, &BotPlanProposal) -> Result<(), PlanError> + Send + Sync + 'static,
        revoke_access: impl Fn(&str, &str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            profile_dir: profile_dir.into(),
            known_bot: Arc::new(known_bot),
            now: Arc::new(|| aiden_core::SystemClock::new().now_ms()),
            revalidate: Arc::new(revalidate),
            revoke_access: Arc::new(revoke_access),
        }
    }

    /// Use a fixed clock.
    pub fn with_now(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.now = Arc::new(now);
        self
    }
}

struct Waiter {
    original: bool,
    sender: Sender<Result<BotPlanRequestResult, PlanError>>,
}

struct Waiting {
    request: BotPlanRequest,
    identity: String,
    waiters: Vec<Waiter>,
}

struct TimerEntry {
    plan_id: String,
    deadline: i64,
}

struct TerminatingGuard {
    shared: Arc<PlansShared>,
    bot_id: String,
}

impl Drop for TerminatingGuard {
    fn drop(&mut self) {
        let mut terminating = lock_or_recover(&self.shared.terminating);
        if let Some(count) = terminating.get_mut(&self.bot_id) {
            if *count > 1 {
                *count -= 1;
            } else {
                terminating.remove(&self.bot_id);
            }
        }
    }
}

/// `createBotPlans`.
pub struct BotPlans {
    shared: Arc<PlansShared>,
}

impl Drop for BotPlans {
    fn drop(&mut self) {
        let workers: Vec<Arc<BotWorker>> = {
            let mut workers = lock_or_recover(&self.shared.workers);
            workers.drain().map(|(_, worker)| worker).collect()
        };
        for worker in workers {
            worker.stop();
        }
    }
}

/// A plan change subscription.
pub struct ChangeSubscription {
    shared: Arc<PlansShared>,
    id: u64,
}

impl ChangeSubscription {
    /// Stop listening.
    pub fn off(self) {
        lock_or_recover(&self.shared.listeners).remove(&self.id);
    }
}

struct PlansShared {
    options: BotPlansOptions,
    deleted: Mutex<HashSet<String>>,
    unreadable: Mutex<HashSet<String>>,
    had_store: Mutex<HashSet<String>>,
    waiting: Mutex<HashMap<String, Waiting>>,
    fresh: Mutex<HashMap<String, Option<PlanSignal>>>,
    listeners: Mutex<BTreeMap<u64, PlanChangeListener>>,
    next_listener: AtomicU64,
    issued: Mutex<HashSet<u64>>,
    started: Mutex<HashMap<String, Arc<EffectSlot>>>,
    terminal: Mutex<HashMap<String, HashMap<String, BotPlanRecord>>>,
    observed: Mutex<HashMap<String, HashMap<String, BotPlanRecord>>>,
    timers: Mutex<HashMap<String, TimerEntry>>,
    terminating: Mutex<HashMap<String, usize>>,
    workers: Mutex<HashMap<String, Arc<BotWorker>>>,
    next_permit: AtomicU64,
}

fn key_of(bot_id: &str, plan_id: &str) -> String {
    serde_json::json!([bot_id, plan_id]).to_string()
}

fn started_key(bot_id: &str, plan_id: &str, execution_id: &str) -> String {
    serde_json::json!([bot_id, serde_json::json!([plan_id, execution_id]).to_string()]).to_string()
}

fn allowed_plan_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn identity_value(
    bot_id: &str,
    plan_id: &str,
    tool_call_id: &str,
    proposal_fingerprint: &str,
    request_ids: &[String],
    from: Option<&str>,
    deadline: Option<i64>,
) -> String {
    let mut sorted = request_ids.to_vec();
    sorted.sort();
    sha256_hex(
        &serde_json::json!([bot_id, plan_id, tool_call_id, proposal_fingerprint, sorted, from, deadline]).to_string(),
    )
}

fn request_identity(request: &BotPlanRequest) -> String {
    identity_value(
        &request.bot_id,
        &request.plan_id,
        &request.tool_call_id,
        &bot_plan_proposal_fingerprint(&request.proposal),
        &request.request_ids,
        request.from.as_deref(),
        request.deadline,
    )
}

fn record_identity(record: &BotPlanRecord) -> String {
    identity_value(
        &record.bot_id,
        &record.plan_id,
        &record.tool_call_id,
        &bot_plan_proposal_fingerprint(&record.proposal),
        &record.request_ids,
        record.from.as_deref(),
        record.deadline,
    )
}

fn usage(plan: &BotPlanRecord, except: Option<&str>) -> BTreeMap<String, i64> {
    let mut used = BTreeMap::new();
    for (execution_id, entry) in &plan.counted {
        if except == Some(execution_id.as_str()) {
            continue;
        }
        for id in &entry.item_ids {
            *used.entry(id.clone()).or_insert(0) += 1;
        }
    }
    used
}

fn view_of(record: &BotPlanRecord) -> BotPlanView {
    let used = usage(record, None);
    BotPlanView {
        plan_id: record.plan_id.clone(),
        bot_id: record.bot_id.clone(),
        status: match record.status {
            BotPlanRecordStatus::Active => BotPlanStatus::Active,
            BotPlanRecordStatus::Finished => BotPlanStatus::Finished,
            BotPlanRecordStatus::Stopped => BotPlanStatus::Stopped,
            BotPlanRecordStatus::Expired => BotPlanStatus::Expired,
        },
        title: record.proposal.title.clone(),
        why: record.proposal.why.clone(),
        steps: record
            .proposal
            .steps
            .iter()
            .enumerate()
            .map(|(index, text)| BotPlanStepView {
                text: text.clone(),
                status: record.steps.get(index).copied().unwrap_or(BotPlanStepStatus::Pending),
            })
            .collect(),
        items: record
            .proposal
            .items
            .iter()
            .map(|item| bot_plan_item_view(item, used.get(item.id()).copied().unwrap_or(0)))
            .collect(),
        expires_at: Some(record.expires_at),
        revision: record.revision,
        from: record.from.clone(),
    }
}

fn receipt_of(record: &BotPlanRecord) -> Result<BotPlanReceipt, PlanError> {
    let status = match record.status {
        BotPlanRecordStatus::Active => return Err(PlanError::new("An active plan has no ended receipt.")),
        BotPlanRecordStatus::Finished => BotPlanEndedStatus::Finished,
        BotPlanRecordStatus::Stopped => BotPlanEndedStatus::Stopped,
        BotPlanRecordStatus::Expired => BotPlanEndedStatus::Expired,
    };
    let Some(ended_at) = record.ended_at else {
        return Err(PlanError::new("An active plan has no ended receipt."));
    };
    let mut execution_fingerprints: Vec<String> =
        record.counted.keys().map(|execution_id| sha256_hex(execution_id)).collect();
    execution_fingerprints.sort();
    Ok(BotPlanReceipt {
        plan_id: record.plan_id.clone(),
        identity_fingerprint: record_identity(record),
        status,
        expires_at: record.expires_at,
        ended_at,
        execution_fingerprints,
    })
}

fn compact(file: &mut BotPlanFile, now: i64) -> Result<(), PlanError> {
    for record in &file.plans {
        if record.status == BotPlanRecordStatus::Active {
            continue;
        }
        let receipt = receipt_of(record)?;
        if let Some(old) = file.receipts.iter().find(|receipt| receipt.plan_id == record.plan_id) {
            if old != &receipt {
                return Err(PlanError::new("A plan's ended receipt changed."));
            }
        } else {
            file.receipts.push(receipt);
        }
    }
    let mut kept: Vec<BotPlanRecord> = file
        .plans
        .iter()
        .filter(|plan| {
            plan.status == BotPlanRecordStatus::Active
                || plan.ended_at.is_some_and(|ended_at| now - ended_at < ENDED_RETENTION_MS)
        })
        .cloned()
        .collect();
    kept.sort_by(|a, b| {
        let a_active = i64::from(a.status == BotPlanRecordStatus::Active);
        let b_active = i64::from(b.status == BotPlanRecordStatus::Active);
        b_active.cmp(&a_active).then_with(|| b.approved_at.cmp(&a.approved_at))
    });
    kept.truncate(BOT_PLAN_HISTORY_MAX);
    file.plans = kept;
    Ok(())
}

fn active_plan<'a>(file: &'a BotPlanFile, request_ids: Option<&[Option<String>]>) -> Option<&'a BotPlanRecord> {
    file.plans.iter().find(|plan| {
        plan.status == BotPlanRecordStatus::Active
            && request_ids.is_none_or(|ids| request_ids_intersect(&plan.request_ids, ids))
    })
}

struct SaveFailure {
    error: PlanError,
    owner_ended: bool,
}

impl SaveFailure {
    fn other(error: PlanError) -> Self {
        let owner_ended = error.message == OWNER_ENDED;
        Self { error, owner_ended }
    }
}

impl PlansShared {
    fn worker_for(&self, bot_id: &str) -> Arc<BotWorker> {
        let mut workers = lock_or_recover(&self.workers);
        workers
            .entry(bot_id.to_owned())
            .or_insert_with(|| BotWorker::spawn(format!("bot-plan-{}", super::model::bot_directory_name(bot_id))))
            .clone()
    }

    fn now(&self) -> i64 {
        (self.options.now)()
    }

    fn file_of(&self, bot_id: &str) -> PathBuf {
        bot_session_directory(&self.options.profile_dir, bot_id).join(BOT_PLANS_FILE)
    }

    fn emit(&self, bot_id: &str) {
        let listeners: Vec<PlanChangeListener> = lock_or_recover(&self.listeners).values().cloned().collect();
        for listener in listeners {
            drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(bot_id))));
        }
    }

    fn available(&self, bot_id: &str) -> Result<bool, PlanError> {
        if lock_or_recover(&self.deleted).contains(bot_id) {
            return Ok(false);
        }
        let known = (self.options.known_bot)(bot_id)?;
        Ok(known && !lock_or_recover(&self.deleted).contains(bot_id))
    }

    fn clear_timer(&self, bot_id: &str) {
        lock_or_recover(&self.timers).remove(bot_id);
    }

    fn remember_end(&self, record: &mut BotPlanRecord, reason: BotPlanEndedStatus) {
        let needs_revoke = {
            let mut terminal = lock_or_recover(&self.terminal);
            let bot_terminal = terminal.entry(record.bot_id.clone()).or_default();
            match bot_terminal.get(&record.plan_id).cloned() {
                Some(ended) => {
                    *record = ended;
                    false
                }
                None => {
                    record.status = BotPlanRecordStatus::from_ended(reason);
                    record.ended_at =
                        Some(if reason == BotPlanEndedStatus::Expired { record.expires_at } else { self.now() });
                    record.revision += 1;
                    bot_terminal.insert(record.plan_id.clone(), record.clone());
                    true
                }
            }
        };
        if needs_revoke {
            (self.options.revoke_access)(&record.bot_id, &record.plan_id);
        }
        lock_or_recover(&self.fresh).remove(&key_of(&record.bot_id, &record.plan_id));
        {
            let mut started = lock_or_recover(&self.started);
            for execution_id in record.counted.keys() {
                started.remove(&started_key(&record.bot_id, &record.plan_id, execution_id));
            }
        }
        if lock_or_recover(&self.timers).get(&record.bot_id).is_some_and(|timer| timer.plan_id == record.plan_id) {
            self.clear_timer(&record.bot_id);
        }
    }

    fn schedule(&self, bot_id: &str, record: Option<&BotPlanRecord>) {
        let Some(record) = record.filter(|record| record.status == BotPlanRecordStatus::Active) else {
            self.clear_timer(bot_id);
            return;
        };
        {
            let timers = lock_or_recover(&self.timers);
            if let Some(timer) = timers.get(bot_id)
                && timer.plan_id == record.plan_id
                && timer.deadline == record.expires_at
            {
                return;
            }
        }
        self.clear_timer(bot_id);
        lock_or_recover(&self.timers)
            .insert(bot_id.to_owned(), TimerEntry { plan_id: record.plan_id.clone(), deadline: record.expires_at });
    }

    fn save(
        &self,
        bot_id: &str,
        file: &mut BotPlanFile,
        before_publish: Option<&dyn Fn() -> Result<(), PlanError>>,
        final_fence: Option<&dyn Fn() -> Result<(), PlanError>>,
    ) -> Result<(), SaveFailure> {
        compact(file, self.now()).map_err(SaveFailure::other)?;
        let Some(value) = bot_plan_file_value(file) else {
            return Err(SaveFailure::other(PlanError::new("Invalid plan store.")));
        };
        let captured: Mutex<Option<PlanError>> = Mutex::new(None);
        let capture = |error: PlanError| {
            *lock_or_recover(&captured) = Some(error.clone());
            StoreError::other(error.message)
        };
        let before = || -> Result<(), StoreError> {
            if !self.available(bot_id).map_err(capture)? {
                return Err(StoreError::other(OWNER_ENDED));
            }
            if let Some(callback) = before_publish {
                callback().map_err(capture)?;
            }
            if !self.available(bot_id).map_err(capture)? {
                return Err(StoreError::other(OWNER_ENDED));
            }
            if let Some(fence) = final_fence {
                fence().map_err(capture)?;
            }
            Ok(())
        };
        let result = write_json_atomic(
            &self.file_of(bot_id),
            &value,
            WriteJson {
                space: None,
                trailing_newline: false,
                write: WriteAtomic {
                    mode: Some(0o600),
                    mkdir_mode: Some(0o700),
                    before_publish: Some(&before),
                    ..Default::default()
                },
            },
        );
        if let Err(error) = result {
            if let Some(captured) = lock_or_recover(&captured).take() {
                return Err(SaveFailure::other(captured));
            }
            return Err(SaveFailure::other(PlanError::new(error.to_string())));
        }
        lock_or_recover(&self.had_store).insert(bot_id.to_owned());
        lock_or_recover(&self.observed)
            .insert(bot_id.to_owned(), file.plans.iter().map(|plan| (plan.plan_id.clone(), plan.clone())).collect());
        {
            let mut terminal = lock_or_recover(&self.terminal);
            if let Some(overlay) = terminal.get_mut(bot_id) {
                for receipt in &file.receipts {
                    overlay.remove(&receipt.plan_id);
                }
                if overlay.is_empty() {
                    terminal.remove(bot_id);
                }
            }
        }
        Ok(())
    }

    fn invalidate(&self, bot_id: &str) {
        self.clear_timer(bot_id);
        let observed: Vec<BotPlanRecord> = lock_or_recover(&self.observed)
            .get(bot_id)
            .map(|records| records.values().cloned().collect())
            .unwrap_or_default();
        for mut record in observed {
            if record.status == BotPlanRecordStatus::Active {
                self.remember_end(&mut record, BotPlanEndedStatus::Stopped);
            }
        }
        if let Some(wait) = lock_or_recover(&self.waiting).remove(bot_id) {
            self.deliver(wait, Ok(BotPlanRequestResult::Ended));
        }
    }

    fn deliver(&self, wait: Waiting, outcome: Result<BotPlanRequestResult, PlanError>) {
        for waiter in wait.waiters {
            let value = match &outcome {
                Ok(result) => Ok(result.for_waiter(waiter.original)),
                Err(error) => Err(error.clone()),
            };
            drop(waiter.sender.send(value));
        }
    }

    fn take_waiting(&self, bot_id: &str, plan_id: &str) -> Option<Waiting> {
        let mut waiting = lock_or_recover(&self.waiting);
        if waiting.get(bot_id).is_some_and(|wait| wait.request.plan_id == plan_id) {
            waiting.remove(bot_id)
        } else {
            None
        }
    }

    fn load(&self, bot_id: &str) -> Result<Option<BotPlanFile>, PlanError> {
        if !self.available(bot_id)? {
            self.invalidate(bot_id);
            return Ok(None);
        }
        if lock_or_recover(&self.unreadable).contains(bot_id) {
            return Ok(None);
        }
        let text = aiden_fs::read_regular_utf8_file(&self.file_of(bot_id));
        let mut file = match text {
            Ok(text) => {
                let parsed = aiden_json::parse(&text).ok().and_then(|value| parse_bot_plan_file(&value, bot_id));
                match parsed {
                    Some(file) => {
                        lock_or_recover(&self.had_store).insert(bot_id.to_owned());
                        file
                    }
                    None => {
                        lock_or_recover(&self.unreadable).insert(bot_id.to_owned());
                        self.invalidate(bot_id);
                        return Ok(None);
                    }
                }
            }
            Err(error) if error.is_not_found() && !lock_or_recover(&self.had_store).contains(bot_id) => {
                BotPlanFile::empty()
            }
            Err(_) => {
                lock_or_recover(&self.unreadable).insert(bot_id.to_owned());
                self.invalidate(bot_id);
                return Ok(None);
            }
        };
        let mut dirty = false;
        let mut changed = false;
        let terminal = lock_or_recover(&self.terminal).get(bot_id).cloned().unwrap_or_default();
        for record in &mut file.plans {
            if let Some(ended) = terminal.get(&record.plan_id)
                && record.status == BotPlanRecordStatus::Active
            {
                *record = ended.clone();
                dirty = true;
            }
            if record.status == BotPlanRecordStatus::Active {
                let now = self.now();
                if now >= record.expires_at || now < record.approved_at {
                    self.remember_end(record, BotPlanEndedStatus::Expired);
                    dirty = true;
                    changed = true;
                }
            }
        }
        let before = bot_plan_file_value(&file).map(|value| aiden_json::to_string(&value)).unwrap_or_default();
        compact(&mut file, self.now())?;
        let after = bot_plan_file_value(&file).map(|value| aiden_json::to_string(&value)).unwrap_or_default();
        dirty |= before != after;
        lock_or_recover(&self.observed)
            .insert(bot_id.to_owned(), file.plans.iter().map(|plan| (plan.plan_id.clone(), plan.clone())).collect());
        let active = file.plans.iter().find(|plan| plan.status == BotPlanRecordStatus::Active).cloned();
        self.schedule(bot_id, active.as_ref());
        if dirty {
            drop(self.save(bot_id, &mut file, None, None));
        }
        if changed {
            self.emit(bot_id);
        }
        Ok(Some(file))
    }

    fn request_job(
        &self,
        request: &BotPlanRequest,
        sender: Sender<Result<BotPlanRequestResult, PlanError>>,
    ) -> Result<(), PlanError> {
        let bot_id = request.bot_id.clone();
        let file = self.load(&bot_id)?;
        if lock_or_recover(&self.unreadable).contains(&bot_id) {
            return Err(PlanError::new("The plan store is unreadable or invalid."));
        }
        let Some(file) = file else {
            drop(sender.send(Ok(BotPlanRequestResult::Ended)));
            return Ok(());
        };
        if request.signal.as_ref().is_some_and(PlanSignal::aborted) {
            drop(sender.send(Ok(BotPlanRequestResult::Ended)));
            return Ok(());
        }
        let fingerprint = request_identity(request);
        let saved = file.plans.iter().find(|plan| plan.plan_id == request.plan_id).cloned();
        let receipt = file.receipts.iter().find(|receipt| receipt.plan_id == request.plan_id).cloned();
        if saved.is_some() || receipt.is_some() {
            let stored = saved.as_ref().map_or_else(
                || receipt.as_ref().map(|receipt| receipt.identity_fingerprint.clone()).unwrap_or_default(),
                record_identity,
            );
            if stored != fingerprint {
                return Err(PlanError::new("The plan replay identity changed."));
            }
            let result = match saved {
                Some(plan) if plan.status == BotPlanRecordStatus::Active => {
                    BotPlanRequestResult::Approved { fresh: false, expires_at: plan.expires_at }
                }
                _ => BotPlanRequestResult::Ended,
            };
            drop(sender.send(Ok(result)));
            return Ok(());
        }
        if let Some(deadline) = request.deadline
            && self.now() >= deadline
        {
            drop(sender.send(Ok(BotPlanRequestResult::Ended)));
            return Ok(());
        }
        let previous_other;
        {
            let mut waiting = lock_or_recover(&self.waiting);
            let previous = waiting.get(&bot_id).map(|wait| (wait.request.plan_id.clone(), wait.identity.clone()));
            match previous {
                Some((plan_id, identity)) if plan_id == request.plan_id => {
                    if identity != fingerprint {
                        return Err(PlanError::new("The waiting plan replay identity changed."));
                    }
                    if let Some(wait) = waiting.get_mut(&bot_id) {
                        wait.waiters.push(Waiter { original: false, sender });
                    }
                    return Ok(());
                }
                Some(_) => {
                    previous_other = waiting.remove(&bot_id);
                }
                None => previous_other = None,
            }
            waiting.insert(
                bot_id.clone(),
                Waiting {
                    request: request.clone(),
                    identity: fingerprint,
                    waiters: vec![Waiter { original: true, sender }],
                },
            );
        }
        if let Some(previous) = previous_other {
            self.deliver(previous, Ok(BotPlanRequestResult::Ended));
        }
        self.emit(&bot_id);
        Ok(())
    }

    fn respond_job(
        &self,
        bot_id: &str,
        plan_id: &str,
        decision: BotPlanDecision,
    ) -> Result<BotPlanRespondOutcome, PlanError> {
        let Some(mut file) = self.load(bot_id)? else {
            return Ok(BotPlanRespondOutcome::NotWaiting);
        };
        if decision == BotPlanDecision::Stop {
            let Some(index) = file
                .plans
                .iter()
                .position(|plan| plan.plan_id == plan_id && plan.status == BotPlanRecordStatus::Active)
            else {
                return Ok(BotPlanRespondOutcome::NotWaiting);
            };
            let mut record = file.plans[index].clone();
            self.remember_end(&mut record, BotPlanEndedStatus::Stopped);
            file.plans[index] = record;
            self.save(bot_id, &mut file, None, None).map_err(|failure| failure.error)?;
            self.emit(bot_id);
            return Ok(BotPlanRespondOutcome::Done);
        }
        let Some(wait) = self.take_waiting(bot_id, plan_id) else {
            return Ok(BotPlanRespondOutcome::NotWaiting);
        };
        if decision == BotPlanDecision::NotNow {
            self.deliver(wait, Ok(BotPlanRequestResult::Declined));
            self.emit(bot_id);
            return Ok(BotPlanRespondOutcome::Done);
        }
        if wait.request.signal.as_ref().is_some_and(PlanSignal::aborted) {
            self.deliver(wait, Ok(BotPlanRequestResult::Ended));
            self.emit(bot_id);
            return Ok(BotPlanRespondOutcome::NotWaiting);
        }
        let approved_at = self.now();
        if let Some(deadline) = wait.request.deadline
            && approved_at >= deadline
        {
            self.deliver(wait, Ok(BotPlanRequestResult::Ended));
            self.emit(bot_id);
            return Ok(BotPlanRespondOutcome::NotWaiting);
        }
        let expires_at = wait
            .request
            .deadline
            .map_or(approved_at + BOT_PLAN_MAX_MS, |deadline| (approved_at + BOT_PLAN_MAX_MS).min(deadline));
        let mut record = BotPlanRecord {
            plan_id: plan_id.to_owned(),
            bot_id: bot_id.to_owned(),
            tool_call_id: wait.request.tool_call_id.clone(),
            proposal: wait.request.proposal.clone(),
            request_ids: wait.request.request_ids.clone(),
            status: BotPlanRecordStatus::Active,
            steps: wait.request.proposal.steps.iter().map(|_| BotPlanStepStatus::Pending).collect(),
            from: wait.request.from.clone(),
            approved_at,
            expires_at,
            deadline: wait.request.deadline,
            ended_at: None,
            revision: 2,
            counted: BTreeMap::new(),
        };
        let previous: Vec<BotPlanRecord> =
            file.plans.iter().filter(|plan| plan.status == BotPlanRecordStatus::Active).cloned().collect();
        let mut next = BotPlanFile {
            version: BOT_PLAN_FILE_VERSION,
            plans: std::iter::once(record.clone())
                .chain(file.plans.iter().map(|plan| {
                    if plan.status == BotPlanRecordStatus::Active {
                        let mut finished = plan.clone();
                        finished.status = BotPlanRecordStatus::Finished;
                        finished.ended_at = Some(approved_at);
                        finished.revision += 1;
                        finished
                    } else {
                        plan.clone()
                    }
                }))
                .collect(),
            receipts: file.receipts.clone(),
        };
        let fence = || -> Result<(), PlanError> {
            if wait.request.signal.as_ref().is_some_and(PlanSignal::aborted)
                || lock_or_recover(&self.deleted).contains(bot_id)
                || self.now() >= record.expires_at
                || self.now() < record.approved_at
            {
                return Err(PlanError::new(OWNER_ENDED));
            }
            Ok(())
        };
        let before = || -> Result<(), PlanError> {
            (self.options.revalidate)(bot_id, &wait.request.proposal)?;
            fence()?;
            for old in &previous {
                let mut ended = old.clone();
                self.remember_end(&mut ended, BotPlanEndedStatus::Finished);
            }
            Ok(())
        };
        match self.save(bot_id, &mut next, Some(&before), Some(&fence)) {
            Ok(()) => {}
            Err(failure) if failure.owner_ended => {
                self.deliver(wait, Ok(BotPlanRequestResult::Ended));
                self.emit(bot_id);
                return Ok(BotPlanRespondOutcome::NotWaiting);
            }
            Err(failure) => {
                self.deliver(wait, Err(failure.error.clone()));
                self.emit(bot_id);
                return Err(failure.error);
            }
        }
        lock_or_recover(&self.observed)
            .insert(bot_id.to_owned(), next.plans.iter().map(|plan| (plan.plan_id.clone(), plan.clone())).collect());
        if !self.available(bot_id)?
            || wait.request.signal.as_ref().is_some_and(PlanSignal::aborted)
            || self.now() >= record.expires_at
            || self.now() < record.approved_at
        {
            let reason =
                if self.now() >= record.expires_at { BotPlanEndedStatus::Expired } else { BotPlanEndedStatus::Stopped };
            self.remember_end(&mut record, reason);
            if let Some(first) = next.plans.first_mut() {
                *first = record.clone();
            }
            if !lock_or_recover(&self.deleted).contains(bot_id) {
                drop(self.save(bot_id, &mut next, None, None));
            }
            self.deliver(wait, Ok(BotPlanRequestResult::Ended));
            self.emit(bot_id);
            return Ok(BotPlanRespondOutcome::NotWaiting);
        }
        lock_or_recover(&self.fresh).insert(key_of(bot_id, plan_id), wait.request.signal.clone());
        self.schedule(bot_id, Some(&record));
        self.deliver(wait, Ok(BotPlanRequestResult::Approved { fresh: true, expires_at: record.expires_at }));
        self.emit(bot_id);
        Ok(BotPlanRespondOutcome::Done)
    }

    fn permit_for(&self, plan: &BotPlanRecord, check: &BotPlanCoverCheck) -> Option<BotPlanPermit> {
        let execution_id = check.execution_id()?.to_owned();
        let operation_fingerprint = check.operation_fingerprint()?.to_owned();
        let nonce = self.next_permit.fetch_add(1, Ordering::SeqCst) + 1;
        lock_or_recover(&self.issued).insert(nonce);
        Some(BotPlanPermit {
            bot_id: plan.bot_id.clone(),
            plan_id: plan.plan_id.clone(),
            execution_id,
            operation_fingerprint,
            issued: nonce,
        })
    }

    fn cover_job(&self, bot_id: &str, check: &BotPlanCoverCheck) -> Result<Option<BotPlanPermit>, PlanError> {
        let Some(mut file) = self.load(bot_id)? else { return Ok(None) };
        let (Some(execution_id), Some(operation_fingerprint)) = (check.execution_id(), check.operation_fingerprint())
        else {
            return Ok(None);
        };
        let Some(index) = file.plans.iter().position(|plan| plan.status == BotPlanRecordStatus::Active) else {
            return Ok(None);
        };
        let plan = file.plans[index].clone();
        if (self.options.revalidate)(bot_id, &plan.proposal).is_err() {
            return Ok(None);
        }
        if lock_or_recover(&self.terminating).contains_key(bot_id) {
            return Ok(None);
        }
        let now = self.now();
        if lock_or_recover(&self.deleted).contains(bot_id) || now >= plan.expires_at || now < plan.approved_at {
            self.end_record(
                &mut file,
                index,
                if now >= plan.expires_at { BotPlanEndedStatus::Expired } else { BotPlanEndedStatus::Stopped },
            );
            if !lock_or_recover(&self.deleted).contains(bot_id) {
                drop(self.save(bot_id, &mut file, None, None));
            }
            self.emit(bot_id);
            return Ok(None);
        }
        if file.receipts.iter().any(|receipt| receipt.execution_fingerprints.contains(&sha256_hex(execution_id)))
            || file.plans.iter().any(|other| other.plan_id != plan.plan_id && other.counted.contains_key(execution_id))
        {
            return Ok(None);
        }
        let existing = plan.counted.get(execution_id).cloned();
        if let Some(existing) = &existing
            && existing.operation_fingerprint != operation_fingerprint
        {
            return Ok(None);
        }
        let used = usage(&plan, existing.as_ref().map(|_| execution_id));
        let Some(ids) = bot_plan_covered_items(&plan, &used, check, now) else {
            return Ok(None);
        };
        if let Some(existing) = &existing {
            let mut existing_ids = existing.item_ids.clone();
            existing_ids.sort();
            let mut new_ids = ids.clone();
            new_ids.sort();
            if existing_ids != new_ids {
                return Ok(None);
            }
            return Ok(self.permit_for(&plan, check));
        }
        if let Some(current) = file.plans.get_mut(index) {
            current.counted.insert(
                execution_id.to_owned(),
                PlanReservation {
                    operation_fingerprint: operation_fingerprint.to_owned(),
                    item_ids: ids,
                    admitted_at: None,
                },
            );
            current.revision += 1;
        }
        self.save(bot_id, &mut file, None, None).map_err(|failure| failure.error)?;
        self.emit(bot_id);
        Ok(self.permit_for(&plan, check))
    }

    fn end_record(&self, file: &mut BotPlanFile, index: usize, reason: BotPlanEndedStatus) {
        if let Some(record) = file.plans.get_mut(index) {
            self.remember_end(record, reason);
        }
    }

    fn admit_job<T, F>(&self, permit: &BotPlanPermit, start: F) -> Result<BotAdmitOutcome<T>, PlanError>
    where
        T: Send + Sync + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        if !lock_or_recover(&self.issued).contains(&permit.issued) {
            return Ok(BotAdmitOutcome::NotAdmitted);
        }
        let Some(mut file) = self.load(&permit.bot_id)? else {
            return Ok(BotAdmitOutcome::NotAdmitted);
        };
        let Some(index) = file.plans.iter().position(|plan| {
            plan.plan_id == permit.plan_id
                && plan.status == BotPlanRecordStatus::Active
                && plan.counted.contains_key(&permit.execution_id)
        }) else {
            return Ok(BotAdmitOutcome::NotAdmitted);
        };
        let plan = file.plans[index].clone();
        let Some(reservation) = plan.counted.get(&permit.execution_id).cloned() else {
            return Ok(BotAdmitOutcome::NotAdmitted);
        };
        if reservation.operation_fingerprint != permit.operation_fingerprint {
            return Ok(BotAdmitOutcome::NotAdmitted);
        }
        let key = started_key(&permit.bot_id, &permit.plan_id, &permit.execution_id);
        let live = || {
            !lock_or_recover(&self.deleted).contains(&permit.bot_id)
                && self.now() >= plan.approved_at
                && self.now() < plan.expires_at
        };
        if reservation.admitted_at.is_some() {
            if (self.options.revalidate)(&permit.bot_id, &plan.proposal).is_err() {
                return Ok(BotAdmitOutcome::NotAdmitted);
            }
            if lock_or_recover(&self.terminating).contains_key(&permit.bot_id) || !live() {
                return Ok(BotAdmitOutcome::NotAdmitted);
            }
            let started = lock_or_recover(&self.started).get(&key).cloned();
            return Ok(match started {
                Some(slot) => BotAdmitOutcome::Admitted { started: StartedEffect::from_slot(slot) },
                None => BotAdmitOutcome::NotAdmitted,
            });
        }
        if (self.options.revalidate)(&permit.bot_id, &plan.proposal).is_err() {
            return Ok(BotAdmitOutcome::NotAdmitted);
        }
        if lock_or_recover(&self.terminating).contains_key(&permit.bot_id) {
            return Ok(BotAdmitOutcome::NotAdmitted);
        }
        if !live() {
            let reason =
                if self.now() >= plan.expires_at { BotPlanEndedStatus::Expired } else { BotPlanEndedStatus::Stopped };
            self.end_record(&mut file, index, reason);
            if !lock_or_recover(&self.deleted).contains(&permit.bot_id) {
                drop(self.save(&permit.bot_id, &mut file, None, None));
            }
            self.emit(&permit.bot_id);
            return Ok(BotAdmitOutcome::NotAdmitted);
        }
        if let Some(current) = file.plans.get_mut(index)
            && let Some(entry) = current.counted.get_mut(&permit.execution_id)
        {
            entry.admitted_at = Some(self.now());
        }
        let final_fence = || -> Result<(), PlanError> {
            if lock_or_recover(&self.terminating).contains_key(&permit.bot_id) || !live() {
                return Err(PlanError::new(OWNER_ENDED));
            }
            Ok(())
        };
        match self.save(&permit.bot_id, &mut file, None, Some(&final_fence)) {
            Ok(()) => {}
            Err(failure) if failure.owner_ended => {
                if lock_or_recover(&self.terminating).contains_key(&permit.bot_id) {
                    return Ok(BotAdmitOutcome::NotAdmitted);
                }
                let reason = if self.now() >= plan.expires_at {
                    BotPlanEndedStatus::Expired
                } else {
                    BotPlanEndedStatus::Stopped
                };
                self.end_record(&mut file, index, reason);
                if !lock_or_recover(&self.deleted).contains(&permit.bot_id) {
                    drop(self.save(&permit.bot_id, &mut file, None, None));
                }
                self.emit(&permit.bot_id);
                return Ok(BotAdmitOutcome::NotAdmitted);
            }
            Err(failure) => return Err(failure.error),
        }
        if (self.options.revalidate)(&permit.bot_id, &plan.proposal).is_err() {
            return Ok(BotAdmitOutcome::NotAdmitted);
        }
        if lock_or_recover(&self.terminating).contains_key(&permit.bot_id) {
            return Ok(BotAdmitOutcome::NotAdmitted);
        }
        if !live() {
            let reason =
                if self.now() >= plan.expires_at { BotPlanEndedStatus::Expired } else { BotPlanEndedStatus::Stopped };
            self.end_record(&mut file, index, reason);
            if !lock_or_recover(&self.deleted).contains(&permit.bot_id) {
                drop(self.save(&permit.bot_id, &mut file, None, None));
            }
            self.emit(&permit.bot_id);
            return Ok(BotAdmitOutcome::NotAdmitted);
        }
        let slot = Arc::new(EffectSlot::new());
        lock_or_recover(&self.started).insert(key, Arc::clone(&slot));
        let thread_slot = Arc::clone(&slot);
        std::thread::Builder::new()
            .name("bot-plan-effect".to_owned())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(start));
                match outcome {
                    Ok(value) => thread_slot.complete(Ok(Arc::new(value))),
                    Err(_) => thread_slot.complete(Err(PlanError::new("The Bot plan effect failed."))),
                }
            })
            .ok();
        Ok(BotAdmitOutcome::Admitted { started: StartedEffect::from_slot(slot) })
    }

    fn mark_step_job(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        step: i64,
        status: BotPlanStepMark,
    ) -> Result<BotPlanStepOutcome, PlanError> {
        let Some(mut file) = self.load(bot_id)? else {
            return Ok(BotPlanStepOutcome::NoPlan);
        };
        let Some(index) = file.plans.iter().position(|plan| {
            plan.status == BotPlanRecordStatus::Active && request_ids_intersect(&plan.request_ids, request_ids)
        }) else {
            let mut last: Vec<&BotPlanRecord> =
                file.plans.iter().filter(|plan| request_ids_intersect(&plan.request_ids, request_ids)).collect();
            last.sort_by_key(|plan| std::cmp::Reverse(plan.approved_at));
            let matches = last.first().is_some_and(|plan| {
                let valid_step = usize::try_from(step)
                    .ok()
                    .filter(|value| *value >= 1 && *value <= plan.steps.len())
                    .is_some_and(|value| plan.steps[value - 1] == status.status());
                plan.status == BotPlanRecordStatus::Finished
                    && plan.steps.iter().all(|status| *status != BotPlanStepStatus::Pending)
                    && valid_step
            });
            return Ok(if matches { BotPlanStepOutcome::Finished } else { BotPlanStepOutcome::NoPlan });
        };
        let plan = &file.plans[index];
        let Ok(step_index) = usize::try_from(step) else {
            return Ok(BotPlanStepOutcome::NoStep);
        };
        if step < 1 || step_index > plan.steps.len() {
            return Ok(BotPlanStepOutcome::NoStep);
        }
        let stored = plan.steps[step_index - 1];
        if stored != BotPlanStepStatus::Pending {
            return Ok(match stored {
                _ if stored == status.status() => BotPlanStepOutcome::Marked,
                BotPlanStepStatus::Done => BotPlanStepOutcome::AlreadyDone,
                BotPlanStepStatus::Skipped => BotPlanStepOutcome::AlreadySkipped,
                BotPlanStepStatus::Pending => BotPlanStepOutcome::NoStep,
            });
        }
        let finished;
        {
            let current = &mut file.plans[index];
            current.steps[step_index - 1] = status.status();
            current.revision += 1;
            finished = current.steps.iter().all(|status| *status != BotPlanStepStatus::Pending);
        }
        if finished {
            self.end_record(&mut file, index, BotPlanEndedStatus::Finished);
        }
        self.save(bot_id, &mut file, None, None).map_err(|failure| failure.error)?;
        self.emit(bot_id);
        Ok(if finished { BotPlanStepOutcome::Finished } else { BotPlanStepOutcome::Marked })
    }

    fn end_runs_job(&self, bot_id: &str, reason: BotPlanEndReason) -> Result<(), PlanError> {
        let Some(mut file) = self.load(bot_id)? else {
            if let Some(wait) = lock_or_recover(&self.waiting).remove(bot_id) {
                self.deliver(wait, Ok(BotPlanRequestResult::Ended));
                self.emit(bot_id);
            }
            return Ok(());
        };
        let indexes: Vec<usize> = file
            .plans
            .iter()
            .enumerate()
            .filter(|(_, plan)| plan.status == BotPlanRecordStatus::Active)
            .map(|(index, _)| index)
            .collect();
        let wait = lock_or_recover(&self.waiting).remove(bot_id);
        let had_wait = wait.is_some();
        if let Some(wait) = wait {
            self.deliver(wait, Ok(BotPlanRequestResult::Ended));
        }
        let reason = match reason {
            BotPlanEndReason::Stopped => BotPlanEndedStatus::Stopped,
            BotPlanEndReason::Finished => BotPlanEndedStatus::Finished,
        };
        for index in &indexes {
            self.end_record(&mut file, *index, reason);
        }
        if !indexes.is_empty() {
            self.save(bot_id, &mut file, None, None).map_err(|failure| failure.error)?;
        }
        if !indexes.is_empty() || had_wait {
            self.emit(bot_id);
        }
        Ok(())
    }

    fn current_job(&self, bot_id: &str, plan_id: Option<&str>) -> Result<Option<BotPlanView>, PlanError> {
        let Some(file) = self.load(bot_id)? else { return Ok(None) };
        let waiting = lock_or_recover(&self.waiting);
        if let Some(wait) = waiting.get(bot_id)
            && plan_id.is_none_or(|plan_id| wait.request.plan_id == plan_id)
        {
            let request = &wait.request;
            return Ok(Some(BotPlanView {
                plan_id: request.plan_id.clone(),
                bot_id: bot_id.to_owned(),
                status: BotPlanStatus::Pending,
                title: request.proposal.title.clone(),
                why: request.proposal.why.clone(),
                steps: request
                    .proposal
                    .steps
                    .iter()
                    .map(|text| BotPlanStepView { text: text.clone(), status: BotPlanStepStatus::Pending })
                    .collect(),
                items: request.proposal.items.iter().map(|item| bot_plan_item_view(item, 0)).collect(),
                expires_at: None,
                revision: 1,
                from: request.from.clone(),
            }));
        }
        drop(waiting);
        if let Some(plan_id) = plan_id {
            return Ok(file.plans.iter().find(|plan| plan.plan_id == plan_id).map(view_of));
        }
        let now = self.now();
        if let Some(active) = active_plan(&file, None) {
            return Ok(Some(view_of(active)));
        }
        let mut ended: Vec<&BotPlanRecord> = file
            .plans
            .iter()
            .filter(|plan| {
                plan.ended_at.is_some_and(|ended_at| now >= ended_at && now - ended_at < BOT_PLAN_ENDED_SHOWN_MS)
            })
            .collect();
        ended.sort_by_key(|plan| std::cmp::Reverse(plan.ended_at));
        Ok(ended.first().map(|plan| view_of(plan)))
    }

    fn forget_bot_job(&self, bot_id: &str) -> Result<(), PlanError> {
        self.invalidate(bot_id);
        lock_or_recover(&self.fresh).retain(|key, _| {
            serde_json::from_str::<Vec<String>>(key).ok().and_then(|parts| parts.into_iter().next()).as_deref()
                != Some(bot_id)
        });
        match std::fs::remove_file(self.file_of(bot_id)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(PlanError::new(error.to_string())),
        }
        lock_or_recover(&self.observed).remove(bot_id);
        lock_or_recover(&self.terminal).remove(bot_id);
        lock_or_recover(&self.unreadable).remove(bot_id);
        self.emit(bot_id);
        Ok(())
    }

    fn grant_fresh_access_job<F>(&self, bot_id: &str, plan_id: &str, apply: F) -> Result<bool, PlanError>
    where
        F: FnOnce() -> Result<(), PlanError>,
    {
        let Some(mut file) = self.load(bot_id)? else { return Ok(false) };
        let Some(index) =
            file.plans.iter().position(|plan| plan.plan_id == plan_id && plan.status == BotPlanRecordStatus::Active)
        else {
            return Ok(false);
        };
        let key = key_of(bot_id, plan_id);
        let Some(signal) = lock_or_recover(&self.fresh).remove(&key) else {
            return Ok(false);
        };
        if lock_or_recover(&self.terminating).contains_key(bot_id) {
            return Ok(false);
        }
        if signal.as_ref().is_some_and(PlanSignal::aborted) {
            return Ok(false);
        }
        if let Err(error) = (self.options.revalidate)(bot_id, &file.plans[index].proposal) {
            self.end_record(&mut file, index, BotPlanEndedStatus::Stopped);
            drop(self.save(bot_id, &mut file, None, None));
            self.emit(bot_id);
            return Err(error);
        }
        if lock_or_recover(&self.terminating).contains_key(bot_id) {
            return Ok(false);
        }
        let expired = |shared: &Self, plan: &BotPlanRecord| {
            lock_or_recover(&shared.deleted).contains(bot_id)
                || signal.as_ref().is_some_and(PlanSignal::aborted)
                || shared.now() >= plan.expires_at
                || shared.now() < plan.approved_at
        };
        let plan = file.plans[index].clone();
        if expired(self, &plan) {
            let reason =
                if self.now() >= plan.expires_at { BotPlanEndedStatus::Expired } else { BotPlanEndedStatus::Stopped };
            self.end_record(&mut file, index, reason);
            if !lock_or_recover(&self.deleted).contains(bot_id) {
                drop(self.save(bot_id, &mut file, None, None));
            }
            self.emit(bot_id);
            return Ok(false);
        }
        if let Err(error) = apply() {
            self.end_record(&mut file, index, BotPlanEndedStatus::Stopped);
            if !lock_or_recover(&self.deleted).contains(bot_id) {
                drop(self.save(bot_id, &mut file, None, None));
            }
            self.emit(bot_id);
            return Err(error);
        }
        let plan = file.plans[index].clone();
        if !self.available(bot_id)? || expired(self, &plan) {
            let reason =
                if self.now() >= plan.expires_at { BotPlanEndedStatus::Expired } else { BotPlanEndedStatus::Stopped };
            self.end_record(&mut file, index, reason);
            if !lock_or_recover(&self.deleted).contains(bot_id) {
                drop(self.save(bot_id, &mut file, None, None));
            }
            self.emit(bot_id);
            return Ok(false);
        }
        Ok(true)
    }
}

impl BotPlans {
    /// `createBotPlans`.
    pub fn new(options: BotPlansOptions) -> Self {
        Self {
            shared: Arc::new(PlansShared {
                options,
                deleted: Mutex::new(HashSet::new()),
                unreadable: Mutex::new(HashSet::new()),
                had_store: Mutex::new(HashSet::new()),
                waiting: Mutex::new(HashMap::new()),
                fresh: Mutex::new(HashMap::new()),
                listeners: Mutex::new(BTreeMap::new()),
                next_listener: AtomicU64::new(0),
                issued: Mutex::new(HashSet::new()),
                started: Mutex::new(HashMap::new()),
                terminal: Mutex::new(HashMap::new()),
                observed: Mutex::new(HashMap::new()),
                timers: Mutex::new(HashMap::new()),
                terminating: Mutex::new(HashMap::new()),
                workers: Mutex::new(HashMap::new()),
                next_permit: AtomicU64::new(0),
            }),
        }
    }

    fn spawn_job<T, F>(&self, bot_id: &str, job: F) -> Task<T>
    where
        T: Send + 'static,
        F: FnOnce(&PlansShared) -> Result<T, PlanError> + Send + 'static,
    {
        let (sender, receiver) = result_channel();
        let shared = Arc::clone(&self.shared);
        let worker = self.shared.worker_for(bot_id);
        worker.push(Box::new(move || {
            let result = job(&shared);
            drop(sender.send(result));
        }));
        Task::from_receiver(receiver)
    }

    fn begin_transition(&self, bot_id: &str) -> TerminatingGuard {
        {
            let mut terminating = lock_or_recover(&self.shared.terminating);
            *terminating.entry(bot_id.to_owned()).or_insert(0) += 1;
        }
        TerminatingGuard { shared: Arc::clone(&self.shared), bot_id: bot_id.to_owned() }
    }

    /// `request`: validate, replay-check, and show (or join) the pending card.
    pub fn request(&self, request: BotPlanRequest) -> Task<BotPlanRequestResult> {
        let (sender, receiver) = result_channel();
        let shared = Arc::clone(&self.shared);
        let bot_id = request.bot_id.clone();
        let worker = self.shared.worker_for(&bot_id);
        let copy = request;
        worker.push(Box::new(move || {
            let invalid = !is_path_safe_bot_id(&copy.bot_id)
                || !allowed_plan_id(&copy.plan_id)
                || copy.tool_call_id.is_empty()
                || copy.tool_call_id.len() > 256
                || copy.request_ids.is_empty()
                || copy.request_ids.len() > 256
                || copy.request_ids.iter().any(|id| id.trim().is_empty() || id.len() > 256)
                || copy.request_ids.iter().collect::<BTreeSet<_>>().len() != copy.request_ids.len()
                || !is_bot_plan_proposal(&copy.proposal)
                || copy.from.as_deref().is_some_and(|from| from.trim().is_empty() || from.chars().count() > 120)
                || copy.deadline.is_some_and(|deadline| deadline < 0);
            if invalid {
                drop(sender.send(Err(PlanError::new("Invalid plan request or proposal identity."))));
                return;
            }
            if let Err(error) = shared.request_job(&copy, sender.clone()) {
                drop(sender.send(Err(error)));
            }
        }));
        Task::from_receiver(receiver)
    }

    /// `grantFreshAccess`: spend the one-use fresh entitlement after revalidation.
    pub fn grant_fresh_access<F>(&self, bot_id: &str, plan_id: &str, apply: F) -> Task<bool>
    where
        F: FnOnce() -> Result<(), PlanError> + Send + 'static,
    {
        let bot_id = bot_id.to_owned();
        let plan_id = plan_id.to_owned();
        self.spawn_job(&bot_id.clone(), move |shared| shared.grant_fresh_access_job(&bot_id, &plan_id, apply))
    }

    /// `respond`: approve, decline or stop.
    pub fn respond(&self, bot_id: &str, plan_id: &str, decision: BotPlanDecision) -> Task<BotPlanRespondOutcome> {
        let guard =
            matches!(decision, BotPlanDecision::Approve | BotPlanDecision::Stop).then(|| self.begin_transition(bot_id));
        let bot = bot_id.to_owned();
        let plan = plan_id.to_owned();
        self.spawn_job(bot_id, move |shared| {
            let _guard = guard;
            shared.respond_job(&bot, &plan, decision)
        })
    }

    /// `cover`: reserve a durable one-use permit for an operation.
    pub fn cover(&self, bot_id: &str, check: BotPlanCoverCheck) -> Task<Option<BotPlanPermit>> {
        let bot = bot_id.to_owned();
        self.spawn_job(bot_id, move |shared| shared.cover_job(&bot, &check))
    }

    /// `admit`: check the permit again and invoke the effect once.
    ///
    /// The permit is borrowed so the same issued permit can be replayed, exactly as TS passes
    /// the same object; use [`BotPlanPermit::unissued_copy`] for the forged-copy case.
    pub fn admit<T, F>(&self, permit: &BotPlanPermit, start: F) -> Task<BotAdmitOutcome<T>>
    where
        T: Send + Sync + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let bot_id = permit.bot_id.clone();
        let permit = permit.clone_issued();
        self.spawn_job(&bot_id, move |shared| shared.admit_job(&permit, start))
    }

    /// `markStep`.
    pub fn mark_step(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        step: i64,
        status: BotPlanStepMark,
    ) -> Task<BotPlanStepOutcome> {
        let guard = self.begin_transition(bot_id);
        let bot = bot_id.to_owned();
        let request_ids = request_ids.to_vec();
        self.spawn_job(bot_id, move |shared| {
            let _guard = guard;
            shared.mark_step_job(&bot, &request_ids, step, status)
        })
    }

    /// `endRuns`.
    pub fn end_runs(&self, bot_id: &str, reason: BotPlanEndReason) -> Task<()> {
        let guard = self.begin_transition(bot_id);
        let bot = bot_id.to_owned();
        self.spawn_job(bot_id, move |shared| {
            let _guard = guard;
            shared.end_runs_job(&bot, reason)
        })
    }

    /// `current`: a specific plan, or the visible card.
    pub fn current(&self, bot_id: &str, plan_id: Option<&str>) -> Task<Option<BotPlanView>> {
        let bot = bot_id.to_owned();
        let plan = plan_id.map(str::to_owned);
        self.spawn_job(bot_id, move |shared| shared.current_job(&bot, plan.as_deref()))
    }

    /// `onChange`.
    pub fn on_change(&self, listener: PlanChangeListener) -> ChangeSubscription {
        let id = self.shared.next_listener.fetch_add(1, Ordering::SeqCst) + 1;
        lock_or_recover(&self.shared.listeners).insert(id, listener);
        ChangeSubscription { shared: Arc::clone(&self.shared), id }
    }

    /// `forgetBot`.
    pub fn forget_bot(&self, bot_id: &str) -> Task<()> {
        lock_or_recover(&self.shared.deleted).insert(bot_id.to_owned());
        let bot = bot_id.to_owned();
        self.spawn_job(bot_id, move |shared| shared.forget_bot_job(&bot))
    }

    /// Fire due plan expiry timers now (the host calls this when its timer wakes).
    ///
    /// `plans.ts` uses `setTimeout`; this synchronous port keeps one timer entry per Bot and
    /// exposes the wake-up explicitly so a host scheduler owns the actual waiting.
    pub fn run_due_expirations(&self) {
        let now = (self.shared.options.now)();
        let due: Vec<String> = {
            let mut timers = lock_or_recover(&self.shared.timers);
            let due: Vec<String> =
                timers.iter().filter(|(_, timer)| timer.deadline <= now).map(|(bot, _)| bot.clone()).collect();
            for bot in &due {
                timers.remove(bot);
            }
            due
        };
        for bot_id in due {
            let bot = bot_id.clone();
            drop(self.spawn_job(&bot_id, move |shared| shared.load(&bot).map(|_| ())));
        }
    }
}

impl BotPlanRunEndPort for BotPlans {
    fn end_runs(&self, bot_id: &str, reason: BotPlanEndReason) -> Result<(), PlanError> {
        BotPlans::end_runs(self, bot_id, reason).wait()
    }
}

/// `createBotPlans`.
pub fn create_bot_plans(options: BotPlansOptions) -> BotPlans {
    BotPlans::new(options)
}
