//! Port of `main/services/image-generation/runtime.ts`: the image-only model registry. Its
//! credential store is the `aiden-internal:image-gen:*` view, so it can never see or use a chat
//! provider key. Disabled models are never registered, which keeps them out of every consumer
//! lookup.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot};
use aiden_core::{utf16_len, utf16_prefix};
use aiden_json::{Object, Value};
use aiden_pi_ai::{ModelCost, StopReason};
use aiden_secrets::pi_store::Credential;
use async_trait::async_trait;
use futures_util::FutureExt as _;
use futures_util::future::{BoxFuture, Shared};

use crate::abort::{AbortSignal, TimeoutSignal};
use crate::adapter_core::{AdapterDeps, requested_aspect_ratio};
use crate::catalog::{curated_image_models, infer_image_model_maker, open_router_image_model_display_name};
use crate::catalog_fetch::{IMAGE_CATALOG_FETCH_TIMEOUT, fetch_image_models};
use crate::credential_view::{CredentialStore, ImageCredentials};
use crate::error::{ImageGenerationError, ImageRuntimeError};
use crate::fal_images::{FAL_IMAGES_API, FAL_QUEUE_ORIGIN, FalImagesApi};
use crate::http::{ImageFetch, OpenRouterRedirect};
use crate::ids::is_auto_router;
use crate::models::{AssistantImages, ImageModality, ImageModel, ImagesApi, ImagesContext, ImagesOptions};
use crate::openrouter_images::{OPENROUTER_IMAGES_API, OpenRouterImagesApi};
use crate::replicate_images::{REPLICATE_API_BASE, REPLICATE_IMAGES_API, ReplicateImagesApi};
use crate::settings_store::{
    FetchedImageCatalog, ImageGenerationSettings, ImageGenerationSettingsStore, SettingsMutation,
    is_valid_image_model_id, parse_image_catalog_entry,
};
use crate::types::{
    FalAdapter, FalReferenceField, IMAGE_GENERATION_PROVIDER_IDS, ImageCatalogEntry,
    ImageGenerationAddCustomModelRequest, ImageGenerationErrorCode, ImageGenerationKeyStatus, ImageGenerationModelView,
    ImageGenerationProviderId, ImageGenerationProviderView, ImageGenerationSetModelEnabledRequest,
    ImageGenerationSnapshot, ImageGenerationSnapshotModel, ImageGenerationState, ImageKeySource, ImageModelAdapter,
    ImageModelOrigin, ImageModelRef, OpenRouterAdapter, ReplicateAdapter, ReplicateReferenceField,
    ReplicateReferenceMode, limits,
};

/// A repeat Fetch latest models for the same provider within this window reuses the last result.
const IMAGE_CATALOG_FETCH_COOLDOWN: Duration = Duration::from_secs(5);
const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";

/// `IMAGE_GENERATION_ENV_VARS`: the only ambient fallback for each image provider. Never the chat
/// variables.
pub const fn image_generation_env_var(provider: ImageGenerationProviderId) -> &'static str {
    match provider {
        ImageGenerationProviderId::Openrouter => "AIDEN_IMAGE_OPENROUTER_API_KEY",
        ImageGenerationProviderId::Replicate => "AIDEN_IMAGE_REPLICATE_API_TOKEN",
        ImageGenerationProviderId::Fal => "AIDEN_IMAGE_FAL_KEY",
    }
}

/// `ImageGenerationModels`: what consumers (chat tools, Create Images) may call.
#[async_trait]
pub trait ImageModels: Send + Sync {
    /// The enabled models whose provider has a key, optionally of one provider.
    async fn get_available(
        &self,
        provider: Option<&str>,
        signal: &AbortSignal,
    ) -> Result<Vec<Arc<ImageModel>>, ImageRuntimeError>;
    /// The registered (enabled) model, if any.
    fn get_model(&self, provider: &str, id: &str) -> Option<Arc<ImageModel>>;
    /// Run one request. Never fails; a failure is in the result.
    async fn generate_images(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> AssistantImages;
}

/// Pi's bundled OpenRouter image models.
pub type OpenRouterModels = Arc<dyn Fn() -> Vec<Arc<ImageModel>> + Send + Sync>;

/// `ImageGenerationRuntimeDeps`.
#[derive(Clone)]
pub struct ImageGenerationRuntimeDeps {
    /// The shared encrypted store; the runtime only ever sees its image namespace.
    pub credentials: Arc<dyn CredentialStore>,
    /// The settings document.
    pub settings: Arc<dyn ImageGenerationSettingsStore>,
    /// The offline curated OpenRouter list.
    pub open_router_models: OpenRouterModels,
    /// Holds the `AIDEN_IMAGE_*` variables, and in tests `AIDEN_E2E_OPENROUTER_REDIRECT_ORIGIN`.
    pub env: EnvSnapshot,
    /// The network.
    pub fetch: Arc<dyn ImageFetch>,
    /// The clock.
    pub clock: Arc<dyn Clock>,
    /// Poll interval of queued provider work.
    pub poll_interval_ms: Option<u64>,
    /// Overall limit of one Fetch latest models; 30 s when absent.
    pub catalog_fetch_timeout: Option<Duration>,
    /// After a successful fetch, a repeat for that provider within this window is answered from the
    /// result; 5 s when absent.
    pub catalog_fetch_cooldown: Option<Duration>,
    /// Receives warnings for the log.
    pub on_warning: Arc<dyn Fn(&str) + Send + Sync>,
}

/// `bundledOpenRouterImageModels`: the image models in Pi's bundled OpenRouter catalog.
pub fn bundled_open_router_image_models() -> Vec<Arc<ImageModel>> {
    let Some(catalog) =
        aiden_pi_ai::catalog_generated::provider_data("openrouter").and_then(|text| aiden_json::parse(text).ok())
    else {
        return Vec::new();
    };
    let models = catalog.get(OPENROUTER_IMAGES_API).and_then(Value::as_object);
    models.into_iter().flat_map(Object::values).filter_map(bundled_model).map(Arc::new).collect()
}

fn bundled_model(value: &Value) -> Option<ImageModel> {
    let text = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
    let modalities = |name: &str| -> Vec<ImageModality> {
        let names = value.get(name).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
        names
            .filter_map(|name| match name {
                "text" => Some(ImageModality::Text),
                "image" => Some(ImageModality::Image),
                _ => None,
            })
            .collect()
    };
    let id = text("id")?;
    (text("type")? == "image").then_some(())?;
    Some(ImageModel {
        name: text("name").unwrap_or_else(|| id.clone()),
        id,
        api: text("api")?,
        provider: text("provider")?,
        base_url: text("baseUrl")?,
        input: modalities("input"),
        output: modalities("output"),
        cost: value.get("cost").cloned().and_then(|cost| aiden_json::from_value(cost).ok()).unwrap_or_default(),
        max_images_per_request: value
            .get("inputLimits")
            .and_then(|limits| limits.get("images")?.get("maxPerRequest")?.as_i64())
            .and_then(|max| u32::try_from(max).ok()),
    })
}

type KeyStatuses = BTreeMap<ImageGenerationProviderId, ImageGenerationKeyStatus>;

#[derive(Clone, PartialEq)]
struct Listed {
    entry: ImageCatalogEntry,
    origin: ImageModelOrigin,
    enabled: bool,
}

#[derive(Clone)]
struct CatalogRow {
    listed: Listed,
    model: Arc<ImageModel>,
}

impl CatalogRow {
    fn is(&self, provider: &str, id: &str) -> bool {
        self.listed.entry.provider.as_str() == provider && self.listed.entry.id == id
    }
}

/// The registered rows; an enabled row is a registered model.
#[derive(Default)]
struct Registry {
    rows: Vec<CatalogRow>,
    settings: Option<ImageGenerationSettings>,
}

impl Registry {
    fn enabled(&self, provider: &str, id: &str) -> Option<&CatalogRow> {
        self.rows.iter().find(|row| row.listed.enabled && row.is(provider, id))
    }

