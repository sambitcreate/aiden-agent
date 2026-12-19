//! Port of `main/services/create-images/scheduler-core.ts`: pure planning and ready-set dispatch.
//! The executor supplies ledger writes and provider calls through hooks.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use aiden_image_generation::abort::AbortSignal;
use aiden_json::js_to_fixed;
use async_trait::async_trait;
use futures_util::{FutureExt as _, StreamExt as _, stream::FuturesUnordered};

use crate::ipc_types::GraphIssue;
use crate::ports::{WorkflowGraphOptions, topological_workflow_order, validate_workflow_graph};
use crate::run_types::{OutputRef, RunScope, RunState};
use crate::schema::{
    IMAGE_WORKFLOW_LIMITS, ImageModelRef, ImageNodeType, WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeData,
};

/// Any failure a hook reports.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// `NodeValue`: what flows along a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeValue {
    /// Prompt text.
    Text(String),
    /// Images.
    Images(Vec<OutputRef>),
}

/// One connection into a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepInput {
    /// The step's input port.
    pub port: String,
    /// The node it comes from.
    pub source: String,
}

/// `PlannedStep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedStep {
    /// The node.
    pub node_id: String,
    /// Its type.
    pub node_type: ImageNodeType,
    /// Always 0 for now.
    pub variant: u32,
    /// Inputs wired to this step, in document edge order.
    pub inputs: Vec<StepInput>,
    /// Prompt text or Image Input asset, resolved at plan time.
    pub local: Option<NodeValue>,
    /// The model of a Generate step.
    pub provider: Option<ImageModelRef>,
}

/// `PlannedRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedRequest {
    /// The Generate node.
    pub node_id: String,
    /// Always 0 for now.
    pub variant: u32,
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Known references plus the pending worst case.
    pub reference_count: usize,
    /// References that exist already.
    pub known_references: Vec<OutputRef>,
    /// The most reference images that Generate steps earlier in this same run can supply. Their
    /// images exist only after they finish, so each counts as the per-request output cap, not as one.
    pub pending_reference_count: usize,
    /// The earlier Generate steps in this run that supply references.
    pub pending_reference_steps: usize,
}

/// `RunPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlan {
    /// What was asked for.
    pub scope: RunScope,
    /// Every step in run order.
    pub steps: Vec<PlannedStep>,
    /// The paid ones.
    pub requests: Vec<PlannedRequest>,
    /// Upstream Generate outputs outside the scope, taken from their latest succeeded attempt.
    pub seeded: BTreeMap<String, NodeValue>,
}

/// `PlanIssue`.
pub type PlanIssue = GraphIssue;

/// `PlanModelCapability`: what the image catalog says a model accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanModelCapability {
    /// It takes reference images.
    pub accepts_references: bool,
    /// The model's own per-request reference limit, when it is below Aiden's.
    pub max_references: Option<usize>,
}

/// `PlanContext`.
pub struct PlanContext<'a> {
    /// Each node's latest images.
    pub prior_outputs: &'a BTreeMap<String, Vec<OutputRef>>,
    /// A stored image, if it still exists.
    pub asset: &'a dyn Fn(&str) -> Option<OutputRef>,
    /// Most requests one run may send.
    pub max_requests: usize,
    /// `None` for a model the catalog does not list; the caller reports that model as unavailable.
    pub model: &'a dyn Fn(&str, &str) -> Option<PlanModelCapability>,
    /// Stored size of a known reference image, for the request's reference byte bound.
    pub asset_bytes: &'a dyn Fn(&str) -> Option<u64>,
}

/// The type of [`IMAGE_REQUEST_BOUNDS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageRequestBounds {
    /// Images one provider request may return and the port keeps.
    pub max_output_images: usize,
    /// Reference bytes of one request.
    pub max_reference_bytes: u64,
    /// Decoded reference pixels of one request.
    pub max_reference_pixels: u64,
}

