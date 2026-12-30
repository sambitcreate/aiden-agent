//! Settings → Agent Slider (renderer/components/settings/agent-slider-settings.tsx): the editor
//! for the composer's slider. A live preview on top (the real slider, which moves no chat), then
//! one row per stop: its name, model, effort and whether it is home, with keyboard moves and
//! Remove. Add stop and the two templates sit under the rows. Every change saves to `config.json`
//! as it is made, and its toast offers Undo.
//!
//! Saves run in order through [`SliderSettingsHost::begin_agent_slider_save`]. The page shows each
//! edit at once (`shown`) and settles on the host's copy; only the newest write reports a failure
//! or clears what is shown, so an older write that fails while a newer one waits never repaints
//! over it.

use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use aiden_composer_core::agent_slider as core;
use aiden_composer_core::agent_slider_editor as editor;
use aiden_provider_prefs::agent_slider_view::{
    AgentSliderInventory, AgentSliderPosition, AgentSliderSelection, AgentSliderSettings, AgentSliderStop,
    AgentSliderStopView, InventoryProvider, StandardRules, UnavailableReason, agent_slider_position,
    agent_slider_stop_views, effort_label, home_stop_index,
};
use aiden_provider_prefs::composer_thinking_levels::{ComposerThinkingLevels, composer_thinking_levels};
use aiden_provider_prefs::model_picker_data::{ModelEntry, encode_selection};
use aiden_provider_prefs::model_selection::{ModelSelection as PrefsSelection, resolve_visible_model_selection};
use aiden_shared::js::trim;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog, dialog_footer};
use aiden_ui::components::settings::{Chrome, FieldSetHead, field_set_with};
use aiden_ui::pal::Tone;
use aiden_ui::{FocusExt, Pal};
use rune::{Align, El, LiveRegion, Side, TextEdit, Tx, col, el, icon, row, text, text_input};

use crate::Look;
use crate::host::{ModelSelection, ModelsHost};
use crate::list::{ListProps, MarkInk, ModelListUi, filter_key, model_entries, model_list, row_key};
use crate::slider::{AgentSliderProps, agent_slider};

/// Typing pauses this long before a valid name is saved.
pub const LABEL_SAVE_DELAY_MS: i64 = 500;
/// `SAVE_ERROR_MESSAGE`.
pub const SAVE_ERROR_MESSAGE: &str = "Aiden couldn’t save the Agent Slider.";
/// `STALE_UNDO_MESSAGE`.
pub const STALE_UNDO_MESSAGE: &str = "Can’t undo — the slider changed since";
/// `UNREADABLE_MESSAGE`.
pub const UNREADABLE_MESSAGE: &str = "Your config.json Agent Slider can’t be read, so the composer shows the model list only. Fix it by hand, or replace it with a new slider.";
/// The page's root key.
pub const PAGE_KEY: &str = "agent-slider-settings";
/// Add stop.
pub const ADD_KEY: &str = "agent-slider-add-stop";
/// Templates.
pub const TEMPLATES_KEY: &str = "agent-slider-templates";
/// The model chooser's list.
pub const CHOOSER_LIST_KEY: &str = "agent-slider-chooser-list";
/// The unreadable slider's Replace confirmation.
pub const REPLACE_DIALOG_KEY: &str = "agent-slider-replace-dialog";
/// The live region that says where a moved stop went.
pub const ANNOUNCEMENT_KEY: &str = "agent-slider-announcement";

/// A stop's name field.
pub fn name_key(stop_id: &str) -> String {
    format!("agent-slider-name-{stop_id}")
}
/// A stop's home radio.
pub fn home_key(stop_id: &str) -> String {
    format!("agent-slider-home-{stop_id}")
}
/// A stop's move button (`up` or `down`).
pub fn move_key(direction: &str, stop_id: &str) -> String {
    format!("agent-slider-move-{direction}-{stop_id}")
}
/// A stop's Remove button.
pub fn remove_key(stop_id: &str) -> String {
    format!("agent-slider-remove-{stop_id}")
}
/// A stop's model chooser trigger.
pub fn model_key(stop_id: &str) -> String {
    format!("agent-slider-model-{stop_id}")
}
/// A stop's effort select.
pub fn effort_key(stop_id: &str) -> String {
    format!("agent-slider-effort-{stop_id}")
}
/// One effort option.
pub fn effort_option_key(stop_id: &str, level: &str) -> String {
    format!("agent-slider-effort-{stop_id}-{level}")
}

/// What a finished write does.
#[derive(Debug, Clone)]
enum WriteKind {
    /// An action: its toast offers Undo back to `before`.
    Action { generation: u64, text: Option<String>, before: AgentSliderSettings },
    /// Undo, or a name saved on the way out: only a failure is said.
    Quiet,
}

#[derive(Debug, Clone)]
struct Write {
    id: u64,
    slider: AgentSliderSettings,
    kind: WriteKind,
}

/// The Undo the action toast offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoOffer {
    pub generation: u64,
    pub before: AgentSliderSettings,
    pub after: AgentSliderSettings,
}

/// A save the host answers later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SliderSave {
    /// Saved (or refused) now.
    Done(Result<(), String>),
    /// The host calls [`finish_agent_slider_save`] when it lands.
    Pending,
}

/// The page's state, kept in the host.
#[derive(Debug, Clone, Default)]
pub struct SliderSettingsUi {
    /// Names as typed, kept until the field loses focus.
    pub drafts: BTreeMap<String, TextEdit>,
    pending_label: Option<(String, String)>,
    /// When the waiting name saves.
    pub label_due_ms: Option<i64>,
    /// Bumped by every action and Undo; an older action's Undo is stale.
    pub generation: u64,
    /// The action toast's Undo.
    pub undo: Option<UndoOffer>,
    /// The slider shown while a write is on its way.
    shown: Option<AgentSliderSettings>,
    queue: VecDeque<Write>,
    in_flight: Option<Write>,
    latest_write: u64,
    write_seq: u64,
    /// The polite live region's text.
    pub announcement: String,
    /// The stop whose model chooser is open.
    pub chooser: Option<String>,
    pub chooser_list: ModelListUi,
    /// The stop whose effort select is open.
    pub effort_open: Option<String>,
    pub templates_open: bool,
    /// The previewed stop and the home it was picked under (the preview rests on home whenever
    /// home changes).
    preview: Option<(String, String)>,
    /// The preview track's measured width.
    pub track_w: f32,
    pub drag: Option<usize>,
    pub replace_confirming: bool,
    /// The stop whose name field has focus (`Input`'s `focus:bg-control`).
    pub focused_name: Option<String>,
    pub busy: bool,
    /// The page is mounted (a name waiting when it goes is saved quietly).
    pub mounted: bool,
}

