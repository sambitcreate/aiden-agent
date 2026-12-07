//! `ModelsHost`: the model picker's selection, preferences, pinned models, catalog and Agent
//! Slider. The slider's durable home is the portable `config.json` (`agentSlider`), projected into
//! Settings the way `config-store-core.ts` does; the kernel gets its two step handlers here.

use aiden_composer_core::agent_slider as slider_core;
use aiden_feature_models::{ModelSelection, ModelsHost, ModelsUi};
use aiden_json::Value;
use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
use aiden_provider_prefs::model_picker_data::InfoByProvider;
use aiden_provider_prefs::model_preferences::{ModelPreferences, model_preferences_from};
use aiden_provider_prefs::model_selection::{ChatModel, ModelSelection as PrefsModelSelection, chat_model_selection};
use aiden_provider_prefs::types::Provider;
use aiden_shell_core::route::Route;

use crate::app::App;

/// The view's settings from the validated wire shape.
fn view_settings(settings: &slider_core::AgentSliderSettings) -> AgentSliderSettings {
    AgentSliderSettings {
        stops: settings
            .stops
            .iter()
            .map(|stop| AgentSliderStop {
                id: stop.id.clone(),
                label: stop.label.clone(),
                provider_id: stop.provider_id.clone(),
                model: stop.model.clone(),
                thinking_level: stop.thinking_level.clone(),
            })
            .collect(),
        home_stop_id: settings.home_stop_id.clone(),
    }
}

/// The wire shape from the view's settings.
fn wire_settings(settings: &AgentSliderSettings) -> slider_core::AgentSliderSettings {
    slider_core::AgentSliderSettings {
        stops: settings
            .stops
            .iter()
            .map(|stop| slider_core::AgentSliderStop {
                id: stop.id.clone(),
                label: stop.label.clone(),
                provider_id: stop.provider_id.clone(),
                model: stop.model.clone(),
                thinking_level: stop.thinking_level.clone(),
            })
            .collect(),
        home_stop_id: settings.home_stop_id.clone(),
    }
}

/// `publicSettings`' slider projection: the validated portable `agentSlider`, if any.
pub fn load_agent_slider(stores: &aiden_config::PortableConfigStores) -> Option<AgentSliderSettings> {
    let stored = stores.portable.load().ok().and_then(|document| document.get("agentSlider").cloned());
    stored.as_ref().and_then(slider_core::normalize_agent_slider).map(|s| view_settings(&s))
}

/// `settings:setAgentSlider` (`seed`: `settings:seedAgentSlider`): validate the whole slider,
/// resolve stop providers through the aliases in the same portable write, then reread. A seed
/// writes only while `config.json` holds no `agentSlider` at all, so a malformed hand edit
/// (which reads back as no slider) is never overwritten. The main window and Quick Chat both
/// save through here, so each reads the other's slider back from `config.json`.
pub fn persist_agent_slider(
    stores: &aiden_config::PortableConfigStores,
    next: &AgentSliderSettings,
    seed: bool,
) -> Result<Option<AgentSliderSettings>, String> {
    let wire = wire_settings(next);
    let validated = slider_core::parse_agent_slider_patch(&wire.to_value()).map_err(|error| error.0)?;
    stores
        .portable
        .mutate(|document| {
            let Some(root) = document.as_object_mut() else {
                return Err(aiden_fs::StoreError::other("config.json is not an object"));
            };
            if seed && root.contains_key("agentSlider") {
                return Ok(());
            }
            let aliases = root.get("providerIdAliases").and_then(aiden_json::Value::as_object).cloned();
            let mut resolved = validated.clone();
            for stop in &mut resolved.stops {
                if let Some(id) = stop.provider_id.as_deref().filter(|id| !id.is_empty()) {
                    let next = aliases
                        .as_ref()
                        .and_then(|aliases| aiden_config::guards::resolve_provider_alias(aliases, id))
                        .or_else(|| {
                            aiden_shared::google_provider::migrate_legacy_pi_provider_id(Some(id)).map(str::to_owned)
                        });
                    stop.provider_id = next.or(stop.provider_id.take());
                }
            }
            root.insert("agentSlider".to_owned(), resolved.to_value());
            Ok(())
        })
        .map_err(|error| error.to_string())?;
    Ok(load_agent_slider(stores))
}

