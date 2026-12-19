//! Port of `main/services/create-images/run-executor.ts`: runs one approved plan.
//!
//! Every local check (references, model, storage room) runs before the ledger claim, so a local
//! refusal is never recorded as sent; every paid request is claimed through the ledger counter
//! before it is sent, and reference bytes are read only at the Generate boundary. The executor never
//! retries a provider request: a failed attempt stays failed until the user starts a new, separately
//! consented run.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_image_generation::abort::{AbortController, AbortReason, AbortSignal};
use aiden_pi_ai::types::Usage;
use aiden_studio::{STUDIO_ASSET_LIMITS, StudioAssetErrorCode, StudioAssetStoreError};
use async_trait::async_trait;
use futures_util::FutureExt as _;
use futures_util::future::join_all;
use tokio_util::task::TaskTracker;

use crate::assets::{ImageAssets, blocking, run_holder};
use crate::port::{
    GeneratedImages, ImageGenerationFailureCode, ImageGenerationPort, ImageGenerationRequest, ImageGenerationResult,
    PreparedImageRequest, ReferenceImage,
};
use crate::run_ledger::{AttemptFinish, LedgerResult, RunRecords};
use crate::run_types::{AttemptCostStatus, AttemptState, ImageMediaType, OutputRef, RunState};
use crate::scheduler_core::{
    BoxError, NodeValue, PlannedStep, RunPlan, RunPlanHooks, StepInputs, StepOutcome, StepState, StepTransition,
    run_plan, summarize_run_state,
};
use crate::schema::IMAGE_WORKFLOW_LIMITS;

/// How long an executor fault waits for provider requests that ignore the abort.
pub const DEFAULT_FAULT_WAIT: Duration = Duration::from_secs(10);
const FAULT_MESSAGE: &str = "Aiden hit an internal error while running this step.";

/// `STORAGE_FULL_UNSENT`.
pub const STORAGE_FULL_UNSENT: &str = "Aiden's image storage is full, so this request was not sent. Delete unused workflows or Design Studio projects to free space.";
/// `STORAGE_FAILED_UNSENT`.
pub const STORAGE_FAILED_UNSENT: &str = "Aiden's image storage is unavailable, so this request was not sent.";
/// `STORAGE_FULL_AFTER_SEND`.
pub const STORAGE_FULL_AFTER_SEND: &str = "The image was generated and may have been billed, but Aiden's image storage is full, so it could not be kept. Delete unused workflows or Design Studio projects to free space.";
/// `STORAGE_FAILED_AFTER_SEND`.
pub const STORAGE_FAILED_AFTER_SEND: &str =
    "The image was generated and may have been billed, but Aiden could not save it to image storage.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a run tells the outside. Advisory: a panicking observer never fails a step or relabels a
/// request, and none of these may block.
pub trait RunObserver: Send + Sync {
    /// Something in the ledger changed.
    fn on_change(&self) {}
    /// A request was claimed and is about to be sent.
    fn on_request_start(&self) {}
    /// The port answered a claimed request.
    fn on_request_end(&self) {}
    /// A secondary failure that must not replace the error being returned.
    fn report_issue(&self, _error: &str) {}
    /// An attempt's images are stored, held and recorded (auto-save).
    fn on_images_stored(&self, _step: &PlannedStep, _output: &[OutputRef]) {}
}

/// Tells nobody.
#[derive(Debug, Clone, Copy, Default)]
pub struct SilentObserver;

impl RunObserver for SilentObserver {}

/// `Pick<StudioAssetLimits, "maxAssets" | "maxTotalBytes">`: the asset store's capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageLimits {
    /// Most assets.
    pub max_assets: u64,
    /// Most bytes.
    pub max_total_bytes: u64,
}

impl Default for StorageLimits {
    fn default() -> Self {
        Self { max_assets: STUDIO_ASSET_LIMITS.max_assets, max_total_bytes: STUDIO_ASSET_LIMITS.max_total_bytes }
    }
}

