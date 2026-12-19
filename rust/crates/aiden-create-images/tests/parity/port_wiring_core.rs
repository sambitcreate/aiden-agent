//! port-of: main/services/create-images/port-wiring-core.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_create_images::port::{ImageGenerationPort, ImageGenerationRequest};
use aiden_create_images::port_wiring::{ImagePortWiring, create_wired_image_port};
use aiden_create_images::scheduler_core::BoxError;
use aiden_image_generation::abort::AbortSignal;
use aiden_image_generation::error::ImageRuntimeError;
use aiden_image_generation::models::{AssistantImages, ImageModel, ImagesContext, ImagesOptions};
use aiden_image_generation::runtime::ImageModels;
use aiden_limits::usage_store::{UsageCostStatus, UsageRequestRecord, UsageRequestStatus};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

use crate::support::{FakeImageModels, fake_image_models, nano_banana};

/// The app's side of the port.
struct Wiring {
    fake: Arc<FakeImageModels>,
    /// How many provider calls had been made each time the registry was loaded.
    restores: Mutex<Vec<usize>>,
    usage: Mutex<Vec<UsageRequestRecord>>,
    loaded: Arc<AtomicBool>,
    broken: bool,
}

#[async_trait]
impl ImagePortWiring for Wiring {
    fn provider_label(&self, provider_id: &str) -> String {
        if provider_id == "openrouter" { "OpenRouter".to_owned() } else { provider_id.to_owned() }
    }

    async fn ready(&self) -> Result<(), ImageRuntimeError> {
        if self.broken {
            return Err(ImageRuntimeError::Unexpected("settings unreadable".to_owned()));
        }
        self.restores.lock().unwrap().push(self.fake.count());
        self.loaded.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn record_usage(&self, record: UsageRequestRecord) -> Result<(), BoxError> {
        self.usage.lock().unwrap().push(record);
        Ok(())
    }
}

/// Like the image registry, lookups see nothing until it has loaded.
struct LazyModels {
    fake: Arc<FakeImageModels>,
    loaded: Arc<AtomicBool>,
}

#[async_trait]
impl ImageModels for LazyModels {
    async fn get_available(
        &self,
        provider: Option<&str>,
        signal: &AbortSignal,
    ) -> Result<Vec<Arc<ImageModel>>, ImageRuntimeError> {
        if self.loaded.load(Ordering::SeqCst) {
            self.fake.get_available(provider, signal).await
        } else {
            Ok(Vec::new())
        }
    }

    fn get_model(&self, provider: &str, id: &str) -> Option<Arc<ImageModel>> {
        self.loaded.load(Ordering::SeqCst).then(|| self.fake.get_model(provider, id)).flatten()
    }

    async fn generate_images(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> AssistantImages {
        self.fake.generate_images(model, context, options).await
    }
}

fn wired(fake: &Arc<FakeImageModels>, broken: bool) -> (Arc<dyn ImageGenerationPort>, Arc<Wiring>) {
    let wiring = Arc::new(Wiring {
        fake: Arc::clone(fake),
        restores: Mutex::default(),
        usage: Mutex::default(),
        loaded: Arc::default(),
        broken,
    });
    let models = Arc::new(LazyModels { fake: Arc::clone(fake), loaded: Arc::clone(&wiring.loaded) });
    (create_wired_image_port(models, Arc::clone(&wiring) as _), wiring)
}

fn request() -> ImageGenerationRequest {
    ImageGenerationRequest {
        provider: "openrouter".to_owned(),
        model: nano_banana().id,
        prompt: "A red bicycle at dawn".to_owned(),
        references: Vec::new(),
        signal: AbortSignal::never(),
    }
}

/// ts: listing loads the image registry first and sends nothing to a provider
#[tokio::test]
async fn listing_loads_the_image_registry_first_and_sends_nothing_to_a_provider() {
    let fake = fake_image_models();
    let (port, wiring) = wired(&fake, false);
    assert!(wiring.restores.lock().unwrap().is_empty(), "nothing is loaded until a listing is requested");
    let models = port.list_models(None).await.unwrap();
    assert_eq!(models.iter().map(|model| &model.model).collect::<Vec<_>>(), [&nano_banana().id]);
    assert_eq!(wiring.restores.lock().unwrap().len(), 1, "the listing loaded the image registry");
    assert_eq!(fake.count(), 0, "and sent no provider request");
}

/// ts: a request loads the image registry before checking the available models
#[tokio::test]
async fn a_request_loads_the_image_registry_before_checking_the_available_models() {
    let fake = fake_image_models();
    let (port, wiring) = wired(&fake, false);
    assert!(port.generate(request()).await.is_ok());
    assert_eq!(fake.count(), 1);
    assert_eq!(wiring.restores.lock().unwrap()[0], 0, "loaded before the request was sent");

    let (broken, _) = wired(&fake, true);
    assert!(broken.generate(request()).await.is_err());
    assert_eq!(fake.count(), 1, "a registry that cannot load sends nothing");
}

/// ts: a request is accounted once under the create-images source with the provider's reported cost
#[tokio::test]
async fn a_request_is_accounted_once_under_the_create_images_source_with_the_provider_s_reported_cost() {
    let fake = fake_image_models();
    let (port, wiring) = wired(&fake, false);
    assert!(port.generate(request()).await.is_ok());
    assert_eq!(fake.count(), 1);
    let usage = wiring.usage.lock().unwrap();
    assert_eq!(usage.len(), 1);
    let record = &usage[0];
    assert_eq!(
        (record.source.as_str(), record.provider_id.as_str(), record.model_id.as_str()),
        ("create-images", "openrouter", nano_banana().id.as_str())
    );
    assert_eq!(record.status, UsageRequestStatus::Completed);
    assert_eq!((record.cost_status, record.cost_usd), (UsageCostStatus::Reported, Some(0.039)));
    assert!(!record.local);
}
