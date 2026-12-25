//! The onboarding state machine (`OnboardingFlow`'s handlers): load, Next, Back, Set up
//! later, confirming a connection and finishing. Each step that moves resets the scroll area and
//! focuses the new step's heading.

use aiden_provider_prefs::types::Provider;
use aiden_settings_core::onboarding::{OnboardingOutcome, OnboardingSnapshot, SatisfiedStep, onboarding_step_index};
use rune::Tx;

use crate::bots_step::FirstBotNotice;
use crate::host::{
    BotAccessDisclosure, Connected, InlineAuthEvent, InlineAuthQuestion, InlineBuiltinAuth, LocalServerModels,
    OnboardingEndpointDiscovery, OnboardingHost, OnboardingWorkspaceSummary, PendingOnboardingRequest, ProvidersState,
    StarterWorkspaceApprovalPatch, StarterWorkspaceSafetyChoice, ValidatedHostedKey,
};
use crate::provider::{
    DiscoveryResult, OnboardingProviderChoice, discovered_default_model, fields_after_provider_choice_change,
    is_onboarding_builtin_provider_ready, make_onboarding_provider,
};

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
    /// `stepLabels` (`Identity & Theme`, `Connect AI`, `Project & Safety`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Profile => "Identity & Theme",
            Self::Provider => "Connect AI",
            Self::Tour => "Project & Safety",
        }
    }

    /// The step's id (`profile`, `provider`, `workspace`).
    pub const fn id(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Provider => "provider",
            Self::Tour => "workspace",
        }
    }
}

/// Messages the machine shows (verbatim from `origin/main` `#1047`).
pub mod copy {
    pub const GOOGLE_ACCESS_FAILED: &str = "Couldn’t save Google chat access.";
    pub const NO_CHAT_MODEL: &str =
        "This connection has no available chat model. Check model visibility and chat access in Settings → Providers.";
    pub const PROFILE_FAILED: &str = "Couldn't save your profile name.";
    pub const FINISH_FAILED: &str = "Aiden couldn't finish onboarding.";
    pub const USAGE_SAVE_FAILED: &str = "Aiden could not save the usage data setting.";
    pub const BOT_REVIEW_FIRST_KEPT: &str = "You chose earlier to review a Bot’s access first, and Start using Aiden keeps that choice. You can give a Bot more access any time in its Settings tab.";
    pub const BOT_ACCESS_SAVE_FAILED: &str = "Aiden couldn’t save Bot access. You can set it when you make a Bot.";
    pub const NO_SERVER_MODELS: &str = "No models were returned by this server.";
    pub const KEY_VERIFY_FAILED: &str = "Couldn’t validate that API key.";
    pub const SERVER_CHECK_FAILED: &str = "Couldn’t reach that model server.";
}

/// Converts a Step 3 safety choice to the workspace patch written on finish
/// (`starterWorkspaceApprovalPatch`).
#[must_use]
pub const fn starter_workspace_approval_patch(choice: StarterWorkspaceSafetyChoice) -> StarterWorkspaceApprovalPatch {
    match choice {
        StarterWorkspaceSafetyChoice::ChatOnly => {
            StarterWorkspaceApprovalPatch { approval_mode: None, permission: "none" }
        }
        StarterWorkspaceSafetyChoice::Auto => {
            StarterWorkspaceApprovalPatch { approval_mode: Some("auto"), permission: "ask" }
        }
        StarterWorkspaceSafetyChoice::Ask => {
            StarterWorkspaceApprovalPatch { approval_mode: Some("ask"), permission: "ask" }
        }
        StarterWorkspaceSafetyChoice::Never => {
            StarterWorkspaceApprovalPatch { approval_mode: Some("never"), permission: "ask" }
        }
    }
}

/// Derives the initial Step 3 safety selection from an existing workspace and whether it was
/// already customized (`initialStarterSafetyChoice`).
#[must_use]
pub fn initial_starter_safety_choice(
    workspace: Option<&OnboardingWorkspaceSummary>,
) -> (StarterWorkspaceSafetyChoice, bool) {
    let Some(ws) = workspace else {
        return (StarterWorkspaceSafetyChoice::Auto, false);
    };
    if ws.permission == "none" {
        return (StarterWorkspaceSafetyChoice::ChatOnly, true);
    }
    if let Some(mode) = ws.approval_mode.as_deref().and_then(StarterWorkspaceSafetyChoice::parse)
        && mode != StarterWorkspaceSafetyChoice::ChatOnly
    {
        return (mode, true);
    }
    if ws.permission == "full" {
        return (StarterWorkspaceSafetyChoice::Never, true);
    }
    (StarterWorkspaceSafetyChoice::Auto, false)
}

/// Effective Step 3 safety choice (`effectiveSafetyChoice`).
#[must_use]
pub fn effective_safety_choice<H: OnboardingHost>(host: &H) -> StarterWorkspaceSafetyChoice {
    let ui = host.onboarding_ui();
    if ui.safety_touched {
        return ui.safety_choice;
    }
    let active = host.active_onboarding_workspace();
    let target = ui.picked_workspace.as_ref().or(active.as_ref());
    initial_starter_safety_choice(target).0
}

/// Derives Step 3's B-43 Bot access disclosure from `bots:getAccessNotice`.
/// Fails closed on `Err`: never claims Full access when the notice cannot be read or when
/// `customize_first` (review-first) was chosen.
#[must_use]
pub fn bot_access_disclosure_from_notice(result: Result<&FirstBotNotice, &str>) -> BotAccessDisclosure {
    match result {
        Err(_) => BotAccessDisclosure::Unknown,
        Ok(notice) if notice.accepted_decision.as_deref() == Some("customize_first") => {
            BotAccessDisclosure::ReviewFirst
        }
        Ok(_) => BotAccessDisclosure::Full,
    }
}