/// What Settings → Agent Slider needs beyond [`ModelsHost`].
pub trait SliderSettingsHost: ModelsHost {
    fn slider_settings_ui(&self) -> &SliderSettingsUi;
    fn slider_settings_ui_mut(&mut self) -> &mut SliderSettingsUi;
    /// `agentSliderUnreadable`: `config.json` holds a slider that can't be read.
    fn agent_slider_unreadable(&self) -> bool {
        false
    }
    /// `readModelSelection`: the model new chats start on.
    fn new_chat_selection(&self) -> Option<ModelSelection> {
        None
    }
    /// `settings:setAgentSlider` for the editor's writes, which may answer later.
    fn begin_agent_slider_save(&mut self, next: AgentSliderSettings) -> SliderSave {
        SliderSave::Done(self.save_agent_slider(next))
    }
    /// `settings:setAgentSlider` over a slider that can't be read.
    fn replace_agent_slider(&mut self, next: AgentSliderSettings) -> Result<(), String> {
        self.save_agent_slider(next)
    }
    /// A new stop id.
    fn new_stop_id(&mut self) -> String {
        core::random_stop_id()
    }
    /// The action toast (`id: "agent-slider-action"`): it replaces the one before; `undo`
    /// offers Undo, which calls [`undo_from_toast`].
    fn slider_action_toast(&mut self, text: &str, _undo: bool) {
        self.toast(text, None);
    }
    /// `toast.dismiss("agent-slider-action")`.
    fn dismiss_slider_action_toast(&mut self) {}
    /// The page is showing (Settings is open on Agent Slider).
    fn slider_settings_shown(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------------------------

fn to_core(s: &AgentSliderSettings) -> core::AgentSliderSettings {
    core::AgentSliderSettings {
        stops: s
            .stops
            .iter()
            .map(|stop| core::AgentSliderStop {
                id: stop.id.clone(),
                label: stop.label.clone(),
                provider_id: stop.provider_id.clone(),
                model: stop.model.clone(),
                thinking_level: stop.thinking_level.clone(),
            })
            .collect(),
        home_stop_id: s.home_stop_id.clone(),
    }
}

pub(crate) fn from_core(s: &core::AgentSliderSettings) -> AgentSliderSettings {
    AgentSliderSettings {
        stops: s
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
        home_stop_id: s.home_stop_id.clone(),
    }
}

/// The slider the page shows: the write on its way, else the host's.
pub fn current<H: SliderSettingsHost>(host: &H) -> Option<AgentSliderSettings> {
    host.slider_settings_ui().shown.clone().or_else(|| host.agent_slider().cloned())
}

fn levels_for<H: ModelsHost>(host: &H, entry: Option<&ModelEntry>) -> ComposerThinkingLevels {
    let Some(entry) = entry else { return ComposerThinkingLevels::default() };
    let provider = host.model_providers().iter().find(|p| p.id == entry.provider_id);
    composer_thinking_levels(provider, &entry.model, entry.info.as_ref().and_then(|i| i.reasoning))
}

fn entry_for(all: &[ModelEntry], stop: &AgentSliderStop) -> Option<ModelEntry> {
    let (Some(p), Some(m)) = (stop.provider_id.as_deref(), stop.model.as_deref()) else { return None };
    let value = encode_selection(p, m);
    all.iter().find(|e| e.value == value).cloned()
}

/// `newChatEntry`: the model new chats start on, if it is still listed and visible, with its level.
fn new_chat_entry<H: SliderSettingsHost>(host: &H, entries: &[ModelEntry]) -> Option<(ModelEntry, Option<String>)> {
    let stored = host.new_chat_selection()?;
    let stored =
        PrefsSelection { provider_id: stored.provider_id, model: stored.model, thinking_level: stored.thinking_level };
    let selection = resolve_visible_model_selection(&stored, Some(host.model_providers()), host.hidden_models())?;
    let value = encode_selection(&selection.provider_id, &selection.model);
    let entry = entries.iter().find(|e| e.value == value)?.clone();
    Some((entry, selection.thinking_level))
}

/// `newChatSeed`: the new-chat model (else the first listed) and its effort levels.
fn new_chat_seed<H: SliderSettingsHost>(
    host: &H,
    entries: &[ModelEntry],
) -> Option<(String, String, Option<String>, Vec<&'static str>)> {
    let new_chat = new_chat_entry(host, entries);
    let entry = new_chat.as_ref().map(|(e, _)| e.clone()).or_else(|| entries.first().cloned())?;
    let levels = levels_for(host, Some(&entry)).levels;
    let level = new_chat.and_then(|(_, l)| l).filter(|l| levels.contains(&l.as_str()));
    Some((entry.provider_id, entry.model, level, levels))
}

struct ViewLabels<'a> {
    providers: &'a [aiden_provider_prefs::types::Provider],
    entries: &'a [ModelEntry],
}

impl aiden_provider_prefs::agent_slider_view::AgentSliderLabels for ViewLabels<'_> {
    fn provider_label(&self, provider_id: &str) -> Option<String> {
        self.providers.iter().find(|p| p.id == provider_id).map(|p| p.label.clone())
    }
    fn model_label(&self, provider_id: &str, model: &str) -> Option<String> {
        let value = encode_selection(provider_id, model);
        self.entries.iter().find(|e| e.value == value).map(|e| e.label.clone())
    }
}

fn stop_views<H: ModelsHost>(host: &H, slider: &AgentSliderSettings, all: &[ModelEntry]) -> Vec<AgentSliderStopView> {
    let providers = host.model_providers();
    let inventory = AgentSliderInventory {
        providers: providers
            .iter()
            .map(|p| InventoryProvider {
                id: p.id.clone(),
                models: p.models.clone(),
                needs_key: Some(p.needs_key),
                has_key: Some(p.has_key),
            })
            .collect(),
        hidden_models_by_provider: host.hidden_models().cloned(),
    };
    agent_slider_stop_views(&StandardRules, slider, &inventory, &ViewLabels { providers, entries: all })
}

/// The previewed stop: the one last picked under the current home, else home.
fn preview_stop_id<H: SliderSettingsHost>(host: &H, slider: &AgentSliderSettings) -> String {
    match &host.slider_settings_ui().preview {
        Some((home, stop)) if *home == slider.home_stop_id => stop.clone(),
        _ => slider.home_stop_id.clone(),
    }
}

fn preview_position<H: SliderSettingsHost>(
    host: &H,
    slider: &AgentSliderSettings,
    views: &[AgentSliderStopView],
) -> AgentSliderPosition {
    let id = preview_stop_id(host, slider);
    let stop = slider.stops.iter().find(|s| s.id == id);
    let selection = AgentSliderSelection {
        provider_id: stop.and_then(|s| s.provider_id.clone()).unwrap_or_default(),
        model: stop.and_then(|s| s.model.clone()).unwrap_or_default(),
        thinking_level: stop.and_then(|s| s.thinking_level.clone()),
    };
    agent_slider_position(&StandardRules, slider, views, &selection)
}

// ---------------------------------------------------------------------------------------------
// Saving, in order, with Undo
// ---------------------------------------------------------------------------------------------

fn write<H: SliderSettingsHost>(host: &mut H, next: AgentSliderSettings, kind: WriteKind) {
    let ui = host.slider_settings_ui_mut();
    ui.shown = Some(next.clone());
    ui.write_seq += 1;
    let id = ui.write_seq;
    ui.latest_write = id;
    ui.queue.push_back(Write { id, slider: next, kind });
    pump(host);
}

