//! Port of `main/services/display-image-extension.ts`: the chat-scoped `display_image` Pi
//! runtime extension and generated-image presentation runtime with shared count/byte/pixel
//! budgets, workspace root pinning, and symlink/escape checks.

use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_agent_runtime::RuntimeExtension;
use aiden_chats::chat_artifacts::{
    ChatImageArtifact, ChatImageAttachment, MAX_ATTACHMENTS_PER_MESSAGE, MAX_DISPLAY_IMAGE_BYTES_PER_CHAT,
    MAX_DISPLAY_IMAGE_BYTES_PER_RESPONSE, MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT, MAX_DISPLAY_IMAGE_PIXELS_PER_RESPONSE,
    MAX_DISPLAY_IMAGES_PER_CHAT, is_canonical_raster_image_mime_type, validate_display_image_dimensions,
};
use aiden_json::{Object, Value, json};
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;
use base64::Engine;
use sha2::{Digest, Sha256};

pub use aiden_chats::chat_artifacts::display_image_dimensions;

/// `displayedAssistantImageUsage`: counts displayed assistant image attachments, handling optional
/// `id` (skipping visual snapshot attachments when `id` is present).
pub fn displayed_assistant_image_usage(messages: &[Value]) -> (u64, u64, u64) {
    let mut bytes = 0u64;
    let mut count = 0u64;
    let mut pixels = 0u64;
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(attachments) = message.get("attachments").and_then(Value::as_array) else {
            continue;
        };
        for attachment in attachments {
            if attachment.get("kind").and_then(Value::as_str) != Some("image") {
                continue;
            }
            let Some(size) = attachment.get("size").and_then(Value::as_f64) else {
                continue;
            };
            if let Some(id) = attachment.get("id").and_then(Value::as_str)
                && aiden_generation_core::messages::is_visual_snapshot_attachment_id(id)
            {
                continue;
            }
            if !size.is_finite() || size.fract() != 0.0 || size < 1.0 {
                continue;
            }
            bytes = bytes.saturating_add(size as u64).min(9_007_199_254_740_991);
            count += 1;
            let mut decoded_pixels = DISPLAY_IMAGE_MAX_PIXELS;
            if let (Some(data), Some(mime_type)) =
                (attachment.get("data").and_then(Value::as_str), attachment.get("mimeType").and_then(Value::as_str))
                && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(data)
                && let Some((w, h)) = display_image_dimensions(&raw, mime_type)
            {
                decoded_pixels = w.saturating_mul(h).min(MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT);
            }
            pixels = pixels.saturating_add(decoded_pixels).min(MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT);
        }
    }
    (bytes, count, pixels)
}

/// `DISPLAY_IMAGE_EXTENSION_ID`.
pub const DISPLAY_IMAGE_EXTENSION_ID: &str = "aiden.gui.display-image";
/// `DISPLAY_IMAGE_TOOL_NAME`.
pub const DISPLAY_IMAGE_TOOL_NAME: &str = "display_image";

/// `generationHasVisibleOutput`.
pub fn generation_has_visible_output(text: &str, artifact_count: usize) -> bool {
    !text.trim().is_empty() || artifact_count > 0
}

/// `hasCanonicalBase64Padding`: checks whether a base64 string has canonical padding bits (agrees
/// with a decode and re-encode round trip).
pub fn has_canonical_base64_padding(data: &str) -> bool {
    if data.is_empty() || !data.len().is_multiple_of(4) {
        return false;
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return false;
    };
    base64::engine::general_purpose::STANDARD.encode(bytes) == data
}

/// `ImageDimensions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDimensions {
    /// Width in pixels.
    pub width: u64,
    /// Height in pixels.
    pub height: u64,
}

/// Which tool presented an image (`ImageArtifactSource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageArtifactSource {
    /// `"display_image"` or `"generate_image"`.
    pub tool: &'static str,
    /// Raw provider tool call id.
    pub tool_call_id: String,
}

