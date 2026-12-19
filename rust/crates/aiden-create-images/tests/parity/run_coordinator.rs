//! port-of: main/services/create-images/run-coordinator.test.ts

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_create_images::assets::ImageAssets;
use aiden_create_images::image_port::create_image_generation_port;
use aiden_create_images::ipc_types::{
    GetRunRequest, GraphIssue, PrepareRunRequest, PrepareRunResponse, StartRunError, StartRunResponse,
};
use aiden_create_images::run_coordinator::{
    CoordinatorWorkflows, DeleteWorkflowOutcome, ImageRunCoordinator, RunCoordinatorDependencies, StoredWorkflows,
};
use aiden_create_images::run_ledger::{ImageRunLedger, ImageRunLedgerOptions, LedgerResult, RunRecords as _};
use aiden_create_images::run_types::{
    AttemptSnapshot, AttemptState, ImageRunConsentPlan, RunCostEstimate, RunScope, RunSnapshot, RunState,
};
use aiden_create_images::scheduler_core::{BoxError, StepState};
use aiden_create_images::schema::{ImageModelRef, WorkflowDocV1, WorkflowNode, WorkflowNodeData};
use aiden_create_images::workflow_store::ImageWorkflowStore;
use aiden_image_generation::models::ImageModality;
use aiden_testkit::{FakeClock, TempRoot};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

use crate::support::{
    AT, Assets, FakeImageModels, FakeImageReply, Gate, HookedAssets, HookedLedger, Images, LedgerCall, OpenRouterHost,
    disk_full, edge, fake_catalog, fake_image_models, fake_replies, generate, generate_chains, image_input,
    image_model, open_workflows, output, prompt, run_holder, save_workflow, until,
};

const OWNER: &str = "1:document-a";
const OTHER: &str = "1:document-b";

/// What the coordinator's document deletes do first.
enum BeforeDelete {
    Wait(Gate),
    Fail,
}

/// The real store, with documents rewritten as they load (as a store that does not enforce the
/// schema's limits would) or deletes held or failing.
struct HookedWorkflows {
    stored: StoredWorkflows,
    concurrency: Option<u32>,
    before_delete: Option<BeforeDelete>,
}

#[async_trait]
impl CoordinatorWorkflows for HookedWorkflows {
    async fn get(&self, workflow_id: &str) -> Result<Option<WorkflowDocV1>, BoxError> {
        let mut doc = self.stored.get(workflow_id).await?;
        if let (Some(doc), Some(concurrency)) = (&mut doc, self.concurrency) {
            doc.settings.concurrency = concurrency;
        }
        Ok(doc)
    }

    async fn delete(&self, workflow_id: &str) -> Result<bool, BoxError> {
        match &self.before_delete {
            Some(BeforeDelete::Wait(gate)) => gate.pass().await,
            Some(BeforeDelete::Fail) => return Err("permission denied".into()),
            None => {}
        }
        self.stored.delete(workflow_id).await
    }

    async fn image_input_assets(&self) -> Result<BTreeMap<String, Vec<String>>, BoxError> {
        self.stored.image_input_assets().await
    }
}

type LedgerHook = Box<dyn Fn(&LedgerCall<'_>) -> LedgerResult<()> + Send + Sync>;
type ReleaseFails = Box<dyn Fn(&aiden_studio::StudioAssetHolder) -> bool + Send + Sync>;

struct Options {
    fake: Arc<FakeImageModels>,
    clock: Arc<dyn Clock>,
    throttle: Duration,
    max_requests_per_run: Option<usize>,
    retain_runs: Option<usize>,
    shutdown_settle: Option<Duration>,
    concurrency: Option<u32>,
    before_delete: Option<BeforeDelete>,
    /// Runs before each ledger call, e.g. to make one write fail.
    ledger: LedgerHook,
    release_fails: Option<ReleaseFails>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            fake: fake_image_models(),
            clock: Arc::new(SystemClock::new()),
            throttle: Duration::ZERO,
            max_requests_per_run: None,
            retain_runs: None,
            shutdown_settle: None,
            concurrency: None,
            before_delete: None,
            ledger: Box::new(|_| Ok(())),
            release_fails: None,
        }
    }
}

struct Env {
    workflows: Arc<ImageWorkflowStore>,
    fake: Arc<FakeImageModels>,
    coordinator: ImageRunCoordinator,
    snapshots: Arc<Mutex<Vec<RunSnapshot>>>,
    issues: Arc<Mutex<Vec<String>>>,
    ledger: Arc<ImageRunLedger>,
    assets: Assets,
    _root: TempRoot,
}