fn pump<H: SliderSettingsHost>(host: &mut H) {
    loop {
        let ui = host.slider_settings_ui_mut();
        if ui.in_flight.is_some() {
            return;
        }
        let Some(next) = ui.queue.pop_front() else { return };
        let slider = next.slider.clone();
        ui.in_flight = Some(next);
        match host.begin_agent_slider_save(slider) {
            SliderSave::Done(result) => settle(host, result),
            SliderSave::Pending => return,
        }
    }
}

/// A held save landed (`SliderSave::Pending`): settle it and start the next.
pub fn finish_agent_slider_save<H: SliderSettingsHost>(host: &mut H, result: Result<(), String>) {
    settle(host, result);
    pump(host);
}

fn settle<H: SliderSettingsHost>(host: &mut H, result: Result<(), String>) {
    let ui = host.slider_settings_ui_mut();
    let Some(done) = ui.in_flight.take() else { return };
    let latest = done.id == ui.latest_write;
    if latest {
        // Settle on main's copy (kept, or what it kept instead of a refused write).
        ui.shown = None;
    }
    match (result, done.kind) {
        (Err(_), _) if latest => host.toast_error(SAVE_ERROR_MESSAGE, None),
        (_, WriteKind::Action { generation, text: Some(text), before }) => {
            let ui = host.slider_settings_ui();
            if generation == ui.generation && host.slider_settings_shown() {
                host.slider_settings_ui_mut().undo = Some(UndoOffer { generation, before, after: done.slider });
                host.slider_action_toast(&text, true);
            }
        }
        _ => {}
    }
}

/// Save one action on the latest slider; its toast offers Undo back to before it.
fn commit<H: SliderSettingsHost>(
    host: &mut H,
    compute: impl FnOnce(&mut H, &AgentSliderSettings) -> AgentSliderSettings,
    message: impl FnOnce(&AgentSliderSettings) -> Option<String>,
) {
    let Some(before) = current(host) else { return };
    let next = compute(host, &before);
    if next == before {
        return;
    }
    let ui = host.slider_settings_ui_mut();
    ui.generation += 1;
    let generation = ui.generation;
    let text = message(&next);
    write(host, next, WriteKind::Action { generation, text, before });
}

/// The toast's Undo: back to the slider before the action, unless it changed since.
pub fn undo_from_toast<H: SliderSettingsHost>(host: &mut H) {
    let Some(offer) = host.slider_settings_ui().undo.clone() else { return };
    if offer.generation != host.slider_settings_ui().generation {
        return;
    }
    let ui = host.slider_settings_ui_mut();
    ui.undo = None;
    ui.label_due_ms = None;
    ui.pending_label = None;
    ui.generation += 1;
    ui.drafts.clear();
    if current(host).as_ref() != Some(&offer.after) {
        host.slider_action_toast(STALE_UNDO_MESSAGE, false);
        return;
    }
    write(host, offer.before, WriteKind::Quiet);
}

fn flush_label<H: SliderSettingsHost>(host: &mut H) {
    let ui = host.slider_settings_ui_mut();
    ui.label_due_ms = None;
    let Some((stop_id, value)) = ui.pending_label.take() else { return };
    commit(
        host,
        |_, latest| from_core(&editor::rename_agent_slider_stop(&to_core(latest), &stop_id, &value)),
        |_| Some(format!("Renamed the stop to “{}”", trim(&value))),
    );
}

/// A structural action saves any name still waiting first, so both land.
fn act<H: SliderSettingsHost>(
    host: &mut H,
    compute: impl FnOnce(&mut H, &AgentSliderSettings) -> AgentSliderSettings,
    message: impl FnOnce(&AgentSliderSettings) -> Option<String>,
) {
    flush_label(host);
    commit(host, compute, message);
}

/// Saves a name whose pause is over, and a waiting name once the page is gone (quietly);
/// returns whether anything changed. Call it from the host's poll.
pub fn tick<H: SliderSettingsHost>(host: &mut H, tx: &mut Tx) -> bool {
    let shown = host.slider_settings_shown();
    if !shown {
        return leave(host);
    }
    host.slider_settings_ui_mut().mounted = true;
    let Some(due) = host.slider_settings_ui().label_due_ms else { return false };
    let now = host.now_ms();
    if now < due {
        tx.wake_after(std::time::Duration::from_millis(u64::try_from(due - now).unwrap_or(1).max(1)));
        return false;
    }
    flush_label(host);
    true
}

/// The page went away: a name still waiting for its pause is saved quietly, and the action
/// toast goes.
pub fn leave<H: SliderSettingsHost>(host: &mut H) -> bool {
    let ui = host.slider_settings_ui_mut();
    if !ui.mounted {
        return false;
    }
    ui.mounted = false;
    ui.label_due_ms = None;
    ui.chooser = None;
    ui.effort_open = None;
    ui.templates_open = false;
    ui.drafts.clear();
    ui.undo = None;
    let pending = ui.pending_label.take();
    if let (Some((stop_id, value)), Some(latest)) = (pending, current(host)) {
        let next = from_core(&editor::rename_agent_slider_stop(&to_core(&latest), &stop_id, &value));
        if next != latest {
            write(host, next, WriteKind::Quiet);
        }
    }
    host.dismiss_slider_action_toast();
    true
}

// ---------------------------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------------------------

fn label_of(slider: &AgentSliderSettings, stop_id: &str) -> String {
    slider.stops.iter().find(|s| s.id == stop_id).map(|s| s.label.clone()).unwrap_or_default()
}

/// The name field changed.
pub fn change_label<H: SliderSettingsHost>(host: &mut H, stop_id: &str) {
    let value = host.slider_settings_ui().drafts.get(stop_id).map(|e| e.text.clone()).unwrap_or_default();
    if host.slider_settings_ui().pending_label.as_ref().is_some_and(|(id, _)| id != stop_id) {
        flush_label(host);
    }
    let now = host.now_ms();
    let ui = host.slider_settings_ui_mut();
    ui.label_due_ms = None;
    if editor::agent_slider_label_error(&value).is_some() {
        ui.pending_label = None;
        return;
    }
    ui.pending_label = Some((stop_id.to_owned(), value));
    ui.label_due_ms = Some(now + LABEL_SAVE_DELAY_MS);
}

/// The name field lost focus: a waiting name saves now, and a valid draft goes.
pub fn blur_label<H: SliderSettingsHost>(host: &mut H, stop_id: &str) {
    flush_label(host);
    let ui = host.slider_settings_ui_mut();
    if ui.drafts.get(stop_id).is_some_and(|d| editor::agent_slider_label_error(&d.text).is_none()) {
        ui.drafts.remove(stop_id);
    }
}

/// Move a stop one place left (`-1`) or right (`1`).
pub fn move_stop<H: SliderSettingsHost>(host: &mut H, stop_id: &str, direction: i8, tx: &mut Tx) {
    let Some(slider) = current(host) else { return };
    let Some(index) = slider.stops.iter().position(|s| s.id == stop_id) else { return };
    let to = index as isize + isize::from(direction);
    if to < 0 || to >= slider.stops.len() as isize {
        return;
    }
    let name = label_of(&slider, stop_id);
    let word = if direction < 0 { "up" } else { "down" };
    let id = stop_id.to_owned();
    act(
        host,
        |_, latest| from_core(&editor::move_agent_slider_stop(&to_core(latest), &id, direction)),
        |_| Some(format!("Moved {name} {word}")),
    );
    let message = format!("Moved {} to position {} of {}", label_of(&slider, stop_id), to + 1, slider.stops.len());
    host.slider_settings_ui_mut().announcement = message.clone();
    tx.announce(message, LiveRegion::Polite);
    tx.focus(move_key(word, stop_id), tx.focus_visible());
}

