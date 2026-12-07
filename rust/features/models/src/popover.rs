//! `AgentModelPopover` (renderer/components/agent-model-popover.tsx) with its trigger, the
//! Agent Slider view (renderer/components/agent-slider.tsx), the Other models list and the
//! stop-reassignment list, plus the Bot `ModelPicker` (renderer/components/model-picker.tsx),
//! which shows the same list without a slider.

use aiden_keymap::accelerator::{KeyboardPlatform, aria_key_shortcut_for_platform, pretty_accelerator_for_platform};
use aiden_provider_prefs::agent_slider_view::{
    AgentSliderComposerState, AgentSliderInventory, AgentSliderLabels, AgentSliderPosition, AgentSliderSelection,
    AgentSliderSettings, AgentSliderStopView, InventoryProvider, StandardRules, agent_slider_position,
    agent_slider_stop_sets_effort, agent_slider_stop_views, agent_slider_value_text, edge_agent_slider_stop,
    effort_label, home_stop_index, step_agent_slider_stop,
};
use aiden_provider_prefs::composer_thinking_levels::composer_thinking_levels;
use aiden_provider_prefs::model_picker_data::{
    ModelEntry, also_via_label, encode_selection, model_siblings, parse_model,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Size, Variant, look};
use aiden_ui::{FocusExt, Pal, ShapeExt};
use rune::{Align, El, Key, KeyEvent, Side, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{ModelSelection, ModelsHost, PopoverView};
use crate::list::{ListProps, detail_card, filter_key, model_entries, model_list, record_recent, row_key};

/// `OTHER_MODELS_SHORTCUT`.
pub const OTHER_MODELS_SHORTCUT: &str = "Command+L";
/// `AGENT_SLIDER_SETTINGS_SECTION`.
pub const AGENT_SLIDER_SETTINGS_SECTION: &str = "agentSlider";
/// What a pick says while a reply runs.
pub const BUSY_REASON: &str = "You can change the agent after this response finishes";
/// The trigger's message with no chat models.
pub const UNAVAILABLE_MESSAGE: &str =
    "No chat models are available. Open Settings → Providers to discover models for a connection.";

/// Element keys.
pub const TRIGGER_KEY: &str = "composer-model-trigger";
pub const POPOVER_KEY: &str = "agent-model-popover";
pub const THUMB_KEY: &str = "agent-slider-thumb";
pub const OTHER_MODELS_KEY: &str = "agent-other-models";
pub const LIST_KEY: &str = "agent-model-list";
pub const LIST_HEADING_KEY: &str = "agent-model-list-heading";
pub const PICKER_TRIGGER_KEY: &str = "bot-model-trigger";
pub const PICKER_KEY: &str = "bot-model-picker";
pub const PICKER_LIST_KEY: &str = "bot-model-list";

/// What the trigger shows and says.
#[derive(Debug, Clone, PartialEq)]
pub struct TriggerInfo {
    pub label: String,
    pub aria_label: String,
    pub title: Option<String>,
    pub selected: Option<ModelEntry>,
    pub disabled: bool,
}

/// The trigger's label, name and title (`triggerLabel`, `aria-label`, `title`).
pub fn trigger_info(
    all: &[ModelEntry],
    visible: &[ModelEntry],
    provider_id: &str,
    model: &str,
    on_stop: Option<&str>,
    disabled: bool,
) -> TriggerInfo {
    let selected_value =
        if provider_id.is_empty() || model.is_empty() { String::new() } else { encode_selection(provider_id, model) };
    let selected = all.iter().find(|e| e.value == selected_value).cloned();
    let has_models = !visible.is_empty();
    let unavailable = !selected_value.is_empty() && selected.is_none();
    let label = match (on_stop, &selected) {
        (Some(stop), _) => stop.to_owned(),
        (None, Some(s)) => s.label.clone(),
        (None, None) if unavailable => "Model unavailable".into(),
        (None, None) if has_models => "Select model".into(),
        _ => "No models".into(),
    };
    let aria_label = if unavailable {
        "Selected model is unavailable. Choose a model.".to_owned()
    } else if let Some(s) = &selected {
        let stop = on_stop.map(|l| format!(", {l} on the Agent Slider")).unwrap_or_default();
        format!("Selected model: {}{stop}. Choose a model.", s.label)
    } else if has_models {
        "Choose a model".into()
    } else {
        UNAVAILABLE_MESSAGE.into()
    };
    let title = if unavailable {
        Some("Selected model is unavailable.".to_owned())
    } else if has_models {
        None
    } else {
        Some(UNAVAILABLE_MESSAGE.to_owned())
    };
    TriggerInfo { label, aria_label, title, selected, disabled: disabled || !has_models }
}

/// A transparent small button with arbitrary content (`Button variant="transparent"`).
pub fn ghost(key: impl Into<String>, label: impl Into<String>, open: bool, p: &Pal) -> El {
    let (h, px, gap, _) = Size::Small.metrics();
    let l = look(p, Variant::Transparent, open);
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .items_center()
        .gap(gap)
        .min_h(h)
        .px(px)
        .py(2.0)
        .fill(l.rest)
        .hover_fill(l.hover)
        .press_fill(l.active)
        .focus_fill(l.focus)
        .color(l.ink)
        .button_shape()
        .focus_default(p)
}

fn trigger_el<H: ModelsHost + 'static>(
    key: &str,
    info: &TriggerInfo,
    open: bool,
    toggle: fn(&mut H, &mut Tx),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut b = ghost(key.to_owned(), info.aria_label.clone(), open, p).gap(6.0).min_w(0.0).max_w(224.0).expanded(open);
    if let Some(title) = &info.title {
        b = b.help(title.clone());
    }
    if let Some(s) = &info.selected {
        b = b.child(crate::list::provider_mark_for(s, 16.0, p));
    }
    b = b.child(text(info.label.clone()).font(t.button).color(p.text).truncate().min_w(0.0));
    if info.disabled {
        b.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true)
    } else {
        b.on_press_tx(move |s: &mut H, tx| toggle(s, tx))
    }
}