impl Env {
    fn new(options: Options) -> Self {
        let root = TempRoot::new();
        let assets = Assets::open(&root.path().join("assets"));
        let workflows = open_workflows(root.path(), &assets);
        let options_for_ledger = ImageRunLedgerOptions::new(root.path().join("create-images"));
        let ledger = Arc::new(ImageRunLedger::open(&options_for_ledger).unwrap());
        let (snapshots, issues) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let (published, reported) = (Arc::clone(&snapshots), Arc::clone(&issues));
        let held: Arc<dyn ImageAssets> =
            Arc::new(HookedAssets { release_all_fails: options.release_fails, ..HookedAssets::new(&assets) });
        let mut deps = RunCoordinatorDependencies {
            notify: Arc::new(move |snapshot| published.lock().unwrap().push(snapshot)),
            report_issue: Arc::new(move |message, _| reported.lock().unwrap().push(message.to_owned())),
            clock: options.clock,
            throttle: options.throttle,
            ..RunCoordinatorDependencies::new(
                Arc::new(HookedLedger::new(&ledger, options.ledger)),
                create_image_generation_port(Arc::clone(&options.fake) as _, Arc::new(OpenRouterHost)),
                held,
                Arc::new(HookedWorkflows {
                    stored: StoredWorkflows(Arc::clone(&workflows)),
                    concurrency: options.concurrency,
                    before_delete: options.before_delete,
                }),
            )
        };
        deps.max_requests_per_run = options.max_requests_per_run.unwrap_or(deps.max_requests_per_run);
        deps.retain_runs = options.retain_runs.unwrap_or(deps.retain_runs);
        deps.shutdown_settle = options.shutdown_settle.unwrap_or(deps.shutdown_settle);
        let coordinator = ImageRunCoordinator::new(deps);
        Self { workflows, fake: options.fake, coordinator, snapshots, issues, ledger, assets, _root: root }
    }

    fn plain() -> Self {
        Self::new(Options::default())
    }

    fn holding() -> Self {
        Self::new(holding())
    }

    async fn end(self) {
        self.fake.release();
        self.coordinator.when_idle().await;
        self.coordinator.shutdown("test-end").await;
    }

    fn chains(&self, count: usize) -> WorkflowDocV1 {
        save_workflow(&self.workflows, generate_chains(count))
    }

    async fn prepare(&self, doc: &WorkflowDocV1, scope: RunScope) -> PrepareRunResponse {
        let request = PrepareRunRequest { workflow_id: doc.id.clone(), revision: doc.revision, scope };
        self.coordinator.prepare(OWNER, &request).await.unwrap()
    }

    async fn approve(&self, doc: &WorkflowDocV1, scope: RunScope) -> ImageRunConsentPlan {
        match self.prepare(doc, scope).await {
            PrepareRunResponse::Plan(plan) => plan,
            PrepareRunResponse::Issues(issues) => panic!("{issues:?}"),
        }
    }

    async fn prepared(&self, doc: &WorkflowDocV1) -> ImageRunConsentPlan {
        self.approve(doc, RunScope::All).await
    }

    async fn issues_of(&self, doc: &WorkflowDocV1, scope: RunScope) -> Vec<GraphIssue> {
        match self.prepare(doc, scope).await {
            PrepareRunResponse::Issues(issues) => issues,
            PrepareRunResponse::Plan(plan) => panic!("{plan:?}"),
        }
    }

    async fn issue_codes(&self, doc: &WorkflowDocV1, scope: RunScope) -> Vec<String> {
        self.issues_of(doc, scope).await.into_iter().map(|issue| issue.code).collect()
    }

    async fn start(&self, plan: &ImageRunConsentPlan) -> StartRunResponse {
        self.coordinator.start(OWNER, &plan.consent_id).await.unwrap()
    }

    /// Approves and starts a run of everything.
    async fn run(&self, doc: &WorkflowDocV1) -> String {
        let plan = self.prepared(doc).await;
        self.start(&plan).await.unwrap()
    }

    /// Runs everything to its end.
    async fn finished(&self, doc: &WorkflowDocV1) -> String {
        let run_id = self.run(doc).await;
        self.coordinator.when_idle().await;
        run_id
    }

    fn find(&self, run_id: &str) -> Option<RunSnapshot> {
        self.coordinator.get_run(&GetRunRequest::Run { run_id: run_id.to_owned() }).unwrap()
    }

    fn snapshot(&self, run_id: &str) -> RunSnapshot {
        self.find(run_id).unwrap()
    }

    /// The image node g1 made in a run.
    fn made(&self, run_id: &str) -> String {
        node(&self.snapshot(run_id).attempts, "g1").output[0].asset_id.clone()
    }

    fn issues(&self) -> Vec<String> {
        self.issues.lock().unwrap().clone()
    }

    /// Resolves once exactly one request has reached the provider.
    async fn on_the_wire(&self) {
        let sent = || self.coordinator.in_flight_requests() == 1 && self.fake.count() == 1;
        until("the request to be on the wire", sent).await;
    }

    fn stopped(&self) -> bool {
        self.fake.calls()[0].options.signal.aborted()
    }
}

fn holding() -> Options {
    Options { fake: fake_replies(|_, _| FakeImageReply::hold()), ..Options::default() }
}

fn node<'a>(attempts: &'a [AttemptSnapshot], id: &str) -> &'a AttemptSnapshot {
    attempts.iter().find(|attempt| attempt.node_id == id).unwrap()
}

fn node_only(id: &str) -> RunScope {
    RunScope::NodeOnly { node_id: id.to_owned() }
}

fn from_node(id: &str) -> RunScope {
    RunScope::FromNode { node_id: id.to_owned() }
}

/// A prompt feeding each node in `ids`, each node's images the next one's references.
fn referencing_chain(ids: &'static [&'static str]) -> impl FnOnce(&mut WorkflowDocV1) {
    move |doc| {
        doc.nodes = std::iter::once(prompt("p", "A red bicycle")).chain(ids.iter().map(|id| generate(id))).collect();
        doc.edges = ids.iter().map(|id| edge("p", "text", id, "prompt")).collect();
        doc.edges.extend(ids.windows(2).map(|pair| edge(pair[0], "images", pair[1], "references")));
    }
}

