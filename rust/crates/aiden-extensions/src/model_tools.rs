//! Ports main/services/pi-model-tools.ts: the chat's own image and classifier operations
//! (`list_operation_models`, `generate_image`, `classify`, `list_image_references`).
//!
//! Image operations see only the image registry, with the keys of Settings → Image Generation;
//! classification sees only the classifier registry. Neither tool takes a key or an address. What
//! a provider was paid for is always accounted, and its usage survives whatever happens next.

use std::future::Future;
use std::sync::Arc;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::RuntimeExtension;
use aiden_approvals::classifier_approval::{CLASSIFIER_JSON_BYTES, ClassifierRequest, parse_classifier_request};
use aiden_core::utf16_prefix;
use aiden_image_generation::abort::{AbortController, AbortSignal};
use aiden_image_generation::image_output::{
    ImageOverflow, ImageSize, MAX_GENERATED_IMAGES, ParsedGeneratedImages, parse_generated_images,
};
use aiden_image_generation::models::{ImageContent, ImageModel, ImagesContext, ImagesItem, ImagesOptions};
use aiden_image_generation::runtime::ImageModels;
use aiden_json::bounded::{JsonCopyBounds, copy_bounded_json, utf8_size};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{Content, StopReason, Usage};
use aiden_shared::bots::util::js_trim;
use aiden_tools::image_save::{IMAGE_ASPECT_RATIOS, check_image_save_path, is_image_aspect_ratio};
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;

/// `IMAGE_GENERATION_SETUP_HINT`.
pub const IMAGE_GENERATION_SETUP_HINT: &str = "Add an image key in Settings → Web & Media → Image Generation.";

/// `IMAGE_GENERATION_UNAVAILABLE_PROMPT`: the system prompt of a folderless chat whose image
/// generation is not set up (it gets no image tools).
pub const IMAGE_GENERATION_UNAVAILABLE_PROMPT: &str = "Image generation isn't set up. If the user asks for an image, tell them to add an image key in Settings → Web & Media → Image Generation.";

const MAX_LISTED: usize = 100;
const MAX_REFERENCE_PIXELS: u64 = 40_000_000;
const ABORTED: &str = "This operation was aborted";

pub(crate) fn check(signal: &CancelSignal) -> Result<(), String> {
    if signal.is_cancelled() { Err(ABORTED.to_owned()) } else { Ok(()) }
}

/// Runs `work` with an image-registry signal raised with `signal`.
async fn bridged<T, F: Future<Output = T>>(signal: &CancelSignal, work: impl FnOnce(AbortSignal) -> F) -> T {
    let controller = AbortController::new();
    let mut work = std::pin::pin!(work(controller.signal()));
    tokio::select! {
        biased;
        () = signal.cancelled() => controller.abort(),
        value = &mut work => return value,
    }
    work.await
}

// ---------------------------------------------------------------------------------------------
// Prompt and accounting

/// The default image model, as the image runtime's snapshot reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultImageModel {
    /// The provider.
    pub provider: String,
    /// The model.
    pub id: String,
    /// A curated name or the id, never text fetched from a provider.
    pub name: String,
}

/// `piModelOperationsSystemPrompt`: names only the default image model, and classifiers only when
/// `classify` is offered.
pub fn model_operations_system_prompt(default_model: Option<&DefaultImageModel>, classifiers: bool) -> String {
    let tools = if classifiers {
        "Use list_operation_models to discover image-generation and classifier models. generate_image and classify send data to the selected provider and require explicit approval because they may incur charges. Generated images appear inline in this chat."
    } else {
        "Use list_operation_models to discover image-generation models. generate_image sends data to the selected provider and requires explicit approval because it may incur charges. Generated images appear inline in this chat."
    };
    let model = match default_model {
        Some(DefaultImageModel { provider, id, name }) => {
            format!("Default image model: {provider}/{id} ({name}). Use it unless the user asks for another.")
        }
        None => format!(
            "No image model is available yet. If the user asks for an image, tell them: {IMAGE_GENERATION_SETUP_HINT}"
        ),
    };
    format!(
        "{tools} {model} Image-generation keys and models are managed in Settings → Web & Media → Image Generation, separately from chat providers."
    )
}

/// `piModelOperationUsage`: a codemode result already adds up its children's usage, so only the
/// provider operations themselves add to the turn.
pub fn model_operation_usage<'a>(tool_name: &str, result: &'a AgentToolResult) -> Option<&'a Usage> {
    result.usage.as_ref().filter(|_| matches!(tool_name, "generate_image" | "classify"))
}

/// `piModelOperationProviderLabel`.
pub fn model_operation_provider_label(
    provider_id: &str,
    configured: &[(String, String)],
    builtin_label: Option<&str>,
) -> String {
    let configured = configured.iter().find(|(id, _)| id == provider_id).map(|(_, label)| label.as_str());
    configured.or(builtin_label).unwrap_or(provider_id).to_owned()
}

/// Which registry served a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// The image registry.
    Image,
    /// The classifier registry.
    Classifier,
}

/// How a paid call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationStatus {
    /// The provider answered, whatever became of its answer.
    Completed,
    /// It failed.
    Failed,
    /// It was stopped.
    Cancelled,
}