/// `DisplayImageExtensionScope`.
#[derive(Debug, Clone, Default)]
pub struct DisplayImageExtensionScope {
    /// Usage source (`"chat"`).
    pub usage_source: Option<String>,
    /// Interaction surface (`"telegram"`, etc.).
    pub interaction_surface: Option<String>,
    /// Assistant mode.
    pub assistant_mode: bool,
    /// Authorized workspace root, if any.
    pub workspace_root: Option<String>,
    /// File permission (`"none"`, `"ask"`, `"full"`, etc.).
    pub permission: String,
    /// Explicitly excluded.
    pub excluded: bool,
}

/// `shouldEnableImageGeneration`.
pub fn should_enable_image_generation(scope: &DisplayImageExtensionScope) -> bool {
    scope.usage_source.as_deref() == Some("chat")
        && scope.interaction_surface.as_deref() != Some("telegram")
        && !scope.assistant_mode
        && !scope.excluded
        && !(scope.workspace_root.is_some() && scope.permission == "none")
}

/// `shouldEnableDisplayImageExtension`.
pub fn should_enable_display_image_extension(scope: &DisplayImageExtensionScope) -> bool {
    should_enable_image_generation(scope) && scope.workspace_root.as_deref().is_some_and(|s| !s.is_empty())
}

/// Staging outcome in [`ModelOperationsChatPlan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelOperationsStaging {
    /// Ready.
    Ok,
    /// Workspace chat fails closed when staging is unavailable.
    Fail,
    /// Folderless chat skips image tools when staging is unavailable.
    Skip,
}

/// `ModelOperationsChatPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelOperationsChatPlan {
    /// `generate_image`, `list_operation_models`, `list_image_references`, generated presentation.
    pub image_tools: bool,
    /// `classify` (workspace chats only).
    pub classify: bool,
    /// `display_image` (workspace chats only).
    pub display_image: bool,
    /// One-line setup hint when folderless chat lacks image generation key.
    pub setup_hint: bool,
    /// Staging state.
    pub staging: ModelOperationsStaging,
}

/// `planModelOperationsForChat`.
pub fn plan_model_operations_for_chat(
    scope: &DisplayImageExtensionScope,
    image_generation_available: bool,
    staging_available: bool,
) -> ModelOperationsChatPlan {
    let off = ModelOperationsChatPlan {
        image_tools: false,
        classify: false,
        display_image: false,
        setup_hint: false,
        staging: ModelOperationsStaging::Ok,
    };
    if !should_enable_image_generation(scope) {
        return off;
    }
    if scope.workspace_root.as_deref().is_some_and(|s| !s.is_empty()) {
        if !staging_available {
            return ModelOperationsChatPlan { staging: ModelOperationsStaging::Fail, ..off };
        }
        return ModelOperationsChatPlan { image_tools: true, classify: true, display_image: true, ..off };
    }
    if !image_generation_available {
        return ModelOperationsChatPlan { setup_hint: true, ..off };
    }
    if !staging_available {
        return ModelOperationsChatPlan { staging: ModelOperationsStaging::Skip, ..off };
    }
    ModelOperationsChatPlan { image_tools: true, ..off }
}