/// `seedAgentSliderIfAbsent`: the first-run slider around this pick, saved only while none is.
pub fn seed_agent_slider(
    stores: &aiden_config::PortableConfigStores,
    provider_id: &str,
    model: &str,
    thinking_level: Option<&str>,
    levels: &[&'static str],
) -> Result<Option<AgentSliderSettings>, String> {
    let selection = slider_core::AgentSliderSeedSelection {
        provider_id: provider_id.to_owned(),
        model: model.to_owned(),
        thinking_level: thinking_level.map(str::to_owned),
    };
    let seeded =
        slider_core::seed_agent_slider(&selection, levels, slider_core::random_stop_id).map_err(|error| error.0)?;
    persist_agent_slider(stores, &view_settings(&seeded), true)
}

impl App {
    /// `publicSettings`' slider projection: the validated portable `agentSlider`, if any.
    pub fn reload_agent_slider(&mut self) {
        self.agent_slider = load_agent_slider(&self.services.stores);
    }

    /// `chatOwnsModel` (`chat-pane.tsx:634`): an open, non-draft, non-bot chat with at least one
    /// message owns its model selection rather than following the app's new-chat model.
    pub(crate) fn open_chat_owning_model(&self) -> Option<(String, ChatModel)> {
        let chat_id = self.open_chat_id()?;
        let chat = self.services.chats.get(chat_id).ok().flatten()?;
        if chat.get("botId").and_then(Value::as_str).is_some_and(|id| !id.is_empty()) {
            return None;
        }
        let has_messages = chat.get("messages").and_then(Value::as_array).is_some_and(|messages| !messages.is_empty());
        if !has_messages {
            return None;
        }
        let model = ChatModel {
            provider_id: chat.get("providerId").and_then(Value::as_str).map(str::to_owned),
            model: chat.get("model").and_then(Value::as_str).map(str::to_owned),
            thinking_level: chat.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned),
        };
        Some((chat_id.to_owned(), model))
    }

    /// The effective model selection for `chat_id` (`chatModelSelection`): the chat's own saved
    /// pair when it has messages and is not a Bot chat, else the app's new-chat model.
    pub fn chat_model_selection_for(&self, chat_id: &str) -> ModelSelection {
        let app_selection = PrefsModelSelection {
            provider_id: self.providers.selection.provider_id.clone(),
            model: self.providers.selection.model.clone(),
            thinking_level: self.providers.selection.thinking_level.clone(),
        };
        let chat = self.services.chats.get(chat_id).ok().flatten();
        let (owns_model, chat_model) = match chat {
            Some(chat) => {
                let is_bot = chat.get("botId").and_then(Value::as_str).is_some_and(|id| !id.is_empty());
                let has_messages =
                    chat.get("messages").and_then(Value::as_array).is_some_and(|messages| !messages.is_empty());
                let model = ChatModel {
                    provider_id: chat.get("providerId").and_then(Value::as_str).map(str::to_owned),
                    model: chat.get("model").and_then(Value::as_str).map(str::to_owned),
                    thinking_level: chat.get("thinkingLevel").and_then(Value::as_str).map(str::to_owned),
                };
                (!is_bot && has_messages, Some(model))
            }
            None => (false, None),
        };
        let resolved = chat_model_selection(chat_model.as_ref(), owns_model, &app_selection);
        ModelSelection {
            provider_id: resolved.provider_id,
            model: resolved.model,
            thinking_level: resolved.thinking_level,
        }
    }
}