impl OperationStatus {
    /// The status as the usage ledger stores it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One provider call (`onUsage`'s record).
#[derive(Debug, Clone, PartialEq)]
pub struct OperationRecord {
    /// The registry.
    pub operation: Operation,
    /// The provider's id.
    pub provider: String,
    /// Its name.
    pub provider_label: String,
    /// The model's id.
    pub model: String,
    /// Its name.
    pub model_label: String,
    /// What the provider reported.
    pub usage: Option<Usage>,
    /// How it ended.
    pub status: OperationStatus,
}

// ---------------------------------------------------------------------------------------------
// The host

/// A model that answers structured questions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifierModel {
    /// The provider.
    pub provider: String,
    /// The model.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// `ClassifierContext`: validated state and questions.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifierContext {
    /// The state.
    pub state: Value,
    /// The questions by name.
    pub questions: Value,
}

/// `ClassifierResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifierResult {
    /// The answers by question, unchecked.
    pub answers: Value,
    /// How it ended.
    pub stop_reason: StopReason,
    /// Why it failed.
    pub error_message: Option<String>,
    /// What the provider reported.
    pub usage: Option<Usage>,
}

/// The classifier half of Pi's `Models`.
#[async_trait]
pub trait ClassifierModels: Send + Sync {
    /// The configured classifiers.
    async fn get_available(&self, signal: &CancelSignal) -> Result<Vec<ClassifierModel>, String>;
    /// One of them.
    fn get_model(&self, provider: &str, id: &str) -> Option<ClassifierModel>;
    /// Asks it.
    async fn classify(
        &self,
        model: &ClassifierModel,
        context: &ClassifierContext,
        signal: &CancelSignal,
    ) -> Result<ClassifierResult, String>;
}

/// `PiModelImageReference`: what may be said about an image without sending it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageReference {
    /// Its id in this chat.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its media type.
    pub mime_type: String,
    /// Its size.
    pub bytes: u64,
}

/// An image resolved from its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImage {
    /// Its name.
    pub name: String,
    /// Its bytes.
    pub image: ImageContent,
}

/// The images of this chat a call may send along.
#[async_trait]
pub trait ImageReferences: Send + Sync {
    /// Every one of them.
    async fn list_images(&self, signal: &CancelSignal) -> Result<Vec<ImageReference>, String>;
    /// These, in this order, against one reading of the chat.
    async fn resolve_images(&self, ids: &[String], signal: &CancelSignal) -> Result<Vec<ResolvedImage>, String>;
}

/// Why an image was not saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveImageError {
    /// A file is there, and this save may only create one.
    Exists,
    /// Anything else, for the model to read.
    Failed(String),
}

impl SaveImageError {
    /// The workspace writer's refusal. It names an occupied path only when it may not replace one.
    pub fn of_workspace(error: &aiden_tools::seam::ToolError, replace: bool) -> Self {
        if !replace && error.message.ends_with("already exists, and only the file the approval named may be replaced.")
        {
            Self::Exists
        } else {
            Self::Failed(error.message.clone())
        }
    }
}

/// `PiModelSavedImage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedImage {
    /// Where it is, in the workspace.
    pub path: String,
    /// Its width in pixels.
    pub width: u64,
    /// Its height in pixels.
    pub height: u64,
}

/// Shows generated images in the chat.
#[async_trait]
pub trait PresentImage: Send + Sync {
    /// Shows one.
    async fn present(&self, tool_call_id: &str, image: &ImageContent, signal: &CancelSignal) -> Result<(), String>;
}

/// Writes generated images into the workspace, with `write_file`'s protections.
#[async_trait]
pub trait SaveImage: Send + Sync {
    /// Writes one and returns the path written. Without `replace` it only ever creates a file.
    async fn save(
        &self,
        path: &str,
        image: &ImageContent,
        replace: bool,
        signal: &CancelSignal,
    ) -> Result<String, SaveImageError>;
}

/// Puts saved images on the chat's design canvas.
#[async_trait]
pub trait PlaceImages: Send + Sync {
    /// The frames showing them, or `None` when design mode is off.
    async fn place(&self, images: &[SavedImage], signal: &CancelSignal) -> Result<Option<Vec<String>>, String>;
}

/// Records provider calls. A failure to record never changes the call's outcome.
#[async_trait]
pub trait AccountOperation: Send + Sync {
    /// Records one.
    async fn account(&self, record: OperationRecord) -> Result<(), String>;
}

/// Names a provider of a registry.
pub type ProviderLabel = Arc<dyn Fn(&str, Operation) -> String + Send + Sync>;

/// `PiModelToolsHost`. What is absent has no tool, or no argument.
#[derive(Clone)]
pub struct ModelToolsHost {
    /// The image registry.
    pub image_models: Arc<dyn ImageModels>,
    /// The classifier registry; without one there is no `classify`.
    pub classifier_models: Option<Arc<dyn ClassifierModels>>,
    /// This chat's images; without them there is no `list_image_references`.
    pub references: Option<Arc<dyn ImageReferences>>,
    /// Shows generated images.
    pub present: Arc<dyn PresentImage>,
    /// Only for a chat that may write files; without it there is no `savePath`.
    pub save: Option<Arc<dyn SaveImage>>,
    /// Only for a chat that could use the canvas; without it there is no `placeOnCanvas`.
    pub place: Option<Arc<dyn PlaceImages>>,
    /// Provider names; ids otherwise.
    pub provider_label: Option<ProviderLabel>,
    /// The usage ledger.
    pub account: Option<Arc<dyn AccountOperation>>,
}

