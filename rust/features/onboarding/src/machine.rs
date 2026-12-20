//! The onboarding state machine (`OnboardingFlow`'s handlers): load, Next, Back, Set up
//! later, confirming a connection and finishing. Each step that moves resets the scroll area and
//! focuses the new step's heading.

use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, SatisfiedStep, onboarding_step_index};
use rune::Tx;

use crate::host::{Connected, OnboardingHost, ProvidersState};

/// The name field's limit (`maxLength={80}`).
pub const NAME_MAX_CHARS: usize = 80;

/// A visible step (`visibleSteps`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Profile,
    Provider,
    Tour,
}

/// The steps in order.
pub const STEPS: [Step; 3] = [Step::Profile, Step::Provider, Step::Tour];

impl Step {
    /// `stepLabels`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Profile => "Your name",
            Self::Provider => "Connect AI",
            Self::Tour => "Finish setup",
        }
    }

    /// The step's id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Provider => "provider",
            Self::Tour => "tour",
        }
    }
}

/// Messages the machine shows.
pub mod copy {
    pub const GOOGLE_ACCESS_FAILED: &str = "Couldn’t save Google chat access.";
    pub const GOOGLE_UNREADABLE: &str = "Couldn’t read the saved Google connection.";
    pub const NO_CHAT_MODEL: &str =
        "This connection has no available chat model. Check model visibility and chat access in Settings → Providers.";
    pub const PROFILE_FAILED: &str = "Couldn't save your profile name.";
    pub const CONNECTION_SAVE_FAILED: &str = "Couldn’t save the connection. Choose it again to retry.";
    pub const FINISH_FAILED: &str = "Aiden couldn't finish onboarding.";
    pub const USAGE_SAVE_FAILED: &str = "Aiden could not save the usage data setting.";
}

/// The scroll area and step heading keys (see [`crate::view`]).
pub const SCROLL_KEY: &str = "onboarding-scroll";

/// The heading key of a step.
pub fn heading_key(step: Step) -> String {
    format!("onboarding-heading-{}", step.id())
}

/// The visible step.
pub fn step<H: OnboardingHost>(host: &H) -> Step {
    STEPS[host.onboarding_ui().index.min(STEPS.len() - 1)]
}

/// The name as entered, held to [`NAME_MAX_CHARS`].
pub fn name<H: OnboardingHost>(host: &H) -> String {
    host.onboarding_ui().name.text.chars().take(NAME_MAX_CHARS).collect()
}

/// `canContinue`.
pub fn can_continue<H: OnboardingHost>(host: &H) -> bool {
    let ui = host.onboarding_ui();
    ui.state_ready
        && match step(host) {
            Step::Profile => !name(host).trim().is_empty(),
            Step::Provider => ui.connected.is_some(),
            Step::Tour => !ui.creating_bot,
        }
}

/// Main's state arrived (`loadOnboarding`): opens at the first unsatisfied step when
/// incomplete, or closes when already completed/deferred.
pub fn loaded<H: OnboardingHost>(host: &mut H, snapshot: Result<OnboardingSnapshot, String>) {
    match snapshot {
        Ok(snapshot) => {
            let next_open = snapshot.state.outcome == OnboardingOutcome::Incomplete;
            let bots_cap = host.feature_capabilities().is_some_and(|c| c.bots);
            // Only a first run that is still open can reach the Bots step; completed launches or
            // hosts without the Bots capability never read the Bot store here.
            let bots_visible = next_open && bots_cap && host.bots_list_is_empty().unwrap_or(false);
            let ui = host.onboarding_ui_mut();
            ui.open = next_open;
            ui.first_bot_shown = bots_visible && snapshot.state.last_satisfied_step != SatisfiedStep::Bots;
            ui.first_bot = crate::bots_step::FirstBotState::Idle;
            ui.started_bot_id = None;
            ui.first_bot_access = None;
            ui.creating_bot = false;
            ui.index = onboarding_step_index(&snapshot);
            ui.provider_skipped = snapshot.state.selected_provider_id.is_none()
                && snapshot.state.last_satisfied_step == SatisfiedStep::Bots;
            // A new load starts over: nothing chosen in an earlier run may reach this one's finish.
            ui.attempt += 1;
            ui.connected = None;
            ui.provider_error = None;
            ui.google_scope_dialog = None;
            ui.ready_provider_id = snapshot.state.selected_provider_id.clone();
            ui.snapshot_provider_id = snapshot.state.selected_provider_id;
            ui.state_ready = true;
            ui.load_error = None;
            host.provider_route_reset(true);
        }
        Err(message) => host.onboarding_ui_mut().load_error = Some(message),
    }
}

/// Reopens onboarding (`aiden:show-onboarding`), hiding any visible one-time usage-data notice.
pub fn reopen<H: OnboardingHost>(host: &mut H) {
    let ui = host.onboarding_ui_mut();
    ui.open = true;
}

