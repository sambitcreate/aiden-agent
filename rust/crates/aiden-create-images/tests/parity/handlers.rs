//! port-of: main/handlers/create-images/handlers.test.ts

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_create_images::handlers::{
    ChannelInput, CreateImagesFileActions, CreateImagesHandlerDependencies, CreateImagesHandlers, CreateImagesOwner,
    CreateImagesServiceSource, IMAGE_WORKFLOW_CHANNELS, ImageWorkflowError, ImageWorkflowReply, read_picked_image,
};
use aiden_create_images::image_port::create_image_generation_port;
use aiden_create_images::ipc_types::{
    DeleteWorkflowFailure, GalleryItem, GetRunResponse, GetWorkflowResponse, ImageActionFailure, ImageActionResponse,
    ImportImageResponse, ListRunsResponse, ListWorkflowsResponse, MutateWorkflowResponse, PrepareRunResponse,
    SaveWorkflowResponse, StartRunError, StartRunResponse,
};
use aiden_create_images::port::{
    ImageGenerationPort, ImageGenerationPreflight, ImageGenerationRequest, ImageModelOption,
};
use aiden_create_images::run_types::{ImageMediaType, ImageRunConsentPlan, RunScope, RunState};
use aiden_create_images::runtime::{
    CreateImagesRuntime, CreateImagesRuntimeOptions, CreateImagesServices, CreateImagesUnavailableError,
};
use aiden_create_images::schema::{ImageNodeType, WorkflowDocV1, WorkflowNodeData};
use aiden_image_generation::abort::{AbortError, AbortSignal};
use aiden_json::{Value, json};
use aiden_studio::{
    InvalidationUnsubscribe, ResolvedStudioAssetGrant, StudioAssetGrantOwner, StudioAssetGrants, StudioAssetRendition,
    studio_asset_grant_token,
};
use aiden_testkit::TempRoot;
use async_trait::async_trait;
use pretty_assertions::assert_eq;

use crate::support::{
    Assets, FakeImageModels, FakeImageReply, Gate, HookedFs, OpenRouterHost, PathHook, Write, fake_image_models,
    fake_replies, file_names, files_under, image_input, io_error, nano_banana, png_bytes, until,
};

const FOREIGN_OWNER: &str = "Images can only be used from the active Aiden window.";
const INVALID: &str = "Invalid Create Images request.";
const DOWNLOADS: &str = "/fake-home/Downloads";