#[allow(clippy::too_many_arguments, reason = "the popover's parts, as `ModelListPanel`'s props")]
fn popover_frame<H: ModelsHost + 'static>(
    key: &str,
    anchor: &str,
    panel_w: f32,
    panel: El,
    card: Option<El>,
    dismiss: fn(&mut H, &mut Tx),
    keys: Option<fn(&mut H, &KeyEvent, &mut Tx) -> bool>,
    look: &Look,
) -> El {
    let p = &look.p;
    let inner = col().w_full().clip_rounded(RADII.popover).child(panel);
    let mut surface = col().w(panel_w).radius(RADII.popover).fill(p.popover).child(inner);
    for s in Pal::shadows(p.elevation.popover) {
        surface = surface.box_shadow(s);
    }
    let mut content = row()
        .key(key.to_owned())
        .role("dialog")
        .items_start()
        .gap(8.0)
        .anchored(anchor.to_owned(), Side::Top, Align::End, 8.0)
        .modal_tx(true, move |s: &mut H, tx| dismiss(s, tx))
        .child(surface);
    if let Some(k) = keys {
        content = content.on_key(move |s: &mut H, ev, tx| k(s, ev, tx));
    }
    if let Some(c) = card {
        content = content.child(c);
    }
    aiden_ui::components::overlay::popup_motion(
        content,
        aiden_ui::components::overlay::PopupMotion::Popover(Side::Top),
        &look.m,
    )
}

// ---------------------------------------------------------------------------------------------
// Composer popover
// ---------------------------------------------------------------------------------------------

struct Labels<'a> {
    providers: &'a [aiden_provider_prefs::types::Provider],
    entries: &'a [ModelEntry],
}

impl AgentSliderLabels for Labels<'_> {
    fn provider_label(&self, provider_id: &str) -> Option<String> {
        self.providers.iter().find(|p| p.id == provider_id).map(|p| p.label.clone())
    }

    fn model_label(&self, provider_id: &str, model: &str) -> Option<String> {
        let value = encode_selection(provider_id, model);
        self.entries.iter().find(|e| e.value == value).map(|e| e.label.clone())
    }
}

/// The slider's stop views and position for the current pick.
pub fn slider_state<H: ModelsHost>(
    host: &H,
) -> Option<(AgentSliderSettings, Vec<AgentSliderStopView>, AgentSliderPosition)> {
    let slider = host.agent_slider()?.clone();
    let (all, _) = model_entries(host);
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
    let views = agent_slider_stop_views(&StandardRules, &slider, &inventory, &Labels { providers, entries: &all });
    let sel = host.model_selection();
    let selection =
        AgentSliderSelection { provider_id: sel.provider_id, model: sel.model, thinking_level: sel.thinking_level };
    let position = agent_slider_position(&StandardRules, &slider, &views, &selection);
    Some((slider, views, position))
}

/// `agentSliderStopSetsEffort` for the current pick: the chat sits on a stop that sets the
/// effort, so the composer's effort control hides.
pub fn stop_sets_effort<H: ModelsHost>(host: &H) -> bool {
    let state = slider_state(host).map(|(_, views, position)| AgentSliderComposerState { views, position });
    agent_slider_stop_sets_effort(state.as_ref())
}

fn selected_value(sel: &ModelSelection) -> String {
    if sel.provider_id.is_empty() || sel.model.is_empty() {
        String::new()
    } else {
        encode_selection(&sel.provider_id, &sel.model)
    }
}