/// `IMAGE_REQUEST_BOUNDS`: the bounds one image request is held to, matching the chat
/// `generate_image` tool.
pub const IMAGE_REQUEST_BOUNDS: ImageRequestBounds =
    ImageRequestBounds { max_output_images: 4, max_reference_bytes: 8 * 1024 * 1024, max_reference_pixels: 40_000_000 };

fn group<'a>(
    edges: &'a [WorkflowEdge],
    key: impl Fn(&'a WorkflowEdge) -> &'a str,
) -> HashMap<&'a str, Vec<&'a WorkflowEdge>> {
    let mut grouped: HashMap<&str, Vec<&WorkflowEdge>> = HashMap::new();
    for edge in edges {
        grouped.entry(key(edge)).or_default().push(edge);
    }
    grouped
}

fn to_step(node: &WorkflowNode, edges: &[&WorkflowEdge], context: &PlanContext<'_>) -> PlannedStep {
    let (local, provider) = match &node.data {
        WorkflowNodeData::Prompt { text } => (Some(NodeValue::Text(text.clone())), None),
        WorkflowNodeData::ImageInput { asset_id, .. } => {
            (Some(NodeValue::Images(asset_id.as_deref().and_then(context.asset).into_iter().collect())), None)
        }
        WorkflowNodeData::GenerateImage { model, .. } => (None, model.clone()),
        WorkflowNodeData::Output { .. } => (None, None),
    };
    PlannedStep {
        node_id: node.id.clone(),
        node_type: node.node_type(),
        variant: 0,
        inputs: edges
            .iter()
            .map(|edge| StepInput { port: edge.target_port.clone(), source: edge.source.clone() })
            .collect(),
        local,
        provider,
    }
}

/// A set that remembers insertion order.
#[derive(Default)]
struct OrderedIds<'a> {
    order: Vec<&'a str>,
    seen: HashSet<&'a str>,
}

impl<'a> OrderedIds<'a> {
    fn insert(&mut self, id: &'a str) -> bool {
        let added = self.seen.insert(id);
        if added {
            self.order.push(id);
        }
        added
    }
}

