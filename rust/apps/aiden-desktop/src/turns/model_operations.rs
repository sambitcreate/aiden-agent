//! A chat's own image operations (`llm-client.ts`, "aiden.model-operations"): `generate_image`,
//! `list_operation_models` and `list_image_references`, with the keys of Settings → Image
//! Generation. A chat with a folder it may write can keep an image as a file and put it on its
//! design canvas, and may ask the local llama.cpp classifiers the user opted in (`classify`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use aiden_approvals::classifier_approval::classifier_approval_for;
use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::service::ApprovalNeed;
use aiden_chats::chat_artifacts::ChatImageAttachment;
use aiden_chats::store::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_design_canvas::canvas_tools::artifact_frames::CanvasImage;
use aiden_design_canvas::canvas_tools::handlers::FocusRequest;
use aiden_extensions::display_image::{DisplayImageExtensionRuntime, GeneratedImageInput};
use aiden_extensions::model_image_references::{Attachment, CurrentAttachments, ModelImageReferences};
use aiden_extensions::model_tools::{
    AccountOperation, ClassifierContext, ClassifierModel, ClassifierModels, ClassifierResult, DefaultImageModel,
    ModelOperationsExtension, ModelToolsHost, Operation, OperationRecord, OperationStatus, PlaceImages, PresentImage,
    SaveImage, SaveImageError, SavedImage, model_operation_provider_label,
};
use aiden_genui_core::visual_snapshots::is_visual_snapshot_attachment_id;
use aiden_image_generation::models::ImageContent;
use aiden_image_generation::runtime::ImageGenerationRuntime;
use aiden_image_generation::types::{ImageGenerationProviderId, ImageGenerationSnapshot};
use aiden_json::{Object, Value};
use aiden_limits::usage_accounting::{OperationUsage, model_operation_usage_record};
use aiden_limits::usage_store::{UsageRequestStatus, UsageStore};
use aiden_pi_ai::StopReason;
use aiden_provider_prefs::types::Provider;
use aiden_providers::local_classifier::{
    LlamaCppClassifier, LocalClassification, LocalClassifierModel, LocalClassifierModels,
};
use aiden_shared::browser_element_grab::is_grabbed_element_thumbnail_id;
use aiden_tools::coding::{BinaryWriteOptions, write_workspace_binary_file};
use async_trait::async_trait;
use base64::Engine as _;
use tokio::runtime::Handle;

use super::extensions::lock;
use super::generation::PiRuntime;
use crate::design::{DesignRuntimeNotification, DesktopDesignRuntime};

/// How long a turn waits for the saved image settings before it starts without them.
const SNAPSHOT_WAIT: Duration = Duration::from_secs(10);

/// Ends the summary of a `classify` card: a phone sees the summary, never the inputs.
const REVIEW_ON_THIS_COMPUTER: &str = ". Review the complete state and questions in Aiden Agent on your computer before allowing. Full classification inputs are available only there.";

/// The image services, once the app has started them.
#[derive(Clone)]
pub struct ImageServices {
    /// The app's async runtime.
    pub handle: Handle,
    /// The image registry and its keys.
    pub images: ImageGenerationRuntime,
    /// Design canvases.
    pub design: Arc<DesktopDesignRuntime>,
    /// What each turn's audience leaves out.
    pub audiences: Arc<crate::turn_audience::TurnAudiences>,
}

impl ImageServices {
    /// `imageGeneration.snapshot()`: cached and offline. Unreadable settings turn images off for
    /// the turn.
    pub(super) fn snapshot(&self) -> ImageGenerationSnapshot {
        let (send, receive) = std::sync::mpsc::channel();
        let (images, handle) = (self.images.clone(), self.handle.clone());
        // A turn may start on a runtime worker. A task spawned there waits in that worker's own
        // slot, which this wait would block, so a plain thread drives the load.
        std::thread::spawn(move || drop(send.send(handle.block_on(images.snapshot()))));
        match receive.recv_timeout(SNAPSHOT_WAIT) {
            Ok(Ok(snapshot)) => snapshot,
            Ok(Err(error)) => {
                eprintln!("aiden: could not load image generation settings for this chat: {error}");
                ImageGenerationSnapshot::default()
            }
            Err(error) => {
                eprintln!("aiden: could not load image generation settings for this chat: {error}");
                ImageGenerationSnapshot::default()
            }
        }
    }
}