/// Callback receiving one presented artifact; returning `Ok(false)` declines presentation without
/// consuming budget.
pub type OnImageArtifactFn = Arc<
    dyn Fn(
            ChatImageArtifact,
            ImageDimensions,
            ImageArtifactSource,
        ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;

/// Test seam invoked immediately before presentation.
pub type BeforeArtifactFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// `DisplayImageExtensionOptions`.
#[derive(Clone)]
pub struct DisplayImageExtensionOptions {
    /// Authorized workspace root; `None` for folderless chats (generated images only).
    pub workspace_root: Option<PathBuf>,
    /// Stable per-generation namespace for deterministic artifact ids.
    pub artifact_namespace: Option<String>,
    /// Existing chat image bytes.
    pub existing_chat_image_bytes: u64,
    /// Existing chat image count.
    pub existing_chat_image_count: u64,
    /// Existing chat image pixels.
    pub existing_chat_image_pixels: u64,
    /// Presentation callback.
    pub on_artifact: OnImageArtifactFn,
    /// Optional hook immediately before presenting.
    pub before_artifact: Option<BeforeArtifactFn>,
}

/// Generated image payload (`ImageContent`).
#[derive(Debug, Clone)]
pub struct GeneratedImageInput {
    /// MIME type (`image/png`, `image/jpeg`, `image/gif`, `image/webp`).
    pub mime_type: String,
    /// Canonical base64 bytes.
    pub data: String,
}

#[derive(Debug, Clone)]
struct PinnedRoot {
    lexical: PathBuf,
    canonical: PathBuf,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

fn pin_workspace_root(root: &Path) -> Result<PinnedRoot, String> {
    let lexical = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir().map_err(|e| e.to_string())?.join(root)
    };
    let canonical = std::fs::canonicalize(&lexical).map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(&canonical).map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return Err("The workspace root is not a directory.".to_owned());
    }
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    Ok(PinnedRoot {
        lexical,
        canonical,
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
    })
}

fn assert_workspace_root(pinned: &PinnedRoot) -> Result<(), String> {
    let current_canonical = std::fs::canonicalize(&pinned.lexical)
        .map_err(|_| "The authorized workspace root changed during this generation.".to_owned())?;
    let meta = std::fs::metadata(&pinned.lexical)
        .map_err(|_| "The authorized workspace root changed during this generation.".to_owned())?;
    if current_canonical != pinned.canonical || !meta.is_dir() {
        return Err("The authorized workspace root changed during this generation.".to_owned());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.dev() != pinned.dev || meta.ino() != pinned.ino {
            return Err("The authorized workspace root changed during this generation.".to_owned());
        }
    }
    Ok(())
}

fn is_windows_abs(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\')
}

fn image_mime_for_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn resolve_workspace_image(root: &Path, supplied: &str) -> Result<(PathBuf, String, &'static str), String> {
    if supplied.is_empty()
        || supplied.len() > 4096
        || supplied.contains('\0')
        || Path::new(supplied).is_absolute()
        || is_windows_abs(supplied)
    {
        return Err("display_image requires a relative workspace image path.".to_owned());
    }
    // Lexical normalization without touching the filesystem yet, rejecting any `..` escape.
    let mut rel = PathBuf::new();
    for comp in Path::new(supplied).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => rel.push(part),
            Component::ParentDir => {
                if !rel.pop() {
                    return Err(format!("Path \"{supplied}\" is outside the workspace folder."));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err("display_image requires a relative workspace image path.".to_owned());
            }
        }
    }
    if rel.as_os_str().is_empty() {
        return Err(format!("Path \"{supplied}\" is outside the workspace folder."));
    }
    let abs = root.join(&rel);
    let Some(mime) = image_mime_for_extension(&abs) else {
        return Err(format!("{supplied} is not a supported raster image path."));
    };
    Ok((abs, rel.to_string_lossy().replace('\\', "/"), mime))
}

#[derive(Default)]
struct BudgetState {
    displayed_count: u64,
    displayed_bytes: u64,
    displayed_pixels: u64,
}

struct SharedRuntime {
    artifact_namespace: String,
    existing_bytes: u64,
    existing_count: u64,
    existing_pixels: u64,
    on_artifact: OnImageArtifactFn,
    before_artifact: Option<BeforeArtifactFn>,
    budget: Mutex<BudgetState>,
    serial: tokio::sync::Mutex<()>,
}

