//! `main/services/create-images/test-fixture.ts` and `main/services/studio-assets/test-fixture.ts`.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_core::{Clock, SystemClock};
use aiden_create_images::assets::{AssetResult, ImageAssets};
use aiden_create_images::image_export::{ExportFile, ExportFileSystem, NativeExportFileSystem};
use aiden_create_images::image_port::ImagePortHost;
use aiden_create_images::run_ledger::{
    AttemptFinish, CreateRunInput, ExportRecords, GeneratedAsset, GeneratedAttempt, ImageRunLedger,
    ImageRunLedgerError, LedgerResult, RunHistory, RunRecord, RunRecords,
};
use aiden_create_images::run_types::{ImageMediaType, OutputRef, RunState, RunSummary};
use aiden_create_images::scheduler_core::StepState;
use aiden_create_images::schema::{
    ImageModelRef, WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeData, WorkflowPosition, WorkflowSettings,
};
use aiden_create_images::templates::ImageWorkflowTemplate;
use aiden_create_images::workflow_store::{CreateWorkflowOptions, ImageWorkflowStore, ImageWorkflowStoreOptions};
use aiden_image_generation::abort::AbortSignal;
use aiden_image_generation::error::ImageRuntimeError;
use aiden_image_generation::models::{
    AssistantImages, ImageContent, ImageModality, ImageModel, ImagesContext, ImagesItem, ImagesOptions,
};
use aiden_image_generation::runtime::ImageModels;
use aiden_pi_ai::types::{ModelCost, StopReason, Usage, UsageCost};
use aiden_studio::{
    PutStudioAssetInput, StudioAssetGcResult, StudioAssetHolder, StudioAssetHolderKind, StudioAssetReadOutput,
    StudioAssetRecord, StudioAssetStore, StudioAssetStoreError, StudioAssetStoreOptions, StudioAssetStoreStatus,
    StudioAssetThumbnailInput, StudioAssetThumbnailOutput, StudioAssetThumbnailer, StudioAssetUsage,
};
use aiden_testkit::TempRoot;
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// `pngBytes`: a minimal PNG whose size and `seed` make its bytes distinct.
pub fn png_bytes(width: u32, height: u32, seed: u16) -> Vec<u8> {
    let chunk = |kind: &[u8; 4], data: &[u8]| {
        let length = u32::try_from(data.len()).unwrap().to_be_bytes();
        [&length, kind.as_slice(), data, &[0; 4]].concat()
    };
    let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    let body = seed.to_le_bytes();
    [b"\x89PNG\r\n\x1a\n".as_slice(), &chunk(b"IHDR", &header), &chunk(b"IDAT", &body), &chunk(b"IEND", &[])].concat()
}

struct FakeThumbnailer;

impl StudioAssetThumbnailer for FakeThumbnailer {
    fn render(&self, input: StudioAssetThumbnailInput) -> Result<StudioAssetThumbnailOutput, String> {
        let edge = input.edge.pixels();
        Ok(StudioAssetThumbnailOutput { bytes: png_bytes(edge, edge, 7), width: edge, height: edge })
    }
}

/// An initialized real asset store under `root`, closed on drop.
pub struct Assets(pub Arc<StudioAssetStore>);

impl Assets {
    pub fn open(root: &Path) -> Self {
        let root = root.to_owned();
        let store =
            StudioAssetStore::new(StudioAssetStoreOptions::new(move || root.clone(), Arc::new(FakeThumbnailer)));
        store.initialize().unwrap();
        Self(Arc::new(store))
    }

    pub fn put_png(&self, side: u32, seed: u16) -> StudioAssetRecord {
        let bytes = png_bytes(side, side, seed);
        self.0.put(PutStudioAssetInput { bytes: &bytes, declared_mime_type: None }).unwrap()
    }

    pub fn holder_ids(&self, asset_id: &str) -> Vec<String> {
        let mut ids: Vec<String> = self.0.holders(asset_id).unwrap().into_iter().map(|holder| holder.id).collect();
        ids.sort();
        ids
    }
}

impl Drop for Assets {
    fn drop(&mut self) {
        self.0.close();
    }
}

pub fn workflow_holder(id: &str) -> StudioAssetHolder {
    StudioAssetHolder::new(StudioAssetHolderKind::ImagesWorkflow, id)
}

pub fn run_holder(id: &str) -> StudioAssetHolder {
    StudioAssetHolder::new(StudioAssetHolderKind::ImagesRun, id)
}

