//! port-of: main/services/create-images/run-executor.test.ts
#![allow(clippy::result_large_err, reason = "scripted replies use the port's own result type")]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_create_images::assets::ImageAssets;
use aiden_create_images::image_port::create_image_generation_port;
use aiden_create_images::port::{
    ClaimRequest, GeneratedImage, GeneratedImages, ImageGenerationFailure, ImageGenerationFailureCode,
    ImageGenerationPort, ImageGenerationPreflight, ImageGenerationRequest, ImageGenerationResult, ImageModelOption,
    PreparedImageRequest,
};
use aiden_create_images::run_executor::{
    RunExecution, RunExecutorDependencies, RunObserver, StorageLimits, StorageReservations, execute_run,
};
use aiden_create_images::run_ledger::{
    CreateAttempt, CreateRunInput, ImageRunLedger, ImageRunLedgerOptions, RunHistory as _, RunRecords,
};
use aiden_create_images::run_types::{
    AttemptCostStatus, AttemptSnapshot, AttemptState, ImageMediaType, OutputRef, RunScope, RunState, RunSummary,
};
use aiden_create_images::scheduler_core::{BoxError, PlanContext, StepState, plan_run};
use aiden_create_images::schema::{ImageModelRef, WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeData};
use aiden_image_generation::abort::{AbortController, AbortError, AbortReason, AbortSignal};
use aiden_image_generation::credential_view::CredentialStore;
use aiden_image_generation::http::{FetchError, FetchRequest, FetchResponse, ImageFetch};
use aiden_image_generation::runtime::{ImageGenerationRuntime, ImageGenerationRuntimeDeps};
use aiden_image_generation::settings_store::FileImageGenerationSettingsStore;
use aiden_image_generation::types::ImageGenerationProviderId;
use aiden_pi_ai::types::Usage;
use aiden_secrets::SecretsError;
use aiden_secrets::pi_store::{Credential, CredentialInfo, Modifier};
use aiden_studio::{
    StudioAssetError, StudioAssetErrorCode, StudioAssetGcResult, StudioAssetStoreError, StudioAssetUsage,
};
use aiden_testkit::TempRoot;
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use pretty_assertions::assert_eq;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::support::{
    AT, Assets, HookedAssets, HookedLedger, LedgerCall, OpenRouterHost, disk_full, doc, edge, fake_usage, generate,
    image_input, io_error, nano_banana, output, png_bytes, prompt, run_holder, until,
};

const MIB: u64 = 1024 * 1024;

type Reply = Box<dyn Fn(ImageGenerationRequest, usize) -> BoxFuture<'static, ImageGenerationResult> + Send + Sync>;

fn generated(seed: u16, count: u16) -> ImageGenerationResult {
    let image = |index| GeneratedImage {
        mime_type: "image/png".to_owned(),
        bytes: png_bytes(16, 16, seed * 10 + index),
        width: 16,
        height: 16,
    };
    Ok(GeneratedImages {
        images: (0..count).map(image).collect(),
        truncated: false,
        text: None,
        usage: Some(fake_usage(0.039)),
        response_id: None,
    })
}

fn refusal(code: ImageGenerationFailureCode, message: &str) -> ImageGenerationFailure {
    ImageGenerationFailure { code, message: message.to_owned(), usage: None }
}

/// Answers at once.
fn replying(reply: impl Fn(&ImageGenerationRequest, usize) -> ImageGenerationResult + Send + Sync + 'static) -> Reply {
    Box::new(move |request, index| Box::pin(std::future::ready(reply(&request, index))))
}

fn images(seed: u16) -> Reply {
    replying(move |_, _| generated(seed, 1))
}

/// Answers `aborted` once the request is stopped.
async fn until_aborted(signal: AbortSignal) -> ImageGenerationResult {
    signal.cancelled().await;
    Err(refusal(ImageGenerationFailureCode::Aborted, "Cancelled."))
}

type Calls = Arc<Mutex<Vec<ImageGenerationRequest>>>;

/// A provider port answering from the test.
struct ScriptedPort {
    reply: Arc<Reply>,
    /// A local refusal, returned instead of a ready request.
    refuse: Option<ImageGenerationFailure>,
    calls: Calls,
}

struct Ready {
    reply: Arc<Reply>,
    calls: Calls,
    request: ImageGenerationRequest,
}

#[async_trait]
impl PreparedImageRequest for Ready {
    async fn send(self: Box<Self>, claim: Option<ClaimRequest>) -> ImageGenerationResult {
        if claim.is_some_and(|claim| !claim()) {
            return Err(refusal(ImageGenerationFailureCode::RequestLimit, "No claim."));
        }
        let index = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(self.request.clone());
            calls.len() - 1
        };
        (self.reply)(self.request, index).await
    }
}

#[async_trait]
impl ImageGenerationPort for ScriptedPort {
    async fn list_models(&self, _: Option<&AbortSignal>) -> Result<Vec<ImageModelOption>, AbortError> {
        Ok(Vec::new())
    }

    async fn preflight(&self, request: ImageGenerationRequest) -> ImageGenerationPreflight {
        match &self.refuse {
            Some(refusal) => Err(refusal.clone()),
            None => Ok(Box::new(Ready { reply: Arc::clone(&self.reply), calls: Arc::clone(&self.calls), request })),
        }
    }
}

/// What differs from a plain run of everything.
struct Options {
    run_id: &'static str,
    scope: RunScope,
    prior_outputs: BTreeMap<String, Vec<OutputRef>>,
    request_limit: Option<u32>,
    concurrency: f64,
    controller: AbortController,
    refuse: Option<ImageGenerationFailure>,
    port: Option<Arc<dyn ImageGenerationPort>>,
    ledger: Option<Arc<HookedLedger>>,
    assets: Option<Arc<HookedAssets>>,
    storage_limits: StorageLimits,
    observer: Arc<Watcher>,
    fault_wait: Option<Duration>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            run_id: "run-1",
            scope: RunScope::All,
            prior_outputs: BTreeMap::new(),
            request_limit: None,
            concurrency: 1.0,
            controller: AbortController::new(),
            refuse: None,
            port: None,
            ledger: None,
            assets: None,
            storage_limits: StorageLimits::default(),
            observer: Arc::default(),
            fault_wait: None,
        }
    }
}