/// ts: prepare sends nothing; start sends exactly the consented requests
#[tokio::test]
async fn prepare_sends_nothing_and_start_sends_the_consented_requests() {
    let env = Env::plain();
    let doc = env.chains(2);
    let plan = env.prepared(&doc).await;
    assert_eq!(env.fake.count(), 0);
    assert_eq!((plan.total_requests, plan.estimate), (2, RunCostEstimate::Unknown));
    assert_eq!(plan.expires_at - plan.created_at, 300_000);
    // The catalog name is provider-supplied, so the consent also names the exact model id.
    let label = "Google: Nano Banana 2 (Gemini 3.1 Flash Image) (google/gemini-3.1-flash-image)";
    let shown: Vec<_> = plan
        .requests
        .iter()
        .map(|request| (request.provider_label.as_str(), request.model_label.as_str(), request.reference_count))
        .collect();
    assert_eq!(shown, [("OpenRouter", label, 0), ("OpenRouter", label, 0)]);
    let run_id = env.start(&plan).await.unwrap();
    env.coordinator.when_idle().await;
    assert_eq!(env.fake.count(), 2);
    let run = env.snapshot(&run_id).run;
    assert_eq!((run.state, run.requests_sent, run.request_limit), (RunState::Succeeded, 2, 2));
    env.end().await;
}

/// ts: expired, foreign and replayed consents send nothing
#[tokio::test]
async fn expired_foreign_and_replayed_consents_send_nothing() {
    let clock = Arc::new(FakeClock::new(1_000_000));
    let env = Env::new(Options { clock: Arc::clone(&clock) as _, ..Options::default() });
    let doc = env.chains(1);
    let first = env.prepared(&doc).await;
    let foreign = env.coordinator.start(OTHER, &first.consent_id).await.unwrap();
    assert_eq!(foreign, Err(StartRunError::Expired));
    clock.advance(300_000);
    assert_eq!(env.start(&first).await, Err(StartRunError::Expired));
    let second = env.prepared(&doc).await;
    env.start(&second).await.unwrap();
    assert_eq!(env.start(&second).await, Err(StartRunError::Expired));
    env.coordinator.when_idle().await;
    assert_eq!(env.fake.count(), 1);
    env.end().await;
}

/// ts: an edit after consent, or a model that disappears, stops start without sending
#[tokio::test]
async fn an_edit_or_a_missing_model_stops_start_without_sending() {
    let env = Env::plain();
    let doc = env.chains(1);
    let plan = env.prepared(&doc).await;
    let edited = WorkflowDocV1 { title: "Edited".to_owned(), ..doc.clone() };
    assert!(env.workflows.save_document(&doc.id, doc.revision, &edited).unwrap().ok());
    assert_eq!(env.start(&plan).await, Err(StartRunError::Stale));
    let again = env.prepared(&env.workflows.get(&doc.id).unwrap().unwrap()).await;
    env.fake.remove_models();
    assert_eq!(env.start(&again).await, Err(StartRunError::ModelUnavailable));
    assert_eq!(env.fake.count(), 0);
    env.end().await;
}

/// ts: the owner cap holds: a fifth Generate node is refused before any consent exists
#[tokio::test]
async fn a_fifth_generate_node_is_refused() {
    let env = Env::plain();
    let doc = env.chains(5);
    assert_eq!(env.issue_codes(&doc, RunScope::All).await, ["request_cap"]);
    assert_eq!(env.fake.count(), 0);
    env.end().await;
}

/// ts: references wired into a text-only model are plan issues on that node, and no consent is issued
#[tokio::test]
async fn references_into_a_text_only_model_are_plan_issues() {
    let flux = image_model("openrouter", "flux", "FLUX", &[ImageModality::Text], None);
    let fake = fake_catalog(vec![flux], |_, _| FakeImageReply::Images(Images::default()));
    let env = Env::new(Options { fake, ..Options::default() });
    let image = env.assets.put_png(12, 40).asset_id;
    let doc = save_workflow(&env.workflows, |doc| {
        let model = Some(ImageModelRef::new("openrouter", "flux"));
        let data = WorkflowNodeData::GenerateImage { model, count: 1 };
        doc.nodes = vec![prompt("p", "A lighthouse"), image_input("i", &image), WorkflowNode::new("g", AT, data)];
        doc.edges = vec![edge("p", "text", "g", "prompt"), edge("i", "image", "g", "references")];
    });
    let issues = env.issues_of(&doc, RunScope::All).await;
    let shown: Vec<_> = issues.iter().map(|issue| (issue.code.as_str(), issue.node_id.as_deref())).collect();
    assert_eq!(shown, [("references_unsupported", Some("g"))]);
    assert_eq!(env.fake.count(), 0);
    env.end().await;
}

/// ts: at most four runs are active across all workflows; a fifth prepare or start is refused
#[tokio::test]
async fn at_most_four_runs_are_active() {
    let env = Env::holding();
    let docs: Vec<WorkflowDocV1> = (0..5).map(|_| env.chains(1)).collect();
    let mut plans = Vec::new();
    for doc in &docs {
        plans.push(env.prepared(doc).await);
    }
    for plan in &plans[..4] {
        env.start(plan).await.unwrap();
    }
    assert_eq!(env.start(&plans[4]).await, Err(StartRunError::TooManyRuns));
    assert_eq!(env.issue_codes(&docs[4], RunScope::All).await, ["too_many_runs"]);
    until("four requests", || env.fake.count() == 4).await;
    env.fake.release();
    env.coordinator.when_idle().await;
    assert_eq!(env.fake.count(), 4);
    env.prepared(&docs[4]).await;
    env.end().await;
}