/// `() => (clock += 1)`.
pub struct TickingClock(AtomicI64);

impl TickingClock {
    pub fn starting_at(now: i64) -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(now)))
    }
}

impl Clock for TickingClock {
    fn now_ms(&self) -> i64 {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn monotonic(&self) -> Duration {
        Duration::ZERO
    }
}

/// `{ assetId: seed.repeat(64), … }`.
pub fn out(seed: &str) -> OutputRef {
    OutputRef { asset_id: seed.repeat(64), width: 8, height: 8, media_type: ImageMediaType::Png }
}

pub const AT: WorkflowPosition = WorkflowPosition { x: 0.0, y: 0.0 };

pub fn nano_banana() -> ImageModelRef {
    ImageModelRef::new("openrouter", "google/gemini-3.1-flash-image")
}

pub fn prompt(id: &str, text: &str) -> WorkflowNode {
    WorkflowNode::new(id, AT, WorkflowNodeData::Prompt { text: text.to_owned() })
}

pub fn generate(id: &str) -> WorkflowNode {
    WorkflowNode::new(id, AT, WorkflowNodeData::GenerateImage { model: Some(nano_banana()), count: 1 })
}

pub fn image_input(id: &str, asset_id: &str) -> WorkflowNode {
    WorkflowNode::new(id, AT, WorkflowNodeData::ImageInput { asset_id: Some(asset_id.to_owned()), label: None })
}

pub fn output(id: &str) -> WorkflowNode {
    WorkflowNode::new(id, AT, WorkflowNodeData::Output { label: None })
}

pub fn edge(source: &str, source_port: &str, target: &str, target_port: &str) -> WorkflowEdge {
    WorkflowEdge::new(format!("{source}-{target}-{target_port}"), source, source_port, target, target_port)
}

pub fn doc(nodes: Vec<WorkflowNode>, edges: Vec<WorkflowEdge>) -> WorkflowDocV1 {
    WorkflowDocV1 {
        schema_version: 1,
        id: "wf".to_owned(),
        title: "T".to_owned(),
        revision: 1,
        created_at: 0,
        updated_at: 0,
        viewport: None,
        nodes,
        edges,
        settings: WorkflowSettings { concurrency: 2 },
    }
}

/// A real workflow store under `<root>/create-images`.
pub fn open_workflows(root: &Path, assets: &Assets) -> Arc<ImageWorkflowStore> {
    let folder = root.join("create-images");
    let store =
        ImageWorkflowStore::new(ImageWorkflowStoreOptions::new(move || folder.clone(), Arc::clone(&assets.0) as _));
    store.initialize().unwrap();
    Arc::new(store)
}

/// `saveWorkflow`.
pub fn save_workflow(workflows: &ImageWorkflowStore, build: impl FnOnce(&mut WorkflowDocV1)) -> WorkflowDocV1 {
    let created = workflows.create(ImageWorkflowTemplate::Blank, CreateWorkflowOptions::default()).unwrap();
    let mut next = created.clone();
    build(&mut next);
    let saved = workflows.save_document(&created.id, created.revision, &next).unwrap();
    assert!(saved.ok(), "The fixture workflow is invalid: {saved:?}");
    workflows.get(&created.id).unwrap().unwrap()
}

/// `generateChains`: one prompt feeding `count` Generate → Output chains.
pub fn generate_chains(count: usize) -> impl FnOnce(&mut WorkflowDocV1) {
    generate_chains_from(count, "A red bicycle at dawn")
}

pub fn generate_chains_from(count: usize, text: &str) -> impl FnOnce(&mut WorkflowDocV1) {
    let text = text.to_owned();
    move |doc| {
        doc.nodes = vec![prompt("p", &text)];
        doc.edges = Vec::new();
        for index in 1..=count {
            let (g, o) = (format!("g{index}"), format!("o{index}"));
            doc.nodes.extend([generate(&g), output(&o)]);
            doc.edges.extend([edge("p", "text", &g, "prompt"), edge(&g, "images", &o, "images")]);
        }
    }
}

/// `FakeImageCall`.
#[derive(Debug, Clone)]
pub struct FakeImageCall {
    pub prompt: String,
    pub references: usize,
    pub options: ImagesOptions,
}

/// `FakeImageReply`'s `images` arm.
#[derive(Debug, Clone, Default)]
pub struct Images {
    pub count: Option<usize>,
    pub data: Option<String>,
    pub mime_types: Vec<String>,
    pub text: Option<String>,
}

/// `FakeImageReply`.
pub enum FakeImageReply {
    Images(Images),
    Error(String),
    /// Waits for `release()` or the abort. On abort it takes `cancel_ms` before settling.
    Hold {
        cancel_ms: Option<u64>,
        on_cancelled: Option<Box<dyn Fn() + Send + Sync>>,
    },
}

impl FakeImageReply {
    pub fn images(count: usize) -> Self {
        Self::Images(Images { count: Some(count), ..Images::default() })
    }

