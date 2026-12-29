//! Which model a chat's turn runs on, and the limits the person set for it.

use aiden_pi_ai::Model;

use crate::projection::Deployment;

/// Resolves a chat's provider and model.
pub trait ModelCatalog: Send + Sync {
    /// The model and where its provider runs, or `None` when it is not configured.
    fn resolve(&self, provider_id: &str, model: &str) -> Option<(Model, Deployment)>;

    /// `resolveModelRuntime`'s refusals (`llm-client.ts` `prepareGeneration`): why a turn may not
    /// start with this model. The person reads the text.
    ///
    /// # Errors
    /// The account may not use the model, or its sign-in is missing or cannot be read.
    fn assert_available(&self, provider_id: &str, model: &str) -> Result<(), String> {
        let _ = (provider_id, model);
        Ok(())
    }

    /// `modelMetadata[model].overrides.maxImages`: the image limit the person set for the model.
    fn max_images_override(&self, provider_id: &str, model: &str) -> Option<f64> {
        let _ = (provider_id, model);
        None
    }

    /// `modelMetadata[model].overrides.toolCall === false`: the person turned Tool calling off, so a turn
    /// on the model declares no tools and its prompt names none (`applyCustomModelToolPolicy`).
    fn tool_calling_off(&self, provider_id: &str, model: &str) -> bool {
        let _ = (provider_id, model);
        false
    }
}