/// ts: quit waits, within its budget, for in-flight requests to send their provider-side cancel
#[tokio::test]
async fn quit_waits_within_its_budget_for_provider_cancels() {
    let cancelling = |cancel_ms: u64, settle: u64| {
        let cancelled = Arc::new(AtomicUsize::new(0));
        let told = Arc::clone(&cancelled);
        let fake = fake_replies(move |_, _| {
            let told = Arc::clone(&told);
            let on_cancelled = Box::new(move || {
                told.fetch_add(1, Ordering::SeqCst);
            });
            FakeImageReply::Hold { cancel_ms: Some(cancel_ms), on_cancelled: Some(on_cancelled) }
        });
        let shutdown_settle = Some(Duration::from_millis(settle));
        (Env::new(Options { fake, shutdown_settle, ..Options::default() }), cancelled)
    };
    let (env, cancelled) = cancelling(20, 1_000);
    let run_id = env.run(&env.chains(1)).await;
    env.on_the_wire().await;
    assert_eq!(env.ledger.snapshot(&run_id).unwrap().unwrap().run.state, RunState::Running);
    env.coordinator.shutdown("app-quit").await;
    // The provider cancel went out before the ledger closed.
    assert_eq!(cancelled.load(Ordering::SeqCst), 1);
    env.end().await;

    // A provider slower than the budget does not hold quit open.
    let (late, slow) = cancelling(500, 20);
    late.run(&late.chains(1)).await;
    late.on_the_wire().await;
    let quit = tokio::time::timeout(Duration::from_millis(400), late.coordinator.shutdown("app-quit"));
    assert!(quit.await.is_ok(), "quit returned within its budget");
    assert_eq!(slow.load(Ordering::SeqCst), 0);
    late.end().await;
}

/// ts: a failed request is never retried without a fresh consent
#[tokio::test]
async fn a_failed_request_is_never_retried_without_a_fresh_consent() {
    let fake = fake_replies(|_, index| match index {
        0 => FakeImageReply::error("Upstream 500"),
        _ => FakeImageReply::images(1),
    });
    let env = Env::new(Options { fake, ..Options::default() });
    let doc = env.chains(1);
    let first = env.finished(&doc).await;
    assert_eq!(env.snapshot(&first).run.state, RunState::Failed);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(env.fake.count(), 1);
    let second = env.finished(&doc).await;
    assert_eq!(env.snapshot(&second).run.state, RunState::Succeeded);
    assert_eq!(env.fake.count(), 2);
    env.end().await;
}

/// ts: cancel stops a request on the wire and records it as may-have-been-billed
#[tokio::test]
async fn cancel_stops_a_request_on_the_wire() {
    let env = Env::holding();
    let doc = env.chains(1);
    let run_id = env.run(&doc).await;
    until("the request to be in flight", || env.coordinator.in_flight_requests() == 1).await;
    assert!(env.coordinator.has_active_run(&doc.id));
    assert!(env.coordinator.cancel(&run_id));
    env.coordinator.when_idle().await;
    let query = GetRunRequest::Workflow { workflow_id: doc.id.clone() };
    let snapshot = env.coordinator.get_run(&query).unwrap().unwrap();
    assert_eq!(snapshot.run.state, RunState::Cancelled);
    let attempt = node(&snapshot.attempts, "g1");
    assert_eq!(attempt.state, AttemptState::Cancelled);
    assert!(attempt.cancel_requested && attempt.may_have_been_billed);
    assert_eq!(env.coordinator.in_flight_requests(), 0);
    assert!(!env.coordinator.cancel(&run_id));
    env.end().await;
}

/// ts: a run that finishes inside one throttle window publishes at most three versioned snapshots
#[tokio::test]
async fn a_run_inside_one_throttle_window_publishes_at_most_three_snapshots() {
    // A window far longer than the run makes the bound independent of disk speed; the rule is the
    // same at 250 ms.
    let env = Env::new(Options { throttle: Duration::from_secs(60), ..Options::default() });
    let run_id = env.finished(&env.chains(4)).await;
    // Initial, one throttled update and the terminal snapshot, despite 9 nodes changing state.
    let snapshots = env.snapshots.lock().unwrap().clone();
    assert!((2..=3).contains(&snapshots.len()), "got {}", snapshots.len());
    assert!(snapshots.windows(2).all(|pair| pair[0].version < pair[1].version));
    let last = snapshots.last().unwrap();
    assert_eq!(last.run.state, RunState::Succeeded);
    assert_eq!(env.snapshot(&run_id).version, last.version);
    env.end().await;
}