/// Remove a stop (not below 3).
pub fn remove_stop<H: SliderSettingsHost>(host: &mut H, stop_id: &str, tx: &mut Tx) {
    let Some(slider) = current(host) else { return };
    if slider.stops.len() <= core::AGENT_SLIDER_MIN_STOPS {
        return;
    }
    let name = label_of(&slider, stop_id);
    host.slider_settings_ui_mut().drafts.remove(stop_id);
    let id = stop_id.to_owned();
    act(
        host,
        |_, latest| from_core(&editor::remove_agent_slider_stop(&to_core(latest), &id)),
        |_| Some(format!("Removed {name}")),
    );
    tx.focus(ADD_KEY, tx.focus_visible());
}

/// Add stop: a "Choose a model" stop at the end, its name field focused.
pub fn add_stop<H: SliderSettingsHost>(host: &mut H, tx: &mut Tx) {
    let Some(slider) = current(host) else { return };
    if slider.stops.len() >= core::AGENT_SLIDER_MAX_STOPS {
        return;
    }
    let mut added = None;
    act(
        host,
        |h, latest| match editor::add_agent_slider_stop(&to_core(latest), || h.new_stop_id()) {
            Ok(next) => {
                let next = from_core(&next);
                added = next.stops.last().map(|s| s.id.clone());
                next
            }
            Err(_) => latest.clone(),
        },
        |next| Some(format!("Added {}", next.stops.last().map_or("a stop", |s| s.label.as_str()))),
    );
    if let Some(id) = added {
        tx.focus(name_key(&id), tx.focus_visible());
        tx.select_all_text(name_key(&id));
    }
}

/// Make a stop home.
pub fn set_home<H: SliderSettingsHost>(host: &mut H, stop_id: &str) {
    let Some(slider) = current(host) else { return };
    if !slider.stops.iter().any(|s| s.id == stop_id) {
        return;
    }
    let name = label_of(&slider, stop_id);
    let id = stop_id.to_owned();
    act(
        host,
        |_, latest| from_core(&editor::set_agent_slider_home(&to_core(latest), &id)),
        |_| Some(format!("{name} is now the home stop")),
    );
}

/// Put a model on a stop.
pub fn assign<H: SliderSettingsHost>(host: &mut H, stop_id: &str, entry: &ModelEntry) {
    host.slider_settings_ui_mut().chooser = None;
    let Some(slider) = current(host) else { return };
    let name = label_of(&slider, stop_id);
    let levels = levels_for(host, Some(entry));
    let id = stop_id.to_owned();
    let label = entry.label.clone();
    act(
        host,
        |_, latest| {
            let choice = editor::AgentSliderChoice {
                provider_id: &entry.provider_id,
                model: &entry.model,
                levels: &levels.levels,
                default_level: levels.default_level,
            };
            from_core(&editor::assign_agent_slider_stop(&to_core(latest), &id, &choice))
        },
        |_| Some(format!("{name} now uses {label}")),
    );
}

/// Set a stop's effort.
pub fn set_effort<H: SliderSettingsHost>(host: &mut H, stop_id: &str, level: &str) {
    host.slider_settings_ui_mut().effort_open = None;
    let Some(slider) = current(host) else { return };
    let name = label_of(&slider, stop_id);
    act(
        host,
        |_, latest| from_core(&editor::set_agent_slider_stop_effort(&to_core(latest), stop_id, level)),
        |_| Some(format!("{name} now runs at {} effort", effort_label(Some(level)).unwrap_or(level))),
    );
}

/// The model the Effort ladder is built on: home's, the new-chat model's, then each stop's,
/// whichever first has three or more levels.
fn ladder_model<H: SliderSettingsHost>(
    host: &H,
    slider: &AgentSliderSettings,
) -> Option<(String, String, Vec<&'static str>)> {
    let (all, visible) = model_entries(host);
    let home = slider.stops.iter().find(|s| s.id == slider.home_stop_id).and_then(|s| entry_for(&all, s));
    let new_chat = new_chat_entry(host, &visible).map(|(e, _)| e);
    let candidates = [home, new_chat].into_iter().chain(slider.stops.iter().map(|s| entry_for(&all, s))).flatten();
    for entry in candidates {
        let levels = levels_for(host, Some(&entry)).levels;
        if levels.len() >= core::AGENT_SLIDER_MIN_STOPS {
            return Some((entry.provider_id, entry.model, levels));
        }
    }
    None
}

/// The Effort ladder template.
pub fn apply_effort_ladder<H: SliderSettingsHost>(host: &mut H) {
    host.slider_settings_ui_mut().templates_open = false;
    let Some(slider) = current(host) else { return };
    let Some((provider_id, model, levels)) = ladder_model(host, &slider) else { return };
    host.slider_settings_ui_mut().drafts.clear();
    act(
        host,
        |h, latest| {
            let ladder = editor::AgentSliderLadderModel { provider_id: &provider_id, model: &model, levels: &levels };
            match editor::effort_ladder_template(&ladder, || h.new_stop_id()) {
                Some(Ok(next)) => from_core(&next),
                _ => latest.clone(),
            }
        },
        |_| Some("Applied the Effort ladder".to_owned()),
    );
}

/// The Local to cloud template.
pub fn apply_local_to_cloud<H: SliderSettingsHost>(host: &mut H) {
    host.slider_settings_ui_mut().templates_open = false;
    let (_, visible) = model_entries(host);
    let with_default = |h: &H, entry: Option<&ModelEntry>, preferred: Option<&str>| {
        let entry = entry?;
        let levels = levels_for(h, Some(entry));
        let level = preferred.filter(|p| levels.levels.contains(p)).or(levels.default_level);
        Some(editor::AgentSliderTemplateModel {
            provider_id: entry.provider_id.clone(),
            model: entry.model.clone(),
            thinking_level: level.filter(|_| !levels.levels.is_empty()).map(str::to_owned),
        })
    };
    let local = visible.iter().find(|e| e.is_local);
    let new_chat = new_chat_entry(host, &visible);
    let cloud = new_chat.as_ref().filter(|(e, _)| !e.is_local);
    let local = with_default(host, local, None);
    let cloud = with_default(host, cloud.map(|(e, _)| e), cloud.and_then(|(_, l)| l.as_deref()));
    host.slider_settings_ui_mut().drafts.clear();
    act(
        host,
        |h, latest| match editor::local_to_cloud_template(local.as_ref(), cloud.as_ref(), || h.new_stop_id()) {
            Ok(next) => from_core(&next),
            Err(_) => latest.clone(),
        },
        |_| Some("Applied Local to cloud".to_owned()),
    );
}

/// Set up the Agent Slider around the new-chat model (no slider saved yet).
pub fn set_up<H: SliderSettingsHost>(host: &mut H) {
    if set_up_reason(host).is_some() || host.slider_settings_ui().busy {
        return;
    }
    let (_, visible) = model_entries(host);
    let Some((provider_id, model, level, levels)) = new_chat_seed(host, &visible) else { return };
    if host.seed_agent_slider(&provider_id, &model, level.as_deref(), &levels).is_err() {
        host.toast_error(SAVE_ERROR_MESSAGE, None);
    }
}

