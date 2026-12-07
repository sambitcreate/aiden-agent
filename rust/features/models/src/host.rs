//! `ModelsHost`: what the model surfaces need from the app, and the UI state they keep in it.

use aiden_json::Value;
use aiden_kernel::host::{AppEnv, AppFeedback};
use aiden_provider_prefs::agent_slider_view::AgentSliderSettings;
use aiden_provider_prefs::model_picker_data::InfoByProvider;
use aiden_provider_prefs::model_preferences::ModelPreferences;
use aiden_provider_prefs::types::Provider;

use crate::list::ModelListUi;
use crate::thinking::ThinkingUi;

/// The chat's current pick (composer or Quick Chat).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelSelection {
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
}

/// The composer popover's view (`View` in agent-model-popover.tsx).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PopoverView {
    #[default]
    Slider,
    List,
    Reassign(String),
}

/// `AgentModelPopover`'s state.
#[derive(Debug, Clone, Default)]
pub struct PopoverUi {
    pub open: bool,
    pub view: PopoverView,
    pub list: ModelListUi,
    pub saving: bool,
    pub seed_attempted: bool,
    /// Stop index previewed while dragging along the slider track (committed on release).
    pub drag_stop: Option<usize>,
}

/// The Bot `ModelPicker`'s state.
#[derive(Debug, Clone, Default)]
pub struct PickerUi {
    pub open: bool,
    pub list: ModelListUi,
}

/// Every model surface's UI state, kept in the host.
#[derive(Debug, Clone, Default)]
pub struct ModelsUi {
    pub popover: PopoverUi,
    pub picker: PickerUi,
    pub thinking: ThinkingUi,
}

/// What the model trigger, popover, list and thinking control need.
///
/// Preference writes go through the in-process settings service and answer at once; the
/// catalog (`models:info`) is read from the host's cache and is `None` while it loads.
pub trait ModelsHost: AppEnv + AppFeedback {
    fn models_ui(&self) -> &ModelsUi;
    fn models_ui_mut(&mut self) -> &mut ModelsUi;
    /// The connected providers (unported ones already filtered out by capability, D10).
    fn model_providers(&self) -> &[Provider];
    /// `useProvidersModelInfo`: `None` while loading.
    fn model_catalog(&self) -> Option<&InfoByProvider>;
    /// `hiddenModelsByProvider`.
    fn hidden_models(&self) -> Option<&Value> {
        None
    }
    /// Pinned and recent models (`useModelPreferences`).
    fn model_preferences(&self) -> ModelPreferences;
    /// Saves the pinned list; returns the saved list or the error message.
    fn save_pinned_models(&mut self, pinned: Vec<String>) -> Result<Vec<String>, String>;
    /// Saves the recent list.
    fn save_recent_models(&mut self, recent: Vec<String>) -> Result<(), String>;
    /// `console.warn`: a failure nobody needs to be interrupted for.
    fn warn(&mut self, _message: &str) {}

    /// The composer's pick.
    fn model_selection(&self) -> ModelSelection;
    /// `onChange`: a model from the list.
    fn choose_model(&mut self, provider_id: &str, model: &str);
    /// `onSelectStop`: a stop's model and effort (no level clears the chat's own).
    fn choose_stop(&mut self, provider_id: &str, model: &str, thinking_level: Option<&str>);
    /// `onSelectStop` after a stop's reassignment saved (`onSavingChange` brackets the save):
    /// saves `next`, then moves the chat to the reassigned stop. A host whose save answers later
    /// (Quick Chat's `selectionSaving`) holds the move until it lands.
    fn reassign_stop(
        &mut self,
        next: AgentSliderSettings,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> Result<(), String> {
        self.save_agent_slider(next)?;
        self.choose_stop(provider_id, model, thinking_level);
        Ok(())
    }
    /// The saved slider, absent until seeded.
    fn agent_slider(&self) -> Option<&AgentSliderSettings>;
    /// Settings have loaded, so an absent slider really is absent.
    fn settings_loaded(&self) -> bool {
        true
    }
    /// `settings:setAgentSlider`.
    fn save_agent_slider(&mut self, next: AgentSliderSettings) -> Result<(), String>;
    /// `seedAgentSliderIfAbsent`: build the first-run slider around this pick
    /// (`aiden-composer-core`'s `seed_agent_slider`) and save it only while none is saved.
    fn seed_agent_slider(
        &mut self,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
        levels: &[&'static str],
    ) -> Result<(), String>;
    /// A send or reply is running: picks wait.
    fn generation_busy(&self) -> bool {
        false
    }
    /// Why Settings can't open from here (`settingsBlockedReason`).
    fn settings_blocked_reason(&self) -> Option<String> {
        None
    }
    /// Opens a Settings section (`agentSlider`).
    fn open_settings_section(&mut self, section: &str);
    /// `onOpenChange`: the composer popover opened or closed.
    fn on_popover_open_change(&mut self, _open: bool) {}
    /// `showDetails`: the Other models list may show its detail card (Quick Chat passes `false`).
    fn show_details(&self) -> bool {
        true
    }
    /// The window is wide enough for the detail card (`min-width: 620px`).
    fn wide_window(&self) -> bool {
        true
    }
    /// `ProviderIcon`'s custom artwork (`providerArtwork`, `{ mimeType, dataBase64 }`) decoded for
    /// drawing; `None` draws the provider's logo or initial instead.
    fn provider_artwork(&self, _artwork: &Value) -> Option<rune::Pixels> {
        None
    }
    /// The viewport (points), for popover sizing.
    fn viewport(&self) -> (f32, f32) {
        (1280.0, 900.0)
    }
}