/// ts: retry after a failure offers from-here and node-only, each with its own consent and exact request count
#[tokio::test]
async fn retry_after_a_failure_offers_from_here_and_node_only() {
    // Provider calls: 0 and 1 are run 1 (g1, g2); 2 is run 2's g1, which fails; the rest succeed.
    let fake = fake_replies(|_, index| match index {
        2 => FakeImageReply::error("Upstream 500"),
        _ => FakeImageReply::images(1),
    });
    let env = Env::new(Options { fake, ..Options::default() });
    // p → g1 → g2 (g1's images as references) → o2.
    let doc = save_workflow(&env.workflows, |doc| {
        referencing_chain(&["g1", "g2"])(doc);
        doc.nodes.push(output("o2"));
        doc.edges.push(edge("g2", "images", "o2", "images"));
    });
    let stale = || {
        let mut ids = env.coordinator.stale_node_ids(&doc).unwrap();
        ids.sort();
        ids
    };
    let nothing = Vec::<String>::new();
    env.finished(&doc).await;
    assert_eq!(env.fake.count(), 2);

    // Run 2 fails at g1. g2 and o2 are skipped and still hold run 1's images; nothing is out of date
    // yet.
    let failed = env.finished(&doc).await;
    assert_eq!(env.snapshot(&failed).run.state, RunState::Failed);
    assert_eq!(env.fake.count(), 3);
    assert_eq!(stale(), nothing);

    // Both retry choices are offered, each with a separate consent and its own exact count.
    // Preparing sends nothing.
    let from_here = env.approve(&doc, from_node("g1")).await;
    let only = env.approve(&doc, node_only("g1")).await;
    let asked = |plan: &ImageRunConsentPlan| {
        let nodes: Vec<String> = plan.requests.iter().map(|request| request.node_id.clone()).collect();
        (plan.total_requests, nodes)
    };
    assert_eq!(asked(&from_here), (2, vec!["g1".to_owned(), "g2".to_owned()]));
    assert_eq!(asked(&only), (1, vec!["g1".to_owned()]));
    assert_ne!(from_here.consent_id, only.consent_id);
    assert_eq!(env.fake.count(), 3);

    let nodes = |snapshot: &RunSnapshot| -> Vec<String> {
        snapshot.attempts.iter().map(|attempt| attempt.node_id.clone()).collect()
    };
    // Retry this node only: one request, and the downstream nodes keep their old images but are out
    // of date.
    let run_id = env.start(&only).await.unwrap();
    env.coordinator.when_idle().await;
    let only_run = env.snapshot(&run_id);
    assert_eq!((only_run.run.state, only_run.run.request_limit), (RunState::Succeeded, 1));
    assert_eq!(only_run.run.scope, node_only("g1"));
    assert_eq!(nodes(&only_run), ["p", "g1"]);
    assert_eq!(env.fake.count(), 4);
    assert_eq!(stale(), ["g2", "o2"]);
    assert_eq!(env.coordinator.latest_outputs(&doc.id).unwrap()["o2"].len(), 1);

    // Retry from here (a fresh consent): the node and everything after it run again, and nothing is
    // out of date.
    let run_id = env.start(&env.approve(&doc, from_node("g1")).await).await.unwrap();
    env.coordinator.when_idle().await;
    let here_run = env.snapshot(&run_id);
    assert_eq!((here_run.run.state, here_run.run.request_limit), (RunState::Succeeded, 2));
    assert_eq!(nodes(&here_run), ["p", "g1", "g2", "o2"]);
    assert_eq!(env.fake.count(), 6);
    assert_eq!(stale(), nothing);
    env.end().await;
}

/// ts: the request cap holds for every scope
#[tokio::test]
async fn the_request_cap_holds_for_every_scope() {
    let env = Env::plain();
    let doc = save_workflow(&env.workflows, referencing_chain(&["g1", "g2", "g3", "g4", "g5"]));
    for scope in [RunScope::All, from_node("g1")] {
        assert_eq!(env.issue_codes(&doc, scope).await, ["request_cap"]);
    }
    let single = env.approve(&doc, node_only("g1")).await;
    assert_eq!(single.total_requests, 1);
    assert_eq!(env.fake.count(), 0);
    let run_id = env.start(&single).await.unwrap();
    env.coordinator.when_idle().await;
    assert_eq!(env.snapshot(&run_id).run.request_limit, 1);
    assert_eq!(env.fake.count(), 1);
    env.end().await;
}

/// ts: run from here reuses the latest upstream output and asks for a run when there is none
#[tokio::test]
async fn run_from_here_reuses_the_latest_upstream_output() {
    let env = Env::plain();
    let doc = save_workflow(&env.workflows, referencing_chain(&["g1", "g2"]));
    let blocked = env.issues_of(&doc, from_node("g2")).await;
    let shown: Vec<_> = blocked.iter().map(|issue| (issue.code.as_str(), issue.node_id.as_deref())).collect();
    assert_eq!(shown, [("upstream_not_run", Some("g1"))]);
    env.finished(&doc).await;
    let scoped = env.approve(&doc, from_node("g2")).await;
    assert_eq!((scoped.total_requests, scoped.requests[0].reference_count), (1, 1));
    assert!(scoped.requests[0].reference_bytes > 0);
    env.start(&scoped).await.unwrap();
    env.coordinator.when_idle().await;
    assert_eq!(env.fake.count(), 3);
    assert_eq!(env.fake.calls()[2].references, 1);
    env.end().await;
}

/// ts: the owner request cap cannot be raised by configuration
#[tokio::test]
async fn the_request_cap_cannot_be_raised_by_configuration() {
    let env = Env::new(Options { max_requests_per_run: Some(9), ..Options::default() });
    assert_eq!(env.issue_codes(&env.chains(5), RunScope::All).await, ["request_cap"]);
    assert_eq!(env.fake.count(), 0);
    env.end().await;
}

/// ts: run concurrency is clamped to between one and four and defaults to two
#[tokio::test]
async fn run_concurrency_is_clamped_and_defaults_to_two() {
    for (label, concurrency, expected) in
        [("missing", None, 2), ("below range", Some(0), 1), ("above range", Some(9), 4)]
    {
        let env = Env::new(Options { concurrency, ..holding() });
        let run_id = env.run(&env.chains(4)).await;
        until(label, || env.coordinator.in_flight_requests() == expected).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!((env.coordinator.in_flight_requests(), env.fake.count()), (expected, expected), "{label}");
        env.coordinator.cancel(&run_id);
        env.coordinator.when_idle().await;
        env.end().await;
    }
}

