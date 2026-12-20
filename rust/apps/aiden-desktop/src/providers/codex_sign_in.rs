//! The ChatGPT sign-in as the window drives it (`codex-provider-settings.tsx`): one session, the
//! view its steps reduce to, and the copy of that view the card draws.

use aiden_core::{IdSource as _, RandomIds};
use aiden_feature_providers::ProvidersRequest;
use aiden_feature_providers::codex::{
    self as card, CODEX_PROVIDER_ID, CodexAction, CodexAuthUi, CodexChoice, CodexPhase, CodexPrompt, CodexQuestion,
    CodexStep,
};
use aiden_providers::auth_flow::{AuthPromptKind, CancelOutcome};
use aiden_providers::codex_auth_session::{CodexAuthSession, handle_codex_auth_terminal, release_codex_auth_session};
use aiden_providers::codex_auth_view_state::{
    CodexAuthNotice, CodexAuthPhase, CodexAuthViewAction as Action, CodexAuthViewState, reduce_codex_auth_view,
};
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use aiden_ui::toast::ToastKind;

use super::codex::CodexUiEvent;
use crate::app::{App, UiEvent};

const UNAVAILABLE: &str = "ChatGPT sign-in is unavailable in this window. Reload Aiden and try again.";
const NOT_STARTED: &str = "ChatGPT sign-in could not start. Finish any other sign-in attempt, then try again.";
const NOT_ACCEPTED: &str = "That sign-in response was not accepted. Check it and try again.";
const NOT_CANCELLED: &str = "ChatGPT sign-in could not be cancelled. Try cancelling again.";

/// The sign-in the card shows, and earlier ones that still owe their last notification.
#[derive(Debug, Default)]
pub struct CodexSignIn {
    view: CodexAuthViewState,
    session: Option<CodexAuthSession>,
    /// Cancelled when their surface went away. One that was too late still stores a credential.
    leaving: Vec<CodexAuthSession>,
}

impl App {
    fn reduce_codex(&mut self, action: Action<'_>) {
        let state = std::mem::take(&mut self.providers.codex.view);
        self.providers.codex.view = reduce_codex_auth_view(state, action);
    }

    fn send_codex(&self, event: CodexUiEvent) {
        self.services.ui.send(UiEvent::Providers(super::Event::Codex(event)));
    }
}

/// Handles a sign-in request of the card. `false` when `request` is another provider's or kind.
pub(crate) fn handle_request(app: &mut App, request: &ProvidersRequest) -> bool {
    match request {
        ProvidersRequest::StartBuiltinAuth { provider_id, .. } if provider_id == CODEX_PROVIDER_ID => begin(app),
        ProvidersRequest::RespondBuiltinAuth { provider_id, value } if provider_id == CODEX_PROVIDER_ID => {
            respond(app, value);
        }
        ProvidersRequest::CancelBuiltinAuth { provider_id } if provider_id == CODEX_PROVIDER_ID => cancel(app),
        _ => return false,
    }
    // The card is redrawn, and focus moved, from the event loop.
    app.send_codex(CodexUiEvent::ViewChanged);
    true
}

/// `beginSignIn`.
fn begin(app: &mut App) {
    if app.providers.codex.session.is_some() {
        return;
    }
    app.reduce_codex(Action::ClearAuthFailure);
    let flow = RandomIds.uuid();
    let session = match &app.services.provider_services.codex {
        Some(codex) => codex.session(flow.clone()),
        None => Err(UNAVAILABLE.to_owned()),
    };
    let Ok(session) = session else {
        app.reduce_codex(Action::SetAuthFailure { message: UNAVAILABLE });
        return;
    };
    app.providers.codex.session = Some(session.clone());
    app.reduce_codex(Action::Start { flow: &flow });
    let ui = app.services.ui.clone();
    session.start(Box::new(move |result| {
        ui.send(UiEvent::Providers(super::Event::Codex(CodexUiEvent::Started { flow, ok: result.is_ok() })));
    }));
}

/// `respond`: answers the prompt on screen, once.
fn respond(app: &mut App, value: &str) {
    let Some(session) = app.providers.codex.session.clone() else { return };
    let prompt = app
        .providers
        .codex
        .view
        .view
        .as_ref()
        .filter(|view| view.phase == CodexAuthPhase::Waiting)
        .and_then(|view| view.prompt.clone());
    let Some(prompt) = prompt.filter(|prompt| session.is_current_prompt(&prompt.prompt_id)) else { return };
    app.reduce_codex(Action::Responding { flow: &prompt.flow_id, prompt: &prompt.prompt_id });
    let ui = app.services.ui.clone();
    let id = prompt.prompt_id.clone();
    session.respond(
        &id,
        value,
        Box::new(move |result| {
            let event = CodexUiEvent::Responded { flow: prompt.flow_id, prompt: prompt.prompt_id, ok: result.is_ok() };
            ui.send(UiEvent::Providers(super::Event::Codex(event)));
        }),
    );
}

