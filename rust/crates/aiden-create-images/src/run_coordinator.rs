//! Port of `main/services/create-images/run-coordinator.ts`: the consent-gated front of Create
//! Images runs. Provider-agnostic: it sees the port, the ledger, the studio assets and the workflow
//! store.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_image_generation::abort::{AbortController, AbortReason};
use aiden_studio::{StudioAssetRecord, StudioAssetStoreError};
use async_trait::async_trait;
use futures_util::FutureExt as _;
use tokio::runtime::Handle;
use tokio::time::Instant;
use tokio_util::task::TaskTracker;

use crate::assets::{ImageAssets, ReportIssue, blocking, run_holder};
use crate::consent_core::{ConsentDraft, RunConsentStore};
use crate::image_export::CreateImagesExports;
use crate::ipc_types::{
    GetRunRequest, GraphIssue, PrepareRunRequest, PrepareRunResponse, StartRunError, StartRunResponse,
};
use crate::port::{ImageGenerationPort, ImageModelOption, image_model_consent_label};
use crate::run_executor::{RunExecution, RunExecutorDependencies, RunObserver, StorageReservations, execute_run};
use crate::run_ledger::{
    CreateAttempt, CreateRunInput, GeneratedAsset, GeneratedAttempt, LedgerResult, RUN_RETENTION, RunHistory,
};
use crate::run_types::{
    ImageMediaType, ImageRunConsentRequest, OutputRef, RunCostEstimate, RunScope, RunSnapshot, RunSummary,
};
use crate::scheduler_core::{
    BoxError, PlanContext, PlanDigest, PlanIssue, PlanModelCapability, PlannedStep, RunPlan, StepState, plan_digest,
    plan_run, stale_node_ids,
};
use crate::schema::{IMAGE_WORKFLOW_LIMITS, WorkflowDocV1};
use crate::workflow_store::ImageWorkflowStore;

/// The owner caps are enforced here whatever the caller or a stored document asks for.
const MAX_REQUESTS: usize = IMAGE_WORKFLOW_LIMITS.max_requests_per_run;
/// `MAX_ACTIVE_RUNS`: runs active at once across every workflow. Defense in depth against a
/// misbehaving caller: each run is already capped at 4 requests and one per workflow, and this
/// bounds the total.
pub const MAX_ACTIVE_RUNS: usize = 4;
/// Inside the app's 5 s image-runs quit budget, with the auto-save wait below.
const DEFAULT_SHUTDOWN_SETTLE: Duration = Duration::from_millis(1_500);
/// Quit waits this long for pending auto-saves. The app's "Image runs" shutdown budget covers the
/// settle wait plus this one, so the asset store never closes under a save still reading it.
const DEFAULT_SHUTDOWN_SAVE_WAIT: Duration = Duration::from_secs(3);
const DEFAULT_THROTTLE: Duration = Duration::from_millis(250);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `Pick<ImageWorkflowStore, "get" | "delete" | "imageInputAssets">`.
#[async_trait]
pub trait CoordinatorWorkflows: Send + Sync {
    /// One document.
    async fn get(&self, workflow_id: &str) -> Result<Option<WorkflowDocV1>, BoxError>;
    /// Deletes one; false when it is already gone.
    async fn delete(&self, workflow_id: &str) -> Result<bool, BoxError>;
    /// Each workflow's Image Input assets.
    async fn image_input_assets(&self) -> Result<BTreeMap<String, Vec<String>>, BoxError>;
}

/// The store's files, off the async threads.
pub struct StoredWorkflows(pub Arc<ImageWorkflowStore>);

impl StoredWorkflows {
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ImageWorkflowStore) -> T + Send + 'static,
    ) -> Result<T, BoxError> {
        let store = Arc::clone(&self.0);
        blocking(move || work(&store)).await.ok_or_else(|| "The workflow store stopped.".into())
    }
}

#[async_trait]
impl CoordinatorWorkflows for StoredWorkflows {
    async fn get(&self, workflow_id: &str) -> Result<Option<WorkflowDocV1>, BoxError> {
        let id = workflow_id.to_owned();
        Ok(self.run(move |store| store.get(&id)).await??)
    }