impl ModelToolsHost {
    /// A host that only generates and shows images.
    pub fn new(image_models: Arc<dyn ImageModels>, present: Arc<dyn PresentImage>) -> Self {
        Self {
            image_models,
            classifier_models: None,
            references: None,
            present,
            save: None,
            place: None,
            provider_label: None,
            account: None,
        }
    }

    async fn account(&self, model: (Operation, &str, &str, &str), usage: Option<Usage>, status: OperationStatus) {
        let Some(ledger) = &self.account else { return };
        let (operation, provider, id, name) = model;
        let provider_label =
            self.provider_label.as_ref().map_or_else(|| provider.to_owned(), |label| label(provider, operation));
        // The ledger reports its own faults; they must not hide a paid result.
        let _recorded = ledger
            .account(OperationRecord {
                operation,
                provider: provider.to_owned(),
                provider_label,
                model: id.to_owned(),
                model_label: name.to_owned(),
                usage,
                status,
            })
            .await;
    }
}

fn status_of(stop_reason: StopReason, signal: &CancelSignal) -> OperationStatus {
    if signal.is_cancelled() || stop_reason == StopReason::Aborted {
        OperationStatus::Cancelled
    } else if stop_reason == StopReason::Stop {
        OperationStatus::Completed
    } else {
        OperationStatus::Failed
    }
}

// ---------------------------------------------------------------------------------------------
// Saved files

fn type_of_extension(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        _ => None,
    }
}

/// `imageSavePaths`: the first image at `save_path`, the rest with -2, -3 and so on before the
/// extension, which always follows the image's real type.
///
/// # Errors
/// When an image is of no type a file can have.
pub fn image_save_paths(save_path: &str, mime_types: &[&str]) -> Result<Vec<String>, String> {
    let asked = save_path.rfind('.').map(|dot| &save_path[dot..]).and_then(|ext| Some((ext, type_of_extension(ext)?)));
    let stem = asked.map_or(save_path, |(extension, _)| &save_path[..save_path.len() - extension.len()]);
    mime_types
        .iter()
        .enumerate()
        .map(|(index, mime_type)| {
            let extension = match *mime_type {
                "image/png" => ".png",
                "image/jpeg" => ".jpg",
                "image/gif" => ".gif",
                "image/webp" => ".webp",
                _ => return Err("Generated images must be PNG, JPEG, GIF or WebP.".to_owned()),
            };
            // The person's spelling (hero.jpeg, hero.PNG) stays when the type matches it.
            let chosen = asked.filter(|(_, asked)| asked == mime_type).map_or(extension, |(spelled, _)| spelled);
            let number = if index == 0 { String::new() } else { format!("-{}", index + 1) };
            Ok(format!("{stem}{number}{chosen}"))
        })
        .collect()
}

/// `imageSaveMayReplace`: only the exact file the approval named may be replaced.
pub fn image_save_may_replace(save_path: &str, path: &str) -> bool {
    path == save_path
}

/// `keepGeneratedImages`: saves the images and, when asked, puts them on the canvas. The images are
/// in the chat already, so a file that cannot be saved is reported, not a failure.
async fn keep_generated_images(
    save: &dyn SaveImage,
    place: Option<&dyn PlaceImages>,
    parsed: &ParsedGeneratedImages,
    save_path: &str,
    signal: &CancelSignal,
) -> Result<Vec<String>, String> {
    let types: Vec<&str> = parsed.images.iter().map(|image| image.mime_type.as_str()).collect();
    let mut saved = Vec::new();
    let mut problems = Vec::new();
    for ((target, image), size) in image_save_paths(save_path, &types)?.iter().zip(&parsed.images).zip(&parsed.sizes) {
        check(signal)?;
        match save.save(target, image, image_save_may_replace(save_path, target), signal).await {
            Ok(path) => saved.push(SavedImage { path, width: size.width, height: size.height }),
            Err(_) if signal.is_cancelled() => return Err(ABORTED.to_owned()),
            Err(SaveImageError::Exists) => problems.push(format!(
                "Did not save {target}: a file is already there, and only the exact savePath may replace a file (numbered extras and a name whose extension follows the image's real type are only ever new files). Pass that path as savePath to replace it, or another name to keep both."
            )),
            Err(SaveImageError::Failed(reason)) => problems.push(format!("Could not save {target}: {reason}")),
        }
    }
    let mut notes = Vec::new();
    if !saved.is_empty() {
        let paths: Vec<&str> = saved.iter().map(|image| image.path.as_str()).collect();
        notes.push(format!("Saved in the workspace as {}.", paths.join(", ")));
    }
    notes.append(&mut problems);
    let Some(place) = place.filter(|_| !saved.is_empty()) else { return Ok(notes) };
    check(signal)?;
    notes.push(match place.place(&saved, signal).await {
        Ok(None) => "Design mode is off, so the design canvas was left alone.".to_owned(),
        Ok(Some(frames)) if frames.is_empty() => {
            "The design canvas has no room for another frame, so the image is only in the workspace.".to_owned()
        }
        Ok(Some(frames)) => {
            let plural = if frames.len() == 1 { "" } else { "s" };
            format!("On the design canvas as frame{plural} {}.", frames.join(", "))
        }
        Err(_) if signal.is_cancelled() => return Err(ABORTED.to_owned()),
        Err(reason) => format!("Could not put the image on the design canvas: {reason}"),
    });
    Ok(notes)
}