fn custom_detail<H: ModelsHost>(host: &H) -> String {
    let sel = host.model_selection();
    let (all, _) = model_entries(host);
    let value = selected_value(&sel);
    let label = all
        .iter()
        .find(|e| e.value == value)
        .map(|e| e.label.clone())
        .unwrap_or_else(|| if sel.model.is_empty() { String::new() } else { parse_model(&sel.model).0 });
    [
        Some(if label.is_empty() { "No model".to_owned() } else { label }),
        effort_label(sel.thinking_level.as_deref()).map(str::to_owned),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// Opens or closes the composer popover (`handleOpenChange` without `beforeOpen`).
pub fn set_popover_open<H: ModelsHost>(s: &mut H, open: bool, tx: &mut Tx) {
    set_popover_open_with(s, open, false, tx);
}

fn set_popover_open_with<H: ModelsHost>(s: &mut H, open: bool, keyboard: bool, tx: &mut Tx) {
    let sel = s.model_selection();
    let value = selected_value(&sel);
    let ui = &mut s.models_ui_mut().popover;
    let changed = ui.open != open;
    ui.open = open;
    if changed {
        s.on_popover_open_change(open);
    }
    let ui = &mut s.models_ui_mut().popover;
    if open {
        ui.view = PopoverView::Slider;
        ui.list.reset("", (!value.is_empty()).then_some(value));
        // Seed first: TS focuses the thumb whenever the opened popover draws one
        // (`onOpenAutoFocus` → `focusSlider`), including the first open that seeds the slider.
        seed_if_absent(s);
        tx.focus(if s.agent_slider().is_some() { THUMB_KEY } else { OTHER_MODELS_KEY }, keyboard);
    } else {
        ui.list.preview = None;
        tx.focus(TRIGGER_KEY, false);
    }
}

fn toggle_popover<H: ModelsHost>(s: &mut H, tx: &mut Tx) {
    let open = !s.models_ui().popover.open;
    set_popover_open_with(s, open, false, tx);
}

/// `model.change` (Cmd-Shift-M): opens the popover when it can.
pub fn open_model_popover<H: ModelsHost>(s: &mut H, tx: &mut Tx) {
    if can_open_popover(s) && !s.models_ui().popover.open {
        set_popover_open_with(s, true, true, tx);
    }
}

/// The trigger is enabled (`disabled || !hasModels` is false).
pub fn can_open_popover<H: ModelsHost>(s: &H) -> bool {
    !s.generation_busy() && !model_entries(s).1.is_empty()
}

fn seed_if_absent<H: ModelsHost>(s: &mut H) {
    if s.agent_slider().is_some() || !s.settings_loaded() || s.models_ui().popover.seed_attempted {
        return;
    }
    let sel = s.model_selection();
    if selected_value(&sel).is_empty() || s.model_catalog().is_none() {
        return;
    }
    s.models_ui_mut().popover.seed_attempted = true;
    let (all, _) = model_entries(s);
    let value = selected_value(&sel);
    let reasoning = all.iter().find(|e| e.value == value).and_then(|e| e.info.as_ref()).and_then(|i| i.reasoning);
    let provider = s.model_providers().iter().find(|p| p.id == sel.provider_id).cloned();
    let levels = composer_thinking_levels(provider.as_ref(), &sel.model, reasoning).levels;
    let level = sel.thinking_level.filter(|l| levels.contains(&l.as_str()));
    if s.seed_agent_slider(&sel.provider_id, &sel.model, level.as_deref(), &levels).is_err() {
        s.models_ui_mut().popover.seed_attempted = false;
        s.warn("Couldn’t set up the Agent Slider.");
    }
}

/// `showList`: the list (or a stop's reassignment), filtered by `seed`.
pub fn show_list<H: ModelsHost>(s: &mut H, view: PopoverView, seed: &str, tx: &mut Tx) {
    let sel = s.model_selection();
    let value = selected_value(&sel);
    let first = model_entries(s).1.first().map(|e| e.value.clone());
    let preview = if value.is_empty() { first } else { Some(value) };
    let ui = &mut s.models_ui_mut().popover;
    ui.view = view;
    ui.list.reset(seed, preview.clone());
    tx.focus(filter_key(LIST_KEY), true);
    // cmdk scrolls its selected row into view when the list mounts, so the current model shows
    // highlighted even when it sits below the first rows.
    if let Some(value) = preview {
        tx.scroll_into_view(row_key(LIST_KEY, &value));
    }
}

/// `backToSlider`.
pub fn back_to_slider<H: ModelsHost>(s: &mut H, tx: &mut Tx) {
    let ui = &mut s.models_ui_mut().popover;
    ui.view = PopoverView::Slider;
    ui.list.search = rune::TextEdit::new("");
    tx.focus(if s.agent_slider().is_some() { THUMB_KEY } else { OTHER_MODELS_KEY }, true);
}

fn select_stop<H: ModelsHost>(s: &mut H, index: usize) {
    let Some((_, views, _)) = slider_state(s) else { return };
    let Some(stop) = views.get(index).filter(|v| v.available) else { return };
    if let (Some(p), Some(m)) = (stop.provider_id.clone(), stop.model.clone()) {
        let level = stop.thinking_level.clone();
        s.choose_stop(&p, &m, level.as_deref());
    }
}

/// `agentSlider.previous` / `agentSlider.next`: move the open chat to the neighbouring stop that
/// can run (`agentSliderStepTarget`), skipping stops that cannot, and do nothing while a reply runs.
pub fn step_agent_slider<H: ModelsHost>(s: &mut H, direction: isize) {
    if s.generation_busy() {
        return;
    }
    let Some((_, views, position)) = slider_state(s) else { return };
    let Some(index) = step_agent_slider_stop(&views, &position, direction) else { return };
    if Some(index) == position.stop_index {
        return;
    }
    let Some(stop) = views.get(index).filter(|v| v.available) else { return };
    let (Some(provider_id), Some(model)) = (stop.provider_id.clone(), stop.model.clone()) else { return };
    let level = stop.thinking_level.clone();
    s.choose_stop(&provider_id, &model, level.as_deref());
}

fn choose_from_list<H: ModelsHost>(s: &mut H, entry: ModelEntry, tx: &mut Tx) {
    if s.generation_busy() {
        s.toast(BUSY_REASON, None);
        return;
    }
    let value = selected_value(&s.model_selection());
    if entry.value != value {
        s.choose_model(&entry.provider_id, &entry.model);
    }
    record_recent(s, &entry.value);
    set_popover_open(s, false, tx);
}

fn reassign<H: ModelsHost>(s: &mut H, entry: ModelEntry, tx: &mut Tx) {
    let PopoverView::Reassign(stop_id) = s.models_ui().popover.view.clone() else { return };
    let Some(slider) = s.agent_slider().cloned() else { return };
    if s.models_ui().popover.saving {
        return;
    }
    if s.generation_busy() {
        s.toast(BUSY_REASON, None);
        return;
    }
    let provider = s.model_providers().iter().find(|p| p.id == entry.provider_id).cloned();
    let levels =
        composer_thinking_levels(provider.as_ref(), &entry.model, entry.info.as_ref().and_then(|i| i.reasoning));
    let level = if levels.levels.is_empty() { None } else { levels.default_level.map(str::to_owned) };
    let mut next = slider;
    for stop in &mut next.stops {
        if stop.id == stop_id {
            stop.provider_id = Some(entry.provider_id.clone());
            stop.model = Some(entry.model.clone());
            stop.thinking_level = level.clone();
        }
    }
    s.models_ui_mut().popover.saving = true;
    let saved = s.reassign_stop(next, &entry.provider_id, &entry.model, level.as_deref());
    s.models_ui_mut().popover.saving = false;
    match saved {
        Ok(()) => {
            record_recent(s, &entry.value);
            set_popover_open(s, false, tx);
        }
        Err(e) => s.toast_error(if e.is_empty() { "Couldn’t save the slider stop." } else { &e }, None),
    }
}

fn choose<H: ModelsHost>(s: &mut H, entry: ModelEntry, tx: &mut Tx) {
    if matches!(s.models_ui().popover.view, PopoverView::Reassign(_)) {
        reassign(s, entry, tx);
    } else {
        choose_from_list(s, entry, tx);
    }
}

fn open_customize<H: ModelsHost>(s: &mut H, tx: &mut Tx) {
    if s.settings_blocked_reason().is_some() {
        return;
    }
    set_popover_open(s, false, tx);
    s.open_settings_section(AGENT_SLIDER_SETTINGS_SECTION);
}

fn popover_keys<H: ModelsHost>(s: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.models_ui().popover.view != PopoverView::Slider {
        return false;
    }
    if matches!(&ev.key, Key::Command(c) if c.eq_ignore_ascii_case(&'l')) && !ev.mods.shift && !ev.mods.alt {
        show_list(s, PopoverView::List, "", tx);
        return true;
    }
    false
}

fn thumb_keys<H: ModelsHost>(s: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some((_, views, position)) = slider_state(s) else { return false };
    let target = match &ev.key {
        Key::Right | Key::Up | Key::PageUp => step_agent_slider_stop(&views, &position, 1),
        Key::Left | Key::Down | Key::PageDown => step_agent_slider_stop(&views, &position, -1),
        Key::Home => edge_agent_slider_stop(&views, true),
        Key::End => edge_agent_slider_stop(&views, false),
        Key::Text(c)
            if c.chars().count() == 1 && !c.trim().is_empty() && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt =>
        {
            let c = c.clone();
            show_list(s, PopoverView::List, &c, tx);
            return true;
        }
        _ => return false,
    };
    if s.generation_busy() {
        return true;
    }
    if let Some(t) = target.filter(|t| Some(*t) != position.stop_index) {
        select_stop(s, t);
    }
    true
}

fn press_stop<H: ModelsHost>(s: &mut H, index: usize, tx: &mut Tx) {
    if s.generation_busy() {
        return;
    }
    let Some((_, views, position)) = slider_state(s) else { return };
    let Some(view) = views.get(index) else { return };
    if !view.available {
        let id = view.id.clone();
        show_list(s, PopoverView::Reassign(id), "", tx);
    } else if Some(index) != position.stop_index {
        select_stop(s, index);
    }
}

const THUMB: f32 = 28.0;
const INSET: f32 = 2.0;
/// The track's width inside the popover (`w-[20rem]` less `px-1.5` and `mx-1`).
const TRACK_W: f32 = 320.0 - 12.0 - 8.0;

fn stop_fraction(index: usize, count: usize) -> f32 {
    if count <= 1 { 0.0 } else { index as f32 / (count - 1) as f32 }
}

fn slider_view<H: ModelsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let platform = KeyboardPlatform::from_host(host.platform());
    let busy = host.generation_busy();
    let mut body = col().pt(10.0).pb(6.0);
    if let Some((slider, views, position)) = slider_state(host) {
        let count = views.len();
        let drag_stop = host.models_ui().popover.drag_stop;
        let display_pos = if let Some(idx) = drag_stop.filter(|&i| i < count) {
            AgentSliderPosition { stop_index: Some(idx), thumb_index: idx, custom: false }
        } else {
            position
        };
        let home = home_stop_index(&slider);
        let custom = custom_detail(host);
        let shown = if display_pos.custom { None } else { display_pos.stop_index.and_then(|i| views.get(i)) };
        let heading = shown.map_or_else(|| "Custom".to_owned(), |v| v.label.clone());
        let detail = match shown {
            Some(v) if v.available => [v.model_label.clone(), v.effort_label.clone()]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
            Some(v) => v.reason_text.clone().unwrap_or_default(),
            None => custom.clone(),
        };
        let home_view = views.get(home);
        let reset_label = format!("Reset to {}", home_view.map_or("the home stop", |v| v.label.as_str()));
        let reset_disabled =
            busy || !home_view.is_some_and(|v| v.available) || (!position.custom && position.stop_index == Some(home));
        let mut reset = ghost("agent-slider-reset", reset_label.clone(), false, p)
            .size(28.0, 28.0)
            .px(0.0)
            .justify_center()
            .help(reset_label);
        reset = reset.child(icon(&aiden_icons::lucide::ROTATE_CCW, 16.0).color(p.text));
        reset = if reset_disabled {
            reset.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true)
        } else {
            reset.on_press(move |s: &mut H| select_stop(s, home))
        };
        let header = row()
            .items_center()
            .gap(4.0)
            .child(el().w(28.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .items_center()
                    .a11y_hidden()
                    .child(text(heading).font(t.large_strong).color(p.text).truncate())
                    .child(text(detail).font(t.small).color(p.text2).truncate()),
            )
            .child(reset);
        let fraction = stop_fraction(display_pos.thumb_index, count);
        let usable = TRACK_W - THUMB - INSET * 2.0;
        let handle_drag = move |s: &mut H, d: &mut rune::Drag, tx: &mut Tx, offset_x: f32, down_stop: Option<usize>| {
            if s.generation_busy() {
                return;
            }
            let stop_at_x = |track_x: f32| -> usize {
                if count <= 1 {
                    return 0;
                }
                let t = ((track_x - (INSET + THUMB / 2.0)) / usable).clamp(0.0, 1.0);
                (t * (count - 1) as f32).round() as usize
            };
            match d.phase {
                rune::Phase::Down => {
                    tx.focus(THUMB_KEY, false);
                    let idx = down_stop.unwrap_or_else(|| stop_at_x(offset_x + d.x));
                    s.models_ui_mut().popover.drag_stop = Some(idx);
                }
                rune::Phase::Move => {
                    if s.models_ui().popover.drag_stop.is_some() {
                        let idx = stop_at_x(offset_x + d.x);
                        if let Some((_, views, _)) = slider_state(s) {
                            let target = if views.get(idx).is_some_and(|v| v.available) {
                                idx
                            } else {
                                views
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, v)| v.available)
                                    .min_by_key(|(i, _)| i.abs_diff(idx))
                                    .map(|(i, _)| i)
                                    .unwrap_or(idx)
                            };
                            s.models_ui_mut().popover.drag_stop = Some(target);
                        }
                    }
                }
                rune::Phase::Up => {
                    if let Some(idx) = s.models_ui_mut().popover.drag_stop.take()
                        && !d.cancelled()
                    {
                        press_stop(s, idx, tx);
                    }
                }
            }
        };
        let mut track =
            el().key("agent-slider-track").mx(4.0).mt(12.0).h(32.0).w(TRACK_W).radius(RADII.pill).fill(p.control);
        track = if busy {
            track.opacity(aiden_ui::components::DISABLED_OPACITY)
        } else {
            track.hover_fill(p.control_hover).on_drag(move |s: &mut H, d: &mut rune::Drag, tx: &mut Tx| {
                handle_drag(s, d, tx, 0.0, None);
            })
        };
        if !display_pos.custom {
            track = track.child(
                el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                    .w(THUMB + INSET * 2.0 + usable * fraction)
                    .radius(RADII.pill)
                    .fill(p.fill_accent.rest),
            );
        }
        for (index, view) in views.iter().enumerate() {
            let lit = !display_pos.custom && view.available && index <= display_pos.thumb_index;
            let centre = INSET + THUMB / 2.0 + usable * stop_fraction(index, count);
            let size = if view.available { 6.0 } else { 8.0 };
            let mut dot = el()
                .pin(Some(centre - size / 2.0), Some(16.0 - size / 2.0), None, None)
                .size(size, size)
                .radius(RADII.pill);
            dot = if !view.available {
                dot.border(1.5, p.text4)
            } else if lit {
                dot.fill(p.fill_accent.foreground.alpha(p.fill_accent.foreground.a * 0.6))
            } else {
                dot.fill(p.text4.alpha(p.text4.a * 0.5))
            };
            track = track.child(dot);
            let half = if count > 1 { usable / (count - 1) as f32 / 2.0 } else { TRACK_W / 2.0 };
            let left = (centre - half).max(0.0);
            let width = ((centre + half).min(TRACK_W) - left).max(0.0);
            // `aria-hidden` click targets: the thumb is the slider's only accessible part.
            let mut target = el()
                .key(format!("agent-slider-stop-{index}"))
                .pin(Some(left), Some(0.0), None, Some(0.0))
                .w(width)
                .a11y_hidden();
            if !view.available {
                target = target.help(format!("{}: {}", view.label, view.reason_text.clone().unwrap_or_default()));
            }
            track = track.child(target.on_drag(move |s: &mut H, d: &mut rune::Drag, tx: &mut Tx| {
                handle_drag(s, d, tx, left, Some(index));
            }));
        }
        let value_text = agent_slider_value_text(&views, &display_pos, &custom);
        let thumb_left = INSET + usable * fraction;
        let mut thumb = el()
            .key(THUMB_KEY)
            .role("slider")
            .label("Agent Slider")
            .orientation(rune::Orientation::Horizontal)
            .range_value((display_pos.thumb_index + 1) as f64, 1.0, count as f64)
            .a11y_value(value_text)
            .aria_disabled(busy)
            .focusable(true)
            .pin(Some(thumb_left), Some(INSET), None, None)
            .size(THUMB, THUMB)
            .radius(RADII.pill)
            .focus_default(p)
            .on_key(move |s: &mut H, ev, tx| thumb_keys(s, ev, tx));
        if !busy {
            let thumb_idx = display_pos.thumb_index;
            thumb = thumb.on_drag(move |s: &mut H, d: &mut rune::Drag, tx: &mut Tx| {
                handle_drag(s, d, tx, thumb_left, Some(thumb_idx));
            });
        }
        thumb = if display_pos.custom {
            thumb.border(2.0, p.text4)
        } else {
            let mut th = thumb.fill(p.fill_accent.foreground);
            for sh in Pal::shadows(p.elevation.control) {
                th = th.box_shadow(sh);
            }
            th
        };
        if busy {
            thumb = thumb.description(BUSY_REASON);
        }
        body = body.child(col().px(6.0).pt(4.0).child(header).child(track.child(thumb)));
        if views.iter().any(|v| !v.available) {
            let mut list = col()
                .key("agent-slider-unavailable")
                .role("list")
                .label("Stops without a model to run")
                .mt(6.0)
                .px(6.0);
            for view in views.iter().filter(|v| !v.available) {
                let id = view.id.clone();
                list = list.child(
                    ghost(
                        format!("agent-stop-reassign-{}", view.id),
                        format!("{} · {}", view.label, view.reason_text.clone().unwrap_or_default()),
                        false,
                        p,
                    )
                    .w_full()
                    .justify_start()
                    .px(10.0)
                    .child(text(view.label.clone()).font(t.regular).color(p.text).truncate())
                    .child(
                        text(format!("· {}", view.reason_text.clone().unwrap_or_default()))
                            .font(t.regular)
                            .color(p.text3)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .on_press_tx(move |s: &mut H, tx| show_list(s, PopoverView::Reassign(id.clone()), "", tx)),
                );
            }
            body = body.child(list);
        }
        body = body.child(el().role("separator").mx(8.0).mt(10.0).mb(4.0).h(1.0).fill(p.separator));
    }
    let pretty = pretty_accelerator_for_platform(Some(OTHER_MODELS_SHORTCUT), platform);
    let mut other = ghost(OTHER_MODELS_KEY, format!("Other models… {pretty}"), false, p)
        .w_full()
        .justify_start()
        .gap(8.0)
        .px(10.0)
        .child(icon(&aiden_icons::lucide::SEARCH, 16.0).color(p.text3))
        .child(text("Other models…").font(t.regular).color(p.text).grow(1.0).min_w(0.0).truncate())
        .child(text(pretty).font(t.mini).color(p.text3))
        .on_press_tx(|s: &mut H, tx| show_list(s, PopoverView::List, "", tx));
    if let Some(k) = aria_key_shortcut_for_platform(Some(OTHER_MODELS_SHORTCUT), platform) {
        other = other.shortcut_hint(k);
    }
    let blocked = host.settings_blocked_reason();
    let mut customize = ghost("agent-customize-slider", "Customize slider…", false, p)
        .w_full()
        .justify_start()
        .gap(8.0)
        .px(10.0)
        .aria_disabled(blocked.is_some())
        .child(icon(&aiden_icons::lucide::SLIDERS_HORIZONTAL, 16.0).color(p.text3))
        .child(text("Customize slider…").font(t.regular).color(p.text).grow(1.0).min_w(0.0).truncate())
        .on_press_tx(|s: &mut H, tx| open_customize(s, tx));
    if let Some(reason) = blocked {
        customize = customize
            .opacity(aiden_ui::components::DISABLED_OPACITY)
            .help(reason.clone())
            .description(format!("{reason}."));
    }
    body.child(col().px(6.0).child(other).child(customize))
}