/// ts: cancel aborts the request and records the cancel in one synchronous step; a ledger failure is reported, not thrown
#[tokio::test]
async fn cancel_aborts_and_records_in_one_step() {
    let env = Env::holding();
    let run_id = env.run(&env.chains(1)).await;
    env.on_the_wire().await;
    assert!(!env.stopped());
    assert!(env.coordinator.cancel(&run_id));
    // No await since cancel(): both halves of the stop are already visible.
    assert!(env.stopped());
    let record = env.ledger.snapshot(&run_id).unwrap().unwrap();
    assert!(node(&record.attempts, "g1").cancel_requested);
    env.coordinator.when_idle().await;
    env.end().await;

    let ledger: LedgerHook =
        Box::new(|call| if matches!(call, LedgerCall::RequestCancel) { disk_full() } else { Ok(()) });
    let broken = Env::new(Options { ledger, ..holding() });
    let run_id = broken.run(&broken.chains(1)).await;
    broken.on_the_wire().await;
    // The stop still lands, is reported rather than returned, and the caller is told the run was
    // stopped.
    assert!(broken.coordinator.cancel(&run_id));
    assert!(broken.stopped());
    assert_eq!(broken.issues().len(), 1);
    broken.coordinator.when_idle().await;
    broken.end().await;
}

/// ts: only one run is active per workflow: concurrent starts, and a prepare during a run
#[tokio::test]
async fn only_one_run_is_active_per_workflow() {
    let env = Env::holding();
    let doc = env.chains(1);
    let (first, second) = (env.prepared(&doc).await, env.prepared(&doc).await);
    let (left, right) = tokio::join!(env.start(&first), env.start(&second));
    let run_id = match (left, right) {
        (Ok(run_id), Err(StartRunError::Stale)) | (Err(StartRunError::Stale), Ok(run_id)) => run_id,
        other => panic!("{other:?}"),
    };
    env.on_the_wire().await;
    assert_eq!(env.fake.count(), 1);
    assert_eq!(env.issue_codes(&doc, RunScope::All).await, ["run_in_progress"]);
    env.coordinator.cancel(&run_id);
    env.coordinator.when_idle().await;
    assert!(!env.coordinator.has_active_run(&doc.id));
    env.prepared(&doc).await;
    env.end().await;
}

/// ts: in-flight requests count only requests on the wire, not consents or queued steps
#[tokio::test]
async fn in_flight_requests_count_only_requests_on_the_wire() {
    let env = Env::new(Options { concurrency: Some(1), ..holding() });
    let plan = env.prepared(&env.chains(2)).await;
    assert_eq!(env.coordinator.in_flight_requests(), 0);
    let run_id = env.start(&plan).await.unwrap();
    until("the first request", || env.coordinator.in_flight_requests() == 1).await;
    // The second Generate step is queued, not sent.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(env.coordinator.in_flight_requests(), 1);
    env.coordinator.cancel(&run_id);
    env.coordinator.when_idle().await;
    assert_eq!(env.coordinator.in_flight_requests(), 0);
    env.end().await;
}

/// ts: deleting a workflow is refused while a run is active, then removes its history and releases its holds
#[tokio::test]
async fn deleting_a_workflow_is_refused_while_a_run_is_active() {
    let fake = fake_replies(|_, index| if index == 0 { FakeImageReply::hold() } else { FakeImageReply::images(1) });
    let env = Env::new(Options { fake, ..Options::default() });
    let doc = env.chains(1);
    let run_id = env.run(&doc).await;
    env.on_the_wire().await;
    assert_eq!(env.coordinator.delete_workflow(&doc.id).await.unwrap(), DeleteWorkflowOutcome::Busy);
    assert!(env.workflows.get(&doc.id).unwrap().is_some());
    env.coordinator.cancel(&run_id);
    env.coordinator.when_idle().await;

    // A finished run's output is held by its run; deleting the workflow drops the run and the hold.
    let second = env.finished(&doc).await;
    let image = env.made(&second);
    assert_eq!(env.assets.0.holders(&image).unwrap(), [run_holder(&second)]);
    assert_eq!(env.coordinator.delete_workflow(&doc.id).await.unwrap(), DeleteWorkflowOutcome::Deleted);
    assert_eq!(env.workflows.get(&doc.id).unwrap(), None);
    assert_eq!(env.find(&second), None);
    assert_eq!(env.assets.0.holders(&image).unwrap(), []);
    assert_eq!(env.coordinator.delete_workflow(&doc.id).await.unwrap(), DeleteWorkflowOutcome::NotFound);
    env.end().await;
}

/// Starts a delete and waits until its document delete is held.
async fn deleting(env: &Env, doc: &WorkflowDocV1, gate: &Gate) -> tokio::task::JoinHandle<DeleteWorkflowOutcome> {
    let (coordinator, id) = (env.coordinator.clone(), doc.id.clone());
    let deleting = tokio::spawn(async move { coordinator.delete_workflow(&id).await.unwrap() });
    gate.reached().await;
    deleting
}

fn held_delete(gate: &Gate) -> Options {
    Options { before_delete: Some(BeforeDelete::Wait(gate.clone())), ..Options::default() }
}