// ---------------------------------------------------------------------------------------------
// Arguments

/// `text`: a string that says something, of at most `limit` bytes.
pub(crate) fn required_text(value: Option<&Value>, limit: usize, label: &str) -> Result<String, String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !js_trim(text).is_empty() && text.len() <= limit)
        .map(str::to_owned)
        .ok_or_else(|| format!("Invalid {label}."))
}

/// `fields`: an object with no other keys than these.
fn only_fields(value: &Object, allowed: &[&str], label: &str) -> Result<(), String> {
    if value.iter().all(|(key, _)| allowed.contains(&key.as_str())) {
        Ok(())
    } else {
        Err(format!("Invalid {label} fields."))
    }
}

/// `resolvePiModelImageInputs`: only images of this chat, checked as a whole before anything is
/// sent.
///
/// # Errors
/// When an id is foreign or repeated, or the images are malformed or too large together.
pub async fn resolve_image_inputs(
    references: Option<&dyn ImageReferences>,
    ids: Option<&Value>,
    signal: &CancelSignal,
) -> Result<(Vec<ImageContent>, Vec<ImageReference>), String> {
    let Some(ids) = ids else { return Ok(Default::default()) };
    let ids = ids
        .as_array()
        .filter(|ids| ids.len() <= MAX_GENERATED_IMAGES)
        .ok_or("Use at most 4 reference image IDs.")?
        .iter()
        .map(|id| required_text(Some(id), 128, "reference image ID"))
        .collect::<Result<Vec<_>, _>>()?;
    if ids.iter().enumerate().any(|(index, id)| ids[..index].contains(id)) {
        return Err("Reference image IDs must be unique.".to_owned());
    }
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let references = references.ok_or("Reference images are unavailable in this chat.")?;
    check(signal)?;
    let resolved = references.resolve_images(&ids, signal).await?;
    check(signal)?;
    if resolved.len() != ids.len() {
        return Err("Reference images could not be resolved.".to_owned());
    }
    let mut names = Vec::with_capacity(resolved.len());
    let mut items = Vec::with_capacity(resolved.len());
    for ResolvedImage { name, image } in resolved {
        names.push(required_text(Some(&Value::from(name)), 256, "reference image name")?);
        items.push(ImagesItem::Image(image));
    }
    let parsed = parse_generated_images(&items, "Reference image", ImageOverflow::Reject)?;
    if parsed.sizes.iter().map(|size| size.pixels()).fold(0, u64::saturating_add) > MAX_REFERENCE_PIXELS {
        return Err("Reference images exceed the 40-million decoded-pixel limit.".to_owned());
    }
    let described = ids
        .into_iter()
        .zip(names)
        .zip(parsed.images.iter().zip(&parsed.sizes))
        .map(|((id, name), (image, size)): (_, (&ImageContent, &ImageSize))| ImageReference {
            id,
            name,
            mime_type: image.mime_type.clone(),
            bytes: size.bytes as u64,
        })
        .collect();
    Ok((parsed.images, described))
}

fn valid_answer(answer: &Value, question: &Value) -> Result<(), String> {
    let kind = question.get("type").and_then(Value::as_str).unwrap_or_default();
    let answer = answer
        .as_object()
        .filter(|answer| answer.get("type").and_then(Value::as_str) == Some(kind))
        .ok_or("Classifier answer type mismatch.")?;
    let is_probability =
        |value: Option<&Value>| value.and_then(Value::as_f64).is_some_and(|value| (0.0..=1.0).contains(&value));
    match kind {
        "bool" => {
            only_fields(answer, &["type", "probability"], "bool answer")?;
            if !is_probability(answer.get("probability")) {
                return Err("Invalid classifier probability.".to_owned());
            }
        }
        "score" => {
            only_fields(answer, &["type", "score", "confidence"], "score answer")?;
            let count = question.get("criteria").and_then(Value::as_array).map_or(0, |criteria| criteria.len());
            let highest = count.saturating_sub(1) as f64;
            let in_range =
                answer.get("score").and_then(Value::as_f64).is_some_and(|score| (0.0..=highest).contains(&score));
            if !in_range || !is_probability(answer.get("confidence")) {
                return Err("Invalid classifier score.".to_owned());
            }
        }
        _ => {
            only_fields(answer, &["type", "choice", "probabilities", "confidence"], "choice answer")?;
            let criteria = question.get("criteria").and_then(Value::as_object).ok_or("Invalid classifier choice.")?;
            let offered = |label: &str| criteria.get(label).is_some();
            let valid = answer.get("choice").and_then(Value::as_str).is_some_and(offered)
                && is_probability(answer.get("confidence"))
                && answer.get("probabilities").and_then(Value::as_object).is_some_and(|probabilities| {
                    probabilities.len() == criteria.len()
                        && probabilities.iter().all(|(label, value)| offered(label) && is_probability(Some(value)))
                });
            if !valid {
                return Err("Invalid classifier choice.".to_owned());
            }
        }
    }
    Ok(())
}