/// Refreshes Step 3's B-43 Bot access disclosure from `first_bot_access_notice()` when the host
/// supports Bots.
pub fn refresh_bot_access_disclosure<H: OnboardingHost>(host: &mut H) {
    if !host.feature_capabilities().is_some_and(|c| c.bots) {
        host.onboarding_ui_mut().bot_access_disclosure = None;
        return;
    }
    let notice = host.first_bot_access_notice();
    let disclosure = match &notice {
        Ok(n) => bot_access_disclosure_from_notice(Ok(n)),
        Err(err) => bot_access_disclosure_from_notice(Err(err.as_str())),
    };
    host.onboarding_ui_mut().bot_access_disclosure = Some(disclosure);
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

/// Finds the currently selected built-in provider card, if any.
pub fn selected_builtin_provider<H: OnboardingHost>(host: &H) -> Option<Provider> {
    let id = host.onboarding_ui().builtin_choice_id.as_deref()?;
    match host.onboarding_providers() {
        ProvidersState::Ready(list) => list.into_iter().find(|p| p.id == id),
        _ => None,
    }
}

/// Finds a ready ChatGPT / OpenAI sign-in connection (`openai-codex` or signed-in `openai`).
pub fn chatgpt_ready_provider<H: OnboardingHost>(host: &H) -> Option<(Provider, String)> {
    let ProvidersState::Ready(list) = host.onboarding_providers() else {
        return None;
    };
    if let Some(codex) = list.iter().find(|p| p.id == "openai-codex")
        && let Some(model) = host.available_chat_model(codex)
    {
        return Some((codex.clone(), model));
    }
    if let Some(openai) = list.iter().find(|p| p.id == "openai" && p.is_builtin == Some(true))
        && (openai.has_key || openai.can_logout == Some(true))
        && let Some(model) = host.available_chat_model(openai)
    {
        return Some((openai.clone(), model));
    }
    None
}

/// Non-reversible 64-bit FNV-1a fingerprint used to detect edits to an inline API key without
/// retaining a second copy of the secret.
#[must_use]
pub fn api_key_fingerprint(key: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.trim().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Returns the verified hosted provider when it matches `choice` and the current inline key text.
#[must_use]
pub fn active_validated_hosted(
    ui: &crate::host::OnboardingUi,
    choice: OnboardingProviderChoice,
) -> Option<&ValidatedHostedKey> {
    let validated = ui.validated_hosted.as_ref().filter(|v| v.choice == choice)?;
    let trimmed = ui.api_key.text.trim();
    (!trimmed.is_empty() && api_key_fingerprint(trimmed) == validated.key_fingerprint).then_some(validated)
}

/// Returns the reachable server summary when it matches `choice` and the current URL text.
#[must_use]
pub fn active_local_server_models(
    ui: &crate::host::OnboardingUi,
    choice: OnboardingProviderChoice,
) -> Option<&LocalServerModels> {
    ui.local_server_models.as_ref().filter(|m| m.choice == choice && m.base_url == ui.base_url.text.trim())
}

fn step2_input_fingerprint(ui: &crate::host::OnboardingUi) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |s: &str| {
        for byte in s.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };
    feed(&ui.api_key.text);
    feed(&ui.base_url.text);
    if let Some(auth) = &ui.inline_auth {
        feed(&auth.input.text);
    }
    hash
}

fn set_input_bound_error(ui: &mut crate::host::OnboardingUi, message: String) {
    ui.provider_error = Some(message);
    ui.provider_error_fingerprint = Some(step2_input_fingerprint(ui));
}

fn clear_provider_error(ui: &mut crate::host::OnboardingUi) {
    ui.provider_error = None;
    ui.provider_error_fingerprint = None;
}

/// Returns the active Step 2 provider error, clearing stale input-bound errors as soon as the
/// person edits the key or server address.
#[must_use]
pub fn active_provider_error(ui: &crate::host::OnboardingUi) -> Option<&str> {
    let err = ui.provider_error.as_deref()?;
    if let Some(fp) = ui.provider_error_fingerprint
        && fp != step2_input_fingerprint(ui)
    {
        return None;
    }
    Some(err)
}

/// `canContinue` (`#1047` `onboarding-flow.tsx`).
pub fn can_continue<H: OnboardingHost>(host: &H) -> bool {
    let ui = host.onboarding_ui();
    ui.state_ready
        && match step(host) {
            Step::Profile => !name(host).trim().is_empty(),
            Step::Provider => {
                if ui.connected.is_some() {
                    return true;
                }
                let gemini_scope = host.onboarding_gemini_usage_scope();
                if let Some(builtin) = selected_builtin_provider(host) {
                    let model = host.available_chat_model(&builtin);
                    return is_onboarding_builtin_provider_ready(&builtin, model.as_deref(), gemini_scope.as_deref());
                }
                match ui.provider_choice {
                    Some(OnboardingProviderChoice::OpenAiSignIn) => chatgpt_ready_provider(host).is_some(),
                    Some(choice @ (OnboardingProviderChoice::Anthropic | OnboardingProviderChoice::OpenAiKey)) => {
                        let validated = active_validated_hosted(ui, choice)
                            .is_some_and(|v| host.available_chat_model(&v.provider).is_some());
                        validated || !ui.api_key.text.trim().is_empty()
                    }
                    Some(OnboardingProviderChoice::LmStudio | OnboardingProviderChoice::Ollama) => true,
                    Some(OnboardingProviderChoice::Tailscale) => !ui.base_url.text.trim().is_empty(),
                    Some(OnboardingProviderChoice::Custom) => ui
                        .saved_custom_provider
                        .as_ref()
                        .is_some_and(|provider| host.available_chat_model(provider).is_some()),
                    None => false,
                }
            }
            Step::Tour => !ui.creating_bot && !ui.picking_folder,
        }
}

/// Dynamic explanation shown beside a disabled Continue button on Step 2 (`nextBlockedReason`).
pub fn next_blocked_reason<H: OnboardingHost>(host: &H) -> Option<String> {
    let ui = host.onboarding_ui();
    if !ui.state_ready || step(host) != Step::Provider || can_continue(host) {
        return None;
    }
    if let Some(builtin) = selected_builtin_provider(host) {
        if needs_google_chat_access(host, &builtin) {
            return Some("Review Google Gemini chat access to continue.".to_owned());
        }
        return Some(format!("Finish connecting {} to continue.", builtin.label));
    }
    match ui.provider_choice {
        Some(OnboardingProviderChoice::OpenAiSignIn) => {
            Some("Sign in with ChatGPT to continue, or choose another connection.".to_owned())
        }
        Some(OnboardingProviderChoice::Anthropic | OnboardingProviderChoice::OpenAiKey) => {
            Some("Paste an API key to continue.".to_owned())
        }
        Some(OnboardingProviderChoice::Tailscale) => Some("Enter the Tailscale server URL to continue.".to_owned()),
        Some(OnboardingProviderChoice::Custom) => Some("Configure and save a custom provider to continue.".to_owned()),
        _ => Some("Choose a model connection to continue.".to_owned()),
    }
}

/// Primary footer button label (`primaryButtonLabel` in `#1047`).
pub fn primary_button_label<H: OnboardingHost>(host: &H) -> &'static str {
    let ui = host.onboarding_ui();
    let current = step(host);
    if ui.discovering
        && matches!(ui.provider_choice, Some(OnboardingProviderChoice::Anthropic | OnboardingProviderChoice::OpenAiKey))
    {
        "Validating key…"
    } else if ui.discovering {
        "Discovering models…"
    } else if ui.saving && current == Step::Provider {
        "Connecting…"
    } else if current == Step::Tour {
        "Start using Aiden"
    } else {
        "Continue"
    }
}