#[derive(Debug, Clone, Copy)]
struct Room {
    assets: u64,
    bytes: u64,
}

/// The most one request can add to the asset store: the port keeps at most 4 images and 8 MiB in
/// all.
const WORST_CASE_OUTPUT: Room = Room { assets: 4, bytes: 8 * 1024 * 1024 };

/// The in-flight output reservations of one asset store. Every run on that store must share one.
#[derive(Debug, Default)]
pub struct StorageReservations(Mutex<ReservedRooms>);

#[derive(Debug, Default)]
struct ReservedRooms {
    next: u64,
    rooms: HashMap<u64, Room>,
}

/// Why a request got no room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoRoom {
    Full,
    Failed,
}

impl StorageReservations {
    /// Reserves one request's worst-case output, or says why the store cannot keep it.
    fn reserve(&self, assets: &dyn ImageAssets, limits: StorageLimits) -> Result<u64, NoRoom> {
        let mut reserved = lock(&self.0);
        let usage = assets.usage().map_err(|_| NoRoom::Failed)?;
        let (count, bytes) = reserved
            .rooms
            .values()
            .chain([&WORST_CASE_OUTPUT])
            .fold((usage.assets, usage.bytes), |(count, bytes), room| {
                (count.saturating_add(room.assets), bytes.saturating_add(room.bytes))
            });
        if count > limits.max_assets || bytes > limits.max_total_bytes {
            return Err(NoRoom::Full);
        }
        reserved.next += 1;
        let id = reserved.next;
        reserved.rooms.insert(id, WORST_CASE_OUTPUT);
        Ok(id)
    }

    fn holds(&self, room: u64) -> bool {
        lock(&self.0).rooms.contains_key(&room)
    }

    /// One image of the request is stored, so it no longer needs reserving.
    fn spend(&self, room: u64, bytes: u64) {
        if let Some(room) = lock(&self.0).rooms.get_mut(&room) {
            room.assets = room.assets.saturating_sub(1);
            room.bytes = room.bytes.saturating_sub(bytes);
        }
    }

    fn release(&self, room: u64) {
        lock(&self.0).rooms.remove(&room);
    }
}

/// `RunExecutorDependencies`.
#[derive(Clone)]
pub struct RunExecutorDependencies {
    /// The run ledger.
    pub ledger: Arc<dyn RunRecords>,
    /// The provider port.
    pub port: Arc<dyn ImageGenerationPort>,
    /// The studio asset store.
    pub assets: Arc<dyn ImageAssets>,
    /// Its capacity, for the headroom check.
    pub storage_limits: StorageLimits,
    /// What every run on `assets` has reserved.
    pub reservations: Arc<StorageReservations>,
    /// Who is told.
    pub observer: Arc<dyn RunObserver>,
    /// How long an executor fault waits for provider requests that ignore the abort.
    pub fault_wait: Duration,
}

impl RunExecutorDependencies {
    /// Production defaults.
    pub fn new(
        ledger: Arc<dyn RunRecords>,
        port: Arc<dyn ImageGenerationPort>,
        assets: Arc<dyn ImageAssets>,
        reservations: Arc<StorageReservations>,
    ) -> Self {
        Self {
            ledger,
            port,
            assets,
            storage_limits: StorageLimits::default(),
            reservations,
            observer: Arc::new(SilentObserver),
            fault_wait: DEFAULT_FAULT_WAIT,
        }
    }
}

/// `RunExecution`.
#[derive(Clone)]
pub struct RunExecution {
    /// The ledger's run.
    pub run_id: String,
    /// What was approved.
    pub plan: RunPlan,
    /// Provider steps at once, clamped to 1 through 4.
    pub concurrency: f64,
    /// The user's Stop, or quit.
    pub signal: AbortSignal,
    /// Held while a claim checks the signal and counts the request. A stop holds it while it marks
    /// the ledger and raises the signal, so no request slips out between the two.
    pub claim_gate: Arc<Mutex<()>>,
}

