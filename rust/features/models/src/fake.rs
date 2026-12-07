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
use crate::slider_settings::{SliderSave, SliderSettingsHost, SliderSettingsUi};

/// How the fake answers one Settings → Agent Slider save (`settleSave`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SavePlan {
    /// Main keeps it.
    #[default]
    Keep,
    /// Main refuses it ("The disk is full.").
    Refuse,
    /// Main answers when the test calls [`FakeModelsHost::resolve_held_save`].
    Hold,
}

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
    /// What `provider_artwork` decodes any provider artwork to (`None`: no artwork drawn).
    pub artwork: Option<rune::Pixels>,
    // Records.
    pub writes: Vec<FakeWrite>,
    pub picks: Vec<(String, String)>,
    pub stops: Vec<(String, String, Option<String>)>,
    pub bot_picks: Vec<(String, String)>,
    pub sections: Vec<String>,
    pub toasts: Vec<FakeToast>,
    pub warnings: Vec<String>,
    // Settings → Agent Slider.
    pub slider_settings: SliderSettingsUi,
    /// `agentSliderUnreadable`.
    pub unreadable: bool,
    /// `readModelSelection` (localStorage's new-chat model).
    pub new_chat: Option<ModelSelection>,
    /// How each `settings:setAgentSlider` call is answered, by index (missing: keep).
    pub save_plan: Vec<SavePlan>,
    /// Every `settings:setAgentSlider` call, kept or not (`saves`).
    pub slider_saves: Vec<AgentSliderSettings>,
    /// A save waiting for [`Self::resolve_held_save`].
    pub held: Option<AgentSliderSettings>,
    /// The action toast (`id: "agent-slider-action"`) and whether it offers Undo.
    pub action_toast: Option<(String, bool)>,
    /// Seeds handed out by `new_stop_id`.
    pub next_stop: u32,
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
            artwork: None,
            writes: Vec::new(),
            picks: Vec::new(),
            stops: Vec::new(),
            bot_picks: Vec::new(),
            sections: Vec::new(),
            toasts: Vec::new(),
            warnings: Vec::new(),
            slider_settings: SliderSettingsUi::default(),
            unreadable: false,
            new_chat: None,
            save_plan: Vec::new(),
            slider_saves: Vec::new(),
            held: None,
            action_toast: None,
            next_stop: 0,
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

    /// Main answers the held save: `keep` saves it, otherwise main refuses it.
    pub fn resolve_held_save(&mut self, keep: bool) -> Result<(), String> {
        let Some(next) = self.held.take() else { return Err("No save is held.".to_owned()) };
        if !keep {
            return Err("The disk is full.".to_owned());
        }
        self.unreadable = false;
        self.slider = Some(next);
        Ok(())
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
    fn provider_artwork(&self, _artwork: &Value) -> Option<rune::Pixels> {
        self.artwork.clone()
    }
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
            // The desktop's seed (`seedAgentSlider`), with predictable stop ids.
            let selection = aiden_composer_core::agent_slider::AgentSliderSeedSelection {
                provider_id: provider_id.to_owned(),
                model: model.to_owned(),
                thinking_level: thinking_level.map(str::to_owned),
            };
            let mut n = 0;
            let seeded = aiden_composer_core::agent_slider::seed_agent_slider(&selection, levels, || {
                n += 1;
                format!("seed-{n}")
            })
            .map_err(|error| error.0)?;
            self.slider = Some(crate::slider_settings::from_core(&seeded));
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

impl SliderSettingsHost for FakeModelsHost {
    fn slider_settings_ui(&self) -> &SliderSettingsUi {
        &self.slider_settings
    }

    fn slider_settings_ui_mut(&mut self) -> &mut SliderSettingsUi {
        &mut self.slider_settings
    }

    fn agent_slider_unreadable(&self) -> bool {
        self.unreadable
    }

    fn new_chat_selection(&self) -> Option<ModelSelection> {
        self.new_chat.clone()
    }

    fn begin_agent_slider_save(&mut self, next: AgentSliderSettings) -> SliderSave {
        let plan = self.save_plan.get(self.slider_saves.len()).copied().unwrap_or_default();
        self.slider_saves.push(next.clone());
        match plan {
            SavePlan::Keep => {
                self.unreadable = false;
                self.writes.push(FakeWrite::Slider(next.clone()));
                self.slider = Some(next);
                SliderSave::Done(Ok(()))
            }
            SavePlan::Refuse => SliderSave::Done(Err("The disk is full.".to_owned())),
            SavePlan::Hold => {
                self.held = Some(next);
                SliderSave::Pending
            }
        }
    }

    fn replace_agent_slider(&mut self, next: AgentSliderSettings) -> Result<(), String> {
        match self.begin_agent_slider_save(next) {
            SliderSave::Done(result) => result,
            SliderSave::Pending => Ok(()),
        }
    }

    fn new_stop_id(&mut self) -> String {
        self.next_stop += 1;
        format!("new-{}", self.next_stop)
    }

    fn slider_action_toast(&mut self, text: &str, undo: bool) {
        self.toasts.push(FakeToast::Info(text.to_owned()));
        self.action_toast = Some((text.to_owned(), undo));
    }

    fn dismiss_slider_action_toast(&mut self) {
        self.action_toast = None;
    }
}