    async fn delete(&self, workflow_id: &str) -> Result<bool, BoxError> {
        let id = workflow_id.to_owned();
        Ok(self.run(move |store| store.delete(&id)).await??)
    }

    async fn image_input_assets(&self) -> Result<BTreeMap<String, Vec<String>>, BoxError> {
        self.run(ImageWorkflowStore::image_input_assets).await
    }
}

/// Receives run progress.
pub type NotifyRun = Arc<dyn Fn(RunSnapshot) + Send + Sync>;

/// `RunCoordinatorDependencies`.
#[derive(Clone)]
pub struct RunCoordinatorDependencies {
    /// The run ledger.
    pub ledger: Arc<dyn RunHistory>,
    /// The provider port.
    pub port: Arc<dyn ImageGenerationPort>,
    /// The studio asset store.
    pub assets: Arc<dyn ImageAssets>,
    /// The workflow store.
    pub workflows: Arc<dyn CoordinatorWorkflows>,
    /// Told about run progress. Advisory.
    pub notify: NotifyRun,
    /// Auto-saves each stored Generate output, in the background. Without it nothing is saved to a
    /// folder.
    pub exports: Option<CreateImagesExports>,
    /// Receives failures that have no caller to return to: a run that crashed, a ledger that would
    /// not close.
    pub report_issue: ReportIssue,
    /// Times consents.
    pub clock: Arc<dyn Clock>,
    /// Names runs.
    pub ids: Arc<dyn IdSource>,
    /// Least time between two progress notices of one run.
    pub throttle: Duration,
    /// Lowers the per-run request cap (tests); never above the owner cap.
    pub max_requests_per_run: usize,
    /// Lowers the global cap on concurrently active runs (tests); never above [`MAX_ACTIVE_RUNS`].
    pub max_active_runs: usize,
    /// How long quit waits for in-flight requests to settle, so provider-side cancels can go out.
    pub shutdown_settle: Duration,
    /// How long quit waits for background auto-saves to finish and be recorded before the ledger
    /// closes.
    pub shutdown_save_wait: Duration,
    /// Newest runs kept by pruning.
    pub retain_runs: usize,
}

impl RunCoordinatorDependencies {
    /// Production defaults, telling nobody and saving nothing.
    pub fn new(
        ledger: Arc<dyn RunHistory>,
        port: Arc<dyn ImageGenerationPort>,
        assets: Arc<dyn ImageAssets>,
        workflows: Arc<dyn CoordinatorWorkflows>,
    ) -> Self {
        Self {
            ledger,
            port,
            assets,
            workflows,
            notify: Arc::new(|_| {}),
            exports: None,
            report_issue: Arc::new(|_, _| {}),
            clock: Arc::new(SystemClock::new()),
            ids: Arc::new(RandomIds),
            throttle: DEFAULT_THROTTLE,
            max_requests_per_run: MAX_REQUESTS,
            max_active_runs: MAX_ACTIVE_RUNS,
            shutdown_settle: DEFAULT_SHUTDOWN_SETTLE,
            shutdown_save_wait: DEFAULT_SHUTDOWN_SAVE_WAIT,
            retain_runs: RUN_RETENTION,
        }
    }
}

/// How a workflow delete ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteWorkflowOutcome {
    /// It and its history are gone.
    Deleted,
    /// It was already gone.
    NotFound,
    /// A run is starting or running, or another delete is.
    Busy,
}

/// Every coordinator call after `shutdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Create Images is shutting down.")]
pub struct ShuttingDownError;

/// `createThrottledTrigger`'s state for one run.
#[derive(Default)]
struct Throttle {
    last: Option<Instant>,
    waiting: bool,
    disposed: bool,
}

struct ActiveRun {
    run_id: String,
    workflow_id: String,
    controller: AbortController,
    claim_gate: Arc<Mutex<()>>,
    throttle: Mutex<Throttle>,
    /// The runtime the run was started on, so a stop from any thread can schedule its notice.
    runtime: Handle,
}

impl ActiveRun {
    fn dispose(&self) {
        lock(&self.throttle).disposed = true;
    }

    /// Raises the signal while no claim is between its check and its count.
    fn abort(&self, reason: &str, before: impl FnOnce()) {
        let _gate = lock(&self.claim_gate);
        before();
        self.controller.abort_with(AbortReason::Message(reason.to_owned()));
    }
}