impl RunExecution {
    /// An execution nothing else gates.
    pub fn new(run_id: impl Into<String>, plan: RunPlan, concurrency: f64, signal: AbortSignal) -> Self {
        Self { run_id: run_id.into(), plan, concurrency, signal, claim_gate: Arc::default() }
    }
}

/// How one attempt ended, before it is recorded.
struct Ending {
    state: StepState,
    error_code: Option<String>,
    error_message: Option<String>,
}

impl Ending {
    const CANCELLED: Self = Self { state: StepState::Cancelled, error_code: None, error_message: None };

    fn failed(code: &str, message: impl Into<String>) -> Self {
        Self { state: StepState::Failed, error_code: Some(code.to_owned()), error_message: Some(message.into()) }
    }

    const fn outcome(&self) -> StepOutcome {
        if matches!(self.state, StepState::Cancelled) { StepOutcome::Cancelled } else { StepOutcome::Failed }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PutFailure {
    Invalid,
    Full,
    Failed,
}

/// Only image bytes the store rejects as an image are invalid output; anything else is the store
/// failing.
fn classify_put_failure(error: &StudioAssetStoreError) -> PutFailure {
    let kind = match error {
        StudioAssetStoreError::Io(error) => Some(error.kind()),
        StudioAssetStoreError::Store(aiden_fs::StoreError::Io { kind, .. }) => Some(*kind),
        _ => None,
    };
    match (error.code(), kind) {
        (Some(StudioAssetErrorCode::InvalidImage | StudioAssetErrorCode::TooLarge), _) => PutFailure::Invalid,
        (Some(StudioAssetErrorCode::Quota), _)
        | (_, Some(io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)) => PutFailure::Full,
        _ => PutFailure::Failed,
    }
}

/// After quit closes the ledger, late writes are dropped: shutdown already recorded the end state.
fn guarded<T>(written: LedgerResult<T>, fallback: T) -> LedgerResult<T> {
    match written {
        Err(error) if error.is_closed() => Ok(fallback),
        written => written,
    }
}

/// Observers are advisory: a panicking one must not fail a step or relabel a request.
fn advise(callback: impl FnOnce()) {
    std::panic::catch_unwind(AssertUnwindSafe(callback)).ok();
}

struct Executor {
    deps: RunExecutorDependencies,
    run_id: String,
    /// The user's Stop, or quit.
    run_signal: AbortSignal,
    /// The user's signal or the executor's own: a fault can stop in-flight provider requests without
    /// pretending the user cancelled.
    signal: AbortSignal,
    claim_gate: Arc<Mutex<()>>,
    /// Assets this run already holds, so a fault on one attempt never releases another's hold.
    held: Mutex<HashSet<String>>,
    rooms: Mutex<HashSet<u64>>,
    /// Provider steps still going. Closed from the start, so `wait` ends whenever it is empty.
    outstanding: TaskTracker,
}

/// Gives a request's room back when its step ends, however it ends.
struct RoomGuard<'a> {
    executor: &'a Executor,
    room: u64,
}

impl Drop for RoomGuard<'_> {
    fn drop(&mut self) {
        self.executor.release_room(self.room);
    }
}

impl Executor {
    fn release_room(&self, room: u64) {
        self.deps.reservations.release(room);
        lock(&self.rooms).remove(&room);
    }

    fn report(&self, error: &str) {
        advise(|| self.deps.observer.report_issue(error));
    }

    fn changed(&self) {
        advise(|| self.deps.observer.on_change());
    }

    /// An abort the user asked for is a cancel. The executor's own fault abort is a failure.
    fn stopped(&self) -> Ending {
        if self.run_signal.aborted() { Ending::CANCELLED } else { Ending::failed("executor-fault", FAULT_MESSAGE) }
    }

