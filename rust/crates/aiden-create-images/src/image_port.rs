//! Port of `main/services/create-images/image-port.ts`: the image registry behind the
//! provider-agnostic [`ImageGenerationPort`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use aiden_core::{utf16_len, utf16_prefix};
use aiden_image_generation::abort::{AbortError, AbortSignal};
use aiden_image_generation::error::ImageRuntimeError;
use aiden_image_generation::image_output::{ImageOverflow, decode_generated_images};
use aiden_image_generation::is_auto_router;
use aiden_image_generation::models::{ImageContent, ImageModel, ImagesContext, ImagesItem, ImagesOptions};
use aiden_image_generation::runtime::ImageModels;
use aiden_limits::usage_accounting::OperationUsage;
use aiden_limits::usage_store::UsageRequestStatus;
use aiden_pi_ai::StopReason;
use aiden_pi_ai::types::Usage;
use aiden_shared::js::locale_compare;
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;

use crate::port::{
    ClaimRequest, GeneratedImage, GeneratedImages, ImageGenerationFailure, ImageGenerationFailureCode,
    ImageGenerationPort, ImageGenerationPreflight, ImageGenerationRequest, ImageGenerationResult, ImageModelOption,
    PreparedImageRequest,
};
use crate::run_types::ImageMediaType;
use crate::scheduler_core::{BoxError, IMAGE_REQUEST_BOUNDS};
use crate::schema::{IMAGE_WORKFLOW_LIMITS, ImageModelRef};

const MAX_FAILURE_TEXT: usize = 1_024;
const MAX_REFUSAL_TEXT: usize = 280;

/// `PiImagePortOptions` without its registry: what the app supplies around it.
#[async_trait]
pub trait ImagePortHost: Send + Sync {
    /// A provider's display name.
    fn provider_label(&self, provider_id: &str) -> String {
        provider_id.to_owned()
    }

    /// Offline registry hydration before any lookup (listing or a request), since model lookups are
    /// synchronous. Never a network refresh.
    async fn prepare(&self) -> Result<(), ImageRuntimeError> {
        Ok(())
    }

    /// The Settings → Image Generation default, from the cached runtime snapshot.
    async fn default_model(&self) -> Result<Option<ImageModelRef>, ImageRuntimeError> {
        Ok(None)
    }

    /// Maker slug for a model's logo.
    fn maker(&self, _provider_id: &str, _model_id: &str) -> Option<String> {
        None
    }

    /// Accounts one request that was sent. Its failure never hides a paid provider result.
    async fn on_usage(&self, _record: OperationUsage) -> Result<(), BoxError> {
        Ok(())
    }
}

fn failure(code: ImageGenerationFailureCode, message: &str, usage: Option<Usage>) -> ImageGenerationFailure {
    ImageGenerationFailure { code, message: utf16_prefix(message, MAX_FAILURE_TEXT).to_owned(), usage }
}

fn stopped_before_sending() -> ImageGenerationFailure {
    failure(ImageGenerationFailureCode::Aborted, "Stopped before sending.", None)
}

/// `modelReferenceLimit`: most references one request may carry, the model's own per-request limit,
/// never above Aiden's.
pub fn model_reference_limit(model: &ImageModel) -> usize {
    if !model.accepts_images() {
        return 0;
    }
    let most = IMAGE_WORKFLOW_LIMITS.max_references;
    model
        .max_images_per_request
        .and_then(|own| usize::try_from(own).ok())
        .filter(|own| *own > 0)
        .map_or(most, |own| own.min(most))
}

