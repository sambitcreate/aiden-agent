//! Port of `main/handlers/create-images/register.ts`: the Create Images requests. Every one checks
//! its document first, has an exact shape second, and only then touches a store.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{IdSource as _, RandomIds};
use aiden_json::Value;
use aiden_studio::{StudioAssetGrantOwner, StudioAssetGrants, StudioAssetHolderKind, StudioAssetRendition};
use async_trait::async_trait;

use crate::assets::blocking;
use crate::gallery_core::{GalleryLookups, select_gallery_images, to_gallery_items};
use crate::image_export::{ExportError, replace_file, write_unique_file};
use crate::ipc_types::{
    CreateWorkflowRequest, DeleteWorkflowFailure, GALLERY_MAX_ITEMS, GalleryRequest, GalleryResponse, GetRunRequest,
    GetRunResponse, GetWorkflowResponse, IMAGE_IMPORT_MAX_BYTES, ImageActionFailure, ImageActionRequest,
    ImageActionResponse, ImportImageRequest, ImportImageResponse, ListModelsResponse, ListRunsResponse,
    ListWorkflowsResponse, MutateWorkflowRequest, MutateWorkflowResponse, PrepareRunRequest, PrepareRunResponse,
    SaveWorkflowRequest, SaveWorkflowResponse, StartRunResponse,
};
use crate::parse::{self, InvalidRequest, ListRunsRequest, SaveRequest};
use crate::port::pick_default_image_model;
use crate::run_coordinator::DeleteWorkflowOutcome;
use crate::run_types::ImageMediaType;
use crate::runtime::{CreateImagesRuntime, CreateImagesServices, CreateImagesUnavailableError};
use crate::schema::{WorkflowDocV1, WorkflowNodeData};
use crate::workflow_store::CreateWorkflowOptions;

const ACTION_FAILED: &str = "Aiden couldn't finish that image action.";
const FOREIGN_OWNER: &str = "Images can only be used from the active Aiden window.";
const PICKED_IMAGE_REFUSED: &str = "Choose a PNG, JPEG or WebP image of 8 MiB or less.";
/// Longest a gallery read waits for background auto-saves before answering.
const GALLERY_AUTO_SAVE_WAIT: Duration = Duration::from_secs(2);
/// Most saves this session remembers for "Show in Finder" after Save… or Save All.
const SAVED_TARGETS_MAX: usize = 50;

/// The `imageWorkflows` channels.
pub const IMAGE_WORKFLOW_CHANNELS: [&str; 14] = [
    "imageWorkflows:list",
    "imageWorkflows:create",
    "imageWorkflows:get",
    "imageWorkflows:save",
    "imageWorkflows:mutate",
    "imageWorkflows:list-models",
    "imageWorkflows:import-image",
    "imageWorkflows:prepare-run",
    "imageWorkflows:start-run",
    "imageWorkflows:cancel-run",
    "imageWorkflows:get-run",
    "imageWorkflows:list-runs",
    "imageWorkflows:gallery",
    "imageWorkflows:image-action",
];

/// `CreateImagesOwner`: the document that asks.
#[derive(Clone)]
pub struct CreateImagesOwner {
    /// `<window>:<document>`: consents are bound to exactly this document.
    pub key: String,
    /// What image URLs are bound to.
    pub grants: Arc<dyn StudioAssetGrantOwner>,
}

impl CreateImagesOwner {
    /// The owner of one document.
    pub fn new(document: Arc<dyn StudioAssetGrantOwner>) -> Self {
        Self { key: format!("{}:{}", document.id(), document.document_id()), grants: document }
    }
}

/// Where the services come from. It may open storage again after an earlier failure.
#[async_trait]
pub trait CreateImagesServiceSource: Send + Sync {
    /// The open services.
    async fn services(&self) -> Result<Arc<CreateImagesServices>, CreateImagesUnavailableError>;
}

#[async_trait]
impl CreateImagesServiceSource for CreateImagesRuntime {
    async fn services(&self) -> Result<Arc<CreateImagesServices>, CreateImagesUnavailableError> {
        self.ready().await
    }
}

