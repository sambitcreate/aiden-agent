//! `ProvidersHost`: the Settings → Providers page, its worker requests and the chooser's page.

use aiden_feature_devices::DevicesHost as _;
use aiden_feature_providers::{CatalogStatus, ProvidersHost, ProvidersLoad, ProvidersRequest, ProvidersUi, RequestId};
use aiden_feature_settings::{Look, PageRegistry};
use aiden_json::Value;
use aiden_settings_core::SettingsSection;
use rune::El;

use crate::app::App;

/// The Advanced fold's save controller (`titleProviderSave`).
const TITLE_PROVIDER_SAVES: &str = "chat-title-provider";

/// The Providers page in Settings (`aiden_feature_providers::providers_page` over the app).
pub(super) fn providers_page(s: &App, _section: SettingsSection, look: &Look) -> El {
    let look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
    aiden_feature_providers::providers_page(s, &look)
}

/// How a settings search opens the disclosures on pages other features own, and how the shell tells
/// that one of them shows a subpage.
pub(super) fn with_disclosures(mut registry: PageRegistry<App>) -> PageRegistry<App> {
    registry
        .register_disclosure(aiden_feature_providers::page::ADVANCED_KEY, |s| s.providers_ui.advanced_open = true)
        .register_disclosure("sim-helper-tools-summary", |s| s.devices_ui_mut().helper_tools_open = Some(true))
        .register_disclosure("tts-delivery-code-fold", |s| {
            s.voice_ui.tts.delivery_fold.set_open(true);
            s.voice_ui.tts.disabled_options_fold.set_open(true);
        })
        .register_disclosure("tts-disabled-options-fold", |s| s.voice_ui.tts.disabled_options_fold.set_open(true))
        .register_disclosure("dictation-vocabulary-group", |s| {
            s.voice_ui.vocabulary_fold.set_open(true);
        })
        .register_disclosure("local-voice-performance-fold", |s| s.voice_ui.local_voice.performance_fold.set_open(true))
        .register_disclosure("dictation-capture-options-fold", |s| s.voice_ui.shortcut.capture_fold.set_open(true))
        .register_disclosure("aiden-live-readiness", |s| s.live.settings_page.readiness_fold.set_open(true))
        .register_disclosure("live-voice-and-look", |s| s.live.settings_page.voice_and_look.fold.set_open(true))
        .register_disclosure("live-audio-group", |s| {
            s.live.settings_page.audio_fold.set_open(true);
        })
        .register_disclosure(aiden_feature_scheduled::settings_page::NEW_TASK_DEFAULTS_KEY, |s| {
            s.scheduled.settings_state.defaults_fold.set_open(true);
        })
        .register_subpage(SettingsSection::Voice, |s| s.voice_ui.local_voice.manager_open);
    registry
}

/// Reads the icon file the person picked, never more than the form accepts.
fn use_provider_artwork(app: &mut App, path: &std::path::Path) {
    use std::io::Read as _;
    // One byte over the form's 512 KB, so a larger file is still refused as too large.
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|file| file.take(512 * 1024 + 1).read_to_end(&mut bytes));
    if let Err(error) = read {
        app.toast_error_now("That file could not be read.", Some(&error.to_string()));
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    aiden_feature_providers::dialogs::artwork_chosen(app, &name, &bytes);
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
        if crate::providers::codex_sign_in::handle_request(self, &request)
            || crate::providers::account_sign_in::handle_request(self, id, &request)
        {
            return id;
        }
        self.providers.requests.insert(id, request.clone());
        if let ProvidersRequest::FoundationModelsStatus { force } = request {
            self.services.foundation_models.answer(&self.services.ui, id, force);
            return id;
        }
        crate::providers::run_request(
            std::sync::Arc::new(self.services.provider_services.clone()),
            self.services.config.clone(),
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
    fn hidden_models(&self) -> Option<&Value> {
        self.settings.as_ref().and_then(|settings| settings.extra.get("hiddenModelsByProvider"))
    }
    fn gemini_usage_scope(&self) -> Option<&str> {
        self.settings.as_ref().and_then(|settings| settings.extra.get("geminiUsageScope")).and_then(Value::as_str)
    }
    fn save_gemini_usage_scope(&mut self, scope: &str) -> Result<(), String> {
        aiden_feature_onboarding::OnboardingHost::set_gemini_usage_scope(self, scope)
    }
    fn choose_provider_artwork(&mut self, tx: &mut rune::Tx) {
        tx.open_files(
            rune::FileDialogOptions { title: "Choose icon".to_owned(), ..rune::FileDialogOptions::default() },
            |app: &mut App, result: rune::FileDialogFilesResult, _tx: &mut rune::Tx| {
                let Ok(Some(paths)) = result else { return };
                if let Some(path) = paths.first() {
                    use_provider_artwork(app, path);
                }
            },
        );
    }
    fn provider_artwork(&self, artwork: &Value) -> Option<rune::Pixels> {
        crate::providers::artwork::provider_artwork_pixels(artwork)
    }
    fn apple_foundation_models_supported(&self) -> bool {
        self.services.foundation_models.supported()
    }
    fn chat_title_provider_id(&self) -> Option<&str> {
        // NOTE R-github: `settings` is the typed `Option<AppSettings>` (fixes E0599 that blocked every build).
        Some(self.settings.as_ref().and_then(|s| s.chat_title_provider_id.as_deref()).unwrap_or("automatic"))
    }
    fn set_chat_title_provider_id(&mut self, value: &str) {
        aiden_feature_settings::save_banner::save_patch(
            self,
            TITLE_PROVIDER_SAVES,
            aiden_json::json!({ "chatTitleProviderId": value }),
            "Couldn't save the chat title provider.",
            aiden_feature_settings::save_banner::SaveOptions::default(),
        );
    }
    fn title_provider_save_banner(&self) -> Option<rune::El> {
        let look = aiden_feature_settings::SettingsHost::settings_look(self);
        aiden_feature_settings::save_banner::save_banner(self, TITLE_PROVIDER_SAVES, 28.0, &look)
    }
    fn open_external(&mut self, url: &str) -> Result<(), String> {
        crate::links::open_external(self, url)
    }
    fn codex_surface_left(&mut self) {
        crate::providers::sign_in::track_surface(self);
    }
}
