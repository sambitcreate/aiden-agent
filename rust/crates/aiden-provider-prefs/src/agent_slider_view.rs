//! Port of `renderer/lib/agent-slider-view.ts` (D21): what the composer shows for the Agent
//! Slider (each stop's words and whether it can run, where the thumb sits, which stop a step
//! lands on). Shared by the popover, the step shortcuts and Quick Chat.
//!
//! The slider's data rules (`resolveAgentSliderStop`, `activeStopIndex` from
//! `renderer/shared/agent-slider.ts`) belong to the transcript package; they come in through
//! [`AgentSliderRules`]. [`StandardRules`] mirrors the TS functions for callers without their
//! own implementation.

use aiden_json::Value;
use aiden_shared::bot_routine_thinking::BotRoutineThinkingLevel;
use aiden_shared::model_visibility::is_model_hidden;

use crate::model_picker_data::parse_model;

/// `AgentSliderStop`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSliderStop {
    pub id: String,
    pub label: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
}

/// `AgentSliderSettings` (version 1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSliderSettings {
    /// Left to right.
    pub stops: Vec<AgentSliderStop>,
    pub home_stop_id: String,
}

/// One provider of `AgentSliderInventory`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InventoryProvider {
    pub id: String,
    pub models: Vec<String>,
    pub needs_key: Option<bool>,
    pub has_key: Option<bool>,
}

/// `AgentSliderInventory`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentSliderInventory {
    pub providers: Vec<InventoryProvider>,
    pub hidden_models_by_provider: Option<Value>,
}

/// `AgentSliderStopUnavailableReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableReason {
    Unassigned,
    ProviderMissing,
    NotSignedIn,
    ModelMissing,
    Hidden,
}

impl UnavailableReason {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unassigned => "unassigned",
            Self::ProviderMissing => "provider-missing",
            Self::NotSignedIn => "not-signed-in",
            Self::ModelMissing => "model-missing",
            Self::Hidden => "hidden",
        }
    }
}

/// `AgentSliderSelection`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSliderSelection {
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
}

/// The slider data rules the view depends on.
pub trait AgentSliderRules {
    /// `resolveAgentSliderStop`: `Ok(())` when the stop can run, else the first reason.
    fn resolve_stop(&self, stop: &AgentSliderStop, inventory: &AgentSliderInventory) -> Result<(), UnavailableReason>;
    /// `activeStopIndex`: the first stop naming this provider, model and level; `None` is Custom.
    fn active_stop_index(&self, slider: &AgentSliderSettings, selection: &AgentSliderSelection) -> Option<usize>;
}

/// The rules of `renderer/shared/agent-slider.ts`.
#[derive(Debug, Clone, Copy, Default)]
pub struct StandardRules;

impl AgentSliderRules for StandardRules {
    fn resolve_stop(&self, stop: &AgentSliderStop, inventory: &AgentSliderInventory) -> Result<(), UnavailableReason> {
        let (Some(provider_id), Some(model)) =
            (stop.provider_id.as_deref().filter(|s| !s.is_empty()), stop.model.as_deref().filter(|s| !s.is_empty()))
        else {
            return Err(UnavailableReason::Unassigned);
        };
        let provider =
            inventory.providers.iter().find(|p| p.id == provider_id).ok_or(UnavailableReason::ProviderMissing)?;
        if provider.needs_key == Some(true) && provider.has_key != Some(true) {
            return Err(UnavailableReason::NotSignedIn);
        }
        if !provider.models.iter().any(|m| m == model) {
            return Err(UnavailableReason::ModelMissing);
        }
        if is_model_hidden(inventory.hidden_models_by_provider.as_ref(), provider_id, model) {
            return Err(UnavailableReason::Hidden);
        }
        Ok(())
    }

    fn active_stop_index(&self, slider: &AgentSliderSettings, selection: &AgentSliderSelection) -> Option<usize> {
        slider.stops.iter().position(|stop| {
            stop.provider_id.as_deref() == Some(selection.provider_id.as_str())
                && stop.model.as_deref() == Some(selection.model.as_str())
                && stop.thinking_level == selection.thinking_level
        })
    }
}