    pub fn error(message: &str) -> Self {
        Self::Error(message.to_owned())
    }

    pub const fn hold() -> Self {
        Self::Hold { cancel_ms: None, on_cancelled: None }
    }
}

type Reply = Box<dyn Fn(&FakeImageCall, usize) -> FakeImageReply + Send + Sync>;

/// `fakeImageModels`: a registry with one always-configured provider and a counting image API. The
/// gate runs where the real registry runs it: after auth, immediately before the provider.
pub struct FakeImageModels {
    catalog: Mutex<Vec<Arc<ImageModel>>>,
    reply: Reply,
    calls: Mutex<Vec<FakeImageCall>>,
    held: Mutex<Vec<oneshot::Sender<()>>>,
    pub fail_listing: Mutex<bool>,
}

pub fn image_model(provider: &str, id: &str, name: &str, input: &[ImageModality], most: Option<u32>) -> ImageModel {
    ImageModel {
        id: id.to_owned(),
        name: name.to_owned(),
        api: "fake-images".to_owned(),
        provider: provider.to_owned(),
        base_url: "https://images.invalid".to_owned(),
        input: input.to_vec(),
        output: vec![ImageModality::Image, ImageModality::Text],
        cost: ModelCost { input: 0.5, output: 3.0, ..ModelCost::default() },
        max_images_per_request: most,
    }
}

pub const TEXT_AND_IMAGE: [ImageModality; 2] = [ImageModality::Text, ImageModality::Image];

pub fn fake_image_models() -> Arc<FakeImageModels> {
    fake_replies(|_, _| FakeImageReply::Images(Images::default()))
}

pub fn fake_replies(
    reply: impl Fn(&FakeImageCall, usize) -> FakeImageReply + Send + Sync + 'static,
) -> Arc<FakeImageModels> {
    let name = "Google: Nano Banana 2 (Gemini 3.1 Flash Image)";
    fake_catalog(vec![image_model("openrouter", &nano_banana().id, name, &TEXT_AND_IMAGE, None)], reply)
}

pub fn fake_catalog(
    catalog: Vec<ImageModel>,
    reply: impl Fn(&FakeImageCall, usize) -> FakeImageReply + Send + Sync + 'static,
) -> Arc<FakeImageModels> {
    Arc::new(FakeImageModels {
        catalog: Mutex::new(catalog.into_iter().map(Arc::new).collect()),
        reply: Box::new(reply),
        calls: Mutex::default(),
        held: Mutex::default(),
        fail_listing: Mutex::new(false),
    })
}

pub fn fake_usage(total: f64) -> Usage {
    Usage {
        input: 12.0,
        output: 1290.0,
        total_tokens: 1302.0,
        cost: UsageCost { total, ..UsageCost::default() },
        ..Usage::default()
    }
}

impl FakeImageModels {
    pub fn calls(&self) -> Vec<FakeImageCall> {
        self.calls.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    pub fn release(&self) {
        for held in self.held.lock().unwrap().drain(..) {
            // A request that was stopped meanwhile no longer listens.
            held.send(()).ok();
        }
    }

    /// Empties the catalog, as removing the provider does.
    pub fn remove_models(&self) {
        self.catalog.lock().unwrap().clear();
    }

    fn reply_images(&self, model: &ImageModel, images: &Images) -> AssistantImages {
        let call = self.count();
        let mut output: Vec<ImagesItem> = (0..images.count.unwrap_or(1))
            .map(|index| {
                let seed = u16::try_from(call * 10 + index).unwrap();
                ImagesItem::Image(ImageContent {
                    mime_type: images.mime_types.get(index).cloned().unwrap_or_else(|| "image/png".to_owned()),
                    data: images.data.clone().unwrap_or_else(|| STANDARD.encode(png_bytes(16, 16, seed))),
                })
            })
            .collect();
        output.extend(images.text.clone().map(ImagesItem::Text));
        AssistantImages {
            output,
            usage: Some(fake_usage(0.039)),
            response_id: Some(format!("fake-{call}")),
            ..AssistantImages::empty(model, 0)
        }
    }
}

#[async_trait]
impl ImageModels for FakeImageModels {
    async fn get_available(
        &self,
        provider: Option<&str>,
        signal: &AbortSignal,
    ) -> Result<Vec<Arc<ImageModel>>, ImageRuntimeError> {
        signal.check()?;
        if *self.fail_listing.lock().unwrap() {
            return Err(ImageRuntimeError::Unexpected("registry failed".to_owned()));
        }
        let catalog = self.catalog.lock().unwrap();
        Ok(catalog.iter().filter(|model| provider.is_none_or(|provider| provider == model.provider)).cloned().collect())
    }