fn clear_inline_provider_state(ui: &mut crate::host::OnboardingUi) {
    ui.provider_choice = None;
    ui.builtin_choice_id = None;
    ui.api_key = rune::TextEdit::default().secure();
    ui.api_key_focused = false;
    ui.base_url = rune::TextEdit::new("");
    ui.base_url_focused = false;
    ui.discovering = false;
    ui.checking_server = false;
    ui.validated_hosted = None;
    ui.local_server_models = None;
    ui.saved_custom_provider = None;
    ui.inline_auth = None;
    ui.pending_request = None;
}

/// Cancels any active inline built-in OAuth session cleanly.
pub fn cancel_active_inline_auth<H: OnboardingHost>(host: &mut H) {
    let active_oauth =
        host.onboarding_ui().inline_auth.as_ref().filter(|a| a.method_type == "oauth").map(|a| a.provider_id.clone());
    if let Some(pid) = active_oauth {
        host.cancel_onboarding_builtin_auth(&pid);
    }
    let ui = host.onboarding_ui_mut();
    ui.inline_auth = None;
    if matches!(
        ui.pending_request,
        Some(PendingOnboardingRequest::BuiltinKey { .. } | PendingOnboardingRequest::BuiltinOAuth { .. })
    ) {
        ui.pending_request = None;
    }
}

/// Selects (or toggles off) a top-level Step 2 provider choice (`selectProviderChoice`).
pub fn select_provider_choice<H: OnboardingHost>(
    host: &mut H,
    next_choice: Option<OnboardingProviderChoice>,
    tx: &mut Tx,
) {
    if host.onboarding_ui().saving {
        return;
    }
    let prev = host.onboarding_ui().provider_choice;
    let had_builtin = host.onboarding_ui().builtin_choice_id.is_some();
    if prev != next_choice || had_builtin {
        cancel_active_inline_auth(host);
        let ui = host.onboarding_ui_mut();
        ui.attempt += 1;
        ui.checking_server = false;
        ui.discovering = false;
        ui.pending_request = None;
    }
    let (next_key, next_url) = {
        let ui = host.onboarding_ui();
        fields_after_provider_choice_change(prev, next_choice, &ui.api_key.text, &ui.base_url.text)
    };
    let ui = host.onboarding_ui_mut();
    ui.api_key = rune::TextEdit::new(next_key).secure();
    ui.base_url = rune::TextEdit::new(next_url);
    if prev != next_choice {
        ui.validated_hosted = None;
        ui.local_server_models = None;
    }
    ui.provider_choice = next_choice;
    ui.builtin_choice_id = None;
    clear_provider_error(ui);
    match next_choice {
        Some(OnboardingProviderChoice::OpenAiSignIn) => host.select_onboarding_chatgpt(),
        Some(OnboardingProviderChoice::Custom) => {
            if host.onboarding_ui().saved_custom_provider.is_none() {
                host.open_onboarding_custom_provider(None, tx);
            }
        }
        None => host.provider_route_reset(false),
        _ => {
            if prev == Some(OnboardingProviderChoice::OpenAiSignIn) {
                host.provider_route_reset(false);
            }
        }
    }
}

/// Selects a built-in provider card inline on Step 2 (Google, OpenRouter, Antigravity, or More…).
pub fn select_builtin_provider<H: OnboardingHost>(host: &mut H, provider_id: &str) {
    if host.onboarding_ui().saving {
        return;
    }
    let prev_choice = host.onboarding_ui().provider_choice;
    let already_selected = host.onboarding_ui().builtin_choice_id.as_deref() == Some(provider_id);
    if !already_selected || prev_choice.is_some() {
        cancel_active_inline_auth(host);
        let ui = host.onboarding_ui_mut();
        ui.attempt += 1;
        ui.checking_server = false;
        ui.discovering = false;
        ui.pending_request = None;
    }
    let ui = host.onboarding_ui_mut();
    ui.provider_choice = None;
    ui.api_key = rune::TextEdit::default().secure();
    ui.base_url = rune::TextEdit::new("");
    ui.validated_hosted = None;
    ui.local_server_models = None;
    ui.builtin_choice_id = Some(provider_id.to_owned());
    clear_provider_error(ui);
    if prev_choice == Some(OnboardingProviderChoice::OpenAiSignIn) {
        host.provider_route_reset(false);
    }
    if matches!(provider_id, "antigravity" | "google-antigravity") {
        host.request_onboarding_harness_status(provider_id);
    }
}