/// `cancelSignIn`. A cancellation under way is not asked for twice.
fn cancel(app: &mut App) {
    let Some(session) = app.providers.codex.session.clone() else { return };
    let settled = |phase| matches!(phase, CodexAuthPhase::Cancelling | CodexAuthPhase::Finishing);
    if app.providers.codex.view.view.as_ref().is_none_or(|view| settled(view.phase)) {
        return;
    }
    app.reduce_codex(Action::Cancelling { flow: session.flow_id() });
    let (ui, flow) = (app.services.ui.clone(), session.flow_id().to_owned());
    session.cancel(Box::new(move |result| {
        let result = result.map(|outcome| outcome == CancelOutcome::Finishing).map_err(|_| ());
        ui.send(UiEvent::Providers(super::Event::Codex(CodexUiEvent::CancelAnswered { flow, result })));
    }));
}

/// Applies one notification or answer of the sign-in, then redraws the card.
pub(crate) fn apply(app: &mut App, event: CodexUiEvent, tx: &mut rune::Tx) {
    match event {
        CodexUiEvent::ViewChanged => {}
        CodexUiEvent::StatusChanged { .. } => refresh_provider_state(app),
        CodexUiEvent::Prompt(prompt) => app.reduce_codex(Action::Prompt(&prompt)),
        CodexUiEvent::Notice(event) => app.reduce_codex(Action::Event(&event)),
        CodexUiEvent::Started { flow, ok: true } => app.reduce_codex(Action::Started { flow: &flow }),
        CodexUiEvent::Started { flow, ok: false } => {
            if forget(app, &flow) {
                app.reduce_codex(Action::StartError { flow: &flow, message: NOT_STARTED });
            }
        }
        CodexUiEvent::Responded { flow, prompt, ok } => {
            let (flow, prompt) = (flow.as_str(), prompt.as_str());
            app.reduce_codex(if ok {
                Action::ResponseAccepted { flow, prompt }
            } else {
                Action::ResponseRejected { flow, prompt, message: NOT_ACCEPTED }
            });
        }
        CodexUiEvent::CancelAnswered { flow, result } => app.reduce_codex(match result {
            Ok(finishing) => Action::CancelResult { flow: &flow, finishing },
            Err(()) => Action::CancelRejected { flow: &flow, message: NOT_CANCELLED },
        }),
        CodexUiEvent::Done { flow, cancelled } => ended(app, &flow, |app| {
            app.reduce_codex(Action::Done { flow: &flow });
            if cancelled {
                app.toast_now(ToastKind::Info, "ChatGPT sign-in cancelled.", None);
            } else {
                app.toast_now(ToastKind::Success, "ChatGPT sign-in is configured.", None);
            }
        }),
        CodexUiEvent::Failed { flow, message } => {
            ended(app, &flow, |app| app.reduce_codex(Action::Error { flow: &flow, message: &message }));
        }
    }
    let view = card_view(&app.providers.codex.view);
    card::show_auth(app, view, tx);
}

/// Drops the session of `flow`. `true` when it was the one on screen.
fn forget(app: &mut App, flow: &str) -> bool {
    let codex = &mut app.providers.codex;
    codex.leaving.retain(|session| session.flow_id() != flow && session.is_active());
    if codex.session.as_ref().is_some_and(|session| session.flow_id() == flow) {
        codex.session = None;
        return true;
    }
    false
}

/// A flow's last notification: the provider list always follows it, the card only its own.
fn ended(app: &mut App, flow: &str, update: impl FnOnce(&mut App)) {
    let mounted = forget(app, flow);
    let app = std::cell::RefCell::new(app);
    handle_codex_auth_terminal(
        || refresh_provider_state(&mut app.borrow_mut()),
        mounted,
        || update(&mut app.borrow_mut()),
    );
}

/// `refreshCodexProviderState`: the provider list and the card's status.
fn refresh_provider_state(app: &mut App) {
    app.reload_providers();
    app.save_selection();
    card::refresh_status(app);
}

/// Follows the card's surface, Settings → Providers or setup's provider step. Leaving it cancels
/// the sign-in, as unmounting the card does.
pub(crate) fn track_surface(app: &mut App) {
    let settings =
        matches!(app.route(), Route::Settings { .. }) && app.settings_ui.section == SettingsSection::Providers;
    if settings || crate::hosts::onboarding::codex_route_open(app) {
        return;
    }
    let codex = &mut app.providers.codex;
    if let Some(session) = codex.session.take() {
        release_codex_auth_session(Some(&session));
        codex.leaving.push(session);
    }
    codex.view = CodexAuthViewState::default();
    let ui = &mut app.providers_ui.codex;
    ui.auth = CodexAuthUi::default();
    ui.draft = rune::TextEdit::default();
    ui.chosen = false;
    ui.notice = None;
    ui.confirm = None;
}

