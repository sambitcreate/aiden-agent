//! `aiden_manage_providers`.

use std::sync::Arc;

use aiden_chat_orchestration::app_tools::providers::ProviderManagePort;
use aiden_json::{Value, json};

use super::super::host::Host;
use super::record;
use crate::providers::{load_custom_provider, load_providers, services, stored_provider};

/// The providers Settings lists.
pub struct ProviderPort {
    pub host: Arc<Host>,
}

impl ProviderManagePort for ProviderPort {
    fn list_providers(&self) -> Result<Vec<Value>, String> {
        let keys = &self.host.providers;
        let providers = load_providers(&self.host.stores, &|provider| keys.has_stored_key(provider))?;
        Ok(providers
            .iter()
            .map(|provider| {
                json!({
                    "id": provider.id.as_str(),
                    "label": provider.label.as_str(),
                    "kind": provider.kind.as_str(),
                    "baseUrl": provider.base_url.as_str(),
                    "needsKey": provider.needs_key,
                    "hasKey": provider.has_key,
                    "isBuiltin": services::is_builtin(&provider.id),
                    "models": provider.models.clone(),
                })
            })
            .collect())
    }

    fn stored_provider(&self, id: &str) -> Result<Option<Value>, String> {
        Ok(load_custom_provider(&self.host.stores, id).map(|provider| stored_provider(&provider)))
    }

    fn model_settings(&self) -> Result<Value, String> {
        let settings = self.host.settings()?;
        let title_provider =
            settings.get("chatTitleProviderId").filter(|id| id.as_str().is_some_and(|id| !id.is_empty()));
        Ok(record([
            ("pinnedModels", Some(settings.get("pinnedModels").cloned().unwrap_or_else(|| json!([])))),
            (
                "hiddenModelsByProvider",
                Some(settings.get("hiddenModelsByProvider").cloned().unwrap_or_else(|| json!({}))),
            ),
            ("chatTitleProviderId", title_provider.cloned()),
        ]))
    }
}
