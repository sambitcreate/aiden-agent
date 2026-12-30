//! `AgentModelPopover` (renderer/components/agent-model-popover.tsx) with its trigger, the
//! Agent Slider view (renderer/components/agent-slider.tsx), the Other models list and the
//! stop-reassignment list, plus the Bot `ModelPicker` (renderer/components/model-picker.tsx),
//! which shows the same list without a slider.

use aiden_keymap::accelerator::{KeyboardPlatform, aria_key_shortcut_for_platform, pretty_accelerator_for_platform};
use aiden_provider_prefs::agent_slider_view::{
    AgentSliderComposerState, AgentSliderInventory, AgentSliderLabels, AgentSliderPosition, AgentSliderSelection,
    AgentSliderSettings, AgentSliderStopView, InventoryProvider, StandardRules, agent_slider_position,
    agent_slider_stop_sets_effort, agent_slider_stop_views, effort_label, home_stop_index, step_agent_slider_stop,
};
use aiden_provider_prefs::composer_thinking_levels::composer_thinking_levels;
use aiden_provider_prefs::model_picker_data::{
    ModelEntry, also_via_label, encode_selection, model_siblings, parse_model,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Size, Variant, look};
use aiden_ui::{FocusExt, Pal, ShapeExt};
use rune::{Align, El, Key, KeyEvent, Side, Tx, col, el, icon, row, text};

use std::rc::Rc;

use crate::Look;
use crate::host::{ModelSelection, ModelsHost, PopoverView};
use crate::list::MarkInk;
use crate::list::{ListProps, detail_card, filter_key, model_entries, model_list, record_recent, row_key};
use crate::slider::{AgentSliderProps, agent_slider};

/// `OTHER_MODELS_SHORTCUT`.
pub const OTHER_MODELS_SHORTCUT: &str = "Command+L";
/// `AGENT_SLIDER_SETTINGS_SECTION`.
pub const AGENT_SLIDER_SETTINGS_SECTION: &str = "agentSlider";
/// What a pick says while a reply runs.
pub const BUSY_REASON: &str = "You can change the agent after this response finishes";
/// The trigger's message with no chat models.
pub const UNAVAILABLE_MESSAGE: &str =
    "No chat models are available. Open Settings → Models & Providers → Providers to discover models for a connection.";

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
    el().key(key.into())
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
        // A `<button>` presses on Return as well as Space.
        .press_on_return()
}

