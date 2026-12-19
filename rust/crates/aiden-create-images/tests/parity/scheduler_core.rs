//! port-of: main/services/create-images/scheduler-core.test.ts

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_create_images::run_types::{ImageMediaType, OutputRef, RunScope, RunState};
use aiden_create_images::scheduler_core::{
    BoxError, NodeValue, PlanContext, PlanIssue, PlanModelCapability, PlannedStep, RunPlan, RunPlanHooks, StepInputs,
    StepOutcome, StepState, StepTransition, plan_digest, plan_run, run_plan, stale_node_ids, summarize_run_state,
};
use aiden_create_images::schema::{ImageModelRef, WorkflowDocV1, WorkflowNode, WorkflowNodeData};
use aiden_image_generation::abort::{AbortController, AbortReason, AbortSignal};
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use pretty_assertions::assert_eq;

use crate::support::{AT, doc, edge, generate, image_input, nano_banana, out, output};

fn prompt(id: &str) -> WorkflowNode {
    crate::support::prompt(id, &format!("prompt {id}"))
}

fn input(id: &str, seed: &str) -> WorkflowNode {
    image_input(id, &seed.repeat(64))
}

/// p1 → g1 → o1, image i → g1 refs, p2 → g2, g1 → g2 refs, g2 → o2
fn graph() -> WorkflowDocV1 {
    doc(
        vec![prompt("p1"), input("i", "a"), generate("g1"), output("o1"), prompt("p2"), generate("g2"), output("o2")],
        vec![
            edge("p1", "text", "g1", "prompt"),
            edge("i", "image", "g1", "references"),
            edge("g1", "images", "o1", "images"),
            edge("p2", "text", "g2", "prompt"),
            edge("g1", "images", "g2", "references"),
            edge("g2", "images", "o2", "images"),
        ],
    )
}

/// `context(overrides)`.
struct Context {
    prior: BTreeMap<String, Vec<OutputRef>>,
    asset: fn(&str) -> Option<OutputRef>,
    max_requests: usize,
    model: fn(&str, &str) -> Option<PlanModelCapability>,
    asset_bytes: fn(&str) -> Option<u64>,
}

fn stored(asset_id: &str, side: u32) -> OutputRef {
    OutputRef { asset_id: asset_id.to_owned(), width: side, height: side, media_type: ImageMediaType::Png }
}

impl Default for Context {
    fn default() -> Self {
        Self {
            prior: BTreeMap::new(),
            asset: |id| Some(stored(id, 8)),
            max_requests: 4,
            model: |_, _| None,
            asset_bytes: |_| None,
        }
    }
}

impl Context {
    fn prior(node: &str, seed: &str) -> Self {
        Self { prior: BTreeMap::from([(node.to_owned(), vec![out(seed)])]), ..Self::default() }
    }

    fn plan(&self, doc: &WorkflowDocV1, scope: &RunScope) -> Result<RunPlan, Vec<PlanIssue>> {
        plan_run(
            doc,
            scope,
            &PlanContext {
                prior_outputs: &self.prior,
                asset: &self.asset,
                max_requests: self.max_requests,
                model: &self.model,
                asset_bytes: &self.asset_bytes,
            },
        )
    }

    fn plan_all(&self, doc: &WorkflowDocV1) -> Result<RunPlan, Vec<PlanIssue>> {
        self.plan(doc, &RunScope::All)
    }
}

fn all(doc: &WorkflowDocV1) -> RunPlan {
    Context::default().plan_all(doc).unwrap()
}

fn from_node(id: &str) -> RunScope {
    RunScope::FromNode { node_id: id.to_owned() }
}

fn node_only(id: &str) -> RunScope {
    RunScope::NodeOnly { node_id: id.to_owned() }
}

fn step_ids(plan: &RunPlan) -> Vec<&str> {
    plan.steps.iter().map(|step| step.node_id.as_str()).collect()
}

#[track_caller]
fn codes(planned: Result<RunPlan, Vec<PlanIssue>>) -> Vec<(String, Option<String>)> {
    planned.unwrap_err().into_iter().map(|issue| (issue.code, issue.node_id)).collect()
}