impl ModelsHost for App {
    fn models_ui(&self) -> &ModelsUi {
        &self.models_ui
    }
    fn models_ui_mut(&mut self) -> &mut ModelsUi {
        &mut self.models_ui
    }
    fn model_providers(&self) -> &[Provider] {
        &self.providers.list
    }
    fn model_catalog(&self) -> Option<&InfoByProvider> {
        self.providers.models_info.as_ref()
    }
    fn hidden_models(&self) -> Option<&Value> {
        self.settings.as_ref().and_then(|settings| settings.extra.get("hiddenModelsByProvider"))
    }
    fn settings_loaded(&self) -> bool {
        self.settings.is_some()
    }
    fn settings_blocked_reason(&self) -> Option<String> {
        // `settingsBlockedReason` (chat-pane.tsx): Git work or the open file's edits hold Settings.
        if self.environment_ui.git_busy {
            Some("Wait for the current Git operation to finish".to_owned())
        } else if self.environment_ui.file_dirty {
            Some("Save or discard the open file's edits first".to_owned())
        } else {
            None
        }
    }
    fn wide_window(&self) -> bool {
        // `useExternalModelDetails`: `(min-width: 620px)`.
        App::viewport(self).0 >= 620.0
    }
    fn model_preferences(&self) -> ModelPreferences {
        let stored = self.services.settings.get_raw().ok();
        model_preferences_from(stored.as_ref())
    }
    fn save_pinned_models(&mut self, pinned: Vec<String>) -> Result<Vec<String>, String> {
        let patch = aiden_json::json!({ "pinnedModels": pinned.clone() });
        self.services.settings.set(&patch).map_err(|e| e.to_string())?;
        Ok(pinned)
    }
    fn save_recent_models(&mut self, recent: Vec<String>) -> Result<(), String> {
        let patch = aiden_json::json!({ "recentModels": recent });
        self.services.settings.set(&patch).map(|_| ()).map_err(|e| e.to_string())
    }
    fn model_selection(&self) -> ModelSelection {
        let app_selection = PrefsModelSelection {
            provider_id: self.providers.selection.provider_id.clone(),
            model: self.providers.selection.model.clone(),
            thinking_level: self.providers.selection.thinking_level.clone(),
        };
        let (owns_model, chat_model) = match self.open_chat_owning_model() {
            Some((_, model)) => (true, Some(model)),
            None => (false, None),
        };
        let resolved = chat_model_selection(chat_model.as_ref(), owns_model, &app_selection);
        ModelSelection {
            provider_id: resolved.provider_id,
            model: resolved.model,
            thinking_level: resolved.thinking_level,
        }
    }
    fn choose_model(&mut self, provider_id: &str, model: &str) {
        if let Some((chat_id, _)) = self.open_chat_owning_model() {
            if let Err(err) = self.services.chats.set_chat_model_selection(&chat_id, provider_id, model, None, None) {
                self.toast_error_now("This chat's model could not be changed.", Some(&err.to_string()));
                return;
            }
            self.sync();
            return;
        }
        self.providers.selection =
            ModelSelection { provider_id: provider_id.to_owned(), model: model.to_owned(), thinking_level: None };
        self.save_selection();
        self.sync();
    }
    fn choose_stop(&mut self, provider_id: &str, model: &str, thinking_level: Option<&str>) {
        if let Some((chat_id, _)) = self.open_chat_owning_model() {
            if let Err(err) =
                self.services.chats.set_chat_model_selection(&chat_id, provider_id, model, None, Some(thinking_level))
            {
                self.toast_error_now("This chat's model could not be changed.", Some(&err.to_string()));
                return;
            }
            self.sync();
            return;
        }
        self.providers.selection = ModelSelection {
            provider_id: provider_id.to_owned(),
            model: model.to_owned(),
            thinking_level: thinking_level.map(str::to_owned),
        };
        self.save_selection();
        self.sync();
    }
    fn agent_slider(&self) -> Option<&AgentSliderSettings> {
        self.agent_slider.as_ref()
    }
    fn save_agent_slider(&mut self, next: AgentSliderSettings) -> Result<(), String> {
        self.agent_slider = persist_agent_slider(&self.services.stores, &next, false)?;
        Ok(())
    }
    fn seed_agent_slider(
        &mut self,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
        levels: &[&'static str],
    ) -> Result<(), String> {
        self.agent_slider = seed_agent_slider(&self.services.stores, provider_id, model, thinking_level, levels)?;
        Ok(())
    }
    fn generation_busy(&self) -> bool {
        self.open_chat_busy()
    }
    fn open_settings_section(&mut self, section: &str) {
        App::navigate(self, Route::Settings { section: Some(section.to_owned()) });
    }
    fn viewport(&self) -> (f32, f32) {
        App::viewport(self)
    }
}