fn set_up_reason<H: SliderSettingsHost>(host: &H) -> Option<&'static str> {
    if host.model_catalog().is_none() {
        Some("Loading your models…")
    } else if model_entries(host).1.is_empty() {
        Some("Connect a provider in Settings → Models & Providers → Providers first.")
    } else {
        None
    }
}

/// Confirm Replace: a new slider over the one that can't be read.
pub fn replace<H: SliderSettingsHost>(host: &mut H) {
    let (_, visible) = model_entries(host);
    let Some((provider_id, model, level, levels)) = new_chat_seed(host, &visible) else { return };
    let selection = core::AgentSliderSeedSelection { provider_id, model, thinking_level: level };
    let seeded = match core::seed_agent_slider(&selection, &levels, || host.new_stop_id()) {
        Ok(seeded) => from_core(&seeded),
        Err(_) => {
            host.toast_error(SAVE_ERROR_MESSAGE, None);
            return;
        }
    };
    host.slider_settings_ui_mut().busy = true;
    let result = host.replace_agent_slider(seeded);
    let ui = host.slider_settings_ui_mut();
    ui.busy = false;
    match result {
        Ok(()) => ui.replace_confirming = false,
        Err(_) => host.toast_error(SAVE_ERROR_MESSAGE, None),
    }
}

fn open_chooser<H: SliderSettingsHost>(host: &mut H, stop_id: &str, tx: &mut Tx) {
    let (all, _) = model_entries(host);
    let selected = current(host)
        .and_then(|s| s.stops.iter().find(|st| st.id == stop_id).and_then(|st| entry_for(&all, st)))
        .map(|e| e.value);
    // `previewValue` starts unset, so cmdk highlights the list's first row (or the stop's model).
    let preview = selected;
    let ui = host.slider_settings_ui_mut();
    ui.chooser = Some(stop_id.to_owned());
    ui.effort_open = None;
    ui.chooser_list.reset("", preview.clone());
    tx.focus(filter_key(CHOOSER_LIST_KEY), true);
    if let Some(value) = preview {
        tx.scroll_into_view(row_key(CHOOSER_LIST_KEY, &value));
    }
}

fn close_chooser<H: SliderSettingsHost>(host: &mut H, tx: &mut Tx) {
    if let Some(id) = host.slider_settings_ui_mut().chooser.take() {
        tx.focus(model_key(&id), false);
    }
}

// ---------------------------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------------------------

/// A small button (`Button size="small"`) of `variant`, `aria-disabled` when `disabled`.
fn small_button<H: 'static>(
    key: String,
    label: &str,
    variant: Variant,
    disabled: bool,
    press: impl Fn(&mut H, &mut Tx) + 'static,
    look: &Look,
) -> El {
    let b = Button::<H>::new(key, label).variant(variant).size(Size::Small).on_press(press).build(&look.p, &look.t);
    if disabled { b.aria_disabled(true).opacity(DISABLED_OPACITY) } else { b }
}

fn icon_button<H: 'static>(
    key: String,
    label: String,
    glyph: &'static rune::Icon,
    disabled: bool,
    press: impl Fn(&mut H, &mut Tx) + 'static,
    look: &Look,
) -> El {
    let b = Button::<H>::new(key, label.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(glyph)
        .icon_only()
        .on_press(press)
        .build(&look.p, &look.t);
    if disabled { b.aria_disabled(true).opacity(DISABLED_OPACITY) } else { b }
}

fn field_set(key: &str, title: &str, action: Option<El>, body: El, look: &Look) -> El {
    field_set_with(
        key,
        title,
        FieldSetHead { hint: None, action },
        None,
        vec![body],
        Chrome::Settings,
        &look.p,
        &look.t,
    )
}

/// The page (`AgentSliderSettings`).
pub fn page<H: SliderSettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let root = col().key(PAGE_KEY).w_full();
    if !host.settings_loaded() {
        return root.child(
            text("Loading the Agent Slider…")
                .role("status")
                .label("Loading the Agent Slider…")
                .font(t.small)
                .color(p.text2),
        );
    }
    if host.agent_slider_unreadable() {
        return root.child(unreadable_view(host, look));
    }
    let Some(slider) = current(host) else { return root.child(absent_view(host, look)) };
    root.child(editor_view(host, &slider, look))
}

fn absent_view<H: SliderSettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let reason = set_up_reason(host);
    let busy = host.slider_settings_ui().busy;
    let mut button = small_button(
        "agent-slider-set-up".to_owned(),
        "Set up the Agent Slider",
        Variant::Accent,
        reason.is_some() || busy,
        |s: &mut H, _| set_up(s),
        look,
    );
    if let Some(r) = reason {
        button = button.description(r);
    }
    let mut body = col()
        .items_start()
        .gap(12.0)
        .padding(16.0)
        .child(
            text("The slider isn’t set up yet. It starts with the model new chats use, and you can change every stop here.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        )
        .child(button);
    if let Some(r) = reason {
        body = body.child(text(r).font(t.small).color(p.text3).wrap());
    }
    field_set("agent-slider-absent", "Agent Slider", None, body, look)
}

fn unreadable_view<H: SliderSettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let warning = p.status(Tone::Warning);
    let callout = col()
        .key("agent-slider-unreadable")
        .role("status")
        .w_full()
        .radius(RADII.card)
        .fill(warning.surface)
        .padding(12.0)
        .child(text(UNREADABLE_MESSAGE).font(t.small).color(warning.ink).wrap());
    let empty = model_entries(host).1.is_empty();
    let button = small_button(
        "agent-slider-replace".to_owned(),
        "Replace",
        Variant::Filled,
        empty,
        move |s: &mut H, _| {
            if !model_entries(s).1.is_empty() {
                s.slider_settings_ui_mut().replace_confirming = true;
            }
        },
        look,
    );
    let body = col().items_start().gap(12.0).padding(16.0).child(callout).child(button);
    let mut out = col().w_full().child(field_set("agent-slider-unreadable-set", "Agent Slider", None, body, look));
    if host.slider_settings_ui().replace_confirming {
        let busy = host.slider_settings_ui().busy;
        let mut state = DialogState::new();
        state.open = true;
        state.busy = busy;
        let footer = dialog_footer(
            DialogActions::<H> {
                key: REPLACE_DIALOG_KEY,
                cancel_label: None,
                confirm_label: Some("Replace"),
                confirm_hidden: false,
                confirm_disabled: false,
                confirm_destructive: true,
                on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| dismiss_replace(s)),
                on_confirm: Box::new(|s: &mut H, _tx: &mut Tx| replace(s)),
            },
            &state,
            p,
            t,
        );
        out = out.child(alert_dialog(
            AlertFrame {
                key: REPLACE_DIALOG_KEY,
                title: "Replace the Agent Slider?",
                description: Some(
                    "Aiden writes a new slider over the one in config.json that can’t be read. Your hand edit is lost.",
                ),
                layer: DialogLayer::Modal,
                viewport: host.viewport(),
            },
            &state,
            None,
            footer,
            |s: &mut H, _tx: &mut Tx| dismiss_replace(s),
            &look.m,
            p,
            t,
        ));
    }
    out
}