    fn update(&self, step: &PlannedStep, ending: &Ending, usage: Option<&Option<Usage>>) -> AttemptFinish {
        let mut update = AttemptFinish::new(&self.run_id, &step.node_id, step.variant, ending.state);
        update.error_code.clone_from(&ending.error_code);
        update.error_message.clone_from(&ending.error_message);
        if let Some(usage) = usage {
            let total = usage.as_ref().map(|usage| usage.cost.total).filter(|total| total.is_finite() && *total > 0.0);
            update.cost_usd = total;
            update.cost_status =
                Some(if total.is_some() { AttemptCostStatus::Reported } else { AttemptCostStatus::Unavailable });
        }
        update
    }

    /// Records an attempt that produced nothing. `usage` is given once its request was sent.
    fn finish(&self, step: &PlannedStep, ending: &Ending, usage: Option<&Option<Usage>>) -> LedgerResult<StepOutcome> {
        guarded(self.deps.ledger.finish_attempts(&[self.update(step, ending, usage)]), ())?;
        Ok(ending.outcome())
    }

    fn attempt_live(&self, step: &PlannedStep) -> LedgerResult<bool> {
        let record = guarded(self.deps.ledger.snapshot(&self.run_id), None)?;
        Ok(record.is_some_and(|record| {
            record.attempts.iter().any(|attempt| {
                attempt.node_id == step.node_id
                    && attempt.variant == step.variant
                    && attempt.state == AttemptState::Running
            })
        }))
    }

    /// Refuses locally when the store cannot keep one more request's worst-case output. Usage counts
    /// unheld assets past their grace until they are collected, so collect once before refusing.
    async fn reserve_storage(&self) -> Result<u64, NoRoom> {
        let (assets, reservations) = (Arc::clone(&self.deps.assets), Arc::clone(&self.deps.reservations));
        let limits = self.deps.storage_limits;
        let room = blocking(move || {
            let refused = match reservations.reserve(&*assets, limits) {
                Err(NoRoom::Full) => NoRoom::Full,
                reserved => return reserved,
            };
            if assets.collect_garbage().is_err() {
                return Err(refused);
            }
            reservations.reserve(&*assets, limits)
        })
        .await
        .unwrap_or(Err(NoRoom::Failed))?;
        lock(&self.rooms).insert(room);
        Ok(room)
    }

    async fn read_references(&self, references: Vec<OutputRef>) -> Option<Vec<ReferenceImage>> {
        let reads = references.into_iter().map(|reference| {
            let assets = Arc::clone(&self.deps.assets);
            blocking(move || assets.read(&reference.asset_id))
        });
        join_all(reads)
            .await
            .into_iter()
            .map(|read| {
                let read = read?.ok()?;
                Some(ReferenceImage { mime_type: read.record.media_type.as_str().to_owned(), bytes: read.bytes })
            })
            .collect()
    }

    async fn generate_step(&self, step: &PlannedStep, inputs: StepInputs) -> Result<StepOutcome, BoxError> {
        let count = inputs.references.len();
        let most = IMAGE_WORKFLOW_LIMITS.max_references;
        if count > most {
            let message = format!("This node would send {count} reference images. The limit is {most}.");
            return Ok(self.finish(step, &Ending::failed("too-many-references", message), None)?);
        }
        let Some(references) = self.read_references(inputs.references).await else {
            let ending = Ending::failed("reference-unavailable", "A reference image is no longer available.");
            return Ok(self.finish(step, &ending, None)?);
        };
        if self.signal.aborted() {
            return Ok(self.finish(step, &self.stopped(), None)?);
        }
        let room = match self.reserve_storage().await {
            Ok(room) => room,
            Err(refused) => {
                let ending = match refused {
                    _ if self.signal.aborted() => self.stopped(),
                    NoRoom::Full => Ending::failed("storage-full", STORAGE_FULL_UNSENT),
                    NoRoom::Failed => Ending::failed("storage-failed", STORAGE_FAILED_UNSENT),
                };
                return Ok(self.finish(step, &ending, None)?);
            }
        };
        let _room = RoomGuard { executor: self, room };
        if self.signal.aborted() {
            return Ok(self.finish(step, &self.stopped(), None)?);
        }
        let model = step.provider.as_ref().ok_or("A step without a model cannot be generated.")?;
        // Every check the port can make without the network, before anything is claimed.
        let request = ImageGenerationRequest {
            provider: model.provider.clone(),
            model: model.id.clone(),
            prompt: inputs.prompt.clone(),
            references,
            signal: self.signal.clone(),
        };
        match self.deps.port.preflight(request).await {
            Ok(prepared) => self.send(step, inputs.prompt, prepared, room).await,
            Err(refusal) => {
                let ending = if refusal.code == ImageGenerationFailureCode::Aborted || self.signal.aborted() {
                    self.stopped()
                } else {
                    Ending::failed(refusal.code.as_str(), refusal.message)
                };
                Ok(self.finish(step, &ending, None)?)
            }
        }
    }