/// Starts inline validation of an Anthropic or OpenAI API key (`validateHostedApiKey`).
pub fn validate_hosted_api_key<H: OnboardingHost>(
    host: &mut H,
    choice: OnboardingProviderChoice,
    advance_on_success: bool,
) {
    let Some(provider_id) = choice.hosted_provider_id() else { return };
    let key = host.onboarding_ui().api_key.text.trim().to_owned();
    if key.is_empty() || host.onboarding_ui().saving || host.onboarding_ui().discovering {
        return;
    }
    let key_fingerprint = api_key_fingerprint(&key);
    let ui = host.onboarding_ui_mut();
    ui.attempt += 1;
    ui.discovering = true;
    ui.saving = true;
    clear_provider_error(ui);
    let request_id = host.validate_onboarding_api_key(provider_id, &key);
    host.onboarding_ui_mut().pending_request =
        Some(PendingOnboardingRequest::ValidateHostedKey { request_id, choice, key_fingerprint, advance_on_success });
}

/// Starts inline `"Check server"` discovery for LM Studio, Ollama, or Tailscale (`checkEndpointServer`).
pub fn check_endpoint_server<H: OnboardingHost>(host: &mut H, choice: OnboardingProviderChoice) {
    if host.onboarding_ui().saving || host.onboarding_ui().checking_server {
        return;
    }
    let providers = match host.onboarding_providers() {
        ProvidersState::Ready(list) => list,
        _ => Vec::new(),
    };
    let base_url = host.onboarding_ui().base_url.text.clone();
    let trimmed_url = base_url.trim().to_owned();
    let Some(draft) = make_onboarding_provider(choice, &base_url, &providers) else { return };
    if draft.base_url.trim().is_empty() {
        set_input_bound_error(host.onboarding_ui_mut(), "Enter a server URL first.".to_owned());
        return;
    }
    let ui = host.onboarding_ui_mut();
    ui.attempt += 1;
    ui.checking_server = true;
    ui.local_server_models = None;
    clear_provider_error(ui);
    let request_id = host.check_onboarding_endpoint(draft);
    host.onboarding_ui_mut().pending_request =
        Some(PendingOnboardingRequest::CheckEndpoint { request_id, choice, base_url: trimmed_url });
}

/// Starts an inline auth method inside a built-in provider card (`InlineBuiltinAuthBody::onStart`).
pub fn start_builtin_auth<H: OnboardingHost>(
    host: &mut H,
    provider_id: &str,
    method_type: &str,
    method_label: &str,
    tx: &mut Tx,
) {
    if host.onboarding_ui().saving {
        return;
    }
    if matches!(provider_id, "antigravity" | "google-antigravity") && !host.onboarding_harness_ready(provider_id) {
        return;
    }
    cancel_active_inline_auth(host);
    let label = provider_label(host, provider_id);
    let ui = host.onboarding_ui_mut();
    ui.attempt += 1;
    clear_provider_error(ui);
    if method_type == "api_key" {
        ui.inline_auth = Some(InlineBuiltinAuth {
            provider_id: provider_id.to_owned(),
            method_type: method_type.to_owned(),
            method_label: method_label.to_owned(),
            input: rune::TextEdit::default().secure(),
            input_focused: true,
            question: InlineAuthQuestion::Secret,
            prompt_message: Some(format!("Paste your {method_label}")),
            prompt_placeholder: Some("Paste your API key".to_owned()),
            progress_message: None,
            auth_url: None,
            starting: false,
            responding: false,
        });
        tx.focus(crate::view::INLINE_AUTH_INPUT_KEY, false);
        tx.scroll_into_view(crate::view::INLINE_AUTH_SUBMIT_KEY);
    } else {
        ui.inline_auth = Some(InlineBuiltinAuth {
            provider_id: provider_id.to_owned(),
            method_type: method_type.to_owned(),
            method_label: method_label.to_owned(),
            input: rune::TextEdit::default(),
            progress_message: Some(format!("Starting {label} sign-in…")),
            starting: true,
            ..InlineBuiltinAuth::default()
        });
        let request_id = host.start_onboarding_builtin_oauth(provider_id, method_type, tx);
        host.onboarding_ui_mut().pending_request =
            Some(PendingOnboardingRequest::BuiltinOAuth { request_id, provider_id: provider_id.to_owned() });
    }
}

fn provider_label<H: OnboardingHost>(host: &H, provider_id: &str) -> String {
    let ProvidersState::Ready(list) = host.onboarding_providers() else { return provider_id.to_owned() };
    list.into_iter().find(|provider| provider.id == provider_id).map_or_else(|| provider_id.to_owned(), |p| p.label)
}

/// Submits the active inline built-in API key or the answer to a sign-in's question
/// (`InlineBuiltinAuthBody::onRespond`).
pub fn submit_inline_auth_input<H: OnboardingHost>(host: &mut H) {
    let Some(auth) = host.onboarding_ui().inline_auth.as_ref().filter(|auth| auth.can_submit()) else { return };
    let (provider_id, value) = (auth.provider_id.clone(), auth.input.text.trim().to_owned());
    if auth.method_type != "api_key" {
        return respond_inline_auth(host, &value);
    }
    let ui = host.onboarding_ui_mut();
    clear_provider_error(ui);
    if let Some(auth) = &mut ui.inline_auth {
        auth.responding = true;
    }
    ui.attempt += 1;
    let request_id = host.set_onboarding_builtin_key(&provider_id, &value);
    host.onboarding_ui_mut().pending_request = Some(PendingOnboardingRequest::BuiltinKey { request_id, provider_id });
}

/// `respondInlineAuth`: answers the sign-in's question with `value`.
pub fn respond_inline_auth<H: OnboardingHost>(host: &mut H, value: &str) {
    let ui = host.onboarding_ui_mut();
    clear_provider_error(ui);
    let Some(auth) = ui.inline_auth.as_mut().filter(|auth| auth.prompt_message.is_some()) else { return };
    auth.prompt_message = None;
    auth.prompt_placeholder = None;
    auth.input = rune::TextEdit::default();
    auth.progress_message = Some("Continuing sign-in…".to_owned());
    let provider_id = auth.provider_id.clone();
    // The app puts the question back when the answer did not reach the sign-in.
    host.respond_onboarding_builtin_auth(&provider_id, value);
}

