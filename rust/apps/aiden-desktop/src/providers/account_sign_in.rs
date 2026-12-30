//! A built-in provider's sign-in as the window drives it (`builtin-provider-editor.tsx`,
//! `startInlineAuth` in `onboarding-flow.tsx`): one session, shown by the setup dialog or by
//! setup's provider card, whichever asked for it. The card for ChatGPT / Codex has its own
//! ([`super::codex_sign_in`]).

use std::sync::Arc;

use aiden_core::{IdSource as _, RandomIds};
use aiden_feature_providers::codex::{CODEX_PROVIDER_ID, CodexChoice};
use aiden_feature_providers::{
    BuiltinAuthPrompt, BuiltinAuthQuestion, BuiltinAuthUiEvent, ProvidersReply, ProvidersRequest,
};
use aiden_providers::auth_flow::{AuthPromptKind, AuthType};
use aiden_providers::codex_auth_session::{
    CodexAuthDone, CodexAuthError, CodexAuthSession, CodexAuthSessionHandlers, release_codex_auth_session,
};
use aiden_providers::codex_auth_view_state::{CodexAuthEvent, CodexAuthNotice, CodexAuthPrompt};
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;

use super::ProvidersRequestId;
use crate::app::{App, UiEvent, UiSender};

/// What a sign-in tells the UI thread. `flow` names the attempt, so a late answer of an earlier
/// one changes nothing.
#[derive(Debug, Clone)]
pub enum AccountUiEvent {
    /// `providers:auth:prompt`.
    Prompt(CodexAuthPrompt),
    /// `providers:auth:event`.
    Notice(CodexAuthEvent),
    /// `providers:auth:done`.
    Done { flow: String, cancelled: bool, warning: Option<String> },
    /// `providers:auth:error`, or the sign-in did not start.
    Failed { flow: String, message: String },
    /// An answer did not reach the sign-in.
    Refused { flow: String, message: String },
}

/// The sign-in on screen.
#[derive(Debug)]
struct Open {
    /// The Providers request that waits for its end.
    request: ProvidersRequestId,
    provider_id: String,
    session: CodexAuthSession,
    prompt: Option<CodexAuthPrompt>,
}

/// The sign-in the window shows, and earlier ones that still owe their last notification.
#[derive(Debug, Default)]
pub struct AccountSignIns {
    open: Option<Open>,
    /// Cancelled when their surface went away. One that was too late still stores a credential.
    leaving: Vec<CodexAuthSession>,
}

/// The session's notifications, sent to the UI thread.
struct Handlers {
    flow: String,
    ui: UiSender,
}

fn send(ui: &UiSender, event: AccountUiEvent) {
    ui.send(UiEvent::Providers(super::Event::Account(event)));
}

impl CodexAuthSessionHandlers for Handlers {
    fn on_prompt(&self, prompt: CodexAuthPrompt) {
        send(&self.ui, AccountUiEvent::Prompt(prompt));
    }
    fn on_event(&self, event: CodexAuthEvent) {
        send(&self.ui, AccountUiEvent::Notice(event));
    }
    fn on_done(&self, done: CodexAuthDone) {
        let CodexAuthDone { cancelled, warning } = done;
        send(&self.ui, AccountUiEvent::Done { flow: self.flow.clone(), cancelled, warning });
    }
    fn on_error(&self, error: CodexAuthError) {
        send(&self.ui, AccountUiEvent::Failed { flow: self.flow.clone(), message: error.message });
    }
}

/// ChatGPT / Codex has its own card, and Antigravity signs in through its own runtime.
fn signs_in_here(provider_id: &str) -> bool {
    provider_id != CODEX_PROVIDER_ID && provider_id != aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID
}

/// Handles a sign-in request of the setup dialog or card. `false` when `request` is another kind.
pub(crate) fn handle_request(app: &mut App, id: ProvidersRequestId, request: &ProvidersRequest) -> bool {
    match request {
        ProvidersRequest::StartBuiltinAuth { provider_id, method } if signs_in_here(provider_id) => {
            app.providers.requests.insert(id, request.clone());
            begin(app, id, provider_id, if method == "api_key" { AuthType::ApiKey } else { AuthType::OAuth });
        }
        ProvidersRequest::RespondBuiltinAuth { provider_id, value } if signs_in_here(provider_id) => {
            respond(app, provider_id, value);
        }
        ProvidersRequest::CancelBuiltinAuth { provider_id } if signs_in_here(provider_id) => {
            if app.providers.accounts.open.as_ref().is_some_and(|open| open.provider_id == *provider_id) {
                release(app);
            }
        }
        _ => return false,
    }
    true
}