/// Whether the initial main-process onboarding check is still in flight
/// (`data-onboarding-checking='true'`).
pub fn is_checking<H: OnboardingHost>(host: &H) -> bool {
    let ui = host.onboarding_ui();
    !ui.state_ready && ui.load_error.is_none()
}

/// Whether onboarding is currently active (either checking or open: `data-onboarding-active='true'`).
pub fn is_active<H: OnboardingHost>(host: &H) -> bool {
    is_checking(host) || host.onboarding_ui().open
}

/// Answers the one-time usage-data notice (`"ok"` or `"turn-off"`).
pub fn answer_usage_notice<H: OnboardingHost>(host: &mut H, choice: &str) {
    host.onboarding_ui_mut().notice_answered = true;
    if host.mark_usage_notice_choice(choice).is_err() && choice == "turn-off" {
        host.toast_error(copy::USAGE_SAVE_FAILED, None);
    }
}

fn go_to<H: OnboardingHost>(host: &mut H, index: usize, tx: &mut Tx) {
    host.onboarding_ui_mut().index = index;
    host.provider_route_reset(false);
    tx.scroll_to_instant(SCROLL_KEY, 0.0, 0.0);
    tx.focus(heading_key(STEPS[index.min(STEPS.len() - 1)]), false);
}

/// Back: the previous step (a new connection attempt starts over).
pub fn back<H: OnboardingHost>(host: &mut H, tx: &mut Tx) {
    let ui = host.onboarding_ui();
    if !ui.state_ready || ui.index == 0 || ui.saving || ui.creating_bot {
        return;
    }
    let index = ui.index - 1;
    host.onboarding_ui_mut().attempt += 1;
    go_to(host, index, tx);
}

/// Set up later: skip the provider step.
pub fn skip_provider<H: OnboardingHost>(host: &mut H, tx: &mut Tx) {
    let ui = host.onboarding_ui_mut();
    if !ui.state_ready || ui.saving {
        return;
    }
    ui.attempt += 1;
    ui.connected = None;
    ui.provider_skipped = true;
    ui.ready_provider_id = None;
    go_to(host, 2, tx);
}

/// Use this connection: confirms a provider with a usable chat model.
pub fn use_connection<H: OnboardingHost>(host: &mut H, provider: &Provider) {
    if host.onboarding_ui().saving {
        return;
    }
    match host.available_chat_model(provider) {
        Some(model) => {
            let ui = host.onboarding_ui_mut();
            ui.provider_skipped = false;
            ui.provider_error = None;
            ui.connected = Some(Connected { id: provider.id.clone(), label: provider.label.clone(), model });
            host.provider_route_reset(false);
        }
        None => host.onboarding_ui_mut().provider_error = Some(copy::NO_CHAT_MODEL.to_owned()),
    }
}

/// `settings:setGeminiUsageScope`'s voice-only choice.
pub const TRANSCRIPTION_ONLY: &str = "transcription_only";
/// `settings:setGeminiUsageScope`'s choice that adds Google chat models.
pub const MODELS_AND_TRANSCRIPTION: &str = "models_and_transcription";

/// Google has a key, but the person only allowed transcription (`needsGoogleChatAccess`).
pub fn needs_google_chat_access<H: OnboardingHost>(host: &H, provider: &Provider) -> bool {
    provider.id == "google"
        && provider.has_key
        && host.onboarding_gemini_usage_scope().as_deref() == Some(TRANSCRIPTION_ONLY)
}

/// Finish connection / Review chat access (`repairConnection`).
pub fn repair_connection<H: OnboardingHost>(host: &mut H, provider: &Provider, tx: &mut Tx) {
    if host.onboarding_ui().saving {
        return;
    }
    if needs_google_chat_access(host, provider) {
        host.onboarding_ui_mut().google_scope_dialog = Some(TRANSCRIPTION_ONLY.to_owned());
    } else {
        host.onboarding_ui_mut().provider_error = None;
        host.repair_connection(provider, tx);
    }
}

/// A provider's key or sign-in was saved from onboarding (`BuiltinProviderEditor`'s `onSaved`):
/// Google without chat access asks for it first, and every other provider is confirmed. The app
/// calls this with the provider as re-read from the store.
pub fn provider_connected<H: OnboardingHost>(host: &mut H, provider: &Provider) {
    if provider.id == "google" && host.onboarding_gemini_usage_scope().as_deref() == Some(TRANSCRIPTION_ONLY) {
        host.onboarding_ui_mut().google_scope_dialog = Some(TRANSCRIPTION_ONLY.to_owned());
    } else {
        use_connection(host, provider);
    }
}