/// Delivers a live sign-in's progress, page or question into the active inline card.
pub fn on_builtin_auth_event<H: OnboardingHost>(host: &mut H, event: InlineAuthEvent, tx: &mut Tx) {
    let ui = host.onboarding_ui_mut();
    let Some(auth) = ui.inline_auth.as_mut().filter(|auth| auth.provider_id == event.provider_id()) else { return };
    auth.starting = false;
    match event {
        InlineAuthEvent::Progress { message, .. } | InlineAuthEvent::Info { message, .. } => {
            auth.progress_message = Some(message);
        }
        InlineAuthEvent::AuthUrl { url, instructions, .. } => {
            auth.auth_url = Some(url);
            auth.progress_message = (!instructions.is_empty()).then_some(instructions);
        }
        InlineAuthEvent::Prompt { question, message, placeholder, .. } => {
            // A pasted redirect is a fallback for an open sign-in page; keep its link.
            if question != InlineAuthQuestion::ManualCode {
                auth.auth_url = None;
            }
            // Only a secret is hidden while it is typed.
            auth.input = rune::TextEdit::default();
            if question == InlineAuthQuestion::Secret {
                auth.input = std::mem::take(&mut auth.input).secure();
            }
            let first_option = crate::view::inline_auth_option_key(0);
            let (focus, in_view) = if matches!(question, InlineAuthQuestion::Select(_)) {
                (first_option.as_str(), first_option.as_str())
            } else {
                (crate::view::INLINE_AUTH_INPUT_KEY, crate::view::INLINE_AUTH_SUBMIT_KEY)
            };
            auth.responding = false;
            auth.question = question;
            auth.prompt_message = Some(message);
            auth.prompt_placeholder = placeholder;
            auth.progress_message = None;
            tx.focus(focus, true);
            tx.scroll_into_view(in_view);
        }
    }
}

/// Delivers the completion of an inline built-in API key save or OAuth sign-in.
pub fn on_builtin_auth_finished<H: OnboardingHost>(
    host: &mut H,
    request_id: u64,
    provider_id: &str,
    result: Result<Provider, String>,
) {
    let matches_pending = matches!(
        host.onboarding_ui().pending_request,
        Some(
            PendingOnboardingRequest::BuiltinKey { request_id: pending_id, provider_id: ref pid }
                | PendingOnboardingRequest::BuiltinOAuth { request_id: pending_id, provider_id: ref pid }
        ) if pending_id == request_id && pid == provider_id
    );
    if !matches_pending {
        return;
    }
    let ui = host.onboarding_ui_mut();
    ui.pending_request = None;
    match result {
        Ok(provider) => {
            ui.inline_auth = None;
            clear_provider_error(ui);
            let transcription_only = host.onboarding_gemini_usage_scope().as_deref() == Some(TRANSCRIPTION_ONLY);
            if !(provider.id == "google" && transcription_only) && host.available_chat_model(&provider).is_none() {
                let message = format!("{} is connected, but no chat model is available yet.", provider.label);
                set_input_bound_error(host.onboarding_ui_mut(), message);
            }
            if provider.id == "google" && transcription_only {
                host.onboarding_ui_mut().google_scope_dialog = Some(TRANSCRIPTION_ONLY.to_owned());
            }
        }
        Err(message) => {
            if let Some(auth) = &mut ui.inline_auth {
                auth.starting = false;
                auth.responding = false;
                if auth.method_type == "oauth" {
                    ui.inline_auth = None;
                }
            }
            set_input_bound_error(ui, if message.is_empty() { copy::KEY_VERIFY_FAILED.to_owned() } else { message });
        }
    }
}

/// Delivers the result of `validate_onboarding_api_key`.
pub fn on_hosted_key_validated<H: OnboardingHost>(
    host: &mut H,
    request_id: u64,
    result: Result<Provider, String>,
    tx: &mut Tx,
) {
    let Some(PendingOnboardingRequest::ValidateHostedKey {
        request_id: pending_id,
        choice,
        key_fingerprint,
        advance_on_success,
    }) = host.onboarding_ui().pending_request.clone()
    else {
        return;
    };
    if pending_id != request_id {
        return;
    }
    let ui = host.onboarding_ui_mut();
    ui.pending_request = None;
    ui.discovering = false;
    match result {
        Ok(provider) => {
            if host.available_chat_model(&provider).is_none() {
                let ui = host.onboarding_ui_mut();
                ui.validated_hosted = None;
                ui.saving = false;
                set_input_bound_error(ui, copy::NO_CHAT_MODEL.to_owned());
                return;
            }
            let ui = host.onboarding_ui_mut();
            clear_provider_error(ui);
            ui.validated_hosted = Some(ValidatedHostedKey { choice, provider: provider.clone(), key_fingerprint });
            if advance_on_success {
                commit_provider_and_advance(host, &provider, tx);
            } else {
                ui.saving = false;
            }
        }
        Err(message) => {
            ui.saving = false;
            set_input_bound_error(ui, if message.is_empty() { copy::KEY_VERIFY_FAILED.to_owned() } else { message });
        }
    }
}