/// A model's caption as one bounded line, so a refusal can be shown without trusting its layout.
fn one_line(output: &[ImagesItem]) -> String {
    static BREAKS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}\s]+").ok());
    let text = output
        .iter()
        .filter_map(|item| match item {
            ImagesItem::Text(text) => Some(text.as_str()),
            ImagesItem::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    let text = BREAKS.as_ref().map_or_else(|| text.clone(), |breaks| breaks.replace_all(&text, " ").into_owned());
    let text = text.trim();
    if utf16_len(text) > MAX_REFUSAL_TEXT {
        format!("{}…", utf16_prefix(text, MAX_REFUSAL_TEXT - 1).trim_end())
    } else {
        text.to_owned()
    }
}

/// The chat tool's exact bounds: at most 4 references, 8 MiB and 40 megapixels.
fn check_references(references: &[ImageContent]) -> Result<(), String> {
    if references.is_empty() {
        return Ok(());
    }
    let items: Vec<ImagesItem> = references.iter().cloned().map(ImagesItem::Image).collect();
    let (parsed, _) = decode_generated_images(&items, "Reference image", ImageOverflow::Reject)?;
    let pixels = parsed.sizes.iter().fold(0_u64, |sum, size| sum.saturating_add(size.pixels()));
    if pixels > IMAGE_REQUEST_BOUNDS.max_reference_pixels {
        return Err("Reference images exceed the 40-million decoded-pixel limit.".to_owned());
    }
    Ok(())
}

struct Shared {
    models: Arc<dyn ImageModels>,
    host: Arc<dyn ImagePortHost>,
}

/// `createPiImageGenerationPort`.
pub fn create_image_generation_port(
    models: Arc<dyn ImageModels>,
    host: Arc<dyn ImagePortHost>,
) -> Arc<dyn ImageGenerationPort> {
    Arc::new(RegistryPort(Arc::new(Shared { models, host })))
}

struct RegistryPort(Arc<Shared>);

impl RegistryPort {
    async fn find(&self, request: &ImageGenerationRequest) -> Result<Option<Arc<ImageModel>>, ImageRuntimeError> {
        self.0.host.prepare().await?;
        let available = self.0.models.get_available(Some(&request.provider), &request.signal).await?;
        Ok(available.into_iter().find(|model| model.provider == request.provider && model.id == request.model))
    }
}

#[async_trait]
impl ImageGenerationPort for RegistryPort {
    async fn list_models(&self, signal: Option<&AbortSignal>) -> Result<Vec<ImageModelOption>, AbortError> {
        let host = &self.0.host;
        // An image-settings load failure must not block opening or creating a workflow.
        if host.prepare().await.is_err() {
            return Ok(Vec::new());
        }
        let never = AbortSignal::never();
        let signal = signal.unwrap_or(&never);
        signal.check()?;
        let available = match self.0.models.get_available(None, signal).await {
            Ok(available) => available,
            Err(ImageRuntimeError::Aborted(error)) => return Err(error),
            Err(_) => return Ok(Vec::new()),
        };
        // A missing default only loses the preselection; the list still loads.
        let preferred = host.default_model().await.ok().flatten();
        let mut options: Vec<ImageModelOption> = available
            .iter()
            .filter(|model| !is_auto_router(&model.id))
            .map(|model| ImageModelOption {
                provider: model.provider.clone(),
                provider_label: host.provider_label(&model.provider),
                model: model.id.clone(),
                label: display_name(model),
                accepts_references: model.accepts_images(),
                max_references: model.accepts_images().then(|| model_reference_limit(model)),
                text_output: model.returns_text(),
                is_default: preferred
                    .as_ref()
                    .is_some_and(|preferred| preferred.provider == model.provider && preferred.id == model.id),
                maker: host.maker(&model.provider, &model.id),
            })
            .collect();
        options.sort_by(|left, right| {
            locale_compare(&left.provider_label, &right.provider_label)
                .then_with(|| locale_compare(&left.label, &right.label))
        });
        Ok(options)
    }

    async fn preflight(&self, request: ImageGenerationRequest) -> ImageGenerationPreflight {
        use ImageGenerationFailureCode::{ReferencesUnsupported, UnknownModel};
        let model = match self.find(&request).await {
            Ok(model) => model.filter(|model| !is_auto_router(&model.id)),
            Err(_) if request.signal.aborted() => return Err(stopped_before_sending()),
            Err(_) => {
                let message = "Image models could not be loaded. Check Settings → Web & Media → Image Generation.";
                return Err(failure(UnknownModel, message, None));
            }
        };
        let Some(model) = model else {
            return Err(failure(UnknownModel, "This image model is not available. Choose another model.", None));
        };
        let count = request.references.len();
        if count > 0 && !model.accepts_images() {
            let message = "This image model does not accept reference images.";
            return Err(failure(ReferencesUnsupported, message, None));
        }
        let most = IMAGE_WORKFLOW_LIMITS.max_references;
        if count > most {
            let message = format!("This image request has {count} reference images. Aiden sends at most {most}.");
            return Err(failure(ReferencesUnsupported, &message, None));
        }
        let limit = model_reference_limit(&model);
        if count > limit {
            let message =
                format!("This image request has {count} reference images. This model accepts at most {limit}.");
            return Err(failure(ReferencesUnsupported, &message, None));
        }
        let references: Vec<ImageContent> = request
            .references
            .into_iter()
            .map(|reference| ImageContent { mime_type: reference.mime_type, data: STANDARD.encode(&reference.bytes) })
            .collect();
        let checked = check_references(&references);
        if request.signal.aborted() {
            return Err(stopped_before_sending());
        }
        checked.map_err(|message| failure(ReferencesUnsupported, &message, None))?;
        Ok(Box::new(Prepared {
            shared: Arc::clone(&self.0),
            model,
            context: ImagesContext::new(request.prompt, references),
            signal: request.signal,
        }))
    }
}

fn display_name(model: &ImageModel) -> String {
    if model.name.is_empty() { model.id.clone() } else { model.name.clone() }
}

/// A request that passed every local check.
struct Prepared {
    shared: Arc<Shared>,
    model: Arc<ImageModel>,
    context: ImagesContext,
    signal: AbortSignal,
}

impl Prepared {
    async fn account(&self, status: UsageRequestStatus, usage: Option<Usage>) {
        let record = OperationUsage {
            provider: self.model.provider.clone(),
            provider_label: self.shared.host.provider_label(&self.model.provider),
            model: self.model.id.clone(),
            model_label: display_name(&self.model),
            status,
            usage,
        };
        // Accounting must never hide a paid provider result.
        self.shared.host.on_usage(record).await.ok();
    }
}

#[async_trait]
impl PreparedImageRequest for Prepared {
    async fn send(self: Box<Self>, claim: Option<ClaimRequest>) -> ImageGenerationResult {
        use ImageGenerationFailureCode::{Aborted, OutputInvalid, ProviderError, RequestLimit, UnknownModel};
        let dispatched = Arc::new(AtomicBool::new(false));
        let denied = Arc::new(AtomicBool::new(false));
        // The registry calls this after resolving image auth, immediately before provider dispatch.
        let before_dispatch = {
            let (dispatched, denied) = (Arc::clone(&dispatched), Arc::clone(&denied));
            let (models, model) = (Arc::clone(&self.shared.models), Arc::clone(&self.model));
            let signal = self.signal.clone();
            let claim = Mutex::new(claim);
            move || {
                if models.get_model(&model.provider, &model.id).is_none() {
                    return Err("Image model disabled before dispatch.".to_owned());
                }
                let claim = claim.lock().unwrap_or_else(PoisonError::into_inner).take();
                if signal.aborted() || claim.is_some_and(|claim| !claim()) {
                    denied.store(true, Ordering::SeqCst);
                    return Err("Image request declined before dispatch.".to_owned());
                }
                dispatched.store(true, Ordering::SeqCst);
                Ok(())
            }
        };
        let options = ImagesOptions {
            signal: self.signal.clone(),
            before_dispatch: Some(Arc::new(before_dispatch)),
            ..ImagesOptions::default()
        };
        let result = self.shared.models.generate_images(&self.model, &self.context, &options).await;
        if !dispatched.load(Ordering::SeqCst) {
            return Err(if self.signal.aborted() {
                stopped_before_sending()
            } else if denied.load(Ordering::SeqCst) {
                failure(RequestLimit, "This run already used every request it was approved for.", None)
            } else {
                failure(
                    UnknownModel,
                    "This image model is unavailable. Check Settings → Web & Media → Image Generation.",
                    None,
                )
            });
        }
        let completed = result.stop_reason == StopReason::Stop;
        let stopped = result.stop_reason == StopReason::Aborted || (!completed && self.signal.aborted());
        let status = match (completed, stopped) {
            (true, _) => UsageRequestStatus::Completed,
            (false, true) => UsageRequestStatus::Cancelled,
            (false, false) => UsageRequestStatus::Failed,
        };
        let usage = result.usage;
        self.account(status, usage.clone()).await;
        if stopped {
            return Err(failure(Aborted, "The image request was stopped.", usage));
        }
        if !completed {
            let message = result.error_message.as_deref().unwrap_or("The provider returned an error.");
            return Err(failure(ProviderError, message, usage));
        }

        let caption = one_line(&result.output);
        let refuse = |message: &str, usage| {
            let said = if caption.is_empty() { String::new() } else { format!(" It said: “{caption}”") };
            failure(OutputInvalid, &format!("{message}{said}"), usage)
        };
        // Only stored types count toward the 4-image cap, so an interim GIF cannot push out a valid
        // image.
        let returned = result.output.len();
        let kept: Vec<ImagesItem> = result
            .output
            .into_iter()
            .filter(|item| match item {
                ImagesItem::Text(_) => true,
                ImagesItem::Image(image) => ImageMediaType::parse(&image.mime_type).is_some(),
            })
            .collect();
        let dropped_type = kept.len() < returned;
        if !kept.iter().any(|item| matches!(item, ImagesItem::Image(_))) {
            let none = if dropped_type {
                "The model returned no PNG, JPEG or WebP images."
            } else {
                "The model returned no images."
            };
            return Err(refuse(none, usage));
        }
        let (parsed, decoded) = match decode_generated_images(&kept, "Generated image", ImageOverflow::Truncate) {
            Ok(parsed) => parsed,
            Err(message) => return Err(refuse(&message, usage)),
        };
        let images = parsed
            .images
            .into_iter()
            .zip(parsed.sizes)
            .zip(decoded)
            .map(|((image, size), bytes)| GeneratedImage {
                mime_type: image.mime_type,
                bytes,
                width: u32::try_from(size.width).unwrap_or(u32::MAX),
                height: u32::try_from(size.height).unwrap_or(u32::MAX),
            })
            .collect();
        Ok(GeneratedImages {
            images,
            truncated: parsed.truncated || dropped_type,
            text: Some(parsed.description).filter(|text| !text.is_empty()),
            usage,
            response_id: result.response_id.filter(|id| !id.is_empty()),
        })
    }
}