/// The chat a turn runs in.
#[derive(Clone)]
pub(super) struct TurnChat {
    pub(super) chat_id: String,
    pub(super) workspace_id: Option<String>,
    pub(super) folder: Option<PathBuf>,
    pub(super) permission: String,
    pub(super) usage_source: &'static str,
    pub(super) remote: bool,
    pub(super) stores: Arc<PortableConfigStores>,
    pub(super) chats: Arc<ChatStore>,
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

impl TurnChat {
    /// `imageWorkspaceUnchanged`: the workspace still has this folder and file access.
    fn workspace_unchanged(&self) -> bool {
        let (Some(id), Some(folder)) = (&self.workspace_id, &self.folder) else { return false };
        let Ok(document) = self.stores.local.load() else { return false };
        let workspaces = document.get("workspaces").and_then(Value::as_array);
        let current = workspaces
            .and_then(|all| all.iter().find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(id)));
        let text = |key: &str| current.and_then(|workspace| workspace.get(key)).and_then(Value::as_str);
        text("folderPath").is_some_and(|path| same_folder(Path::new(path), folder))
            && text("permission") != Some("none")
    }

    /// The images of the chat as it is stored now, without those that only give context.
    pub(super) fn attachments(&self) -> Result<Vec<Attachment>, String> {
        let chat = self.chats.get(&self.chat_id).map_err(|error| error.to_string())?;
        let workspace = |id: Option<&str>| id.filter(|id| !id.is_empty()).unwrap_or("default").to_owned();
        let chat = chat
            .filter(|chat| {
                let stored = chat.get("workspaceId").and_then(Value::as_str);
                workspace(stored) == workspace(self.workspace_id.as_deref())
            })
            .ok_or("The reference image chat is no longer available in this workspace.")?;
        let messages = chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        Ok(messages
            .iter()
            .filter_map(|message| message.get("attachments").and_then(Value::as_array))
            .flatten()
            .filter(|attachment| {
                let id = attachment.get("id").and_then(Value::as_str).unwrap_or_default();
                !is_visual_snapshot_attachment_id(id) && !is_grabbed_element_thumbnail_id(id)
            })
            .filter_map(|attachment| serde_json::from_str(&aiden_json::to_string(attachment)).ok())
            .collect())
    }
}

#[async_trait]
impl CurrentAttachments for TurnChat {
    async fn read(&self, _signal: &CancelSignal) -> Result<Vec<Attachment>, String> {
        self.attachments()
    }
}

struct Presenter(Arc<DisplayImageExtensionRuntime>);

#[async_trait]
impl PresentImage for Presenter {
    async fn present(&self, tool_call_id: &str, image: &ImageContent, signal: &CancelSignal) -> Result<(), String> {
        let image = GeneratedImageInput { mime_type: image.mime_type.clone(), data: image.data.clone() };
        self.0.present_generated_image(tool_call_id, &image, Some(signal)).await
    }
}

struct WorkspaceFiles(TurnChat);

#[async_trait]
impl SaveImage for WorkspaceFiles {
    async fn save(
        &self,
        path: &str,
        image: &ImageContent,
        replace: bool,
        signal: &CancelSignal,
    ) -> Result<String, SaveImageError> {
        let Some(root) = self.0.folder.clone().filter(|_| self.0.workspace_unchanged()) else {
            return Err(SaveImageError::Failed("This chat's workspace folder changed or lost file access.".to_owned()));
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&image.data)
            .map_err(|error| SaveImageError::Failed(error.to_string()))?;
        let (path, stop) = (path.to_owned(), AbortSignal::new());
        let raised = stop.clone();
        let mut write = tokio::task::spawn_blocking(move || {
            let options = BinaryWriteOptions { replace: Some(replace), signal: Some(&raised) };
            write_workspace_binary_file(&root, &path, &bytes, options)
                .map_err(|error| SaveImageError::of_workspace(&error, replace))
        });
        let written = tokio::select! {
            written = &mut write => written,
            () = signal.cancelled() => {
                stop.abort();
                write.await
            }
        };
        written.unwrap_or_else(|error| Err(SaveImageError::Failed(error.to_string())))
    }
}

struct Canvas {
    chat: TurnChat,
    design: Arc<DesktopDesignRuntime>,
}

#[async_trait]
impl PlaceImages for Canvas {
    async fn place(&self, images: &[SavedImage], _signal: &CancelSignal) -> Result<Option<Vec<String>>, String> {
        let chat_id = &self.chat.chat_id;
        if !self.design.chat_record(chat_id).is_some_and(|chat| chat.design_mode) || !self.chat.workspace_unchanged() {
            return Ok(None);
        }
        let pages = self.design.turn_pages(chat_id, self.design.open_view_state(chat_id));
        let images: Vec<CanvasImage> = images
            .iter()
            .map(|image| CanvasImage {
                path: image.path.clone(),
                width: image.width as f64,
                height: image.height as f64,
            })
            .collect();
        let Some(placed) = crate::design::place_turn_images(&self.design, chat_id, &pages, &images).await? else {
            return Ok(None);
        };
        if !placed.frame_ids.is_empty() {
            self.design.emit_notification(DesignRuntimeNotification::FocusRequested(FocusRequest {
                chat_id: chat_id.clone(),
                page_id: placed.page_id,
                frame_ids: placed.frame_ids.clone(),
                focus_id: None,
                own: None,
            }));
        }
        Ok(Some(placed.frame_ids))
    }
}