#[derive(Default)]
struct State {
    closed: bool,
    active: HashMap<String, Arc<ActiveRun>>,
    starting: HashSet<String>,
    deleting: HashSet<String>,
}

impl State {
    fn has_active_run(&self, workflow_id: &str) -> bool {
        self.starting.contains(workflow_id) || self.active.values().any(|run| run.workflow_id == workflow_id)
    }
}

struct Inner {
    deps: RunCoordinatorDependencies,
    consents: RunConsentStore<PlanDigest>,
    state: Mutex<State>,
    /// Orders progress notices; held while one is being read and delivered.
    publishing: Mutex<()>,
    versions: Mutex<HashMap<String, u64>>,
    reservations: Arc<StorageReservations>,
    /// Runs still going. Closed from the start, so `wait` ends whenever it is empty.
    running: TaskTracker,
    /// Requests between their ledger claim and the port's answer. After an executor fault gives up on
    /// a provider that ignores the abort, that request stays counted until it answers (or the app
    /// quits), so the quit prompt may over-count rather than hide a request that could still be
    /// billed.
    in_flight: AtomicUsize,
}

/// `ImageRunCoordinator`. Clones share one coordinator. `start` needs a tokio runtime.
#[derive(Clone)]
pub struct ImageRunCoordinator(Arc<Inner>);

fn find_model<'a>(models: &'a [ImageModelOption], provider: &str, model: &str) -> Option<&'a ImageModelOption> {
    models.iter().find(|option| option.provider == provider && option.model == model)
}

fn refused(code: &str, message: impl Into<String>) -> PrepareRunResponse {
    PrepareRunResponse::Issues(vec![GraphIssue::new(code, message)])
}

/// Removes a workflow from `starting` or `deleting` however the work ends.
struct Marked<'a> {
    inner: &'a Inner,
    workflow_id: &'a str,
    set: fn(&mut State) -> &mut HashSet<String>,
}

impl Drop for Marked<'_> {
    fn drop(&mut self) {
        (self.set)(&mut lock(&self.inner.state)).remove(self.workflow_id);
    }
}

impl ImageRunCoordinator {
    /// A coordinator with nothing running.
    pub fn new(deps: RunCoordinatorDependencies) -> Self {
        let running = TaskTracker::new();
        running.close();
        Self(Arc::new(Inner {
            consents: RunConsentStore::new(Arc::clone(&deps.clock)),
            deps,
            state: Mutex::default(),
            publishing: Mutex::default(),
            versions: Mutex::default(),
            reservations: Arc::default(),
            running,
            in_flight: AtomicUsize::new(0),
        }))
    }

    /// `recoverAfterRestart`: the restart boundary. Unfinished work becomes interrupted history, then
    /// retention runs. Blocks on the disk.
    pub fn recover_after_restart(&self) -> LedgerResult<Vec<String>> {
        let interrupted = self.0.deps.ledger.interrupt_in_flight()?;
        self.0.prune();
        Ok(interrupted)
    }

