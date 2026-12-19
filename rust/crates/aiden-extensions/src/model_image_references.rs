//! The host half of main/services/pi-model-image-references.ts: the images a reply may send to an
//! image model, read again from the chat for every listing, approval and call. Which images those
//! are is [`aiden_generation_core::image_references`]'s rule.

use std::sync::Arc;

use aiden_agent_core::CancelSignal;
pub use aiden_generation_core::image_references::Attachment;
use aiden_generation_core::image_references::ImageReferences as Inventory;
use aiden_image_generation::models::ImageContent;
use aiden_json::Object;
use async_trait::async_trait;

use crate::model_tools::{ImageReference, ImageReferences, ResolvedImage, check, resolve_image_inputs};

/// Reads the chat as it is now.
#[async_trait]
pub trait CurrentAttachments: Send + Sync {
    /// Its attachments.
    async fn read(&self, signal: &CancelSignal) -> Result<Vec<Attachment>, String>;
}

/// `createPiModelImageReferences`.
pub struct ModelImageReferences {
    snapshot: Vec<Attachment>,
    current: Arc<dyn CurrentAttachments>,
    generated: Arc<dyn Fn() -> Vec<Attachment> + Send + Sync>,
}

impl ModelImageReferences {
    /// `snapshot` is the conversation the reply was admitted with; `generated` what it has shown
    /// itself so far.
    pub fn new(
        snapshot: Vec<Attachment>,
        current: Arc<dyn CurrentAttachments>,
        generated: Arc<dyn Fn() -> Vec<Attachment> + Send + Sync>,
    ) -> Self {
        Self { snapshot, current, generated }
    }

    async fn inventory(&self, signal: &CancelSignal) -> Result<Inventory, String> {
        check(signal)?;
        let current = self.current.read(signal).await?;
        check(signal)?;
        Ok(Inventory::new(&self.snapshot, &current, &(self.generated)()))
    }

    /// `disclosure`: what the approval says about the images a call would send.
    ///
    /// # Errors
    /// When the call names an image it may not send.
    pub async fn disclosure(&self, args: &Object, signal: &CancelSignal) -> Result<String, String> {
        let (_, references) = resolve_image_inputs(Some(self), args.get("referenceImageIds"), signal).await?;
        if references.is_empty() {
            return Ok(String::new());
        }
        let total: u64 = references.iter().map(|image| image.bytes).sum();
        let lines: Vec<String> =
            references.iter().map(|image| format!("{} [{}] — {} bytes", image.name, image.id, image.bytes)).collect();
        let (count, plural) = (references.len(), if references.len() == 1 { "" } else { "s" });
        Ok(format!("\nSend {count} reference image{plural} ({total} bytes total):\n{}", lines.join("\n")))
    }
}

#[async_trait]
impl ImageReferences for ModelImageReferences {
    async fn list_images(&self, signal: &CancelSignal) -> Result<Vec<ImageReference>, String> {
        let images = self.inventory(signal).await?.list();
        Ok(images
            .into_iter()
            .map(|item| ImageReference {
                id: item.id,
                name: item.name,
                mime_type: item.mime_type,
                bytes: item.bytes as u64,
            })
            .collect())
    }

    async fn resolve_images(&self, ids: &[String], signal: &CancelSignal) -> Result<Vec<ResolvedImage>, String> {
        let images = self.inventory(signal).await?;
        ids.iter()
            .map(|id| {
                let item = images.resolve(id)?;
                let image = ImageContent { mime_type: item.mime_type, data: item.data };
                Ok(ResolvedImage { name: item.name, image })
            })
            .collect()
    }
}