fn at_node(code: &str, node: &str) -> (String, Option<String>) {
    (code.to_owned(), Some(node.to_owned()))
}

/// ts: a run-all plan lists one request per Generate node with its references
#[test]
fn a_run_all_plan_lists_one_request_per_generate_node_with_its_references() {
    let plan = all(&graph());
    assert_eq!(step_ids(&plan), ["p1", "i", "g1", "o1", "p2", "g2", "o2"]);
    let model = nano_banana();
    let requests: Vec<_> = plan
        .requests
        .iter()
        .map(|r| (r.node_id.as_str(), &r.provider, &r.model, r.reference_count, r.pending_reference_count))
        .collect();
    // g2's reference comes from g1 in this same run, which can return up to four images.
    assert_eq!(requests, [("g1", &model.provider, &model.id, 1, 0), ("g2", &model.provider, &model.id, 4, 4)]);
    assert_eq!(plan.requests[0].known_references, [out("a")]);
}

/// ts: run from here runs the node and its descendants and seeds upstream Generate output
#[test]
fn run_from_here_runs_the_node_and_its_descendants_and_seeds_upstream_generate_output() {
    assert_eq!(codes(Context::default().plan(&graph(), &from_node("g2"))), [at_node("upstream_not_run", "g1")]);

    let seeded = Context::prior("g1", "b").plan(&graph(), &from_node("g2")).unwrap();
    assert_eq!(step_ids(&seeded), ["p2", "g2", "o2"]);
    let requests: Vec<_> =
        seeded.requests.iter().map(|r| (r.node_id.as_str(), r.reference_count, r.pending_reference_count)).collect();
    assert_eq!(requests, [("g2", 1, 0)]);
    assert_eq!(seeded.seeded["g1"], NodeValue::Images(vec![out("b")]));
}

/// ts: node-only plans run one Generate node, and the cap counts each scope's own requests
#[test]
fn node_only_plans_run_one_generate_node_and_the_cap_counts_each_scope_s_own_requests() {
    let (graph, context) = (graph(), Context::default());
    assert_eq!(codes(context.plan(&graph, &node_only("g2"))), [at_node("upstream_not_run", "g1")]);

    // Free upstream nodes are recomputed; nothing after g1 is planned.
    let first = context.plan(&graph, &node_only("g1")).unwrap();
    assert_eq!(step_ids(&first), ["p1", "i", "g1"]);
    assert_eq!(first.requests.iter().map(|request| request.node_id.as_str()).collect::<Vec<_>>(), ["g1"]);

    let alone = Context::prior("g1", "b").plan(&graph, &node_only("g2")).unwrap();
    assert_eq!(step_ids(&alone), ["p2", "g2"]);
    assert_eq!(alone.seeded["g1"], NodeValue::Images(vec![out("b")]));
    // The same node run from here also carries its Output node.
    let from_here = Context::prior("g1", "b").plan(&graph, &from_node("g2")).unwrap();
    assert_eq!(step_ids(&from_here), ["p2", "g2", "o2"]);

    assert_eq!(codes(context.plan(&graph, &node_only("o1"))), [at_node("node_only_requires_generate", "o1")]);
    assert_eq!(codes(context.plan(&graph, &node_only("gone")))[0].0, "unknown_scope");

    // Five Generate nodes in a chain: from the first that is 5 requests, on its own it is 1.
    let ids = ["a", "b", "c", "d", "e"];
    let mut nodes = vec![prompt("p")];
    nodes.extend(ids.map(generate));
    let mut edges: Vec<_> = ids.map(|id| edge("p", "text", id, "prompt")).into();
    edges.extend(ids.windows(2).map(|pair| edge(pair[0], "images", pair[1], "references")));
    let chain = doc(nodes, edges);
    let capped = codes(context.plan(&chain, &from_node("a")));
    assert_eq!(capped.iter().map(|issue| issue.0.as_str()).collect::<Vec<_>>(), ["request_cap"]);
    assert_eq!(context.plan(&chain, &node_only("a")).unwrap().requests.len(), 1);
    assert_eq!(Context::prior("b", "b").plan(&chain, &from_node("c")).unwrap().requests.len(), 3);
}