    /// `prepare`: the exact requests a run would send, to be approved, or why it cannot start.
    pub async fn prepare(&self, owner_key: &str, request: &PrepareRunRequest) -> Result<PrepareRunResponse, BoxError> {
        let inner = &self.0;
        inner.require_open()?;
        let Some(doc) = inner.deps.workflows.get(&request.workflow_id).await? else {
            return Ok(refused("unknown_workflow", "This workflow no longer exists."));
        };
        if doc.revision != request.revision {
            return Ok(refused("stale_revision", "Aiden is still saving this workflow. Try again."));
        }
        {
            let state = lock(&inner.state);
            if state.deleting.contains(&doc.id) {
                return Ok(refused("workflow_deleting", "This workflow is being deleted."));
            }
            if state.has_active_run(&doc.id) {
                return Ok(refused("run_in_progress", "A run is already in progress for this workflow."));
            }
            if inner.at_run_capacity(&state) {
                let message = format!(
                    "Aiden is already running {MAX_ACTIVE_RUNS} image runs. Wait for one to finish or stop one, then try again."
                );
                return Ok(refused("too_many_runs", message));
            }
        }
        let doc = Arc::new(doc);
        let models = Arc::new(inner.deps.port.list_models(None).await?);
        let planned = match inner.plan(&doc, &request.scope, &models).await? {
            Ok(planned) => planned,
            Err(issues) => return Ok(PrepareRunResponse::Issues(issues)),
        };
        let mut requests = Vec::new();
        let mut missing = Vec::new();
        for (item, reference_bytes) in planned.plan.requests.iter().zip(planned.reference_bytes) {
            let Some(option) = find_model(&models, &item.provider, &item.model) else {
                missing.push(GraphIssue::on_node(
                    "model_unavailable",
                    &item.node_id,
                    "This image model is not available. Choose another model, or add an image key in Settings → Web & Media → Image Generation.",
                ));
                continue;
            };
            requests.push(ImageRunConsentRequest {
                node_id: item.node_id.clone(),
                variant: item.variant,
                provider: item.provider.clone(),
                provider_label: option.provider_label.clone(),
                model: item.model.clone(),
                model_label: image_model_consent_label(option),
                reference_count: item.reference_count,
                reference_bytes,
                pending_reference_count: item.pending_reference_count,
                pending_reference_steps: Some(item.pending_reference_steps),
            });
        }
        if !missing.is_empty() {
            return Ok(PrepareRunResponse::Issues(missing));
        }
        let draft = ConsentDraft {
            workflow_id: doc.id.clone(),
            workflow_revision: doc.revision,
            scope: request.scope.clone(),
            total_requests: requests.len(),
            requests,
            estimate: RunCostEstimate::Unknown,
        };
        Ok(PrepareRunResponse::Plan(inner.consents.issue(owner_key, draft, plan_digest(&planned.plan))))
    }

    /// `start`: uses up a consent and starts exactly what it approved, or nothing.
    pub async fn start(&self, owner_key: &str, consent_id: &str) -> Result<StartRunResponse, BoxError> {
        let inner = &self.0;
        inner.require_open()?;
        let Some((consent, digest)) = inner.consents.consume(consent_id, owner_key) else {
            return Ok(Err(StartRunError::Expired));
        };
        let workflow_id = consent.workflow_id.as_str();
        let _starting = {
            let mut state = lock(&inner.state);
            if state.deleting.contains(workflow_id) || state.has_active_run(workflow_id) {
                return Ok(Err(StartRunError::Stale));
            }
            if inner.at_run_capacity(&state) {
                return Ok(Err(StartRunError::TooManyRuns));
            }
            state.starting.insert(workflow_id.to_owned());
            Marked { inner, workflow_id, set: |state| &mut state.starting }
        };
        let doc = match inner.deps.workflows.get(workflow_id).await? {
            Some(doc) if doc.revision == consent.workflow_revision => Arc::new(doc),
            _ => return Ok(Err(StartRunError::Stale)),
        };
        let models = Arc::new(inner.deps.port.list_models(None).await?);
        let plan = match inner.plan(&doc, &consent.scope, &models).await? {
            Ok(planned) if plan_digest(&planned.plan) == digest => planned.plan,
            _ => return Ok(Err(StartRunError::Stale)),
        };
        if plan.requests.iter().any(|item| find_model(&models, &item.provider, &item.model).is_none()) {
            return Ok(Err(StartRunError::ModelUnavailable));
        }
        Ok(inner.launch(&doc, plan, consent.total_requests)?.ok_or(StartRunError::Stale))
    }

    /// `cancel`: stops a run. False when it is not active.
    pub fn cancel(&self, run_id: &str) -> bool {
        let Some(run) = lock(&self.0.state).active.get(run_id).cloned() else { return false };
        // Once the ledger refuses new claims the signal is already raised, so a request cannot slip
        // out in between. The abort happens even if the ledger fails; the failure is reported, and the
        // run is still stopped.
        let mut failed = None;
        run.abort("user-cancel", || failed = self.0.deps.ledger.request_cancel(run_id).err());
        if let Some(error) = failed {
            self.0.report(&format!("Could not record the stop of image run {run_id}."), &error);
        }
        self.0.trigger(&run);
        true
    }