/// `validAnswers`: one well-formed answer to each question asked, and nothing else.
fn valid_answers(value: &Value, requested: &Value) -> Result<Object, String> {
    let bounds =
        JsonCopyBounds { max_nodes: 4096, max_depth: 16, max_size: CLASSIFIER_JSON_BYTES as i64, measure: utf8_size };
    let copy = copy_bounded_json(value, &bounds)
        .ok_or("Invalid classifier answers: expected plain JSON within its size, depth and node limits.")?;
    // The copy's budget leaves escapes out; the exact encoding is what counts.
    let bytes = aiden_json::to_string(&copy).len();
    let Value::Object(answers) = copy else {
        return Err("Invalid classifier answers: expected a JSON object.".to_owned());
    };
    if bytes > CLASSIFIER_JSON_BYTES {
        return Err("Invalid classifier answers: JSON limits exceeded.".to_owned());
    }
    let requested = requested.as_object().ok_or("Classifier answers do not match the requested questions.")?;
    if answers.len() != requested.len() || answers.iter().any(|(key, _)| requested.get(key).is_none()) {
        return Err("Classifier answers do not match the requested questions.".to_owned());
    }
    for (key, question) in requested.iter() {
        valid_answer(answers.get(key).unwrap_or(&Value::Null), question)?;
    }
    Ok(answers)
}

// ---------------------------------------------------------------------------------------------
// Results

fn error_result(message: &str, usage: Option<Usage>) -> AgentToolResult {
    AgentToolResult {
        content: vec![Content::text(utf16_prefix(message, 4096))],
        usage,
        is_error: Some(true),
        ..AgentToolResult::default()
    }
}

fn structured(content: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![Content::text(aiden_json::to_string(&content))],
        structured_content: Some(content),
        ..AgentToolResult::default()
    }
}

/// "Image generation error." for a result that says nothing more.
fn stopped(what: &str, stop_reason: StopReason) -> String {
    let reason = aiden_json::to_value(&stop_reason).ok();
    format!("{what} {}.", reason.as_ref().and_then(Value::as_str).unwrap_or("error"))
}

// ---------------------------------------------------------------------------------------------
// The tools

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    List,
    Generate,
    Classify,
    References,
}

struct ModelTool {
    kind: Kind,
    host: Arc<ModelToolsHost>,
    description: String,
    parameters: Value,
}

impl ModelTool {
    async fn list(&self, args: &Object, signal: &CancelSignal) -> Result<AgentToolResult, String> {
        check(signal)?;
        only_fields(args, &["type"], "model list")?;
        let asked = match args.get("type") {
            None => None,
            Some(value) => match value.as_str() {
                Some("image") => Some(Operation::Image),
                Some("classifier") => Some(Operation::Classifier),
                _ => return Err("Model type must be image or classifier.".to_owned()),
            },
        };
        let classifiers = self.host.classifier_models.as_ref();
        if asked == Some(Operation::Classifier) && classifiers.is_none() {
            return Err("Classifier models are not available in this chat.".to_owned());
        }
        let name = |provider: &str, id: &str, label: &str| -> Result<[String; 3], String> {
            Ok([
                required_text(Some(&Value::from(provider)), 128, "provider")?,
                required_text(Some(&Value::from(id)), 256, "model")?,
                required_text(Some(&Value::from(label)), 512, "model name")?,
            ])
        };
        let mut models = Vec::new();
        let mut truncated = false;
        if asked != Some(Operation::Classifier) {
            let available = bridged(signal, |abort| async move {
                self.host.image_models.get_available(None, &abort).await.map_err(|error| error.to_string())
            })
            .await?;
            check(signal)?;
            truncated = available.len() > MAX_LISTED;
            for model in available.iter().take(MAX_LISTED) {
                let [provider, id, label] = name(&model.provider, &model.id, &model.name)?;
                models.push(json!({
                    "provider": provider, "model": id, "label": label, "type": "image",
                    "acceptsReferenceImages": model.accepts_images(),
                }));
            }
        }
        let no_image_model = asked != Some(Operation::Classifier) && models.is_empty();
        if let Some(classifiers) = classifiers.filter(|_| asked != Some(Operation::Image)) {
            let available = classifiers.get_available(signal).await?;
            check(signal)?;
            for model in available {
                if models.len() >= MAX_LISTED {
                    truncated = true;
                    break;
                }
                let [provider, id, label] = name(&model.provider, &model.id, &model.name)?;
                models.push(json!({ "provider": provider, "model": id, "label": label, "type": "classifier" }));
            }
        }
        let mut content = Object::new();
        content.insert("models", Value::Array(models));
        content.insert("truncated", Value::Bool(truncated));
        if no_image_model && !truncated {
            let setup = format!("No image model is available. {IMAGE_GENERATION_SETUP_HINT}");
            content.insert("imageSetup", Value::from(setup));
        }
        Ok(structured(Value::Object(content)))
    }