fn begin(app: &mut App, request: ProvidersRequestId, provider_id: &str, auth_type: AuthType) {
    release(app);
    let flow = RandomIds.uuid();
    let ui = app.services.ui.clone();
    let handlers = Arc::new(Handlers { flow: flow.clone(), ui: ui.clone() });
    let session = match app.services.provider_services.sign_in.session(provider_id, auth_type, flow.clone(), handlers) {
        Ok(session) => session,
        Err(message) => {
            let reply = Box::new(ProvidersReply::Provider(Err(message)));
            return ui.send(UiEvent::Providers(super::Event::Request { id: request, reply }));
        }
    };
    app.providers.accounts.open =
        Some(Open { request, provider_id: provider_id.to_owned(), session: session.clone(), prompt: None });
    session.start(Box::new(move |started| {
        if let Err(message) = started {
            send(&ui, AccountUiEvent::Failed { flow, message });
        }
    }));
}

/// `respond`: answers the question on screen, once.
fn respond(app: &mut App, provider_id: &str, value: &str) {
    let Some(open) = app.providers.accounts.open.as_ref().filter(|open| open.provider_id == provider_id) else {
        return;
    };
    let Some(prompt) = open.prompt.as_ref().filter(|prompt| open.session.is_current_prompt(&prompt.prompt_id)) else {
        return;
    };
    let (ui, flow) = (app.services.ui.clone(), prompt.flow_id.clone());
    open.session.respond(
        &prompt.prompt_id,
        value,
        Box::new(move |answered| {
            if let Err(message) = answered {
                send(&ui, AccountUiEvent::Refused { flow, message });
            }
        }),
    );
}

/// `releaseSession`: cancels the sign-in on screen. One that is already being stored still ends in
/// a credential, which the provider list then shows.
fn release(app: &mut App) {
    let accounts = &mut app.providers.accounts;
    accounts.leaving.retain(CodexAuthSession::is_active);
    let Some(open) = accounts.open.take() else { return };
    release_codex_auth_session(Some(&open.session));
    accounts.leaving.push(open.session);
    app.providers.requests.remove(&open.request);
}

/// Applies one notification of a sign-in.
pub(crate) fn apply(app: &mut App, event: AccountUiEvent, tx: &mut rune::Tx) {
    match event {
        AccountUiEvent::Prompt(prompt) => {
            let Some(open) = on_screen(app, &prompt.flow_id) else { return };
            open.prompt = Some(prompt.clone());
            deliver(app, question(prompt), tx);
        }
        AccountUiEvent::Notice(event) => {
            if on_screen(app, &event.flow_id).is_some() {
                deliver(app, notice(event), tx);
            }
        }
        AccountUiEvent::Refused { flow, message } => {
            let Some(open) = on_screen(app, &flow) else { return };
            let provider_id = open.provider_id.clone();
            let prompt = open.prompt.clone().map(question);
            if let Some(prompt) = prompt {
                deliver(app, prompt, tx);
            }
            deliver(app, BuiltinAuthUiEvent::Info { provider_id, message }, tx);
        }
        AccountUiEvent::Failed { flow, message } => {
            if let Some(open) = ended(app, &flow) {
                finish(app, open.request, ProvidersReply::Provider(Err(message)), tx);
            }
        }
        AccountUiEvent::Done { flow, cancelled, warning } => {
            let open = ended(app, &flow);
            if cancelled {
                if let Some(open) = open {
                    app.providers.requests.remove(&open.request);
                }
                return;
            }
            // The list follows every stored sign-in, also one whose surface is gone.
            app.reload_providers();
            app.save_selection();
            let Some(open) = open else { return };
            let provider = app.providers.list.iter().find(|provider| provider.id == open.provider_id).cloned();
            let reply = match provider {
                Some(provider) => ProvidersReply::KeyStored { provider, catalog_warning: warning },
                None => ProvidersReply::Provider(Err("This Pi provider is no longer available.".to_owned())),
            };
            finish(app, open.request, reply, tx);
        }
    }
}