    /// `getRun`: one run, or a workflow's newest.
    pub fn get_run(&self, query: &GetRunRequest) -> LedgerResult<Option<RunSnapshot>> {
        let ledger = &self.0.deps.ledger;
        let run_id = match query {
            GetRunRequest::Run { run_id } => Some(run_id.clone()),
            GetRunRequest::Workflow { workflow_id } => ledger.latest_run_id(workflow_id)?,
        };
        let Some(run_id) = run_id else { return Ok(None) };
        let record = ledger.snapshot(&run_id)?;
        let version = lock(&self.0.versions).get(&run_id).copied().unwrap_or(0);
        Ok(record.map(|record| RunSnapshot { version, run: record.run, attempts: record.attempts }))
    }

    /// `listRuns`.
    pub fn list_runs(&self, workflow_id: &str, limit: usize) -> LedgerResult<Vec<RunSummary>> {
        self.0.deps.ledger.list_runs(workflow_id, limit)
    }

    /// `latestOutputs`.
    pub fn latest_outputs(&self, workflow_id: &str) -> LedgerResult<BTreeMap<String, Vec<OutputRef>>> {
        self.0.deps.ledger.latest_outputs(workflow_id)
    }

    /// `generatedAttempts`: succeeded Generate attempts, newest first, for the gallery.
    pub fn generated_attempts(&self, workflow_id: Option<&str>, limit: usize) -> LedgerResult<Vec<GeneratedAttempt>> {
        self.0.deps.ledger.generated_attempts(workflow_id, limit)
    }

    /// `generatedAsset`: the newest Generate attempt that produced this asset, or `None` if the
    /// ledger never generated it.
    pub fn generated_asset(&self, asset_id: &str) -> LedgerResult<Option<GeneratedAsset>> {
        self.0.deps.ledger.generated_asset(asset_id)
    }

    /// `generatedAssets`: [`Self::generated_asset`] for many assets in one pass; assets the ledger
    /// never generated are absent.
    pub fn generated_assets(&self, asset_ids: &[String]) -> LedgerResult<HashMap<String, GeneratedAsset>> {
        self.0.deps.ledger.generated_assets(asset_ids)
    }

    /// `staleNodeIds`: nodes whose output is older than a newer upstream Generate result, e.g. after
    /// a node-only run.
    pub fn stale_node_ids(&self, doc: &WorkflowDocV1) -> LedgerResult<Vec<String>> {
        Ok(stale_node_ids(doc, &self.0.deps.ledger.latest_output_sequence(&doc.id)?))
    }

    /// `imageCounts`: distinct images per workflow, what its runs generated plus its Image Input
    /// assets. Each is released on delete.
    pub async fn image_counts(&self) -> Result<BTreeMap<String, usize>, BoxError> {
        let generated = self.0.deps.ledger.image_asset_ids()?;
        let inputs = self.0.deps.workflows.image_input_assets().await?;
        let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (workflow_id, asset_ids) in generated.into_iter().chain(inputs) {
            found.entry(workflow_id).or_default().extend(asset_ids);
        }
        Ok(found.into_iter().filter(|(_, ids)| !ids.is_empty()).map(|(id, ids)| (id, ids.len())).collect())
    }

    /// `hasActiveRun`: whether a run of this workflow is starting or running.
    pub fn has_active_run(&self, workflow_id: &str) -> bool {
        lock(&self.0.state).has_active_run(workflow_id)
    }

    /// `inFlightRequests`: requests sent and not yet answered.
    pub fn in_flight_requests(&self) -> usize {
        self.0.in_flight.load(Ordering::SeqCst)
    }