/// Records what the executor tells, and may panic as a broken listener does.
#[derive(Default)]
struct Watcher {
    issues: Mutex<Vec<String>>,
    lifecycle: Mutex<Vec<&'static str>>,
    breaks: bool,
}

impl Watcher {
    fn issues(&self) -> Vec<String> {
        self.issues.lock().unwrap().clone()
    }

    fn told(&self, event: &'static str) {
        self.lifecycle.lock().unwrap().push(event);
        assert!(!self.breaks, "{event} listener broke");
    }
}

impl RunObserver for Watcher {
    fn on_change(&self) {
        assert!(!self.breaks, "the window is gone");
    }

    fn on_request_start(&self) {
        self.told("start");
    }

    fn on_request_end(&self) {
        self.told("end");
    }

    fn report_issue(&self, error: &str) {
        self.issues.lock().unwrap().push(error.to_owned());
    }
}

struct Run {
    calls: Calls,
    done: JoinHandle<Result<RunState, BoxError>>,
    controller: AbortController,
    observer: Arc<Watcher>,
}

impl Run {
    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    async fn called(&self) {
        until("the request", || self.count() > 0).await;
    }

    /// The state the run ended in.
    async fn ended(&mut self) -> RunState {
        (&mut self.done).await.unwrap().unwrap()
    }

    /// The executor's own failure.
    async fn failure(&mut self) -> String {
        (&mut self.done).await.unwrap().unwrap_err().to_string()
    }
}

struct Env {
    ledger: Arc<ImageRunLedger>,
    reservations: Arc<StorageReservations>,
    assets: Assets,
    root: TempRoot,
}

impl Env {
    fn new() -> Self {
        let root = TempRoot::new();
        let assets = Assets::open(&root.path().join("assets"));
        let ledger = Arc::new(ImageRunLedger::open(&ImageRunLedgerOptions::new(root.path().join("runs"))).unwrap());
        Self { ledger, reservations: Arc::default(), assets, root }
    }

    fn start(&self, doc: &WorkflowDocV1, reply: Reply, options: Options) -> Run {
        let context = PlanContext {
            prior_outputs: &options.prior_outputs,
            asset: &|asset_id| {
                let record = self.assets.0.get(asset_id).unwrap()?;
                let media_type = ImageMediaType::parse(record.media_type.as_str())?;
                let (width, height) = (record.width, record.height);
                Some(OutputRef { asset_id: record.asset_id, width, height, media_type })
            },
            max_requests: 4,
            model: &|_, _| None,
            asset_bytes: &|_| None,
        };
        let plan = plan_run(doc, &options.scope, &context).unwrap();
        self.ledger
            .create_run(&CreateRunInput {
                run_id: options.run_id.to_owned(),
                workflow_id: doc.id.clone(),
                workflow_revision: doc.revision,
                scope: options.scope,
                request_limit: options.request_limit.unwrap_or_else(|| u32::try_from(plan.requests.len()).unwrap()),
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
            })
            .unwrap();
        let calls = Calls::default();
        let scripted = ScriptedPort { reply: Arc::new(reply), refuse: options.refuse, calls: Arc::clone(&calls) };
        let ledger: Arc<dyn RunRecords> = match options.ledger {
            Some(ledger) => ledger,
            None => Arc::clone(&self.ledger) as _,
        };
        let assets: Arc<dyn ImageAssets> = match options.assets {
            Some(assets) => assets,
            None => Arc::clone(&self.assets.0) as _,
        };
        let port = options.port.unwrap_or_else(|| Arc::new(scripted));
        let mut deps = RunExecutorDependencies {
            storage_limits: options.storage_limits,
            observer: Arc::clone(&options.observer) as _,
            ..RunExecutorDependencies::new(ledger, port, assets, Arc::clone(&self.reservations))
        };
        deps.fault_wait = options.fault_wait.unwrap_or(deps.fault_wait);
        let run = RunExecution::new(options.run_id, plan, options.concurrency, options.controller.signal());
        Run {
            calls,
            done: tokio::spawn(execute_run(deps, run)),
            controller: options.controller,
            observer: options.observer,
        }
    }