/// Delivers the result of `check_onboarding_endpoint`.
pub fn on_endpoint_discovered<H: OnboardingHost>(
    host: &mut H,
    request_id: u64,
    result: Result<OnboardingEndpointDiscovery, String>,
    _tx: &mut Tx,
) {
    let pending = host.onboarding_ui().pending_request.clone();
    match pending {
        Some(PendingOnboardingRequest::CheckEndpoint { request_id: pending_id, choice, base_url })
            if pending_id == request_id =>
        {
            let ui = host.onboarding_ui_mut();
            ui.pending_request = None;
            ui.checking_server = false;
            match result {
                Ok(found) => {
                    if found.models.is_empty() {
                        set_input_bound_error(ui, copy::NO_SERVER_MODELS.to_owned());
                    } else {
                        ui.local_server_models =
                            Some(LocalServerModels { choice, count: found.models.len(), base_url });
                        clear_provider_error(ui);
                    }
                }
                Err(message) => {
                    set_input_bound_error(
                        ui,
                        if message.is_empty() { copy::SERVER_CHECK_FAILED.to_owned() } else { message },
                    );
                }
            }
        }
        Some(PendingOnboardingRequest::ConnectEndpoint { request_id: pending_id, choice, draft })
            if pending_id == request_id =>
        {
            let mut draft = *draft;
            match result {
                Ok(found) => {
                    let discovery = DiscoveryResult {
                        models: found.models.clone(),
                        recommended_model: found.recommended_model.clone(),
                    };
                    let Some(default_model) = discovered_default_model(&draft, &discovery) else {
                        let ui = host.onboarding_ui_mut();
                        ui.pending_request = None;
                        ui.discovering = false;
                        ui.saving = false;
                        set_input_bound_error(ui, copy::NO_SERVER_MODELS.to_owned());
                        return;
                    };
                    draft.models = found.models;
                    draft.model_metadata = (!found.model_metadata.is_empty()).then_some(found.model_metadata);
                    draft.default_model = Some(default_model);
                    let ui = host.onboarding_ui_mut();
                    let checked_url = ui.base_url.text.trim().to_owned();
                    ui.local_server_models =
                        Some(LocalServerModels { choice, count: draft.models.len(), base_url: checked_url });
                    let save_id = host.save_onboarding_endpoint(draft);
                    host.onboarding_ui_mut().pending_request =
                        Some(PendingOnboardingRequest::SaveEndpoint { request_id: save_id, choice });
                }
                Err(message) => {
                    let ui = host.onboarding_ui_mut();
                    ui.pending_request = None;
                    ui.discovering = false;
                    ui.saving = false;
                    set_input_bound_error(
                        ui,
                        if message.is_empty() { copy::SERVER_CHECK_FAILED.to_owned() } else { message },
                    );
                }
            }
        }
        _ => {}
    }
}

/// Delivers the result of `save_onboarding_endpoint`.
pub fn on_endpoint_saved<H: OnboardingHost>(
    host: &mut H,
    request_id: u64,
    result: Result<Provider, String>,
    tx: &mut Tx,
) {
    let Some(PendingOnboardingRequest::SaveEndpoint { request_id: pending_id, .. }) =
        host.onboarding_ui().pending_request.clone()
    else {
        return;
    };
    if pending_id != request_id {
        return;
    }
    let ui = host.onboarding_ui_mut();
    ui.pending_request = None;
    ui.discovering = false;
    match result {
        Ok(provider) => {
            commit_provider_and_advance(host, &provider, tx);
        }
        Err(message) => {
            ui.saving = false;
            set_input_bound_error(ui, if message.is_empty() { copy::FINISH_FAILED.to_owned() } else { message });
        }
    }
}

fn commit_provider_and_advance<H: OnboardingHost>(host: &mut H, provider: &Provider, tx: &mut Tx) {
    let Some(model) = host.available_chat_model(provider) else {
        let ui = host.onboarding_ui_mut();
        ui.provider_error = Some(copy::NO_CHAT_MODEL.to_owned());
        ui.saving = false;
        return;
    };
    match host.set_onboarding_progress(SatisfiedStep::Provider, Some(&provider.id)) {
        Ok(snapshot) => {
            let ui = host.onboarding_ui_mut();
            ui.snapshot_provider_id = snapshot.state.selected_provider_id;
            ui.ready_provider_id = Some(provider.id.clone());
            ui.provider_skipped = false;
            ui.provider_error = None;
            ui.api_key = rune::TextEdit::default().secure();
            ui.api_key_focused = false;
            ui.validated_hosted = None;
            ui.inline_auth = None;
            ui.saving = false;
            host.persist_model_selection(&provider.id, &model);
            host.seed_agent_slider_for_model(&provider.id, &model);
            go_to(host, 2, tx);
        }
        Err(message) => {
            let ui = host.onboarding_ui_mut();
            ui.provider_error = Some(if message.is_empty() { copy::FINISH_FAILED.to_owned() } else { message });
            ui.connected = None;
            ui.saving = false;
        }
    }
}

/// Main's state arrived (`loadOnboarding`): opens at the first unsatisfied step when
/// incomplete, or closes when already completed/deferred.
pub fn loaded<H: OnboardingHost>(host: &mut H, snapshot: Result<OnboardingSnapshot, String>) {
    match snapshot {
        Ok(snapshot) => {
            let next_open = snapshot.state.outcome == OnboardingOutcome::Incomplete;
            let index = onboarding_step_index(&snapshot).min(STEPS.len() - 1);
            let usage_on = next_open && index == 0 && host.usage_data().is_some_and(|s| s.shown_enabled());
            let ui = host.onboarding_ui_mut();
            ui.open = next_open;
            // `#1047`: onboarding no longer silently creates a first Bot on load.
            ui.first_bot_shown = false;
            ui.first_bot = crate::bots_step::FirstBotState::Idle;
            ui.started_bot_id = None;
            ui.first_bot_access = None;
            ui.creating_bot = false;
            ui.picked_workspace = None;
            ui.picking_folder = false;
            ui.safety_choice = StarterWorkspaceSafetyChoice::Auto;
            ui.safety_touched = false;
            ui.bot_access_disclosure = None;
            ui.usage_shown_enabled = usage_on;
            ui.index = index;
            ui.provider_skipped = snapshot.state.selected_provider_id.is_none()
                && snapshot.state.last_satisfied_step == SatisfiedStep::Bots;
            // A new load starts over: nothing chosen in an earlier run may reach this one's finish.
            ui.attempt += 1;
            ui.connected = None;
            ui.provider_error = None;
            ui.google_scope_dialog = None;
            ui.more_providers_open = false;
            ui.provider_search = rune::TextEdit::new("");
            ui.provider_search_focused = false;
            clear_inline_provider_state(ui);
            ui.ready_provider_id = snapshot.state.selected_provider_id.clone();
            ui.snapshot_provider_id = snapshot.state.selected_provider_id;
            ui.state_ready = true;
            ui.load_error = None;
            host.provider_route_reset(true);
            if next_open && index == 2 {
                refresh_bot_access_disclosure(host);
            }
        }
        Err(message) => {
            let ui = host.onboarding_ui_mut();
            ui.open = true;
            ui.state_ready = false;
            ui.load_error = Some(message);
        }
    }
}