fn dismiss_replace<H: SliderSettingsHost>(host: &mut H) {
    let ui = host.slider_settings_ui_mut();
    if !ui.busy {
        ui.replace_confirming = false;
    }
}

/// Before the track is measured: the content column's width less the card's and slider's insets.
const FALLBACK_TRACK_W: f32 = 600.0;

fn editor_view<H: SliderSettingsHost + 'static>(host: &H, slider: &AgentSliderSettings, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.slider_settings_ui();
    let (all, visible) = model_entries(host);
    let views = stop_views(host, slider, &all);
    let position = preview_position(host, slider, &views);
    let shown = if position.custom { None } else { position.stop_index.and_then(|i| views.get(i)) };
    let at_max = slider.stops.len() >= core::AGENT_SLIDER_MAX_STOPS;
    let at_min = slider.stops.len() <= core::AGENT_SLIDER_MIN_STOPS;

    // Preview.
    let stops_by_index: Rc<Vec<String>> = Rc::new(slider.stops.iter().map(|s| s.id.clone()).collect());
    let home = slider.home_stop_id.clone();
    let props = AgentSliderProps {
        views: views.clone(),
        position,
        home_index: home_stop_index(slider),
        custom_detail: "Choose a model for a stop to try it here".to_owned(),
        disabled: false,
        disabled_reason: None,
        drag: ui.drag,
        drag_mut: |s: &mut H| &mut s.slider_settings_ui_mut().drag,
        track_w: if ui.track_w > 0.0 { ui.track_w } else { FALLBACK_TRACK_W },
        on_track_width: Some(|s: &mut H, w: f32| {
            if (s.slider_settings_ui().track_w - w).abs() > 0.01 {
                s.slider_settings_ui_mut().track_w = w;
            }
        }),
        on_select_stop: {
            let ids = stops_by_index.clone();
            let home = home.clone();
            Rc::new(move |s: &mut H, index, _tx: &mut Tx| {
                if let Some(id) = ids.get(index) {
                    s.slider_settings_ui_mut().preview = Some((home.clone(), id.clone()));
                }
            })
        },
        on_unavailable_stop: {
            let ids = stops_by_index.clone();
            Rc::new(move |s: &mut H, index, tx: &mut Tx| {
                if let Some(id) = ids.get(index) {
                    open_chooser(s, id, tx);
                }
            })
        },
        on_type_to_search: Rc::new(|_: &mut H, _: &str, _: &mut Tx| {}),
    };
    let trying = match shown {
        Some(v) => format!(
            "Trying {}: {}. This preview changes no chat.",
            v.label,
            [v.model_label.clone(), v.effort_label.clone()]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        ),
        None => "No stop can run yet. This preview changes no chat.".to_owned(),
    };
    let preview_body = col()
        .w_full()
        .gap(8.0)
        .padding(16.0)
        .child(agent_slider(props, look))
        .child(text(trying).font(t.small).color(p.text3).wrap());
    let ladder_reason = ladder_model(host, slider).is_none().then_some("Needs a model with 3 or more effort levels");
    let preview = field_set(
        "agent-slider-preview",
        "Preview",
        Some(templates_menu(host, ladder_reason, look)),
        preview_body,
        look,
    );

    // Stops.
    let mut list = col().key("agent-slider-stops").role("list").label("Slider stops, left to right").w_full();
    for (index, stop) in slider.stops.iter().enumerate() {
        list = list.child(stop_row(host, slider, stop, index, views.get(index), &all, &visible, at_min, look));
    }
    let group = col().key("agent-slider-home-group").role("radiogroup").label("Home stop").w_full().child(list);
    let add = {
        let mut b = Button::<H>::new(ADD_KEY, "Add stop")
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::PLUS)
            .on_press(|s: &mut H, tx| add_stop(s, tx))
            .build(p, t);
        if at_max {
            b = b.aria_disabled(true).opacity(DISABLED_OPACITY).description(editor::add_stop_limit_reason());
        }
        b
    };
    let mut footer = row().w_full().flex_wrap().items_center().gap(12.0).padding(16.0).child(add);
    if at_max {
        footer = footer.child(text(editor::add_stop_limit_reason()).font(t.small).color(p.text3));
    }
    if at_min {
        footer = footer.child(text(editor::remove_stop_limit_reason()).font(t.small).color(p.text3));
    }
    let stops = field_set("agent-slider-stops-set", "Stops", None, col().w_full().child(group).child(footer), look);
    let announcement = text(ui.announcement.clone())
        .key(ANNOUNCEMENT_KEY)
        .live_region(LiveRegion::Polite)
        .absolute(0.0, 0.0)
        .w(1.0)
        .h(1.0)
        .clip_rounded(0.0);
    col().w_full().child(preview).child(stops).child(announcement)
}

fn templates_menu<H: SliderSettingsHost + 'static>(host: &H, ladder_reason: Option<&'static str>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let open = host.slider_settings_ui().templates_open;
    let trigger = crate::popover::ghost(TEMPLATES_KEY, "Templates", open, p)
        .has_popup(rune::HasPopup::Menu)
        .expanded(open)
        .child(text("Templates").font(t.button).color(p.text))
        .child(icon(&aiden_icons::lucide::CHEVRON_DOWN, 14.0).color(p.text3))
        .on_press(|s: &mut H| {
            let ui = s.slider_settings_ui_mut();
            ui.templates_open = !ui.templates_open;
        });
    if !open {
        return trigger;
    }
    let item = |key: &str, title: &str, detail: &str, disabled: bool, press: fn(&mut H)| {
        let mut r = col()
            .key(key.to_owned())
            .role("menuitem")
            .label(format!("{title} {detail}"))
            .focusable(true)
            .min_h(28.0)
            .px(8.0)
            .py(4.0)
            .radius(RADII.menu)
            .hover_fill(p.fill_accent.rest)
            .focus_fill(p.fill_accent.rest)
            .no_focus_ring()
            .min_w(0.0)
            .child(text(title.to_owned()).font(t.regular).color(p.text))
            .child(text(detail.to_owned()).font(t.small).color(p.text3).wrap());
        r = if disabled { r.aria_disabled(true).opacity(DISABLED_OPACITY) } else { r.on_press(press) };
        r
    };
    let menu = col()
        .key("agent-slider-templates-menu")
        .role("menu")
        .label("Templates")
        .w(288.0)
        .padding(4.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(TEMPLATES_KEY.to_owned(), Side::Bottom, Align::End, 4.0)
        .raise()
        // Radix `DropdownMenu`: the arrows move between the items.
        .focus_group()
        .modal_tx(true, |s: &mut H, tx: &mut Tx| {
            s.slider_settings_ui_mut().templates_open = false;
            tx.focus(TEMPLATES_KEY, tx.focus_visible());
        })
        .child(item(
            "agent-slider-template-ladder",
            "Effort ladder",
            ladder_reason.unwrap_or("One model, one stop per effort level"),
            ladder_reason.is_some(),
            apply_effort_ladder::<H>,
        ))
        .child(item(
            "agent-slider-template-local",
            "Local to cloud",
            "A local model, one you choose, and your cloud model",
            false,
            apply_local_to_cloud::<H>,
        ));
    let mut menu = menu;
    for s in Pal::shadows(p.elevation.popover) {
        menu = menu.box_shadow(s);
    }
    col().child(trigger).child(menu)
}