    fn get_model(&self, provider: &str, id: &str) -> Option<Arc<ImageModel>> {
        self.catalog.lock().unwrap().iter().find(|model| model.provider == provider && model.id == id).cloned()
    }

    async fn generate_images(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> AssistantImages {
        if let Some(gate) = &options.before_dispatch
            && let Err(message) = gate()
        {
            return AssistantImages::failed(model, 0, message, false);
        }
        let texts = context.input.iter().filter_map(|item| match item {
            ImagesItem::Text(text) => Some(text.as_str()),
            ImagesItem::Image(_) => None,
        });
        let call = FakeImageCall {
            prompt: texts.collect(),
            references: context.input.iter().filter(|item| matches!(item, ImagesItem::Image(_))).count(),
            options: options.clone(),
        };
        let index = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(call.clone());
            calls.len() - 1
        };
        match (self.reply)(&call, index) {
            FakeImageReply::Images(images) => self.reply_images(model, &images),
            FakeImageReply::Error(message) => AssistantImages {
                stop_reason: StopReason::Error,
                error_message: Some(message),
                usage: Some(fake_usage(0.0)),
                ..AssistantImages::empty(model, 0)
            },
            FakeImageReply::Hold { cancel_ms, on_cancelled } => {
                let (release, released) = oneshot::channel();
                self.held.lock().unwrap().push(release);
                if options.signal.race(released).await.is_ok() {
                    return self.reply_images(model, &Images::default());
                }
                if let Some(wait) = cancel_ms {
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    if let Some(told) = &on_cancelled {
                        told();
                    }
                }
                AssistantImages::failed(model, 0, "Request aborted.", true)
            }
        }
    }
}

/// `until`: polls the real state until it holds.
pub async fn until(label: &str, condition: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("Timed out waiting for {label}.");
}

pub fn file_names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// The document file of a workflow stored under `root`.
pub fn document_file(root: &TempRoot, id: &str) -> PathBuf {
    root.path().join("create-images/workflows").join(format!("{id}.json"))
}

/// Two ends of a held operation.
#[derive(Clone, Default)]
pub struct Gate {
    reached: CancellationToken,
    open: CancellationToken,
}

impl Gate {
    /// Says it got here, then waits for [`Self::open`].
    pub async fn pass(&self) {
        self.reached.cancel();
        self.open.cancelled().await;
    }

    pub async fn reached(&self) {
        tokio::time::timeout(Duration::from_secs(30), self.reached.cancelled()).await.unwrap();
    }

    pub fn open(&self) {
        self.open.cancel();
    }
}

type Hook<T> = Option<Box<dyn Fn() -> T + Send + Sync>>;
type HolderHook = Box<dyn Fn(&StudioAssetHolder) -> bool + Send + Sync>;
/// Decides what a file operation on a path does.
pub type PathHook<T> = Box<dyn Fn(&Path) -> T + Send + Sync>;

/// The real asset store, with chosen operations replaced.
pub struct HookedAssets {
    pub inner: Arc<StudioAssetStore>,
    pub reads: Mutex<Vec<String>>,
    pub retained: Mutex<Vec<String>>,
    pub put_fails: Hook<StudioAssetStoreError>,
    pub retain_fails: bool,
    pub release_all_fails: Option<HolderHook>,
    pub usage: Hook<StudioAssetUsage>,
    pub collect: Hook<StudioAssetGcResult>,
    pub lists_holders: bool,
}

impl HookedAssets {
    pub fn new(assets: &Assets) -> Self {
        Self {
            inner: Arc::clone(&assets.0),
            reads: Mutex::default(),
            retained: Mutex::default(),
            put_fails: None,
            retain_fails: false,
            release_all_fails: None,
            usage: None,
            collect: None,
            lists_holders: true,
        }
    }
}

fn unavailable(message: &str) -> StudioAssetStoreError {
    StudioAssetStoreError::Other(message.to_owned())
}

impl ImageAssets for HookedAssets {
    fn status(&self) -> StudioAssetStoreStatus {
        self.inner.status()
    }