/// Reopens onboarding (`aiden:show-onboarding`), hiding any visible one-time usage-data notice
/// and resetting the post-onboarding Get started strip dismissal.
pub fn reopen<H: OnboardingHost>(host: &mut H) {
    let ui = host.onboarding_ui_mut();
    ui.open = true;
    ui.get_started_dismissed = false;
    if ui.index == 0 {
        let usage_on = host.usage_data().is_some_and(|s| s.shown_enabled());
        host.onboarding_ui_mut().usage_shown_enabled = usage_on;
    } else if ui.index >= 2 {
        refresh_bot_access_disclosure(host);
    }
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
    let clamped = index.min(STEPS.len() - 1);
    cancel_active_inline_auth(host);
    {
        let ui = host.onboarding_ui_mut();
        ui.index = clamped;
        if clamped != 1 {
            ui.api_key = rune::TextEdit::default().secure();
            ui.api_key_focused = false;
            ui.inline_auth = None;
            ui.pending_request = None;
            ui.discovering = false;
            ui.checking_server = false;
        }
    }
    host.provider_route_reset(false);
    if clamped == 0 {
        let usage_on = host.usage_data().is_some_and(|s| s.shown_enabled());
        host.onboarding_ui_mut().usage_shown_enabled = usage_on;
    } else if clamped == 2 {
        refresh_bot_access_disclosure(host);
    }
    tx.scroll_to_instant(SCROLL_KEY, 0.0, 0.0);
    tx.focus(heading_key(STEPS[clamped]), false);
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
    ui.api_key = rune::TextEdit::default().secure();
    ui.api_key_focused = false;
    ui.inline_auth = None;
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
        return;
    }
    host.onboarding_ui_mut().provider_error = None;
    if provider.is_builtin == Some(true) {
        match provider.id.as_str() {
            "anthropic" => select_provider_choice(host, Some(OnboardingProviderChoice::Anthropic), tx),
            "openai" => select_provider_choice(host, Some(OnboardingProviderChoice::OpenAiKey), tx),
            "openai-codex" => select_provider_choice(host, Some(OnboardingProviderChoice::OpenAiSignIn), tx),
            "google" | "openrouter" | "antigravity" | "google-antigravity" => {
                select_builtin_provider(host, &provider.id);
            }
            _ => {
                host.onboarding_ui_mut().more_providers_open = true;
                select_builtin_provider(host, &provider.id);
            }
        }
    } else {
        host.repair_connection(provider, tx);
    }
}

/// A provider's key or sign-in was saved from onboarding (`BuiltinProviderEditor`'s `onSaved`):
/// Google without chat access asks for it first, custom providers populate `saved_custom_provider`,
/// inline built-in cards stay selected and ready, and other connections confirm via `use_connection`.
pub fn provider_connected<H: OnboardingHost>(host: &mut H, provider: &Provider) {
    if provider.id == "google" && host.onboarding_gemini_usage_scope().as_deref() == Some(TRANSCRIPTION_ONLY) {
        host.onboarding_ui_mut().google_scope_dialog = Some(TRANSCRIPTION_ONLY.to_owned());
        return;
    }
    if host.onboarding_ui().provider_choice == Some(OnboardingProviderChoice::Custom)
        && provider.is_builtin != Some(true)
    {
        let ui = host.onboarding_ui_mut();
        ui.saved_custom_provider = Some(provider.clone());
        ui.provider_skipped = false;
        ui.provider_error = None;
        return;
    }
    if host.onboarding_ui().builtin_choice_id.as_deref() == Some(provider.id.as_str()) {
        let ui = host.onboarding_ui_mut();
        ui.inline_auth = None;
        ui.pending_request = None;
        ui.provider_skipped = false;
        ui.provider_error = None;
        return;
    }
    use_connection(host, provider);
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
            None => host.onboarding_ui_mut().provider_error = Some(copy::GOOGLE_ACCESS_FAILED.to_owned()),
        }
        if host.onboarding_ui().provider_error.is_some() {
            return;
        }
    }
    host.onboarding_ui_mut().google_scope_dialog = None;
}

/// Choose another connection.
pub fn choose_another<H: OnboardingHost>(host: &mut H) {
    cancel_active_inline_auth(host);
    let ui = host.onboarding_ui_mut();
    ui.connected = None;
    clear_inline_provider_state(ui);
    host.provider_route_reset(true);
}

/// The usage-data switch on Step 1.
pub fn set_usage_data<H: OnboardingHost>(host: &mut H, enabled: bool) {
    if host.usage_data().is_none_or(|s| s.env_disabled) {
        return;
    }
    if host.set_usage_data_enabled(enabled).is_err() {
        host.toast_error(copy::USAGE_SAVE_FAILED, None);
    } else if step(host) == Step::Profile {
        let shown_on = host.usage_data().is_some_and(|s| s.shown_enabled());
        host.onboarding_ui_mut().usage_shown_enabled = shown_on;
    }
}

/// Selects a starter workspace safety option on Step 3.
pub fn set_safety_choice<H: OnboardingHost>(host: &mut H, choice: StarterWorkspaceSafetyChoice) {
    let ui = host.onboarding_ui_mut();
    ui.safety_choice = choice;
    ui.safety_touched = true;
}