/// Save Gemini access. Choosing transcription alone saves and closes; only Models + transcription
/// confirms Google for chat. A failure stays in the dialog, so the choice can be retried.
pub fn save_google_scope<H: OnboardingHost>(host: &mut H) {
    let ui = host.onboarding_ui_mut();
    let Some(scope) = ui.google_scope_dialog.clone().filter(|_| !ui.saving) else { return };
    ui.provider_error = None;
    if let Err(message) = host.set_gemini_usage_scope(&scope) {
        host.onboarding_ui_mut().provider_error =
            Some(if message.is_empty() { copy::GOOGLE_ACCESS_FAILED.to_owned() } else { message });
        return;
    }
    if scope == MODELS_AND_TRANSCRIPTION {
        let google = match host.onboarding_providers() {
            ProvidersState::Ready(list) => list.into_iter().find(|provider| provider.id == "google"),
            _ => None,
        };
        match google {
            Some(google) => use_connection(host, &google),
            None => host.onboarding_ui_mut().provider_error = Some(copy::GOOGLE_UNREADABLE.to_owned()),
        }
        if host.onboarding_ui().provider_error.is_some() {
            return;
        }
    }
    host.onboarding_ui_mut().google_scope_dialog = None;
}

/// Choose another connection.
pub fn choose_another<H: OnboardingHost>(host: &mut H) {
    host.onboarding_ui_mut().connected = None;
    host.provider_route_reset(true);
}

/// The usage-data switch.
pub fn set_usage_data<H: OnboardingHost>(host: &mut H, enabled: bool) {
    if host.usage_data().is_none_or(|s| s.env_disabled) {
        return;
    }
    if host.set_usage_data_enabled(enabled).is_err() {
        host.toast_error(copy::USAGE_SAVE_FAILED, None);
    }
}

/// Next / Continue setup / Start using Aiden.
pub fn next<H: OnboardingHost>(host: &mut H, tx: &mut Tx) {
    if !can_continue(host) || host.onboarding_ui().saving {
        return;
    }
    host.onboarding_ui_mut().saving = true;
    match step(host) {
        Step::Profile => {
            let name = name(host);
            let result =
                host.save_profile_name(&name).and_then(|()| host.set_onboarding_progress(SatisfiedStep::Profile, None));
            match result {
                Ok(snapshot) => {
                    host.onboarding_ui_mut().snapshot_provider_id = snapshot.state.selected_provider_id;
                    host.onboarding_ui_mut().saving = false;
                    go_to(host, 1, tx);
                }
                Err(message) => {
                    host.onboarding_ui_mut().saving = false;
                    host.toast_error(if message.is_empty() { copy::PROFILE_FAILED } else { &message }, None);
                }
            }
        }
        Step::Provider => {
            let Some(connected) = host.onboarding_ui().connected.clone() else { return };
            match host.set_onboarding_progress(SatisfiedStep::Provider, Some(&connected.id)) {
                Ok(snapshot) => {
                    let ui = host.onboarding_ui_mut();
                    ui.snapshot_provider_id = snapshot.state.selected_provider_id;
                    ui.ready_provider_id = Some(connected.id.clone());
                    ui.saving = false;
                    host.persist_model_selection(&connected.id, &connected.model);
                    // First run: build the Agent Slider around the model just connected.
                    host.seed_agent_slider_for_model(&connected.id, &connected.model);
                    go_to(host, 2, tx);
                }
                Err(message) => {
                    let ui = host.onboarding_ui_mut();
                    ui.provider_error =
                        Some(if message.is_empty() { copy::CONNECTION_SAVE_FAILED.to_owned() } else { message });
                    ui.connected = None;
                    ui.saving = false;
                }
            }
        }
        Step::Tour => finish(host, tx),
    }
}

fn finish<H: OnboardingHost>(host: &mut H, tx: &mut Tx) {
    let ui = host.onboarding_ui();
    let selected = if ui.provider_skipped {
        None
    } else {
        ui.ready_provider_id.clone().or_else(|| ui.snapshot_provider_id.clone())
    };
    // Finishing counts as seeing the usage-data row only when it showed the switch on.
    if host.usage_data().is_some_and(|s| s.shown_enabled()) {
        // `.catch(() => undefined)`: a failed acknowledgement never blocks finishing.
        host.mark_usage_notice_shown().ok();
    }
    let outcome = if host.onboarding_ui().provider_skipped || selected.is_none() {
        OnboardingOutcome::Deferred
    } else {
        OnboardingOutcome::Completed
    };
    match host.set_onboarding_outcome(outcome, selected.as_deref()) {
        Ok(_) => {
            let (started_bot_id, first_bot_access) = {
                let ui = host.onboarding_ui_mut();
                ui.saving = false;
                ui.open = false;
                (ui.started_bot_id.take(), ui.first_bot_access.take())
            };
            if let Some(bot_id) = started_bot_id {
                host.open_bot_chat(&bot_id);
                if let Some(access) = first_bot_access {
                    crate::bots_step::accept_first_bot_access(host, &bot_id, access);
                }
            }
            host.onboarding_closed(tx);
        }
        Err(message) => {
            host.onboarding_ui_mut().saving = false;
            host.toast_error(if message.is_empty() { copy::FINISH_FAILED } else { &message }, None);
        }
    }
}