    fn adapter(&self, provider: ImageGenerationProviderId, id: &str) -> Option<ImageModelAdapter> {
        self.enabled(provider.as_str(), id).map(|row| row.listed.entry.adapter.clone())
    }
}

type CatalogFetch = Shared<BoxFuture<'static, Result<ImageGenerationState, ImageRuntimeError>>>;

#[derive(Default)]
struct CatalogFetches {
    /// One fetch per provider at a time; a concurrent press joins it.
    running: HashMap<ImageGenerationProviderId, CatalogFetch>,
    fetched_at: HashMap<ImageGenerationProviderId, Duration>,
}

struct Inner {
    deps: ImageGenerationRuntimeDeps,
    credentials: ImageCredentials,
    registry: Arc<Mutex<Registry>>,
    ready: tokio::sync::Mutex<bool>,
    registration: tokio::sync::Mutex<()>,
    /// Per-provider key presence, computed lazily and dropped on every key change.
    keys: tokio::sync::Mutex<Option<KeyStatuses>>,
    fetches: Mutex<CatalogFetches>,
    open_router: OpenRouterImagesApi,
    replicate: ReplicateImagesApi,
    fal: FalImagesApi,
}

/// `ImageGenerationRuntime`. Clones share one registry. Its methods need a tokio runtime.
#[derive(Clone)]
pub struct ImageGenerationRuntime(Arc<Inner>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run file or keychain work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ImageRuntimeError> + Send + 'static,
) -> Result<T, ImageRuntimeError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(ImageRuntimeError::Unexpected(error.to_string())))
}