/// `planRun`: what a run would do and send, or every reason it cannot start.
pub fn plan_run(doc: &WorkflowDocV1, scope: &RunScope, context: &PlanContext<'_>) -> Result<RunPlan, Vec<PlanIssue>> {
    let structural = validate_workflow_graph(doc, &WorkflowGraphOptions::default());
    if !structural.is_empty() {
        return Err(structural.into_iter().map(PlanIssue::from).collect());
    }
    let nodes: HashMap<&str, &WorkflowNode> = doc.nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let scoped = match scope.node_id() {
        None => None,
        Some(id) => Some(
            *nodes
                .get(id)
                .ok_or_else(|| vec![PlanIssue::new("unknown_scope", "That node is no longer in the workflow.")])?,
        ),
    };
    let incoming = group(&doc.edges, |edge| &edge.target);
    let outgoing = group(&doc.edges, |edge| &edge.source);

    let mut included = OrderedIds::default();
    match (scope, scoped) {
        (RunScope::NodeOnly { .. }, Some(node)) => {
            if node.node_type() != ImageNodeType::GenerateImage {
                let message = "Only a Generate Image node can run on its own.";
                return Err(vec![PlanIssue::on_node("node_only_requires_generate", &node.id, message)]);
            }
            included.insert(&node.id);
        }
        (RunScope::FromNode { .. }, Some(node)) => {
            let mut queue = vec![node.id.as_str()];
            while let Some(id) = queue.pop() {
                if included.insert(id) {
                    queue.extend(outgoing.get(id).into_iter().flatten().map(|edge| edge.target.as_str()));
                }
            }
        }
        _ => {
            for node in &doc.nodes {
                included.insert(&node.id);
            }
        }
    }

    // Walk upstream: free local nodes are recomputed; Generate nodes are seeded, never re-run.
    let mut seeded: BTreeMap<String, NodeValue> = BTreeMap::new();
    let mut issues: Vec<PlanIssue> = Vec::new();
    let mut pending = included.order.clone();
    while let Some(id) = pending.pop() {
        for edge in incoming.get(id).into_iter().flatten() {
            let source = edge.source.as_str();
            if included.seen.contains(source)
                || seeded.contains_key(source)
                || issues.iter().any(|issue| issue.node_id.as_deref() == Some(source))
            {
                continue;
            }
            if nodes.get(source).is_some_and(|node| node.node_type() != ImageNodeType::GenerateImage) {
                included.insert(source);
                pending.push(source);
                continue;
            }
            match context.prior_outputs.get(source).filter(|prior| !prior.is_empty()) {
                Some(prior) => {
                    seeded.insert(source.to_owned(), NodeValue::Images(prior.clone()));
                }
                None => issues.push(PlanIssue::on_node(
                    "upstream_not_run",
                    source,
                    "Run upstream first: this Generate Image node has no images yet.",
                )),
            }
        }
    }

    let options = WorkflowGraphOptions {
        for_run: true,
        node_ids: Some(included.order.iter().map(|id| (*id).to_owned()).collect()),
    };
    issues.extend(validate_workflow_graph(doc, &options).into_iter().map(PlanIssue::from));
    for id in &included.order {
        if let Some(WorkflowNodeData::ImageInput { asset_id: Some(asset_id), .. }) =
            nodes.get(id).map(|node| &node.data)
            && (context.asset)(asset_id).is_none()
        {
            issues.push(PlanIssue::on_node(
                "missing_asset",
                *id,
                "This image is no longer available. Choose it again.",
            ));
        }
    }
    if !issues.is_empty() {
        return Err(issues);
    }

    let order = topological_workflow_order(doc)
        .map_err(|issues| issues.into_iter().map(PlanIssue::from).collect::<Vec<_>>())?;
    let steps: Vec<PlannedStep> = order
        .iter()
        .filter(|id| included.seen.contains(id.as_str()))
        .filter_map(|id| nodes.get(id.as_str()))
        .map(|node| to_step(node, incoming.get(node.id.as_str()).map_or(&[], Vec::as_slice), context))
        .collect();
    let locals: HashMap<&str, &NodeValue> =
        steps.iter().filter_map(|step| Some((step.node_id.as_str(), step.local.as_ref()?))).collect();
    let mut requests = Vec::new();
    let mut reference_issues = Vec::new();
    for step in &steps {
        let Some(model) = &step.provider else { continue };
        let mut known_references = Vec::new();
        let mut pending_from = Vec::new();
        for input in step.inputs.iter().filter(|input| input.port == "references") {
            match seeded.get(&input.source).or_else(|| locals.get(input.source.as_str()).copied()) {
                Some(NodeValue::Images(images)) => known_references.extend(images.iter().cloned()),
                _ => pending_from.push(input.source.as_str()),
            }
        }
        let pending_reference_count = pending_from.len() * IMAGE_REQUEST_BOUNDS.max_output_images;
        let request = PlannedRequest {
            node_id: step.node_id.clone(),
            variant: step.variant,
            provider: model.provider.clone(),
            model: model.id.clone(),
            reference_count: known_references.len() + pending_reference_count,
            known_references,
            pending_reference_count,
            pending_reference_steps: pending_from.len(),
        };
        reference_issues.extend(reference_issues_for(&request, &pending_from, &nodes, context));
        requests.push(request);
    }
    if requests.is_empty() {
        return Err(vec![PlanIssue::new("no_requests", "Add a Generate Image node to run this workflow.")]);
    }
    if !reference_issues.is_empty() {
        return Err(reference_issues);
    }
    if requests.len() > context.max_requests {
        let message = format!(
            "This run needs {} image requests. Create Images allows at most {} per run for now.",
            requests.len(),
            context.max_requests
        );
        return Err(vec![PlanIssue::new("request_cap", message)]);
    }
    Ok(RunPlan { scope: scope.clone(), steps, requests, seeded })
}