/// `AgentSliderStopView`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSliderStopView {
    pub id: String,
    pub label: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
    /// The model's display name; absent for a "Choose a model" stop.
    pub model_label: Option<String>,
    /// The effort in words ("High").
    pub effort_label: Option<String>,
    pub available: bool,
    pub reason: Option<UnavailableReason>,
    /// Why the stop can't run, in words ("Sign in to Anthropic").
    pub reason_text: Option<String>,
}

/// `AgentSliderLabels`.
pub trait AgentSliderLabels {
    /// A connected provider's name, if it is still listed.
    fn provider_label(&self, provider_id: &str) -> Option<String>;
    /// A model's display name, if the catalog knows it.
    fn model_label(&self, provider_id: &str, model: &str) -> Option<String>;
}

/// `NO_LABELS`.
pub struct NoLabels;

impl AgentSliderLabels for NoLabels {
    fn provider_label(&self, _: &str) -> Option<String> {
        None
    }

    fn model_label(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}

/// `unavailableStopText`.
pub fn unavailable_stop_text(
    reason: UnavailableReason,
    provider_id: Option<&str>,
    provider_label: Option<&str>,
) -> String {
    let name = provider_label.or(provider_id);
    match reason {
        UnavailableReason::Unassigned => "Choose a model".to_owned(),
        UnavailableReason::NotSignedIn => format!("Sign in to {}", name.unwrap_or("the provider")),
        UnavailableReason::ProviderMissing => format!("{} was removed", name.unwrap_or("The provider")),
        UnavailableReason::ModelMissing => "Model not found".to_owned(),
        UnavailableReason::Hidden => "Hidden in Settings".to_owned(),
    }
}

/// `effortLabel`: the Bot thinking label (aiden-shared) for a level.
pub fn effort_label(level: Option<&str>) -> Option<&'static str> {
    BotRoutineThinkingLevel::parse(level?).map(BotRoutineThinkingLevel::label)
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|s| !s.is_empty())
}

/// `agentSliderStopViews`.
pub fn agent_slider_stop_views(
    rules: &dyn AgentSliderRules,
    slider: &AgentSliderSettings,
    inventory: &AgentSliderInventory,
    labels: &dyn AgentSliderLabels,
) -> Vec<AgentSliderStopView> {
    slider
        .stops
        .iter()
        .map(|stop| {
            let resolution = rules.resolve_stop(stop, inventory);
            let provider_id = non_empty(&stop.provider_id);
            let model = non_empty(&stop.model);
            let level = non_empty(&stop.thinking_level);
            let model_label = match (provider_id, model) {
                (Some(p), Some(m)) => Some(labels.model_label(p, m).unwrap_or_else(|| parse_model(m).0)),
                _ => None,
            };
            let provider_label = provider_id.and_then(|p| labels.provider_label(p));
            AgentSliderStopView {
                id: stop.id.clone(),
                label: stop.label.clone(),
                provider_id: provider_id.map(str::to_owned),
                model: model.map(str::to_owned),
                thinking_level: level.map(str::to_owned),
                model_label: model_label.filter(|l| !l.is_empty()),
                effort_label: effort_label(level).map(str::to_owned),
                available: resolution.is_ok(),
                reason: resolution.err(),
                reason_text: resolution
                    .err()
                    .map(|reason| unavailable_stop_text(reason, provider_id, provider_label.as_deref())),
            }
        })
        .collect()
}

/// `homeStopIndex`: the home stop, else the middle.
pub fn home_stop_index(slider: &AgentSliderSettings) -> usize {
    slider
        .stops
        .iter()
        .position(|s| s.id == slider.home_stop_id)
        .unwrap_or_else(|| slider.stops.len().saturating_sub(1) / 2)
}

/// `AgentSliderPosition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSliderPosition {
    /// The stop the chat sits on; `None` is Custom.
    pub stop_index: Option<usize>,
    /// Where the thumb rests: the stop, or the home stop in Custom.
    pub thumb_index: usize,
    pub custom: bool,
}

