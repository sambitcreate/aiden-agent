//! `FakeModelsHost`: an in-memory host for tests, goldens and the component sink. It records
//! every write the surfaces make, the way the TS tests' `installBotTestIpc` server does.

use aiden_core::Platform;
use aiden_json::Value;
use aiden_kernel::{AppEnv, AppFeedback};
use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
use aiden_provider_prefs::model_picker_data::InfoByProvider;
use aiden_provider_prefs::model_preferences::ModelPreferences;
use aiden_provider_prefs::types::Provider;

use crate::host::{ModelSelection, ModelsHost, ModelsUi};
use crate::popover::BotModelHost;

/// A toast the surfaces raised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeToast {
    Info(String),
    Success(String),
    Error(String),
}

/// One write the surfaces made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeWrite {
    Pinned(Vec<String>),
    Recent(Vec<String>),
    Slider(AgentSliderSettings),
    Seed { provider_id: String, model: String, thinking_level: Option<String>, levels: Vec<String> },
}

/// The fake host.
#[derive(Debug, Clone)]
pub struct FakeModelsHost {
    pub ui: ModelsUi,
    pub providers: Vec<Provider>,
    /// `None` while the catalog loads.
    pub catalog: Option<InfoByProvider>,
    pub hidden: Option<Value>,
    pub prefs: ModelPreferences,
    /// Writes throw this message (`failWrites`).
    pub fail_writes: Option<String>,
    pub selection: ModelSelection,
    pub slider: Option<AgentSliderSettings>,
    pub settings_loaded: bool,
    pub busy: bool,
    pub blocked: Option<String>,
    pub bot: (String, String),
    pub now: i64,
    pub platform: Platform,
    pub viewport: (f32, f32),
    pub wide: bool,
    // Records.
    pub writes: Vec<FakeWrite>,
    pub picks: Vec<(String, String)>,
    pub stops: Vec<(String, String, Option<String>)>,
    pub bot_picks: Vec<(String, String)>,
    pub sections: Vec<String>,
    pub toasts: Vec<FakeToast>,
    pub warnings: Vec<String>,
}

impl Default for FakeModelsHost {
    fn default() -> Self {
        Self {
            ui: ModelsUi::default(),
            providers: Vec::new(),
            catalog: Some(InfoByProvider::new()),
            hidden: None,
            prefs: ModelPreferences::default(),
            fail_writes: None,
            selection: ModelSelection::default(),
            slider: None,
            settings_loaded: true,
            busy: false,
            blocked: None,
            bot: (String::new(), String::new()),
            now: 0,
            platform: Platform::MacOs,
            viewport: (1280.0, 900.0),
            wide: true,
            writes: Vec::new(),
            picks: Vec::new(),
            stops: Vec::new(),
            bot_picks: Vec::new(),
            sections: Vec::new(),
            toasts: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

impl FakeModelsHost {
    /// A host with these providers.
    pub fn with_providers(providers: Vec<Provider>) -> Self {
        Self { providers, ..Self::default() }
    }

    /// Pinned-model writes, in order.
    pub fn pinned_writes(&self) -> Vec<Vec<String>> {
        self.writes.iter().filter_map(|w| if let FakeWrite::Pinned(v) = w { Some(v.clone()) } else { None }).collect()
    }

    /// Recent-model writes, in order.
    pub fn recent_writes(&self) -> Vec<Vec<String>> {
        self.writes.iter().filter_map(|w| if let FakeWrite::Recent(v) = w { Some(v.clone()) } else { None }).collect()
    }
}

/// A test provider (`Provider` with the fields the TS fixtures set).
pub fn provider(id: &str, label: &str, base_url: &str, models: &[&str], needs_key: bool, has_key: bool) -> Provider {
    Provider {
        id: id.to_owned(),
        kind: "openai-compatible".to_owned(),
        label: label.to_owned(),
        base_url: base_url.to_owned(),
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        needs_key,
        has_key,
        ..Provider::default()
    }
}

/// A slider stop.
pub fn stop(
    id: &str,
    label: &str,
    provider_model: Option<(&str, &str)>,
    thinking_level: Option<&str>,
) -> AgentSliderStop {
    AgentSliderStop {
        id: id.to_owned(),
        label: label.to_owned(),
        provider_id: provider_model.map(|(p, _)| p.to_owned()),
        model: provider_model.map(|(_, m)| m.to_owned()),
        thinking_level: thinking_level.map(str::to_owned),
    }
}

impl AppEnv for FakeModelsHost {
    fn now_ms(&self) -> i64 {
        self.now
    }

    fn platform(&self) -> Platform {
        self.platform
    }

    fn reduced_motion(&self) -> bool {
        true
    }
}

impl AppFeedback for FakeModelsHost {
    fn toast(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Info(title.to_owned()));
    }

    fn toast_success(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Success(title.to_owned()));
    }

    fn toast_error(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(FakeToast::Error(title.to_owned()));
    }
}

impl ModelsHost for FakeModelsHost {
    fn models_ui(&self) -> &ModelsUi {
        &self.ui
    }

