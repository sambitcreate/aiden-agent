//! port-of: renderer/lib/codex-auth-view-state.test.ts

use aiden_providers::auth_flow::AuthPromptKind;
use aiden_providers::codex_auth_view_state::CodexAuthViewAction as Action;
use aiden_providers::codex_auth_view_state::{
    CodexAuthEvent, CodexAuthNotice, CodexAuthPhase, CodexAuthPrompt, CodexAuthView, CodexAuthViewState,
    reduce_codex_auth_view as reduce,
};

const FLOW_ID: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_FLOW_ID: &str = "22222222-2222-4222-8222-222222222222";
const PROMPT_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const PROMPT_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

fn start() -> CodexAuthViewState {
    reduce(CodexAuthViewState::default(), Action::Start { flow: FLOW_ID })
}

fn prompt(prompt_id: &str, kind: AuthPromptKind) -> CodexAuthPrompt {
    CodexAuthPrompt {
        flow_id: FLOW_ID.into(),
        provider_id: "openai-codex".into(),
        prompt_id: prompt_id.into(),
        kind,
        message: format!("Prompt {prompt_id}"),
        placeholder: None,
    }
}

fn event(flow_id: &str, notice: CodexAuthNotice) -> CodexAuthEvent {
    CodexAuthEvent { flow_id: flow_id.into(), provider_id: "openai-codex".into(), notice }
}

fn auth_url(url: &str) -> CodexAuthNotice {
    CodexAuthNotice::AuthUrl { url: url.into(), instructions: None }
}

fn progress(message: &str) -> CodexAuthNotice {
    CodexAuthNotice::Status { message: message.into() }
}

fn view(state: &CodexAuthViewState) -> &CodexAuthView {
    state.view.as_ref().unwrap()
}

fn prompt_id(state: &CodexAuthViewState) -> &str {
    &view(state).prompt.as_ref().unwrap().prompt_id
}

fn typed(state: CodexAuthViewState, generation: u64, value: &str) -> CodexAuthViewState {
    reduce(state, Action::PromptValue { flow: FLOW_ID, prompt: PROMPT_A, generation, value })
}

/// ts: prompt replacement clears a secret atomically before rendering the next prompt
#[test]
fn prompt_replacement_clears_a_secret_atomically() {
    let state = reduce(start(), Action::Prompt(&prompt(PROMPT_A, AuthPromptKind::Secret)));
    let first_generation = state.prompt_generation;
    let state = typed(state, first_generation, "never-render-this");
    assert_eq!(state.prompt_value, "never-render-this");
    assert!(!format!("{state:?}").contains("never-render-this"));
    let state = reduce(state, Action::Prompt(&prompt(PROMPT_B, AuthPromptKind::Text)));
    let state = typed(state, first_generation, "queued-old-secret");

    assert_eq!(prompt_id(&state), PROMPT_B);
    assert_eq!(view(&state).prompt.as_ref().unwrap().kind, AuthPromptKind::Text);
    assert_eq!(state.prompt_value, "");
}

/// ts: submission removes the draft immediately and rejection restores an empty prompt
#[test]
fn submission_removes_the_draft_and_rejection_restores_an_empty_prompt() {
    let state = reduce(start(), Action::Prompt(&prompt(PROMPT_A, AuthPromptKind::Secret)));
    let submitted = state.prompt_generation;
    let state = typed(state, submitted, "submitted-secret");
    let state = reduce(state, Action::Responding { flow: FLOW_ID, prompt: PROMPT_A });
    assert_eq!(view(&state).phase, CodexAuthPhase::Responding);
    assert_eq!(state.prompt_value, "");

    let state = reduce(state, Action::ResponseRejected { flow: FLOW_ID, prompt: PROMPT_A, message: "Try again" });
    assert_eq!(view(&state).phase, CodexAuthPhase::Waiting);
    assert_eq!(prompt_id(&state), PROMPT_A);
    assert_eq!(state.prompt_value, "");

    let state = typed(state, submitted, "queued-submitted-secret");
    assert_eq!(state.prompt_value, "");
}