/// The turn's llama.cpp classifiers. The client blocks, so it runs off the async threads.
struct Classifiers(Arc<LocalClassifierModels>);

fn classifier(model: LocalClassifierModel) -> ClassifierModel {
    ClassifierModel { provider: model.provider, id: model.id, name: model.name }
}

#[async_trait]
impl ClassifierModels for Classifiers {
    async fn get_available(&self, _signal: &CancelSignal) -> Result<Vec<ClassifierModel>, String> {
        Ok(self.0.available(None).into_iter().map(classifier).collect())
    }

    fn get_model(&self, provider: &str, id: &str) -> Option<ClassifierModel> {
        self.0.model(provider, id).map(classifier)
    }

    async fn classify(
        &self,
        model: &ClassifierModel,
        context: &ClassifierContext,
        signal: &CancelSignal,
    ) -> Result<ClassifierResult, String> {
        let (models, model, context, stop) = (Arc::clone(&self.0), model.clone(), context.clone(), signal.clone());
        let work = tokio::task::spawn_blocking(move || {
            let questions = context.questions.as_object().cloned().unwrap_or_default();
            models.classify(&model.provider, &model.id, &context.state, &questions, &|| stop.is_cancelled())
        });
        let outcome = tokio::select! {
            outcome = work => outcome.map_err(|error| error.to_string())?,
            // The request in flight ends by itself; its answer is dropped.
            () = signal.cancelled() => LocalClassification::Aborted("This operation was aborted".to_owned()),
        };
        let (answers, stop_reason, error_message) = match outcome {
            LocalClassification::Answered(answers) => (answers, StopReason::Stop, None),
            LocalClassification::Aborted(message) => (Object::new(), StopReason::Aborted, Some(message)),
            LocalClassification::Failed(message) => (Object::new(), StopReason::Error, Some(message)),
        };
        Ok(ClassifierResult { answers: Value::Object(answers), stop_reason, error_message, usage: None })
    }
}

struct Usage {
    store: Arc<UsageStore>,
    source: &'static str,
    classifiers: Option<Arc<LocalClassifierModels>>,
}

#[async_trait]
impl AccountOperation for Usage {
    async fn account(&self, record: OperationRecord) -> Result<(), String> {
        let local = record.operation == Operation::Classifier
            && self.classifiers.as_ref().is_some_and(|models| models.is_local_provider(&record.provider));
        let record = OperationUsage {
            provider: record.provider,
            provider_label: record.provider_label,
            model: record.model,
            model_label: record.model_label,
            status: match record.status {
                OperationStatus::Completed => UsageRequestStatus::Completed,
                OperationStatus::Failed => UsageRequestStatus::Failed,
                OperationStatus::Cancelled => UsageRequestStatus::Cancelled,
            },
            usage: record.usage,
        };
        // Image providers are always hosted; chat provider deployments never apply to them.
        self.store.record(&model_operation_usage_record(&record, &[], self.source, local))
    }
}

/// The classifiers a turn may ask: those of the providers opted in when it starts.
pub(super) fn local_classifiers(
    runtime: &PiRuntime,
    client: &Arc<LlamaCppClassifier>,
) -> Option<Arc<LocalClassifierModels>> {
    let models =
        LocalClassifierModels::new(&runtime.classifier_providers(), Arc::new(runtime.clone()), Arc::clone(client));
    (!models.is_empty()).then(|| Arc::new(models))
}

/// The local classifiers, and each classifier provider's id and label.
type ClassifierServices = (Arc<LocalClassifierModels>, Vec<(String, String)>);