fn node_name(node: Option<&&WorkflowNode>) -> String {
    let title = node.and_then(|node| node.title.as_deref()).map(str::trim).filter(|title| !title.is_empty());
    format!("“{}”", title.unwrap_or("Generate Image"))
}

/// Refuses, before consent, a request that could never be sent: references into a model that takes
/// none, more references than the model or Aiden allows in the worst case, or known references past
/// the byte and pixel bounds the port enforces at send time.
fn reference_issues_for(
    request: &PlannedRequest,
    pending_from: &[&str],
    nodes: &HashMap<&str, &WorkflowNode>,
    context: &PlanContext<'_>,
) -> Vec<PlanIssue> {
    if request.reference_count == 0 {
        return Vec::new();
    }
    let mut issues = Vec::new();
    let mut refuse = |code: &str, message: String| issues.push(PlanIssue::on_node(code, &request.node_id, message));
    let capability = (context.model)(&request.provider, &request.model);
    if capability.is_some_and(|capability| !capability.accepts_references) {
        refuse(
            "references_unsupported",
            "This model does not accept reference images. Remove the reference connections or choose another model."
                .to_owned(),
        );
    } else {
        let most = IMAGE_WORKFLOW_LIMITS.max_references;
        let limit = capability
            .and_then(|capability| capability.max_references)
            .filter(|own| *own > 0)
            .map_or(most, |own| own.min(most));
        if request.reference_count > limit {
            let allowed = if limit < most {
                format!("This model accepts at most {limit} reference {}.", if limit == 1 { "image" } else { "images" })
            } else {
                format!("Aiden sends at most {limit} reference images per request.")
            };
            let upstream = if pending_from.is_empty() {
                String::new()
            } else {
                let names: Vec<String> = pending_from.iter().map(|id| node_name(nodes.get(id))).collect();
                format!(
                    " {} can {}return up to {} images.",
                    names.join(", "),
                    if pending_from.len() > 1 { "each " } else { "" },
                    IMAGE_REQUEST_BOUNDS.max_output_images
                )
            };
            refuse(
                "too_many_references",
                format!(
                    "This step could receive up to {} reference images.{upstream} {allowed}",
                    request.reference_count
                ),
            );
        }
    }
    let bytes: u64 = request
        .known_references
        .iter()
        .map(|reference| (context.asset_bytes)(&reference.asset_id).unwrap_or(0))
        .fold(0, u64::saturating_add);
    if bytes > IMAGE_REQUEST_BOUNDS.max_reference_bytes {
        let total = js_to_fixed(bytes as f64 / (1024.0 * 1024.0), 1);
        refuse(
            "reference_bytes",
            format!(
                "These reference images total {total} MiB. Aiden sends at most 8 MiB of reference images per request."
            ),
        );
    }
    let pixels: u64 = request
        .known_references
        .iter()
        .map(|reference| u64::from(reference.width) * u64::from(reference.height))
        .fold(0, u64::saturating_add);
    if pixels > IMAGE_REQUEST_BOUNDS.max_reference_pixels {
        let total = js_to_fixed(pixels as f64 / 1_000_000.0, 1);
        refuse(
            "reference_pixels",
            format!(
                "These reference images total {total} megapixels. Aiden sends at most 40 megapixels of reference images per request."
            ),
        );
    }
    issues
}

/// `planDigest`: what a consent approved. Re-planning at start must reproduce it exactly.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlanDigest {
    scope: RunScope,
    steps: Vec<String>,
    requests: Vec<(String, u32, String, String, Vec<String>, usize)>,
}