    async fn send(
        &self,
        step: &PlannedStep,
        prompt: String,
        prepared: Box<dyn PreparedImageRequest>,
        room: u64,
    ) -> Result<StepOutcome, BoxError> {
        let claimed = Arc::new(AtomicBool::new(false));
        let claim_fault = Arc::new(AtomicBool::new(false));
        let claim = {
            let (claimed, claim_fault) = (Arc::clone(&claimed), Arc::clone(&claim_fault));
            let (ledger, observer) = (Arc::clone(&self.deps.ledger), Arc::clone(&self.deps.observer));
            let (gate, signal) = (Arc::clone(&self.claim_gate), self.signal.clone());
            let (run_id, node_id, variant) = (self.run_id.clone(), step.node_id.clone(), step.variant);
            move || {
                let gate = lock(&gate);
                if signal.aborted() {
                    return false;
                }
                let counted = ledger.claim_provider_request(&run_id, &node_id, variant, Some(&prompt));
                let counted = guarded(counted, false).unwrap_or_else(|_| {
                    claim_fault.store(true, Ordering::SeqCst);
                    false
                });
                drop(gate);
                if counted {
                    claimed.store(true, Ordering::SeqCst);
                    advise(|| observer.on_change());
                    advise(|| observer.on_request_start());
                }
                counted
            }
        };
        // The port never fails by contract; a panic there is an executor fault of this step only.
        let result = AssertUnwindSafe(prepared.send(Some(Box::new(claim)))).catch_unwind().await.ok();
        let claimed = claimed.load(Ordering::SeqCst);
        if claimed {
            advise(|| self.deps.observer.on_request_end());
        }
        let usage = result.as_ref().and_then(|result| match result {
            Ok(images) => images.usage.clone(),
            Err(failure) => failure.usage.clone(),
        });
        let settled: Result<StepOutcome, BoxError> = match result {
            None => Err("The image port failed.".into()),
            Some(_) if claim_fault.load(Ordering::SeqCst) => Err("Image request claim failed.".into()),
            Some(_) if !claimed && self.signal.aborted() => {
                self.finish(step, &self.stopped(), None).map_err(Into::into)
            }
            Some(result) => self.store_result(step, result, room).await,
        };
        match settled {
            Ok(outcome) => Ok(outcome),
            Err(_) => Ok(self.finish(step, &Ending::failed("executor-fault", FAULT_MESSAGE), Some(&usage))?),
        }
    }