fn stored_key(credential: Option<&Credential>) -> Option<String> {
    let credential = credential?;
    let text = |name: &str| credential.get(name).and_then(Value::as_str);
    let key = text("key").filter(|_| text("type") == Some("api_key"))?.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

/// `openRouterEntry`.
pub fn open_router_entry(model: &ImageModel) -> ImageCatalogEntry {
    let provider = ImageGenerationProviderId::Openrouter;
    let name = if model.name.is_empty() { &model.id } else { &model.name };
    ImageCatalogEntry {
        provider,
        id: model.id.clone(),
        name: utf16_prefix(&open_router_image_model_display_name(name), limits::MAX_MODEL_NAME_LENGTH).to_owned(),
        maker: infer_image_model_maker(provider.as_str(), &model.id).map(str::to_owned),
        accepts_reference_images: model.accepts_images(),
        adapter: ImageModelAdapter::Openrouter(OpenRouterAdapter { text_output: model.returns_text().then_some(true) }),
    }
}

fn max_references(adapter: &ImageModelAdapter) -> Option<u32> {
    match adapter {
        ImageModelAdapter::Openrouter(_) => None,
        ImageModelAdapter::Replicate(adapter) => Some(match adapter.reference_mode()? {
            ReplicateReferenceMode::Single => 1,
            ReplicateReferenceMode::Array => adapter.max_references.unwrap_or(4),
        }),
        ImageModelAdapter::Fal(adapter) => {
            adapter.edit_endpoint.as_ref()?;
            Some(match adapter.reference_field {
                Some(FalReferenceField::ImageUrl) => 1,
                _ => adapter.max_references.unwrap_or(4),
            })
        }
    }
}

/// `piModel`: the registered model has the name Settings shows, so every surface agrees.
fn registered_model(entry: &ImageCatalogEntry, bundled: Option<&Arc<ImageModel>>) -> Arc<ImageModel> {
    if let Some(bundled) = bundled {
        return if bundled.name == entry.name {
            Arc::clone(bundled)
        } else {
            Arc::new(ImageModel { name: entry.name.clone(), ..bundled.as_ref().clone() })
        };
    }
    let (api, base_url, text_output) = match &entry.adapter {
        ImageModelAdapter::Replicate(_) => (REPLICATE_IMAGES_API, REPLICATE_API_BASE, false),
        ImageModelAdapter::Fal(_) => (FAL_IMAGES_API, FAL_QUEUE_ORIGIN, false),
        ImageModelAdapter::Openrouter(adapter) => {
            (OPENROUTER_IMAGES_API, OPENROUTER_BASE_URL, adapter.text_output == Some(true))
        }
    };
    let with = |extra: bool, first: ImageModality, second: ImageModality| {
        if extra { vec![first, second] } else { vec![first] }
    };
    Arc::new(ImageModel {
        id: entry.id.clone(),
        name: entry.name.clone(),
        api: api.to_owned(),
        provider: entry.provider.as_str().to_owned(),
        base_url: base_url.to_owned(),
        input: with(entry.accepts_reference_images, ImageModality::Text, ImageModality::Image),
        output: with(text_output, ImageModality::Image, ImageModality::Text),
        cost: ModelCost::default(),
        max_images_per_request: max_references(&entry.adapter),
    })
}

fn is_enabled(
    settings: &ImageGenerationSettings,
    provider: ImageGenerationProviderId,
    id: &str,
    origin: ImageModelOrigin,
) -> bool {
    let choice = settings.enabled.get(&provider).and_then(|choices| choices.get(id));
    // A fetch can return hundreds of models; only curated and custom ones start on.
    choice.copied().unwrap_or(origin != ImageModelOrigin::Fetched)
}

fn known(code: ImageGenerationErrorCode, message: &str) -> ImageGenerationError {
    ImageGenerationError::new(code, message)
}

fn invalid_request(message: &str) -> ImageGenerationError {
    known(ImageGenerationErrorCode::InvalidRequest, message)
}

/// `normalizeImageKey`: trim and bound a key; no network call is made to validate it.
pub fn normalize_image_key(value: &str) -> Result<String, ImageGenerationError> {
    let invalid = |message: &str| known(ImageGenerationErrorCode::InvalidKey, message);
    let key = value.trim();
    if !(limits::MIN_KEY_LENGTH..=limits::MAX_KEY_LENGTH).contains(&utf16_len(key)) {
        return Err(invalid("That key doesn't look right. Check its length and try again."));
    }
    if !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(invalid("Keys can't contain spaces or special characters."));
    }
    Ok(key.to_owned())
}

/// `customEntry`: a custom catalog entry from a validated request.
pub fn custom_entry(request: &ImageGenerationAddCustomModelRequest) -> Result<ImageCatalogEntry, ImageGenerationError> {
    let unexpected = || invalid_request(crate::action::INVALID_IMAGE_GENERATION_REQUEST);
    let unsupported_field = || invalid_request("Choose a supported reference image field.");
    let provider = request.provider;
    let id = request.id.trim();
    if provider == ImageGenerationProviderId::Openrouter && is_auto_router(id) {
        // The auto router is never listed, so it could not be removed again.
        return Err(invalid_request("OpenRouter's auto router can't be added as an image model."));
    }
    if !is_valid_image_model_id(provider, id) {
        return Err(invalid_request(match provider {
            ImageGenerationProviderId::Replicate => "Enter a Replicate model as owner/name.",
            ImageGenerationProviderId::Fal => "Enter a fal endpoint id such as fal-ai/flux/schnell.",
            ImageGenerationProviderId::Openrouter => "Enter an OpenRouter model id such as vendor/model.",
        }));
    }
    let name = request.name.as_deref().map(str::trim).filter(|name| !name.is_empty()).unwrap_or(id);
    if utf16_len(name) > limits::MAX_MODEL_NAME_LENGTH {
        return Err(invalid_request("That name is too long."));
    }
    let field = request.reference_field.as_deref();
    let adapter = match provider {
        ImageGenerationProviderId::Openrouter => {
            if field.is_some() || request.edit_endpoint.is_some() {
                return Err(unexpected());
            }
            ImageModelAdapter::Openrouter(OpenRouterAdapter::default())
        }
        ImageGenerationProviderId::Replicate => {
            if request.edit_endpoint.is_some() || request.accepts_reference_images.is_some() {
                return Err(unexpected());
            }
            let reference_field =
                field.map(|field| ReplicateReferenceField::parse(field).ok_or_else(unsupported_field)).transpose()?;
            ImageModelAdapter::Replicate(ReplicateAdapter { reference_field, ..ReplicateAdapter::default() })
        }
        ImageGenerationProviderId::Fal => {
            if request.accepts_reference_images.is_some() {
                return Err(unexpected());
            }
            let edit = request.edit_endpoint.as_deref().map(str::trim);
            if edit.is_some_and(|edit| !is_valid_image_model_id(provider, edit)) {
                return Err(invalid_request("Enter a valid fal edit endpoint."));
            }
            let field = field.map(|field| FalReferenceField::parse(field).ok_or_else(unsupported_field)).transpose()?;
            if field.is_some() && edit.is_none() {
                return Err(invalid_request("Reference images need an edit endpoint."));
            }
            ImageModelAdapter::Fal(FalAdapter {
                text_endpoint: id.to_owned(),
                edit_endpoint: edit.map(str::to_owned),
                reference_field: edit.map(|_| field.unwrap_or(FalReferenceField::ImageUrls)),
                ..FalAdapter::default()
            })
        }
    };
    let entry = ImageCatalogEntry {
        provider,
        id: id.to_owned(),
        name: name.to_owned(),
        maker: infer_image_model_maker(provider.as_str(), id).map(str::to_owned),
        accepts_reference_images: request.accepts_reference_images == Some(true),
        adapter,
    };
    // The stored-entry validator is what derives reference support for Replicate and fal.
    aiden_json::to_value(&entry)
        .ok()
        .and_then(|value| parse_image_catalog_entry(provider, &value).ok())
        .ok_or_else(unexpected)
}