#[allow(clippy::too_many_arguments, reason = "StopRow's props, one to one")]
fn stop_row<H: SliderSettingsHost + 'static>(
    host: &H,
    slider: &AgentSliderSettings,
    stop: &AgentSliderStop,
    index: usize,
    view: Option<&AgentSliderStopView>,
    all: &[ModelEntry],
    visible: &[ModelEntry],
    at_min: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.slider_settings_ui();
    let id = stop.id.clone();
    let name = stop.label.clone();
    let draft = ui.drafts.get(&id);
    let error = draft.and_then(|d| editor::agent_slider_label_error(&d.text));
    let is_home = stop.id == slider.home_stop_id;
    let count = slider.stops.len();
    let entry = entry_for(all, stop);
    let levels = levels_for(host, entry.as_ref());
    let reason = view
        .filter(|v| !v.available && v.reason != Some(UnavailableReason::Unassigned))
        .and_then(|v| v.reason_text.clone());

    // Home radio.
    let radio_id = id.clone();
    let radio = aiden_ui::components::controls::radio_dot(is_home, p)
        .key(home_key(&id))
        .role("radio")
        .label(format!("Home stop: {name}"))
        .checked(is_home)
        .focusable(true)
        // Radix `RadioGroup`'s roving focus: Tab reaches the home radio only, and the arrows
        // move home to the next or previous stop (looping), focus following.
        .tab_index(if is_home { 0 } else { -1 })
        .focus_default(p)
        .on_key({
            let ids: Vec<String> = slider.stops.iter().map(|s| s.id.clone()).collect();
            move |s: &mut H, ev: &rune::KeyEvent, tx: &mut Tx| {
                let n = ids.len();
                if n == 0 || ev.mods.cmd || ev.mods.alt || ev.mods.ctrl {
                    return false;
                }
                let next = match ev.key {
                    rune::Key::Down | rune::Key::Right => (index + 1) % n,
                    rune::Key::Up | rune::Key::Left => (index + n - 1) % n,
                    _ => return false,
                };
                set_home(s, &ids[next]);
                tx.focus(home_key(&ids[next]), true);
                true
            }
        })
        .on_press(move |s: &mut H| set_home(s, &radio_id));

    // Name.
    let edit_id = id.clone();
    let change_id = id.clone();
    let blur_id = id.clone();
    let base = stop.label.clone();
    let fallback = TextEdit::new(&stop.label);
    let focused = ui.focused_name.as_deref() == Some(id.as_str());
    let mut input = text_input(draft.unwrap_or(&fallback), t.regular)
        .key(name_key(&id))
        .label(format!("Name of stop {}", index + 1))
        .single_line()
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(move |s: &mut H| {
            s.slider_settings_ui_mut().drafts.entry(edit_id.clone()).or_insert_with(|| TextEdit::new(&base))
        })
        .on_input_change(move |s: &mut H, _tx| change_label(s, &change_id))
        .on_focus_change(move |s: &mut H, on: bool, _tx: &mut Tx| {
            if on {
                s.slider_settings_ui_mut().focused_name = Some(blur_id.clone());
            } else {
                if s.slider_settings_ui().focused_name.as_deref() == Some(blur_id.as_str()) {
                    s.slider_settings_ui_mut().focused_name = None;
                }
                blur_label(s, &blur_id);
            }
        });
    if let Some(e) = &error {
        input = input.invalid(true).description(e.clone());
    }
    let fill = if focused {
        p.control
    } else if error.is_some() {
        p.status(Tone::Red).surface
    } else {
        p.input
    };
    let name_field = row()
        .key(format!("{}-shell", name_key(&id)))
        .items_center()
        .w(144.0)
        .min_w(0.0)
        .h(32.0)
        .px(12.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(aiden_ui::components::field::hover_border(p))
        .fill(fill)
        .focus_within_flat()
        .child(input);

    let mut top = row().w_full().flex_wrap().items_center().gap(8.0).child(radio).child(name_field);
    if is_home {
        top = top.child(text("Home").font(t.small).color(p.text3));
    }
    let first = index == 0;
    let last = index + 1 == count;
    let up_id = id.clone();
    let down_id = id.clone();
    let remove_id = id.clone();
    let mut remove = icon_button(
        remove_key(&id),
        format!("Remove {name}"),
        &aiden_icons::lucide::TRASH_2,
        at_min,
        move |s: &mut H, tx| {
            if !at_min {
                remove_stop(s, &remove_id, tx);
            }
        },
        look,
    );
    if at_min {
        remove = remove.description(editor::remove_stop_limit_reason()).help(editor::remove_stop_limit_reason());
    }
    let actions = row()
        .items_center()
        .gap(4.0)
        .child(icon_button(
            move_key("up", &id),
            format!("Move {name} up"),
            &aiden_icons::lucide::ARROW_UP,
            first,
            move |s: &mut H, tx| {
                if !first {
                    move_stop(s, &up_id, -1, tx);
                }
            },
            look,
        ))
        .child(icon_button(
            move_key("down", &id),
            format!("Move {name} down"),
            &aiden_icons::lucide::ARROW_DOWN,
            last,
            move |s: &mut H, tx| {
                if !last {
                    move_stop(s, &down_id, 1, tx);
                }
            },
            look,
        ))
        .child(remove);
    top = top.child(el().grow(1.0)).child(actions);

    let mut item =
        col().key(format!("agent-slider-stop-row-{id}")).role("listitem").w_full().gap(8.0).padding(16.0).child(top);
    if let Some(e) = error {
        item = item.child(text(e).font(t.small).color(p.status(Tone::Red).ink).wrap());
    }

    // Model and effort.
    let model_label = entry.as_ref().map(|e| e.label.clone()).or_else(|| view.and_then(|v| v.model_label.clone()));
    let aria = match &model_label {
        Some(label) => format!("Model for {name}: {label}. Choose a model."),
        None => format!("Choose a model for {name}"),
    };
    let chooser_open = ui.chooser.as_deref() == Some(id.as_str());
    let open_id = id.clone();
    let mut trigger = Button::<H>::new(model_key(&id), aria.clone())
        .variant(Variant::Filled)
        .size(Size::Small)
        .expanded(chooser_open)
        .content({
            let mut c = row().min_w(0.0).items_center().gap(6.0);
            if let Some(e) = &entry {
                let artwork = e.provider_artwork.as_ref().and_then(|a| host.provider_artwork(a));
                c = c.child(crate::list::provider_mark(e, 16.0, t.ui_font_size, MarkInk::tertiary(p), artwork, p));
            }
            c.child(
                text(model_label.clone().unwrap_or_else(|| "Choose a model".to_owned()))
                    .font(t.button)
                    .color(p.text)
                    .truncate()
                    .min_w(0.0),
            )
            .child(icon(&aiden_icons::lucide::CHEVRON_DOWN, 14.0).color(p.text3))
        })
        .on_press(move |s: &mut H, tx| {
            if s.slider_settings_ui().chooser.as_deref() == Some(open_id.as_str()) {
                close_chooser(s, tx);
            } else {
                open_chooser(s, &open_id, tx);
            }
        })
        .build(p, t)
        .has_popup(rune::HasPopup::Dialog)
        .min_w(0.0);
    if let Some(r) = &reason {
        trigger = trigger.description(r.clone());
    }
    let mut controls = row().w_full().flex_wrap().items_center().gap(8.0).pl(24.0).child(trigger);
    if chooser_open {
        controls = controls.child(chooser_popover(host, &id, &name, visible, look));
    }
    if !levels.levels.is_empty() {
        controls = controls.child(effort_select(host, stop, &name, &levels, look));
    }
    item = item.child(controls);
    if let Some(r) = reason {
        item = item.child(
            row()
                .items_center()
                .gap(6.0)
                .pl(24.0)
                .child(icon(&aiden_icons::lucide::TRIANGLE_ALERT, 14.0).color(p.status(Tone::Warning).ink))
                .child(text(r).font(t.small).color(p.status(Tone::Warning).ink)),
        );
    }
    // `after:inset-x-4 after:h-px after:bg-separator`.
    item.child(el().pin(Some(16.0), None, Some(16.0), Some(0.0)).h(1.0).fill(p.separator))
}

