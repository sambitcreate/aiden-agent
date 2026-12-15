//! `OnboardingHost` and the provider chooser the onboarding machine draws.

use aiden_feature_onboarding::ProvidersState as OnboardingProvidersState;
use aiden_feature_onboarding::{ChooserView, OnboardingHost, OnboardingUi, UsageDataView};
use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingReadiness, OnboardingSnapshot, SatisfiedStep};
use rune::{El, Tx};

use crate::app::App;

/// The provider connection chooser (`chooseConnection`), shared with the onboarding overlay.
fn chooser(s: &App, look: &aiden_feature_onboarding::Look) -> El {
    let look = aiden_feature_providers::Look { p: look.p, t: look.t, m: look.m };
    // `GuidedProviderChooser` in onboarding keeps `showEndpoints` at its default (true); only
    // Settings → Providers hides them.
    aiden_feature_providers::connection_chooser(s, true, &look)
}

impl App {
    fn readiness(&self, provider_id: Option<&str>) -> OnboardingReadiness {
        let profile_ready = self.services.profile.ready().unwrap_or(false);
        let provider_ready = provider_id
            .and_then(|id| self.providers.list.iter().find(|p| p.id == id))
            .is_some_and(|p| !p.models.is_empty() && (!p.needs_key || p.has_key));
        OnboardingReadiness { profile_ready, provider_ready, selected_provider_id: provider_id.map(str::to_owned) }
    }

    fn onboarding_snapshot(&self) -> Result<OnboardingSnapshot, String> {
        let profile_ready = self.services.profile.ready().unwrap_or(false);
        let providers = crate::providers::onboarding::onboarding_providers(&self.providers.list);
        self.services.onboarding.snapshot(profile_ready, &providers).map_err(|e| e.to_string())
    }
}

impl OnboardingHost for App {
    fn onboarding_ui(&self) -> &OnboardingUi {
        &self.onboarding_ui
    }
    fn onboarding_ui_mut(&mut self) -> &mut OnboardingUi {
        &mut self.onboarding_ui
    }
    fn onboarding_look(&self) -> aiden_feature_onboarding::Look {
        aiden_feature_onboarding::Look::applied(&self.applied, self.applied.reduce_motion)
    }
    fn feature_capabilities(&self) -> Option<aiden_feature_onboarding::provider::FeatureCapabilities> {
        let platform = match self.env.platform {
            aiden_core::Platform::MacOs => "darwin",
            aiden_core::Platform::Linux => "linux",
            aiden_core::Platform::Other => std::env::consts::OS,
        };
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x64",
            other => other,
        };
        let host_caps = aiden_profile::host_platform_capabilities(platform, arch);
        Some(aiden_feature_onboarding::provider::FeatureCapabilities {
            design_mode: Some(false),
            design_live: Some(false),
            ..aiden_feature_onboarding::provider::FeatureCapabilities::from_host_capabilities(&host_caps)
        })
    }
    fn viewport(&self) -> (f32, f32) {
        App::viewport(self)
    }
    fn save_profile_name(&mut self, name: &str) -> Result<(), String> {
        self.services.profile.set_name(name).map(|_| ()).map_err(|e| e.to_string())
    }
    fn set_onboarding_progress(
        &mut self,
        _step: SatisfiedStep,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        let ready = self.readiness(provider_id);
        self.services.onboarding.record_progress(&ready).map_err(|e| e.to_string())?;
        self.onboarding_snapshot()
    }
    fn set_onboarding_outcome(
        &mut self,
        outcome: OnboardingOutcome,
        provider_id: Option<&str>,
    ) -> Result<OnboardingSnapshot, String> {
        let ready = self.readiness(provider_id);
        match outcome {
            OnboardingOutcome::Completed => self.services.onboarding.complete(&ready).map(|_| ()),
            OnboardingOutcome::Deferred => self.services.onboarding.defer(&ready).map(|_| ()),
            OnboardingOutcome::Incomplete => self.services.onboarding.record_progress(&ready).map(|_| ()),
        }
        .map_err(|e| e.to_string())?;
        self.onboarding_snapshot()
    }
    fn onboarding_providers(&self) -> OnboardingProvidersState {
        if self.providers.loaded {
            OnboardingProvidersState::Ready(self.providers.list.clone())
        } else {
            OnboardingProvidersState::Loading
        }
    }
    fn reload_providers(&mut self) {
        App::reload_providers(self);
    }
    fn available_chat_model(&self, provider: &Provider) -> Option<String> {
        let provider = self.providers.list.iter().find(|p| p.id == provider.id).unwrap_or(provider);
        provider
            .default_model
            .clone()
            .filter(|m| provider.models.contains(m))
            .or_else(|| provider.models.first().cloned())
    }
    fn persist_model_selection(&mut self, provider_id: &str, model: &str) {
        self.providers.selection = aiden_feature_models::ModelSelection {
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            thinking_level: None,
        };
        self.save_selection();
        self.sync();
    }
    fn seed_agent_slider_for_model(&mut self, provider_id: &str, model: &str) {
        // A fresh provider read, never the cached list: the connection was made a moment ago.
        let providers = crate::providers::load_providers(&self.services.stores, &|_| true).unwrap_or_default();
        let provider = providers.iter().find(|p| p.id == provider_id);
        // `models:info` for this model, read now through the offline reader (no network).
        let reasoning = provider.and_then(|provider| {
            crate::providers::model_info(&self.services.provider_services, std::slice::from_ref(provider))
                .remove(provider_id)?
                .remove(model)?
                .reasoning
        });
        let levels =
            aiden_provider_prefs::composer_thinking_levels::composer_thinking_levels(provider, model, reasoning).levels;
        if let Ok(seeded) = super::models::seed_agent_slider(&self.services.stores, provider_id, model, None, &levels) {
            self.agent_slider = seeded;
        }
    }
    fn provider_chooser(&self) -> Option<ChooserView<Self>> {
        Some(chooser)
    }
    fn usage_data(&self) -> Option<UsageDataView> {
        Some(self.services.provider_services.consent.status())
    }
    fn set_usage_data_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.services.provider_services.consent.set_enabled(enabled)
    }
    fn mark_usage_notice_shown(&mut self) -> Result<(), String> {
        self.services.provider_services.consent.mark_notice_shown()
    }
    fn onboarding_closed(&mut self, tx: &mut Tx) {
        self.reload_providers();
        self.sync();
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }
}