/// `explainAspectRatioRejection`. OpenRouter documents `image_config.aspect_ratio` as a
/// request-level option and Aiden sends it for every model (accepted risk: there is no per-model
/// gate). If an upstream model rejects it, say so plainly instead of passing on a raw 400, and
/// suggest retrying without a ratio.
pub fn explain_aspect_ratio_rejection(
    provider: &str,
    options: &ImagesOptions,
    result: AssistantImages,
) -> AssistantImages {
    let Some(ratio) = requested_aspect_ratio(options) else { return result };
    let message: String = result
        .error_message
        .as_deref()
        .unwrap_or_default()
        .chars()
        .filter(|ch| !ch.is_whitespace() && !matches!(ch, '_' | '-'))
        .collect::<String>()
        .to_ascii_lowercase();
    let rejected = message.contains("aspectratio") || message.contains("imageconfig");
    if provider != "openrouter" || result.stop_reason != StopReason::Error || !rejected {
        return result;
    }
    AssistantImages {
        error_message: Some(format!(
            "This OpenRouter model doesn't accept the {} aspect ratio. Try again without an aspect ratio, or pick another model.",
            ratio.as_str()
        )),
        ..result
    }
}

/// `imageRequestOptions`: translate Aiden's provider-neutral aspect ratio for the provider.
/// Replicate and fal adapters read it themselves (and send it only where the model supports it).
/// For OpenRouter it is added to the outgoing body as `image_config.aspect_ratio`, which
/// OpenRouter forwards to models that support it and ignores otherwise.
fn image_request_options(provider: &str, options: &ImagesOptions) -> ImagesOptions {
    let Some(ratio) = requested_aspect_ratio(options).filter(|_| provider == "openrouter") else {
        return options.clone();
    };
    let caller = options.on_payload.clone();
    let on_payload = move |payload: &Value, model: &ImageModel| {
        let replaced = caller.as_ref().and_then(|hook| hook(payload, model));
        let mut body = match replaced.as_ref().unwrap_or(payload) {
            Value::Object(body) => body.clone(),
            _ => return replaced,
        };
        let mut config = body.get("image_config").and_then(Value::as_object).cloned().unwrap_or_default();
        config.insert("aspect_ratio", ratio.as_str().into());
        body.insert("image_config", Value::Object(config));
        Some(Value::Object(body))
    };
    ImagesOptions { on_payload: Some(Arc::new(on_payload)), ..options.clone() }
}

impl ImageGenerationRuntime {
    /// A runtime; nothing is read until [`Self::ready`].
    pub fn new(mut deps: ImageGenerationRuntimeDeps) -> Self {
        deps.fetch = OpenRouterRedirect::from_env(&deps.env, deps.fetch);
        let registry = Arc::new(Mutex::new(Registry::default()));
        let adapter_deps = AdapterDeps {
            fetch: Arc::clone(&deps.fetch),
            clock: Arc::clone(&deps.clock),
            poll_interval_ms: deps.poll_interval_ms,
        };
        let replicate_rows = Arc::clone(&registry);
        let fal_rows = Arc::clone(&registry);
        Self(Arc::new(Inner {
            credentials: ImageCredentials::new(Arc::clone(&deps.credentials)),
            registry,
            ready: tokio::sync::Mutex::new(false),
            registration: tokio::sync::Mutex::new(()),
            keys: tokio::sync::Mutex::new(None),
            fetches: Mutex::new(CatalogFetches::default()),
            open_router: OpenRouterImagesApi::new(adapter_deps.clone()),
            replicate: ReplicateImagesApi::new(
                adapter_deps.clone(),
                Arc::new(move |id| match lock(&replicate_rows).adapter(ImageGenerationProviderId::Replicate, id)? {
                    ImageModelAdapter::Replicate(adapter) => Some(adapter),
                    _ => None,
                }),
            ),
            fal: FalImagesApi::new(
                adapter_deps,
                Arc::new(move |id| match lock(&fal_rows).adapter(ImageGenerationProviderId::Fal, id)? {
                    ImageModelAdapter::Fal(adapter) => Some(adapter),
                    _ => None,
                }),
            ),
            deps,
        }))
    }

    /// `ready`: load settings and register providers once. Offline; never touches the network. A
    /// failed load (for example a transient disk error) is retried by the next call.
    pub async fn ready(&self) -> Result<(), ImageRuntimeError> {
        let mut ready = self.0.ready.lock().await;
        if *ready {
            return Ok(());
        }
        let settings = Arc::clone(&self.0.deps.settings);
        if blocking(move || settings.loaded_from_corrupt_file()).await? {
            (self.0.deps.on_warning)("Image generation settings were unreadable and have been reset to defaults.");
        }
        self.register(&IMAGE_GENERATION_PROVIDER_IDS).await?;
        *ready = true;
        Ok(())
    }

    /// `imageModelMaker`: the maker logo slug for a listed model, or one inferred from its id.
    pub fn image_model_maker(&self, provider: &str, id: &str) -> Option<String> {
        match lock(&self.0.registry).rows.iter().find(|row| row.is(provider, id)) {
            Some(row) => row.listed.entry.maker.clone(),
            None => infer_image_model_maker(provider, id).map(str::to_owned),
        }
    }

