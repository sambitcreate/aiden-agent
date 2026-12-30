//! The model for new chats is the person's choice (`renderer/lib/use-model-selection.ts`). Aiden picks
//! one itself only while nothing was ever chosen, and a choice that stopped working stays, shown as
//! unavailable, until the person makes another.

use aiden_acp::shared::{AcpHarnessBlockedSurface, AcpProviderReadiness, acp_harness_readiness_message};
use aiden_feature_models::{ModelSelection, ModelsHost as _};
use aiden_provider_prefs::model_picker_data::is_usable;
use aiden_provider_prefs::model_selection::{ModelSelection as PrefsModelSelection, initial_visible_model_selection};
use aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID;
use aiden_settings_core::SettingsSection;
use aiden_settings_core::onboarding::OnboardingOutcome;
use aiden_settings_core::section::settings_path_label;
use aiden_shared::model_visibility::is_model_hidden;

use crate::app::{App, CHOOSE_MODEL};

impl App {
    /// Whether the person ever chose a model for new chats.
    fn has_saved_model(&self) -> bool {
        self.settings.as_ref().is_some_and(|settings| {
            let any = |id: &Option<String>| id.as_deref().is_some_and(|id| !id.is_empty());
            any(&settings.last_provider_id) || any(&settings.last_model)
        })
    }

    /// The first pick (`use-model-selection.ts:304-326`): the first model that is not hidden of the first
    /// provider that works. It is saved, so that later changes to the provider list don't move it, but
    /// not before setup is over, which would take a saved model for the person's own.
    pub(super) fn ensure_selection(&mut self) {
        if self.has_saved_model() {
            return;
        }
        let selection = &self.providers.selection;
        let current = PrefsModelSelection::new(&selection.provider_id, &selection.model);
        let providers = Some(self.providers.list.as_slice());
        let picked = initial_visible_model_selection(&current, providers, self.hidden_models(), self.settings_loaded());
        let Some(picked) = picked else { return };
        self.providers.selection =
            ModelSelection { provider_id: picked.provider_id, model: picked.model, thinking_level: None };
        let outcome = self.services.onboarding.state().map(|state| state.outcome);
        if matches!(outcome, Ok(OnboardingOutcome::Completed | OnboardingOutcome::Deferred)) {
            self.save_selection();
        }
    }

    /// `providers.some(isUsable)`: whether some provider could answer, whichever is chosen.
    pub(crate) fn any_usable_model(&self) -> bool {
        self.providers.list.iter().any(is_usable)
    }

    /// `modelReadinessMessage` (chat-pane.tsx:869-905): why the composer's model can't answer.
    pub(crate) fn model_readiness_message(&self) -> Option<String> {
        if !self.providers.loaded && self.providers.load_error.is_none() {
            return Some("Loading chat models…".to_owned());
        }
        let selection = self.model_selection();
        let path = || settings_path_label(SettingsSection::Providers, &[]);
        let sign_in = || Some(format!("Sign in with ChatGPT in {} to use Codex.", path()));
        let codex = selection.provider_id == OPENAI_CODEX_PROVIDER_ID;
        let Some(provider) = self.providers.list.iter().find(|provider| provider.id == selection.provider_id) else {
            // Electron can use some providers that this app does not have yet.
            let elsewhere = || aiden_pi_ai::catalog::without_transport(&selection.provider_id);
            return if codex { sign_in() } else { elsewhere().or_else(|| Some(CHOOSE_MODEL.to_owned())) };
        };
        let readiness = AcpProviderReadiness {
            id: &provider.id,
            label: &provider.label,
            needs_key: provider.needs_key,
            has_key: provider.has_key,
        };
        let assistant =
            self.composer_snap.active_workspace_id.as_deref() == Some(aiden_config::workspaces::ASSISTANT_WORKSPACE_ID);
        let surface = assistant.then_some(AcpHarnessBlockedSurface::Assistant);
        if let Some(reason) = acp_harness_readiness_message(readiness, surface) {
            return Some(reason);
        }
        if provider.needs_key && !provider.has_key {
            return if codex {
                sign_in()
            } else {
                Some(format!("{} needs an API key. Add one in {}.", provider.label, path()))
            };
        }
        if provider.models.is_empty() {
            return Some(format!("{} has no chat models. In {}, discover models, then save.", provider.label, path()));
        }
        if !provider.models.contains(&selection.model) {
            return Some(format!("Choose a model from {}.", provider.label));
        }
        let hidden = is_model_hidden(self.hidden_models(), &selection.provider_id, &selection.model);
        (hidden && self.open_chat_owning_model().is_none())
            .then(|| format!("This model is hidden from new chats. Show a model in {} before sending.", path()))
    }
}