    fn hook(
        &self,
        before: impl Fn(&LedgerCall<'_>) -> aiden_create_images::run_ledger::LedgerResult<()> + Send + Sync + 'static,
    ) -> Option<Arc<HookedLedger>> {
        Some(Arc::new(HookedLedger::new(&self.ledger, before)))
    }

    /// A ledger that cannot record anything about `node`: a store failure inside the scheduler.
    fn cannot_record(&self, node: &'static str) -> Option<Arc<HookedLedger>> {
        self.hook(move |call| match call {
            LedgerCall::FinishAttempts(updates) if updates.iter().any(|update| update.node_id == node) => disk_full(),
            _ => Ok(()),
        })
    }

    fn assets(&self) -> HookedAssets {
        HookedAssets::new(&self.assets)
    }

    fn summary(&self, run_id: &str) -> RunSummary {
        self.ledger.snapshot(run_id).unwrap().unwrap().run
    }

    fn attempts(&self, run_id: &str) -> HashMap<String, AttemptSnapshot> {
        let attempts = self.ledger.snapshot(run_id).unwrap().unwrap().attempts;
        attempts.into_iter().map(|attempt| (attempt.node_id.clone(), attempt)).collect()
    }

    fn attempt(&self, run_id: &str, node_id: &str) -> AttemptSnapshot {
        self.attempts(run_id).remove(node_id).unwrap()
    }

    fn holders_of(&self, image: &str) -> Vec<String> {
        self.assets.holder_ids(image)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.ledger.close();
    }
}

fn workflow(nodes: Vec<WorkflowNode>, edges: Vec<WorkflowEdge>) -> WorkflowDocV1 {
    doc(nodes, edges)
}

/// `p → g`.
fn single() -> WorkflowDocV1 {
    workflow(vec![prompt("p", "prompt p"), generate("g")], vec![edge("p", "text", "g", "prompt")])
}

/// `p → g → o`.
fn chain() -> WorkflowDocV1 {
    let mut doc = single();
    doc.nodes.push(output("o"));
    doc.edges.push(edge("g", "images", "o", "images"));
    doc
}

/// Each id is a Generate node with a prompt of its own, "prompt <id>", which names its request
/// whatever order requests are sent in.
fn siblings(ids: &[&str]) -> WorkflowDocV1 {
    let mut doc = workflow(Vec::new(), Vec::new());
    for id in ids {
        let text = format!("p-{id}");
        doc.nodes.extend([prompt(&text, &format!("prompt {id}")), generate(id)]);
        doc.edges.push(edge(&text, "text", id, "prompt"));
    }
    doc
}

/// Answers `a` with `first`, but only once `b` is on the wire, and `b` with `second`.
fn a_after_b<F>(
    first: impl Fn() -> ImageGenerationResult + Clone + Send + Sync + 'static,
    second: impl Fn(AbortSignal) -> F + Send + Sync + 'static,
) -> Reply
where
    F: Future<Output = ImageGenerationResult> + Send + 'static,
{
    let sent = CancellationToken::new();
    Box::new(move |request, _| {
        if request.prompt == "prompt b" {
            sent.cancel();
            return Box::pin(second(request.signal));
        }
        let (sent, first) = (sent.clone(), first.clone());
        Box::pin(async move {
            sent.cancelled().await;
            first()
        })
    })
}

fn code(attempt: &AttemptSnapshot) -> Option<&str> {
    attempt.error_code.as_deref()
}

fn ids(output: &[OutputRef]) -> Vec<&str> {
    output.iter().map(|image| image.asset_id.as_str()).collect()
}

/// ts: a Generate step stores validated outputs held by the run, and Output shows them
#[tokio::test]
async fn a_generate_step_stores_outputs_held_by_the_run() {
    let env = Env::new();
    let mut run = env.start(&chain(), images(1), Options::default());
    assert_eq!(run.ended().await, RunState::Succeeded);
    let calls = run.calls.lock().unwrap().clone();
    let [call] = calls.as_slice() else { panic!("{calls:?}") };
    let model = nano_banana();
    assert_eq!((&call.provider, &call.model, call.prompt.as_str()), (&model.provider, &model.id, "prompt p"));
    assert_eq!(call.references.len(), 0);
    let made = env.attempt("run-1", "g");
    assert_eq!(made.output.len(), 1);
    assert_eq!(env.attempt("run-1", "o").output, made.output);
    assert_eq!((made.cost_usd, made.cost_status), (Some(0.039), Some(AttemptCostStatus::Reported)));
    assert_eq!(env.assets.0.holders(&made.output[0].asset_id).unwrap(), [run_holder("run-1")]);
    assert_eq!(env.summary("run-1").requests_sent, 1);
}

/// ts: a node-only run sends exactly one provider request and records only its own steps
#[tokio::test]
async fn a_node_only_run_sends_one_request_and_records_its_own_steps() {
    let env = Env::new();
    let doc = workflow(
        vec![prompt("p", "prompt p"), generate("a"), generate("b"), output("o")],
        vec![
            edge("p", "text", "a", "prompt"),
            edge("p", "text", "b", "prompt"),
            edge("a", "images", "b", "references"),
            edge("b", "images", "o", "images"),
        ],
    );
    let mut first = env.start(&doc, images(6), Options::default());
    assert_eq!(first.ended().await, RunState::Succeeded);
    assert_eq!(first.count(), 2);
    let before = env.attempts("run-1");

    let only_b = RunScope::NodeOnly { node_id: "b".to_owned() };
    let mut second = env.start(
        &doc,
        images(7),
        Options {
            run_id: "run-2",
            scope: only_b.clone(),
            prior_outputs: BTreeMap::from([("a".to_owned(), before["a"].output.clone())]),
            ..Options::default()
        },
    );
    assert_eq!(second.ended().await, RunState::Succeeded);
    assert_eq!(second.count(), 1);
    // a's previous image is reused as b's reference.
    assert_eq!(second.calls.lock().unwrap()[0].references.len(), 1);
    let record = env.ledger.snapshot("run-2").unwrap().unwrap();
    assert_eq!(record.attempts.iter().map(|attempt| attempt.node_id.as_str()).collect::<Vec<_>>(), ["p", "b"]);
    assert_eq!(env.attempt("run-2", "b").state, AttemptState::Succeeded);
    assert_eq!((record.run.requests_sent, record.run.request_limit, record.run.scope), (1, 1, only_b));
    // Nothing downstream was touched: o still holds the image from the first run.
    let latest = env.ledger.latest_outputs("wf").unwrap();
    assert_eq!(latest["o"], before["o"].output);
    assert_ne!(latest["b"], before["b"].output);
}

/// ts: Image Input references reach the provider as the stored bytes
#[tokio::test]
async fn image_input_references_reach_the_provider_as_stored() {
    let env = Env::new();
    let asset = env.assets.put_png(12, 3);
    let mut doc = single();
    doc.nodes.push(image_input("i", &asset.asset_id));
    doc.edges.push(edge("i", "image", "g", "references"));
    let mut run = env.start(&doc, images(2), Options::default());
    run.ended().await;
    let calls = run.calls.lock().unwrap();
    let reference = &calls[0].references[0];
    assert_eq!((reference.mime_type.as_str(), &reference.bytes), ("image/png", &png_bytes(12, 12, 3)));
}

/// ts: the run's request counter refuses a provider call beyond its limit
#[tokio::test]
async fn the_request_counter_refuses_a_call_beyond_its_limit() {
    let env = Env::new();
    let options = Options { request_limit: Some(1), ..Options::default() };
    let mut run = env.start(&siblings(&["a", "b"]), images(3), options);
    assert_eq!(run.ended().await, RunState::Partial);
    assert_eq!(run.count(), 1);
    let refused = env.attempt("run-1", "b");
    assert_eq!((refused.state, code(&refused)), (AttemptState::Failed, Some("request-limit")));
    assert!(!refused.may_have_been_billed);
}

/// ts: cancel aborts the in-flight request, never starts queued ones and records may-have-been-billed
#[tokio::test]
async fn cancel_aborts_the_request_and_never_starts_queued_ones() {
    let env = Env::new();
    let reply: Reply = Box::new(|request, _| Box::pin(until_aborted(request.signal)));
    let mut run = env.start(&siblings(&["a", "b"]), reply, Options::default());
    run.called().await;
    run.controller.abort_with(AbortReason::Message("user-cancel".to_owned()));
    assert_eq!(run.ended().await, RunState::Cancelled);
    assert_eq!(run.count(), 1);
    for (node, billed) in [("a", true), ("b", false)] {
        let attempt = env.attempt("run-1", node);
        assert_eq!((attempt.state, attempt.may_have_been_billed), (AttemptState::Cancelled, billed), "{node}");
    }
    let summary = env.summary("run-1");
    assert_eq!(summary.end_reason.as_deref(), Some("user-cancel"));
    // The queued request was never claimed.
    assert_eq!(summary.requests_sent, 1);
}

/// ts: a result that settles before the abort is observed is kept and marked cancel-requested
#[tokio::test]
async fn a_result_that_settles_before_the_abort_is_seen_is_kept() {
    let env = Env::new();
    let (finish, finished) = oneshot::channel();
    let finished = Mutex::new(Some(finished));
    let reply: Reply = Box::new(move |_, _| {
        let finished = finished.lock().unwrap().take().unwrap();
        Box::pin(async move { finished.await.unwrap() })
    });
    let mut run = env.start(&single(), reply, Options::default());
    run.called().await;
    env.ledger.request_cancel("run-1").unwrap();
    run.controller.abort_with(AbortReason::Message("user-cancel".to_owned()));
    finish.send(generated(4, 1)).unwrap();
    run.ended().await;
    let kept = env.attempt("run-1", "g");
    assert_eq!((kept.state, kept.cancel_requested, kept.output.len()), (AttemptState::Succeeded, true, 1));
}

/// ts: a local port refusal is recorded unsent: no claim, no submitted time, never may-have-been-billed
#[tokio::test]
async fn a_local_port_refusal_is_recorded_unsent() {
    let env = Env::new();
    let message = "This image model does not accept reference images.";
    let options = Options {
        request_limit: Some(2),
        refuse: Some(refusal(ImageGenerationFailureCode::ReferencesUnsupported, message)),
        ..Options::default()
    };
    let mut run = env.start(&siblings(&["a", "b"]), images(5), options);
    assert_eq!(run.ended().await, RunState::Failed);
    assert_eq!(run.count(), 0);
    for node in ["a", "b"] {
        let attempt = env.attempt("run-1", node);
        assert_eq!((attempt.state, code(&attempt)), (AttemptState::Failed, Some("references-unsupported")));
        assert_eq!((attempt.submitted_at, attempt.may_have_been_billed), (None, false));
    }
    assert_eq!(env.summary("run-1").requests_sent, 0);
}

/// ts: a run with no room left in image storage refuses before claiming, so nothing is paid for
#[tokio::test]
async fn a_run_with_no_storage_room_refuses_before_claiming() {
    let env = Env::new();
    let usage = || StudioAssetUsage { assets: 10, bytes: 95 * MIB };
    let options = Options {
        assets: Some(Arc::new(HookedAssets { usage: Some(Box::new(usage)), ..env.assets() })),
        storage_limits: StorageLimits { max_assets: 1_000, max_total_bytes: 100 * MIB },
        ..Options::default()
    };
    let mut run = env.start(&single(), images(17), options);
    assert_eq!(run.ended().await, RunState::Failed);
    assert_eq!(run.count(), 0);
    let attempt = env.attempt("run-1", "g");
    assert_eq!((code(&attempt), attempt.may_have_been_billed), (Some("storage-full"), false));
    assert!(attempt.error_message.unwrap().contains("storage is full, so this request was not sent"));
    assert_eq!(env.summary("run-1").requests_sent, 0);
}

/// ts: sibling Generate steps share the last four asset slots
#[tokio::test]
async fn sibling_steps_share_the_last_four_asset_slots() {
    let env = Env::new();
    let options = Options {
        concurrency: 2.0,
        storage_limits: StorageLimits { max_assets: 4, max_total_bytes: 1_000_000_000 },
        ..Options::default()
    };
    let reply = replying(|_, index| generated(u16::try_from(index).unwrap(), 4));
    let mut run = env.start(&siblings(&["a", "b"]), reply, options);
    assert_eq!(run.ended().await, RunState::Partial);
    assert_eq!(env.assets.0.usage().unwrap().assets, 4);
    assert_eq!(run.count(), 1);
    let refused = env.attempts("run-1").into_values().find(|attempt| code(attempt) == Some("storage-full")).unwrap();
    assert_eq!((refused.submitted_at, refused.may_have_been_billed), (None, false));
    assert_eq!(env.summary("run-1").requests_sent, 1);
}

/// ts: separate workflows share reserved bytes and release them after a provider error
#[tokio::test]
async fn separate_workflows_share_reserved_bytes_and_release_them() {
    let env = Env::new();
    let limited = |run_id| Options {
        run_id,
        storage_limits: StorageLimits { max_assets: 100, max_total_bytes: 8 * MIB },
        ..Options::default()
    };
    let release = CancellationToken::new();
    let held = release.clone();
    let reply: Reply = Box::new(move |_, _| {
        let held = held.clone();
        Box::pin(async move {
            held.cancelled().await;
            Err(refusal(ImageGenerationFailureCode::ProviderError, "Provider failed."))
        })
    });
    let mut first = env.start(&single(), reply, limited("run-1"));
    first.called().await;
    let other = WorkflowDocV1 { id: "second".to_owned(), ..single() };
    let mut second = env.start(&other, images(1), limited("second"));
    assert_eq!(second.ended().await, RunState::Failed);
    assert_eq!(second.count(), 0);
    assert_eq!(code(&env.attempt("second", "g")), Some("storage-full"));
    release.cancel();
    first.ended().await;
    let mut retry = env.start(&other, images(2), limited("retry"));
    assert_eq!(retry.ended().await, RunState::Succeeded);
    assert_eq!(retry.count(), 1);
}

/// `MemoryCredentialStore`.
#[derive(Default)]
struct MemoryCredentials(Mutex<BTreeMap<String, Credential>>);

impl CredentialStore for MemoryCredentials {
    fn read(&self, id: &str, _: Option<&aiden_secrets::AbortSignal>) -> Result<Option<Credential>, SecretsError> {
        Ok(self.0.lock().unwrap().get(id).cloned())
    }