    fn build_rows(&self, provider: ImageGenerationProviderId, settings: &ImageGenerationSettings) -> Vec<CatalogRow> {
        let bundled = if provider == ImageGenerationProviderId::Openrouter {
            (self.0.deps.open_router_models)()
        } else {
            Vec::new()
        };
        // Curated wins, then the user's custom metadata, then fetched lists.
        let curated = bundled
            .iter()
            .filter(|model| model.provider == provider.as_str())
            .map(|model| (open_router_entry(model), ImageModelOrigin::Curated, Some(model)))
            .chain(curated_image_models(provider).iter().map(|entry| (entry.clone(), ImageModelOrigin::Curated, None)));
        let custom = settings.custom.get(&provider).into_iter().flatten();
        let fetched = settings.fetched.get(&provider).into_iter().flat_map(|fetched| &fetched.models);
        let mut seen = HashSet::new();
        curated
            .chain(custom.map(|entry| (entry.clone(), ImageModelOrigin::Custom, None)))
            .chain(fetched.map(|entry| (entry.clone(), ImageModelOrigin::Fetched, None)))
            .filter(|(entry, _, _)| {
                !(provider == ImageGenerationProviderId::Openrouter && is_auto_router(&entry.id))
                    && seen.insert(entry.id.clone())
            })
            .map(|(entry, origin, bundled)| CatalogRow {
                model: registered_model(&entry, bundled),
                listed: Listed { enabled: is_enabled(settings, provider, &entry.id, origin), entry, origin },
            })
            .collect()
    }

    /// Providers whose rows differ between two committed settings documents.
    fn changed_providers(
        &self,
        before: &ImageGenerationSettings,
        after: &ImageGenerationSettings,
    ) -> Vec<ImageGenerationProviderId> {
        let listed = |provider, settings| -> Vec<Listed> {
            self.build_rows(provider, settings).into_iter().map(|row| row.listed).collect()
        };
        IMAGE_GENERATION_PROVIDER_IDS
            .into_iter()
            .filter(|provider| listed(*provider, before) != listed(*provider, after))
            .collect()
    }

    /// Rebuild the rows of `providers`; every other provider keeps its registration. Each run reads
    /// the latest committed settings when it starts, so a registration that runs after a later
    /// commit still applies that commit, and overlapping mutations can't leave a provider
    /// registered from an older document.
    async fn register(&self, providers: &[ImageGenerationProviderId]) -> Result<(), ImageRuntimeError> {
        let _turn = self.0.registration.lock().await;
        let store = Arc::clone(&self.0.deps.settings);
        let settings = blocking(move || store.read()).await?;
        let rebuilt: Vec<(ImageGenerationProviderId, Vec<CatalogRow>)> =
            providers.iter().map(|provider| (*provider, self.build_rows(*provider, &settings))).collect();
        let mut registry = lock(&self.0.registry);
        let mut rows = Vec::new();
        for provider in IMAGE_GENERATION_PROVIDER_IDS {
            match rebuilt.iter().find(|(id, _)| *id == provider) {
                Some((_, built)) => rows.extend(built.iter().cloned()),
                None => {
                    rows.extend(registry.rows.iter().filter(|row| row.listed.entry.provider == provider).cloned());
                }
            }
        }
        registry.rows = rows;
        registry.settings = Some(settings);
        Ok(())
    }

    async fn read_credential(&self, provider: ImageGenerationProviderId) -> Result<Option<String>, ImageRuntimeError> {
        let credentials = self.0.credentials.clone();
        blocking(move || Ok(stored_key(credentials.read(provider.as_str(), None)?.as_ref()))).await
    }

    fn ambient_key(&self, provider: ImageGenerationProviderId) -> Option<String> {
        let key = self.0.deps.env.get(image_generation_env_var(provider))?.trim();
        (!key.is_empty()).then(|| key.to_owned())
    }

    async fn resolved_key(&self, provider: ImageGenerationProviderId) -> Result<Option<String>, ImageRuntimeError> {
        Ok(self.read_credential(provider).await?.or_else(|| self.ambient_key(provider)))
    }

    /// Key presence for every provider, read once and cached until a key changes.
    async fn key_statuses(&self) -> Result<KeyStatuses, ImageRuntimeError> {
        let mut cache = self.0.keys.lock().await;
        if let Some(statuses) = cache.as_ref() {
            return Ok(statuses.clone());
        }
        let mut statuses = KeyStatuses::new();
        for provider in IMAGE_GENERATION_PROVIDER_IDS {
            let source = if self.read_credential(provider).await?.is_some() {
                Some(ImageKeySource::Stored)
            } else {
                self.ambient_key(provider).map(|_| ImageKeySource::Env)
            };
            statuses.insert(provider, ImageGenerationKeyStatus { connected: source.is_some(), source });
        }
        *cache = Some(statuses.clone());
        Ok(statuses)
    }

    async fn invalidate_keys(&self) {
        *self.0.keys.lock().await = None;
        // A new key may see a different catalog: the next Fetch latest models goes to the network.
        lock(&self.0.fetches).fetched_at.clear();
    }