fn list_props_popover<H: ModelsHost + 'static>() -> ListProps<H> {
    ListProps {
        key: LIST_KEY,
        ui: |h: &H| &h.models_ui().popover.list,
        ui_mut: |h: &mut H| &mut h.models_ui_mut().popover.list,
        selected: |h: &H| {
            if matches!(h.models_ui().popover.view, PopoverView::Reassign(_)) {
                String::new()
            } else {
                selected_value(&h.model_selection())
            }
        },
        choose: choose::<H>,
        escape: back_to_slider::<H>,
        label: "Chat model",
        filter_label: "Filter chat models",
        placeholder: "Filter models…",
    }
}

fn list_view<H: ModelsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.models_ui().popover;
    let (heading, reason) = match &ui.view {
        PopoverView::Reassign(id) => {
            let views = slider_state(host).map(|(_, v, _)| v).unwrap_or_default();
            let view = views.iter().find(|v| &v.id == id);
            (
                format!("Choose a model for {}", view.map_or("this stop", |v| v.label.as_str())),
                view.and_then(|v| v.reason_text.clone()),
            )
        }
        _ => ("Other models".to_owned(), None),
    };
    let back = ghost("agent-back-to-slider", "Back to slider", false, p)
        .size(28.0, 28.0)
        .px(0.0)
        .justify_center()
        .help("Back to slider")
        .child(icon(&aiden_icons::lucide::CHEVRON_LEFT, 16.0).color(p.text))
        .on_press_tx(|s: &mut H, tx| back_to_slider(s, tx));
    let mut titles = col().grow(1.0).min_w(0.0).child(
        text(heading).key(LIST_HEADING_KEY).role("heading").level(3).font(t.small_strong).color(p.text).truncate(),
    );
    if let Some(r) = reason {
        titles = titles.child(text(r).font(t.small).color(p.text3).truncate());
    }
    col().pt(6.0).child(row().min_w(0.0).items_center().gap(4.0).px(6.0).child(back).child(titles)).child(model_list(
        host,
        list_props_popover::<H>(),
        Some(LIST_HEADING_KEY),
        p,
        t,
    ))
}

