//! `codex-auth-view-state.ts`: what the ChatGPT sign-in surface shows.
//!
//! Steps replace one another and belong to one flow. The draft answer lives in the same state, so
//! replacing a prompt also clears what was typed and a secret can never show in a later prompt.

use crate::auth_flow::AuthPromptKind;

/// A prompt as the window receives it (`ProviderAuthPrompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexAuthPrompt {
    /// The flow it belongs to.
    pub flow_id: String,
    /// The provider.
    pub provider_id: String,
    /// Its id, for the answer.
    pub prompt_id: String,
    /// What it asks for.
    pub kind: AuthPromptKind,
    /// The question.
    pub message: String,
    /// An example.
    pub placeholder: Option<String>,
}

/// What an event says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexAuthNotice {
    /// Sign in on this page.
    AuthUrl {
        /// The page.
        url: String,
        /// What to do there.
        instructions: Option<String>,
    },
    /// The browser did not open; the page is still usable.
    BrowserOpenFailed {
        /// The page.
        url: String,
        /// What to tell the person.
        message: String,
    },
    /// Enter this code on that page.
    DeviceCode {
        /// The code.
        user_code: String,
        /// The page.
        verification_uri: String,
        /// How long the code works, when OpenAI says so.
        expires_in_seconds: Option<u64>,
    },
    /// Work under way, or something to know (`progress`, `info`).
    Status {
        /// The text.
        message: String,
    },
}

impl CodexAuthNotice {
    /// Whether the person has something to do (`CodexAuthActionableEvent`).
    pub fn is_actionable(&self) -> bool {
        !matches!(self, Self::Status { .. })
    }

    fn message(&self) -> String {
        match self {
            Self::AuthUrl { instructions, .. } => {
                instructions.clone().unwrap_or_else(|| "Complete sign-in in your browser.".to_owned())
            }
            Self::DeviceCode { .. } => "Enter this temporary code on OpenAI's verification page.".to_owned(),
            Self::BrowserOpenFailed { message, .. } | Self::Status { message } => message.clone(),
        }
    }
}

/// `ProviderAuthEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexAuthEvent {
    /// The flow it belongs to.
    pub flow_id: String,
    /// The provider.
    pub provider_id: String,
    /// What it says.
    pub notice: CodexAuthNotice,
}

/// `CodexAuthPhase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexAuthPhase {
    /// The flow is being started.
    Starting,
    /// It waits for OpenAI or the person.
    Waiting,
    /// An answer is on its way.
    Responding,
    /// A cancellation is on its way.
    Cancelling,
    /// The cancellation failed and can be tried again.
    CancelFailed,
    /// Too late to cancel: the credential is being stored.
    Finishing,
}

/// The open sign-in (`CodexAuthView`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexAuthView {
    /// Its flow.
    pub flow_id: String,
    /// How far it is.
    pub phase: CodexAuthPhase,
    /// The question to answer.
    pub prompt: Option<CodexAuthPrompt>,
    /// The page or code to use.
    pub action: Option<CodexAuthNotice>,
    /// The line to show.
    pub message: String,
}

impl CodexAuthView {
    fn step(&self, phase: CodexAuthPhase, message: impl Into<String>) -> Self {
        Self { flow_id: self.flow_id.clone(), phase, prompt: None, action: None, message: message.into() }
    }
}

/// `CodexAuthViewState`. Its `Debug` never prints the draft.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CodexAuthViewState {
    /// The open sign-in.
    pub view: Option<CodexAuthView>,
    /// Why the last sign-in stopped, or why cancelling failed.
    pub auth_failure: Option<String>,
    /// Why the last answer was refused.
    pub prompt_failure: Option<String>,
    /// The answer being typed.
    pub prompt_value: String,
    /// Changes whenever the draft is cleared, so late keystrokes are dropped.
    pub prompt_generation: u64,
}

impl std::fmt::Debug for CodexAuthViewState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexAuthViewState")
            .field("view", &self.view)
            .field("auth_failure", &self.auth_failure)
            .field("prompt_failure", &self.prompt_failure)
            .field("prompt_generation", &self.prompt_generation)
            .finish_non_exhaustive()
    }
}