    /// `getState`: redacted settings state. Offline.
    pub async fn get_state(&self) -> Result<ImageGenerationState, ImageRuntimeError> {
        self.ready().await?;
        drop(self.0.registration.lock().await);
        let keys = self.key_statuses().await?;
        let registry = lock(&self.0.registry);
        let settings = registry.settings.as_ref();
        let providers = IMAGE_GENERATION_PROVIDER_IDS
            .into_iter()
            .map(|id| {
                let fetched = settings.and_then(|settings| settings.fetched.get(&id));
                ImageGenerationProviderView {
                    id,
                    name: id.display_name().to_owned(),
                    key: keys.get(&id).copied().unwrap_or(ImageGenerationKeyStatus { connected: false, source: None }),
                    fetched_at: fetched.map(|fetched| fetched.fetched_at),
                    fetched_count: fetched.map_or(0, |fetched| fetched.models.len()),
                    fetch_requires_key: id == ImageGenerationProviderId::Replicate,
                }
            })
            .collect();
        let models = registry
            .rows
            .iter()
            .map(|CatalogRow { listed: Listed { entry, origin, enabled }, .. }| ImageGenerationModelView {
                provider: entry.provider,
                id: entry.id.clone(),
                name: entry.name.clone(),
                maker: entry.maker.clone(),
                accepts_reference_images: entry.accepts_reference_images,
                enabled: *enabled,
                origin: *origin,
            })
            .collect();
        let default_model = settings.and_then(|settings| settings.default_model.clone());
        Ok(ImageGenerationState { providers, models, default_model })
    }

    fn curated_ids(&self, provider: ImageGenerationProviderId) -> Vec<String> {
        if provider != ImageGenerationProviderId::Openrouter {
            return curated_image_models(provider).iter().map(|entry| entry.id.clone()).collect();
        }
        let bundled = (self.0.deps.open_router_models)();
        bundled.iter().filter(|model| model.provider == provider.as_str()).map(|model| model.id.clone()).collect()
    }

    /// Drop enable choices for ids no longer in any list, so the choice cap can't fill with stale
    /// ids.
    fn prune_enabled(&self, draft: &mut ImageGenerationSettings) {
        for (provider, choices) in &mut draft.enabled {
            let mut listed: HashSet<String> = self.curated_ids(*provider).into_iter().collect();
            let custom = draft.custom.get(provider).into_iter().flatten();
            let fetched = draft.fetched.get(provider).into_iter().flat_map(|fetched| &fetched.models);
            listed.extend(custom.chain(fetched).map(|entry| entry.id.clone()));
            choices.retain(|id, _| listed.contains(id));
        }
    }

    /// Apply a settings change, then re-register each provider whose rows the committed change
    /// altered. Which providers changed is decided from the document the serialized store actually
    /// held before and after this mutation, never from rows cached before it, so overlapping
    /// mutations can't skip a provider they changed.
    async fn mutate(
        &self,
        mutation: impl FnOnce(&mut ImageGenerationSettings) -> Result<(), ImageGenerationError> + Send + 'static,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        self.ready().await?;
        let runtime = self.clone();
        let store = Arc::clone(&self.0.deps.settings);
        let changed = blocking(move || {
            let before = Arc::new(Mutex::new(None));
            let held = Arc::clone(&before);
            let pruning = runtime.clone();
            let apply: SettingsMutation = Box::new(move |draft| {
                *lock(&held) = Some(draft.clone());
                mutation(draft)?;
                pruning.prune_enabled(draft);
                Ok(())
            });
            let after = store.update(apply)?;
            let before = lock(&before).take();
            Ok(match before {
                Some(before) => runtime.changed_providers(&before, &after),
                None => IMAGE_GENERATION_PROVIDER_IDS.to_vec(),
            })
        })
        .await?;
        self.register(&changed).await?;
        self.get_state().await
    }

    fn origin_of(&self, provider: ImageGenerationProviderId, id: &str) -> Option<ImageModelOrigin> {
        let registry = lock(&self.0.registry);
        registry.rows.iter().find(|row| row.is(provider.as_str(), id)).map(|row| row.listed.origin)
    }

    fn require_listed(
        &self,
        provider: ImageGenerationProviderId,
        id: &str,
    ) -> Result<ImageModelOrigin, ImageGenerationError> {
        self.origin_of(provider, id)
            .ok_or_else(|| known(ImageGenerationErrorCode::UnknownModel, "That model isn't in the list."))
    }

    /// `setKey`.
    pub async fn set_key(
        &self,
        provider: ImageGenerationProviderId,
        value: &str,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        let key = normalize_image_key(value)?;
        self.ready().await?;
        let credentials = self.0.credentials.clone();
        let stored = blocking(move || {
            let mut credential = Credential::new();
            credential.insert("type", "api_key".into());
            credential.insert("key", key.into());
            credentials.modify(provider.as_str(), Box::new(move |_| Ok(Some(credential))), None)?;
            Ok(())
        })
        .await;
        self.invalidate_keys().await;
        stored?;
        self.get_state().await
    }

    /// `removeKey`.
    pub async fn remove_key(
        &self,
        provider: ImageGenerationProviderId,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        self.ready().await?;
        let removed = self.delete_key(provider).await;
        self.invalidate_keys().await;
        removed?;
        self.get_state().await
    }

    async fn delete_key(&self, provider: ImageGenerationProviderId) -> Result<(), ImageRuntimeError> {
        let credentials = self.0.credentials.clone();
        blocking(move || Ok(credentials.delete(provider.as_str(), None)?)).await
    }

    /// `setModelEnabled`.
    pub async fn set_model_enabled(
        &self,
        provider: ImageGenerationProviderId,
        id: &str,
        enabled: bool,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        self.ready().await?;
        self.require_listed(provider, id)?;
        let id = id.to_owned();
        self.mutate(move |draft| {
            draft.enabled.entry(provider).or_default().insert(id, enabled);
            Ok(())
        })
        .await
    }