fn close_popover<H: ModelsHost>(s: &mut H, tx: &mut Tx) {
    set_popover_open(s, false, tx);
}

/// The composer's model control: trigger, and the popover while open.
pub fn agent_model_popover<H: ModelsHost + 'static>(host: &H, look: &Look) -> El {
    let (all, visible) = model_entries(host);
    let sel = host.model_selection();
    let on_stop = slider_state(host).and_then(|(_, views, pos)| {
        if pos.custom { None } else { pos.stop_index.and_then(|i| views.get(i).map(|v| v.label.clone())) }
    });
    let info = trigger_info(&all, &visible, &sel.provider_id, &sel.model, on_stop.as_deref(), host.generation_busy());
    let ui = &host.models_ui().popover;
    let trigger = trigger_el(TRIGGER_KEY, &info, ui.open, toggle_popover::<H>, look);
    if !ui.open {
        return trigger;
    }
    let list = ui.view != PopoverView::Slider;
    let (vw, vh) = host.viewport();
    let panel = if list { list_view(host, look) } else { slider_view(host, look) };
    let card = (list && host.show_details() && host.wide_window())
        .then(|| {
            let preview = ui.list.preview.clone();
            let value = selected_value(&sel);
            let entry = visible
                .iter()
                .find(|e| Some(&e.value) == preview.as_ref())
                .or_else(|| visible.iter().find(|e| e.value == value))
                .or_else(|| visible.first());
            let siblings = model_siblings(&visible);
            let also = entry.and_then(|e| also_via_label(siblings.get(&e.value).map(Vec::as_slice)));
            detail_card(entry, also.as_deref(), host.model_catalog().is_none(), vh, &look.p, &look.t)
        })
        .flatten();
    let frame = popover_frame(
        POPOVER_KEY,
        TRIGGER_KEY,
        320.0_f32.min(vw - 24.0),
        panel,
        card,
        close_popover::<H>,
        Some(popover_keys::<H>),
        look,
    )
    .label("Choose agent");
    col().child(trigger).child(frame)
}