/// `CreateImagesFileActions`: the system side of image actions, dialogs, clipboard, file manager and
/// native drag.
#[async_trait]
pub trait CreateImagesFileActions: Send + Sync {
    /// An image picker; the chosen image's bytes (see [`read_picked_image`]), or `None` when
    /// cancelled.
    async fn pick_image(&self, owner: &CreateImagesOwner) -> Result<Option<Vec<u8>>, String>;
    /// A Save dialog; the chosen path, or `None` when cancelled. Overwrite is confirmed by the dialog.
    async fn choose_save_path(
        &self,
        owner: &CreateImagesOwner,
        default_path: &Path,
        media_type: ImageMediaType,
    ) -> Result<Option<PathBuf>, String>;
    /// Where Save and Save All dialogs open: the person's Downloads folder.
    fn downloads_folder(&self) -> PathBuf;
    /// A folder picker; the chosen folder, or `None` when cancelled.
    async fn choose_folder(&self, owner: &CreateImagesOwner, default_path: &Path) -> Result<Option<PathBuf>, String>;
    /// Puts the image on the clipboard; false when the bytes cannot be decoded (some WebP).
    async fn copy_image(&self, bytes: Vec<u8>) -> bool;
    /// Selects a file in the file manager.
    fn show_item_in_folder(&self, file: &Path);
    /// Opens a folder in the file manager.
    async fn open_folder(&self, folder: &Path) -> Result<(), String>;
    /// Starts a native drag of the file out of the owner's window.
    fn start_drag(&self, owner: &CreateImagesOwner, file: &Path);
}

/// A parsed request.
#[derive(Debug, Clone, PartialEq)]
pub enum ImageWorkflowRequest {
    /// Every workflow.
    List,
    /// A new workflow.
    Create(CreateWorkflowRequest),
    /// One workflow.
    Get {
        /// Its id.
        workflow_id: String,
    },
    /// Saves an unparsed document.
    Save(SaveRequest),
    /// Saves a document already in its type (the app's own editor).
    SaveDocument(SaveWorkflowRequest),
    /// Renames, duplicates or deletes.
    Mutate(MutateWorkflowRequest),
    /// The configured models.
    ListModels,
    /// Stores an image.
    Import(ImportImageRequest),
    /// Plans a run to approve.
    Prepare(PrepareRunRequest),
    /// Starts an approved run.
    Start {
        /// The consent.
        consent_id: String,
    },
    /// Stops a run.
    Cancel {
        /// The run.
        run_id: String,
    },
    /// One run.
    GetRun(GetRunRequest),
    /// A workflow's runs.
    ListRuns(ListRunsRequest),
    /// Generated images.
    Gallery(GalleryRequest),
    /// Something done to images.
    Action(ImageActionRequest),
}

/// The answer to an [`ImageWorkflowRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum ImageWorkflowReply {
    /// To `List`.
    Workflows(ListWorkflowsResponse),
    /// To `Create`.
    Created(Box<WorkflowDocV1>),
    /// To `Get`.
    Workflow(Box<GetWorkflowResponse>),
    /// To `Save` and `SaveDocument`.
    Saved(SaveWorkflowResponse),
    /// To `Mutate`.
    Mutated(MutateWorkflowResponse),
    /// To `ListModels`.
    Models(ListModelsResponse),
    /// To `Import`.
    Imported(ImportImageResponse),
    /// To `Prepare`.
    Prepared(PrepareRunResponse),
    /// To `Start`.
    Started(StartRunResponse),
    /// To `Cancel`: whether the run was active.
    Cancelled(bool),
    /// To `GetRun`.
    Run(Box<GetRunResponse>),
    /// To `ListRuns`.
    Runs(ListRunsResponse),
    /// To `Gallery`.
    Gallery(GalleryResponse),
    /// To `Action`.
    Action(ImageActionResponse),
}

/// A failed request, with the text its page shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ImageWorkflowError(pub String);

impl ImageWorkflowError {
    fn from_display(error: impl std::fmt::Display) -> Self {
        Self(error.to_string())
    }
}

/// What a channel was sent: JSON, with any bytes beside it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChannelInput {
    /// The request, if there was one.
    pub value: Option<Value>,
    /// An import's bytes.
    pub data: Option<Vec<u8>>,
}

impl From<Value> for ChannelInput {
    fn from(value: Value) -> Self {
        Self { value: Some(value), data: None }
    }
}