    /// `setModelsEnabled`: many enable choices in one settings write, re-registering each affected
    /// provider once. Every model must be listed, or nothing is written. Like
    /// [`Self::set_model_enabled`], turning off the default keeps it stored.
    pub async fn set_models_enabled(
        &self,
        changes: Vec<ImageGenerationSetModelEnabledRequest>,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        self.ready().await?;
        if changes.len() > limits::MAX_BULK_MODEL_CHANGES {
            return Err(invalid_request(crate::action::INVALID_IMAGE_GENERATION_REQUEST).into());
        }
        let mut seen = HashSet::new();
        let listed = changes.iter().all(|change| {
            self.origin_of(change.provider, &change.id).is_some() && seen.insert((change.provider, &change.id))
        });
        if !listed {
            return Err(invalid_request("One or more of those models aren't in the list.").into());
        }
        if changes.is_empty() {
            return self.get_state().await;
        }
        self.mutate(move |draft| {
            for change in changes {
                draft.enabled.entry(change.provider).or_default().insert(change.id, change.enabled);
            }
            Ok(())
        })
        .await
    }

    /// `setDefaultModel`. Choosing a default turns that model on.
    pub async fn set_default_model(
        &self,
        model: Option<ImageModelRef>,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        self.ready().await?;
        if let Some(model) = &model {
            self.require_listed(model.provider, &model.id)?;
        }
        self.mutate(move |draft| {
            if let Some(model) = &model {
                draft.enabled.entry(model.provider).or_default().insert(model.id.clone(), true);
            }
            draft.default_model = model;
            Ok(())
        })
        .await
    }

    /// `addCustomModel`.
    pub async fn add_custom_model(
        &self,
        request: &ImageGenerationAddCustomModelRequest,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        let entry = custom_entry(request)?;
        self.ready().await?;
        if self.origin_of(entry.provider, &entry.id).is_some_and(|origin| origin != ImageModelOrigin::Fetched) {
            return Err(invalid_request("That model is already in the list.").into());
        }
        self.mutate(move |draft| {
            let custom = draft.custom.entry(entry.provider).or_default();
            if custom.len() >= limits::MAX_CUSTOM_MODELS_PER_PROVIDER {
                return Err(invalid_request("You've reached the limit of custom models for this provider."));
            }
            draft.enabled.entry(entry.provider).or_default().insert(entry.id.clone(), true);
            custom.push(entry);
            Ok(())
        })
        .await
    }

    /// `removeCustomModel`.
    pub async fn remove_custom_model(&self, model: ImageModelRef) -> Result<ImageGenerationState, ImageRuntimeError> {
        self.ready().await?;
        if self.require_listed(model.provider, &model.id)? != ImageModelOrigin::Custom {
            return Err(invalid_request("Only models you added can be removed.").into());
        }
        self.mutate(move |draft| {
            draft.custom.entry(model.provider).or_default().retain(|entry| entry.id != model.id);
            draft.enabled.entry(model.provider).or_default().remove(&model.id);
            if draft.default_model.as_ref() == Some(&model) {
                draft.default_model = None;
            }
            Ok(())
        })
        .await
    }

    /// `fetchModels`: the user-pressed Fetch latest models, the only network path in this runtime
    /// besides generation. Single-flight per provider: a press while one is running joins it (the
    /// first press's signal governs the request; a joiner's own signal only stops its wait). A
    /// repeat shortly after a success is answered from that result without contacting the provider
    /// again.
    pub async fn fetch_models(
        &self,
        provider: ImageGenerationProviderId,
        signal: &AbortSignal,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        enum Press {
            Joined(CatalogFetch),
            Started(CatalogFetch),
            Recent,
        }
        let now = self.0.deps.clock.monotonic();
        let cooldown = self.0.deps.catalog_fetch_cooldown.unwrap_or(IMAGE_CATALOG_FETCH_COOLDOWN);
        let press = {
            let mut fetches = lock(&self.0.fetches);
            if let Some(running) = fetches.running.get(&provider) {
                Press::Joined(running.clone())
            } else if fetches.fetched_at.get(&provider).is_some_and(|at| now.saturating_sub(*at) < cooldown) {
                Press::Recent
            } else {
                // The fetch runs on its own task, so it finishes even when every press stops
                // waiting. The task can't take this lock before the entry below is in place.
                let (runtime, signal) = (self.clone(), signal.clone());
                let task = tokio::spawn(async move { runtime.run_fetch(provider, &signal).await });
                let running = async move {
                    task.await.unwrap_or_else(|error| Err(ImageRuntimeError::Unexpected(error.to_string())))
                }
                .boxed()
                .shared();
                fetches.running.insert(provider, running.clone());
                Press::Started(running)
            }
        };
        match press {
            Press::Recent => self.get_state().await,
            Press::Started(running) => running.await,
            Press::Joined(running) => {
                signal.check()?;
                signal.race(running).await?
            }
        }
    }

    async fn run_fetch(
        &self,
        provider: ImageGenerationProviderId,
        signal: &AbortSignal,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        let outcome = self.fetch_models_once(provider, signal).await;
        let mut fetches = lock(&self.0.fetches);
        if outcome.is_ok() {
            fetches.fetched_at.insert(provider, self.0.deps.clock.monotonic());
        }
        fetches.running.remove(&provider);
        drop(fetches);
        outcome
    }

    async fn fetch_models_once(
        &self,
        provider: ImageGenerationProviderId,
        signal: &AbortSignal,
    ) -> Result<ImageGenerationState, ImageRuntimeError> {
        self.ready().await?;
        let key = match provider {
            ImageGenerationProviderId::Openrouter => None,
            _ => self.resolved_key(provider).await?,
        };
        let deadline = TimeoutSignal::after(self.0.deps.catalog_fetch_timeout.unwrap_or(IMAGE_CATALOG_FETCH_TIMEOUT));
        let bounded = signal.or(deadline.signal());
        let models = fetch_image_models(provider, self.0.deps.fetch.as_ref(), key.as_deref(), &bounded)
            .await
            .map_err(|error| ImageGenerationError::new(error.code, error.message))?;
        let fetched_at = self.0.deps.clock.now_ms();
        self.mutate(move |draft| {
            draft.fetched.insert(provider, FetchedImageCatalog { fetched_at, models });
            Ok(())
        })
        .await
    }

