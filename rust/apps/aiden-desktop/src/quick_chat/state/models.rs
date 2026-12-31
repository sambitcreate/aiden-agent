//! Quick Chat's side of the model popover: its pick, the Agent Slider and the starter window's size.

use super::{
    PendingModelSaveOutcome, PendingSliderSaveOutcome, PendingStopReassignment, QuickChatHost, QuickChatSelection,
    QuickChatStage, finish_model_save, finish_slider_reassignment, quick_chat_slider,
};
use aiden_feature_models::ModelSelection;
use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
use aiden_shell_core::quick_chat::QuickChatWindowMode;

/// `isGenerating || sending`: the model trigger and picks wait.
#[must_use]
pub fn models_busy<H: QuickChatHost>(host: &H) -> bool {
    let st = host.qc_state();
    st.is_generating() || st.sending
}

/// The popover's pick: Quick Chat's own selection, never the main window's.
#[must_use]
pub fn models_selection<H: QuickChatHost>(host: &H) -> ModelSelection {
    let sel = &host.qc_state().selected_model;
    ModelSelection {
        provider_id: sel.provider_id.clone(),
        model: sel.model.clone(),
        thinking_level: sel.thinking_level.clone(),
    }
}

/// `onModelChange` → `applySelection(providerId, model)`: a model from the list. Before the first
/// send the pick stays local (it never moves the main window's new-chat model); once the chat
/// exists, `chats:setModel` with no level keeps the chat's level only while the model stays.
pub fn choose_list_model<H: QuickChatHost>(host: &mut H, provider_id: &str, model: &str) {
    if host.qc_state().sending {
        return;
    }
    let selection =
        QuickChatSelection { provider_id: provider_id.to_owned(), model: model.to_owned(), thinking_level: None };
    host.qc_state_mut().model_touched = true;
    host.qc_state_mut().selected_model = selection.clone();
    let Some(chat) = host.qc_state().chat.clone() else { return };
    let kept = (chat.provider_id == provider_id && chat.model == model).then_some(chat.thinking_level).flatten();
    match host.qc_set_chat_model(&chat.id, provider_id, model, kept.as_deref()) {
        PendingModelSaveOutcome::Immediate(result) => finish_model_save(host, result),
        PendingModelSaveOutcome::Pending => host.qc_state_mut().pending_model_save = Some(selection),
    }
}

/// `settings:setAgentSlider` from the popover.
pub fn save_models_slider<H: QuickChatHost>(host: &mut H, next: &AgentSliderSettings) -> Result<(), String> {
    let result = match host.qc_set_agent_slider(quick_chat_slider(next)) {
        PendingSliderSaveOutcome::Immediate(result) => result.map(|_| ()),
        PendingSliderSaveOutcome::Pending => Ok(()),
    };
    host.qc_refresh_models();
    result
}

/// `seedAgentSliderIfAbsent` from Quick Chat's popover: the first-run slider around its pick.
pub fn seed_models_slider<H: QuickChatHost>(
    host: &mut H,
    provider_id: &str,
    model: &str,
    thinking_level: Option<&str>,
    levels: &[&'static str],
) -> Result<(), String> {
    if host.qc_models().slider.is_some() {
        return Ok(());
    }
    let selection = aiden_composer_core::agent_slider::AgentSliderSeedSelection {
        provider_id: provider_id.to_owned(),
        model: model.to_owned(),
        thinking_level: thinking_level.map(str::to_owned),
    };
    let seeded = aiden_composer_core::agent_slider::seed_agent_slider(
        &selection,
        levels,
        aiden_composer_core::agent_slider::random_stop_id,
    )
    .map_err(|error| error.0)?;
    let view = AgentSliderSettings {
        stops: seeded
            .stops
            .iter()
            .map(|s| AgentSliderStop {
                id: s.id.clone(),
                label: s.label.clone(),
                provider_id: s.provider_id.clone(),
                model: s.model.clone(),
                thinking_level: s.thinking_level.clone(),
            })
            .collect(),
        home_stop_id: seeded.home_stop_id.clone(),
    };
    save_models_slider(host, &view)
}

/// The popover's stop reassignment: save the slider, then (once the save lands) move the pick
/// to the stop. Send waits on `selection_saving` meanwhile (`onSavingChange`).
pub fn reassign_models_stop<H: QuickChatHost>(
    host: &mut H,
    next: &AgentSliderSettings,
    provider_id: &str,
    model: &str,
    thinking_level: Option<&str>,
) -> Result<(), String> {
    let stop_id = next
        .stops
        .iter()
        .find(|s| {
            s.provider_id.as_deref() == Some(provider_id)
                && s.model.as_deref() == Some(model)
                && s.thinking_level.as_deref() == thinking_level
        })
        .map(|s| s.id.clone())
        .unwrap_or_default();
    host.qc_state_mut().selection_saving = true;
    host.qc_state_mut().pending_stop_reassignment = Some(PendingStopReassignment {
        stop_id,
        provider_id: provider_id.to_owned(),
        model: model.to_owned(),
        thinking_level: thinking_level.map(str::to_owned),
    });
    let outcome = host.qc_set_agent_slider(quick_chat_slider(next));
    host.qc_refresh_models();
    match outcome {
        PendingSliderSaveOutcome::Immediate(result) => {
            let error = result.as_ref().err().cloned();
            finish_slider_reassignment(host, result);
            error.map_or(Ok(()), Err)
        }
        PendingSliderSaveOutcome::Pending => Ok(()),
    }
}

/// `onOpenChange` of the model popover (`reportPopover`): the starter window grows to
/// `starter-popover` while a picker is open and shrinks back once none is.
pub fn model_popover_open_changed<H: QuickChatHost>(host: &mut H, open: bool) {
    if host.qc_state().stage != QuickChatStage::Starter {
        return;
    }
    if open {
        host.qc_state_mut().target_popover_open = false;
        host.qc_state_mut().starter_popover_active = true;
        host.qc_state_mut().window_mode = QuickChatWindowMode::StarterPopover;
        host.qc_set_mode(QuickChatWindowMode::StarterPopover);
    } else if !host.qc_state().target_popover_open {
        host.qc_state_mut().starter_popover_active = false;
        host.qc_state_mut().window_mode = QuickChatWindowMode::Starter;
        host.qc_set_mode(QuickChatWindowMode::Starter);
    }
}

/// Closes the model popover without moving focus (`closeSignal`, a target-chip open).
pub fn close_model_popover<H: QuickChatHost>(host: &mut H) {
    let ui = &mut host.qc_state_mut().models_ui.popover;
    ui.open = false;
    ui.view = aiden_feature_models::PopoverView::Slider;
    ui.list.preview = None;
}