    async fn generate(&self, id: &str, args: &Object, signal: &CancelSignal) -> Result<AgentToolResult, String> {
        check(signal)?;
        let host = &*self.host;
        let mut allowed = vec!["provider", "model", "prompt", "referenceImageIds", "aspectRatio"];
        if host.save.is_some() {
            allowed.push("savePath");
            if host.place.is_some() {
                allowed.push("placeOnCanvas");
            }
        }
        only_fields(args, &allowed, "image request")?;
        let ratio = args.get("aspectRatio");
        if ratio.is_some() && !is_image_aspect_ratio(ratio) {
            return Err(format!("Aspect ratio must be one of {}.", IMAGE_ASPECT_RATIOS.join(", ")));
        }
        // Checked before the paid request, so a path that could never be saved costs nothing.
        let save_path = match args.get("savePath") {
            None => None,
            Some(path) => Some(check_image_save_path(path.as_str().ok_or("Invalid savePath.")?)?),
        };
        let place_on_canvas = match args.get("placeOnCanvas") {
            None => false,
            Some(place) => place.as_bool().ok_or("placeOnCanvas must be true or false.")?,
        };
        if place_on_canvas && save_path.is_none() {
            return Err("placeOnCanvas needs savePath: the canvas shows a file saved in the workspace, such as design/assets/hero.png.".to_owned());
        }
        let provider = required_text(args.get("provider"), 128, "provider")?;
        let model_id = required_text(args.get("model"), 256, "model")?;
        let prompt = required_text(args.get("prompt"), 16_384, "image prompt")?;
        let is_asked = |model: &ImageModel| model.provider == provider && model.id == model_id;
        let model = host.image_models.get_model(&provider, &model_id).filter(|model| is_asked(model)).ok_or_else(|| {
            format!("Unknown image model. Use list_operation_models to find an available image model. {IMAGE_GENERATION_SETUP_HINT}")
        })?;
        // A registered model is listed only when its provider has an image key.
        let of_provider = provider.as_str();
        let available = bridged(signal, |abort| async move {
            host.image_models.get_available(Some(of_provider), &abort).await.map_err(|error| error.to_string())
        })
        .await?;
        check(signal)?;
        if !available.iter().any(|model| is_asked(model)) {
            return Err(format!("This image model's provider has no image key. {IMAGE_GENERATION_SETUP_HINT}"));
        }
        let (references, _) =
            resolve_image_inputs(host.references.as_deref(), args.get("referenceImageIds"), signal).await?;
        if !references.is_empty() && !model.accepts_images() {
            return Err("This image model does not support reference images.".to_owned());
        }
        check(signal)?;

        let context = ImagesContext::new(prompt, references);
        let aspect_ratio = ratio.and_then(Value::as_str).map(str::to_owned);
        let (request, chosen) = (&context, &*model);
        let result = bridged(signal, |abort| async move {
            let options = ImagesOptions { signal: abort, aspect_ratio, ..ImagesOptions::default() };
            host.image_models.generate_images(chosen, request, &options).await
        })
        .await;
        let status = status_of(result.stop_reason, signal);
        host.account((Operation::Image, &model.provider, &model.id, &model.name), result.usage.clone(), status).await;
        if signal.is_cancelled() {
            return Ok(error_result("Image generation aborted.", result.usage));
        }
        if result.stop_reason != StopReason::Stop {
            let message = result.error_message.unwrap_or_else(|| stopped("Image generation", result.stop_reason));
            return Ok(error_result(&message, result.usage));
        }
        let place = host.place.as_deref().filter(|_| place_on_canvas);
        let kept = self.show(id, &result.output, save_path.as_deref(), place, signal).await;
        Ok(match kept {
            Ok((parsed, text)) => {
                let images = parsed.images.into_iter().map(|image| {
                    Content::Image(aiden_pi_ai::ImageContent { data: image.data, mime_type: image.mime_type })
                });
                AgentToolResult {
                    content: std::iter::once(Content::text(text)).chain(images).collect(),
                    usage: result.usage,
                    ..AgentToolResult::default()
                }
            }
            Err(message) => error_result(&message, result.usage),
        })
    }

    /// Shows what was paid for and keeps it where asked. Every image is checked before the first is
    /// shown.
    async fn show(
        &self,
        id: &str,
        output: &[ImagesItem],
        save_path: Option<&str>,
        place: Option<&dyn PlaceImages>,
        signal: &CancelSignal,
    ) -> Result<(ParsedGeneratedImages, String), String> {
        let parsed = parse_generated_images(output, "Generated image", ImageOverflow::Reject)?;
        for image in &parsed.images {
            check(signal)?;
            self.host.present.present(id, image, signal).await?;
        }
        check(signal)?;
        let count = parsed.images.len();
        let mut lines = vec![if parsed.description.is_empty() {
            format!("Generated {count} image{}.", if count == 1 { "" } else { "s" })
        } else {
            parsed.description.clone()
        }];
        if let (Some(save), Some(path)) = (self.host.save.as_deref(), save_path) {
            lines.extend(keep_generated_images(save, place, &parsed, path, signal).await?);
        }
        check(signal)?;
        Ok((parsed, lines.join("\n")))
    }