/// Clears a project folder picked on Step 3.
pub fn clear_picked_workspace<H: OnboardingHost>(host: &mut H) {
    let ui = host.onboarding_ui_mut();
    ui.picked_workspace = None;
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
            if let Some(connected) = host.onboarding_ui().connected.clone() {
                match host.set_onboarding_progress(SatisfiedStep::Provider, Some(&connected.id)) {
                    Ok(snapshot) => {
                        let ui = host.onboarding_ui_mut();
                        ui.snapshot_provider_id = snapshot.state.selected_provider_id;
                        ui.ready_provider_id = Some(connected.id.clone());
                        ui.saving = false;
                        host.persist_model_selection(&connected.id, &connected.model);
                        host.seed_agent_slider_for_model(&connected.id, &connected.model);
                        go_to(host, 2, tx);
                    }
                    Err(message) => {
                        let ui = host.onboarding_ui_mut();
                        ui.provider_error =
                            Some(if message.is_empty() { copy::FINISH_FAILED.to_owned() } else { message });
                        ui.connected = None;
                        ui.saving = false;
                    }
                }
                return;
            }
            if let Some(builtin) = selected_builtin_provider(host) {
                commit_provider_and_advance(host, &builtin, tx);
                return;
            }
            match host.onboarding_ui().provider_choice {
                Some(OnboardingProviderChoice::OpenAiSignIn) => {
                    if let Some((provider, _)) = chatgpt_ready_provider(host) {
                        commit_provider_and_advance(host, &provider, tx);
                    } else {
                        host.onboarding_ui_mut().saving = false;
                    }
                }
                Some(OnboardingProviderChoice::Custom) => {
                    if let Some(provider) = host.onboarding_ui().saved_custom_provider.clone() {
                        commit_provider_and_advance(host, &provider, tx);
                    } else {
                        host.onboarding_ui_mut().saving = false;
                    }
                }
                Some(choice @ (OnboardingProviderChoice::Anthropic | OnboardingProviderChoice::OpenAiKey)) => {
                    if let Some(validated) = active_validated_hosted(host.onboarding_ui(), choice).cloned() {
                        commit_provider_and_advance(host, &validated.provider, tx);
                    } else {
                        host.onboarding_ui_mut().saving = false;
                        validate_hosted_api_key(host, choice, true);
                    }
                }
                Some(
                    choice @ (OnboardingProviderChoice::LmStudio
                    | OnboardingProviderChoice::Ollama
                    | OnboardingProviderChoice::Tailscale),
                ) => {
                    let providers = match host.onboarding_providers() {
                        ProvidersState::Ready(list) => list,
                        _ => Vec::new(),
                    };
                    let base_url = host.onboarding_ui().base_url.text.clone();
                    let Some(draft) = make_onboarding_provider(choice, &base_url, &providers) else {
                        host.onboarding_ui_mut().saving = false;
                        return;
                    };
                    let ui = host.onboarding_ui_mut();
                    ui.attempt += 1;
                    ui.checking_server = false;
                    ui.discovering = true;
                    clear_provider_error(ui);
                    let request_id = host.check_onboarding_endpoint(draft.clone());
                    host.onboarding_ui_mut().pending_request =
                        Some(PendingOnboardingRequest::ConnectEndpoint { request_id, choice, draft: Box::new(draft) });
                }
                None => {
                    host.onboarding_ui_mut().saving = false;
                }
            }
        }
        Step::Tour => finish(host, tx),
    }
}

fn finish<H: OnboardingHost>(host: &mut H, tx: &mut Tx) {
    let patch = starter_workspace_approval_patch(effective_safety_choice(host));
    let picked_workspace = host.onboarding_ui().picked_workspace.clone();
    let safety_touched = host.onboarding_ui().safety_touched;
    if let Some(ws) = &picked_workspace {
        let changed = ws.permission != patch.permission || ws.approval_mode.as_deref() != patch.approval_mode;
        if changed
            && let Err(message) = host.apply_starter_workspace_approvals(&ws.id, patch.permission, patch.approval_mode)
        {
            host.onboarding_ui_mut().saving = false;
            host.toast_error(if message.is_empty() { copy::FINISH_FAILED } else { &message }, None);
            return;
        }
    } else if let Some(active) = host.active_onboarding_workspace() {
        let (_, customized) = initial_starter_safety_choice(Some(&active));
        let changed = active.permission != patch.permission || active.approval_mode.as_deref() != patch.approval_mode;
        if (safety_touched || !customized)
            && changed
            && let Err(message) =
                host.apply_starter_workspace_approvals(&active.id, patch.permission, patch.approval_mode)
        {
            host.onboarding_ui_mut().saving = false;
            host.toast_error(if message.is_empty() { copy::FINISH_FAILED } else { &message }, None);
            return;
        }
    }

    let ui = host.onboarding_ui();
    let selected = if ui.provider_skipped {
        None
    } else {
        ui.ready_provider_id.clone().or_else(|| ui.snapshot_provider_id.clone())
    };
    let usage_shown_on = ui.usage_shown_enabled && host.usage_data().is_some_and(|s| s.shown_enabled());
    // Finishing counts as seeing the usage-data row only when Step 1 showed the switch on.
    if usage_shown_on {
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
            let (started_bot_id, first_bot_access, disclosure) = {
                let ui = host.onboarding_ui_mut();
                ui.saving = false;
                ui.open = false;
                ui.api_key = rune::TextEdit::default().secure();
                ui.api_key_focused = false;
                ui.inline_auth = None;
                (ui.started_bot_id.take(), ui.first_bot_access.take(), ui.bot_access_disclosure)
            };
            if let Some(ws) = picked_workspace {
                host.open_new_chat_in_workspace(&ws.id);
            }
            if let Some(bot_id) = started_bot_id {
                host.open_bot_chat(&bot_id);
                if let Some(access) = first_bot_access {
                    crate::bots_step::accept_first_bot_access(host, &bot_id, access);
                }
            } else if disclosure == Some(BotAccessDisclosure::Full) {
                // B-43: accept Full access ONLY when Step 3 verified and showed the Full access
                // disclosure. When the notice was unread/failed (`Unknown`) or `ReviewFirst`,
                // accept nothing. Main keeps any concurrent review-first decision; a failed save
                // warns the user instead of failing silently (M4).
                match host.accept_first_bot_access_decision("continue_full") {
                    Ok(notice) if notice.accepted_decision.as_deref() == Some("customize_first") => {
                        host.toast_error(copy::BOT_REVIEW_FIRST_KEPT, None);
                    }
                    Ok(_) => {}
                    Err(_) => {
                        host.toast_error(copy::BOT_ACCESS_SAVE_FAILED, None);
                    }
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