// ---------------------------------------------------------------------------------------------
// Bot ModelPicker
// ---------------------------------------------------------------------------------------------

/// A Bot's model, as the picker's props give it.
pub trait BotModelHost: ModelsHost {
    /// The Bot's provider and model.
    fn bot_model(&self) -> (String, String);
    /// `onChange`.
    fn set_bot_model(&mut self, provider_id: &str, model: &str);
    /// The picker is disabled.
    fn bot_model_disabled(&self) -> bool {
        false
    }
}

fn bot_selected<H: BotModelHost>(h: &H) -> String {
    let (p, m) = h.bot_model();
    if p.is_empty() || m.is_empty() { String::new() } else { encode_selection(&p, &m) }
}

/// Opens or closes the Bot picker; opening clears the filter and starts on one page.
pub fn set_picker_open<H: BotModelHost>(s: &mut H, open: bool, tx: &mut Tx) {
    let value = bot_selected(s);
    let ui = &mut s.models_ui_mut().picker;
    ui.open = open;
    if open {
        ui.list.reset("", (!value.is_empty()).then(|| value.clone()));
        tx.focus(filter_key(PICKER_LIST_KEY), true);
        // cmdk reveals the selected row on mount.
        if !value.is_empty() {
            tx.scroll_into_view(row_key(PICKER_LIST_KEY, &value));
        }
    } else {
        ui.list.preview = None;
        tx.focus(PICKER_TRIGGER_KEY, false);
    }
}