    async fn classify(&self, args: &Object, signal: &CancelSignal) -> Result<AgentToolResult, String> {
        check(signal)?;
        let ClassifierRequest { provider, model_id: model, state, questions } =
            parse_classifier_request(&Value::Object(args.clone()))?;
        let context = ClassifierContext { state, questions };
        let classifiers =
            self.host.classifier_models.as_ref().ok_or("Classifier models are not available in this chat.")?;
        let model = classifiers
            .get_model(&provider, &model)
            .filter(|found| found.provider == provider && found.id == model)
            .ok_or("Unknown classifier model. Use list_operation_models to find a configured classifier model.")?;
        let billed = (Operation::Classifier, model.provider.as_str(), model.id.as_str(), model.name.as_str());
        let result = match classifiers.classify(&model, &context, signal).await {
            Ok(result) => result,
            Err(error) => {
                let status = if signal.is_cancelled() { OperationStatus::Cancelled } else { OperationStatus::Failed };
                self.host.account(billed, None, status).await;
                return Err(error);
            }
        };
        self.host.account(billed, result.usage.clone(), status_of(result.stop_reason, signal)).await;
        if signal.is_cancelled() {
            return Ok(error_result("Classification aborted.", result.usage));
        }
        if result.stop_reason != StopReason::Stop {
            let message = result.error_message.unwrap_or_else(|| stopped("Classification", result.stop_reason));
            return Ok(error_result(&message, result.usage));
        }
        Ok(match valid_answers(&result.answers, &context.questions) {
            Ok(answers) => {
                let answers = Value::Object(answers);
                AgentToolResult {
                    content: vec![Content::text(aiden_json::to_string(&answers))],
                    structured_content: Some(json!({ "answers": answers })),
                    usage: result.usage,
                    ..AgentToolResult::default()
                }
            }
            Err(message) => error_result(&message, result.usage),
        })
    }