/// ts: a start is refused while its workflow is being deleted
#[tokio::test]
async fn a_start_is_refused_while_its_workflow_is_being_deleted() {
    let gate = Gate::default();
    let env = Env::new(held_delete(&gate));
    let doc = env.chains(1);
    let plan = env.prepared(&doc).await;
    let deleting = deleting(&env, &doc, &gate).await;
    // The document still exists while the delete is in flight, yet no run may begin on it.
    assert!(env.workflows.get(&doc.id).unwrap().is_some());
    assert_eq!(env.start(&plan).await, Err(StartRunError::Stale));
    gate.open();
    assert_eq!(deleting.await.unwrap(), DeleteWorkflowOutcome::Deleted);
    assert_eq!(env.fake.count(), 0);
    env.end().await;
}

/// ts: finishing a run releases the holds of the runs retention drops
#[tokio::test]
async fn finishing_a_run_releases_the_holds_retention_drops() {
    let env = Env::new(Options { retain_runs: Some(1), ..Options::default() });
    let doc = env.chains(1);
    let first = env.finished(&doc).await;
    let image = env.made(&first);
    assert_eq!(env.assets.0.holders(&image).unwrap().len(), 1);
    env.finished(&doc).await;
    // The newest run keeps the node's latest output; the first run is no longer needed by anything.
    assert_eq!(env.find(&first), None);
    assert_eq!(env.assets.0.holders(&image).unwrap(), []);
    env.end().await;
}

/// ts: image counts are the distinct union of generated images and Image Input assets
#[tokio::test]
async fn image_counts_are_the_distinct_union() {
    let env = Env::plain();
    // The fake's first image is png_bytes(16, 16, 10); importing the same bytes yields the same asset.
    let (shared, imported) = (env.assets.put_png(16, 10).asset_id, env.assets.put_png(16, 77).asset_id);
    let doc = save_workflow(&env.workflows, |doc| {
        doc.nodes = vec![
            prompt("p", "A red bicycle"),
            image_input("in1", &shared),
            image_input("in2", &imported),
            generate("g"),
            output("o"),
        ];
        doc.edges = vec![
            edge("p", "text", "g", "prompt"),
            edge("in1", "image", "g", "references"),
            edge("in2", "image", "g", "references"),
            edge("g", "images", "o", "images"),
        ];
    });
    let two = BTreeMap::from([(doc.id.clone(), 2)]);
    assert_eq!(env.coordinator.image_counts().await.unwrap(), two);
    env.finished(&doc).await;
    // Two Image Inputs plus one generated image, but the generated image is the same bytes as the
    // first input.
    let made: Vec<String> =
        env.coordinator.latest_outputs(&doc.id).unwrap()["g"].iter().map(|image| image.asset_id.clone()).collect();
    assert_eq!(made, [shared]);
    // A workflow without images has no count.
    save_workflow(&env.workflows, |_| {});
    assert_eq!(env.coordinator.image_counts().await.unwrap(), two);
    env.end().await;
}

/// ts: a ledger failure inside a run is reported, ends the run as failed and never rejects whenIdle
#[tokio::test]
async fn a_ledger_failure_inside_a_run_is_reported() {
    let ledger: LedgerHook = Box::new(|call| match call {
        LedgerCall::FinishAttempts(updates) if updates.iter().any(|u| u.state == StepState::Succeeded) => disk_full(),
        _ => Ok(()),
    });
    let env = Env::new(Options { ledger, ..Options::default() });
    let doc = env.chains(1);
    let run_id = env.finished(&doc).await;
    assert_eq!(env.snapshot(&run_id).run.state, RunState::Failed);
    assert!(env.issues().iter().any(|message| message.contains(&run_id)), "{:?}", env.issues());
    assert!(!env.coordinator.has_active_run(&doc.id));
    env.end().await;
}

/// ts: shutdown ends active runs, closes the ledger even if recording fails, and refuses new work
#[tokio::test]
async fn shutdown_ends_runs_closes_the_ledger_and_refuses_new_work() {
    let ledger: LedgerHook =
        Box::new(|call| if matches!(call, LedgerCall::TerminateRun) { disk_full() } else { Ok(()) });
    let env = Env::new(Options { ledger, ..holding() });
    let doc = env.chains(1);
    let run_id = env.run(&doc).await;
    env.on_the_wire().await;
    env.coordinator.shutdown("app-quit").await;
    assert!(env.stopped());
    assert!(!env.issues().is_empty());
    assert!(env.ledger.snapshot(&run_id).unwrap_err().is_closed());
    let request = PrepareRunRequest { workflow_id: doc.id.clone(), revision: doc.revision, scope: RunScope::All };
    let refused = env.coordinator.prepare(OWNER, &request).await.unwrap_err();
    assert!(refused.to_string().contains("shutting down"), "{refused}");
    assert!(!env.coordinator.cancel(&run_id));
    env.end().await;
}

/// ts: a snapshot failure on the first publish cannot strand the workflow as busy
#[tokio::test]
async fn a_snapshot_failure_on_the_first_publish_cannot_strand_the_workflow() {
    let failed = AtomicBool::new(false);
    let ledger: LedgerHook = Box::new(move |call| {
        if matches!(call, LedgerCall::Snapshot) && !failed.swap(true, Ordering::SeqCst) { disk_full() } else { Ok(()) }
    });
    let env = Env::new(Options { ledger, ..Options::default() });
    let doc = env.chains(1);
    let run_id = env.finished(&doc).await;
    assert_eq!(env.snapshot(&run_id).run.state, RunState::Succeeded);
    assert!(!env.coordinator.has_active_run(&doc.id));
    assert_eq!(env.fake.count(), 1);
    assert_eq!(env.issues().len(), 1);
    env.end().await;
}