/// `planDigest`.
pub fn plan_digest(plan: &RunPlan) -> PlanDigest {
    PlanDigest {
        scope: plan.scope.clone(),
        steps: plan.steps.iter().map(|step| step.node_id.clone()).collect(),
        requests: plan
            .requests
            .iter()
            .map(|request| {
                (
                    request.node_id.clone(),
                    request.variant,
                    request.provider.clone(),
                    request.model.clone(),
                    request.known_references.iter().map(|reference| reference.asset_id.clone()).collect(),
                    request.pending_reference_count,
                )
            })
            .collect(),
    }
}

/// `staleNodeIds`: nodes whose output predates a newer result upstream of them. A node-only run
/// re-runs one Generate node and leaves its descendants' outputs in place; this is how they are
/// recognised afterwards. Only Generate results count as a newer upstream: free local nodes are
/// recomputed by every run and never change what a descendant produced. A node with no output has
/// not run, so it is not stale.
pub fn stale_node_ids(doc: &WorkflowDocV1, sequence: &BTreeMap<String, i64>) -> Vec<String> {
    let generating: HashSet<&str> = doc
        .nodes
        .iter()
        .filter(|node| node.node_type() == ImageNodeType::GenerateImage)
        .map(|node| node.id.as_str())
        .collect();
    let incoming = group(&doc.edges, |edge| &edge.target);
    let mut newest_upstream: HashMap<String, i64> = HashMap::new();
    let mut stale = Vec::new();
    for id in topological_workflow_order(doc).unwrap_or_default() {
        let newest = incoming
            .get(id.as_str())
            .into_iter()
            .flatten()
            .map(|edge| {
                let own = if generating.contains(edge.source.as_str()) { sequence.get(&edge.source) } else { None };
                own.copied().unwrap_or(0).max(newest_upstream.get(&edge.source).copied().unwrap_or(0))
            })
            .max()
            .unwrap_or(0);
        if sequence.get(&id).is_some_and(|produced| newest > *produced) {
            stale.push(id.clone());
        }
        newest_upstream.insert(id, newest);
    }
    stale
}

/// `StepInputs`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepInputs {
    /// The prompt text.
    pub prompt: String,
    /// The reference images.
    pub references: Vec<OutputRef>,
}

/// `StepOutcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    /// It produced a value.
    Value(NodeValue),
    /// The provider failed, or a local check refused it.
    Failed,
    /// Stopped.
    Cancelled,
}

/// `StepTransition["state"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepState {
    /// It produced a value.
    Succeeded,
    /// It failed.
    Failed,
    /// An earlier step failed.
    Skipped,
    /// Stopped.
    Cancelled,
}

impl StepState {
    /// The wire string, which is also the attempt state it is recorded as.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }
}

/// `StepTransition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepTransition {
    /// The node.
    pub node_id: String,
    /// Always 0 for now.
    pub variant: u32,
    /// How it ended.
    pub state: StepState,
    /// What it produced.
    pub value: Option<NodeValue>,
    /// True when `execute_provider` ran the step and already recorded its ledger row.
    pub executed: bool,
    /// Set when the step failed because the executor itself failed, not because the provider did.
    pub error_code: Option<&'static str>,
}

/// `MAX_RUN_CONCURRENCY`.
pub const MAX_RUN_CONCURRENCY: usize = 4;
/// `DEFAULT_RUN_CONCURRENCY`.
pub const DEFAULT_RUN_CONCURRENCY: usize = 2;

/// `clampRunConcurrency`: whatever the caller asks for, a run dispatches between one and four
/// provider requests at once.
pub fn clamp_run_concurrency(value: f64) -> usize {
    if !value.is_finite() {
        return DEFAULT_RUN_CONCURRENCY;
    }
    (value as usize).clamp(1, MAX_RUN_CONCURRENCY)
}

/// `RunPlanHooks`.
#[async_trait]
pub trait RunPlanHooks: Send + Sync {
    /// Runs one Generate step and records it. An error is an executor fault, recorded through
    /// [`Self::on_settled`] because the step did not record itself.
    async fn execute_provider(&self, step: &PlannedStep, inputs: StepInputs) -> Result<StepOutcome, BoxError>;