    /// `defaultModel`: the model to preselect. The stored default when it is enabled and its
    /// provider has a key, otherwise Nano Banana 2 when usable, otherwise the first available.
    pub async fn default_model(&self) -> Result<Option<Arc<ImageModel>>, ImageRuntimeError> {
        Ok(self.default_row().await?.map(|row| row.model))
    }

    /// `snapshot`: whether any image model can run and the one to preselect, without reading
    /// credentials beyond the cached key presence. The name is the curated name, otherwise the
    /// model id (never a provider-supplied name).
    pub async fn snapshot(&self) -> Result<ImageGenerationSnapshot, ImageRuntimeError> {
        let Some(row) = self.default_row().await? else { return Ok(ImageGenerationSnapshot::default()) };
        let Listed { entry, origin, .. } = row.listed;
        let name = if origin == ImageModelOrigin::Curated { entry.name } else { entry.id.clone() };
        let default_model = Some(ImageGenerationSnapshotModel { provider: entry.provider, id: entry.id, name });
        Ok(ImageGenerationSnapshot { available: true, default_model })
    }

    async fn default_row(&self) -> Result<Option<CatalogRow>, ImageRuntimeError> {
        self.ready().await?;
        drop(self.0.registration.lock().await);
        let keys = self.key_statuses().await?;
        let registry = lock(&self.0.registry);
        let usable: Vec<&CatalogRow> = registry
            .rows
            .iter()
            .filter(|row| row.listed.enabled && keys.get(&row.listed.entry.provider).is_some_and(|key| key.connected))
            .collect();
        let find = |provider: &str, id: &str| usable.iter().find(|row| row.is(provider, id));
        let stored = registry.settings.as_ref().and_then(|settings| settings.default_model.as_ref());
        let row = stored
            .and_then(|model| find(model.provider.as_str(), &model.id))
            // Automatic: the owner's Nano Banana 2 preference (shared with Create Images).
            .or_else(|| find(crate::DEFAULT_IMAGE_MODEL_PROVIDER, crate::DEFAULT_IMAGE_MODEL_ID))
            .or_else(|| usable.first());
        Ok(row.map(|row| (*row).clone()))
    }

    /// `clearAll`: onboarding reset. Removes every image key and the settings file contents.
    pub async fn clear_all(&self) -> Result<(), ImageRuntimeError> {
        let mut cleared = true;
        for provider in IMAGE_GENERATION_PROVIDER_IDS {
            cleared &= self.delete_key(provider).await.is_ok();
        }
        self.invalidate_keys().await;
        let settings = Arc::clone(&self.0.deps.settings);
        cleared &= blocking(move || settings.reset()).await.is_ok();
        cleared &= self.register(&IMAGE_GENERATION_PROVIDER_IDS).await.is_ok();
        if cleared {
            return Ok(());
        }
        Err(ImageRuntimeError::Unexpected("Image generation settings were not fully cleared.".to_owned()))
    }

    /// Resolve auth, pass the last gate and dispatch to the model's API.
    async fn dispatch(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: ImagesOptions,
    ) -> Result<AssistantImages, String> {
        let provider = ImageGenerationProviderId::parse(&model.provider)
            .ok_or_else(|| format!("Unknown provider: {}", model.provider))?;
        let key = self
            .resolved_key(provider)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("Provider is not configured: {}", model.provider))?;
        if let Some(gate) = &options.before_dispatch {
            gate()?;
        }
        let options = ImagesOptions { api_key: Some(key), ..options };
        let api: &dyn ImagesApi = match provider {
            ImageGenerationProviderId::Openrouter => &self.0.open_router,
            ImageGenerationProviderId::Replicate => &self.0.replicate,
            ImageGenerationProviderId::Fal => &self.0.fal,
        };
        Ok(api.generate_images(model, context, &options).await)
    }
}

#[async_trait]
impl ImageModels for ImageGenerationRuntime {
    async fn get_available(
        &self,
        provider: Option<&str>,
        signal: &AbortSignal,
    ) -> Result<Vec<Arc<ImageModel>>, ImageRuntimeError> {
        self.ready().await?;
        let mut available = Vec::new();
        for id in IMAGE_GENERATION_PROVIDER_IDS {
            if provider.is_some_and(|provider| provider != id.as_str()) {
                continue;
            }
            signal.check()?;
            if self.resolved_key(id).await?.is_none() {
                continue;
            }
            let registry = lock(&self.0.registry);
            let rows = registry.rows.iter().filter(|row| row.listed.enabled && row.listed.entry.provider == id);
            available.extend(rows.map(|row| Arc::clone(&row.model)));
        }
        Ok(available)
    }

    fn get_model(&self, provider: &str, id: &str) -> Option<Arc<ImageModel>> {
        lock(&self.0.registry).enabled(provider, id).map(|row| Arc::clone(&row.model))
    }

    async fn generate_images(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> AssistantImages {
        let now = self.0.deps.clock.now_ms();
        if let Err(error) = self.ready().await {
            return AssistantImages::failed(model, now, error.to_string(), options.signal.aborted());
        }
        // Dispatch the registered model, never a caller-built one, so a disabled or forged model
        // (or a foreign base address) cannot reach a provider.
        let Some(registered) = self.get_model(&model.provider, &model.id) else {
            let message = "This image model is turned off or unavailable in Settings → Image Generation.";
            return AssistantImages::failed(model, now, message, false);
        };
        let request = image_request_options(&registered.provider, options);
        let result = self
            .dispatch(&registered, context, request)
            .await
            .unwrap_or_else(|message| AssistantImages::failed(&registered, now, message, options.signal.aborted()));
        explain_aspect_ratio_rejection(&registered.provider, options, result)
    }
}