fn two_references() -> WorkflowDocV1 {
    doc(
        vec![prompt("p"), input("i", "a"), input("j", "b"), generate("g")],
        vec![
            edge("p", "text", "g", "prompt"),
            edge("i", "image", "g", "references"),
            edge("j", "image", "g", "references"),
        ],
    )
}

/// ts: references a model cannot take are plan issues on that node, before any consent
#[test]
fn references_a_model_cannot_take_are_plan_issues_on_that_node_before_any_consent() {
    let text_only = Context {
        model: |_, _| Some(PlanModelCapability { accepts_references: false, max_references: None }),
        ..Context::default()
    };
    assert_eq!(codes(text_only.plan(&graph(), &node_only("g1"))), [at_node("references_unsupported", "g1")]);
    // Without references a text-only model is fine.
    let plain = doc(vec![prompt("p"), generate("g")], vec![edge("p", "text", "g", "prompt")]);
    assert!(text_only.plan_all(&plain).is_ok());

    // A single-image editor takes one reference, not two.
    let single = Context {
        model: |_, _| Some(PlanModelCapability { accepts_references: true, max_references: Some(1) }),
        ..Context::default()
    };
    let one = doc(
        vec![prompt("p"), input("i", "a"), generate("g")],
        vec![edge("p", "text", "g", "prompt"), edge("i", "image", "g", "references")],
    );
    assert!(single.plan_all(&one).is_ok());
    let issues = single.plan_all(&two_references()).unwrap_err();
    assert_eq!(issues.len(), 1);
    assert_eq!((issues[0].code.as_str(), issues[0].node_id.as_deref()), ("too_many_references", Some("g")));
    assert_eq!(
        issues[0].message,
        "This step could receive up to 2 reference images. This model accepts at most 1 reference image."
    );
}

/// ts: an upstream Generate in the same run counts as its worst case of four references
#[test]
fn an_upstream_generate_in_the_same_run_counts_as_its_worst_case_of_four_references() {
    // first can return four images; with the Image Input, second could receive five.
    let mut first = generate("first");
    first.title = Some("Sketch".to_owned());
    let workflow = doc(
        vec![prompt("p"), first, input("i", "a"), generate("second")],
        vec![
            edge("p", "text", "first", "prompt"),
            edge("p", "text", "second", "prompt"),
            edge("first", "images", "second", "references"),
            edge("i", "image", "second", "references"),
        ],
    );
    let issues = Context::default().plan_all(&workflow).unwrap_err();
    assert_eq!(issues.len(), 1);
    assert_eq!((issues[0].code.as_str(), issues[0].node_id.as_deref()), ("too_many_references", Some("second")));
    assert_eq!(
        issues[0].message,
        "This step could receive up to 5 reference images. “Sketch” can return up to 4 images. Aiden sends at most 4 reference images per request."
    );
    // Once first has run, its real output is known and seeded instead.
    let seeded = Context::prior("first", "b").plan(&workflow, &node_only("second")).unwrap();
    assert_eq!(seeded.requests.iter().map(|request| request.reference_count).collect::<Vec<_>>(), [2]);
}

/// ts: known references past 8 MiB or 40 megapixels in all are plan issues
#[test]
fn known_references_past_8_mib_or_40_megapixels_in_all_are_plan_issues() {
    let two = two_references();
    let heavy = Context { asset_bytes: |_| Some(5 * 1024 * 1024), ..Context::default() };
    assert_eq!(codes(heavy.plan_all(&two)), [at_node("reference_bytes", "g")]);
    let huge = Context { asset: |id| Some(stored(id, 5_000)), ..Context::default() };
    assert_eq!(codes(huge.plan_all(&two)), [at_node("reference_pixels", "g")]);
    let exact = Context { asset_bytes: |_| Some(4 * 1024 * 1024), ..Context::default() };
    assert!(exact.plan_all(&two).is_ok(), "exactly 8 MiB is allowed");
}