    /// Told once per scheduler tick about every step that ended in it. An error ends the run.
    fn on_settled(&self, transitions: Vec<StepTransition>) -> Result<(), BoxError>;
}

/// `runPlan`'s bookkeeping.
struct Dispatch<'p> {
    steps: HashMap<&'p str, &'p PlannedStep>,
    values: HashMap<&'p str, NodeValue>,
    waiting: HashMap<&'p str, usize>,
    dependents: HashMap<&'p str, Vec<&'p str>>,
    settled: HashMap<&'p str, StepState>,
    local_ready: VecDeque<&'p PlannedStep>,
    provider_ready: VecDeque<&'p PlannedStep>,
    batch: Vec<StepTransition>,
}

impl<'p> Dispatch<'p> {
    fn new(plan: &'p RunPlan) -> Self {
        let steps: HashMap<&str, &PlannedStep> = plan.steps.iter().map(|step| (step.node_id.as_str(), step)).collect();
        let mut waiting = HashMap::new();
        let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
        for step in &plan.steps {
            let mut sources = OrderedIds::default();
            for input in step.inputs.iter().filter(|input| steps.contains_key(input.source.as_str())) {
                sources.insert(&input.source);
            }
            waiting.insert(step.node_id.as_str(), sources.order.len());
            for source in sources.order {
                dependents.entry(source).or_default().push(&step.node_id);
            }
        }
        let mut dispatch = Self {
            steps,
            values: plan.seeded.iter().map(|(id, value)| (id.as_str(), value.clone())).collect(),
            waiting,
            dependents,
            settled: HashMap::new(),
            local_ready: VecDeque::new(),
            provider_ready: VecDeque::new(),
            batch: Vec::new(),
        };
        for step in &plan.steps {
            if dispatch.waiting.get(step.node_id.as_str()) == Some(&0) {
                dispatch.enqueue(step);
            }
        }
        dispatch
    }

    fn enqueue(&mut self, step: &'p PlannedStep) {
        if step.provider.is_some() { &mut self.provider_ready } else { &mut self.local_ready }.push_back(step);
    }

    /// Ends one step, and every step that can no longer run because of it.
    fn settle(
        &mut self,
        step: &'p PlannedStep,
        state: StepState,
        executed: bool,
        value: Option<NodeValue>,
        error_code: Option<&'static str>,
    ) {
        let id = step.node_id.as_str();
        if self.settled.contains_key(id) {
            return;
        }
        self.settled.insert(id, state);
        self.batch.push(StepTransition {
            node_id: step.node_id.clone(),
            variant: step.variant,
            state,
            value: value.clone(),
            executed,
            error_code,
        });
        let dependents: Vec<&'p PlannedStep> = self
            .dependents
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|dependent| self.steps.get(dependent).copied())
            .collect();
        if state == StepState::Succeeded {
            if let Some(value) = value {
                self.values.insert(id, value);
            }
            for dependent in dependents {
                let left = self.waiting.entry(&dependent.node_id).or_default();
                *left = left.saturating_sub(1);
                if *left == 0 && !self.settled.contains_key(dependent.node_id.as_str()) {
                    self.enqueue(dependent);
                }
            }
        } else {
            let downstream = if state == StepState::Cancelled { StepState::Cancelled } else { StepState::Skipped };
            for dependent in dependents {
                self.settle(dependent, downstream, false, None, None);
            }
        }
    }

    fn sources_of(&self, step: &PlannedStep, port: &str) -> impl Iterator<Item = &NodeValue> {
        step.inputs
            .iter()
            .filter(move |input| input.port == port)
            .filter_map(|input| self.values.get(input.source.as_str()))
    }

    fn images_of(&self, step: &PlannedStep, port: &str) -> Vec<OutputRef> {
        self.sources_of(step, port)
            .filter_map(|value| match value {
                NodeValue::Images(images) => Some(images),
                NodeValue::Text(_) => None,
            })
            .flatten()
            .cloned()
            .collect()
    }

    fn inputs_of(&self, step: &PlannedStep) -> StepInputs {
        let prompt = self.sources_of(step, "prompt").find_map(|value| match value {
            NodeValue::Text(text) => Some(text.clone()),
            NodeValue::Images(_) => None,
        });
        StepInputs { prompt: prompt.unwrap_or_default(), references: self.images_of(step, "references") }
    }

    fn flush(&mut self, hooks: &dyn RunPlanHooks) -> Result<(), BoxError> {
        if self.batch.is_empty() { Ok(()) } else { hooks.on_settled(std::mem::take(&mut self.batch)) }
    }
}