fn toggle_picker<H: BotModelHost>(s: &mut H, tx: &mut Tx) {
    let open = !s.models_ui().picker.open;
    set_picker_open(s, open, tx);
}

fn close_picker<H: BotModelHost>(s: &mut H, tx: &mut Tx) {
    set_picker_open(s, false, tx);
}

fn picker_choose<H: BotModelHost>(s: &mut H, entry: ModelEntry, tx: &mut Tx) {
    if entry.value != bot_selected(s) {
        s.set_bot_model(&entry.provider_id, &entry.model);
    }
    record_recent(s, &entry.value);
    set_picker_open(s, false, tx);
}

fn picker_list_props<H: BotModelHost + 'static>() -> ListProps<H> {
    ListProps {
        key: PICKER_LIST_KEY,
        ui: |h: &H| &h.models_ui().picker.list,
        ui_mut: |h: &mut H| &mut h.models_ui_mut().picker.list,
        selected: bot_selected::<H>,
        choose: picker_choose::<H>,
        escape: close_picker::<H>,
        label: "Chat model",
        filter_label: "Filter chat models",
        placeholder: "Filter models…",
    }
}

/// The Bot chat's model picker: trigger, list and detail card.
pub fn model_picker<H: BotModelHost + 'static>(host: &H, look: &Look) -> El {
    let (all, visible) = model_entries(host);
    let (provider_id, model) = host.bot_model();
    let info = trigger_info(&all, &visible, &provider_id, &model, None, host.bot_model_disabled());
    let ui = &host.models_ui().picker;
    let trigger = trigger_el(PICKER_TRIGGER_KEY, &info, ui.open, toggle_picker::<H>, look);
    if !ui.open {
        return trigger;
    }
    let (vw, vh) = host.viewport();
    let panel = model_list(host, picker_list_props::<H>(), None, &look.p, &look.t);
    let card = host
        .wide_window()
        .then(|| {
            let value = bot_selected(host);
            let entry = visible
                .iter()
                .find(|e| Some(&e.value) == ui.list.preview.as_ref())
                .or_else(|| visible.iter().find(|e| e.value == value))
                .or_else(|| visible.first());
            let siblings = model_siblings(&visible);
            let also = entry.and_then(|e| also_via_label(siblings.get(&e.value).map(Vec::as_slice)));
            detail_card(entry, also.as_deref(), host.model_catalog().is_none(), vh, &look.p, &look.t)
        })
        .flatten();
    let frame = popover_frame(
        PICKER_KEY,
        PICKER_TRIGGER_KEY,
        316.0_f32.min(vw - 24.0),
        panel,
        card,
        close_picker::<H>,
        None,
        look,
    );
    col().child(trigger).child(frame)
}