/// `createPiModelTools(…)` for this turn, without the tools its audience leaves out.
pub(super) fn extension(
    services: &ImageServices,
    chat: &TurnChat,
    snapshot: &ImageGenerationSnapshot,
    runtime: &Arc<DisplayImageExtensionRuntime>,
    references: &Arc<ModelImageReferences>,
    usage: &Arc<UsageStore>,
    classifiers: Option<ClassifierServices>,
) -> ModelOperationsExtension {
    let (classifiers, labels) = classifiers.unzip();
    let labels = labels.unwrap_or_default();
    let excluded = services.audiences.of(&chat.chat_id).excluded_tool_names;
    // An image is kept as a file where this chat could write one with `write_file`, and put on
    // the canvas where the canvas tools could. Both look at the workspace again when they run.
    let saves = chat.folder.is_some()
        && !matches!(chat.permission.as_str(), "none" | "read-only")
        && !excluded.contains("write_file");
    let places =
        saves && !chat.remote && services.design.design_mode_enabled() && !excluded.contains("canvas_place_frame");
    let host = ModelToolsHost {
        references: Some(references.clone()),
        save: saves.then(|| Arc::new(WorkspaceFiles(chat.clone())) as Arc<dyn SaveImage>),
        place: places
            .then(|| Arc::new(Canvas { chat: chat.clone(), design: services.design.clone() }) as Arc<dyn PlaceImages>),
        provider_label: Some(Arc::new(move |id, operation| match operation {
            Operation::Classifier => model_operation_provider_label(id, &labels, None),
            _ => ImageGenerationProviderId::parse(id)
                .map_or_else(|| id.to_owned(), |provider| provider.display_name().to_owned()),
        })),
        account: Some(Arc::new(Usage {
            store: usage.clone(),
            source: chat.usage_source,
            classifiers: classifiers.clone(),
        })),
        classifier_models: classifiers.map(|models| Arc::new(Classifiers(models)) as Arc<dyn ClassifierModels>),
        ..ModelToolsHost::new(Arc::new(services.images.clone()), Arc::new(Presenter(runtime.clone())))
    };
    let default_model = snapshot.default_model.as_ref().map(|model| DefaultImageModel {
        provider: model.provider.as_str().to_owned(),
        id: model.id.clone(),
        name: model.name.clone(),
    });
    ModelOperationsExtension::new(host, default_model.as_ref()).without(|name| excluded.contains(name))
}

/// Adds the whole payload of a `classify` call to its card, which can't be allowed without it. A call that
/// can't be shown in full is refused.
pub(super) fn review_classification(providers: &[Provider], args: &Object, need: ApprovalNeed) -> ApprovalNeed {
    let ApprovalNeed::Ask(mut ask) = need else { return need };
    let id = args.get("provider").and_then(Value::as_str);
    let label = providers.iter().find(|provider| Some(provider.id.as_str()) == id).map(|one| one.label.as_str());
    match classifier_approval_for(&Value::Object(args.clone()), label) {
        Ok(details) => {
            ask.details = Some(details.to_value());
            ask.summary.push_str(REVIEW_ON_THIS_COMPUTER);
            ApprovalNeed::Ask(ask)
        }
        Err(reason) => ApprovalNeed::Refuse(reason),
    }
}

/// An image this reply has shown, as one it may send again.
pub(super) fn reference_of(image: &ChatImageAttachment) -> Option<Attachment> {
    serde_json::from_value(serde_json::json!({
        "id": image.id, "name": image.name, "mimeType": image.mime_type, "kind": "image",
        "size": image.size, "data": image.data,
    }))
    .ok()
}

/// The images each running turn may send, for its approval cards.
#[derive(Default)]
pub(super) struct TurnReferences(Mutex<HashMap<String, (Handle, Arc<ModelImageReferences>)>>);

impl TurnReferences {
    pub(super) fn set(&self, chat_id: &str, handle: Handle, references: Arc<ModelImageReferences>) {
        lock(&self.0).insert(chat_id.to_owned(), (handle, references));
    }

    pub(super) fn clear(&self, chat_id: &str) {
        lock(&self.0).remove(chat_id);
    }

    /// Adds the exact images a `generate_image` call sends to its card. A call whose images can't
    /// be verified is refused.
    pub(super) fn disclose(&self, chat_id: &str, args: &Object, need: ApprovalNeed) -> ApprovalNeed {
        let ApprovalNeed::Ask(mut ask) = need else { return need };
        let Some((handle, references)) = lock(&self.0).get(chat_id).cloned() else {
            return ApprovalNeed::Ask(ask);
        };
        let (send, receive) = std::sync::mpsc::channel();
        let args = args.clone();
        handle.spawn(async move { drop(send.send(references.disclosure(&args, &CancelSignal::new()).await)) });
        match receive.recv() {
            Ok(Ok(disclosure)) => {
                ask.summary.push_str(&disclosure);
                ApprovalNeed::Ask(ask)
            }
            Ok(Err(reason)) => ApprovalNeed::Refuse(reason),
            Err(_) => ApprovalNeed::Refuse("Reference images could not be verified.".to_owned()),
        }
    }
}
