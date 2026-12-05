//! Onboarding glue: the providers as `OnboardingService` reads them.

use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::OnboardingProvider;

/// The configured providers as onboarding evidence.
pub fn onboarding_providers(providers: &[Provider]) -> Vec<OnboardingProvider> {
    providers
        .iter()
        .map(|p| OnboardingProvider {
            id: p.id.clone(),
            models: p.models.clone(),
            needs_key: p.needs_key,
            has_key: Some(p.has_key),
        })
        .collect()
}
