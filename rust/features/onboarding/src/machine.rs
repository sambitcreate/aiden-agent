//! The onboarding state machine (`OnboardingFlow`'s handlers): load, Next, Back, Set up
//! later, confirming a connection and finishing. Each step that moves resets the scroll area and
//! focuses the new step's heading.

use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, SatisfiedStep, onboarding_step_index};
use rune::Tx;

use crate::host::{Connected, OnboardingHost};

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
            Step::Tour => true,
        }
}

/// Main's state arrived (`loadOnboarding`): opens at the first unsatisfied step when
/// incomplete, or closes when already completed/deferred.
pub fn loaded<H: OnboardingHost>(host: &mut H, snapshot: Result<OnboardingSnapshot, String>) {
    let ui = host.onboarding_ui_mut();
    match snapshot {
        Ok(snapshot) => {
            ui.open = snapshot.state.outcome == OnboardingOutcome::Incomplete;
            ui.index = onboarding_step_index(&snapshot);
            ui.snapshot_provider_id = snapshot.state.selected_provider_id;
            ui.state_ready = true;
            ui.load_error = None;
        }
        Err(message) => ui.load_error = Some(message),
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
    tx.scroll_to_instant(SCROLL_KEY, 0.0, 0.0);
    tx.focus(heading_key(STEPS[index.min(STEPS.len() - 1)]), false);
}

/// Back: the previous step (a new connection attempt starts over).
pub fn back<H: OnboardingHost>(host: &mut H, tx: &mut Tx) {
    let ui = host.onboarding_ui();
    if !ui.state_ready || ui.index == 0 || ui.saving {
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
        }
        None => host.onboarding_ui_mut().provider_error = Some(copy::NO_CHAT_MODEL.to_owned()),
    }
}

/// Choose another connection.
pub fn choose_another<H: OnboardingHost>(host: &mut H) {
    host.onboarding_ui_mut().connected = None;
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
            let ui = host.onboarding_ui_mut();
            ui.saving = false;
            ui.open = false;
            host.onboarding_closed(tx);
        }
        Err(message) => {
            host.onboarding_ui_mut().saving = false;
            host.toast_error(if message.is_empty() { copy::FINISH_FAILED } else { &message }, None);
        }
    }
}