/// The request a channel was sent. A channel Aiden does not have is invalid too.
pub fn parse_channel(channel: &str, input: ChannelInput) -> Result<ImageWorkflowRequest, InvalidRequest> {
    let ChannelInput { value, data } = input;
    let name = channel.strip_prefix("imageWorkflows:").ok_or(InvalidRequest)?;
    if data.is_some() && name != "import-image" {
        return Err(InvalidRequest);
    }
    let required = || value.as_ref().ok_or(InvalidRequest);
    Ok(match name {
        "list" => parse::parse_empty_request(value.as_ref()).map(|()| ImageWorkflowRequest::List)?,
        "create" => ImageWorkflowRequest::Create(parse::parse_create_request(required()?)?),
        "get" => ImageWorkflowRequest::Get { workflow_id: parse::parse_workflow_request(required()?)? },
        "save" => ImageWorkflowRequest::Save(parse::parse_save_request(required()?)?),
        "mutate" => ImageWorkflowRequest::Mutate(parse::parse_mutate_request(required()?)?),
        "list-models" => parse::parse_empty_request(value.as_ref()).map(|()| ImageWorkflowRequest::ListModels)?,
        "import-image" => ImageWorkflowRequest::Import(parse::parse_import_request(required()?, data)?),
        "prepare-run" => ImageWorkflowRequest::Prepare(parse::parse_prepare_request(required()?)?),
        "start-run" => ImageWorkflowRequest::Start { consent_id: parse::parse_consent_request(required()?)? },
        "cancel-run" => ImageWorkflowRequest::Cancel { run_id: parse::parse_run_request(required()?)? },
        "get-run" => ImageWorkflowRequest::GetRun(parse::parse_get_run_request(required()?)?),
        "list-runs" => ImageWorkflowRequest::ListRuns(parse::parse_list_runs_request(required()?)?),
        "gallery" => ImageWorkflowRequest::Gallery(parse::parse_gallery_request(value.as_ref())?),
        "image-action" => ImageWorkflowRequest::Action(parse::parse_image_action_request(required()?)?),
        _ => return Err(InvalidRequest),
    })
}

/// `readPickedImage`: reads a file the person picked, never more than `limit` (the import limit): the
/// size is checked on the opened file and the read itself is bounded, so a file swapped or grown
/// after the check cannot make Aiden read an unbounded amount. Blocks on the disk.
pub fn read_picked_image(file: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let refused = || io::Error::new(io::ErrorKind::InvalidInput, PICKED_IMAGE_REFUSED);
    let handle = std::fs::File::open(file)?;
    let info = handle.metadata()?;
    let limit = limit as u64;
    if !info.is_file() || info.len() > limit {
        return Err(refused());
    }
    let mut bytes = Vec::new();
    handle.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit { Err(refused()) } else { Ok(bytes) }
}

#[derive(Debug, Clone)]
enum SavedTarget {
    File(PathBuf),
    Folder(PathBuf),
}

/// What Save… and Save All wrote, by an opaque id the page gets back, so a toast can show the file
/// or folder without a path reaching it. Session-only and bounded.
#[derive(Debug, Default)]
struct SavedTargets(Mutex<VecDeque<(String, SavedTarget)>>);

impl SavedTargets {
    fn remember(&self, target: SavedTarget) -> String {
        let saved_id = RandomIds.uuid();
        let mut targets = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        targets.push_back((saved_id.clone(), target));
        while targets.len() > SAVED_TARGETS_MAX {
            targets.pop_front();
        }
        saved_id
    }

    fn get(&self, saved_id: &str) -> Option<SavedTarget> {
        let targets = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        targets.iter().find(|(id, _)| id == saved_id).map(|(_, target)| target.clone())
    }
}

/// An image an action may touch: a Generate output the ledger knows, or an Image Input a workflow
/// holds.
#[derive(Debug, Clone)]
struct AuthorizedImage {
    asset_id: String,
    media_type: ImageMediaType,
    workflow_title: Option<String>,
}

/// Why an action did not finish. File system details (paths, titles) stay here.
enum ActionFault {
    Unavailable,
    Failed,
}

impl From<ExportError> for ActionFault {
    fn from(error: ExportError) -> Self {
        Self::from(&error)
    }
}

impl From<&ExportError> for ActionFault {
    fn from(error: &ExportError) -> Self {
        if matches!(error, ExportError::Unavailable) { Self::Unavailable } else { Self::Failed }
    }
}

/// `CreateImagesHandlerDependencies`.
#[derive(Clone)]
pub struct CreateImagesHandlerDependencies {
    /// The Create Images flag. Off, no channel exists.
    pub enabled: bool,
    /// The services.
    pub services: Arc<dyn CreateImagesServiceSource>,
    /// Issues document-bound image URLs.
    pub grants: StudioAssetGrants,
    /// Dialogs, clipboard, file manager and drag.
    pub files: Arc<dyn CreateImagesFileActions>,
}