/// ts: a crash while quitting is not reported as an internal error
#[tokio::test]
async fn a_crash_while_quitting_is_not_reported() {
    let (broken, saw) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (breaks, sees) = (Arc::clone(&broken), Arc::clone(&saw));
    let ledger: LedgerHook = Box::new(move |call| {
        if !matches!(call, LedgerCall::Snapshot) || !breaks.load(Ordering::SeqCst) {
            return Ok(());
        }
        sees.store(true, Ordering::SeqCst);
        disk_full()
    });
    let env = Env::new(Options { ledger, ..holding() });
    env.run(&env.chains(1)).await;
    env.on_the_wire().await;
    broken.store(true, Ordering::SeqCst);
    env.coordinator.shutdown("app-quit").await;
    until("the aborted run to wind down", || saw.load(Ordering::SeqCst)).await;
    env.coordinator.when_idle().await;
    assert_eq!(env.issues(), Vec::<String>::new());
    env.end().await;
}

/// ts: deleting runs first: a ledger failure leaves the workflow and its holds intact
#[tokio::test]
async fn a_ledger_failure_leaves_the_workflow_and_its_holds_intact() {
    let fails = Arc::new(AtomicBool::new(true));
    let failing = Arc::clone(&fails);
    let ledger: LedgerHook = Box::new(move |call| {
        if matches!(call, LedgerCall::DeleteWorkflowRuns) && failing.load(Ordering::SeqCst) {
            disk_full()
        } else {
            Ok(())
        }
    });
    let env = Env::new(Options { ledger, ..Options::default() });
    let doc = env.chains(1);
    let run_id = env.finished(&doc).await;
    let image = env.made(&run_id);
    assert_eq!(env.coordinator.delete_workflow(&doc.id).await.unwrap_err().to_string(), "disk full");
    assert!(env.workflows.get(&doc.id).unwrap().is_some());
    assert!(env.find(&run_id).is_some());
    assert_eq!(env.assets.0.holders(&image).unwrap(), [run_holder(&run_id)]);
    fails.store(false, Ordering::SeqCst);
    assert_eq!(env.coordinator.delete_workflow(&doc.id).await.unwrap(), DeleteWorkflowOutcome::Deleted);
    assert_eq!(env.assets.0.holders(&image).unwrap(), []);
    env.end().await;
}

/// ts: a release that throws is reported and the remaining runs are still released
#[tokio::test]
async fn a_failing_release_is_reported_and_the_rest_are_released() {
    let stuck = Arc::new(Mutex::new(String::new()));
    let fails = Arc::clone(&stuck);
    let release_fails: ReleaseFails = Box::new(move |holder| holder.id == *fails.lock().unwrap());
    let env = Env::new(Options { release_fails: Some(release_fails), ..Options::default() });
    let doc = env.chains(1);
    let mut runs = Vec::new();
    for _ in 0..3 {
        let run_id = env.finished(&doc).await;
        let image = env.made(&run_id);
        assert_eq!(env.assets.0.holders(&image).unwrap(), [run_holder(&run_id)]);
        runs.push((run_id, image));
    }
    *stuck.lock().unwrap() = runs[1].0.clone();
    assert_eq!(env.coordinator.delete_workflow(&doc.id).await.unwrap(), DeleteWorkflowOutcome::Deleted);
    // Exactly the failing release is reported, and only it is left holding.
    let issues = env.issues();
    assert!(matches!(issues.as_slice(), [one] if one.contains(&runs[1].0)), "{issues:?}");
    let held: Vec<_> = runs.iter().map(|(_, image)| env.assets.0.holders(image).unwrap()).collect();
    assert_eq!(held, [vec![], vec![run_holder(&runs[1].0)], vec![]]);
    assert_eq!(env.workflows.get(&doc.id).unwrap(), None);
    env.end().await;
}

/// ts: a document delete that fails after the runs are gone is reported and leaves no stranded holds
#[tokio::test]
async fn a_failing_document_delete_is_reported_and_strands_no_holds() {
    let env = Env::new(Options { before_delete: Some(BeforeDelete::Fail), ..Options::default() });
    let doc = env.chains(1);
    let run_id = env.finished(&doc).await;
    let image = env.made(&run_id);
    assert_eq!(env.coordinator.delete_workflow(&doc.id).await.unwrap_err().to_string(), "permission denied");
    assert_eq!(env.issues().len(), 1);
    assert!(env.workflows.get(&doc.id).unwrap().is_some());
    assert_eq!(env.find(&run_id), None);
    assert_eq!(env.assets.0.holders(&image).unwrap(), []);
    assert!(!env.coordinator.has_active_run(&doc.id));
    env.end().await;
}

/// ts: preparing while the workflow is being deleted says so
#[tokio::test]
async fn preparing_while_the_workflow_is_being_deleted_says_so() {
    let gate = Gate::default();
    let env = Env::new(held_delete(&gate));
    let doc = env.chains(1);
    let deleting = deleting(&env, &doc, &gate).await;
    assert_eq!(env.issue_codes(&doc, RunScope::All).await, ["workflow_deleting"]);
    assert_eq!(env.coordinator.delete_workflow(&doc.id).await.unwrap(), DeleteWorkflowOutcome::Busy);
    gate.open();
    assert_eq!(deleting.await.unwrap(), DeleteWorkflowOutcome::Deleted);
    env.end().await;
}