    /// `deleteWorkflow`: deletes a workflow and its run history. Refused while a run is starting or
    /// running, and a start is refused while the delete is in flight, so no run can begin on a
    /// document that is going away.
    pub async fn delete_workflow(&self, workflow_id: &str) -> Result<DeleteWorkflowOutcome, BoxError> {
        let inner = &self.0;
        inner.require_open()?;
        let _deleting = {
            let mut state = lock(&inner.state);
            if state.deleting.contains(workflow_id) || state.has_active_run(workflow_id) {
                return Ok(DeleteWorkflowOutcome::Busy);
            }
            state.deleting.insert(workflow_id.to_owned());
            Marked { inner, workflow_id, set: |state| &mut state.deleting }
        };
        // History first: if the ledger fails, nothing was removed and the workflow is intact. If the
        // document delete then fails, the workflow remains with an empty history, which holds nothing.
        let (cleared, id) = (Arc::clone(inner), workflow_id.to_owned());
        blocking(move || {
            let runs = cleared.deps.ledger.delete_workflow_runs(&id)?;
            cleared.release_runs(&runs, &format!("deleting workflow {id}"));
            LedgerResult::Ok(())
        })
        .await
        .ok_or("Clearing the run history was interrupted.")??;
        match inner.deps.workflows.delete(workflow_id).await {
            Ok(true) => Ok(DeleteWorkflowOutcome::Deleted),
            Ok(false) => Ok(DeleteWorkflowOutcome::NotFound),
            Err(error) => {
                inner.report(&format!("Could not delete workflow {workflow_id} after clearing its runs."), &error);
                Err(error)
            }
        }
    }

    /// `shutdown`: quit. Aborts everything, gives in-flight requests a bounded moment to settle (fal
    /// and Replicate send their provider-side cancel while settling), then records the end of
    /// whatever is still running. Requests already sent may still be billed. Then waits, bounded, for
    /// the auto-saves those runs started, so each file is finished and recorded before the ledger
    /// (and after it the asset store) closes; one still running past the wait finds the ledger closed
    /// and records nothing.
    pub async fn shutdown(&self, reason: &str) {
        let inner = &self.0;
        let runs: Vec<Arc<ActiveRun>> = {
            let mut state = lock(&inner.state);
            if std::mem::replace(&mut state.closed, true) {
                return;
            }
            state.active.values().cloned().collect()
        };
        for run in &runs {
            run.dispose();
            run.abort(reason, || {});
        }
        tokio::time::timeout(inner.deps.shutdown_settle, inner.running.wait()).await.ok();
        for run in &runs {
            if let Err(error) = inner.deps.ledger.terminate_run(&run.run_id, StepState::Cancelled, reason) {
                inner.report(&format!("Could not record the end of image run {}.", run.run_id), &error);
            }
        }
        lock(&inner.state).active.clear();
        if let Some(exports) = &inner.deps.exports {
            exports.when_idle(Some(inner.deps.shutdown_save_wait)).await;
        }
        inner.deps.ledger.close();
    }

    /// `whenIdle`: resolves once every active run, and every auto-save it started, has settled.
    pub async fn when_idle(&self) {
        self.0.running.wait().await;
        if let Some(exports) = &self.0.deps.exports {
            exports.when_idle(None).await;
        }
    }
}

/// A plan, with each request's known reference bytes.
struct Planned {
    plan: RunPlan,
    reference_bytes: Vec<u64>,
}

impl Inner {
    fn report(&self, message: &str, error: &dyn std::fmt::Display) {
        (self.deps.report_issue)(message, &error.to_string());
    }

    fn closed(&self) -> bool {
        lock(&self.state).closed
    }

    fn require_open(&self) -> Result<(), ShuttingDownError> {
        if self.closed() { Err(ShuttingDownError) } else { Ok(()) }
    }

    fn at_run_capacity(&self, state: &State) -> bool {
        state.active.len() + state.starting.len() >= self.deps.max_active_runs.min(MAX_ACTIVE_RUNS)
    }