fn chooser_list_props<H: SliderSettingsHost + 'static>() -> ListProps<H> {
    ListProps {
        key: CHOOSER_LIST_KEY,
        ui: |h: &H| &h.slider_settings_ui().chooser_list,
        ui_mut: |h: &mut H| &mut h.slider_settings_ui_mut().chooser_list,
        selected: |h: &H| {
            let (all, _) = model_entries(h);
            let id = h.slider_settings_ui().chooser.clone().unwrap_or_default();
            current(h)
                .and_then(|s| s.stops.iter().find(|st| st.id == id).and_then(|st| entry_for(&all, st)))
                .map(|e| e.value)
                .unwrap_or_default()
        },
        choose: |h: &mut H, entry: ModelEntry, tx: &mut Tx| {
            if let Some(id) = h.slider_settings_ui().chooser.clone() {
                assign(h, &id, &entry);
                tx.focus(model_key(&id), tx.focus_visible());
            }
        },
        escape: |h: &mut H, tx: &mut Tx| close_chooser(h, tx),
        label: "Chat model",
        filter_label: "Filter chat models",
        placeholder: "Filter models…",
        label_for: Some(|h: &H| {
            let id = h.slider_settings_ui().chooser.clone().unwrap_or_default();
            format!("Model for {}", current(h).map(|s| label_of(&s, &id)).unwrap_or_default())
        }),
    }
}

fn chooser_popover<H: SliderSettingsHost + 'static>(
    host: &H,
    stop_id: &str,
    name: &str,
    _visible: &[ModelEntry],
    look: &Look,
) -> El {
    let p = &look.p;
    let (vw, _) = host.viewport();
    let panel = model_list(host, chooser_list_props::<H>(), None, p, &look.t);
    let mut content = col()
        .key("agent-slider-chooser")
        .role("dialog")
        .label(format!("Model for {name}"))
        .w(316.0_f32.min(vw - 24.0))
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(model_key(stop_id), Side::Bottom, Align::Start, 6.0)
        .raise()
        .modal_tx(true, |s: &mut H, tx: &mut Tx| close_chooser(s, tx))
        // The corners clip inside the surface: Rune clips an element's own shadow with it.
        .child(col().w_full().clip_rounded(RADII.popover).child(panel));
    for s in Pal::shadows(p.elevation.popover) {
        content = content.box_shadow(s);
    }
    content
}

fn effort_select<H: SliderSettingsHost + 'static>(
    host: &H,
    stop: &AgentSliderStop,
    name: &str,
    levels: &ComposerThinkingLevels,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let value = match stop.thinking_level.as_deref() {
        Some(l) if levels.levels.contains(&l) => Some(l),
        Some(_) => None,
        None => levels.default_level,
    };
    let open = host.slider_settings_ui().effort_open.as_deref() == Some(stop.id.as_str());
    let shown = value.and_then(|v| effort_label(Some(v))).unwrap_or("Choose effort");
    let trigger = aiden_ui::components::field::select_trigger(
        &effort_key(&stop.id),
        &format!("Effort for {name}"),
        shown,
        open,
        (aiden_ui::components::field::SelectSize::Small, false),
        |_: &mut H| {},
        p,
        t,
    )
    .w(144.0)
    // Radix `Select` opens with focus on the chosen option (else the first).
    .on_press({
        let id = stop.id.clone();
        let first = value.or(levels.levels.first().copied()).map(|l| effort_option_key(&stop.id, l));
        move |s: &mut H, tx: &mut Tx| {
            let ui = s.slider_settings_ui_mut();
            let opening = ui.effort_open.as_deref() != Some(id.as_str());
            ui.effort_open = opening.then(|| id.clone());
            if let Some(key) = first.clone().filter(|_| opening) {
                tx.focus(key, tx.focus_visible());
            }
        }
    });
    if !open {
        return trigger;
    }
    let mut list = col()
        .key(format!("{}-options", effort_key(&stop.id)))
        .role("listbox")
        .label(format!("Effort for {name}"))
        .min_w(144.0)
        .padding(4.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(effort_key(&stop.id), Side::Bottom, Align::Start, 4.0)
        .raise()
        // Radix `Select`: the arrows move between the options, and closing returns focus to
        // the trigger.
        .focus_group()
        .modal_tx(true, {
            let id = stop.id.clone();
            move |s: &mut H, tx: &mut Tx| {
                s.slider_settings_ui_mut().effort_open = None;
                tx.focus(effort_key(&id), tx.focus_visible());
            }
        });
    list = Pal::shadows(p.elevation.popover).into_iter().fold(list, El::box_shadow);
    for level in &levels.levels {
        let label = effort_label(Some(level)).unwrap_or(level);
        let selected = value == Some(*level);
        let id = stop.id.clone();
        let lvl = (*level).to_owned();
        list = list.child(
            row()
                .key(effort_option_key(&stop.id, level))
                .role("option")
                .label(label)
                .focus_selected(selected)
                .focusable(true)
                .min_h(28.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(4.0)
                .radius(RADII.menu)
                .hover_fill(p.fill_accent.rest)
                .focus_fill(p.fill_accent.rest)
                .no_focus_ring()
                .child(text(label).font(t.regular).color(p.text).grow(1.0))
                .child(if selected { icon(&aiden_icons::lucide::CHECK, 14.0).color(p.text) } else { el().w(14.0) })
                .on_press(move |s: &mut H, tx: &mut Tx| {
                    s.slider_settings_ui_mut().effort_open = None;
                    // Radix's `onValueChange` runs on a change only.
                    if !selected {
                        set_effort(s, &id, &lvl);
                    }
                    tx.focus(effort_key(&id), tx.focus_visible());
                }),
        );
    }
    col().child(trigger).child(list)
}

impl SliderSettingsUi {
    /// Whether a name is waiting for its pause.
    pub fn label_waiting(&self) -> bool {
        self.pending_label.is_some()
    }
}