/// The sign-in on screen, when `flow` is its attempt.
fn on_screen<'a>(app: &'a mut App, flow: &str) -> Option<&'a mut Open> {
    app.providers.accounts.open.as_mut().filter(|open| open.session.flow_id() == flow)
}

/// A flow's last notification: takes it off the screen when it was the one shown.
fn ended(app: &mut App, flow: &str) -> Option<Open> {
    let accounts = &mut app.providers.accounts;
    accounts.leaving.retain(|session| session.flow_id() != flow && session.is_active());
    accounts.open.take_if(|open| open.session.flow_id() == flow)
}

fn finish(app: &mut App, id: ProvidersRequestId, reply: ProvidersReply, tx: &mut rune::Tx) {
    super::apply_event(app, super::Event::Request { id, reply: Box::new(reply) }, tx);
}

fn deliver(app: &mut App, event: BuiltinAuthUiEvent, tx: &mut rune::Tx) {
    crate::hosts::onboarding::deliver_builtin_auth_event_both(app, event, None, tx);
}

fn question(prompt: CodexAuthPrompt) -> BuiltinAuthUiEvent {
    let question = match prompt.kind {
        AuthPromptKind::Text => BuiltinAuthQuestion::Text,
        AuthPromptKind::Secret => BuiltinAuthQuestion::Secret,
        AuthPromptKind::ManualCode => BuiltinAuthQuestion::ManualCode,
        AuthPromptKind::Select(options) => BuiltinAuthQuestion::Select(
            options
                .into_iter()
                .map(|option| CodexChoice { id: option.id, label: option.label, description: option.description })
                .collect(),
        ),
    };
    let prompt_text = BuiltinAuthPrompt { question, message: prompt.message, placeholder: prompt.placeholder };
    BuiltinAuthUiEvent::Prompt { provider_id: prompt.provider_id, prompt: prompt_text }
}

/// `eventCopy`, with the page it is about. The coordinator has opened that page already.
fn notice(event: CodexAuthEvent) -> BuiltinAuthUiEvent {
    let provider_id = event.provider_id;
    match event.notice {
        CodexAuthNotice::AuthUrl { url, instructions } => BuiltinAuthUiEvent::AuthUrl {
            provider_id,
            url,
            instructions: instructions.unwrap_or_else(|| "Continue setup in your browser.".to_owned()),
        },
        CodexAuthNotice::BrowserOpenFailed { url, message } => {
            BuiltinAuthUiEvent::AuthUrl { provider_id, url, instructions: message }
        }
        CodexAuthNotice::DeviceCode { user_code, verification_uri, .. } => BuiltinAuthUiEvent::AuthUrl {
            provider_id,
            url: verification_uri,
            instructions: format!("Use code {user_code} in the browser that just opened."),
        },
        CodexAuthNotice::Status { message } => BuiltinAuthUiEvent::Progress { provider_id, message },
    }
}

/// Follows the surface that shows the sign-in. Leaving it cancels the sign-in, as unmounting the
/// dialog or the card does.
pub(crate) fn track_surface(app: &mut App) {
    let Some(open) = &app.providers.accounts.open else { return };
    let settings =
        matches!(app.route(), Route::Settings { .. }) && app.settings_ui.section == SettingsSection::Providers;
    let dialog = app.providers_ui.builtin.as_ref().is_some_and(|dialog| dialog.pending == Some(open.request));
    let card = app.onboarding_ui.inline_auth.as_ref().is_some_and(|auth| auth.provider_id == open.provider_id);
    if (dialog && (settings || app.onboarding_ui.open)) || (card && app.onboarding_ui.open) {
        return;
    }
    if dialog {
        app.providers_ui.builtin = None;
    }
    release(app);
}

/// The window is gone or reloads: its sign-in ends without a word, and nothing shows it any more.
pub(crate) fn forget_surface(app: &mut App) {
    let accounts = &mut app.providers.accounts;
    for session in accounts.leaving.drain(..) {
        session.dispose();
    }
    let Some(open) = accounts.open.take() else { return };
    open.session.dispose();
    app.providers.requests.remove(&open.request);
    if app.providers_ui.builtin.as_ref().is_some_and(|dialog| dialog.pending == Some(open.request)) {
        app.providers_ui.builtin = None;
    }
    if app.onboarding_ui.inline_auth.as_ref().is_some_and(|auth| auth.provider_id == open.provider_id) {
        app.onboarding_ui.inline_auth = None;
        app.onboarding_ui.pending_request = None;
    }
}