/// ts: prompt and event delivery cannot reopen a cancelling flow
#[test]
fn delivery_cannot_reopen_a_cancelling_flow() {
    let state = reduce(start(), Action::Prompt(&prompt(PROMPT_A, AuthPromptKind::Text)));
    let state = reduce(state, Action::Cancelling { flow: FLOW_ID });

    let after_prompt = reduce(state.clone(), Action::Prompt(&prompt(PROMPT_B, AuthPromptKind::Text)));
    let after_event = reduce(state.clone(), Action::Event(&event(FLOW_ID, auth_url("https://example.com/late"))));

    assert_eq!(after_prompt, state);
    assert_eq!(after_event, state);
    assert_eq!(view(&state).phase, CodexAuthPhase::Cancelling);
    assert_eq!(view(&state).prompt, None);
    assert_eq!(view(&state).action, None);
}

/// ts: a rejected cancellation exposes a recoverable retry state
#[test]
fn a_rejected_cancellation_exposes_a_recoverable_retry_state() {
    let state = reduce(start(), Action::Cancelling { flow: FLOW_ID });
    let state = reduce(state, Action::CancelRejected { flow: FLOW_ID, message: "Try cancelling again" });
    assert_eq!(view(&state).phase, CodexAuthPhase::CancelFailed);
    assert_eq!(view(&state).prompt, None);
    assert_eq!(view(&state).action, None);
    assert_eq!(state.auth_failure.as_deref(), Some("Try cancelling again"));

    let state = reduce(state, Action::Cancelling { flow: FLOW_ID });
    assert_eq!(view(&state).phase, CodexAuthPhase::Cancelling);
    assert_eq!(state.auth_failure, None);
}

/// ts: action, prompt, and progress steps replace one another instead of accumulating
#[test]
fn steps_replace_one_another() {
    let state = reduce(start(), Action::Event(&event(FLOW_ID, auth_url("https://example.com/sign-in"))));
    assert!(matches!(view(&state).action, Some(CodexAuthNotice::AuthUrl { .. })));

    let state = reduce(state, Action::Prompt(&prompt(PROMPT_A, AuthPromptKind::ManualCode)));
    assert_eq!(view(&state).action, None);
    assert_eq!(prompt_id(&state), PROMPT_A);

    let code = CodexAuthNotice::DeviceCode {
        user_code: "ABCD-EFGH".into(),
        verification_uri: "https://example.com/device".into(),
        expires_in_seconds: None,
    };
    let state = reduce(state, Action::Event(&event(FLOW_ID, code)));
    assert_eq!(view(&state).prompt, None);
    assert!(matches!(view(&state).action, Some(CodexAuthNotice::DeviceCode { .. })));

    let state = reduce(state, Action::Event(&event(FLOW_ID, progress("Checking sign-in…"))));
    assert_eq!(view(&state).prompt, None);
    assert_eq!(view(&state).action, None);
    assert_eq!(view(&state).message, "Checking sign-in…");
}

/// ts: late response and cancellation updates cannot replace a newer or terminal state
#[test]
fn late_updates_cannot_replace_a_newer_or_terminal_state() {
    let state = reduce(start(), Action::Prompt(&prompt(PROMPT_A, AuthPromptKind::Text)));
    let state = reduce(state, Action::Responding { flow: FLOW_ID, prompt: PROMPT_A });
    let state = reduce(state, Action::Prompt(&prompt(PROMPT_B, AuthPromptKind::Select(Vec::new()))));

    let after_replacement = reduce(state.clone(), Action::ResponseAccepted { flow: FLOW_ID, prompt: PROMPT_A });
    assert_eq!(after_replacement, state);
    assert_eq!(prompt_id(&after_replacement), PROMPT_B);

    let state = reduce(state, Action::Error { flow: FLOW_ID, message: "Stopped" });
    let after_terminal = reduce(state.clone(), Action::CancelResult { flow: FLOW_ID, finishing: false });
    assert_eq!(after_terminal, state);
    assert_eq!(after_terminal.view, None);
    assert_eq!(after_terminal.auth_failure.as_deref(), Some("Stopped"));
}

/// ts: events and terminal results from another flow cannot mutate the current view
#[test]
fn another_flow_cannot_mutate_the_current_view() {
    let state = start();
    let after_event = reduce(state.clone(), Action::Event(&event(OTHER_FLOW_ID, progress("Wrong flow"))));
    let after_done = reduce(state.clone(), Action::Done { flow: OTHER_FLOW_ID });
    assert_eq!(after_event, state);
    assert_eq!(after_done, state);
}