/// `agentSliderPosition`: no matching stop, or no stop that can run, is Custom.
pub fn agent_slider_position(
    rules: &dyn AgentSliderRules,
    slider: &AgentSliderSettings,
    views: &[AgentSliderStopView],
    selection: &AgentSliderSelection,
) -> AgentSliderPosition {
    let home = home_stop_index(slider);
    match rules.active_stop_index(slider, selection) {
        Some(index) if views.iter().any(|v| v.available) => {
            AgentSliderPosition { stop_index: Some(index), thumb_index: index, custom: false }
        }
        _ => AgentSliderPosition { stop_index: None, thumb_index: home, custom: true },
    }
}

fn next_available(views: &[AgentSliderStopView], from: isize, direction: isize) -> Option<usize> {
    let mut index = from + direction;
    while index >= 0 && (index as usize) < views.len() {
        if views[index as usize].available {
            return Some(index as usize);
        }
        index += direction;
    }
    None
}

/// `stepAgentSliderStop` (`direction` is -1 or 1): skipping stops that can't run; Custom
/// starts from the home stop and lands on a runnable home stop when nothing is that way.
pub fn step_agent_slider_stop(
    views: &[AgentSliderStopView],
    position: &AgentSliderPosition,
    direction: isize,
) -> Option<usize> {
    if let Some(target) = next_available(views, position.thumb_index as isize, direction) {
        return Some(target);
    }
    if position.custom && views.get(position.thumb_index).is_some_and(|v| v.available) {
        return Some(position.thumb_index);
    }
    None
}

/// `edgeAgentSliderStop`: the first (`first`) or last runnable stop.
pub fn edge_agent_slider_stop(views: &[AgentSliderStopView], first: bool) -> Option<usize> {
    if first { next_available(views, -1, 1) } else { next_available(views, views.len() as isize, -1) }
}

/// `agentSliderValueText`: what a screen reader hears for the thumb.
pub fn agent_slider_value_text(
    views: &[AgentSliderStopView],
    position: &AgentSliderPosition,
    custom_model_label: &str,
) -> String {
    let Some(view) = position.stop_index.and_then(|i| views.get(i)).filter(|_| !position.custom) else {
        return format!("Custom: {custom_model_label}");
    };
    [
        Some(view.label.as_str()),
        Some(view.model_label.as_deref().unwrap_or("No model chosen")),
        view.effort_label.as_deref(),
        if view.available { None } else { view.reason_text.as_deref() },
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(", ")
}

/// `AgentSliderComposerState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderComposerState {
    pub views: Vec<AgentSliderStopView>,
    pub position: AgentSliderPosition,
}

/// `agentSliderComposerState`: absent until a slider is saved.
pub fn agent_slider_composer_state(
    rules: &dyn AgentSliderRules,
    slider: Option<&AgentSliderSettings>,
    inventory: &AgentSliderInventory,
    selection: &AgentSliderSelection,
) -> Option<AgentSliderComposerState> {
    let slider = slider?;
    let views = agent_slider_stop_views(rules, slider, inventory, &NoLabels);
    let position = agent_slider_position(rules, slider, &views, selection);
    Some(AgentSliderComposerState { views, position })
}

/// `agentSliderStopSetsEffort`: the chat's stop sets the effort, so the effort control hides.
pub fn agent_slider_stop_sets_effort(state: Option<&AgentSliderComposerState>) -> bool {
    let Some(state) = state.filter(|s| !s.position.custom) else { return false };
    state.position.stop_index.and_then(|i| state.views.get(i)).is_some_and(|v| v.thinking_level.is_some())
}

/// `agentSliderStepTarget`: the stop a step shortcut moves to, if it goes somewhere runnable.
pub fn agent_slider_step_target(
    state: Option<&AgentSliderComposerState>,
    direction: isize,
) -> Option<&AgentSliderStopView> {
    let state = state?;
    let index = step_agent_slider_stop(&state.views, &state.position, direction)?;
    if Some(index) == state.position.stop_index {
        return None;
    }
    state.views.get(index).filter(|v| v.available && v.provider_id.is_some() && v.model.is_some())
}