    async fn store_result(
        &self,
        step: &PlannedStep,
        result: ImageGenerationResult,
        room: u64,
    ) -> Result<StepOutcome, BoxError> {
        let GeneratedImages { images, truncated, usage, .. } = match result {
            Ok(images) => images,
            Err(failure) => {
                let mut ending = Ending::failed(failure.code.as_str(), failure.message);
                if failure.code == ImageGenerationFailureCode::Aborted {
                    if self.run_signal.aborted() {
                        ending.state = StepState::Cancelled;
                    } else {
                        ending = self.stopped();
                    }
                }
                return Ok(self.finish(step, &ending, Some(&failure.usage))?);
            }
        };
        let too_late = || {
            self.report(&format!("An image for run {} arrived after the run ended and was not kept.", self.run_id));
            Ok(StepOutcome::Failed)
        };
        let returned = images.len();
        let mut output: Vec<OutputRef> = Vec::new();
        let mut storage_failure = None;
        for image in images {
            if !self.deps.reservations.holds(room) {
                return too_late();
            }
            let assets = Arc::clone(&self.deps.assets);
            let size = image.bytes.len() as u64;
            let put = blocking(move || assets.put(&image.bytes, Some(&image.mime_type)))
                .await
                .unwrap_or_else(|| Err(StudioAssetStoreError::Other("Storing an image was interrupted.".to_owned())));
            match put {
                Ok(record) => {
                    self.deps.reservations.spend(room, size);
                    output.extend(ImageMediaType::parse(record.media_type.as_str()).map(|media_type| OutputRef {
                        asset_id: record.asset_id,
                        width: record.width,
                        height: record.height,
                        media_type,
                    }));
                }
                // An image the store rejects as invalid is dropped. A full or failing store is not
                // the provider's fault: the paid image is reported, never silently relabelled as bad
                // output.
                Err(error) => match classify_put_failure(&error) {
                    PutFailure::Invalid => {}
                    failure => {
                        if storage_failure != Some(PutFailure::Full) {
                            storage_failure = Some(failure);
                        }
                        self.report(&error.to_string());
                    }
                },
            }
        }
        if output.is_empty() {
            let ending = match storage_failure {
                Some(PutFailure::Full) => Ending::failed("storage-full", STORAGE_FULL_AFTER_SEND),
                Some(_) => Ending::failed("storage-failed", STORAGE_FAILED_AFTER_SEND),
                None => Ending::failed("output-invalid", "The provider returned images Aiden could not store."),
            };
            return Ok(self.finish(step, &ending, Some(&usage))?);
        }
        // A result that arrives after the run already ended (an executor fault gave up waiting, or
        // quit) cannot be recorded; holding its images would pin them to a run that never names them.
        if !self.attempt_live(step)? {
            return too_late();
        }
        self.keep(step, &output, truncated || output.len() < returned, &usage)?;
        advise(|| self.deps.observer.on_images_stored(step, &output));
        Ok(StepOutcome::Value(NodeValue::Images(output)))
    }

    /// Holds an attempt's images and records its success, or neither. One attempt at a time, so two
    /// steps with the same image never release each other's hold.
    fn keep(
        &self,
        step: &PlannedStep,
        output: &[OutputRef],
        truncated: bool,
        usage: &Option<Usage>,
    ) -> Result<(), BoxError> {
        let holder = run_holder(&self.run_id);
        let mut held = lock(&self.held);
        let added: BTreeSet<String> =
            output.iter().map(|image| &image.asset_id).filter(|id| !held.contains(*id)).cloned().collect();
        let added: Vec<String> = added.into_iter().collect();
        self.deps.assets.retain(&holder, &added)?;
        let success = Ending { state: StepState::Succeeded, error_code: None, error_message: None };
        let mut update = self.update(step, &success, Some(usage));
        update.output = output.to_vec();
        update.truncated = truncated;
        if let Err(error) = guarded(self.deps.ledger.finish_attempts(&[update]), ()) {
            // The attempt could not record these images, so this attempt must not keep them held.
            if let Err(secondary) = self.deps.assets.release(&holder, &added) {
                self.report(&secondary.to_string());
            }
            return Err(error.into());
        }
        held.extend(added);
        Ok(())
    }

    /// `abortReason`.
    fn abort_reason(&self) -> String {
        match self.run_signal.reason() {
            Some(AbortReason::Message(reason)) => reason,
            _ => "user-cancel".to_owned(),
        }
    }
}