/// `registerCreateImagesHandlers`: answers the Create Images requests. Needs a tokio runtime.
pub struct CreateImagesHandlers {
    deps: CreateImagesHandlerDependencies,
    saved: SavedTargets,
}

type Reply<T> = Result<T, ImageWorkflowError>;

async fn on_disk<T: Send + 'static>(
    services: &Arc<CreateImagesServices>,
    work: impl FnOnce(&CreateImagesServices) -> Reply<T> + Send + 'static,
) -> Reply<T> {
    let services = Arc::clone(services);
    blocking(move || work(&services))
        .await
        .unwrap_or_else(|| Err(ImageWorkflowError("The request was interrupted.".to_owned())))
}

impl CreateImagesHandlers {
    /// Handlers with nothing saved yet.
    pub fn new(deps: CreateImagesHandlerDependencies) -> Self {
        Self { deps, saved: SavedTargets::default() }
    }

    /// The channels that exist: all of them, or none while the flag is off.
    pub const fn channels(&self) -> &'static [&'static str] {
        if self.deps.enabled { &IMAGE_WORKFLOW_CHANNELS } else { &[] }
    }

    /// Answers one channel. `owner` is the asking document, `None` when it is not an active Aiden
    /// window.
    pub async fn invoke(
        &self,
        channel: &str,
        owner: Option<&CreateImagesOwner>,
        input: ChannelInput,
    ) -> Reply<ImageWorkflowReply> {
        if !self.channels().contains(&channel) {
            return Err(ImageWorkflowError(format!("No handler for {channel}.")));
        }
        let owner = owner.ok_or_else(|| ImageWorkflowError(FOREIGN_OWNER.to_owned()))?;
        let request = parse_channel(channel, input).map_err(ImageWorkflowError::from_display)?;
        self.handle(owner, request).await
    }

    /// Answers one parsed request.
    pub async fn handle(&self, owner: &CreateImagesOwner, request: ImageWorkflowRequest) -> Reply<ImageWorkflowReply> {
        use ImageWorkflowReply as Answer;
        use ImageWorkflowRequest as Ask;
        if !self.deps.enabled {
            return Err(ImageWorkflowError("Create Images is turned off.".to_owned()));
        }
        // A picker stays open as long as the person likes; storage opens only once there is an image.
        if let Ask::Import(request) = request {
            return self.import(owner, request).await.map(Answer::Imported);
        }
        let services = self.services().await?;
        Ok(match request {
            Ask::Import(_) => return Err(ImageWorkflowError::from_display(InvalidRequest)),
            Ask::List => {
                let image_counts =
                    services.coordinator.image_counts().await.map_err(ImageWorkflowError::from_display)?;
                Answer::Workflows(ListWorkflowsResponse { workflows: services.workflows.list(), image_counts })
            }
            Ask::Create(request) => {
                let models = services.port.list_models(None).await.map_err(ImageWorkflowError::from_display)?;
                let options = CreateWorkflowOptions { title: request.title, model: pick_default_image_model(&models) };
                let workflow = on_disk(&services, move |services| {
                    services.workflows.create(request.template, options).map_err(ImageWorkflowError::from_display)
                });
                Answer::Created(Box::new(workflow.await?))
            }
            Ask::Get { workflow_id } => Answer::Workflow(Box::new(self.get(owner, &services, workflow_id).await?)),
            Ask::Save(request) => Answer::Saved(
                on_disk(&services, move |services| {
                    let SaveRequest { workflow_id, base_revision, document } = request;
                    services
                        .workflows
                        .save(&workflow_id, base_revision, &document)
                        .map_err(ImageWorkflowError::from_display)
                })
                .await?,
            ),
            Ask::SaveDocument(request) => Answer::Saved(
                on_disk(&services, move |services| {
                    let SaveWorkflowRequest { workflow_id, base_revision, document } = request;
                    services
                        .workflows
                        .save_document(&workflow_id, base_revision, &document)
                        .map_err(ImageWorkflowError::from_display)
                })
                .await?,
            ),
            Ask::Mutate(request) => Answer::Mutated(mutate(&services, request).await?),
            Ask::ListModels => Answer::Models(ListModelsResponse {
                models: services.port.list_models(None).await.map_err(ImageWorkflowError::from_display)?,
            }),
            Ask::Prepare(request) => Answer::Prepared(
                services.coordinator.prepare(&owner.key, &request).await.map_err(ImageWorkflowError::from_display)?,
            ),
            Ask::Start { consent_id } => Answer::Started(
                services.coordinator.start(&owner.key, &consent_id).await.map_err(ImageWorkflowError::from_display)?,
            ),
            // Any Aiden document may stop any run: stopping only reduces spend, and a reloaded or second
            // Images window has a new document id yet must still be able to stop it.
            Ask::Cancel { run_id } => {
                Answer::Cancelled(on_disk(&services, move |services| Ok(services.coordinator.cancel(&run_id))).await?)
            }
            Ask::GetRun(request) => {
                let snapshot = on_disk(&services, move |services| {
                    services.coordinator.get_run(&request).map_err(ImageWorkflowError::from_display)
                })
                .await?;
                let outputs =
                    snapshot.iter().flat_map(|snapshot| &snapshot.attempts).flat_map(|attempt| &attempt.output);
                let asset_urls = self.urls(owner, outputs.map(|image| image.asset_id.as_str()));
                Answer::Run(Box::new(GetRunResponse { snapshot, asset_urls }))
            }
            Ask::ListRuns(request) => Answer::Runs(
                on_disk(&services, move |services| {
                    let runs = services.coordinator.list_runs(&request.workflow_id, request.limit);
                    runs.map(|runs| ListRunsResponse { runs }).map_err(ImageWorkflowError::from_display)
                })
                .await?,
            ),
            Ask::Gallery(request) => Answer::Gallery(self.gallery(owner, &services, request).await?),
            Ask::Action(request) => {
                Answer::Action(self.action(owner, &services, request).await.unwrap_or_else(|fault| {
                    let (reason, message) = match fault {
                        ActionFault::Unavailable => {
                            (ImageActionFailure::Unsupported, ExportError::Unavailable.to_string())
                        }
                        ActionFault::Failed => (ImageActionFailure::Failed, ACTION_FAILED.to_owned()),
                    };
                    ImageActionResponse::Refused { reason, message: Some(message), saved_id: None }
                }))
            }
        })
    }

    async fn services(&self) -> Reply<Arc<CreateImagesServices>> {
        self.deps.services.services().await.map_err(ImageWorkflowError::from_display)
    }

    fn url(&self, owner: &CreateImagesOwner, asset_id: &str, rendition: StudioAssetRendition) -> Option<String> {
        self.deps.grants.issue(Arc::clone(&owner.grants), asset_id, rendition).ok()
    }

    /// Document-bound thumbnail URLs. A collected or invalid asset simply has none; the page shows its
    /// placeholder.
    fn urls<'a>(&self, owner: &CreateImagesOwner, ids: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, String> {
        ids.into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| Some((id.to_owned(), self.url(owner, id, StudioAssetRendition::Thumb512)?)))
            .collect()
    }

    async fn get(
        &self,
        owner: &CreateImagesOwner,
        services: &Arc<CreateImagesServices>,
        workflow_id: String,
    ) -> Reply<GetWorkflowResponse> {
        let (workflow, latest_outputs, stale_node_ids) = on_disk(services, move |services| {
            let workflow = services
                .workflows
                .get(&workflow_id)
                .map_err(ImageWorkflowError::from_display)?
                .ok_or_else(|| ImageWorkflowError("This workflow no longer exists.".to_owned()))?;
            let outputs =
                services.coordinator.latest_outputs(&workflow_id).map_err(ImageWorkflowError::from_display)?;
            let stale = services.coordinator.stale_node_ids(&workflow).map_err(ImageWorkflowError::from_display)?;
            Ok((workflow, outputs, stale))
        })
        .await?;
        let inputs = workflow.nodes.iter().filter_map(|node| match &node.data {
            WorkflowNodeData::ImageInput { asset_id, .. } => asset_id.as_deref(),
            _ => None,
        });
        let outputs = latest_outputs.values().flatten().map(|image| image.asset_id.as_str());
        let asset_urls = self.urls(owner, inputs.chain(outputs));
        Ok(GetWorkflowResponse { workflow, latest_outputs, stale_node_ids, asset_urls })
    }

    async fn import(&self, owner: &CreateImagesOwner, request: ImportImageRequest) -> Reply<ImportImageResponse> {
        let (bytes, declared) = match request {
            ImportImageRequest::Dialog => match self.deps.files.pick_image(owner).await.map_err(ImageWorkflowError)? {
                Some(bytes) => (bytes, None),
                None => return Ok(ImportImageResponse::Cancelled),
            },
            ImportImageRequest::Bytes { mime_type, data, .. } => (data, Some(mime_type)),
        };
        if bytes.len() > IMAGE_IMPORT_MAX_BYTES {
            return Err(ImageWorkflowError("Choose an image of 8 MiB or less.".to_owned()));
        }
        // The store sniffs the content; a declared type must agree with it.
        let services = self.services().await?;
        let record = on_disk(&services, move |services| {
            services.assets.put(&bytes, declared.as_deref()).map_err(ImageWorkflowError::from_display)
        })
        .await?;
        let url = self
            .deps
            .grants
            .issue(Arc::clone(&owner.grants), &record.asset_id, StudioAssetRendition::Thumb512)
            .map_err(ImageWorkflowError::from_display)?;
        let mime_type = ImageMediaType::parse(record.media_type.as_str())
            .ok_or_else(|| ImageWorkflowError(PICKED_IMAGE_REFUSED.to_owned()))?;
        Ok(ImportImageResponse::Imported {
            asset_id: record.asset_id,
            mime_type,
            width: record.width,
            height: record.height,
            bytes: record.bytes,
            url,
        })
    }

    async fn gallery(
        &self,
        owner: &CreateImagesOwner,
        services: &Arc<CreateImagesServices>,
        request: GalleryRequest,
    ) -> Reply<GalleryResponse> {
        let exports = &services.exports;
        // A run's images are auto-saved in the background after it ends, and pages re-read the gallery
        // the moment it ends; wait briefly for those local writes so `saved` is not stale.
        exports.when_idle(Some(GALLERY_AUTO_SAVE_WAIT)).await;
        let (attempts, existing) = on_disk(services, move |services| {
            let attempts = services
                .coordinator
                .generated_attempts(request.workflow_id.as_deref(), GALLERY_MAX_ITEMS)
                .map_err(ImageWorkflowError::from_display)?;
            let mut existing = HashSet::new();
            for image in attempts.iter().flat_map(|attempt| &attempt.output) {
                if !existing.contains(&image.asset_id)
                    && services.assets.get(&image.asset_id).map_err(ImageWorkflowError::from_display)?.is_some()
                {
                    existing.insert(image.asset_id.clone());
                }
            }
            Ok((attempts, existing))
        })
        .await?;
        let images = select_gallery_images(&attempts, |asset_id| existing.contains(asset_id), GALLERY_MAX_ITEMS);
        let listed: HashSet<String> = images.iter().map(|found| found.image.asset_id.clone()).collect();
        let saved = exports.saved_asset_ids(&listed).await.map_err(ImageWorkflowError::from_display)?;
        let thumbs = self.urls(owner, listed.iter().map(String::as_str));
        let titles = workflow_titles(services);
        let items = to_gallery_items(
            &images,
            &GalleryLookups {
                workflow_title: &|workflow_id| titles.get(workflow_id).cloned(),
                node_title: &|workflow_id, node_id| services.workflows.generate_node_title(workflow_id, node_id),
                saved: &saved,
                thumb_url: &|asset_id| thumbs.get(asset_id).cloned(),
            },
        );
        Ok(GalleryResponse { items, save_folder_label: exports.folder_label().to_owned() })
    }

    async fn action(
        &self,
        owner: &CreateImagesOwner,
        services: &Arc<CreateImagesServices>,
        request: ImageActionRequest,
    ) -> Result<ImageActionResponse, ActionFault> {
        let (files, exports) = (&self.deps.files, &services.exports);
        let failed = |_: String| ActionFault::Failed;
        let asset_id = match &request {
            ImageActionRequest::RevealFolder => {
                let folder = exports.folder()?;
                exports.file_system().mkdir(&folder).await.map_err(|_| ActionFault::Failed)?;
                files.open_folder(&folder).await.map_err(failed)?;
                return Ok(ImageActionResponse::done());
            }
            ImageActionRequest::RevealSaved { saved_id } => {
                match self.saved.get(saved_id) {
                    None => return Ok(ImageActionResponse::refused(ImageActionFailure::NotFound)),
                    Some(SavedTarget::File(file)) => files.show_item_in_folder(&file),
                    Some(SavedTarget::Folder(folder)) => files.open_folder(&folder).await.map_err(failed)?,
                }
                return Ok(ImageActionResponse::done());
            }
            ImageActionRequest::SaveAll { asset_ids } => {
                return self.save_all(owner, services, asset_ids.clone()).await;
            }
            ImageActionRequest::View { asset_id }
            | ImageActionRequest::SaveAs { asset_id }
            | ImageActionRequest::Copy { asset_id }
            | ImageActionRequest::Reveal { asset_id }
            | ImageActionRequest::Drag { asset_id } => asset_id.clone(),
        };
        let Some(image) = authorize_images(services, vec![asset_id]).await?.pop().flatten() else {
            return Ok(ImageActionResponse::refused(ImageActionFailure::NotFound));
        };
        let title = image.workflow_title.as_deref();
        match request {
            ImageActionRequest::View { .. } => {
                let url = self.url(owner, &image.asset_id, StudioAssetRendition::Original);
                let url = Some(url.ok_or(ActionFault::Failed)?);
                return Ok(ImageActionResponse::Done { url, count: None, saved_id: None });
            }
            ImageActionRequest::Copy { .. } => {
                if !files.copy_image(read_image(services, &image.asset_id).await?).await {
                    return Ok(ImageActionResponse::Refused {
                        reason: ImageActionFailure::Unsupported,
                        message: Some("This image can't be copied.".to_owned()),
                        saved_id: None,
                    });
                }
            }
            ImageActionRequest::SaveAs { .. } => {
                // Offer the auto-saved copy's name, in Downloads: saving beside the auto-saved copy
                // would only duplicate it (or ask to replace it with the same bytes).
                let auto_saved = exports.saved_path(&image.asset_id).await?;
                let file_name = match auto_saved.as_deref().and_then(Path::file_name) {
                    Some(name) => PathBuf::from(name),
                    None => PathBuf::from(exports.target(&image.asset_id, image.media_type, title)?.1),
                };
                let offered = files.downloads_folder().join(file_name);
                let chosen = files.choose_save_path(owner, &offered, image.media_type).await.map_err(failed)?;
                let Some(chosen) = chosen else {
                    return Ok(ImageActionResponse::refused(ImageActionFailure::Cancelled));
                };
                let bytes = read_image(services, &image.asset_id).await?;
                // The dialog already confirmed any overwrite; a failed write keeps the file it would
                // replace.
                replace_file(&*exports.file_system(), &chosen, &bytes).await?;
                let saved_id = Some(self.saved.remember(SavedTarget::File(chosen)));
                return Ok(ImageActionResponse::Done { url: None, count: None, saved_id });
            }
            _ => {
                let file = exports.ensure_exported(&image.asset_id, image.media_type, title).await;
                let file = file.map_err(|error| ActionFault::from(&*error))?;
                if matches!(request, ImageActionRequest::Drag { .. }) {
                    files.start_drag(owner, &file);
                } else {
                    files.show_item_in_folder(&file);
                }
            }
        }
        Ok(ImageActionResponse::done())
    }

    async fn save_all(
        &self,
        owner: &CreateImagesOwner,
        services: &Arc<CreateImagesServices>,
        asset_ids: Vec<String>,
    ) -> Result<ImageActionResponse, ActionFault> {
        let (files, exports) = (&self.deps.files, &services.exports);
        // Strict: one unknown image refuses the whole request before any dialog opens.
        let mut seen = HashSet::new();
        let distinct = asset_ids.into_iter().filter(|id| seen.insert(id.clone())).collect();
        let authorized: Option<Vec<AuthorizedImage>> =
            authorize_images(services, distinct).await?.into_iter().collect();
        let Some(images) = authorized else {
            return Ok(ImageActionResponse::refused(ImageActionFailure::NotFound));
        };
        let chosen = files.choose_folder(owner, &files.downloads_folder()).await.map_err(|_| ActionFault::Failed)?;
        let Some(folder) = chosen else {
            return Ok(ImageActionResponse::refused(ImageActionFailure::Cancelled));
        };
        let file_system = exports.file_system();
        let mut count = 0;
        for image in &images {
            // Counted below; one unreadable image does not stop the rest.
            let Ok(bytes) = read_image(services, &image.asset_id).await else { continue };
            let target = exports.target(&image.asset_id, image.media_type, image.workflow_title.as_deref());
            let Ok((_, file_name)) = target else { continue };
            if write_unique_file(&*file_system, &folder, &file_name, &bytes).await.is_ok() {
                count += 1;
            }
        }
        // When only some files were written, the folder can still be shown.
        let saved_id = (count > 0).then(|| self.saved.remember(SavedTarget::Folder(folder)));
        Ok(if count == images.len() {
            ImageActionResponse::Done { url: None, count: Some(count), saved_id }
        } else {
            ImageActionResponse::Refused {
                reason: ImageActionFailure::Failed,
                message: Some(format!("Aiden saved {count} of {} images.", images.len())),
                saved_id,
            }
        })
    }
}