    async fn references(&self, args: &Object, signal: &CancelSignal) -> Result<AgentToolResult, String> {
        only_fields(args, &[], "reference image list")?;
        check(signal)?;
        let source = self.host.references.as_ref().ok_or("Reference images are unavailable in this chat.")?;
        let available = source.list_images(signal).await?;
        check(signal)?;
        let images = available
            .iter()
            .take(MAX_LISTED)
            .map(|image| {
                Ok(json!({
                    "id": required_text(Some(&Value::from(image.id.as_str())), 128, "image ID")?,
                    "name": required_text(Some(&Value::from(image.name.as_str())), 256, "image name")?,
                    "mimeType": required_text(Some(&Value::from(image.mime_type.as_str())), 128, "image MIME type")?,
                    "bytes": image.bytes as f64,
                }))
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(structured(json!({ "images": images, "truncated": available.len() > MAX_LISTED })))
    }
}

#[async_trait]
impl AgentTool for ModelTool {
    fn name(&self) -> &str {
        match self.kind {
            Kind::List => "list_operation_models",
            Kind::Generate => "generate_image",
            Kind::Classify => "classify",
            Kind::References => "list_image_references",
        }
    }
    fn label(&self) -> &str {
        match self.kind {
            Kind::List => "List image and classifier models",
            Kind::Generate => "Generate image",
            Kind::Classify => "Classify structured data",
            Kind::References => "List reference images",
        }
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        Some(match self.kind {
            Kind::List | Kind::References => ReplayPolicy::Safe,
            // A replayed call would be paid for twice.
            Kind::Generate | Kind::Classify => ReplayPolicy::Never,
        })
    }
    fn codemode(&self) -> Option<bool> {
        Some(true)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        match self.kind {
            Kind::List => self.list(&arguments, &signal).await,
            Kind::Generate => self.generate(tool_call_id, &arguments, &signal).await,
            Kind::Classify => self.classify(&arguments, &signal).await,
            Kind::References => self.references(&arguments, &signal).await,
        }
        .map_err(ToolFailure)
    }
}

fn text_schema(max_length: u32) -> Value {
    json!({ "type": "string", "minLength": 1, "maxLength": max_length })
}

fn list_tool_text(classifiers: bool) -> (String, Value) {
    let what = if classifiers {
        "List available image-generation models (enabled in Settings → Web & Media → Image Generation, with a key) and configured classifier models."
    } else {
        "List available image-generation models (enabled in Settings → Web & Media → Image Generation, with a key)."
    };
    let kind = if classifiers {
        json!({ "anyOf": [{ "type": "string", "const": "image" }, { "type": "string", "const": "classifier" }] })
    } else {
        json!({ "type": "string", "const": "image" })
    };
    (
        format!("{what} Does not refresh catalogs, download models or reveal credentials."),
        json!({ "type": "object", "properties": { "type": kind }, "additionalProperties": false }),
    )
}

fn generate_tool_text(saves: bool, places: bool) -> (String, Value) {
    let mut description = "Send a prompt to an image-generation model and display its generated images. Uses the image key saved in Settings → Web & Media → Image Generation and may incur charges. Use list_operation_models to choose an image model. To edit or use reference images, list_image_references returns IDs of images attached to this chat; pass up to four as referenceImageIds. No URLs are accepted. When the user asks for a shape or orientation (square, wide, landscape, portrait, a phone wallpaper, a banner), pass aspectRatio as width:height; models that can't produce that shape use their default.".to_owned();
    let ratios: Vec<Value> =
        IMAGE_ASPECT_RATIOS.iter().map(|ratio| json!({ "type": "string", "const": *ratio })).collect();
    let mut properties = Object::new();
    properties.insert("provider", text_schema(128));
    properties.insert("model", text_schema(256));
    properties.insert("prompt", text_schema(16_384));
    properties.insert(
        "referenceImageIds",
        json!({ "type": "array", "items": text_schema(128), "maxItems": 4, "uniqueItems": true }),
    );
    properties.insert(
        "aspectRatio",
        json!({
            "anyOf": ratios,
            "description": "Image shape as width:height. Omit for the model's default (usually square).",
        }),
    );
    if saves {
        description.push_str(" To keep the image as a file (an asset a page uses, a hero or an icon), pass savePath, a path in the workspace folder such as design/assets/hero.png. Only a file at that exact path is replaced. An image of another type gets its own extension and further images get -2, -3; those are always new files, and one that would land on an existing file is not saved, so to replace hero.jpg or hero-2.png pass that path as savePath.");
        properties.insert(
            "savePath",
            json!({
                "type": "string", "minLength": 1, "maxLength": 512,
                "description": "Workspace-relative file to save the image to, such as design/assets/hero.png.",
            }),
        );
    }
    if saves && places {
        description.push_str(" With savePath, placeOnCanvas: true also puts the saved image on the design canvas while design mode is on.");
        properties.insert(
            "placeOnCanvas",
            json!({
                "type": "boolean",
                "description": "Also put the saved image on the design canvas (needs savePath).",
            }),
        );
    }
    let parameters = json!({
        "type": "object", "required": ["provider", "model", "prompt"],
        "properties": Value::Object(properties), "additionalProperties": false,
    });
    (description, parameters)
}

fn classify_tool_text() -> (String, Value) {
    let question = |kind: &str, criteria: Value| {
        json!({
            "type": "object", "required": ["type", "instructions", "criteria"],
            "properties": {
                "type": { "type": "string", "const": kind },
                "instructions": text_schema(4096),
                "criteria": criteria,
            },
            "additionalProperties": false,
        })
    };
    let criterion = || json!({ "type": "string", "maxLength": 2048 });
    let choice = question(
        "choice",
        json!({
            "type": "object", "patternProperties": { "^.*$": criterion() },
            "minProperties": 2, "maxProperties": 32,
        }),
    );
    let score = question("score", json!({ "type": "array", "items": criterion(), "minItems": 2, "maxItems": 32 }));
    let yes_or_no = question(
        "bool",
        json!({
            "type": "object", "required": ["true", "false"],
            "properties": { "true": criterion(), "false": criterion() }, "additionalProperties": false,
        }),
    );
    let parameters = json!({
        "type": "object", "required": ["provider", "model", "state", "questions"],
        "properties": {
            "provider": text_schema(128),
            "model": text_schema(256),
            "state": { "type": "object", "patternProperties": { "^.*$": {} } },
            "questions": {
                "type": "object", "patternProperties": { "^.*$": { "anyOf": [choice, score, yes_or_no] } },
                "minProperties": 1, "maxProperties": 16,
            },
        },
        "additionalProperties": false,
    });
    ("Send structured state and choice, score, or bool questions to a configured classifier model. Uses that provider's credentials and may incur charges. Returns structured answers and usage.".to_owned(), parameters)
}

/// `createPiModelTools`.
pub fn create_model_tools(host: ModelToolsHost) -> Vec<Arc<dyn AgentTool>> {
    let host = Arc::new(host);
    let tool = |kind: Kind, (description, parameters): (String, Value)| {
        Arc::new(ModelTool { kind, host: Arc::clone(&host), description, parameters }) as Arc<dyn AgentTool>
    };
    let classifiers = host.classifier_models.is_some();
    let mut tools = vec![
        tool(Kind::List, list_tool_text(classifiers)),
        tool(Kind::Generate, generate_tool_text(host.save.is_some(), host.place.is_some())),
    ];
    if classifiers {
        tools.push(tool(Kind::Classify, classify_tool_text()));
    }
    if host.references.is_some() {
        let description = "List IDs, names, MIME types and byte counts of images attached to this chat for generate_image editing or reference input. Does not send images to a provider.";
        let parameters = json!({ "type": "object", "properties": {}, "additionalProperties": false });
        tools.push(tool(Kind::References, (description.to_owned(), parameters)));
    }
    tools
}

/// `aiden.model-operations`: the tools with their prompt, or the prompt alone for a chat whose
/// image generation is not set up.
pub struct ModelOperationsExtension {
    prompt: String,
    tools: Vec<Arc<dyn AgentTool>>,
}

impl ModelOperationsExtension {
    /// The tools of `host`.
    pub fn new(host: ModelToolsHost, default_model: Option<&DefaultImageModel>) -> Self {
        let prompt = model_operations_system_prompt(default_model, host.classifier_models.is_some());
        Self { prompt, tools: create_model_tools(host) }
    }

    /// Without the tools this turn's audience leaves out.
    #[must_use]
    pub fn without(mut self, excluded: impl Fn(&str) -> bool) -> Self {
        self.tools.retain(|tool| !excluded(tool.name()));
        self
    }

    /// Only where to add an image key.
    pub fn setup_hint() -> Self {
        Self { prompt: IMAGE_GENERATION_UNAVAILABLE_PROMPT.to_owned(), tools: Vec::new() }
    }
}

#[async_trait]
impl RuntimeExtension for ModelOperationsExtension {
    fn id(&self) -> &str {
        "aiden.model-operations"
    }
    fn system_prompt(&self) -> Option<String> {
        Some(self.prompt.clone())
    }
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.tools.clone()
    }
}