/// Invalidates the document/window owner when the main window closes on macOS or reloads:
/// suppresses and cancels any active Codex sign-in so no late callback can commit a credential
/// after the window is gone, while keeping the coordinator usable for a reopened/reloaded window.
pub(crate) fn invalidate_owner(app: &mut App, next_document_id: Option<&str>) {
    if let Some(codex) = &app.services.provider_services.codex {
        codex.invalidate_document(next_document_id);
    }
    let codex = &mut app.providers.codex;
    if let Some(session) = codex.session.take() {
        session.dispose();
    }
    for session in codex.leaving.drain(..) {
        session.dispose();
    }
    codex.view = CodexAuthViewState::default();
    let ui = &mut app.providers_ui.codex;
    ui.auth = CodexAuthUi::default();
    ui.draft = rune::TextEdit::default();
    ui.chosen = false;
    ui.notice = None;
    ui.confirm = None;
}

/// Refreshes Codex status when the window regains focus (`refetchOnWindowFocus: true`), only
/// while Settings → Providers or onboarding's provider step is open.
pub(crate) fn window_activated(app: &mut App) {
    let settings =
        matches!(app.route(), Route::Settings { .. }) && app.settings_ui.section == SettingsSection::Providers;
    let onboarding_provider = app.onboarding_ui.open
        && aiden_feature_onboarding::machine::step(app) == aiden_feature_onboarding::Step::Provider;
    if settings || onboarding_provider {
        card::refresh_status(app);
    }
}

/// What the card draws of `state`. The draft stays with the card.
fn card_view(state: &CodexAuthViewState) -> CodexAuthUi {
    CodexAuthUi {
        step: state.view.as_ref().map(|view| CodexStep {
            phase: match view.phase {
                CodexAuthPhase::Starting => CodexPhase::Starting,
                CodexAuthPhase::Waiting => CodexPhase::Waiting,
                CodexAuthPhase::Responding => CodexPhase::Responding,
                CodexAuthPhase::Cancelling => CodexPhase::Cancelling,
                CodexAuthPhase::CancelFailed => CodexPhase::CancelFailed,
                CodexAuthPhase::Finishing => CodexPhase::Finishing,
            },
            message: view.message.clone(),
            prompt: view.prompt.as_ref().map(|prompt| CodexPrompt {
                question: question(&prompt.kind),
                message: prompt.message.clone(),
                placeholder: prompt.placeholder.clone(),
            }),
            action: view.action.as_ref().and_then(action),
        }),
        auth_failure: state.auth_failure.clone(),
        prompt_failure: state.prompt_failure.clone(),
        generation: state.prompt_generation,
    }
}

fn question(kind: &AuthPromptKind) -> CodexQuestion {
    match kind {
        AuthPromptKind::Secret => CodexQuestion::Secret,
        AuthPromptKind::Select(options) => CodexQuestion::Select(
            options
                .iter()
                .map(|option| CodexChoice {
                    id: option.id.clone(),
                    label: option.label.clone(),
                    description: option.description.clone(),
                })
                .collect(),
        ),
        _ => CodexQuestion::Text,
    }
}

fn action(notice: &CodexAuthNotice) -> Option<CodexAction> {
    Some(match notice {
        CodexAuthNotice::AuthUrl { url, .. } => CodexAction::SignInPage { url: url.clone(), failure: None },
        CodexAuthNotice::BrowserOpenFailed { url, message } => {
            CodexAction::SignInPage { url: url.clone(), failure: Some(message.clone()) }
        }
        CodexAuthNotice::DeviceCode { user_code, verification_uri, expires_in_seconds } => CodexAction::DeviceCode {
            user_code: user_code.clone(),
            url: verification_uri.clone(),
            // `formatExpiry`: whole minutes, never less than one.
            expires_in_minutes: expires_in_seconds.map(|seconds| ((seconds + 30) / 60).max(1)),
        },
        CodexAuthNotice::Status { .. } => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_code_expiry_seconds_formats_into_rounded_minutes() {
        assert_eq!(
            action(&CodexAuthNotice::DeviceCode {
                user_code: "ABCD-EFGH".to_owned(),
                verification_uri: "https://auth.openai.com/codex/device".to_owned(),
                expires_in_seconds: Some(900),
            }),
            Some(CodexAction::DeviceCode {
                user_code: "ABCD-EFGH".to_owned(),
                url: "https://auth.openai.com/codex/device".to_owned(),
                expires_in_minutes: Some(15),
            })
        );
        assert_eq!(
            action(&CodexAuthNotice::DeviceCode {
                user_code: "ABCD-EFGH".to_owned(),
                verification_uri: "https://auth.openai.com/codex/device".to_owned(),
                expires_in_seconds: Some(10),
            }),
            Some(CodexAction::DeviceCode {
                user_code: "ABCD-EFGH".to_owned(),
                url: "https://auth.openai.com/codex/device".to_owned(),
                expires_in_minutes: Some(1),
            })
        );
    }
}