struct Hooks(Arc<Executor>);

#[async_trait]
impl RunPlanHooks for Hooks {
    async fn execute_provider(&self, step: &PlannedStep, inputs: StepInputs) -> Result<StepOutcome, BoxError> {
        // A task of its own, so a request already sent still records its outcome when the scheduler
        // itself fails.
        let (executor, step) = (Arc::clone(&self.0), step.clone());
        self.0.outstanding.spawn(async move { executor.generate_step(&step, inputs).await }).await?
    }

    fn on_settled(&self, transitions: Vec<StepTransition>) -> Result<(), BoxError> {
        let unrecorded: Vec<AttemptFinish> = transitions
            .into_iter()
            .filter(|transition| !transition.executed)
            .map(|transition| AttemptFinish {
                error_code: transition.error_code.map(str::to_owned),
                error_message: transition.error_code.map(|_| FAULT_MESSAGE.to_owned()),
                output: match transition.value {
                    Some(NodeValue::Images(images)) => images,
                    _ => Vec::new(),
                },
                ..AttemptFinish::new(&self.0.run_id, transition.node_id, transition.variant, transition.state)
            })
            .collect();
        guarded(self.0.deps.ledger.finish_attempts(&unrecorded), ())?;
        self.0.changed();
        Ok(())
    }
}

/// `executeRun`. Needs a tokio runtime. An error is the executor itself failing; the run has been
/// ended as well as it could be.
pub async fn execute_run(deps: RunExecutorDependencies, run: RunExecution) -> Result<RunState, BoxError> {
    let internal = AbortController::new();
    let outstanding = TaskTracker::new();
    outstanding.close();
    let ledger = Arc::clone(&deps.ledger);
    let fault_wait = deps.fault_wait;
    let executor = Arc::new(Executor {
        deps,
        run_id: run.run_id.clone(),
        signal: run.signal.or(&internal.signal()),
        run_signal: run.signal.clone(),
        claim_gate: run.claim_gate,
        held: Mutex::default(),
        rooms: Mutex::default(),
        outstanding,
    });
    let states = match run_plan(&run.plan, run.concurrency, &executor.signal, &Hooks(Arc::clone(&executor))).await {
        Ok(states) => states,
        Err(error) => {
            // The scheduler itself failed. Stop what is still in flight, let it record its own outcome
            // (a paid request keeps its cost), and only then end every live attempt.
            internal.abort_with(AbortReason::Message("executor-fault".to_owned()));
            tokio::time::timeout(fault_wait, executor.outstanding.wait()).await.ok();
            for room in std::mem::take(&mut *lock(&executor.rooms)) {
                executor.deps.reservations.release(room);
            }
            // The original failure is the one the caller needs; this one is only reported.
            if let Err(secondary) = guarded(ledger.terminate_run(&run.run_id, StepState::Failed, "executor-fault"), ())
            {
                executor.report(&secondary.to_string());
            }
            return Err(error);
        }
    };

    // finish_run records a run as over; it is honest only when no attempt is still live.
    let aborted = run.signal.aborted();
    let record = guarded(ledger.snapshot(&run.run_id), None)?;
    let live = record.is_some_and(|record| {
        record.attempts.iter().any(|attempt| matches!(attempt.state, AttemptState::Queued | AttemptState::Running))
    });
    if live {
        let (ended, state, reason) = if aborted {
            (StepState::Cancelled, RunState::Cancelled, executor.abort_reason())
        } else {
            (StepState::Failed, RunState::Failed, "executor-fault".to_owned())
        };
        guarded(ledger.terminate_run(&run.run_id, ended, &reason), ())?;
        return Ok(state);
    }
    let state = summarize_run_state(&run.plan, &states, aborted);
    let reason = aborted.then(|| executor.abort_reason());
    guarded(ledger.finish_run(&run.run_id, state, reason.as_deref()), ())?;
    Ok(state)
}
