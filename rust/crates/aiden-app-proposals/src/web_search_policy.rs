//! `web-search-remote-policy.ts`: whether a search change could send searches to an address the
//! person typed. Such a change is confirmed only on the computer.

use aiden_json::Value;
use aiden_web::search::registry::{CredentialKind, Selection, WebSearchSettings, web_search_provider_definition};

fn has_custom_endpoint(settings: &WebSearchSettings, provider_id: &str) -> bool {
    let Some(definition) = web_search_provider_definition(provider_id) else { return false };
    definition.credential_kind == CredentialKind::EndpointAndApiKey
        || settings
            .config(provider_id)
            .and_then(|config| config.endpoint.as_deref())
            .is_some_and(|endpoint| !endpoint.trim().is_empty())
}

/// `activeWebSearchRouteUsesCustomEndpoint`. Addresses kept for providers outside the active
/// route do not count.
pub fn active_web_search_route_uses_custom_endpoint(settings: &WebSearchSettings) -> bool {
    match &settings.selection {
        Selection::Fixed { provider_id, .. } => has_custom_endpoint(settings, provider_id),
        Selection::Automatic { route, .. } => {
            route.iter().any(|entry| has_custom_endpoint(settings, &entry.provider_id))
        }
    }
}

/// `webSearchProposalUsesCustomEndpoint`: the change sets, re-keys or turns on such an address.
pub fn web_search_proposal_uses_custom_endpoint(payload: &Value, current: &WebSearchSettings) -> bool {
    let Some(data) = payload.as_object() else { return true };
    if data.contains_key("endpoint") {
        return true;
    }
    let provider_id = data.get("providerId").and_then(Value::as_str);
    if provider_id.is_some_and(|id| has_custom_endpoint(current, id)) {
        return true;
    }
    let switches = provider_id.is_some() && data.get("setActiveProvider") == Some(&Value::Bool(true));
    !switches
        && (!data.contains_key("providerId") || data.contains_key("enabled"))
        && active_web_search_route_uses_custom_endpoint(current)
}
