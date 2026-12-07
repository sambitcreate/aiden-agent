//! Startup-bound Web Search rollout policy (`main/services/web-search-rollout.ts`).
//!
//! The provider zoo is a release capability, not a user setting. The only control is read from the
//! main-process environment once at startup; a generation's policy is pinned so changing the
//! environment cannot widen or change a destination after a route snapshot was admitted.

use std::collections::HashMap;

use super::registry::{CredentialMode, RouteEntry, Selection, WEB_SEARCH_PROVIDER_IDS, WebSearchSettings};

/// Exact-zero keeps the recoverable baseline available for emergency rollback
/// (`WEB_SEARCH_PROVIDER_ZOO_ENABLED_ENV`).
pub const WEB_SEARCH_PROVIDER_ZOO_ENABLED_ENV: &str = "AIDEN_WEB_SEARCH_PROVIDER_ZOO_ENABLED";

/// `WebSearchRolloutMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSearchRolloutMode {
    /// Every provider runs.
    ProviderZoo,
    /// Only the anonymous/keyed Exa baseline runs.
    ExaBaseline,
}

impl WebSearchRolloutMode {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProviderZoo => "provider-zoo",
            Self::ExaBaseline => "exa-baseline",
        }
    }
}

/// `WebSearchRolloutPolicy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebSearchRolloutPolicy {
    /// The provider zoo runs.
    pub provider_zoo_enabled: bool,
    /// Resolved mode.
    pub mode: WebSearchRolloutMode,
}

impl WebSearchRolloutPolicy {
    /// A policy from its flag.
    pub fn new(provider_zoo_enabled: bool) -> Self {
        Self {
            provider_zoo_enabled,
            mode: if provider_zoo_enabled {
                WebSearchRolloutMode::ProviderZoo
            } else {
                WebSearchRolloutMode::ExaBaseline
            },
        }
    }
}

impl Default for WebSearchRolloutPolicy {
    fn default() -> Self {
        Self::new(true)
    }
}

/// `webSearchProviderZooEnabled(environment)`: any value except a trimmed exact `"0"` keeps the
/// default-on rollout.
pub fn web_search_provider_zoo_enabled(environment: &dyn Fn(&str) -> Option<String>) -> bool {
    environment(WEB_SEARCH_PROVIDER_ZOO_ENABLED_ENV).is_none_or(|value| value.trim() != "0")
}

/// `resolveWebSearchRolloutPolicy(environment)` from a map.
pub fn resolve_web_search_rollout_policy(environment: &HashMap<String, String>) -> WebSearchRolloutPolicy {
    WebSearchRolloutPolicy::new(web_search_provider_zoo_enabled(&|key| environment.get(key).cloned()))
}

/// `pinWebSearchRolloutPolicy`: a fresh policy with the derived mode; the caller cannot mutate it.
pub fn pin_web_search_rollout_policy(policy: WebSearchRolloutPolicy) -> WebSearchRolloutPolicy {
    WebSearchRolloutPolicy::new(policy.provider_zoo_enabled)
}

/// `WebSearchRolloutMutation`: main-owned settings operations named by the rollback fence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSearchRolloutMutation {
    /// The global switch.
    SetEnabled,
    /// The fixed/automatic selection.
    SetSelection,
    /// The automatic route.
    SetAutomaticRoute,
    /// One provider's endpoint/zone config.
    SetProviderConfig,
    /// One provider's credential.
    SetCredential,
    /// Reuse of a provider's existing sign-in.
    ExistingAuth,
}

impl WebSearchRolloutMutation {
    /// The operation name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SetEnabled => "set-enabled",
            Self::SetSelection => "set-selection",
            Self::SetAutomaticRoute => "set-automatic-route",
            Self::SetProviderConfig => "set-provider-config",
            Self::SetCredential => "set-credential",
            Self::ExistingAuth => "existing-auth",
        }
    }
}

/// The rollback fence message (`assertWebSearchRolloutMutationAllowed`).
pub const ROLLBACK_FENCE_MESSAGE: &str =
    "Web Search provider-zoo rollback is active; only the global switch and Exa credential may change until restart.";

/// `webSearchRolloutMutationAllowed`: while rolled back only the global switch and Exa's
/// credential may change, so the durable document stays recoverable.
pub fn web_search_rollout_mutation_allowed(
    mutation: WebSearchRolloutMutation,
    provider_id: Option<&str>,
    policy: WebSearchRolloutPolicy,
) -> bool {
    if policy.provider_zoo_enabled {
        return true;
    }
    if mutation == WebSearchRolloutMutation::SetEnabled {
        return true;
    }
    mutation == WebSearchRolloutMutation::SetCredential && provider_id == Some("exa")
}

/// `assertWebSearchRolloutMutationAllowed`.
pub fn assert_web_search_rollout_mutation_allowed(
    mutation: WebSearchRolloutMutation,
    provider_id: Option<&str>,
    policy: WebSearchRolloutPolicy,
) -> Result<(), String> {
    if web_search_rollout_mutation_allowed(mutation, provider_id, policy) {
        Ok(())
    } else {
        Err(ROLLBACK_FENCE_MESSAGE.to_owned())
    }
}

fn clone_settings(settings: &WebSearchSettings) -> WebSearchSettings {
    settings.clone()
}

fn exa_credential_mode(settings: &WebSearchSettings) -> CredentialMode {
    let entry = match &settings.selection {
        Selection::Fixed { provider_id, credential_mode } => {
            (provider_id == "exa").then_some(RouteEntry::new(provider_id, *credential_mode))
        }
        Selection::Automatic { route, .. } => route.iter().find(|entry| entry.provider_id == "exa").cloned(),
    };
    match entry.map(|entry| entry.credential_mode) {
        Some(CredentialMode::ApiKey) => CredentialMode::ApiKey,
        _ => CredentialMode::Anonymous,
    }
}

/// `webSearchSettingsForRollout`: project durable settings into the active process policy without
/// mutating or persisting the document. Rollback always uses Exa and never chooses a paid
/// provider as a substitute; the route is fixed so no hidden fallback or fan-out survives.
pub fn web_search_settings_for_rollout(
    settings: &WebSearchSettings,
    policy: WebSearchRolloutPolicy,
) -> WebSearchSettings {
    let cloned = clone_settings(settings);
    if policy.provider_zoo_enabled {
        return cloned;
    }
    WebSearchSettings {
        enabled: cloned.enabled,
        selection: Selection::Fixed { provider_id: "exa".to_owned(), credential_mode: exa_credential_mode(settings) },
        provider_config: cloned.provider_config,
    }
}

/// Only Exa remains visible while the release capability is rolled back.
pub fn web_search_visible_provider_ids(policy: WebSearchRolloutPolicy) -> Vec<&'static str> {
    if policy.provider_zoo_enabled { WEB_SEARCH_PROVIDER_IDS.to_vec() } else { vec!["exa"] }
}

/// `webSearchProviderVisible`.
pub fn web_search_provider_visible(provider_id: &str, policy: WebSearchRolloutPolicy) -> bool {
    policy.provider_zoo_enabled || provider_id == "exa"
}