/// ts: staleNodeIds marks outputs older than a newer upstream Generate result and ignores local nodes
#[test]
fn stale_node_ids_marks_outputs_older_than_a_newer_upstream_generate_result_and_ignores_local_nodes() {
    // Attempt row ids from one run-all, in plan order.
    let all = [("p1", 1), ("i", 2), ("g1", 3), ("o1", 4), ("p2", 5), ("g2", 6), ("o2", 7)];
    let stale = |base: &[(&str, i64)], changes: &[(&str, i64)]| {
        let sequence = base.iter().chain(changes).map(|(id, row)| ((*id).to_owned(), *row)).collect();
        let mut ids = stale_node_ids(&graph(), &sequence);
        ids.sort();
        ids
    };
    assert!(stale(&all, &[]).is_empty());
    // Node-only re-run of g1 (row 9): its Output, the node that takes its images as references, and
    // that node's Output are out of date.
    assert_eq!(stale(&all, &[("g1", 9)]), ["g2", "o1", "o2"]);
    // Free local nodes are recomputed by every run; that alone makes nothing stale.
    assert!(stale(&all, &[("p1", 10), ("i", 10)]).is_empty());
    // A node that never produced an output is not stale, it just has not run.
    assert!(stale(&[("p1", 1), ("i", 2), ("g1", 9)], &[]).is_empty());
    // Run from here: g1 and everything after it re-ran, so nothing is out of date.
    assert!(stale(&all, &[("g1", 9), ("o1", 10), ("g2", 11), ("o2", 12)]).is_empty());
}

/// One prompt feeding each of `ids`.
fn fan(ids: &[&str]) -> WorkflowDocV1 {
    let nodes = std::iter::once(prompt("p")).chain(ids.iter().map(|id| generate(id))).collect();
    doc(nodes, ids.iter().map(|id| edge("p", "text", id, "prompt")).collect())
}

/// ts: plans over the request cap, without requests, or with missing assets are refused
#[test]
fn plans_over_the_request_cap_without_requests_or_with_missing_assets_are_refused() {
    let capped = Context::default().plan_all(&fan(&["a", "b", "c", "d", "e"])).unwrap_err();
    assert_eq!(capped.iter().map(|issue| issue.code.as_str()).collect::<Vec<_>>(), ["request_cap"]);
    let message = &capped[0].message;
    let (asked, allowed) = (message.find("5 image requests").unwrap(), message.find("at most 4").unwrap());
    assert!(asked < allowed, "{message}");

    let none = codes(Context::default().plan_all(&doc(vec![prompt("p")], vec![])));
    assert_eq!(none.iter().map(|issue| issue.0.as_str()).collect::<Vec<_>>(), ["no_requests"]);

    let gone = Context { asset: |_| None, ..Context::default() };
    assert_eq!(codes(gone.plan_all(&graph())), [at_node("missing_asset", "i")]);
}

type Execute<'a> =
    Box<dyn Fn(&PlannedStep, StepInputs) -> BoxFuture<'a, Result<StepOutcome, BoxError>> + Send + Sync + 'a>;

struct Hooks<'a> {
    execute: Execute<'a>,
    batches: Mutex<Vec<Vec<StepTransition>>>,
}

impl<'a> Hooks<'a> {
    fn new(
        execute: impl Fn(&PlannedStep, StepInputs) -> BoxFuture<'a, Result<StepOutcome, BoxError>> + Send + Sync + 'a,
    ) -> Self {
        Self { execute: Box::new(execute), batches: Mutex::default() }
    }

    async fn run(&self, plan: &RunPlan, concurrency: f64, signal: &AbortSignal) -> HashMap<String, StepState> {
        run_plan(plan, concurrency, signal, self).await.unwrap()
    }
}

#[async_trait]
impl RunPlanHooks for Hooks<'_> {
    async fn execute_provider(&self, step: &PlannedStep, inputs: StepInputs) -> Result<StepOutcome, BoxError> {
        (self.execute)(step, inputs).await
    }

    fn on_settled(&self, transitions: Vec<StepTransition>) -> Result<(), BoxError> {
        self.batches.lock().unwrap().push(transitions);
        Ok(())
    }
}

fn images(seed: &str) -> StepOutcome {
    StepOutcome::Value(NodeValue::Images(vec![out(seed)]))
}