    async fn plan(
        &self,
        doc: &Arc<WorkflowDocV1>,
        scope: &RunScope,
        models: &Arc<Vec<ImageModelOption>>,
    ) -> Result<Result<Planned, Vec<PlanIssue>>, BoxError> {
        let (ledger, assets) = (Arc::clone(&self.deps.ledger), Arc::clone(&self.deps.assets));
        let (doc, scope, models) = (Arc::clone(doc), scope.clone(), Arc::clone(models));
        let max_requests = self.deps.max_requests_per_run.min(MAX_REQUESTS);
        blocking(move || -> Result<Result<Planned, Vec<PlanIssue>>, BoxError> {
            let prior_outputs = ledger.latest_outputs(&doc.id)?;
            let failure: RefCell<Option<StudioAssetStoreError>> = RefCell::new(None);
            let record = |asset_id: &str| -> Option<StudioAssetRecord> {
                assets.get(asset_id).unwrap_or_else(|error| {
                    failure.borrow_mut().get_or_insert(error);
                    None
                })
            };
            let asset_bytes = |asset_id: &str| record(asset_id).map(|record| record.bytes);
            let planned = plan_run(
                &doc,
                &scope,
                &PlanContext {
                    prior_outputs: &prior_outputs,
                    asset: &|asset_id| {
                        let record = record(asset_id)?;
                        Some(OutputRef {
                            media_type: ImageMediaType::parse(record.media_type.as_str())?,
                            asset_id: record.asset_id,
                            width: record.width,
                            height: record.height,
                        })
                    },
                    max_requests,
                    model: &|provider, model| {
                        find_model(&models, provider, model).map(|option| PlanModelCapability {
                            accepts_references: option.accepts_references,
                            max_references: option.max_references,
                        })
                    },
                    asset_bytes: &asset_bytes,
                },
            );
            let planned = planned.map(|plan| {
                let bytes = plan.requests.iter().map(|request| {
                    let known = request.known_references.iter();
                    known.map(|reference| asset_bytes(&reference.asset_id).unwrap_or(0)).sum()
                });
                Planned { reference_bytes: bytes.collect(), plan }
            });
            match failure.take() {
                Some(error) => Err(error.into()),
                None => Ok(planned),
            }
        })
        .await
        .ok_or("Planning the run was interrupted.")?
    }

    /// Records the run and starts it. `None` when quit came first.
    fn launch(
        self: &Arc<Self>,
        doc: &WorkflowDocV1,
        plan: RunPlan,
        approved_requests: usize,
    ) -> LedgerResult<Option<String>> {
        let run_id = self.deps.ids.uuid();
        let input = CreateRunInput {
            run_id: run_id.clone(),
            workflow_id: doc.id.clone(),
            workflow_revision: doc.revision,
            scope: plan.scope.clone(),
            request_limit: u32::try_from(approved_requests.min(MAX_REQUESTS)).unwrap_or(0),
            attempts: plan
                .steps
                .iter()
                .map(|step| CreateAttempt {
                    node_id: step.node_id.clone(),
                    variant: step.variant,
                    provider: step.provider.as_ref().map(|model| model.provider.clone()),
                    model: step.provider.as_ref().map(|model| model.id.clone()),
                })
                .collect(),
        };
        let run = Arc::new(ActiveRun {
            run_id: run_id.clone(),
            workflow_id: doc.id.clone(),
            controller: AbortController::new(),
            claim_gate: Arc::default(),
            throttle: Mutex::default(),
            runtime: Handle::current(),
        });
        let token = {
            // Quit takes this lock too: it sees either no run, or a recorded one it will end.
            let mut state = lock(&self.state);
            if state.closed {
                return Ok(None);
            }
            self.deps.ledger.create_run(&input)?;
            state.active.insert(run_id.clone(), Arc::clone(&run));
            self.running.token()
        };
        self.publish(&run_id, None);
        let execution = RunExecution {
            run_id: run_id.clone(),
            plan,
            concurrency: f64::from(doc.settings.concurrency),
            signal: run.controller.signal(),
            claim_gate: Arc::clone(&run.claim_gate),
        };
        let (inner, title) = (Arc::clone(self), doc.title.clone());
        tokio::spawn(async move {
            inner.execute(&run, execution, title).await;
            drop(token);
        });
        Ok(Some(run_id))
    }

    async fn execute(self: &Arc<Self>, run: &Arc<ActiveRun>, execution: RunExecution, title: String) {
        let observer = Observer { inner: Arc::clone(self), run: Arc::clone(run), title };
        let deps = RunExecutorDependencies {
            observer: Arc::new(observer),
            ..RunExecutorDependencies::new(
                Arc::clone(&self.deps.ledger) as _,
                Arc::clone(&self.deps.port),
                Arc::clone(&self.deps.assets),
                Arc::clone(&self.reservations),
            )
        };
        let run_id = run.run_id.as_str();
        let ended = AssertUnwindSafe(execute_run(deps, execution)).catch_unwind().await;
        let fault = match ended {
            Ok(Ok(_)) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(_) => Some("The run executor panicked.".to_owned()),
        };
        // Quitting aborts the run and closes the ledger under it; that is not an internal error.
        if let Some(fault) = fault.filter(|_| !self.closed()) {
            self.report(&format!("Image run {run_id} stopped on an internal error."), &fault);
            // A no-op when the executor already ended the run; otherwise the run must not stay
            // "running".
            if let Err(secondary) = self.deps.ledger.terminate_run(run_id, StepState::Failed, "internal-error") {
                self.report(&format!("Could not record the end of image run {run_id}."), &secondary);
            }
        }
        run.dispose();
        let closed = {
            let mut state = lock(&self.state);
            state.active.remove(run_id);
            state.closed
        };
        if closed {
            return;
        }
        // The terminal snapshot: never lost to the throttle.
        self.publish(run_id, None);
        let inner = Arc::clone(self);
        blocking(move || inner.prune()).await;
    }