fn trigger_el<H: ModelsHost + 'static>(
    key: &str,
    info: &TriggerInfo,
    open: bool,
    toggle: fn(&mut H, &mut Tx),
    artwork: Option<rune::Pixels>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    // Radix `PopoverTrigger`: `aria-haspopup="dialog"` and `aria-expanded`. React's popover is
    // non-modal (Radix `modal = false`), so its open trigger stays exposed with `aria-controls`;
    // Rune has no dismissible non-modal layer, and its `dialog` modal hides the open trigger.
    let mut b = ghost(key.to_owned(), info.aria_label.clone(), open, p)
        .gap(6.0)
        .min_w(0.0)
        .max_w(224.0)
        .expanded(open)
        .has_popup(rune::HasPopup::Dialog);
    if let Some(title) = &info.title {
        b = b.help(title.clone());
    }
    if let Some(s) = &info.selected {
        b = b.child(crate::list::provider_mark(s, 16.0, look.t.ui_font_size, MarkInk::tertiary(p), artwork, p));
    }
    b = b.child(text(info.label.clone()).font(t.button).color(p.text).truncate().min_w(0.0));
    if info.disabled {
        b.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true)
    } else {
        b.on_press(move |s: &mut H, tx: &mut Tx| toggle(s, tx))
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
    // React's `PopoverContent` keeps `shadow-popover` from the menu content class: tailwind-merge
    // does not know the theme's `shadow-popover` as a shadow, so the story's `shadow-none` never
    // replaces it. The transparent content box (rounded like every popover) therefore casts the
    // popover elevation around the panel and the details card together. CSS paints a box shadow
    // only outside its box; Rune leaves a box's middle clear of its shadows when the box has a
    // translucent fill, so the content takes the least one (alpha 1/1000 draws nothing at 8 bits).
    let mut content = row()
        .key(key.to_owned())
        .role("dialog")
        .items_start()
        .gap(8.0)
        .radius(RADII.popover)
        .fill(rune::Color::TRANSPARENT.alpha(0.001))
        .anchored(anchor.to_owned(), Side::Top, Align::End, 8.0)
        .modal_tx(true, move |s: &mut H, tx| dismiss(s, tx))
        .modal_wheel_outside(true)
        .child(surface);
    for s in Pal::shadows(p.elevation.popover) {
        content = content.box_shadow(s);
    }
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

/// The current pick's provider and model as people name them; an unknown one keeps its id.
pub fn selection_names<H: ModelsHost>(host: &H) -> (String, String) {
    let pick = host.model_selection();
    let labels = Labels { providers: host.model_providers(), entries: &model_entries(host).0 };
    let provider = labels.provider_label(&pick.provider_id).unwrap_or_else(|| pick.provider_id.clone());
    let model = labels.model_label(&pick.provider_id, &pick.model).unwrap_or_else(|| pick.model.clone());
    (provider, model)
}

/// The slider's stop views and position for the current pick.
pub fn slider_state<H: ModelsHost>(
    host: &H,
) -> Option<(AgentSliderSettings, Vec<AgentSliderStopView>, AgentSliderPosition)> {
    // Checked first: with no slider there is nothing to look the entries up for.
    host.agent_slider()?;
    slider_state_with(host, &model_entries(host).0)
}

/// [`slider_state`] over entries the caller already has (`model_entries(host).0`).
fn slider_state_with<H: ModelsHost>(
    host: &H,
    all: &[ModelEntry],
) -> Option<(AgentSliderSettings, Vec<AgentSliderStopView>, AgentSliderPosition)> {
    let slider = host.agent_slider()?.clone();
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
    let views = agent_slider_stop_views(&StandardRules, &slider, &inventory, &Labels { providers, entries: all });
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
        tx.focus(TRIGGER_KEY, tx.focus_visible());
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

/// The track's width inside the popover (`w-[20rem]` less `px-1.5` and `mx-1`).
const TRACK_W: f32 = 320.0 - 12.0 - 8.0;

fn slider_view<H: ModelsHost + 'static>(host: &H, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let platform = KeyboardPlatform::from_host(host.platform());
    let busy = host.generation_busy();
    let mut body = col().pt(10.0).pb(6.0);
    if let Some((slider, views, position)) = slider_state(host) {
        let props = AgentSliderProps {
            views: views.clone(),
            position,
            home_index: home_stop_index(&slider),
            custom_detail: custom_detail(host),
            disabled: busy,
            disabled_reason: Some(BUSY_REASON.to_owned()),
            drag: host.models_ui().popover.drag_stop,
            drag_mut: |s: &mut H| &mut s.models_ui_mut().popover.drag_stop,
            track_w: TRACK_W,
            on_track_width: None,
            on_select_stop: Rc::new(|s: &mut H, index, _tx: &mut Tx| select_stop(s, index)),
            on_unavailable_stop: Rc::new(|s: &mut H, index, tx: &mut Tx| press_stop(s, index, tx)),
            on_type_to_search: Rc::new(|s: &mut H, c: &str, tx: &mut Tx| show_list(s, PopoverView::List, c, tx)),
        };
        body = body.child(agent_slider(props, look));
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
                    .on_press(move |s: &mut H, tx: &mut Tx| show_list(s, PopoverView::Reassign(id.clone()), "", tx)),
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
        .on_press(|s: &mut H, tx: &mut Tx| show_list(s, PopoverView::List, "", tx));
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
        .on_press(|s: &mut H, tx: &mut Tx| open_customize(s, tx));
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
        label_for: None,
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
        .on_press(|s: &mut H, tx: &mut Tx| back_to_slider(s, tx));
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
    let on_stop = slider_state_with(host, &all).and_then(|(_, views, pos)| {
        if pos.custom { None } else { pos.stop_index.and_then(|i| views.get(i).map(|v| v.label.clone())) }
    });
    let info = trigger_info(&all, &visible, &sel.provider_id, &sel.model, on_stop.as_deref(), host.generation_busy());
    let ui = &host.models_ui().popover;
    let artwork =
        info.selected.as_ref().and_then(|e| e.provider_artwork.as_ref()).and_then(|a| host.provider_artwork(a));
    let trigger = trigger_el(TRIGGER_KEY, &info, ui.open, toggle_popover::<H>, artwork, look);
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
            detail_card(
                entry,
                also.as_deref(),
                host.model_catalog().is_none(),
                vh,
                entry.and_then(|e| e.provider_artwork.as_ref()).and_then(|a| host.provider_artwork(a)),
                &look.p,
                &look.t,
            )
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
        tx.focus(PICKER_TRIGGER_KEY, tx.focus_visible());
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
        label_for: None,
    }
}

/// The Bot chat's model picker: trigger, list and detail card.
pub fn model_picker<H: BotModelHost + 'static>(host: &H, look: &Look) -> El {
    let (all, visible) = model_entries(host);
    let (provider_id, model) = host.bot_model();
    let info = trigger_info(&all, &visible, &provider_id, &model, None, host.bot_model_disabled());
    let ui = &host.models_ui().picker;
    let artwork =
        info.selected.as_ref().and_then(|e| e.provider_artwork.as_ref()).and_then(|a| host.provider_artwork(a));
    let trigger = trigger_el(PICKER_TRIGGER_KEY, &info, ui.open, toggle_picker::<H>, artwork, look);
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
            detail_card(
                entry,
                also.as_deref(),
                host.model_catalog().is_none(),
                vh,
                entry.and_then(|e| e.provider_artwork.as_ref()).and_then(|a| host.provider_artwork(a)),
                &look.p,
                &look.t,
            )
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