/// How many provider steps overlap.
#[derive(Default)]
struct Overlap {
    running: AtomicUsize,
    peak: AtomicUsize,
}

impl Overlap {
    async fn step(&self) {
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(running, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.running.fetch_sub(1, Ordering::SeqCst);
    }

    fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

fn states(entries: &[(&str, StepState)]) -> HashMap<String, StepState> {
    entries.iter().map(|(id, state)| ((*id).to_owned(), *state)).collect()
}

/// ts: dispatch honors the concurrency limit and resolves local nodes inline
#[tokio::test]
async fn dispatch_honors_the_concurrency_limit_and_resolves_local_nodes_inline() {
    let plan = all(&fan(&["a", "b", "c", "d"]));
    let (overlap, prompts) = (Overlap::default(), Mutex::new(Vec::new()));
    let hooks = Hooks::new(|step, inputs| {
        prompts.lock().unwrap().push(inputs.prompt);
        let outcome = images(&step.node_id);
        Box::pin(async {
            overlap.step().await;
            Ok(outcome)
        })
    });
    let ended = hooks.run(&plan, 2.0, &AbortSignal::never()).await;
    assert_eq!(overlap.peak(), 2);
    assert_eq!(*prompts.lock().unwrap(), ["prompt p"; 4]);
    assert_eq!(ended, states(&["p", "a", "b", "c", "d"].map(|id| (id, StepState::Succeeded))));
    assert_eq!(summarize_run_state(&plan, &ended, false), RunState::Succeeded);
}

/// ts: a failure skips only its descendants and independent branches continue
#[tokio::test]
async fn a_failure_skips_only_its_descendants_and_independent_branches_continue() {
    let plan = all(&graph());
    let hooks = Hooks::new(|step, _| {
        let outcome = if step.node_id == "g1" { StepOutcome::Failed } else { images(&step.node_id) };
        Box::pin(async { Ok(outcome) })
    });
    let ended = hooks.run(&plan, 2.0, &AbortSignal::never()).await;
    assert_eq!(
        ended,
        states(&[
            ("p1", StepState::Succeeded),
            ("i", StepState::Succeeded),
            ("p2", StepState::Succeeded),
            ("g1", StepState::Failed),
            ("o1", StepState::Skipped),
            ("g2", StepState::Skipped),
            ("o2", StepState::Skipped),
        ])
    );
    assert_eq!(summarize_run_state(&plan, &ended, false), RunState::Failed);
}

/// ts: abort cancels steps that have not started and keeps a result that settles first
#[tokio::test]
async fn abort_cancels_steps_that_have_not_started_and_keeps_a_result_that_settles_first() {
    let plan = all(&fan(&["a", "b"]));
    let controller = AbortController::new();
    let called = Mutex::new(Vec::new());
    // The first request answers after Stop was pressed.
    let hooks = Hooks::new(|step, _| {
        called.lock().unwrap().push(step.node_id.clone());
        let controller = controller.clone();
        Box::pin(async move {
            tokio::task::yield_now().await;
            controller.abort_with(AbortReason::Message("user-cancel".to_owned()));
            Ok(images("a"))
        })
    });
    let ended = hooks.run(&plan, 1.0, &controller.signal()).await;
    assert_eq!(*called.lock().unwrap(), ["a"]);
    assert_eq!(ended, states(&[("p", StepState::Succeeded), ("a", StepState::Succeeded), ("b", StepState::Cancelled)]));
    assert_eq!(summarize_run_state(&plan, &ended, true), RunState::Cancelled);
}

/// ts: transitions are coalesced: each scheduler tick reports once
#[tokio::test]
async fn transitions_are_coalesced_each_scheduler_tick_reports_once() {
    let plan = all(&doc(
        vec![prompt("p"), input("i", "a"), generate("g"), output("o")],
        vec![
            edge("p", "text", "g", "prompt"),
            edge("i", "image", "g", "references"),
            edge("g", "images", "o", "images"),
        ],
    ));
    let hooks = Hooks::new(|_, inputs| {
        assert_eq!(inputs.references, [out("a")]);
        Box::pin(async { Ok(images("g")) })
    });
    hooks.run(&plan, 2.0, &AbortSignal::never()).await;
    let batches = hooks.batches.into_inner().unwrap();
    let reported: Vec<Vec<_>> = batches
        .iter()
        .map(|batch| batch.iter().map(|step| (step.node_id.as_str(), step.state.as_str(), step.executed)).collect())
        .collect();
    assert_eq!(
        reported,
        [[("p", "succeeded", false), ("i", "succeeded", false)], [("g", "succeeded", true), ("o", "succeeded", false)]]
    );
    assert_eq!(batches[1][1].value, Some(NodeValue::Images(vec![out("g")])));
}

/// ts: concurrency is clamped to 1 through 4, so 0 never stalls a run and 9 never fans out
#[tokio::test]
async fn concurrency_is_clamped_to_1_through_4_so_0_never_stalls_a_run_and_9_never_fans_out() {
    let wide = Context { max_requests: 6, ..Context::default() };
    let plan = wide.plan_all(&fan(&["a", "b", "c", "d", "e", "f"])).unwrap();
    for (requested, expected) in [(0.0, 1), (9.0, 4), (f64::NAN, 2)] {
        let overlap = Overlap::default();
        let hooks = Hooks::new(|step, _| {
            let outcome = images(&step.node_id);
            let overlap = &overlap;
            Box::pin(async move {
                overlap.step().await;
                Ok(outcome)
            })
        });
        let ended = hooks.run(&plan, requested, &AbortSignal::never()).await;
        assert_eq!(overlap.peak(), expected, "concurrency {requested}");
        assert_eq!(summarize_run_state(&plan, &ended, false), RunState::Succeeded, "concurrency {requested}");
    }
}

/// ts: a step whose executor throws settles as failed with the executor-fault code
#[tokio::test]
async fn a_step_whose_executor_throws_settles_as_failed_with_the_executor_fault_code() {
    let plan = all(&doc(
        vec![prompt("p"), generate("g"), output("o")],
        vec![edge("p", "text", "g", "prompt"), edge("g", "images", "o", "images")],
    ));
    let hooks = Hooks::new(|_, _| Box::pin(async { Err("boom".into()) }));
    hooks.run(&plan, 1.0, &AbortSignal::never()).await;
    let transitions: HashMap<String, StepTransition> = hooks
        .batches
        .into_inner()
        .unwrap()
        .into_iter()
        .flatten()
        .map(|transition| (transition.node_id.clone(), transition))
        .collect();
    let seen = |id: &str| (transitions[id].state, transitions[id].executed, transitions[id].error_code);
    assert_eq!(seen("g"), (StepState::Failed, false, Some("executor-fault")));
    assert_eq!(seen("o"), (StepState::Skipped, false, None));
    assert_eq!(seen("p").2, None);
}

/// ts: the plan digest changes with the model, a reference asset or the scope, and an identical re-plan reproduces it
#[test]
fn the_plan_digest_changes_with_the_model_a_reference_asset_or_the_scope() {
    let digest = |document: &WorkflowDocV1, scope: &RunScope| {
        plan_digest(&Context::prior("g1", "b").plan(document, scope).unwrap())
    };
    let base = digest(&graph(), &RunScope::All);
    assert_eq!(digest(&graph(), &RunScope::All), base);

    let mut other_model = graph();
    let model = ImageModelRef::new("openrouter", "black-forest-labs/flux.2-pro");
    other_model.nodes[5] =
        WorkflowNode::new("g2", AT, WorkflowNodeData::GenerateImage { model: Some(model), count: 1 });
    let mut other_reference = graph();
    other_reference.nodes[1] = input("i", "c");
    let digests = std::collections::HashSet::from([
        base,
        digest(&other_model, &RunScope::All),
        digest(&other_reference, &RunScope::All),
        digest(&graph(), &from_node("g2")),
        // Same steps and requests as run-all, so only the recorded scope tells them apart.
        digest(&graph(), &from_node("p1")),
        digest(&graph(), &node_only("g2")),
    ]);
    assert_eq!(digests.len(), 6);
}