    /// Publishes now, or once the run's throttle allows, always off the caller's stack.
    fn trigger(self: &Arc<Self>, run: &Arc<ActiveRun>) {
        let at = {
            let mut throttle = lock(&run.throttle);
            if throttle.disposed || throttle.waiting {
                return;
            }
            throttle.waiting = true;
            throttle.last.map(|last| last + self.deps.throttle)
        };
        let (inner, notified) = (Arc::clone(self), Arc::clone(run));
        run.runtime.spawn(async move {
            if let Some(at) = at {
                tokio::time::sleep_until(at).await;
            }
            {
                let mut throttle = lock(&notified.throttle);
                throttle.waiting = false;
                throttle.last = Some(Instant::now());
            }
            inner.publish(&notified.run_id, Some(&notified));
        });
    }

    /// Progress is advisory: a snapshot or listener failure is reported and never strands a run or a
    /// workflow. `throttled` names the run whose end makes a late throttled notice pointless.
    fn publish(&self, run_id: &str, throttled: Option<&ActiveRun>) {
        let _turn = lock(&self.publishing);
        if self.closed() || throttled.is_some_and(|run| lock(&run.throttle).disposed) {
            return;
        }
        let published = std::panic::catch_unwind(AssertUnwindSafe(|| -> LedgerResult<()> {
            let Some(record) = self.deps.ledger.snapshot(run_id)? else { return Ok(()) };
            let version = {
                let mut versions = lock(&self.versions);
                let version = versions.entry(run_id.to_owned()).or_default();
                *version += 1;
                *version
            };
            (self.deps.notify)(RunSnapshot { version, run: record.run, attempts: record.attempts });
            Ok(())
        }));
        let message = || format!("Could not publish progress for image run {run_id}.");
        match published {
            Ok(Ok(())) => {}
            Ok(Err(error)) => self.report(&message(), &error),
            Err(_) => self.report(&message(), &"The progress listener panicked."),
        }
    }

    fn prune(&self) {
        match self.deps.ledger.prune_runs(self.deps.retain_runs) {
            Ok(runs) => self.release_runs(&runs, "pruning old runs"),
            Err(error) => self.report("Could not prune old image runs.", &error),
        }
    }

    /// Releases every run's holds. One failing release is reported and never strands the runs after
    /// it.
    fn release_runs(&self, run_ids: &[String], context: &str) {
        for run_id in run_ids {
            if let Err(error) = self.deps.assets.release_all_for_holder(&run_holder(run_id)) {
                self.report(&format!("Could not release the images held by run {run_id} while {context}."), &error);
            }
            lock(&self.versions).remove(run_id);
        }
    }
}

struct Observer {
    inner: Arc<Inner>,
    run: Arc<ActiveRun>,
    title: String,
}

impl RunObserver for Observer {
    fn on_change(&self) {
        self.inner.trigger(&self.run);
    }

    fn on_request_start(&self) {
        self.inner.in_flight.fetch_add(1, Ordering::SeqCst);
    }

    fn on_request_end(&self) {
        self.inner.in_flight.fetch_sub(1, Ordering::SeqCst);
    }

    fn report_issue(&self, error: &str) {
        self.inner.report("An image run hit a secondary failure.", &error);
    }

    fn on_images_stored(&self, _step: &PlannedStep, output: &[OutputRef]) {
        if let Some(exports) = &self.inner.deps.exports {
            exports.auto_save(output, Some(&self.title));
        }
    }
}