fn workflow_titles(services: &CreateImagesServices) -> HashMap<String, String> {
    services.workflows.list().into_iter().map(|entry| (entry.id, entry.title)).collect()
}

async fn mutate(services: &Arc<CreateImagesServices>, request: MutateWorkflowRequest) -> Reply<MutateWorkflowResponse> {
    let reason = match request {
        MutateWorkflowRequest::Rename { workflow_id, title } => {
            let renamed = on_disk(services, move |services| {
                services.workflows.rename(&workflow_id, &title).map_err(ImageWorkflowError::from_display)
            });
            return Ok(MutateWorkflowResponse { ok: renamed.await?.ok(), ..MutateWorkflowResponse::default() });
        }
        MutateWorkflowRequest::Duplicate { workflow_id } => {
            let copy = on_disk(services, move |services| {
                services.workflows.duplicate(&workflow_id).map_err(ImageWorkflowError::from_display)
            });
            let workflow_id = copy.await?.map(|copy| copy.id);
            return Ok(MutateWorkflowResponse { ok: workflow_id.is_some(), workflow_id, reason: None });
        }
        // Refused while a run is starting or running; the coordinator also clears the workflow's run
        // history and image holds.
        MutateWorkflowRequest::Delete { workflow_id } => {
            match services.coordinator.delete_workflow(&workflow_id).await.map_err(ImageWorkflowError::from_display)? {
                DeleteWorkflowOutcome::Deleted => None,
                DeleteWorkflowOutcome::NotFound => Some(DeleteWorkflowFailure::NotFound),
                DeleteWorkflowOutcome::Busy => Some(DeleteWorkflowFailure::Busy),
            }
        }
    };
    Ok(MutateWorkflowResponse { ok: reason.is_none(), workflow_id: None, reason })
}