/// `runPlan`: dispatches every step as its inputs arrive, at most `concurrency` (clamped to 1
/// through 4) provider steps at once, and returns how each ended.
pub async fn run_plan(
    plan: &RunPlan,
    concurrency: f64,
    signal: &AbortSignal,
    hooks: &dyn RunPlanHooks,
) -> Result<HashMap<String, StepState>, BoxError> {
    let concurrency = clamp_run_concurrency(concurrency);
    let mut dispatch = Dispatch::new(plan);
    let mut running = FuturesUnordered::new();
    let mut in_flight: HashSet<&str> = HashSet::new();
    loop {
        if signal.aborted() {
            for step in &plan.steps {
                if !in_flight.contains(step.node_id.as_str()) {
                    dispatch.settle(step, StepState::Cancelled, false, None, None);
                }
            }
            dispatch.local_ready.clear();
            dispatch.provider_ready.clear();
        }
        while let Some(step) = dispatch.local_ready.pop_front() {
            let value = step.local.clone().unwrap_or_else(|| NodeValue::Images(dispatch.images_of(step, "images")));
            dispatch.settle(step, StepState::Succeeded, false, Some(value), None);
        }
        while running.len() < concurrency {
            let Some(step) = dispatch.provider_ready.pop_front() else { break };
            if dispatch.settled.contains_key(step.node_id.as_str()) {
                continue;
            }
            let inputs = dispatch.inputs_of(step);
            in_flight.insert(&step.node_id);
            running.push(async move { (step, hooks.execute_provider(step, inputs).await) });
        }
        dispatch.flush(hooks)?;
        // Everything that has already answered settles in the same tick.
        let mut answered = running.next().await;
        if answered.is_none() {
            break;
        }
        while let Some((step, outcome)) = answered {
            in_flight.remove(step.node_id.as_str());
            match outcome {
                Ok(StepOutcome::Value(value)) => {
                    dispatch.settle(step, StepState::Succeeded, true, Some(value), None);
                }
                Ok(StepOutcome::Failed) => dispatch.settle(step, StepState::Failed, true, None, None),
                Ok(StepOutcome::Cancelled) => dispatch.settle(step, StepState::Cancelled, true, None, None),
                Err(_) => dispatch.settle(step, StepState::Failed, false, None, Some("executor-fault")),
            }
            answered = running.next().now_or_never().flatten();
        }
    }
    for step in &plan.steps {
        dispatch.settle(step, StepState::Cancelled, false, None, None);
    }
    dispatch.flush(hooks)?;
    Ok(dispatch.settled.into_iter().map(|(id, state)| (id.to_owned(), state)).collect())
}

/// `summarizeRunState`.
pub fn summarize_run_state(plan: &RunPlan, states: &HashMap<String, StepState>, aborted: bool) -> RunState {
    let succeeded = |step: &PlannedStep| states.get(&step.node_id) == Some(&StepState::Succeeded);
    if aborted {
        RunState::Cancelled
    } else if plan.steps.iter().all(succeeded) {
        RunState::Succeeded
    } else if plan.steps.iter().any(|step| step.provider.is_some() && succeeded(step)) {
        RunState::Partial
    } else {
        RunState::Failed
    }
}
