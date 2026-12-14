//! `ProvidersHost`: the Settings → Providers page, its worker requests and the chooser's page.

use aiden_feature_providers::{CatalogStatus, ProvidersHost, ProvidersLoad, ProvidersRequest, ProvidersUi, RequestId};
use aiden_feature_settings::Look;
use aiden_settings_core::SettingsSection;
use rune::El;

use crate::app::App;

/// The Providers page in Settings (`aiden_feature_providers::providers_page` over the app).
pub(super) fn providers_page(s: &App, _section: SettingsSection, look: &Look) -> El {
    let look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
    aiden_feature_providers::providers_page(s, &look)
}

impl ProvidersHost for App {
    fn providers_ui(&self) -> &ProvidersUi {
        &self.providers_ui
    }
    fn providers_ui_mut(&mut self) -> &mut ProvidersUi {
        &mut self.providers_ui
    }
    fn provider_list(&self) -> ProvidersLoad<'_> {
        if self.providers.loaded { ProvidersLoad::Ready(&self.providers.list) } else { ProvidersLoad::Loading }
    }
    fn refetch_providers(&mut self) {
        App::reload_providers(self);
    }
    fn catalog_status(&self) -> CatalogStatus {
        self.providers.catalog_status.clone()
    }
    fn request(&mut self, request: ProvidersRequest) -> RequestId {
        let id = self.next_request_id();
        self.providers.requests.insert(id, request.clone());
        crate::providers::run_request(
            std::sync::Arc::new(self.services.provider_services.clone()),
            self.services.discovery.clone(),
            self.services.ui.clone(),
            id,
            request,
        );
        id
    }
    /// `providers:setConnectorKeySharing`: record the fingerprint of this provider's saved API key
    /// (or forget the opt-in). Only that exact key is ever shared with a connector, and each
    /// connector still needs its own grant in Settings → Connectors.
    fn set_connector_key_sharing(&mut self, provider_id: &str, allowed: bool) -> Result<bool, String> {
        let auth = self
            .services
            .mcp
            .provider_auth()
            .ok_or_else(|| "Provider key sharing isn’t available in this build yet.".to_owned())?;
        auth.set_sharing(provider_id, allowed)?;
        App::reload_providers(self);
        Ok(auth.is_shared(provider_id))
    }
    fn viewport(&self) -> (f32, f32) {
        App::viewport(self)
    }
    fn chat_title_provider_id(&self) -> Option<&str> {
        // NOTE R-github: `settings` is the typed `Option<AppSettings>` (fixes E0599 that blocked every build).
        Some(self.settings.as_ref().and_then(|s| s.chat_title_provider_id.as_deref()).unwrap_or("automatic"))
    }
    fn set_chat_title_provider_id(&mut self, value: &str) {
        let patch = aiden_json::json!({ "chatTitleProviderId": value });
        if let Ok(next) = self.services.settings.set(&patch) {
            self.settings = Some(next.settings);
        }
    }
    fn open_external(&mut self, url: &str) -> Result<(), String> {
        crate::links::open_external(self, url)
    }
}
