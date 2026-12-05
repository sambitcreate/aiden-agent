//! Port of `main/services/onboarding-provider-validation.ts`: a key is stored only after its
//! catalog proves a supported chat model, and only while the onboarding window is current.

use crate::discovery::{DiscoveryProvider, ModelDiscovery};

/// `normalizeOnboardingValidationProvider`: Pi reports Anthropic's origin without `/v1`.
pub fn normalize_onboarding_validation_provider(provider: &DiscoveryProvider) -> DiscoveryProvider {
    let origin = provider.base_url == "https://api.anthropic.com" || provider.base_url == "https://api.anthropic.com/";
    if provider.id == "anthropic" && origin {
        return DiscoveryProvider { base_url: "https://api.anthropic.com/v1".into(), ..provider.clone() };
    }
    provider.clone()
}

/// `validateOnboardingProviderCredential`: returns the service's complete bounded list.
pub fn validate_onboarding_provider_credential(
    discovery: &ModelDiscovery,
    provider: &DiscoveryProvider,
    api_key: &str,
    installed_model_ids: &[String],
    is_current: &dyn Fn() -> bool,
    commit: &dyn Fn(&str) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let result = discovery
        .test_connection(&normalize_onboarding_validation_provider(provider), Some(api_key))
        .map_err(|e| e.message)?;
    let accessible = result.discovered.models;
    if !installed_model_ids.iter().any(|id| accessible.contains(id)) {
        return Err("Credentials were accepted, but no supported chat models are available.".into());
    }
    if !is_current() {
        return Err("The onboarding window is no longer active.".into());
    }
    commit(api_key)?;
    Ok(accessible)
}
