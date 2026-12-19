//! Settings → Image Generation's desktop host (`main/handlers/image-generation.ts`), and the one
//! image-generation runtime it shares with the Images studio. Image keys stay in their own
//! credential namespace and never authorize chat; a provider's catalog is fetched only on a press.

use std::sync::Arc;

use aiden_feature_settings::image_generation::{self as page, ImageGenerationRequest};
use aiden_image_generation::abort::AbortController;
use aiden_image_generation::action::run_image_generation_action;
use aiden_image_generation::error::ImageRuntimeError;
use aiden_image_generation::http::{FetchError, FetchRequest, FetchResponse, ImageFetch, NetImageFetch};
use aiden_image_generation::runtime::{
    ImageGenerationRuntime, ImageGenerationRuntimeDeps, bundled_open_router_image_models,
};
use aiden_image_generation::settings_store::FileImageGenerationSettingsStore;
use aiden_image_generation::types::ImageGenerationState;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use async_trait::async_trait;

use crate::app::App;
use crate::create_images::Event;
use crate::generation::OriginRedirect;

/// What the page shows when Aiden has no background runtime to ask.
const UNAVAILABLE: &str = "Image Generation isn’t available.";

/// Tests only: sends one origin's requests to a loopback fake.
struct RedirectedFetch {
    inner: Arc<dyn ImageFetch>,
    redirect: OriginRedirect,
}

#[async_trait]
impl ImageFetch for RedirectedFetch {
    async fn fetch(&self, mut request: FetchRequest) -> Result<FetchResponse, FetchError> {
        request.url = self.redirect.apply(&request.url);
        self.inner.fetch(request).await
    }
}

/// The runtime over the app's stores. It contacts no provider until something is pressed.
pub(crate) fn runtime(s: &App, redirect: Option<OriginRedirect>) -> ImageGenerationRuntime {
    let inner = NetImageFetch::shared();
    let fetch = match redirect {
        Some(redirect) => Arc::new(RedirectedFetch { inner, redirect }) as Arc<dyn ImageFetch>,
        None => inner,
    };
    ImageGenerationRuntime::new(ImageGenerationRuntimeDeps {
        credentials: Arc::new(s.services.provider_services.pi_credentials.clone()),
        settings: Arc::new(FileImageGenerationSettingsStore::new(&s.paths.user_data)),
        open_router_models: Arc::new(bundled_open_router_image_models),
        env: s.env.env_snapshot.clone(),
        fetch,
        clock: Arc::clone(&s.env.clock),
        poll_interval_ms: None,
        catalog_fetch_timeout: None,
        catalog_fetch_cooldown: None,
        on_warning: Arc::new(|warning| eprintln!("[image-generation] {warning}")),
    })
}

async fn answer(
    runtime: &ImageGenerationRuntime,
    request: ImageGenerationRequest,
) -> Result<ImageGenerationState, ImageRuntimeError> {
    use ImageGenerationRequest as R;
    match request {
        R::State => runtime.get_state().await,
        R::SetKey { provider, key } => runtime.set_key(provider, &key).await,
        R::RemoveKey(provider) => runtime.remove_key(provider).await,
        R::FetchModels(provider) => runtime.fetch_models(provider, &AbortController::new().signal()).await,
        R::SetModelEnabled(change) => runtime.set_model_enabled(change.provider, &change.id, change.enabled).await,
        R::SetModelsEnabled(changes) => runtime.set_models_enabled(changes).await,
        R::SetDefaultModel(model) => runtime.set_default_model(model).await,
        R::AddCustomModel(request) => runtime.add_custom_model(&request).await,
        R::RemoveCustomModel(model) => runtime.remove_custom_model(model).await,
    }
}

/// Runs one of the page's requests; [`crate::create_images::poll`] hands the page its answer.
pub(crate) fn request(s: &mut App, id: u64, request: ImageGenerationRequest) {
    let events = s.create_images.events(s);
    let Some((handle, runtime)) = s.create_images.image_generation() else {
        events.send(Event::Settings { id, result: Err(UNAVAILABLE.to_owned()) });
        return;
    };
    handle.spawn(async move {
        let result = run_image_generation_action(answer(&runtime, request), |error| {
            eprintln!("[image-generation] A settings change failed: {error}");
        })
        .await;
        events.send(Event::Settings { id, result: Ok(result) });
    });
}

/// Reads the page's state the first time it shows.
pub(crate) fn poll(s: &mut App) -> bool {
    matches!(s.route(), Route::Settings { .. })
        && s.settings_ui.section == SettingsSection::ImageGeneration
        && page::mount(s)
}