struct Document(&'static str);

impl StudioAssetGrantOwner for Document {
    fn id(&self) -> u64 {
        1
    }

    fn document_id(&self) -> &str {
        self.0
    }

    fn is_destroyed(&self) -> bool {
        false
    }

    fn on_invalidated(&self, _: Box<dyn Fn() + Send + Sync>) -> InvalidationUnsubscribe {
        Box::new(|| {})
    }
}

#[derive(Debug, Clone, PartialEq)]
enum FileCall {
    SaveDialog(PathBuf, ImageMediaType),
    FolderDialog(PathBuf),
    Copy(Vec<u8>),
    Show(PathBuf),
    OpenFolder(PathBuf),
    Drag(PathBuf),
}

#[derive(Default)]
struct Answers {
    picked: Option<Vec<u8>>,
    save_path: Option<PathBuf>,
    folder: Option<PathBuf>,
    copy_fails: bool,
}

/// Records every system-side file action; the dialogs answer with whatever the test sets.
#[derive(Default)]
struct FakeFiles {
    calls: Mutex<Vec<FileCall>>,
    picks: Mutex<usize>,
    answers: Mutex<Answers>,
}

impl FakeFiles {
    fn record(&self, call: FileCall) {
        self.calls.lock().unwrap().push(call);
    }

    fn calls(&self) -> Vec<FileCall> {
        self.calls.lock().unwrap().clone()
    }

    fn last(&self) -> FileCall {
        self.calls().pop().unwrap()
    }

    fn answer(&self, set: impl FnOnce(&mut Answers)) {
        set(&mut self.answers.lock().unwrap());
    }
}

#[async_trait]
impl CreateImagesFileActions for FakeFiles {
    async fn pick_image(&self, _: &CreateImagesOwner) -> Result<Option<Vec<u8>>, String> {
        *self.picks.lock().unwrap() += 1;
        Ok(self.answers.lock().unwrap().picked.clone())
    }

    async fn choose_save_path(
        &self,
        _: &CreateImagesOwner,
        default_path: &Path,
        media_type: ImageMediaType,
    ) -> Result<Option<PathBuf>, String> {
        self.record(FileCall::SaveDialog(default_path.to_owned(), media_type));
        Ok(self.answers.lock().unwrap().save_path.clone())
    }

    fn downloads_folder(&self) -> PathBuf {
        PathBuf::from(DOWNLOADS)
    }

    async fn choose_folder(&self, _: &CreateImagesOwner, default_path: &Path) -> Result<Option<PathBuf>, String> {
        self.record(FileCall::FolderDialog(default_path.to_owned()));
        Ok(self.answers.lock().unwrap().folder.clone())
    }

    async fn copy_image(&self, bytes: Vec<u8>) -> bool {
        self.record(FileCall::Copy(bytes));
        !self.answers.lock().unwrap().copy_fails
    }

    fn show_item_in_folder(&self, file: &Path) {
        self.record(FileCall::Show(file.to_owned()));
    }

    async fn open_folder(&self, folder: &Path) -> Result<(), String> {
        self.record(FileCall::OpenFolder(folder.to_owned()));
        Ok(())
    }

    fn start_drag(&self, _: &CreateImagesOwner, file: &Path) {
        self.record(FileCall::Drag(file.to_owned()));
    }
}

/// Handlers may read the provider catalog and nothing else: generation is reachable only through the
/// coordinator's start, which consumes the consent and claims the ledger first.
struct ListModelsOnly(Arc<dyn ImageGenerationPort>);

#[async_trait]
impl ImageGenerationPort for ListModelsOnly {
    async fn list_models(&self, signal: Option<&AbortSignal>) -> Result<Vec<ImageModelOption>, AbortError> {
        self.0.list_models(signal).await
    }

    async fn preflight(&self, _: ImageGenerationRequest) -> ImageGenerationPreflight {
        panic!("The handler reached the image port through preflight.");
    }
}

struct Guarded(CreateImagesRuntime);

#[async_trait]
impl CreateImagesServiceSource for Guarded {
    async fn services(&self) -> Result<Arc<CreateImagesServices>, CreateImagesUnavailableError> {
        let services = self.0.services()?;
        let port = Arc::new(ListModelsOnly(Arc::clone(&services.port)));
        Ok(Arc::new(CreateImagesServices { port, ..(*services).clone() }))
    }
}

/// The payload of a successful answer.
macro_rules! answer {
    ($reply:expr, $kind:ident) => {
        match $reply {
            Ok(ImageWorkflowReply::$kind(value)) => value,
            other => panic!("expected {}: {other:?}", stringify!($kind)),
        }
    };
}

type Reply = Result<ImageWorkflowReply, ImageWorkflowError>;

struct Env {
    handlers: CreateImagesHandlers,
    fake: Arc<FakeImageModels>,
    files: Arc<FakeFiles>,
    runtime: CreateImagesRuntime,
    grants: StudioAssetGrants,
    window_a: CreateImagesOwner,
    window_b: CreateImagesOwner,
    save_root: PathBuf,
    assets: Assets,
    root: TempRoot,
}

impl Env {
    async fn new() -> Self {
        Self::with(fake_image_models(), HookedFs::default()).await
    }

    async fn holding() -> Self {
        Self::with(fake_replies(|_, _| FakeImageReply::hold()), HookedFs::default()).await
    }

    async fn with(fake: Arc<FakeImageModels>, export_fs: HookedFs) -> Self {
        let root = TempRoot::new();
        let save_root = root.path().join("Pictures/Aiden/Create Images");
        let assets = Assets::open(&root.path().join("assets"));
        let (folder, saves, models) = (root.path().join("create-images"), save_root.clone(), Arc::clone(&fake));
        let runtime = CreateImagesRuntime::new(CreateImagesRuntimeOptions {
            save_root: Some(Arc::new(move || saves.clone())),
            export_fs: Arc::new(export_fs),
            ..CreateImagesRuntimeOptions::new(
                move || folder.clone(),
                Arc::clone(&assets.0) as _,
                move || create_image_generation_port(Arc::clone(&models) as _, Arc::new(OpenRouterHost)),
            )
        });
        assert!(runtime.initialize(true, Arc::new(|error| panic!("{error}"))).await);
        let (files, grants) = (Arc::new(FakeFiles::default()), StudioAssetGrants::new());
        let handlers = CreateImagesHandlers::new(CreateImagesHandlerDependencies {
            enabled: true,
            services: Arc::new(Guarded(runtime.clone())),
            grants: grants.clone(),
            files: Arc::clone(&files) as _,
        });
        let [window_a, window_b] = ["doc-a", "doc-b"].map(|id| CreateImagesOwner::new(Arc::new(Document(id))));
        Self { handlers, fake, files, runtime, grants, window_a, window_b, save_root, assets, root }
    }

    async fn ask(&self, name: &str, request: Value) -> Reply {
        self.ask_from(&self.window_a, name, request).await
    }

    async fn ask_from(&self, owner: &CreateImagesOwner, name: &str, request: Value) -> Reply {
        self.handlers.invoke(&format!("imageWorkflows:{name}"), Some(owner), request.into()).await
    }

    async fn idle(&self) {
        self.runtime.services().unwrap().coordinator.when_idle().await;
    }

    async fn end(self) {
        self.fake.release();
        self.idle().await;
        self.runtime.shutdown("test-end").await;
    }

    async fn workflow(&self, id: &str) -> GetWorkflowResponse {
        *answer!(self.ask("get", json!({ "workflowId": id })).await, Workflow)
    }

    async fn list(&self) -> ListWorkflowsResponse {
        answer!(self.ask("list", json!({})).await, Workflows)
    }

    async fn save(&self, doc: &WorkflowDocV1, document: &WorkflowDocV1) -> SaveWorkflowResponse {
        let document = aiden_json::to_value(document).unwrap();
        let request = json!({ "workflowId": doc.id, "baseRevision": doc.revision, "document": document });
        answer!(self.ask("save", request).await, Saved)
    }

    /// Saves an edit of `doc` and returns the stored document.
    async fn edit(&self, doc: &WorkflowDocV1, edit: impl FnOnce(&mut WorkflowDocV1)) -> WorkflowDocV1 {
        let mut next = doc.clone();
        edit(&mut next);
        assert!(self.save(doc, &next).await.ok());
        self.workflow(&doc.id).await.workflow
    }

    async fn create(&self, template: &str) -> WorkflowDocV1 {
        *answer!(self.ask("create", json!({ "template": template })).await, Created)
    }

    async fn starter(&self, text: &str) -> WorkflowDocV1 {
        let mut doc = self.create("starter").await;
        let created = doc.clone();
        for node in &mut doc.nodes {
            if let WorkflowNodeData::Prompt { text: prompt } = &mut node.data {
                *prompt = text.to_owned();
            }
        }
        assert_eq!(self.save(&created, &doc).await, SaveWorkflowResponse::Saved { revision: 2 });
        self.workflow(&doc.id).await.workflow
    }

    async fn import_bytes(&self, mime_type: &str, data: Vec<u8>) -> Reply {
        let value = json!({ "source": "bytes", "name": "ref.png", "mimeType": mime_type });
        let input = ChannelInput { value: Some(value), data: Some(data) };
        self.handlers.invoke("imageWorkflows:import-image", Some(&self.window_a), input).await
    }

    /// Imports a PNG and returns its asset id.
    async fn import(&self, width: u32, height: u32, seed: u16) -> String {
        match answer!(self.import_bytes("image/png", png_bytes(width, height, seed)).await, Imported) {
            ImportImageResponse::Imported { asset_id, .. } => asset_id,
            ImportImageResponse::Cancelled => panic!("cancelled"),
        }
    }

    async fn prepare(&self, doc: &WorkflowDocV1, scope: Value) -> Reply {
        self.ask("prepare-run", json!({ "workflowId": doc.id, "revision": doc.revision, "scope": scope })).await
    }

    async fn plan(&self, doc: &WorkflowDocV1, scope: Value) -> ImageRunConsentPlan {
        match answer!(self.prepare(doc, scope).await, Prepared) {
            PrepareRunResponse::Plan(plan) => plan,
            PrepareRunResponse::Issues(issues) => panic!("{issues:?}"),
        }
    }

    async fn start(&self, consent_id: &str) -> StartRunResponse {
        answer!(self.ask("start-run", json!({ "consentId": consent_id })).await, Started)
    }

    /// Approves and starts a run of `scope`; returns its id.
    async fn run(&self, doc: &WorkflowDocV1, scope: Value) -> String {
        let plan = self.plan(doc, scope).await;
        self.start(&plan.consent_id).await.unwrap()
    }

    /// Runs a new workflow to its end.
    async fn generate(&self, text: &str, title: Option<&str>) -> (WorkflowDocV1, String) {
        let mut doc = self.starter(text).await;
        if let Some(title) = title {
            let request = json!({ "op": "rename", "workflowId": doc.id, "title": title });
            assert!(answer!(self.ask("mutate", request).await, Mutated).ok);
            doc = self.workflow(&doc.id).await.workflow;
        }
        let run_id = self.run(&doc, all()).await;
        self.idle().await;
        (doc, run_id)
    }

    async fn get_run(&self, request: Value) -> GetRunResponse {
        *answer!(self.ask("get-run", request).await, Run)
    }

    async fn run_ids(&self, doc: &WorkflowDocV1) -> Vec<String> {
        let reply = self.ask("list-runs", json!({ "workflowId": doc.id, "limit": 5 })).await;
        let ListRunsResponse { runs } = answer!(reply, Runs);
        runs.into_iter().map(|run| run.run_id).collect()
    }

    async fn gallery(&self, request: Value) -> Vec<GalleryItem> {
        answer!(self.ask("gallery", request).await, Gallery).items
    }

    async fn action(&self, request: Value) -> ImageActionResponse {
        answer!(self.ask("image-action", request).await, Action)
    }

    async fn act(&self, op: &str, asset_id: &str) -> ImageActionResponse {
        self.action(json!({ "op": op, "assetId": asset_id })).await
    }

    async fn delete(&self, doc: &WorkflowDocV1) -> MutateWorkflowResponse {
        answer!(self.ask("mutate", json!({ "op": "delete", "workflowId": doc.id })).await, Mutated)
    }

    fn saved_files(&self) -> Vec<PathBuf> {
        files_under(&self.save_root)
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.root.path().join(name);
        fs::create_dir(&folder).unwrap();
        folder
    }

    fn stored(&self, asset_id: &str) -> Vec<u8> {
        self.assets.0.read(asset_id).unwrap().bytes
    }

    fn resolve(&self, url: &str) -> Option<ResolvedStudioAssetGrant> {
        self.grants.resolve(&studio_asset_grant_token(url).unwrap_or_default())
    }
}

fn all() -> Value {
    json!({ "kind": "all" })
}

fn node_id(doc: &WorkflowDocV1, kind: ImageNodeType) -> String {
    doc.nodes.iter().find(|node| node.node_type() == kind).unwrap().id.clone()
}

fn refused(reason: ImageActionFailure) -> ImageActionResponse {
    ImageActionResponse::refused(reason)
}

fn said(reason: ImageActionFailure, message: &str) -> ImageActionResponse {
    ImageActionResponse::Refused { reason, message: Some(message.to_owned()), saved_id: None }
}

fn url_of(response: ImageActionResponse) -> String {
    match response {
        ImageActionResponse::Done { url: Some(url), .. } => url,
        other => panic!("{other:?}"),
    }
}

fn base_name(file: &Path) -> &str {
    file.file_name().unwrap().to_str().unwrap()
}

#[track_caller]
fn error(reply: Reply) -> String {
    reply.unwrap_err().to_string()
}

/// ts: the inventory is exactly the fourteen ADR channels, and the flag gates all of them
#[tokio::test]
async fn the_inventory_is_the_fourteen_channels_and_the_flag_gates_them() {
    let env = Env::new().await;
    let mut channels: Vec<&str> =
        env.handlers.channels().iter().map(|channel| channel.strip_prefix("imageWorkflows:").unwrap()).collect();
    channels.sort_unstable();
    let expected = [
        "cancel-run",
        "create",
        "gallery",
        "get",
        "get-run",
        "image-action",
        "import-image",
        "list",
        "list-models",
        "list-runs",
        "mutate",
        "prepare-run",
        "save",
        "start-run",
    ];
    assert_eq!(channels, expected);
    let off = CreateImagesHandlers::new(CreateImagesHandlerDependencies {
        enabled: false,
        services: Arc::new(env.runtime.clone()),
        grants: StudioAssetGrants::new(),
        files: Arc::new(FakeFiles::default()),
    });
    assert_eq!(off.channels().len(), 0);
    for channel in IMAGE_WORKFLOW_CHANNELS {
        assert!(off.invoke(channel, Some(&env.window_a), json!({}).into()).await.is_err(), "{channel}");
    }
    env.end().await;
}

/// ts: every channel rejects unexpected fields before touching storage
#[tokio::test]
async fn every_channel_rejects_unexpected_fields() {
    let env = Env::new().await;
    for channel in IMAGE_WORKFLOW_CHANNELS {
        let reply = env.handlers.invoke(channel, Some(&env.window_a), json!({ "unexpected": true }).into()).await;
        assert_eq!(error(reply), INVALID, "{channel}");
    }
    assert_eq!(env.list().await, ListWorkflowsResponse::default());
    assert_eq!(env.fake.count(), 0);
    env.end().await;
}

/// ts: every channel refuses a valid request from a document that is not an Aiden window, and changes nothing
#[tokio::test]
async fn every_channel_refuses_a_foreign_document() {
    let env = Env::holding().await;
    let doc = env.starter("A red bicycle").await;
    let generate = node_id(&doc, ImageNodeType::GenerateImage);
    let plan = env.plan(&doc, all()).await;
    let edited = aiden_json::to_value(&WorkflowDocV1 { title: "Renamed by a stranger".to_owned(), ..doc.clone() });
    let edited = edited.unwrap();
    // Each request is one the owning window could send successfully, so only the owner check can refuse it.
    let valid: BTreeMap<&str, Value> = BTreeMap::from([
        ("list", json!({})),
        ("create", json!({ "template": "starter", "title": "Planted" })),
        ("get", json!({ "workflowId": doc.id })),
        ("save", json!({ "workflowId": doc.id, "baseRevision": doc.revision, "document": edited })),
        ("mutate", json!({ "op": "duplicate", "workflowId": doc.id })),
        ("list-models", json!({})),
        ("import-image", json!({ "source": "bytes", "name": "x.png", "mimeType": "image/png" })),
        (
            "prepare-run",
            json!({
                "workflowId": doc.id,
                "revision": doc.revision,
                "scope": { "kind": "node-only", "nodeId": generate }
            }),
        ),
        ("start-run", json!({ "consentId": plan.consent_id })),
        ("cancel-run", json!({ "runId": "a-run-that-does-not-exist" })),
        ("get-run", json!({ "workflowId": doc.id })),
        ("list-runs", json!({ "workflowId": doc.id, "limit": 5 })),
        ("gallery", json!({})),
        ("image-action", json!({ "op": "reveal-folder" })),
    ]);
    assert_eq!(valid.len(), IMAGE_WORKFLOW_CHANNELS.len());
    let before = env.list().await;
    let usage = env.assets.0.usage().unwrap();
    for (name, value) in valid {
        let data = (name == "import-image").then(|| png_bytes(6, 6, 3));
        let input = ChannelInput { value: Some(value), data };
        let reply = env.handlers.invoke(&format!("imageWorkflows:{name}"), None, input).await;
        assert_eq!(error(reply), FOREIGN_OWNER, "{name}");
    }
    let picking = json!({ "source": "dialog" });
    let reply = env.handlers.invoke("imageWorkflows:import-image", None, picking.into()).await;
    assert_eq!(error(reply), FOREIGN_OWNER);
    assert_eq!(*env.files.picks.lock().unwrap(), 0);
    assert_eq!(env.files.calls(), []);
    assert_eq!(env.list().await, before);
    assert_eq!(env.workflow(&doc.id).await.workflow, doc);
    assert_eq!(env.assets.0.usage().unwrap(), usage);
    assert_eq!(env.run_ids(&doc).await, Vec::<String>::new());
    assert_eq!(env.fake.count(), 0);
    // The owning window's consent survived the foreign attempts and still starts exactly one request.
    env.start(&plan.consent_id).await.unwrap();
    until("the held request", || env.fake.count() == 1).await;
    env.end().await;
}

/// ts: create defaults the Generate node to Nano Banana 2, and get returns document-bound image URLs
#[tokio::test]
async fn create_defaults_the_model_and_get_returns_document_bound_urls() {
    let env = Env::new().await;
    let generates = |doc: &WorkflowDocV1| {
        doc.nodes.iter().find(|node| node.node_type() == ImageNodeType::GenerateImage).unwrap().data.clone()
    };
    let doc = env.starter("A red bicycle").await;
    assert_eq!(generates(&doc), WorkflowNodeData::GenerateImage { model: Some(nano_banana()), count: 1 });

    let imported = answer!(env.import_bytes("image/png", png_bytes(20, 10, 4)).await, Imported);
    let ImportImageResponse::Imported { asset_id, width, height, mime_type, .. } = imported else {
        panic!("cancelled")
    };
    assert_eq!((width, height, mime_type), (20, 10, ImageMediaType::Png));
    env.edit(&doc, |doc| doc.nodes.push(image_input("in", &asset_id))).await;
    let loaded = env.workflow(&doc.id).await;
    let token = loaded.asset_urls[&asset_id].strip_prefix("aiden-asset://grant/").unwrap();
    assert!(token.len() == 43 && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')));

    env.fake.remove_models();
    let bare = env.create("starter").await;
    assert_eq!(generates(&bare), WorkflowNodeData::GenerateImage { model: None, count: 1 });
    env.end().await;
}

/// ts: prepare and start are bound to the window that asked, and get-run grants only the run's outputs
#[tokio::test]
async fn prepare_and_start_are_bound_to_the_window_that_asked() {
    let env = Env::new().await;
    let doc = env.starter("A red bicycle").await;
    let plan = env.plan(&doc, all()).await;
    assert_eq!(env.fake.count(), 0);
    let consent = json!({ "consentId": plan.consent_id });
    let elsewhere = answer!(env.ask_from(&env.window_b, "start-run", consent).await, Started);
    assert_eq!(elsewhere, Err(StartRunError::Expired));
    let run_id = env.start(&plan.consent_id).await.unwrap();
    env.idle().await;
    assert_eq!(env.fake.count(), 1);
    let run = env.get_run(json!({ "runId": run_id })).await;
    let snapshot = run.snapshot.unwrap();
    assert_eq!(snapshot.run.state, RunState::Succeeded);
    let mut outputs: Vec<&String> =
        snapshot.attempts.iter().flat_map(|attempt| &attempt.output).map(|image| &image.asset_id).collect();
    outputs.sort();
    outputs.dedup();
    assert_eq!(outputs.len(), 1);
    assert_eq!(run.asset_urls.keys().collect::<Vec<_>>(), outputs);
    let latest = env.get_run(json!({ "workflowId": doc.id })).await;
    assert_eq!(latest.snapshot.unwrap().run.run_id, run_id);
    assert_eq!(env.run_ids(&doc).await, [run_id]);
    // The delete confirmation names this number, and nothing is stale after a full run.
    assert_eq!(env.list().await.image_counts, BTreeMap::from([(doc.id.clone(), 1)]));
    assert_eq!(env.workflow(&doc.id).await.stale_node_ids, Vec::<String>::new());
    env.end().await;
}

/// ts: prepare-run takes the all, from-node and node-only scopes, rejects anything else, and a node-only run leaves its Output out of date
#[tokio::test]
async fn prepare_run_takes_three_scopes_and_a_node_only_run_leaves_its_output_out_of_date() {
    let env = Env::new().await;
    let doc = env.starter("A red bicycle").await;
    let generate = node_id(&doc, ImageNodeType::GenerateImage);
    let output = node_id(&doc, ImageNodeType::Output);
    let scoped = |kind: &str| json!({ "kind": kind, "nodeId": generate });
    for (scope, parsed) in [
        (all(), RunScope::All),
        (scoped("from-node"), RunScope::FromNode { node_id: generate.clone() }),
        (scoped("node-only"), RunScope::NodeOnly { node_id: generate.clone() }),
    ] {
        let plan = env.plan(&doc, scope).await;
        assert_eq!((plan.scope, plan.total_requests), (parsed, 1));
    }
    for scope in [
        json!({ "kind": "node-only" }),
        json!({ "kind": "node-only", "nodeId": generate, "extra": 1 }),
        scoped("all"),
        scoped("downstream"),
        json!({ "kind": "node-only", "nodeId": "" }),
        json!({ "kind": "from-node", "nodeId": "   " }),
        json!({ "kind": "node-only", "nodeId": " \t " }),
        json!("node-only"),
    ] {
        let shown = aiden_json::to_string(&scope);
        assert_eq!(error(env.prepare(&doc, scope).await), INVALID, "{shown}");
    }
    // A node-only run of a node that is not a Generate node is a planning issue, not a request.
    let reply = env.prepare(&doc, json!({ "kind": "node-only", "nodeId": output })).await;
    let PrepareRunResponse::Issues(issues) = answer!(reply, Prepared) else { panic!("planned") };
    assert_eq!(issues.iter().map(|issue| issue.code.as_str()).collect::<Vec<_>>(), ["node_only_requires_generate"]);
    assert_eq!(env.fake.count(), 0);

    // Run everything, then retry the Generate node on its own: one more request, and its Output keeps
    // its image but is out of date.
    for scope in [all(), scoped("node-only")] {
        env.run(&doc, scope).await;
        env.idle().await;
    }
    assert_eq!(env.fake.count(), 2);
    let loaded = env.workflow(&doc.id).await;
    assert_eq!(loaded.stale_node_ids, std::slice::from_ref(&output));
    assert_eq!(loaded.latest_outputs[&output].len(), 1);
    env.end().await;
}

/// ts: import refuses oversized and non-image bytes, and a cancelled dialog is not an error
#[tokio::test]
async fn import_refuses_oversized_and_non_image_bytes() {
    let env = Env::new().await;
    assert_eq!(error(env.import_bytes("image/png", vec![0; 8 * 1024 * 1024 + 1]).await), INVALID);
    let message = error(env.import_bytes("image/png", b"GIF89a not a png".to_vec()).await);
    assert!(message.contains("PNG, JPEG and WebP"), "{message}");
    let dialog = || json!({ "source": "dialog" });
    assert_eq!(answer!(env.ask("import-image", dialog()).await, Imported), ImportImageResponse::Cancelled);
    env.files.answer(|answers| answers.picked = Some(png_bytes(9, 9, 1)));
    let picked = answer!(env.ask("import-image", dialog()).await, Imported);
    assert!(matches!(picked, ImportImageResponse::Imported { width: 9, .. }));
    env.end().await;
}

/// ts: delete waits for a stopped run, then removes the workflow's runs and image holds
#[tokio::test]
async fn delete_waits_for_a_stopped_run() {
    let env = Env::holding().await;
    let doc = env.starter("A red bicycle").await;
    let image = env.import(8, 8, 2).await;
    let doc = env.edit(&doc, |doc| doc.nodes.push(image_input("in", &image))).await;
    let run_id = env.run(&doc, all()).await;
    // Wait for the provider to hold the request, not just for the ledger claim, so the cancel below
    // lands on a request in flight.
    until("the held request", || env.fake.count() == 1).await;

    let refused = |reason| MutateWorkflowResponse { reason: Some(reason), ..MutateWorkflowResponse::default() };
    assert_eq!(env.delete(&doc).await, refused(DeleteWorkflowFailure::Busy));
    assert!(answer!(env.ask("cancel-run", json!({ "runId": run_id })).await, Cancelled));
    env.idle().await;
    assert_eq!(env.delete(&doc).await, MutateWorkflowResponse { ok: true, ..MutateWorkflowResponse::default() });
    assert_eq!(env.delete(&doc).await, refused(DeleteWorkflowFailure::NotFound));
    assert_eq!(env.run_ids(&doc).await, Vec::<String>::new());
    assert_eq!(env.assets.0.holders(&image).unwrap(), []);
    assert!(error(env.ask("get", json!({ "workflowId": doc.id })).await).contains("no longer exists"));
    env.end().await;
}

/// ts: the delete confirmation counts each distinct image once: run outputs plus Image Input assets
#[tokio::test]
async fn the_delete_confirmation_counts_each_distinct_image_once() {
    let env = Env::new().await;
    let doc = env.starter("A red bicycle").await;
    let image = env.import(12, 12, 7).await;
    // The same asset on two Image Input nodes is still one image.
    let inputs = [image_input("in-a", &image), image_input("in-b", &image)];
    let doc = env.edit(&doc, |doc| doc.nodes.extend(inputs)).await;
    env.starter("Another prompt").await;
    assert_eq!(env.list().await.image_counts, BTreeMap::from([(doc.id.clone(), 1)]));

    env.run(&doc, all()).await;
    env.idle().await;
    // One generated image plus the imported one; the other workflow holds nothing and is absent.
    assert_eq!(env.list().await.image_counts, BTreeMap::from([(doc.id.clone(), 2)]));
    env.end().await;
}

/// ts: handlers reach the image port only to list models; generation starts only through a consent
#[tokio::test]
async fn handlers_reach_the_image_port_only_to_list_models() {
    let env = Env::new().await;
    let doc = env.starter("A red bicycle").await;
    // Every handler runs against the guarded port here; any port call other than list_models panics.
    assert_eq!(answer!(env.ask("list-models", json!({})).await, Models).models.len(), 1);
    env.create("blank").await;
    let plan = env.plan(&doc, all()).await;
    assert_eq!(env.fake.count(), 0);
    env.start(&plan.consent_id).await.unwrap();
    env.idle().await;
    assert_eq!(env.fake.count(), 1);
    // A consent is single-use: replaying it starts no second paid request.
    assert_eq!(env.start(&plan.consent_id).await, Err(StartRunError::Expired));
    assert_eq!(env.fake.count(), 1);
    env.end().await;
}

/// ts: a picked image is read through one handle and never beyond the import limit
#[test]
fn a_picked_image_is_never_read_beyond_the_limit() {
    let root = TempRoot::new();
    let exact = root.path().join("exact.png");
    fs::write(&exact, [1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    assert_eq!(read_picked_image(&exact, 8).unwrap(), [1, 2, 3, 4, 5, 6, 7, 8]);
    let over = root.path().join("over.png");
    fs::write(&over, [0; 9]).unwrap();
    let folder = root.path().join("folder.png");
    fs::create_dir(&folder).unwrap();
    for refused in [over, folder] {
        assert!(read_picked_image(&refused, 8).unwrap_err().to_string().contains("8 MiB or less"));
    }
}

/// ts: a generated image is auto-saved under its workflow title, and the gallery shows what made it
#[tokio::test]
async fn a_generated_image_is_auto_saved_and_the_gallery_shows_what_made_it() {
    const PROMPT: &str = "A secret prompt about a red bicycle";
    let env = Env::new().await;
    let (doc, run_id) = env.generate(PROMPT, Some("Bikes")).await;
    let saved = env.saved_files();
    let [file] = saved.as_slice() else { panic!("{saved:?}") };
    let relative = file.strip_prefix(&env.save_root).unwrap().to_str().unwrap();

    let gallery = answer!(env.ask("gallery", json!({})).await, Gallery);
    assert_eq!(gallery.save_folder_label, "Pictures › Aiden › Create Images");
    let [item] = gallery.items.as_slice() else { panic!("{:?}", gallery.items) };
    // `<yyyy-mm-dd>/<hhmmss> Bikes <sha8>.png`: the title and hash, never the prompt.
    let digits = |text: &str, like: &str| {
        text.len() == like.len()
            && text.bytes().zip(like.bytes()).all(|(byte, like)| match like {
                b'0' => byte.is_ascii_digit(),
                _ => byte == like,
            })
    };
    let stamp = relative.strip_suffix(&format!(" Bikes {}.png", &item.asset_id[..8])).unwrap();
    assert!(digits(stamp, "0000-00-00/000000"), "{relative}");
    assert_eq!(fs::read(file).unwrap(), env.stored(&item.asset_id));
    let generate = node_id(&doc, ImageNodeType::GenerateImage);
    assert_eq!(
        *item,
        GalleryItem {
            run_id: run_id.clone(),
            workflow_id: doc.id.clone(),
            workflow_title: Some("Bikes".to_owned()),
            node_id: generate.clone(),
            node_title: Some("Generate Image".to_owned()),
            prompt: Some(PROMPT.to_owned()),
            provider: nano_banana().provider,
            model: nano_banana().id,
            saved: true,
            index: 0,
            ..item.clone()
        }
    );
    // The run snapshot shows the same prompt.
    let snapshot = env.get_run(json!({ "runId": run_id })).await.snapshot.unwrap();
    let attempt = snapshot.attempts.iter().find(|attempt| attempt.node_id == generate).unwrap();
    assert_eq!(attempt.prompt.as_deref(), Some(PROMPT));

    // A moved copy is reported as unsaved; Reveal writes it again and shows the new file.
    fs::remove_file(file).unwrap();
    assert!(!env.gallery(json!({})).await[0].saved);
    assert_eq!(env.act("reveal", &item.asset_id).await, ImageActionResponse::done());
    let rewritten = env.saved_files();
    assert_eq!(rewritten.len(), 1);
    assert_eq!(env.files.calls(), [FileCall::Show(rewritten[0].clone())]);
    assert!(env.gallery(json!({})).await[0].saved);
    env.end().await;
}

/// ts: the gallery lists one workflow or all of them newest first, and drops titles that no longer exist
#[tokio::test]
async fn the_gallery_lists_one_workflow_or_all_of_them_newest_first() {
    let env = Env::new().await;
    let (first, first_run) = env.generate("First", Some("Alpha")).await;
    let (second, second_run) = env.generate("Second", Some("Beta")).await;
    let every = env.gallery(json!({})).await;
    assert_eq!(
        every.iter().map(|item| item.workflow_title.as_deref()).collect::<Vec<_>>(),
        [Some("Beta"), Some("Alpha")]
    );
    assert!(every[0].created_at >= every[1].created_at);
    let only = env.gallery(json!({ "workflowId": first.id })).await;
    assert_eq!(only.iter().map(|item| &item.run_id).collect::<Vec<_>>(), [&first_run]);

    // The gallery names the Generate node by its current title.
    env.edit(&second, |doc| {
        for node in doc.nodes.iter_mut().filter(|node| node.node_type() == ImageNodeType::GenerateImage) {
            node.title = Some("Hero shot".to_owned());
        }
    })
    .await;
    let renamed = env.gallery(json!({ "workflowId": second.id })).await;
    assert_eq!(renamed[0].node_title.as_deref(), Some("Hero shot"));

    assert!(env.delete(&first).await.ok);
    let left = env.gallery(json!({})).await;
    assert_eq!(left.iter().map(|item| &item.run_id).collect::<Vec<_>>(), [&second_run]);
    assert_eq!(env.gallery(json!({ "workflowId": first.id })).await, []);
    env.end().await;
}

/// ts: gallery thumbnails and the full-size view are bound to the document that asked
#[tokio::test]
async fn thumbnails_and_the_full_size_view_are_bound_to_the_document() {
    let env = Env::new().await;
    env.generate("Bound", None).await;
    let from_a = env.gallery(json!({})).await.remove(0);
    let from_b = answer!(env.ask_from(&env.window_b, "gallery", json!({})).await, Gallery).items.remove(0);
    let view = url_of(env.act("view", &from_a.asset_id).await);
    let granted = |rendition| Some(ResolvedStudioAssetGrant { asset_id: from_a.asset_id.clone(), rendition });
    assert_eq!(env.resolve(&from_a.thumb_url), granted(StudioAssetRendition::Thumb512));
    assert_eq!(env.resolve(&view), granted(StudioAssetRendition::Original));
    assert_ne!(from_a.thumb_url, from_b.thumb_url);
    // Closing document A revokes its URLs; B's keep working.
    env.grants.revoke_document("1:doc-a");
    assert_eq!(env.resolve(&from_a.thumb_url), None);
    assert_eq!(env.resolve(&view), None);
    assert_eq!(env.resolve(&from_b.thumb_url), granted(StudioAssetRendition::Thumb512));
    env.end().await;
}

/// ts: image actions refuse assets Create Images neither generated nor holds for a workflow
#[tokio::test]
async fn image_actions_refuse_assets_create_images_does_not_hold() {
    let env = Env::new().await;
    env.starter("A red bicycle").await;
    // In the asset store, but only as an unplaced import: no run made it and no workflow holds it.
    let loose = env.import(7, 7, 9).await;
    for asset_id in [loose, "0".repeat(64)] {
        for op in ["view", "save-as", "copy", "reveal", "drag"] {
            assert_eq!(env.act(op, &asset_id).await, refused(ImageActionFailure::NotFound), "{op} {asset_id}");
        }
        let every = env.action(json!({ "op": "save-all", "assetIds": [asset_id] })).await;
        assert_eq!(every, refused(ImageActionFailure::NotFound));
    }
    assert_eq!(env.files.calls(), []);
    assert_eq!(env.saved_files(), Vec::<PathBuf>::new());
    env.end().await;
}

/// ts: an Image Input a workflow holds can be viewed, copied and revealed
#[tokio::test]
async fn an_image_input_a_workflow_holds_can_be_viewed_copied_and_revealed() {
    let env = Env::new().await;
    let doc = env.starter("A red bicycle").await;
    let image = env.import(10, 6, 5).await;
    env.edit(&doc, |doc| doc.nodes.push(image_input("in", &image))).await;
    assert!(url_of(env.act("view", &image).await).starts_with("aiden-asset://grant/"));
    assert_eq!(env.act("copy", &image).await, ImageActionResponse::done());
    assert_eq!(env.files.calls(), [FileCall::Copy(png_bytes(10, 6, 5))]);
    env.files.answer(|answers| answers.copy_fails = true);
    let undecodable = said(ImageActionFailure::Unsupported, "This image can't be copied.");
    assert_eq!(env.act("copy", &image).await, undecodable);
    assert_eq!(env.act("reveal", &image).await, ImageActionResponse::done());
    let saved = env.saved_files();
    // Named after the workflow that holds it.
    assert!(base_name(&saved[0]).ends_with(&format!(" {} {}.png", doc.title, &image[..8])), "{saved:?}");
    assert_eq!(env.files.last(), FileCall::Show(saved[0].clone()));
    env.end().await;
}

/// ts: save-as, save-all, reveal-saved, drag and reveal-folder write through main and honour a cancelled dialog
#[tokio::test]
async fn saves_reveals_and_drags_write_files_and_honour_a_cancelled_dialog() {
    let env = Env::new().await;
    env.generate("One", Some("Saver")).await;
    env.generate("Two", Some("Saver")).await;
    let items = env.gallery(json!({})).await;
    let [newest, older] = items.as_slice() else { panic!("{items:?}") };
    let (newest, older) = (&newest.asset_id, &older.asset_id);
    let auto_saved = env.saved_files();

    // Save As offers the auto-saved name in Downloads (not beside the auto-saved copy); cancelling
    // writes nothing.
    assert_eq!(env.act("save-as", newest).await, refused(ImageActionFailure::Cancelled));
    let FileCall::SaveDialog(offered, media_type) = env.files.last() else { panic!("no Save dialog") };
    assert_eq!(offered.parent(), Some(Path::new(DOWNLOADS)));
    assert!(auto_saved.iter().any(|file| base_name(file) == base_name(&offered)), "{offered:?}");
    assert_eq!(media_type, ImageMediaType::Png);
    let target = env.folder("chosen").join("mine.png");
    env.files.answer(|answers| answers.save_path = Some(target.clone()));
    let ImageActionResponse::Done { saved_id: Some(saved_id), .. } = env.act("save-as", newest).await else {
        panic!("not saved")
    };
    assert_eq!(fs::read(&target).unwrap(), env.stored(newest));
    // The returned id shows exactly the file that was written; no path reached the page.
    let reveal = |saved_id: &str| env.action(json!({ "op": "reveal-saved", "savedId": saved_id }));
    assert_eq!(reveal(&saved_id).await, ImageActionResponse::done());
    assert_eq!(env.files.last(), FileCall::Show(target));
    assert_eq!(reveal("00000000-0000-4000-8000-000000000000").await, refused(ImageActionFailure::NotFound));

    // Save All de-duplicates, keeps every name distinct, and reports the count.
    let one = env.action(json!({ "op": "save-all", "assetIds": [newest] })).await;
    assert_eq!(one, refused(ImageActionFailure::Cancelled));
    assert_eq!(env.files.last(), FileCall::FolderDialog(PathBuf::from(DOWNLOADS)));
    let folder = env.folder("export-folder");
    env.files.answer(|answers| answers.folder = Some(folder.clone()));
    let mut folders = Vec::new();
    for _ in 0..2 {
        let every = env.action(json!({ "op": "save-all", "assetIds": [newest, older, newest] })).await;
        let ImageActionResponse::Done { count: Some(2), saved_id: Some(saved_id), .. } = every else {
            panic!("{every:?}")
        };
        folders.push(saved_id);
    }
    assert_eq!(file_names(&folder).len(), 4);
    assert_eq!(reveal(&folders[0]).await, ImageActionResponse::done());
    assert_eq!(env.files.last(), FileCall::OpenFolder(folder));

    // Drag and reveal reuse the existing auto-saved copy rather than writing another.
    assert_eq!(env.act("drag", older).await, ImageActionResponse::done());
    assert!(matches!(env.files.last(), FileCall::Drag(file) if auto_saved.contains(&file)));
    assert_eq!(env.action(json!({ "op": "reveal-folder" })).await, ImageActionResponse::done());
    assert_eq!(env.files.last(), FileCall::OpenFolder(env.save_root.clone()));
    assert_eq!(env.saved_files(), auto_saved);
    env.end().await;
}

/// ts: a gallery read right as a run ends waits for its auto-save, so the image is not shown as unsaved
#[tokio::test]
async fn a_gallery_read_right_as_a_run_ends_waits_for_its_auto_save() {
    // The auto-save's write is held until the run has ended and the gallery read has started.
    let gate = Gate::default();
    let slow = HookedFs { create_gate: Some(gate.clone()), ..HookedFs::default() };
    let env = Env::with(fake_image_models(), slow).await;
    let doc = env.starter("Saved before it is listed").await;
    let run_id = env.run(&doc, all()).await;
    gate.reached().await;
    let coordinator = env.runtime.services().unwrap().coordinator.clone();
    until("the run to end while its auto-save is held", || !coordinator.has_active_run(&doc.id)).await;
    let ended = env.get_run(json!({ "runId": run_id })).await;
    assert_eq!(ended.snapshot.unwrap().run.state, RunState::Succeeded);
    let release = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        gate.open();
    };
    let (items, ()) = tokio::join!(env.gallery(json!({})), release);
    assert!(items[0].saved);
    assert_eq!(env.saved_files().len(), 1);
    env.end().await;
}

/// ts: an auto-save that fails never fails the run
#[tokio::test]
async fn an_auto_save_that_fails_never_fails_the_run() {
    let env = Env::with(fake_image_models(), HookedFs { denied: true, ..HookedFs::default() }).await;
    let (_, run_id) = env.generate("Still works", None).await;
    let run = env.get_run(json!({ "runId": run_id })).await;
    assert_eq!(run.snapshot.unwrap().run.state, RunState::Succeeded);
    let item = env.gallery(json!({})).await.remove(0);
    assert!(!item.saved);
    let failed = said(ImageActionFailure::Failed, "Aiden couldn't finish that image action.");
    assert_eq!(env.act("reveal", &item.asset_id).await, failed);
    assert_eq!(env.files.calls(), []);
    env.end().await;
}

/// ts: a Save As that fails while writing keeps the file it was replacing
#[tokio::test]
async fn a_save_as_that_fails_keeps_the_file_it_was_replacing() {
    // Writes into the chosen folder fail partway, as on a disk that fills up.
    let write: Box<dyn Fn(&Path) -> Write + Send + Sync> = Box::new(|file| {
        if file.parent().is_some_and(|folder| folder.ends_with("replace-folder")) {
            Write::Cut(4)
        } else {
            Write::Whole
        }
    });
    let env = Env::with(fake_image_models(), HookedFs { write: Some(write), ..HookedFs::default() }).await;
    env.generate("One", Some("Replace")).await;
    let item = env.gallery(json!({})).await.remove(0);
    let folder = env.folder("replace-folder");
    let target = folder.join("keep.png");
    fs::write(&target, "the picture already here").unwrap();
    env.files.answer(|answers| answers.save_path = Some(target.clone()));

    assert!(matches!(env.act("save-as", &item.asset_id).await, ImageActionResponse::Refused { .. }));
    assert_eq!(fs::read_to_string(target).unwrap(), "the picture already here");
    // No staging file is left behind.
    assert_eq!(file_names(&folder), ["keep.png"]);
    env.end().await;
}

/// ts: a Save All that writes only some images says how many, and can still show the folder
#[tokio::test]
async fn a_save_all_that_writes_only_some_images_says_how_many() {
    // Writes into the chosen folder fail after the first one, as on a disk that fills up.
    let writes_left = Arc::new(Mutex::new(1));
    let left = Arc::clone(&writes_left);
    let create: PathHook<std::io::Result<()>> = Box::new(move |file| {
        if !file.parent().is_some_and(|folder| folder.ends_with("filling-folder")) {
            return Ok(());
        }
        let mut left = left.lock().unwrap();
        if *left == 0 {
            return Err(io_error(rustix::io::Errno::NOSPC));
        }
        *left -= 1;
        Ok(())
    });
    let env = Env::with(fake_image_models(), HookedFs { create: Some(create), ..HookedFs::default() }).await;
    env.generate("One", Some("Partial")).await;
    env.generate("Two", Some("Partial")).await;
    let asset_ids: Vec<String> = env.gallery(json!({})).await.into_iter().map(|item| item.asset_id).collect();
    assert_eq!(asset_ids.len(), 2);
    let folder = env.folder("filling-folder");
    env.files.answer(|answers| answers.folder = Some(folder.clone()));

    let save_all = || env.action(json!({ "op": "save-all", "assetIds": asset_ids }));
    let partial = save_all().await;
    let ImageActionResponse::Refused { reason: ImageActionFailure::Failed, message, saved_id: Some(saved_id) } =
        partial
    else {
        panic!("a partial save names the folder it wrote to: {partial:?}")
    };
    assert_eq!(message.as_deref(), Some("Aiden saved 1 of 2 images."));
    // Only the finished file is in the folder: no partial or staging file is left behind.
    assert_eq!(file_names(&folder).len(), 1);
    let shown = env.action(json!({ "op": "reveal-saved", "savedId": saved_id })).await;
    assert_eq!(shown, ImageActionResponse::done());
    assert_eq!(env.files.last(), FileCall::OpenFolder(folder));

    // Nothing written at all: nothing to show.
    assert_eq!(*writes_left.lock().unwrap(), 0);
    assert_eq!(save_all().await, said(ImageActionFailure::Failed, "Aiden saved 0 of 2 images."));
    env.end().await;
}
