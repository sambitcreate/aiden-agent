//! `POST /providers` on the desktop Remote host (TS `aiden-remote-service-main.ts`:
//! `new AidenRemoteProviderService({ get: configStore.getProvider, save:
//! saveProviderWithCredentialRotation, recoverCredential, changed })`): a paired phone's custom
//! provider is saved through the same credential-rotating save the Providers page uses, and the
//! window rereads its provider list afterwards.

use std::sync::Arc;

use aiden_json::Value;
use aiden_provider_prefs::types::Provider;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_server::providers::ProviderStore;

use crate::app::{UiEvent, UiSender};
use crate::providers::services::ProviderServices;

/// The desktop's provider store as `AidenRemoteProviderService` writes it.
pub struct DesktopProviderStore {
    /// The provider services the Providers page saves through.
    pub services: ProviderServices,
    /// The window, told to reread its provider list after a change.
    pub ui: UiSender,
}

impl DesktopProviderStore {
    /// `configStore.getProvider(id)`: the stored record (portable intent plus the model cache).
    fn stored(&self, id: &str) -> HostResult<Option<Value>> {
        let portable = self.services.stores.portable.load().map_err(|error| HostError::msg(error.to_string()))?;
        let Some(intent) = portable
            .get("providers")
            .and_then(Value::as_array)
            .and_then(|providers| providers.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id)))
            .and_then(Value::as_object)
            .cloned()
        else {
            return Ok(None);
        };
        let cache = self.services.stores.model_cache.load().unwrap_or(Value::Null);
        let entry = cache.get("byProvider").and_then(|by| by.get(id)).and_then(Value::as_object).cloned();
        Ok(Some(Value::Object(aiden_providers::portable_provider::compose_stored_provider(&intent, entry.as_ref()))))
    }
}

fn provider_of(value: &Value) -> HostResult<Provider> {
    // A Remote creation carries the stored record the phone declared; `hasKey` is derived by the
    // desktop, never persisted, so a keyless creation has no `hasKey` field to parse.
    let mut object = value.as_object().cloned().ok_or_else(|| {
        HostError::service(aiden_remote_proto::ErrorCode::InvalidRequest, "Enter a valid provider.", 400)
    })?;
    if !object.contains_key("hasKey") {
        object.insert("hasKey", Value::Bool(true));
    }
    aiden_json::from_value(Value::Object(object)).map_err(|error| HostError::msg(error.to_string()))
}

impl ProviderStore for DesktopProviderStore {
    fn get<'a>(&'a self, id: &'a str) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async move { self.stored(id) })
    }

    fn save<'a>(
        &'a self,
        provider: &'a Value,
        key: Option<&'a str>,
        is_current: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            if !is_current() {
                return Err(HostError::service(
                    aiden_remote_proto::ErrorCode::CredentialRevoked,
                    "This device is no longer authorized.",
                    403,
                ));
            }
            let parsed = provider_of(provider)?;
            crate::providers::save_with_key(&self.services, parsed, key).map_err(HostError::msg)?;
            self.stored(provider.get("id").and_then(Value::as_str).unwrap_or_default())?
                .ok_or_else(|| HostError::msg("The provider was not saved."))
        })
    }

    fn recover_credential<'a>(&'a self, provider: &'a Value) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(async move { Ok(self.services.has_stored_key(&provider_of(provider)?)) })
    }

    fn changed(&self) {
        // `app:config-externally-changed`: the window rereads its provider list.
        self.ui.try_send(UiEvent::Providers(crate::providers::Event::CatalogRefreshed));
    }
}

/// The service the desktop Remote host serves `POST /providers` with.
pub fn desktop_provider_service(
    services: ProviderServices,
    ui: UiSender,
) -> Arc<aiden_remote_server::providers::RemoteProviderService> {
    Arc::new(aiden_remote_server::providers::RemoteProviderService::new(Arc::new(DesktopProviderStore {
        services,
        ui,
    })))
}