/// `CodexAuthViewAction`. `flow` and `prompt` are ids.
#[derive(Clone, Copy)]
#[allow(missing_docs, reason = "the variants are the steps and their fields are ids or texts")]
pub enum CodexAuthViewAction<'a> {
    Start { flow: &'a str },
    Started { flow: &'a str },
    StartError { flow: &'a str, message: &'a str },
    Prompt(&'a CodexAuthPrompt),
    Event(&'a CodexAuthEvent),
    PromptValue { flow: &'a str, prompt: &'a str, generation: u64, value: &'a str },
    Responding { flow: &'a str, prompt: &'a str },
    ResponseAccepted { flow: &'a str, prompt: &'a str },
    ResponseRejected { flow: &'a str, prompt: &'a str, message: &'a str },
    Cancelling { flow: &'a str },
    CancelResult { flow: &'a str, finishing: bool },
    CancelRejected { flow: &'a str, message: &'a str },
    Done { flow: &'a str },
    Error { flow: &'a str, message: &'a str },
    SetAuthFailure { message: &'a str },
    ClearAuthFailure,
}

/// `reduceCodexAuthView`. A step of another flow, or of a prompt already replaced, changes nothing.
pub fn reduce_codex_auth_view(state: CodexAuthViewState, action: CodexAuthViewAction<'_>) -> CodexAuthViewState {
    next_state(&state, action).unwrap_or(state)
}

/// The state after `action`, or `None` when it does not apply.
fn next_state(state: &CodexAuthViewState, action: CodexAuthViewAction<'_>) -> Option<CodexAuthViewState> {
    use CodexAuthPhase as Phase;
    use CodexAuthViewAction as Action;

    let of_flow = |flow: &str| state.view.as_ref().filter(|view| view.flow_id == flow);
    let of_prompt = |flow: &str, prompt: &str| {
        of_flow(flow).and_then(|view| view.prompt.as_ref().filter(|p| p.prompt_id == prompt).map(|p| (view, p)))
    };
    // Every step that clears the draft starts a new generation.
    let cleared = |view: Option<CodexAuthView>, auth_failure: Option<&str>| CodexAuthViewState {
        view,
        auth_failure: auth_failure.map(str::to_owned),
        prompt_failure: None,
        prompt_value: String::new(),
        prompt_generation: state.prompt_generation + 1,
    };
    let accepts_steps = |view: &CodexAuthView| !matches!(view.phase, Phase::Cancelling | Phase::Finishing);

    match action {
        Action::Start { flow } => Some(cleared(
            Some(CodexAuthView {
                flow_id: flow.to_owned(),
                phase: Phase::Starting,
                prompt: None,
                action: None,
                message: "Preparing ChatGPT sign-in…".to_owned(),
            }),
            None,
        )),
        Action::Started { flow } => {
            let view = of_flow(flow).filter(|view| view.phase == Phase::Starting)?;
            let view =
                CodexAuthView { phase: Phase::Waiting, message: "Waiting for OpenAI…".to_owned(), ..view.clone() };
            Some(CodexAuthViewState { view: Some(view), ..state.clone() })
        }
        Action::StartError { flow, message } | Action::Error { flow, message } => {
            of_flow(flow)?;
            Some(cleared(None, Some(message)))
        }
        Action::Prompt(prompt) => {
            let view = of_flow(&prompt.flow_id).filter(|view| accepts_steps(view))?;
            let step =
                CodexAuthView { prompt: Some(prompt.clone()), ..view.step(Phase::Waiting, prompt.message.clone()) };
            Some(cleared(Some(step), None))
        }
        Action::Event(event) => {
            let view = of_flow(&event.flow_id).filter(|view| accepts_steps(view))?;
            let action = event.notice.is_actionable().then(|| event.notice.clone());
            let step = CodexAuthView { action, ..view.step(Phase::Waiting, event.notice.message()) };
            Some(cleared(Some(step), None))
        }
        Action::PromptValue { flow, prompt, generation, value } => {
            of_prompt(flow, prompt)
                .filter(|(view, _)| view.phase == Phase::Waiting && state.prompt_generation == generation)?;
            Some(CodexAuthViewState { prompt_value: value.to_owned(), ..state.clone() })
        }
        Action::Responding { flow, prompt } => {
            let (view, _) = of_prompt(flow, prompt)?;
            let view = CodexAuthView {
                phase: Phase::Responding,
                message: "Sending your response…".to_owned(),
                ..view.clone()
            };
            Some(cleared(Some(view), None))
        }
        Action::ResponseAccepted { flow, prompt } => {
            let (view, _) = of_prompt(flow, prompt)?;
            Some(cleared(Some(view.step(Phase::Waiting, "Waiting for OpenAI…")), None))
        }
        Action::ResponseRejected { flow, prompt, message } => {
            let (view, asked) = of_prompt(flow, prompt)?;
            let view = CodexAuthView { phase: Phase::Waiting, message: asked.message.clone(), ..view.clone() };
            Some(CodexAuthViewState {
                view: Some(view),
                prompt_failure: Some(message.to_owned()),
                prompt_value: String::new(),
                ..state.clone()
            })
        }
        Action::Cancelling { flow } => {
            Some(cleared(Some(of_flow(flow)?.step(Phase::Cancelling, "Cancelling ChatGPT sign-in…")), None))
        }
        Action::CancelResult { flow, finishing } => {
            let view = of_flow(flow)?;
            let view = if finishing {
                view.step(Phase::Finishing, "Finishing secure credential storage…")
            } else {
                view.step(Phase::Cancelling, "Cancelling ChatGPT sign-in…")
            };
            Some(CodexAuthViewState { view: Some(view), ..state.clone() })
        }
        Action::CancelRejected { flow, message } => Some(cleared(
            Some(of_flow(flow)?.step(Phase::CancelFailed, "ChatGPT sign-in is still open.")),
            Some(message),
        )),
        Action::Done { flow } => of_flow(flow).map(|_| CodexAuthViewState::default()),
        Action::SetAuthFailure { message } => {
            Some(CodexAuthViewState { auth_failure: Some(message.to_owned()), prompt_failure: None, ..state.clone() })
        }
        Action::ClearAuthFailure => Some(CodexAuthViewState { auth_failure: None, ..state.clone() }),
    }
}