impl SharedRuntime {
    async fn present(
        &self,
        artifact: ChatImageArtifact,
        dimensions: ImageDimensions,
        source: ImageArtifactSource,
        signal: Option<&CancelSignal>,
    ) -> Result<(), String> {
        if signal.is_some_and(CancelSignal::is_cancelled) {
            return Err("Operation aborted.".to_owned());
        }
        let pixels = dimensions.width.saturating_mul(dimensions.height);
        {
            let b = self.budget.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if b.displayed_count >= MAX_ATTACHMENTS_PER_MESSAGE as u64
                || self.existing_count.saturating_add(b.displayed_count) >= MAX_DISPLAY_IMAGES_PER_CHAT
            {
                return Err("Inline images reached this response or chat's image-count limit.".to_owned());
            }
            let size = artifact.attachment.size;
            if b.displayed_bytes.saturating_add(size) > MAX_DISPLAY_IMAGE_BYTES_PER_RESPONSE
                || self.existing_bytes.saturating_add(b.displayed_bytes).saturating_add(size)
                    > MAX_DISPLAY_IMAGE_BYTES_PER_CHAT
            {
                return Err("Inline images reached this response or chat's storage limit.".to_owned());
            }
            if b.displayed_pixels.saturating_add(pixels) > MAX_DISPLAY_IMAGE_PIXELS_PER_RESPONSE
                || self.existing_pixels.saturating_add(b.displayed_pixels).saturating_add(pixels)
                    > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT
            {
                return Err("Inline images reached this response or chat's decoded-pixel limit.".to_owned());
            }
        }
        let size = artifact.attachment.size;
        let presented = (self.on_artifact)(artifact, dimensions, source).await?;
        if presented {
            let mut b = self.budget.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            b.displayed_count += 1;
            b.displayed_bytes += size;
            b.displayed_pixels += pixels;
        }
        Ok(())
    }
}

fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for p in parts {
        hasher.update(p);
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

struct DisplayImageTool {
    shared: Arc<SharedRuntime>,
    pinned: PinnedRoot,
    parameters: Value,
}

#[async_trait]
impl AgentTool for DisplayImageTool {
    fn name(&self) -> &str {
        DISPLAY_IMAGE_TOOL_NAME
    }
    fn label(&self) -> &str {
        "Display Image"
    }
    fn description(&self) -> &str {
        "Display an existing raster image from the workspace inline in Aiden's current chat. Use this after creating or rendering an image, or whenever the user asks to see one. Paths are relative to the workspace root."
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let _guard = self.shared.serial.lock().await;
        if signal.is_cancelled() {
            return Err(ToolFailure("Image display was cancelled.".to_owned()));
        }
        let remaining_bytes = {
            let b = self.shared.budget.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if b.displayed_count >= MAX_ATTACHMENTS_PER_MESSAGE as u64 {
                return Err(ToolFailure(format!(
                    "Up to {MAX_ATTACHMENTS_PER_MESSAGE} images can be displayed in one response."
                )));
            }
            if self.shared.existing_count.saturating_add(b.displayed_count) >= MAX_DISPLAY_IMAGES_PER_CHAT {
                return Err(ToolFailure(format!(
                    "This chat has reached its {MAX_DISPLAY_IMAGES_PER_CHAT}-image inline display limit."
                )));
            }
            let rem_resp = MAX_DISPLAY_IMAGE_BYTES_PER_RESPONSE.saturating_sub(b.displayed_bytes);
            let rem_chat = MAX_DISPLAY_IMAGE_BYTES_PER_CHAT
                .saturating_sub(self.shared.existing_bytes.saturating_add(b.displayed_bytes));
            rem_resp.min(rem_chat)
        };
        if remaining_bytes < 1 {
            return Err(ToolFailure("Inline images reached this response or chat's storage limit.".to_owned()));
        }
        let supplied = arguments.get("path").and_then(Value::as_str).unwrap_or_default();
        let (abs, relative, mime) = resolve_workspace_image(&self.pinned.canonical, supplied).map_err(ToolFailure)?;
        assert_workspace_root(&self.pinned).map_err(ToolFailure)?;

        // Reject symlinks anywhere below the canonical root.
        let lmeta = std::fs::symlink_metadata(&abs).map_err(|e| ToolFailure(e.to_string()))?;
        if lmeta.file_type().is_symlink() || !lmeta.is_file() {
            return Err(ToolFailure(format!("{supplied} could not be prepared as an inline image.")));
        }
        if lmeta.len() > remaining_bytes {
            return Err(ToolFailure("Inline images reached this response or chat's storage limit.".to_owned()));
        }
        let bytes = std::fs::read(&abs).map_err(|e| ToolFailure(e.to_string()))?;
        assert_workspace_root(&self.pinned).map_err(ToolFailure)?;
        if bytes.len() as u64 > remaining_bytes {
            return Err(ToolFailure("Inline images reached this response or chat's storage limit.".to_owned()));
        }
        let name = abs.file_name().and_then(|n| n.to_str()).unwrap_or("image").to_owned();
        let (width, height) = validate_display_image_dimensions(&bytes, mime, &name).map_err(ToolFailure)?;
        let pixels = width.saturating_mul(height);
        {
            let b = self.shared.budget.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if b.displayed_pixels.saturating_add(pixels) > MAX_DISPLAY_IMAGE_PIXELS_PER_RESPONSE {
                return Err(ToolFailure("Inline images reached this response's decoded-pixel limit.".to_owned()));
            }
            if self.shared.existing_pixels.saturating_add(b.displayed_pixels).saturating_add(pixels)
                > MAX_DISPLAY_IMAGE_PIXELS_PER_CHAT
            {
                return Err(ToolFailure("This chat has reached its inline-image decoded-pixel limit.".to_owned()));
            }
        }
        if let Some(before) = &self.shared.before_artifact {
            before().await.map_err(ToolFailure)?;
        }
        if signal.is_cancelled() {
            return Err(ToolFailure("Image display was cancelled.".to_owned()));
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let id = sha256_hex(&[self.shared.artifact_namespace.as_bytes(), b"\0", tool_call_id.as_bytes()]);
        let artifact = ChatImageArtifact {
            attachment: ChatImageAttachment {
                id,
                name,
                mime_type: mime.to_owned(),
                size: bytes.len() as u64,
                data: encoded,
            },
        };
        let dims = ImageDimensions { width, height };
        self.shared
            .present(
                artifact,
                dims,
                ImageArtifactSource { tool: "display_image", tool_call_id: tool_call_id.to_owned() },
                Some(&signal),
            )
            .await
            .map_err(ToolFailure)?;
        Ok(AgentToolResult::text(format!("Displayed {relative} inline ({width}×{height}).")))
    }
}

struct DisplayImageExtension {
    tool: Arc<dyn AgentTool>,
}

#[async_trait]
impl RuntimeExtension for DisplayImageExtension {
    fn id(&self) -> &str {
        DISPLAY_IMAGE_EXTENSION_ID
    }
    fn system_prompt(&self) -> Option<String> {
        Some("Aiden can display existing workspace raster images inline with the display_image tool. Use it when the user asks to see an image or when showing a visual artifact is useful. Do not claim inline image display is unavailable while this tool is present.".to_owned())
    }
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        vec![self.tool.clone()]
    }
}

/// `DisplayImageExtensionRuntime`.
pub struct DisplayImageExtensionRuntime {
    /// The `display_image` extension; `None` when no workspace root was provided.
    pub extension: Option<Arc<dyn RuntimeExtension>>,
    shared: Arc<SharedRuntime>,
}

impl DisplayImageExtensionRuntime {
    /// `presentGeneratedImage`.
    pub async fn present_generated_image(
        &self,
        tool_call_id: &str,
        image: &GeneratedImageInput,
        signal: Option<&CancelSignal>,
    ) -> Result<(), String> {
        let _guard = self.shared.serial.lock().await;
        if signal.is_some_and(CancelSignal::is_cancelled) {
            return Err("Operation aborted.".to_owned());
        }
        let max_b64_len = (MAX_DISPLAY_IMAGE_BYTES_PER_RESPONSE as usize).div_ceil(3) * 4;
        if !is_canonical_raster_image_mime_type(&image.mime_type) || image.data.len() > max_b64_len {
            return Err("Invalid generated image.".to_owned());
        }
        if !has_canonical_base64_padding(&image.data) {
            return Err("Invalid generated image encoding.".to_owned());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&image.data)
            .map_err(|_| "Invalid generated image encoding.".to_owned())?;
        let (width, height) = validate_display_image_dimensions(&bytes, &image.mime_type, "Generated image")?;
        let ext = if image.mime_type == "image/jpeg" { "jpg" } else { &image.mime_type[6..] };
        if let Some(before) = &self.shared.before_artifact {
            before().await?;
        }
        if signal.is_some_and(CancelSignal::is_cancelled) {
            return Err("Operation aborted.".to_owned());
        }
        let id = sha256_hex(&[
            self.shared.artifact_namespace.as_bytes(),
            b"\0generated\0",
            tool_call_id.as_bytes(),
            b"\0",
            image.data.as_bytes(),
        ]);
        let artifact = ChatImageArtifact {
            attachment: ChatImageAttachment {
                id,
                name: format!("Generated image.{ext}"),
                mime_type: image.mime_type.clone(),
                size: bytes.len() as u64,
                data: image.data.clone(),
            },
        };
        self.shared
            .present(
                artifact,
                ImageDimensions { width, height },
                ImageArtifactSource { tool: "generate_image", tool_call_id: tool_call_id.to_owned() },
                signal,
            )
            .await
    }
}

/// `createDisplayImageExtensionRuntime`.
pub fn create_display_image_extension_runtime(
    options: DisplayImageExtensionOptions,
) -> Result<DisplayImageExtensionRuntime, String> {
    let pinned = match &options.workspace_root {
        Some(root) => Some(pin_workspace_root(root)?),
        None => None,
    };
    let shared = Arc::new(SharedRuntime {
        artifact_namespace: options.artifact_namespace.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        existing_bytes: options.existing_chat_image_bytes,
        existing_count: options.existing_chat_image_count,
        existing_pixels: options.existing_chat_image_pixels,
        on_artifact: options.on_artifact,
        before_artifact: options.before_artifact,
        budget: Mutex::new(BudgetState::default()),
        serial: tokio::sync::Mutex::new(()),
    });
    let extension: Option<Arc<dyn RuntimeExtension>> = pinned.map(|pinned| {
        let parameters = json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Raster image path relative to the workspace folder.",
                    "minLength": 1,
                    "maxLength": 4096
                }
            },
            "required": ["path"]
        });
        Arc::new(DisplayImageExtension {
            tool: Arc::new(DisplayImageTool { shared: shared.clone(), pinned, parameters }),
        }) as Arc<dyn RuntimeExtension>
    });
    Ok(DisplayImageExtensionRuntime { extension, shared })
}

/// `createDisplayImageExtension`.
pub fn create_display_image_extension(
    options: DisplayImageExtensionOptions,
) -> Result<Arc<dyn RuntimeExtension>, String> {
    let runtime = create_display_image_extension_runtime(options)?;
    runtime.extension.ok_or_else(|| "display_image requires a workspaceRoot.".to_owned())
}

/// Re-exported limits for parity tests and callers.
pub use aiden_chats::chat_artifacts::{
    MAX_DISPLAY_IMAGE_BYTES_PER_CHAT as DISPLAY_IMAGE_MAX_BYTES_PER_CHAT,
    MAX_DISPLAY_IMAGE_DIMENSION as DISPLAY_IMAGE_MAX_DIMENSION, MAX_DISPLAY_IMAGE_PIXELS as DISPLAY_IMAGE_MAX_PIXELS,
    MAX_DISPLAY_IMAGE_PIXELS_PER_RESPONSE as DISPLAY_IMAGE_MAX_PIXELS_PER_RESPONSE,
    MAX_DISPLAY_IMAGES_PER_CHAT as DISPLAY_IMAGE_MAX_IMAGES_PER_CHAT,
};
