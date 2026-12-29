//! What a Bot is told when the access it was given is not there any more.

use aiden_pi_ai::catalog::without_transport;

use crate::capability::bindings::{BotCapabilityDriftIssue, BoundBotProviderModel};
use crate::capability::catalog_core::{BotCapabilityCatalogSnapshot, BotCatalogProviderResource};

/// `BotCapabilityBindingDriftError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCapabilityBindingDriftError {
    /// The drift issues.
    pub issues: Vec<BotCapabilityDriftIssue>,
    /// What to tell the person when the model's provider is gone because this app can't send to it.
    pub unsupported: Option<String>,
}

impl BotCapabilityBindingDriftError {
    /// The error for `issues`.
    pub fn new(issues: Vec<BotCapabilityDriftIssue>) -> Self {
        Self { issues, unsupported: None }
    }

    /// The error for the `issues` of a chosen model.
    pub(super) fn of_model(
        issues: Vec<BotCapabilityDriftIssue>,
        model: &BoundBotProviderModel,
        current: &BotCapabilityCatalogSnapshot,
    ) -> Self {
        let provider = &model.source_provider_id;
        // A provider that is gone stays in the catalog of the Bots that chose it, as unavailable.
        let offers = |one: &BotCatalogProviderResource| one.source_id == *provider && one.option.available;
        let offered = current.resources.providers.iter().any(offers);
        Self { issues, unsupported: if offered { None } else { without_transport(provider) } }
    }
}

impl std::fmt::Display for BotCapabilityBindingDriftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let general = "Some selected Bot access changed or is unavailable. Review it before this Bot acts.";
        f.write_str(self.unsupported.as_deref().unwrap_or(general))
    }
}

impl std::error::Error for BotCapabilityBindingDriftError {}