    fn list(&self, _: Option<&aiden_secrets::AbortSignal>) -> Result<Vec<CredentialInfo>, SecretsError> {
        let info = |id: &String| CredentialInfo { provider_id: id.clone(), credential_type: "api_key".to_owned() };
        Ok(self.0.lock().unwrap().keys().map(info).collect())
    }

    fn modify(
        &self,
        id: &str,
        modifier: Modifier,
        _: Option<&aiden_secrets::AbortSignal>,
    ) -> Result<Option<Credential>, SecretsError> {
        let mut entries = self.0.lock().unwrap();
        if let Some(next) = modifier(entries.get(id).cloned())? {
            entries.insert(id.to_owned(), next);
        }
        Ok(entries.get(id).cloned())
    }

    fn delete(&self, id: &str, _: Option<&aiden_secrets::AbortSignal>) -> Result<(), SecretsError> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}

/// A provider that refuses every request with a 401.
#[derive(Default)]
struct Rejecting(AtomicUsize);

#[async_trait]
impl ImageFetch for Rejecting {
    async fn fetch(&self, _: FetchRequest) -> Result<FetchResponse, FetchError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let json = vec![("content-type".to_owned(), "application/json".to_owned())];
        Ok(FetchResponse::from_bytes(401, json, br#"{"detail":"Rejected by provider"}"#.to_vec()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum RemoveKey {
    BeforePreflight,
    AfterPreflight,
    Never,
}

/// The real port; the key goes away between its local checks and the send.
struct RemovesKeyAfterPreflight(Arc<dyn ImageGenerationPort>, ImageGenerationRuntime);

#[async_trait]
impl ImageGenerationPort for RemovesKeyAfterPreflight {
    async fn list_models(&self, signal: Option<&AbortSignal>) -> Result<Vec<ImageModelOption>, AbortError> {
        self.0.list_models(signal).await
    }

    async fn preflight(&self, request: ImageGenerationRequest) -> ImageGenerationPreflight {
        let checked = self.0.preflight(request).await;
        assert!(checked.is_ok());
        self.1.remove_key(ImageGenerationProviderId::Replicate).await.unwrap();
        checked
    }
}

/// ts: a queued Generate step accounts only authenticated dispatches: ${remove}
#[tokio::test]
async fn a_generate_step_accounts_only_authenticated_dispatches() {
    for remove in [RemoveKey::BeforePreflight, RemoveKey::AfterPreflight, RemoveKey::Never] {
        let env = Env::new();
        let transport = Arc::new(Rejecting::default());
        let runtime = ImageGenerationRuntime::new(ImageGenerationRuntimeDeps {
            credentials: Arc::new(MemoryCredentials::default()),
            settings: Arc::new(FileImageGenerationSettingsStore::new(env.root.path())),
            open_router_models: Arc::new(Vec::new),
            env: EnvSnapshot::from_pairs(std::iter::empty::<(&str, &str)>()),
            fetch: Arc::clone(&transport) as _,
            clock: Arc::new(SystemClock::new()),
            poll_interval_ms: None,
            catalog_fetch_timeout: None,
            catalog_fetch_cooldown: None,
            on_warning: Arc::new(|_| {}),
        });
        runtime.set_key(ImageGenerationProviderId::Replicate, "r8_local_fixture").await.unwrap();
        let port = create_image_generation_port(Arc::new(runtime.clone()), Arc::new(OpenRouterHost));
        let models = port.list_models(None).await.unwrap();
        let model = models.iter().find(|model| model.provider == "replicate").unwrap();
        let model = ImageModelRef::new(&model.provider, &model.model);
        let mut doc = single();
        doc.nodes[1] = WorkflowNode::new("g", AT, WorkflowNodeData::GenerateImage { model: Some(model), count: 1 });
        let port: Arc<dyn ImageGenerationPort> = match remove {
            RemoveKey::AfterPreflight => Arc::new(RemovesKeyAfterPreflight(port, runtime)),
            RemoveKey::BeforePreflight => {
                runtime.remove_key(ImageGenerationProviderId::Replicate).await.unwrap();
                port
            }
            RemoveKey::Never => port,
        };
        let unused = replying(|_, _| panic!("unexpected fixture port"));
        let mut run = env.start(&doc, unused, Options { port: Some(port), ..Options::default() });
        assert_eq!(run.ended().await, RunState::Failed, "{remove:?}");
        let attempt = env.attempt("run-1", "g");
        let sent = remove == RemoveKey::Never;
        assert_eq!(env.summary("run-1").requests_sent, u32::from(sent), "{remove:?}");
        assert_eq!(transport.0.load(Ordering::SeqCst), usize::from(sent), "{remove:?}");
        assert_eq!((attempt.may_have_been_billed, attempt.submitted_at.is_some()), (sent, sent), "{remove:?}");
        assert_eq!(code(&attempt), Some(if sent { "provider-error" } else { "unknown-model" }), "{remove:?}");
    }
}

/// ts: space that garbage collection can reclaim is collected before the storage check refuses
#[tokio::test]
async fn reclaimable_space_is_collected_before_the_storage_check_refuses() {
    let env = Env::new();
    // Usage counts unheld assets past their grace until a collection removes them.
    let collections = Arc::new(AtomicUsize::new(0));
    let (seen, collected) = (Arc::clone(&collections), Arc::clone(&collections));
    let usage = move || match seen.load(Ordering::SeqCst) {
        0 => StudioAssetUsage { assets: 10, bytes: 95 * MIB },
        _ => StudioAssetUsage { assets: 2, bytes: 10 * MIB },
    };
    let collect = move || {
        collected.fetch_add(1, Ordering::SeqCst);
        StudioAssetGcResult { deleted_assets: 8, freed_bytes: 85 * MIB }
    };
    let assets = HookedAssets { usage: Some(Box::new(usage)), collect: Some(Box::new(collect)), ..env.assets() };
    let options = Options {
        assets: Some(Arc::new(assets)),
        storage_limits: StorageLimits { max_assets: 1_000, max_total_bytes: 100 * MIB },
        ..Options::default()
    };
    let mut run = env.start(&single(), images(18), options);
    assert_eq!(run.ended().await, RunState::Succeeded);
    assert_eq!(collections.load(Ordering::SeqCst), 1);
    assert_eq!(run.count(), 1);
    assert_eq!(env.attempt("run-1", "g").state, AttemptState::Succeeded);
}

/// ts: a full or failing image store after a paid result is reported as a storage error, not bad output
#[tokio::test]
async fn a_failing_store_after_a_paid_result_is_a_storage_error() {
    type Fails = fn() -> StudioAssetStoreError;
    let env = Env::new();
    let full: Fails = || StudioAssetError::new(StudioAssetErrorCode::Quota, "Studio asset storage is full.").into();
    let broken: Fails = || io_error(rustix::io::Errno::IO).into();
    for (run_id, error, expected, copy) in [
        ("full", full, "storage-full", "may have been billed, but Aiden's image storage is full"),
        ("io", broken, "storage-failed", "may have been billed, but Aiden could not save it"),
    ] {
        let assets = HookedAssets { put_fails: Some(Box::new(error)), ..env.assets() };
        let options = Options { run_id, assets: Some(Arc::new(assets)), ..Options::default() };
        let mut run = env.start(&single(), images(18), options);
        assert_eq!(run.ended().await, RunState::Failed);
        let attempt = env.attempt(run_id, "g");
        assert_eq!(
            (code(&attempt), attempt.may_have_been_billed, attempt.cost_usd),
            (Some(expected), true, Some(0.039))
        );
        assert!(attempt.error_message.as_deref().unwrap().contains(copy), "{attempt:?}");
        // The storage failure is reported, not swallowed.
        assert_eq!(run.observer.issues(), [error().to_string()]);
    }
}

/// ts: a result that arrives after an executor fault gave up is not held by the ended run
#[tokio::test]
async fn a_result_after_an_executor_fault_is_not_held_by_the_ended_run() {
    let env = Env::new();
    let (late, arrives) = oneshot::channel();
    let arrives = Mutex::new(Some(arrives));
    let reply = a_after_b(
        || generated(32, 1),
        move |_| {
            let arrives = arrives.lock().unwrap().take().unwrap();
            async move { arrives.await.unwrap() }
        },
    );
    let assets = Arc::new(env.assets());
    let options = Options {
        ledger: env.cannot_record("a"),
        assets: Some(Arc::clone(&assets)),
        concurrency: 2.0,
        fault_wait: Some(Duration::from_millis(25)),
        ..Options::default()
    };
    let mut run = env.start(&siblings(&["a", "b"]), reply, options);
    assert_eq!(run.failure().await, "disk full");
    let before = assets.retained.lock().unwrap().len();
    late.send(generated(33, 1)).unwrap();
    until("the late result to be reported", || !run.observer.issues().is_empty()).await;
    // Nothing new is held for the terminated run.
    assert_eq!(assets.retained.lock().unwrap().len(), before);
    assert!(run.observer.issues()[0].contains("arrived after the run ended"));
    assert_eq!(env.attempt("run-1", "b").output, []);
}

/// ts: when recording a success fails, the images that attempt held are released
#[tokio::test]
async fn when_recording_a_success_fails_its_images_are_released() {
    let env = Env::new();
    let ledger = env.hook(|call| match call {
        LedgerCall::FinishAttempts(updates)
            if updates.iter().any(|update| update.state == StepState::Succeeded && update.node_id == "g") =>
        {
            disk_full()
        }
        _ => Ok(()),
    });
    let assets = Arc::new(env.assets());
    let options = Options { ledger, assets: Some(Arc::clone(&assets)), ..Options::default() };
    let mut run = env.start(&single(), images(34), options);
    assert_eq!(run.ended().await, RunState::Failed);
    let retained = assets.retained.lock().unwrap().clone();
    assert_eq!(retained.len(), 1);
    // The unrecorded image is no longer held.
    assert_eq!(env.holders_of(&retained[0]), Vec::<String>::new());
    let attempt = env.attempt("run-1", "g");
    assert_eq!((attempt.state, code(&attempt)), (AttemptState::Failed, Some("executor-fault")));
    assert_eq!(attempt.output, []);
}

/// ts: output the asset store rejects fails as output-invalid and is still marked billed
#[tokio::test]
async fn output_the_store_rejects_is_invalid_and_still_billed() {
    let env = Env::new();
    let reply = replying(|_, _| {
        let image = GeneratedImage { mime_type: "image/png".to_owned(), bytes: vec![1, 2, 3], width: 1, height: 1 };
        let usage: Option<Usage> = Some(fake_usage(0.02));
        Ok(GeneratedImages { images: vec![image], truncated: false, text: None, usage, response_id: None })
    });
    let mut run = env.start(&single(), reply, Options::default());
    assert_eq!(run.ended().await, RunState::Failed);
    let failed = env.attempt("run-1", "g");
    assert_eq!((failed.state, code(&failed)), (AttemptState::Failed, Some("output-invalid")));
    assert_eq!((failed.may_have_been_billed, failed.cost_usd), (true, Some(0.02)));
}

/// ts: a failed or faulting provider request is never retried by the executor
#[tokio::test]
async fn a_failed_request_is_never_retried() {
    let env = Env::new();
    // Plenty of request headroom: only the executor's own choice stops a second call.
    let reply = replying(|_, index| {
        assert_eq!(index, 0, "port broke its never-fails contract");
        Err(refusal(ImageGenerationFailureCode::ProviderError, "Upstream said no."))
    });
    let options = Options { request_limit: Some(4), ..Options::default() };
    let mut run = env.start(&siblings(&["a", "b"]), reply, options);
    assert_eq!(run.ended().await, RunState::Failed);
    // One call per Generate node, none repeated.
    assert_eq!(run.count(), 2);
    assert_eq!(env.summary("run-1").requests_sent, 2);
    let (a, b) = (env.attempt("run-1", "a"), env.attempt("run-1", "b"));
    assert_eq!((a.state, code(&a), a.may_have_been_billed), (AttemptState::Failed, Some("provider-error"), true));
    assert_eq!((b.state, b.may_have_been_billed), (AttemptState::Failed, true));
}

/// ts: the run is finished only once every attempt is terminal; otherwise it is terminated
#[tokio::test]
async fn the_run_is_finished_only_once_every_attempt_is_terminal() {
    let env = Env::new();
    let endings = Arc::new(Mutex::new(Vec::new()));
    let tracking = || {
        let endings = Arc::clone(&endings);
        HookedLedger::new(&env.ledger, move |call| {
            match call {
                LedgerCall::FinishRun => endings.lock().unwrap().push("finish_run"),
                LedgerCall::TerminateRun => endings.lock().unwrap().push("terminate_run"),
                _ => {}
            }
            Ok(())
        })
    };
    let options = Options { ledger: Some(Arc::new(tracking())), ..Options::default() };
    assert_eq!(env.start(&chain(), images(8), options).ended().await, RunState::Succeeded);
    assert_eq!(std::mem::take(&mut *endings.lock().unwrap()), ["finish_run"]);
    assert_eq!(env.summary("run-1").state, RunState::Succeeded);

    // A lost write leaves Output queued: finishing the run would hide a live attempt.
    let lossy = HookedLedger { loses: Some("o"), ..tracking() };
    let options = Options { run_id: "run-2", ledger: Some(Arc::new(lossy)), ..Options::default() };
    assert_eq!(env.start(&chain(), images(9), options).ended().await, RunState::Failed);
    assert_eq!(*endings.lock().unwrap(), ["terminate_run"]);
    let summary = env.summary("run-2");
    assert_eq!((summary.state, summary.end_reason.as_deref()), (RunState::Failed, Some("executor-fault")));
    let attempts = env.attempts("run-2");
    assert!(!attempts.values().any(|a| matches!(a.state, AttemptState::Queued | AttemptState::Running)));
    assert_eq!(attempts["g"].state, AttemptState::Succeeded);
}

/// ts: a cancel that lands just before the claim sends nothing and records a cancel, not a spent budget
#[tokio::test]
async fn a_cancel_just_before_the_claim_sends_nothing() {
    let env = Env::new();
    let controller = AbortController::new();
    let (ledger, stop) = (Arc::clone(&env.ledger), controller.clone());
    let racing = env.hook(move |call| {
        if let LedgerCall::Claim { run_id } = call {
            ledger.request_cancel(run_id)?;
            stop.abort_with(AbortReason::Message("user-cancel".to_owned()));
        }
        Ok(())
    });
    let mut run = env.start(&single(), images(10), Options { controller, ledger: racing, ..Options::default() });
    assert_eq!(run.ended().await, RunState::Cancelled);
    assert_eq!(run.count(), 0);
    let attempt = env.attempt("run-1", "g");
    assert_eq!((attempt.state, attempt.may_have_been_billed), (AttemptState::Cancelled, false));
    assert_eq!(code(&attempt), None);
    assert_eq!(env.summary("run-1").requests_sent, 0);
}

/// ts: a throwing port or asset store fails that attempt as executor-fault and keeps any reported cost
#[tokio::test]
async fn a_failing_port_or_store_fails_that_attempt_and_keeps_its_cost() {
    let env = Env::new();
    let reply = replying(|request, _| {
        assert_eq!(request.prompt, "prompt b", "port broke its never-fails contract");
        generated(11, 1)
    });
    let assets = HookedAssets { retain_fails: true, ..env.assets() };
    let options = Options { concurrency: 2.0, assets: Some(Arc::new(assets)), ..Options::default() };
    let mut run = env.start(&siblings(&["a", "b"]), reply, options);
    assert_eq!(run.ended().await, RunState::Failed);
    let (a, b) = (env.attempt("run-1", "a"), env.attempt("run-1", "b"));
    assert_eq!((a.state, code(&a)), (AttemptState::Failed, Some("executor-fault")));
    assert_eq!((a.may_have_been_billed, a.cost_status), (true, Some(AttemptCostStatus::Unavailable)));
    assert_eq!((b.state, code(&b)), (AttemptState::Failed, Some("executor-fault")));
    assert_eq!((b.cost_usd, b.cost_status), (Some(0.039), Some(AttemptCostStatus::Reported)));
    // An image the run could not hold is not published.
    assert_eq!(b.output, []);
}

/// ts: a ledger fault before the claim fails the step as executor-fault and sends nothing
#[tokio::test]
async fn a_ledger_fault_before_the_claim_sends_nothing() {
    let env = Env::new();
    let ledger = env.hook(|call| if matches!(call, LedgerCall::Claim { .. }) { disk_full() } else { Ok(()) });
    let mut run = env.start(&single(), images(12), Options { ledger, ..Options::default() });
    assert_eq!(run.ended().await, RunState::Failed);
    assert_eq!(run.count(), 0);
    let attempt = env.attempt("run-1", "g");
    assert_eq!((attempt.state, code(&attempt)), (AttemptState::Failed, Some("executor-fault")));
    assert!(!attempt.may_have_been_billed);
}

/// ts: an executor fault aborts in-flight provider requests and waits for them before ending the run
#[tokio::test]
async fn an_executor_fault_aborts_requests_and_waits_for_them() {
    let env = Env::new();
    let order = Arc::new(Mutex::new(Vec::new()));
    let (ended, aborted) = (Arc::clone(&order), Arc::clone(&order));
    // The ledger cannot record node a's result: a store failure inside the scheduler.
    let ledger = env.hook(move |call| match call {
        LedgerCall::FinishAttempts(updates) if updates.iter().any(|update| update.node_id == "a") => disk_full(),
        LedgerCall::TerminateRun => {
            ended.lock().unwrap().push("terminate_run");
            Ok(())
        }
        _ => Ok(()),
    });
    let reply = a_after_b(
        || generated(13, 1),
        move |signal| {
            let aborted = Arc::clone(&aborted);
            async move {
                let stopped = until_aborted(signal).await;
                aborted.lock().unwrap().push("request-aborted");
                stopped
            }
        },
    );
    let mut run = env.start(&siblings(&["a", "b"]), reply, Options { ledger, concurrency: 2.0, ..Options::default() });
    assert_eq!(run.failure().await, "disk full");
    // The user never cancelled.
    assert!(!run.controller.signal().aborted());
    assert!(run.calls.lock().unwrap().iter().all(|call| call.signal.aborted()));
    assert_eq!(*order.lock().unwrap(), ["request-aborted", "terminate_run"]);
    let summary = env.summary("run-1");
    assert_eq!((summary.state, summary.end_reason.as_deref()), (RunState::Failed, Some("executor-fault")));
    // The fault stopped this request, not the user: it is a failure that may have been billed, never
    // "cancelled".
    let b = env.attempt("run-1", "b");
    assert_eq!((b.state, code(&b), b.may_have_been_billed), (AttemptState::Failed, Some("executor-fault"), true));
    let attempts = env.attempts("run-1");
    assert!(!attempts.values().any(|a| matches!(a.state, AttemptState::Queued | AttemptState::Running)));
}

/// ts: an executor fault does not wait forever for a request that ignores the abort
#[tokio::test]
async fn an_executor_fault_does_not_wait_forever() {
    let env = Env::new();
    let reply = a_after_b(|| generated(31, 1), |_| std::future::pending());
    let options = Options {
        ledger: env.cannot_record("a"),
        concurrency: 2.0,
        fault_wait: Some(Duration::from_millis(25)),
        ..Options::default()
    };
    let mut run = env.start(&siblings(&["a", "b"]), reply, options);
    assert_eq!(run.failure().await, "disk full");
    let summary = env.summary("run-1");
    assert_eq!((summary.state, summary.end_reason.as_deref()), (RunState::Failed, Some("executor-fault")));
    let b = env.attempt("run-1", "b");
    assert_eq!((b.state, b.may_have_been_billed), (AttemptState::Failed, true));
    // An unresponsive provider cannot reserve the last four slots forever.
    let max_assets = env.assets.0.usage().unwrap().assets + 4;
    let options = Options {
        run_id: "after-fault",
        storage_limits: StorageLimits { max_assets, max_total_bytes: 1_000_000_000 },
        ..Options::default()
    };
    assert_eq!(env.start(&single(), images(33), options).ended().await, RunState::Succeeded);
}

/// ts: a failing terminateRun is reported without masking the original executor error
#[tokio::test]
async fn a_failing_terminate_run_is_reported_without_masking_the_error() {
    let env = Env::new();
    let ledger = env.hook(|call| match call {
        LedgerCall::FinishAttempts(updates) if updates.iter().any(|update| update.node_id == "g") => disk_full(),
        LedgerCall::TerminateRun => {
            Err(aiden_create_images::run_ledger::ImageRunLedgerError::Other("terminate failed too".to_owned()))
        }
        _ => Ok(()),
    });
    let mut run = env.start(&single(), images(14), Options { ledger, ..Options::default() });
    assert_eq!(run.failure().await, "disk full");
    assert_eq!(run.observer.issues(), ["terminate failed too"]);
}

/// ts: throwing change and request callbacks cannot fail a step or mislabel an unsent request
#[tokio::test]
async fn failing_listeners_cannot_fail_a_step() {
    let env = Env::new();
    let observer = Arc::new(Watcher { breaks: true, ..Watcher::default() });
    let mut run = env.start(&chain(), images(15), Options { observer, ..Options::default() });
    assert_eq!(run.ended().await, RunState::Succeeded);
    assert_eq!(run.count(), 1);
    let lifecycle = run.observer.lifecycle.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    assert_eq!(lifecycle, ["start", "end"]);
    let attempt = env.attempt("run-1", "g");
    assert_eq!((attempt.state, code(&attempt)), (AttemptState::Succeeded, None));
    assert_eq!(ids(&attempt.output).len(), 1);
}

/// ts: a run concurrency of zero still runs, one request at a time
#[tokio::test]
async fn a_concurrency_of_zero_still_runs_one_at_a_time() {
    let env = Env::new();
    // Requests running now, and the most that ever ran at once.
    let running = Arc::new(Mutex::new((0, 0)));
    let seen = Arc::clone(&running);
    let reply: Reply = Box::new(move |_, _| {
        let seen = Arc::clone(&seen);
        Box::pin(async move {
            {
                let mut seen = seen.lock().unwrap();
                seen.0 += 1;
                seen.1 = seen.1.max(seen.0);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            seen.lock().unwrap().0 -= 1;
            generated(16, 1)
        })
    });
    let options = Options { concurrency: 0.0, ..Options::default() };
    let mut run = env.start(&siblings(&["a", "b", "c", "d"]), reply, options);
    assert_eq!(run.ended().await, RunState::Succeeded);
    assert_eq!(run.count(), 4);
    assert_eq!(*running.lock().unwrap(), (0, 1));
}
