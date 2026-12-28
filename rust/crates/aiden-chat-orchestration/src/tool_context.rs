//! What a [`crate::ToolCatalog`] knows about the turn it builds tools for.

use aiden_generation_core::contracts::{GenerationOwner, GenerationOwnerKind};

/// One turn, as its tools see it.
#[derive(Debug, Clone, Copy)]
pub struct TurnToolContext<'a> {
    /// The durable turn id the start carried (`options.turnId`), if any.
    pub turn_id: Option<&'a str>,
    /// The generation's owner.
    pub owner: &'a GenerationOwner,
    /// `runtimeSupportsImages(model)` for the turn's model (`None` when unknown).
    pub supports_images: Option<bool>,
    /// The ids of the provider and model the turn runs on (`params.providerId`, `params.model`).
    pub model: Option<(&'a str, &'a str)>,
}

impl TurnToolContext<'_> {
    /// `owner.id !== 0`: a desktop window attends the turn (remote and headless owners do not).
    pub fn renderer_attended(&self) -> bool {
        self.owner.kind == GenerationOwnerKind::Renderer
    }
}