async fn read_image(services: &Arc<CreateImagesServices>, asset_id: &str) -> Result<Vec<u8>, ActionFault> {
    let asset_id = asset_id.to_owned();
    on_disk(services, move |services| services.assets.read(&asset_id).map_err(ImageWorkflowError::from_display))
        .await
        .map(|read| read.bytes)
        .map_err(|_| ActionFault::Failed)
}

/// Authorizes every asset in one pass over the ledger, in order; an entry is `None` for an asset an
/// action may not touch.
async fn authorize_images(
    services: &Arc<CreateImagesServices>,
    asset_ids: Vec<String>,
) -> Result<Vec<Option<AuthorizedImage>>, ActionFault> {
    on_disk(services, move |services| {
        // One asset (view, copy, reveal) takes the ledger's targeted lookup; Save All takes one pass.
        let generated = match asset_ids.as_slice() {
            [only] => services
                .coordinator
                .generated_asset(only)
                .map(|found| found.map(|found| (only.clone(), found)).into_iter().collect()),
            many => services.coordinator.generated_assets(many),
        }
        .map_err(ImageWorkflowError::from_display)?;
        let titles = workflow_titles(services);
        asset_ids
            .into_iter()
            .map(|asset_id| {
                let record = services.assets.get(&asset_id).map_err(ImageWorkflowError::from_display)?;
                let Some(media_type) = record.and_then(|record| ImageMediaType::parse(record.media_type.as_str()))
                else {
                    return Ok(None);
                };
                let workflow_id = match generated.get(&asset_id) {
                    Some(found) => Some(found.attempt.workflow_id.clone()),
                    None => services
                        .assets
                        .holders(&asset_id)
                        .map_err(ImageWorkflowError::from_display)?
                        .into_iter()
                        .find(|holder| holder.kind == StudioAssetHolderKind::ImagesWorkflow)
                        .map(|holder| holder.id),
                };
                Ok(workflow_id.map(|id| AuthorizedImage {
                    asset_id,
                    media_type,
                    workflow_title: titles.get(&id).cloned(),
                }))
            })
            .collect()
    })
    .await
    .map_err(|_| ActionFault::Failed)
}