    fn get(&self, asset_id: &str) -> AssetResult<Option<StudioAssetRecord>> {
        self.inner.get(asset_id)
    }

    fn usage(&self) -> AssetResult<StudioAssetUsage> {
        self.usage.as_ref().map_or_else(|| self.inner.usage(), |usage| Ok(usage()))
    }

    fn read(&self, asset_id: &str) -> AssetResult<StudioAssetReadOutput> {
        self.reads.lock().unwrap().push(asset_id.to_owned());
        self.inner.read(asset_id)
    }

    fn put(&self, bytes: &[u8], declared_mime_type: Option<&str>) -> AssetResult<StudioAssetRecord> {
        match &self.put_fails {
            Some(fails) => Err(fails()),
            None => self.inner.put(PutStudioAssetInput { bytes, declared_mime_type }),
        }
    }

    fn retain(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()> {
        if self.retain_fails {
            return Err(unavailable("holder table unavailable"));
        }
        self.retained.lock().unwrap().extend_from_slice(asset_ids);
        self.inner.retain(holder, asset_ids)
    }

    fn release(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()> {
        self.inner.release(holder, asset_ids)
    }

    fn release_all_for_holder(&self, holder: &StudioAssetHolder) -> AssetResult<()> {
        if self.release_all_fails.as_ref().is_some_and(|fails| fails(holder)) {
            return Err(unavailable("holder write failed"));
        }
        self.inner.release_all_for_holder(holder).map(|_| ())
    }

    fn replace_holder(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()> {
        self.inner.replace_holder(holder, asset_ids)
    }

    fn holders(&self, asset_id: &str) -> AssetResult<Vec<StudioAssetHolder>> {
        self.inner.holders(asset_id)
    }

    fn holder_ids(&self, kind: StudioAssetHolderKind) -> AssetResult<Option<Vec<String>>> {
        if self.lists_holders { self.inner.holder_ids(kind).map(Some) } else { Ok(None) }
    }

    fn collect_garbage(&self) -> AssetResult<StudioAssetGcResult> {
        self.collect.as_ref().map_or_else(|| self.inner.collect_garbage(), |collect| Ok(collect()))
    }
}

/// What a [`HookedLedger`] is about to do.
pub enum LedgerCall<'a> {
    Claim { run_id: &'a str },
    FinishAttempts(&'a [AttemptFinish]),
    FinishRun,
    TerminateRun,
    Snapshot,
    RequestCancel,
    DeleteWorkflowRuns,
    Other,
}

type LedgerHook = Box<dyn Fn(&LedgerCall<'_>) -> LedgerResult<()> + Send + Sync>;

/// The real ledger. `before` may fail a call, as a failing disk would; the time spent inside is
/// added up.
pub struct HookedLedger {
    pub inner: Arc<ImageRunLedger>,
    pub before: LedgerHook,
    /// Attempts of this node are never recorded: a lost write.
    pub loses: Option<&'static str>,
    pub clock: SystemClock,
    pub spent: Mutex<Duration>,
}

pub fn disk_full<T>() -> LedgerResult<T> {
    Err(ImageRunLedgerError::Other("disk full".to_owned()))
}

impl HookedLedger {
    pub fn new(
        inner: &Arc<ImageRunLedger>,
        before: impl Fn(&LedgerCall<'_>) -> LedgerResult<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: Arc::clone(inner),
            before: Box::new(before),
            loses: None,
            clock: SystemClock::new(),
            spent: Mutex::default(),
        }
    }

    pub fn spent(&self) -> Duration {
        *self.spent.lock().unwrap()
    }

    fn call<T>(&self, call: &LedgerCall<'_>, work: impl FnOnce(&ImageRunLedger) -> LedgerResult<T>) -> LedgerResult<T> {
        (self.before)(call)?;
        let started = self.clock.monotonic();
        let result = work(&self.inner);
        *self.spent.lock().unwrap() += self.clock.monotonic().saturating_sub(started);
        result
    }
}

impl RunRecords for HookedLedger {
    fn claim_provider_request(
        &self,
        run_id: &str,
        node_id: &str,
        variant: u32,
        prompt: Option<&str>,
    ) -> LedgerResult<bool> {
        self.call(&LedgerCall::Claim { run_id }, |l| l.claim_provider_request(run_id, node_id, variant, prompt))
    }

    fn finish_attempts(&self, updates: &[AttemptFinish]) -> LedgerResult<()> {
        let kept: Vec<_> =
            updates.iter().filter(|update| Some(update.node_id.as_str()) != self.loses).cloned().collect();
        self.call(&LedgerCall::FinishAttempts(updates), |l| l.finish_attempts(&kept))
    }

    fn finish_run(&self, run_id: &str, state: RunState, end_reason: Option<&str>) -> LedgerResult<()> {
        self.call(&LedgerCall::FinishRun, |l| l.finish_run(run_id, state, end_reason))
    }

    fn terminate_run(&self, run_id: &str, state: StepState, end_reason: &str) -> LedgerResult<()> {
        self.call(&LedgerCall::TerminateRun, |l| l.terminate_run(run_id, state, end_reason))
    }

    fn snapshot(&self, run_id: &str) -> LedgerResult<Option<RunRecord>> {
        self.call(&LedgerCall::Snapshot, |l| l.snapshot(run_id))
    }
}

impl ExportRecords for HookedLedger {
    fn export_path(&self, asset_id: &str) -> LedgerResult<Option<String>> {
        self.call(&LedgerCall::Other, |l| l.export_path(asset_id))
    }

    fn export_paths(&self) -> LedgerResult<HashMap<String, String>> {
        self.call(&LedgerCall::Other, ExportRecords::export_paths)
    }

    fn record_export(&self, asset_id: &str, path: &str) -> LedgerResult<()> {
        self.call(&LedgerCall::Other, |l| l.record_export(asset_id, path))
    }
}

impl RunHistory for HookedLedger {
    fn create_run(&self, input: &CreateRunInput) -> LedgerResult<()> {
        self.call(&LedgerCall::Other, |l| l.create_run(input))
    }

    fn request_cancel(&self, run_id: &str) -> LedgerResult<()> {
        self.call(&LedgerCall::RequestCancel, |l| l.request_cancel(run_id))
    }

    fn latest_run_id(&self, workflow_id: &str) -> LedgerResult<Option<String>> {
        self.call(&LedgerCall::Other, |l| l.latest_run_id(workflow_id))
    }

    fn list_runs(&self, workflow_id: &str, limit: usize) -> LedgerResult<Vec<RunSummary>> {
        self.call(&LedgerCall::Other, |l| l.list_runs(workflow_id, limit))
    }

    fn latest_outputs(&self, workflow_id: &str) -> LedgerResult<BTreeMap<String, Vec<OutputRef>>> {
        self.call(&LedgerCall::Other, |l| l.latest_outputs(workflow_id))
    }

    fn latest_output_sequence(&self, workflow_id: &str) -> LedgerResult<BTreeMap<String, i64>> {
        self.call(&LedgerCall::Other, |l| l.latest_output_sequence(workflow_id))
    }

    fn image_asset_ids(&self) -> LedgerResult<BTreeMap<String, Vec<String>>> {
        self.call(&LedgerCall::Other, RunHistory::image_asset_ids)
    }

    fn run_asset_ids(&self) -> LedgerResult<BTreeMap<String, Vec<String>>> {
        self.call(&LedgerCall::Other, RunHistory::run_asset_ids)
    }

    fn generated_attempts(&self, workflow_id: Option<&str>, limit: usize) -> LedgerResult<Vec<GeneratedAttempt>> {
        self.call(&LedgerCall::Other, |l| l.generated_attempts(workflow_id, limit))
    }

    fn generated_asset(&self, asset_id: &str) -> LedgerResult<Option<GeneratedAsset>> {
        self.call(&LedgerCall::Other, |l| l.generated_asset(asset_id))
    }

    fn generated_assets(&self, asset_ids: &[String]) -> LedgerResult<HashMap<String, GeneratedAsset>> {
        self.call(&LedgerCall::Other, |l| l.generated_assets(asset_ids))
    }

    fn interrupt_in_flight(&self) -> LedgerResult<Vec<String>> {
        self.call(&LedgerCall::Other, RunHistory::interrupt_in_flight)
    }

    fn prune_runs(&self, keep: usize) -> LedgerResult<Vec<String>> {
        self.call(&LedgerCall::Other, |l| l.prune_runs(keep))
    }

    fn delete_workflow_runs(&self, workflow_id: &str) -> LedgerResult<Vec<String>> {
        self.call(&LedgerCall::DeleteWorkflowRuns, |l| l.delete_workflow_runs(workflow_id))
    }

    fn close(&self) {
        self.inner.close();
    }
}

/// How a write into a file goes.
pub enum Write {
    Whole,
    /// Stops after this many bytes until the gate opens.
    Held(usize, Gate),
    /// The disk fills up after this many bytes.
    Cut(usize),
}

/// The real file system, with chosen operations failing or held.
#[derive(Default)]
pub struct HookedFs {
    /// Every operation fails with `EACCES`.
    pub denied: bool,
    pub create: Option<PathHook<io::Result<()>>>,
    pub create_gate: Option<Gate>,
    pub write: Option<PathHook<Write>>,
    pub no_links: bool,
    pub rename_gate: Option<Gate>,
}

pub fn io_error(errno: rustix::io::Errno) -> io::Error {
    io::Error::from_raw_os_error(errno.raw_os_error())
}

impl HookedFs {
    fn check(&self) -> io::Result<()> {
        if self.denied { Err(io_error(rustix::io::Errno::ACCESS)) } else { Ok(()) }
    }
}

struct HookedFile(Box<dyn ExportFile>, Write);

#[async_trait]
impl ExportFile for HookedFile {
    async fn write_file(&mut self, data: &[u8]) -> io::Result<()> {
        match &self.1 {
            Write::Whole => self.0.write_file(data).await,
            Write::Held(first, gate) => {
                self.0.write_file(&data[..*first]).await?;
                gate.pass().await;
                self.0.write_file(&data[*first..]).await
            }
            Write::Cut(first) => {
                self.0.write_file(&data[..*first]).await?;
                Err(io_error(rustix::io::Errno::NOSPC))
            }
        }
    }

    async fn close(&mut self) -> io::Result<()> {
        self.0.close().await
    }
}

#[async_trait]
impl ExportFileSystem for HookedFs {
    async fn mkdir(&self, target: &Path) -> io::Result<()> {
        self.check()?;
        NativeExportFileSystem.mkdir(target).await
    }

    async fn create_new(&self, target: &Path) -> io::Result<Box<dyn ExportFile>> {
        self.check()?;
        if let Some(create) = &self.create {
            create(target)?;
        }
        if let Some(gate) = &self.create_gate {
            gate.pass().await;
        }
        let file = NativeExportFileSystem.create_new(target).await?;
        Ok(Box::new(HookedFile(file, self.write.as_ref().map_or(Write::Whole, |write| write(target)))))
    }

    async fn link(&self, existing: &Path, new: &Path) -> io::Result<()> {
        self.check()?;
        if self.no_links {
            return Err(io_error(rustix::io::Errno::NOTSUP));
        }
        NativeExportFileSystem.link(existing, new).await
    }

    async fn rename(&self, old: &Path, new: &Path) -> io::Result<()> {
        self.check()?;
        if let Some(gate) = &self.rename_gate {
            gate.pass().await;
        }
        NativeExportFileSystem.rename(old, new).await
    }

    async fn read_dir(&self, target: &Path) -> io::Result<Vec<String>> {
        self.check()?;
        NativeExportFileSystem.read_dir(target).await
    }

    async fn remove(&self, target: &Path) -> io::Result<()> {
        NativeExportFileSystem.remove(target).await
    }

    async fn is_file(&self, target: &Path) -> bool {
        !self.denied && NativeExportFileSystem.is_file(target).await
    }
}

/// Every file below `root`, sorted.
pub fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else { return files };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() { files.extend(files_under(&path)) } else { files.push(path) }
    }
    files.sort();
    files
}

/// `providerLabel: () => "OpenRouter"`, and every other port option left out.
pub struct OpenRouterHost;

impl ImagePortHost for OpenRouterHost {
    fn provider_label(&self, _: &str) -> String {
        "OpenRouter".to_owned()
    }
}