    fn models_ui_mut(&mut self) -> &mut ModelsUi {
        &mut self.ui
    }

    fn model_providers(&self) -> &[Provider] {
        &self.providers
    }

    fn model_catalog(&self) -> Option<&InfoByProvider> {
        self.catalog.as_ref()
    }

    fn hidden_models(&self) -> Option<&Value> {
        self.hidden.as_ref()
    }

    fn model_preferences(&self) -> ModelPreferences {
        self.prefs.clone()
    }

    fn save_pinned_models(&mut self, pinned: Vec<String>) -> Result<Vec<String>, String> {
        if let Some(e) = &self.fail_writes {
            return Err(e.clone());
        }
        self.writes.push(FakeWrite::Pinned(pinned.clone()));
        self.prefs.pinned_models = pinned.clone();
        Ok(pinned)
    }

    fn save_recent_models(&mut self, recent: Vec<String>) -> Result<(), String> {
        if let Some(e) = &self.fail_writes {
            return Err(e.clone());
        }
        self.writes.push(FakeWrite::Recent(recent.clone()));
        self.prefs.recent_models = recent;
        Ok(())
    }

    fn warn(&mut self, message: &str) {
        self.warnings.push(message.to_owned());
    }

    fn model_selection(&self) -> ModelSelection {
        self.selection.clone()
    }

    fn choose_model(&mut self, provider_id: &str, model: &str) {
        self.picks.push((provider_id.to_owned(), model.to_owned()));
        self.selection =
            ModelSelection { provider_id: provider_id.to_owned(), model: model.to_owned(), thinking_level: None };
    }

    fn choose_stop(&mut self, provider_id: &str, model: &str, thinking_level: Option<&str>) {
        self.stops.push((provider_id.to_owned(), model.to_owned(), thinking_level.map(str::to_owned)));
        self.selection = ModelSelection {
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            thinking_level: thinking_level.map(str::to_owned),
        };
    }

    fn agent_slider(&self) -> Option<&AgentSliderSettings> {
        self.slider.as_ref()
    }

    fn settings_loaded(&self) -> bool {
        self.settings_loaded
    }

    fn save_agent_slider(&mut self, next: AgentSliderSettings) -> Result<(), String> {
        if let Some(e) = &self.fail_writes {
            return Err(e.clone());
        }
        self.writes.push(FakeWrite::Slider(next.clone()));
        self.slider = Some(next);
        Ok(())
    }

    fn seed_agent_slider(
        &mut self,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
        levels: &[&'static str],
    ) -> Result<(), String> {
        self.writes.push(FakeWrite::Seed {
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            thinking_level: thinking_level.map(str::to_owned),
            levels: levels.iter().map(|l| (*l).to_owned()).collect(),
        });
        if self.slider.is_none() {
            self.slider = Some(AgentSliderSettings {
                stops: vec![
                    stop("seed-low", "Choose a model", None, None),
                    stop("seed-home", "Balanced", Some((provider_id, model)), thinking_level),
                    stop("seed-high", "Choose a model", None, None),
                ],
                home_stop_id: "seed-home".to_owned(),
            });
        }
        Ok(())
    }

    fn generation_busy(&self) -> bool {
        self.busy
    }

    fn settings_blocked_reason(&self) -> Option<String> {
        self.blocked.clone()
    }

    fn open_settings_section(&mut self, section: &str) {
        self.sections.push(section.to_owned());
    }

    fn wide_window(&self) -> bool {
        self.wide
    }

    fn viewport(&self) -> (f32, f32) {
        self.viewport
    }
}

impl BotModelHost for FakeModelsHost {
    fn bot_model(&self) -> (String, String) {
        self.bot.clone()
    }

    fn set_bot_model(&mut self, provider_id: &str, model: &str) {
        self.bot_picks.push((provider_id.to_owned(), model.to_owned()));
        self.bot = (provider_id.to_owned(), model.to_owned());
    }
}
