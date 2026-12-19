//! Port of `main/services/create-images/port-wiring-core.ts`, and of the port `main.ts` assembles
//! from the image-generation runtime.

use std::sync::Arc;

use aiden_image_generation::error::ImageRuntimeError;
use aiden_image_generation::runtime::{ImageGenerationRuntime, ImageModels};
use aiden_image_generation::types::ImageGenerationProviderId;
use aiden_limits::usage_accounting::{OperationUsage, model_operation_usage_record};
use aiden_limits::usage_store::UsageRequestRecord;
use async_trait::async_trait;

use crate::assets::blocking;
use crate::image_port::{ImagePortHost, create_image_generation_port};
use crate::port::ImageGenerationPort;
use crate::scheduler_core::BoxError;
use crate::schema::ImageModelRef;

/// `ImagePortWiring` without its registry.
#[async_trait]
pub trait ImagePortWiring: Send + Sync {
    /// A provider's display name.
    fn provider_label(&self, provider_id: &str) -> String;

    /// Loads the image registry from local settings. It must never contact a provider.
    async fn ready(&self) -> Result<(), ImageRuntimeError>;

    /// The Settings → Image Generation default model (cached, offline).
    async fn default_model(&self) -> Result<Option<ImageModelRef>, ImageRuntimeError> {
        Ok(None)
    }

    /// Maker slug for a model's logo.
    fn maker(&self, _provider_id: &str, _model_id: &str) -> Option<String> {
        None
    }

    /// Adds one request to the usage store.
    async fn record_usage(&self, record: UsageRequestRecord) -> Result<(), BoxError>;
}

struct Wired(Arc<dyn ImagePortWiring>);

#[async_trait]
impl ImagePortHost for Wired {
    fn provider_label(&self, provider_id: &str) -> String {
        self.0.provider_label(provider_id)
    }

    async fn prepare(&self) -> Result<(), ImageRuntimeError> {
        self.0.ready().await
    }

    async fn default_model(&self) -> Result<Option<ImageModelRef>, ImageRuntimeError> {
        self.0.default_model().await
    }

    fn maker(&self, provider_id: &str, model_id: &str) -> Option<String> {
        self.0.maker(provider_id, model_id)
    }

    async fn on_usage(&self, record: OperationUsage) -> Result<(), BoxError> {
        // Image providers are always hosted; chat provider deployments never apply.
        self.0.record_usage(model_operation_usage_record(&record, &[], "create-images", false)).await
    }
}

/// `createWiredImagePort`: offline model lookups, and every request accounted as "create-images".
/// `models` is the image-generation registry (Settings → Image Generation), never the chat one.
pub fn create_wired_image_port(
    models: Arc<dyn ImageModels>,
    wiring: Arc<dyn ImagePortWiring>,
) -> Arc<dyn ImageGenerationPort> {
    create_image_generation_port(models, Arc::new(Wired(wiring)))
}

/// Writes one usage record; it may touch the disk.
pub type RecordUsage = Arc<dyn Fn(&UsageRequestRecord) -> Result<(), String> + Send + Sync>;

struct RuntimeWiring {
    runtime: ImageGenerationRuntime,
    record_usage: RecordUsage,
}

#[async_trait]
impl ImagePortWiring for RuntimeWiring {
    fn provider_label(&self, provider_id: &str) -> String {
        ImageGenerationProviderId::parse(provider_id)
            .map_or_else(|| provider_id.to_owned(), |provider| provider.display_name().to_owned())
    }

    async fn ready(&self) -> Result<(), ImageRuntimeError> {
        self.runtime.ready().await
    }

    async fn default_model(&self) -> Result<Option<ImageModelRef>, ImageRuntimeError> {
        let snapshot = self.runtime.snapshot().await?;
        Ok(snapshot.default_model.map(|model| ImageModelRef::new(model.provider.as_str(), model.id)))
    }

    fn maker(&self, provider_id: &str, model_id: &str) -> Option<String> {
        self.runtime.image_model_maker(provider_id, model_id)
    }

    async fn record_usage(&self, record: UsageRequestRecord) -> Result<(), BoxError> {
        let write = Arc::clone(&self.record_usage);
        blocking(move || write(&record)).await.ok_or("The usage record was not written.")??;
        Ok(())
    }
}

/// The port the app uses: the image-generation runtime, with every request in the usage store.
pub fn runtime_image_port(runtime: ImageGenerationRuntime, record_usage: RecordUsage) -> Arc<dyn ImageGenerationPort> {
    create_wired_image_port(Arc::new(runtime.clone()), Arc::new(RuntimeWiring { runtime, record_usage }))
}
