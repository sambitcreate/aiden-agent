//! Native Rune presentation. All network and persistence work is handled by the app worker.
use crate::theme::{
    self, BODY, CAPTION, CHAT_FOOTER_INSET, CHAT_GUTTER, CHAT_HEADER_HEIGHT, CHAT_HEADER_INSET,
    CHAT_MODEL_WIDTH, CHAT_WIDTH, COMPOSER_ACTION_HEIGHT, COMPOSER_INPUT_HEIGHT, COMPOSER_PADDING,
    EDITOR, HEADING, RADIUS_CARD, RADIUS_MESSAGE, SIDEBAR_WIDTH, SPACE_LG, SPACE_MD, SPACE_SM,
    SPACE_XL, SPACE_XS, SUBHEADING, TRANSCRIPT,
};
use rune::{Cx, El, ScrollSpec, TextEdit, col, el, row, text, text_input};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Markdown,
    MarkdownStyle, RadioGroup, RadioItem, Select, TextInput,
};

#[path = "ui_desktop.rs"]
pub mod desktop;
#[path = "ui_onboarding.rs"]
pub mod onboarding;
#[allow(unused_imports)] // Public adapter seam; root supplies authoritative setup snapshots.
pub use onboarding::{
    OnboardingBusy, OnboardingIntent, OnboardingPresentation, OnboardingSnapshot, OnboardingStep,
};

#[path = "ui_question.rs"]
pub mod question;
#[path = "ui_question_recap.rs"]
pub mod question_recap;
#[allow(unused_imports)] // Public fixture seam; production host does not populate it yet.
pub use question::{
    QuestionAnswer, QuestionDisplayState, QuestionOption, QuestionPrompt, QuestionSpec,
    QuestionnaireState,
};
#[allow(unused_imports)] // Read-only fixture seam; root owns authoritative timeline mapping.
pub use question_recap::{
    QuestionRecap, QuestionRecapAnswer, QuestionRecapItem, QuestionRecapOutcome, QuestionRecapRow,
};

static SEND_ICON: rune::Icon = rune::Icon {
    name: "aiden-send",
    view: 24.0,
    body: r#"<path d="M12 19V5M5 12L12 5L19 12" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static STOP_ICON: rune::Icon = rune::Icon {
    name: "aiden-stop",
    view: 24.0,
    body: r#"<rect x="5" y="5" width="14" height="14" fill="currentColor"/>"#,
};

const AUTH_RESPONSE_LIMIT: usize = 8192;
const AUTH_RESPONSE_TOO_LONG: &str = "This sign-in response is too long. Shorten it and try again.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    Onboarding {
        binding: String,
        intent: OnboardingIntent,
    },
    ChooseHostMode(HostMode),
    StartLocalHost,
    StopLocalHost,
    RefreshLocalHost,
    AddLocalWorkspace,
    ConnectLocalProvider {
        provider_id: String,
        auth_type: String,
    },
    RespondLocalAuth,
    CancelLocalAuth,
    OpenAuthUrl,
    Connect,
    Disconnect,
    Refresh,
    SelectWorkspace(String),
    SelectChat(String),
    NewChat,
    SelectModel(String),
    Send,
    Stop,
    DecideApproval {
        id: String,
        allow: bool,
    },
    // Presentation intent only. The controller owns authority, serialization and receipts.
    SubmitQuestion {
        binding: String,
        prompt_id: String,
        cancelled: bool,
        answers: Vec<QuestionAnswer>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostMode {
    Local,
    Remote,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalHostPhase {
    #[default]
    Stopped,
    Starting,
    Ready,
    Stopping,
    Failed,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalOperation {
    #[default]
    Idle,
    AddingWorkspace,
    Authenticating,
}
#[derive(Clone, Debug, Default)]
pub struct LocalProviderRow {
    pub id: String,
    pub label: String,
    pub configured: bool,
    pub supports_api_key: bool,
    pub supports_oauth: bool,
}
#[derive(Clone, Debug, Default)]
pub struct LocalHostState {
    pub phase: LocalHostPhase,
    pub owned: bool,
    pub status: String,
    pub error: Option<String>,
    pub operation: LocalOperation,
    pub providers: Vec<LocalProviderRow>,
}
#[derive(Clone, Debug)]
pub struct LocalAuthFlow {
    pub flow_id: String,
    pub provider_id: String,
    pub auth_type: String,
}
#[derive(Clone, Debug)]
pub struct LocalAuthPrompt {
    pub prompt_id: String,
    pub message: String,
    pub secret: bool,
    pub options: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct WorkspaceRow {
    pub id: String,
    pub name: String,
    pub path: String,
}
#[derive(Clone, Debug, Default)]
pub struct ChatRow {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub running: bool,
}
#[derive(Clone, Debug, Default)]
pub struct ModelRow {
    pub id: String,
    pub name: String,
    pub provider: String,
}
#[derive(Clone, Debug, Default)]
pub struct MessageRow {
    pub id: String,
    pub role: String,
    pub text: String,
    pub streaming: bool,
}
#[derive(Clone, Debug, Default)]
pub struct ApprovalRow {
    pub id: String,
    pub tool: String,
    pub description: String,
    pub detail: Option<String>,
    pub busy: bool,
    pub can_allow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConversationPresentation {
    compact: bool,
    interactive: bool,
}

pub struct UiState {
    /// Normal app entry is managed by the controller; offline/legacy fixtures opt out.
    pub desktop_mode: bool,
    pub onboarding: Option<OnboardingPresentation>,
    pub host_mode: Option<HostMode>,
    pub local_host: LocalHostState,
    pub workspace_path: TextEdit,
    pub selected_local_provider: Option<String>,
    pub auth_flow: Option<LocalAuthFlow>,
    pub auth_prompt: Option<LocalAuthPrompt>,
    pub auth_submitting: bool,
    pub auth_response: TextEdit,
    pub auth_url: Option<String>,
    pub auth_note: String,
    pub endpoint: TextEdit,
    pub pairing_code: TextEdit,
    pub pairing_payload: TextEdit,
    pub display_name: TextEdit,
    pub draft: TextEdit,
    pub connected: bool,
    pub saved_connection: bool,
    pub loading: bool,
    pub busy: bool,
    pub run_state_pending: bool,
    pub host_name: String,
    pub status: String,
    pub error: Option<String>,
    pub workspaces: Vec<WorkspaceRow>,
    pub chats: Vec<ChatRow>,
    pub models: Vec<ModelRow>,
    pub messages: Vec<MessageRow>,
    pub approvals: Vec<ApprovalRow>,
    pub pending_question: Option<QuestionnaireState>,
    pub question_recaps: Vec<QuestionRecapRow>,
    pub selected_workspace: Option<String>,
    pub selected_chat: Option<String>,
    pub selected_model: Option<String>,
    pub dark: Option<bool>,
    pub reduced_motion: bool,
    pub pending_actions: Vec<UiAction>,
    action_waker: Option<rune::Waker>,
    // The view is the only owner of the layout breakpoint. Poll has no tree/layout API.
    conversation_presentation: std::cell::Cell<Option<ConversationPresentation>>,
    question_rejected_edit: TextEdit,
    onboarding_rejected_edit: TextEdit,
    search: TextEdit,
    model_picker_open: bool,
    workspace_picker_open: bool,
    sidebar_visible: bool,
    narrow_sidebar_open: bool,
    pairing_payload_visible: bool,
    local_chat_open: bool,
    local_provider_picker_open: bool,
    settings_open: bool,
    desktop_workspace_picker_open: bool,
    desktop_workspace_search: TextEdit,
    desktop_folder_pending: bool,
    desktop_folder_request: u64,
    desktop_workspace_error: Option<String>,
    composer_rejected_edit: TextEdit,
}

impl Default for UiState {
    fn default() -> Self {
        let mut pairing_code = TextEdit::new("");
        pairing_code.set_secure(true);
        let mut pairing_payload = TextEdit::new("");
        pairing_payload.set_secure(true);
        Self {
            desktop_mode: false,
            onboarding: None,
            host_mode: None,
            local_host: LocalHostState::default(),
            workspace_path: TextEdit::new(""),
            selected_local_provider: None,
            auth_flow: None,
            auth_prompt: None,
            auth_submitting: false,
            auth_response: TextEdit::new("").secure(),
            auth_url: None,
            auth_note: String::new(),
            endpoint: TextEdit::new(""),
            pairing_code,
            pairing_payload,
            display_name: TextEdit::new("Mac"),
            draft: TextEdit::new(""),
            connected: false,
            saved_connection: false,
            loading: false,
            busy: false,
            run_state_pending: false,
            host_name: String::new(),
            status: "Ready to connect".into(),
            error: None,
            workspaces: vec![],
            chats: vec![],
            models: vec![],
            messages: vec![],
            approvals: vec![],
            pending_question: None,
            question_recaps: vec![],
            selected_workspace: None,
            selected_chat: None,
            selected_model: None,
            dark: None,
            reduced_motion: false,
            pending_actions: vec![],
            action_waker: None,
            conversation_presentation: std::cell::Cell::new(None),
            question_rejected_edit: TextEdit::new(""),
            onboarding_rejected_edit: TextEdit::new("").secure(),
            search: TextEdit::new(""),
            model_picker_open: false,
            workspace_picker_open: false,
            sidebar_visible: true,
            narrow_sidebar_open: false,
            pairing_payload_visible: false,
            local_chat_open: false,
            local_provider_picker_open: false,
            settings_open: false,
            desktop_workspace_picker_open: false,
            desktop_workspace_search: TextEdit::new(""),
            desktop_folder_pending: false,
            desktop_folder_request: 0,
            desktop_workspace_error: None,
            composer_rejected_edit: TextEdit::new("").secure(),
        }
    }
}

impl UiState {
    /// Replace an authoritative, read-only snapshot. Never build recaps from UI submissions.
    pub fn set_question_recaps(&mut self, rows: Vec<QuestionRecapRow>) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        for row in &rows {
            row.validate()?;
            if !ids.insert(&row.id) {
                return Err("Question recap IDs must be unique within a snapshot.".into());
            }
        }
        self.question_recaps = rows;
        Ok(())
    }
    /// Accepts validated controller prompts or explicit fixtures; admission stays in the controller.
    pub fn set_pending_question(
        &mut self,
        prompt: Option<QuestionPrompt>,
        display: QuestionDisplayState,
    ) -> Result<(), String> {
        let Some(prompt) = prompt else {
            self.pending_question = None;
            return Ok(());
        };
        prompt.validate()?;
        if let Some(current) = &mut self.pending_question {
            if current.prompt() == &prompt {
                current.display = display;
                return Ok(());
            }
        }
        self.pending_question = Some(QuestionnaireState::new(prompt, display)?);
        Ok(())
    }
    pub fn set_local_auth_prompt(&mut self, prompt: Option<LocalAuthPrompt>) {
        self.auth_submitting = false;
        self.auth_response.replace_text("");
        self.auth_response
            .set_secure(prompt.as_ref().is_some_and(|p| p.secret));
        self.auth_prompt = prompt;
    }
    pub fn set_action_waker(&mut self, wake: rune::Waker) {
        self.action_waker = Some(wake);
    }

    pub fn dispatch(&mut self, action: UiAction) {
        if self.desktop_mode
            && (self.settings_open
                || self.desktop_workspace_picker_open
                || self.desktop_folder_pending)
            && matches!(
                action,
                UiAction::NewChat
                    | UiAction::SelectChat(_)
                    | UiAction::SelectWorkspace(_)
                    | UiAction::SelectModel(_)
                    | UiAction::Send
                    | UiAction::Stop
                    | UiAction::Refresh
                    | UiAction::DecideApproval { .. }
                    | UiAction::SubmitQuestion { .. }
            )
        {
            return;
        }
        if self.onboarding.is_some()
            && !matches!(
                action,
                UiAction::Onboarding { .. } | UiAction::StopLocalHost
            )
        {
            return;
        }
        if let UiAction::Onboarding { binding, intent } = &action {
            let valid_auth = match intent {
                OnboardingIntent::RespondAuth { flow_id, prompt_id } => {
                    !self.auth_submitting
                        && self
                            .auth_flow
                            .as_ref()
                            .is_some_and(|flow| flow.flow_id == *flow_id)
                        && self
                            .auth_prompt
                            .as_ref()
                            .is_some_and(|prompt| prompt.prompt_id == *prompt_id)
                        && !self.auth_response.text.is_empty()
                }
                OnboardingIntent::CancelAuth { flow_id }
                | OnboardingIntent::OpenAuthUrl { flow_id } => self
                    .auth_flow
                    .as_ref()
                    .is_some_and(|flow| flow.flow_id == *flow_id),
                OnboardingIntent::BeginProvider {
                    provider_id,
                    auth_type,
                } => {
                    self.auth_flow.is_none()
                        && self.local_host.providers.iter().any(|provider| {
                            provider.id == *provider_id
                                && match auth_type.as_str() {
                                    "oauth" => provider.supports_oauth,
                                    "api_key" => provider.supports_api_key,
                                    _ => false,
                                }
                        })
                }
                _ => self.auth_flow.is_none(),
            };
            if !valid_auth
                || !self
                    .onboarding
                    .as_mut()
                    .is_some_and(|p| p.admits(binding, intent))
            {
                return;
            }
            if matches!(intent, OnboardingIntent::RespondAuth { .. }) {
                if self.auth_response.text.len() > AUTH_RESPONSE_LIMIT {
                    self.local_host.error = Some(AUTH_RESPONSE_TOO_LONG.into());
                    return;
                }
                self.auth_submitting = true;
            }
        }
        if let UiAction::SubmitQuestion {
            binding,
            prompt_id,
            cancelled,
            answers,
        } = &action
        {
            let Some(question) = &mut self.pending_question else {
                return;
            };
            if self.loading || !question.admit_response(binding, prompt_id, *cancelled, answers) {
                return;
            }
        }
        if action == UiAction::RespondLocalAuth {
            if self.auth_submitting || self.auth_prompt.is_none() || self.auth_flow.is_none() {
                return;
            }
            if self.auth_response.text.len() > AUTH_RESPONSE_LIMIT {
                self.local_host.error = Some(AUTH_RESPONSE_TOO_LONG.into());
                return;
            }
            if self.local_host.error.as_deref() == Some(AUTH_RESPONSE_TOO_LONG) {
                self.local_host.error = None;
            }
            self.auth_submitting = true;
        }
        if let UiAction::DecideApproval { id, allow } = &action {
            let Some(card) = self.approvals.iter_mut().find(|card| card.id == *id) else {
                return;
            };
            if card.busy || (*allow && !card.can_allow) {
                return;
            }
            card.busy = true;
        }
        self.pending_actions.push(action);
        // Rune polls before handling input and sleeps when the resulting frame is at rest.
        // Request another poll after publishing the action, even when no visual state changed.
        if let Some(wake) = &self.action_waker {
            wake();
        }
    }
    pub fn can_send(&self) -> bool {
        self.chat_visible()
            && self.onboarding.is_none()
            && !self.desktop_workspace_picker_open
            && !self.desktop_folder_pending
            && self.pending_question.is_none()
            && self.auth_flow.is_none()
            && !self.loading
            && !self.busy
            && !self.run_state_pending
            && self.selected_workspace.is_some()
            && self.selected_model.is_some()
            && !self.draft.text.trim().is_empty()
    }

    pub fn chat_visible(&self) -> bool {
        self.connected
            && !self.settings_open
            && match self.host_mode {
                Some(HostMode::Remote) => true,
                Some(HostMode::Local) => {
                    self.local_chat_open && self.local_host.phase == LocalHostPhase::Ready
                }
                None => false,
            }
    }

    fn conversation_visible_at(&self, compact: bool) -> bool {
        self.chat_visible() && !(compact && self.narrow_sidebar_open)
    }

    fn conversation_uncovered(&self) -> bool {
        self.auth_flow.is_none()
            && !self.settings_open
            && !self.desktop_workspace_picker_open
            && !self.desktop_folder_pending
            && self.onboarding.is_none()
            && self.auth_prompt.is_none()
            && !self.model_picker_open
            && !self.workspace_picker_open
            && !self.local_provider_picker_open
    }

    /// Window shortcuts and deferred focus share the view's mounted conversation boundary.
    /// Recheck live state as well, so a handler that hides it cannot reuse old metadata.
    pub fn conversation_interactive(&self) -> bool {
        self.conversation_presentation
            .get()
            .is_some_and(|presentation| {
                presentation.interactive
                    && self.conversation_visible_at(presentation.compact)
                    && self.conversation_uncovered()
            })
    }

    fn record_conversation_presentation(&self, compact: bool) {
        let presentation = ConversationPresentation {
            compact,
            interactive: self.conversation_visible_at(compact) && self.conversation_uncovered(),
        };
        if self.conversation_presentation.replace(Some(presentation)) != Some(presentation) {
            // One follow-up poll observes the committed layout. Stable rebuilds never wake.
            if let Some(wake) = &self.action_waker {
                wake();
            }
        }
    }

    pub fn show_local_conversations(&mut self) -> bool {
        let ready = self.local_conversations_ready();
        if ready {
            self.local_chat_open = true;
        }
        ready
    }

    /// Desktop visibility is independent of send readiness. Root calls this only after
    /// authoritative startup/setup completion; workspace and model selection stay real.
    pub fn show_desktop_conversations(&mut self) -> bool {
        let ready = self.desktop_mode
            && self.onboarding.is_none()
            && self.host_mode == Some(HostMode::Local)
            && self.local_host.phase == LocalHostPhase::Ready
            && self.connected;
        if ready {
            self.settings_open = false;
            self.local_chat_open = true;
            self.desktop_workspace_picker_open = false;
        }
        ready
    }

    fn open_desktop_settings(&mut self) -> bool {
        if !self.desktop_mode
            || self.host_mode != Some(HostMode::Local)
            || self.onboarding.is_some()
            || self.auth_flow.is_some()
        {
            return false;
        }
        self.settings_open = true;
        self.desktop_workspace_picker_open = false;
        self.model_picker_open = false;
        self.workspace_picker_open = false;
        self.narrow_sidebar_open = false;
        true
    }

    fn return_to_desktop(&mut self) {
        if !self.desktop_mode
            || self.host_mode != Some(HostMode::Local)
            || self.onboarding.is_some()
            || self.auth_flow.is_some()
        {
            return;
        }
        self.settings_open = false;
        self.local_chat_open = self.connected && self.local_host.phase == LocalHostPhase::Ready;
    }

    fn open_desktop_workspace_picker(&mut self) -> bool {
        if !desktop::navigation_ready(self) {
            return false;
        }
        self.desktop_workspace_search.replace_text("");
        self.desktop_workspace_picker_open = true;
        true
    }

    fn local_conversations_ready(&self) -> bool {
        let ready = self.onboarding.is_none()
            && self.host_mode == Some(HostMode::Local)
            && self.local_host.phase == LocalHostPhase::Ready
            && self.connected
            && self
                .selected_workspace
                .as_ref()
                .is_some_and(|id| self.workspaces.iter().any(|w| &w.id == id))
            && self
                .selected_model
                .as_ref()
                .is_some_and(|id| self.models.iter().any(|m| &m.id == id));
        ready
    }
}

pub fn view(s: &UiState, cx: &mut Cx<UiState>) -> El {
    if s.reduced_motion {
        cx.reduced_motion(true);
    }
    let k = theme::kit(s.dark.unwrap_or_else(|| cx.system_dark()));
    let mut overlays = Vec::new();
    let compact = cx
        .layout_size("aiden-window")
        .is_some_and(|size| size[0] < 850.0);
    s.record_conversation_presentation(compact);
    let content = if s.onboarding.is_some() {
        onboarding::view(s, cx, k)
    } else if s.desktop_mode
        && s.host_mode != Some(HostMode::Remote)
        && !s.settings_open
        && (s.host_mode.is_none()
            || !s.connected
            || s.local_host.phase != LocalHostPhase::Ready
            || !s.local_chat_open)
    {
        desktop::startup(s, k)
    } else if s.desktop_mode && s.settings_open && s.host_mode == Some(HostMode::Local) {
        local_settings(s, k, &mut overlays)
    } else if s.host_mode.is_none() {
        host_choice(k)
    } else if s.host_mode == Some(HostMode::Local)
        && (!s.local_chat_open || !s.connected || s.local_host.phase != LocalHostPhase::Ready)
    {
        local_settings(s, k, &mut overlays)
    } else if s.connected {
        let show_sidebar = s.sidebar_visible && !compact;
        if !s.conversation_visible_at(compact) {
            col()
                .key("compact-navigation")
                .w_full()
                .h_full()
                .fill(k.c.bg_deep)
                .child(
                    Button::new("Back to conversation")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut UiState| s.narrow_sidebar_open = false)
                        .build(k)
                        .key("close-conversations"),
                )
                .child(sidebar(s, k, &mut overlays).w_full().grow(1.0).shrink())
        } else {
            let mut body = row()
                .key("connected-split")
                .w_full()
                .h_full()
                .items_stretch();
            if show_sidebar {
                body = body.child(sidebar(s, k, &mut overlays));
            }
            body.child(conversation(s, k, show_sidebar, &mut overlays))
        }
    } else {
        connect(s, k)
    };
    desktop::project_picker(s, k, &mut overlays);
    rune_kit::root(
        col()
            .key("aiden-window")
            .role("window")
            .label("Aiden")
            .w_full()
            .h_full()
            .fill(k.c.page)
            .child(content),
        overlays,
    )
}

fn button(label: &str, key: &str, action: UiAction, enabled: bool, primary: bool, k: &Kit) -> El {
    Button::new(label)
        .control_size(ControlSize::ExtraLarge)
        .variant(if primary {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Ghost
        })
        .disabled(!enabled)
        .on_press(move |s: &mut UiState| s.dispatch(action.clone()))
        .build(k)
        .key(key)
}

fn caption(value: impl Into<String>, k: &Kit) -> El {
    text(value).font(CAPTION).color(k.c.text_muted).wrap()
}
fn body(value: impl Into<String>, k: &Kit) -> El {
    text(value).font(BODY).color(k.c.text_base).wrap()
}

fn appearance(k: &Kit) -> El {
    let dark = k.dark;
    Button::new(if dark {
        "Light appearance"
    } else {
        "Dark appearance"
    })
    .variant(ButtonVariant::GhostMuted)
    .control_size(ControlSize::Large)
    .on_press(move |s: &mut UiState| s.dark = Some(!dark))
    .build(k)
    .key("appearance")
}

fn host_choice(k: &Kit) -> El {
    let choice = |title: &str, detail: &str, key: &str, mode: HostMode| {
        col()
            .key(key)
            .role("button")
            .label(format!("{title}. {detail}"))
            .focusable(true)
            .focus_ring(2.0, 2.0, k.c.border_focus)
            .w_full()
            .padding(SPACE_XL)
            .gap(SPACE_SM)
            .radius(RADIUS_CARD)
            .fill(k.c.bg_base)
            .hover(k.c.hover)
            .press(k.c.pressed)
            .on_press(move |s: &mut UiState| s.dispatch(UiAction::ChooseHostMode(mode)))
            .child(text(title).font(SUBHEADING).color(k.c.text_base))
            .child(body(detail, k))
    };
    col().w_full().h_full().padding(SPACE_XL)
        .child(row().w_full().child(el().grow(1.0)).child(appearance(k)))
        .child(col().grow(1.0).shrink().w_full().center().gap(SPACE_XL)
            .child(col().w_full().max_w(480.0).gap(SPACE_XL)
                .child(text("Aiden").font(HEADING).color(k.c.text_base))
                .child(body("Where would you like Aiden to run?", k))
                .child(choice("Run on this Mac", "Run the Aiden server here, connect a provider, and work in your local folders.", "choose-local", HostMode::Local))
                .child(choice("Connect an existing host", "Continue work on another Mac or an Aiden server you already run.", "choose-remote", HostMode::Remote))))
        .child(caption("Aiden Rune · Native macOS server preview", k).self_center())
}

fn group(title: &str, content: El, k: &Kit) -> El {
    col()
        .w_full()
        .gap(SPACE_SM)
        .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
        .child(
            col()
                .w_full()
                .padding(SPACE_LG)
                .gap(SPACE_MD)
                .radius(RADIUS_CARD)
                .fill(k.c.bg_base)
                .child(content),
        )
}

fn local_settings(s: &UiState, k: &Kit, overlays: &mut Vec<El>) -> El {
    let ready = s.local_host.phase == LocalHostPhase::Ready;
    let idle = s.local_host.operation == LocalOperation::Idle && s.auth_flow.is_none();
    let chat_ready = s.local_conversations_ready();
    let phase_label = match s.local_host.phase {
        LocalHostPhase::Stopped => "Stopped",
        LocalHostPhase::Starting => "Starting Aiden…",
        LocalHostPhase::Ready => "Running on this Mac",
        LocalHostPhase::Stopping => "Stopping Aiden…",
        LocalHostPhase::Failed => "Could not start Aiden",
    };
    let mut server = col().w_full().gap(SPACE_MD).child(
        text(phase_label)
            .font(k.ty.ui_medium)
            .color(if ready { k.c.success.fg } else { k.c.text_base })
            .role("status"),
    );
    if !s.local_host.status.is_empty() {
        server = server.child(caption(&s.local_host.status, k));
    }
    if s.auth_flow.is_none() {
        if let Some(error) = &s.local_host.error {
            server = server.child(notice(error, true, k));
        }
    }
    let mut server_actions = row().flex_wrap().gap(SPACE_SM);
    if matches!(
        s.local_host.phase,
        LocalHostPhase::Stopped | LocalHostPhase::Failed
    ) {
        server_actions = server_actions.child(button(
            if s.local_host.phase == LocalHostPhase::Failed {
                "Retry start"
            } else {
                "Start Aiden"
            },
            "start-local-host",
            UiAction::StartLocalHost,
            idle,
            true,
            k,
        ));
    }
    if ready && s.local_host.owned {
        server_actions = server_actions.child(button(
            "Stop Aiden",
            "stop-local-host",
            UiAction::StopLocalHost,
            idle,
            false,
            k,
        ));
    }
    server_actions = server_actions.child(button(
        "Refresh status",
        "refresh-local-host",
        UiAction::RefreshLocalHost,
        idle && !matches!(
            s.local_host.phase,
            LocalHostPhase::Starting | LocalHostPhase::Stopping
        ),
        false,
        k,
    ));
    server = server.child(server_actions);
    if ready && !s.local_host.owned {
        server = server.child(caption(
            "This server was started outside Rune. Stop it from the application that started it.",
            k,
        ));
    }
    let input = theme::input_kit(k);
    let mut workspace=col().w_full().gap(SPACE_MD)
        .child(caption("Choose a folder for Aiden to work in. New workspaces ask before using tools.",k))
        .child(field("Folder","local-workspace-path",TextInput::new(&s.workspace_path).plain().width(None)
            .placeholder("/Users/you/Projects/project").disabled(!ready||!idle)
            .on_edit(|s:&mut UiState| &mut s.workspace_path).build(&input),k))
        .child(row().flex_wrap().gap(SPACE_SM)
            .child(Button::new("Browse…").variant(ButtonVariant::Ghost).control_size(ControlSize::ExtraLarge)
                .disabled(!ready||!idle).on_press_tx(|_:&mut UiState,tx| {
                    tx.open_folder(rune::FileDialogOptions {title:"Choose an Aiden workspace".into(),..Default::default()},
                        |s:&mut UiState,result,_| match result {
                            Ok(Some(path))=>s.workspace_path.replace_text(path.to_string_lossy().into_owned()),
                            Ok(None)=>{}, Err(_)=>s.local_host.error=Some("Could not open the folder picker. Enter the folder path instead.".into()),
                        });
                }).build(k).key("browse-local-workspace"))
            .child(button(if s.local_host.operation==LocalOperation::AddingWorkspace {"Adding…"} else {"Add workspace"},"add-local-workspace",UiAction::AddLocalWorkspace,
                ready&&idle&&!s.workspace_path.text.trim().is_empty(),true,k)));
    if !s.workspaces.is_empty() {
        workspace = workspace.child(caption(
            format!(
                "{} workspace{} available",
                s.workspaces.len(),
                if s.workspaces.len() == 1 { "" } else { "s" }
            ),
            k,
        ));
    }
    let names: Vec<String> = s
        .local_host
        .providers
        .iter()
        .map(|p| p.label.clone())
        .collect();
    let selected = s
        .local_host
        .providers
        .iter()
        .position(|p| Some(&p.id) == s.selected_local_provider.as_ref());
    let provider = Select::new("local-provider", &names)
        .width(360.0)
        .current(selected.map(|i| names[i].as_str()))
        .placeholder("Choose a provider")
        .disabled(!ready || !idle || names.is_empty())
        .open(s.local_provider_picker_open)
        .on_toggle(|s: &mut UiState| s.local_provider_picker_open = !s.local_provider_picker_open)
        .on_close(|s: &mut UiState| s.local_provider_picker_open = false)
        .on_choose(|s: &mut UiState, label, _| {
            s.local_provider_picker_open = false;
            s.selected_local_provider = s
                .local_host
                .providers
                .iter()
                .find(|p| p.label == label)
                .map(|p| p.id.clone());
            s.auth_response.replace_text("");
        })
        .build(k, overlays)
        .label("Model provider");
    let mut providers = col().w_full().gap(SPACE_MD).child(provider);
    if let Some(p) = selected.map(|i| &s.local_host.providers[i]) {
        if p.configured {
            providers = providers.child(caption("Credentials configured on this Mac", k));
        }
        if s.auth_flow.is_none() {
            let mut actions = row().flex_wrap().gap(SPACE_SM);
            if p.supports_api_key {
                actions = actions.child(button(
                    "Connect with API key",
                    "connect-local-api-key",
                    UiAction::ConnectLocalProvider {
                        provider_id: p.id.clone(),
                        auth_type: "api_key".into(),
                    },
                    ready && idle,
                    true,
                    k,
                ));
            }
            if p.supports_oauth {
                actions = actions.child(button(
                    "Sign in with browser",
                    "connect-local-oauth",
                    UiAction::ConnectLocalProvider {
                        provider_id: p.id.clone(),
                        auth_type: "oauth".into(),
                    },
                    ready && idle,
                    !p.supports_api_key,
                    k,
                ));
            }
            providers = providers.child(actions);
            if !p.supports_api_key && !p.supports_oauth {
                providers =
                    providers.child(caption("This provider has no supported sign-in method.", k));
            }
        }
    } else {
        providers = providers.child(caption(
            if ready && names.is_empty() {
                "No providers are available in the installed server runtime."
            } else {
                "Start Aiden, then choose a provider to connect."
            },
            k,
        ));
    }
    if s.auth_flow.is_some() {
        providers = providers.child(auth_controls(s, k));
    }
    providers=providers.child(caption("Credentials are saved encrypted on this Mac. Sign-in and validation start only when you choose Connect or Sign in.",k));
    let mut page = col()
        .w_full()
        .max_w(640.0)
        .self_center()
        .gap(SPACE_XL)
        .child(
            text(if s.desktop_mode {
                "Connection settings"
            } else {
                "Host settings"
            })
            .font(HEADING)
            .color(k.c.text_base),
        )
        .child(body("Run Aiden on this Mac", k))
        .child(group("Aiden server", server, k))
        .child(group("Workspaces", workspace, k))
        .child(group("Providers", providers, k));
    if let Some(error) = &s.error {
        page = page.child(notice(error, true, k));
    }
    if chat_ready && !s.desktop_mode {
        page = page.child(
            Button::new("Open conversations")
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::ExtraLarge)
                .on_press(|s: &mut UiState| {
                    s.show_local_conversations();
                })
                .build(k)
                .key("open-local-conversations"),
        );
    }
    let mut header = row().w_full().gap(SPACE_SM).center_y();
    if s.desktop_mode {
        header = header.child(
            Button::new("Back to Aiden")
                .variant(ButtonVariant::Ghost)
                .disabled(s.auth_flow.is_some())
                .on_press(|s: &mut UiState| s.return_to_desktop())
                .build(k)
                .key("desktop-return"),
        );
    }
    if matches!(
        s.local_host.phase,
        LocalHostPhase::Stopped | LocalHostPhase::Failed
    ) && !s.local_host.owned
        && s.auth_flow.is_none()
    {
        header = header.child(
            Button::new(if s.desktop_mode {
                "Connect to another Aiden host…"
            } else {
                "Choose another host"
            })
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut UiState| {
                    if s.desktop_mode {
                        desktop::connect_other_host(s);
                    } else {
                        s.host_mode = None;
                    }
                })
                .build(k)
                .key("choose-another-host"),
        );
    }
    header = header.child(el().grow(1.0)).child(appearance(k));
    col()
        .key("local-host-settings")
        .w_full()
        .h_full()
        .padding(SPACE_XL)
        .gap(SPACE_MD)
        .child(header)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .w_full()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(SPACE_LG)
                .child(page.py(SPACE_LG)),
        )
}

fn auth_controls(s: &UiState, k: &Kit) -> El {
    auth_controls_for(s, k, None)
}

fn auth_edit_admitted(s: &UiState, binding: Option<&str>, flow_id: &str, prompt_id: &str) -> bool {
    !s.auth_submitting
        && s.auth_flow
            .as_ref()
            .is_some_and(|flow| flow.flow_id == flow_id)
        && s.auth_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.prompt_id == prompt_id)
        && match binding {
            None => s.onboarding.is_none(),
            Some(binding) => s.onboarding.as_ref().is_some_and(|p| {
                p.snapshot.binding == binding
                    && !p.snapshot.revision.is_empty()
                    && !p.snapshot.requires_reload
                    && matches!(
                        p.snapshot.busy,
                        OnboardingBusy::Idle | OnboardingBusy::ConnectingProvider
                    )
            }),
        }
}

fn auth_controls_for(s: &UiState, k: &Kit, binding: Option<&str>) -> El {
    let auth_enabled = s
        .auth_flow
        .as_ref()
        .zip(s.auth_prompt.as_ref())
        .is_some_and(|(flow, prompt)| {
            auth_edit_admitted(s, binding, &flow.flow_id, &prompt.prompt_id)
        });
    let bound_action = |fallback: UiAction, intent: OnboardingIntent| {
        binding.map_or(fallback, |binding| UiAction::Onboarding {
            binding: binding.into(),
            intent,
        })
    };
    let flow_id = s
        .auth_flow
        .as_ref()
        .map(|flow| flow.flow_id.clone())
        .unwrap_or_default();
    let respond = bound_action(
        UiAction::RespondLocalAuth,
        OnboardingIntent::RespondAuth {
            flow_id: flow_id.clone(),
            prompt_id: s
                .auth_prompt
                .as_ref()
                .map(|prompt| prompt.prompt_id.clone())
                .unwrap_or_default(),
        },
    );
    let mut flow = col()
        .key("local-auth-flow")
        .w_full()
        .gap(SPACE_MD)
        .role("group")
        .label("Provider sign-in");
    if !s.auth_note.is_empty() {
        flow = flow.child(body(&s.auth_note, k).selectable(true).role("status"));
    }
    if s.auth_url.is_some() {
        flow = flow.child(button(
            "Open sign-in page",
            "open-auth-url",
            bound_action(
                UiAction::OpenAuthUrl,
                OnboardingIntent::OpenAuthUrl {
                    flow_id: flow_id.clone(),
                },
            ),
            true,
            false,
            k,
        ));
    }
    if let Some(prompt) = &s.auth_prompt {
        if prompt.options.is_empty() {
            let mut edit = s.auth_response.clone();
            edit.set_secure(prompt.secret);
            let input = theme::input_kit(k);
            let edit_binding = binding.map(str::to_owned);
            let edit_flow = flow_id.clone();
            let edit_prompt = prompt.prompt_id.clone();
            let submit = respond.clone();
            let field_input = TextInput::new(&edit)
                .plain()
                .width(None)
                .disabled(!auth_enabled)
                .placeholder(if prompt.secret {
                    "Enter secret"
                } else {
                    "Enter response"
                })
                .on_edit(move |s: &mut UiState| {
                    if auth_edit_admitted(s, edit_binding.as_deref(), &edit_flow, &edit_prompt) {
                        &mut s.auth_response
                    } else {
                        &mut s.onboarding_rejected_edit
                    }
                })
                .on_submit(move |s: &mut UiState, _| {
                    if !s.auth_submitting && !s.auth_response.text.is_empty() {
                        s.dispatch(submit.clone());
                    }
                })
                .build(&input);
            flow = flow.child(field(
                &prompt.message,
                "local-auth-response",
                field_input,
                k,
            ));
        } else {
            let mut options = RadioGroup::new()
                .label(&prompt.message)
                .disabled(!auth_enabled);
            for (id, label) in &prompt.options {
                let selected = s.auth_response.text == *id;
                let id = id.clone();
                let option_binding = binding.map(str::to_owned);
                let option_flow = flow_id.clone();
                let option_prompt = prompt.prompt_id.clone();
                options = options.item(RadioItem::new(label, selected).on_select(
                    move |s: &mut UiState| {
                        if auth_edit_admitted(
                            s,
                            option_binding.as_deref(),
                            &option_flow,
                            &option_prompt,
                        ) {
                            s.auth_response.replace_text(id.clone());
                        }
                    },
                ));
            }
            flow = flow.child(options.build(k).key("local-auth-options"));
        }
        if let Some(error) = &s.local_host.error {
            flow = flow.child(notice(error, true, k).key("local-auth-error"));
        }
        flow = flow.child(button(
            if s.auth_submitting {
                "Checking…"
            } else {
                "Continue"
            },
            "respond-local-auth",
            respond,
            auth_enabled && !s.auth_response.text.is_empty(),
            true,
            k,
        ));
    } else {
        flow = flow.child(caption("Waiting for the provider…", k));
    }
    flow.child(button(
        "Cancel sign-in",
        "cancel-local-auth",
        bound_action(
            UiAction::CancelLocalAuth,
            OnboardingIntent::CancelAuth { flow_id },
        ),
        true,
        false,
        k,
    ))
}

fn connect(s: &UiState, k: &Kit) -> El {
    let inputs = theme::input_kit(k);
    let ready = !s.loading
        && (s.saved_connection
            || !s.pairing_payload.text.trim().is_empty()
            || (!s.endpoint.text.trim().is_empty() && !s.pairing_code.text.trim().is_empty()));
    let mut form = col().key("connect-form").w_full().max_w(432.0).gap(SPACE_LG)
        .child(text("Aiden").font(HEADING).color(k.c.text_base))
        .child(text("Connect to your Aiden host").font(SUBHEADING).color(k.c.text_base).wrap())
        .child(body("Continue your workspaces and conversations on this Mac.", k))
        .child(caption("On your Aiden host, open Settings → Connections → Control this device → On the same Wi-Fi → Connect a device. Choose Enable and show code, then enter the address and setup code below.", k))
        .child(field("Host address", "host-address", TextInput::new(&s.endpoint)
            .plain().width(None).placeholder("https://your-host.local:49320/api/aiden/v1")
            .disabled(s.loading).on_edit(|s: &mut UiState| &mut s.endpoint).build(&inputs), k))
        .child(row().gap(SPACE_MD).items_stretch()
            .child(col().w(132.0).child(field("Setup code", "setup-code", TextInput::new(&s.pairing_code)
                .secure().plain().width(None).placeholder("Setup code")
                .disabled(s.loading).on_edit(|s: &mut UiState| &mut s.pairing_code).build(&inputs), k)))
            .child(col().grow(1.0).shrink().child(field("Device name", "device-name", TextInput::new(&s.display_name)
                .plain().width(None).placeholder("Mac")
                .disabled(s.loading).on_edit(|s: &mut UiState| &mut s.display_name).build(&inputs), k))))
        .child(Button::new(if s.pairing_payload_visible { "Use address and code" } else { "Use QR payload instead" })
            .variant(ButtonVariant::GhostMuted).disabled(s.loading)
            .on_press(|s: &mut UiState| {
                s.pairing_payload_visible = !s.pairing_payload_visible;
                if !s.pairing_payload_visible { s.pairing_payload.replace_text(""); }
            })
            .build(k).key("pairing-payload-disclosure").self_start());
    if s.pairing_payload_visible || !s.pairing_payload.text.is_empty() {
        form = form.child(field(
            "QR pairing payload",
            "pairing-link",
            TextInput::new(&s.pairing_payload)
                .secure()
                .plain()
                .width(None)
                .placeholder("Paste QR payload JSON")
                .disabled(s.loading)
                .on_edit(|s: &mut UiState| &mut s.pairing_payload)
                .build(&inputs),
            k,
        ));
    }
    if let Some(error) = &s.error {
        form = form.child(notice(error, true, k));
    }
    if s.loading {
        form = form.child(caption(&s.status, k));
    }
    let reconnect = s.saved_connection
        && s.pairing_payload.text.trim().is_empty()
        && s.pairing_code.text.trim().is_empty();
    form = form.child(button(if s.loading { "Connecting…" } else if reconnect { "Reconnect" } else { "Connect" }, "connect", UiAction::Connect, ready, true, k).w_full())
        .child(caption("Your Aiden host runs the agent and keeps your workspace files. Pairing credentials are stored in this Mac's Keychain.", k));
    if s.saved_connection {
        form = form.child(
            button(
                "Forget connection",
                "forget-connection",
                UiAction::Disconnect,
                !s.loading,
                false,
                k,
            )
            .self_start(),
        );
    }
    col()
        .w_full()
        .h_full()
        .padding(SPACE_XL)
        .child(
            row()
                .w_full()
                .child(
                    Button::new("Choose another host")
                        .variant(ButtonVariant::Ghost)
                        .disabled(s.loading)
                        .on_press(|s: &mut UiState| {
                            if s.desktop_mode {
                                s.settings_open = false;
                                s.dispatch(UiAction::ChooseHostMode(HostMode::Local));
                            } else {
                                s.host_mode = None;
                            }
                        })
                        .build(k)
                        .key("choose-another-host"),
                )
                .child(el().grow(1.0))
                .child(appearance(k)),
        )
        .child(
            col()
                .key("connect-scroll")
                .grow(1.0)
                .shrink()
                .w_full()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(SPACE_LG)
                .child(col().w_full().items_center().py(SPACE_XL).child(form)),
        )
        .child(caption("Aiden Rune · Native macOS preview", k).self_center())
}

fn field(label: &str, key: &str, input: El, k: &Kit) -> El {
    col()
        .key(key)
        .gap(SPACE_XS)
        .w_full()
        .child(caption(label, k))
        .child(
            el().w_full()
                .radius(RADIUS_CARD)
                .fill(k.c.layer_02)
                .px(SPACE_SM)
                .py(SPACE_XS)
                .child(input.label(label)),
        )
}

fn sidebar(s: &UiState, k: &Kit, overlays: &mut Vec<El>) -> El {
    let names: Vec<String> = s.workspaces.iter().map(|w| w.name.clone()).collect();
    let selected = s
        .workspaces
        .iter()
        .position(|w| Some(&w.id) == s.selected_workspace.as_ref());
    let workspace = if s.desktop_mode && s.host_mode == Some(HostMode::Local) {
        desktop::workspace_button(s, k)
    } else {
        Select::new("workspace", &names)
            .width(SIDEBAR_WIDTH - SPACE_XL * 2.0)
            .current(selected.map(|i| names[i].as_str()))
            .placeholder("Choose workspace")
            .open(s.workspace_picker_open)
            .disabled(s.loading || s.busy)
            .on_toggle(|s: &mut UiState| s.workspace_picker_open = !s.workspace_picker_open)
            .on_close(|s: &mut UiState| s.workspace_picker_open = false)
            .on_choose(|s: &mut UiState, name, _| {
                s.workspace_picker_open = false;
                if let Some(w) = s.workspaces.iter().find(|w| w.name == name) {
                    s.dispatch(UiAction::SelectWorkspace(w.id.clone()));
                }
            })
            .build(k, overlays)
            .label("Workspace")
    };
    let query = s.search.text.to_lowercase();
    let matching: Vec<_> = s
        .chats
        .iter()
        .filter(|c| {
            format!("{} {}", c.title, c.subtitle)
                .to_lowercase()
                .contains(&query)
        })
        .collect();
    let mut chats = col().key("chat-list").gap(SPACE_XS).w_full();
    if s.loading && s.chats.is_empty() {
        chats = chats.child(caption("Loading conversations…", k));
    } else if matching.is_empty() {
        chats = chats.child(caption(
            if query.is_empty() {
                "No conversations yet. Start a new chat in this workspace."
            } else {
                "No matching conversations."
            },
            k,
        ));
    }
    for chat in matching {
        let id = chat.id.clone();
        let selected = s.selected_chat.as_ref() == Some(&chat.id);
        let mut item = col()
            .key(format!("chat-{}", chat.id))
            .role("button")
            .label(&chat.title)
            .focusable(true)
            .focus_ring(2.0, 2.0, k.c.border_focus)
            .w_full()
            .padding(SPACE_MD)
            .gap(SPACE_XS)
            .radius(RADIUS_CARD)
            .fill(if selected {
                theme::selection(k)
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(k.c.hover)
            .press(k.c.pressed)
            .on_press(move |s: &mut UiState| {
                s.narrow_sidebar_open = false;
                s.dispatch(UiAction::SelectChat(id.clone()));
            })
            .child(
                text(if chat.title.is_empty() {
                    "New conversation"
                } else {
                    &chat.title
                })
                .font(BODY)
                .color(k.c.text_base)
                .truncate(),
            );
        if chat.running {
            item = item.child(caption("Working", k));
        } else if !chat.subtitle.is_empty() {
            item = item.child(caption(&chat.subtitle, k));
        }
        chats = chats.child(item);
    }
    col()
        .key("sidebar")
        .role("navigation")
        .label("Workspaces and conversations")
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(k.c.bg_deep)
        .padding(SPACE_LG)
        .gap(SPACE_LG)
        .child(
            row()
                .center_y()
                .child(text("Aiden").font(SUBHEADING).color(k.c.text_base))
                .child(el().grow(1.0))
                .child(button(
                    "New chat",
                    "new-chat",
                    UiAction::NewChat,
                    !s.loading && !s.busy && s.selected_workspace.is_some(),
                    false,
                    k,
                )),
        )
        .child(workspace)
        .child(
            TextInput::new(&s.search)
                .plain()
                .width(None)
                .placeholder("Search conversations")
                .on_edit(|s: &mut UiState| &mut s.search)
                .build(k)
                .key("chat-search")
                .label("Search conversations"),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .w_full()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(SPACE_LG)
                .child(chats),
        )
        .child(caption(
            if s.desktop_mode && s.host_mode == Some(HostMode::Local) {
                "Aiden on this Mac"
            } else if s.host_name.is_empty() {
                "Connected to Aiden"
            } else {
                &s.host_name
            },
            k,
        ))
        .child(
            row()
                .flex_wrap()
                .gap(SPACE_XS)
                .child(button(
                    "Refresh",
                    "refresh",
                    UiAction::Refresh,
                    !s.loading,
                    false,
                    k,
                ))
                .child(if s.host_mode == Some(HostMode::Local) {
                    Button::new(if s.desktop_mode {
                        "Settings"
                    } else {
                        "Host settings"
                    })
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::ExtraLarge)
                    .on_press(|s: &mut UiState| {
                        if s.desktop_mode {
                            s.open_desktop_settings();
                        } else {
                            s.local_chat_open = false;
                        }
                    })
                    .build(k)
                    .key("host-settings")
                } else {
                    button(
                        "Disconnect",
                        "disconnect",
                        UiAction::Disconnect,
                        !s.busy,
                        false,
                        k,
                    )
                }),
        )
        .child(appearance(k))
}

fn conversation(s: &UiState, k: &Kit, has_sidebar: bool, overlays: &mut Vec<El>) -> El {
    let title = s
        .chats
        .iter()
        .find(|c| Some(&c.id) == s.selected_chat.as_ref())
        .map(|c| c.title.as_str())
        .filter(|t| !t.is_empty())
        .unwrap_or("New conversation");
    let workspace_name = s
        .workspaces
        .iter()
        .find(|w| Some(&w.id) == s.selected_workspace.as_ref())
        .map(|w| w.name.as_str())
        .unwrap_or("Choose a workspace");
    let mut header = row()
        .key("chat-header")
        .w_full()
        .min_h(CHAT_HEADER_HEIGHT)
        .px(CHAT_HEADER_INSET)
        .gap(SPACE_MD)
        .center_y();
    if !has_sidebar {
        header = header.child(
            Button::new("Conversations")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut UiState| s.narrow_sidebar_open = true)
                .build(k)
                .key("show-conversations"),
        );
    }
    header = header.child(
        row()
            .grow(1.0)
            .shrink()
            .center_y()
            .gap(SPACE_MD)
            .child(
                text(title)
                    .font(BODY)
                    .color(k.c.text_base)
                    .truncate()
                    .shrink(),
            )
            .child(caption(workspace_name, k).truncate().max_w(120.0)),
    );
    if !has_sidebar {
        header = header.child(button(
            "New chat",
            "header-new-chat",
            UiAction::NewChat,
            !s.busy && s.selected_workspace.is_some(),
            false,
            k,
        ));
        if s.desktop_mode && s.host_mode == Some(HostMode::Local) {
            header = header.child(desktop::workspace_button(s, k)).child(
                Button::new("Settings")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut UiState| {
                        s.open_desktop_settings();
                    })
                    .build(k)
                    .key("desktop-header-settings"),
            );
        }
    }
    let mut content = col()
        .grow(1.0)
        .shrink()
        .w_full()
        .fill(k.c.page)
        .child(header);
    if let Some(error) = &s.error {
        content = content.child(
            row()
                .w_full()
                .px(SPACE_XL)
                .gap(SPACE_SM)
                .center_y()
                .child(notice(recovery_text(s.host_mode, error), true, k).grow(1.0))
                .child(button(
                    "Retry",
                    "retry",
                    UiAction::Refresh,
                    !s.loading,
                    false,
                    k,
                )),
        );
    }
    let mut transcript = col()
        .key("transcript-content")
        .w_full()
        .max_w(CHAT_WIDTH)
        .self_center()
        .px(CHAT_GUTTER)
        .gap(SPACE_XL)
        .py(SPACE_XL);
    if s.messages.is_empty() {
        transcript = transcript.child(if desktop::is_welcome(s) {
            desktop::welcome(s, k)
        } else {
            empty_thread(s, k)
        });
    } else {
        for message in &s.messages {
            transcript = transcript.child(message_view(message, k));
            // Root supplies ordering and anchors. Orphans have no invented append position.
            for recap in s
                .question_recaps
                .iter()
                .filter(|row| row.after_message_id == message.id)
            {
                transcript = transcript.child(question_recap::view(recap, k));
            }
        }
    }
    if s.busy {
        transcript = transcript.child(
            caption(
                if s.status.is_empty() {
                    "Aiden is working…"
                } else {
                    &s.status
                },
                k,
            )
            .key("working-status")
            .role("status"),
        );
    }
    content = content.child(
        col()
            .key("transcript")
            .role("log")
            .label("Conversation")
            .grow(1.0)
            .shrink()
            .w_full()
            .scroll(ScrollSpec { stick_bottom: true })
            .scroll_edge_fade(SPACE_LG)
            .child(transcript),
    );
    let mut dock = col()
        .w_full()
        .max_w(CHAT_WIDTH)
        .px(CHAT_GUTTER)
        .self_center()
        .gap(SPACE_MD);
    for approval in &s.approvals {
        dock = dock.child(approval_view(
            approval,
            s.host_mode == Some(HostMode::Local),
            k,
        ));
    }
    dock = if let Some(question) = &s.pending_question {
        dock.child(question::view(question, s.loading, s.busy, k))
    } else {
        dock.child(composer(s, k, overlays))
    };
    content.child(col().w_full().pb(CHAT_FOOTER_INSET).child(dock))
}

fn empty_thread(s: &UiState, k: &Kit) -> El {
    let local = s.host_mode == Some(HostMode::Local);
    let (title, detail) = if s.loading {
        (
            "Loading your conversation…",
            "Your chat history will appear here.",
        )
    } else if s.workspaces.is_empty() {
        (
            if local {
                "Add a workspace"
            } else {
                "No workspaces on this host"
            },
            if local {
                "Open Host settings and add a project folder."
            } else {
                "Add a workspace in Aiden on your host, then choose Refresh."
            },
        )
    } else if s.selected_workspace.is_none() {
        (
            "Choose where to work",
            "Select a workspace to see its conversations and start a chat.",
        )
    } else if s.models.is_empty() {
        (
            if local {
                "Connect a model provider"
            } else {
                "Set up a model on your host"
            },
            if local {
                "Open Host settings to connect a provider."
            } else {
                "Connect a provider in Aiden on your host, then choose Refresh."
            },
        )
    } else {
        (
            "What would you like to work on?",
            if local {
                "Your agent works in the selected workspace on this Mac."
            } else {
                "Your agent works in the selected workspace on your Aiden host."
            },
        )
    };
    col()
        .key("empty-thread")
        .w_full()
        .min_h(240.0)
        .center()
        .gap(SPACE_MD)
        .child(text(title).font(HEADING).color(k.c.text_base).wrap())
        .child(body(detail, k).max_w(440.0))
}

fn message_view(message: &MessageRow, k: &Kit) -> El {
    let user = message.role == "user";
    let assistant = message.role == "assistant";
    let label = if user {
        "You"
    } else if assistant {
        "Aiden"
    } else {
        &message.role
    };
    let mut block = col()
        .key(format!("message-{}", message.id))
        .role("group")
        .label(format!("Message from {label}"))
        .w_full()
        .gap(SPACE_SM);
    if !user && !assistant {
        block = block.child(text(label).font(k.ty.small_medium).color(k.c.text_muted));
    }
    if user {
        block = block.child(
            body(&message.text, k)
                .selectable(true)
                .selection_color(k.selection())
                .px(SPACE_LG)
                .py(COMPOSER_PADDING)
                .max_w(CHAT_WIDTH - CHAT_GUTTER * 2.0)
                .self_end()
                .radius(RADIUS_MESSAGE)
                .fill(k.c.layer_03),
        );
    } else {
        let style = MarkdownStyle::from_kit(k)
            .body_font(TRANSCRIPT)
            .heading_font(1, HEADING)
            .heading_font(2, SUBHEADING)
            .code_block_font(k.ty.mono)
            .code_block(k.c.layer_02, rune::Color::TRANSPARENT);
        block = block.child(
            Markdown::new(&message.text)
                .streaming(message.streaming)
                .selectable(true)
                .tasks_read_only()
                .scroll_wide(true)
                .style(style)
                .build(k),
        );
    }
    block
}

fn approval_view(approval: &ApprovalRow, local: bool, k: &Kit) -> El {
    let deny_id = approval.id.clone();
    let allow_id = approval.id.clone();
    let mut card = col()
        .key(format!("approval-{}", approval.id))
        .role("group")
        .label(format!("Permission requested for {}", approval.tool))
        .w_full()
        .padding(SPACE_LG)
        .gap(SPACE_SM)
        .radius(RADIUS_CARD)
        .fill(k.c.warning.bg)
        .child(
            text(format!("Allow {}?", approval.tool))
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .wrap(),
        )
        .child(body(&approval.description, k));
    if let Some(detail) = &approval.detail {
        card = card.child(caption(detail, k).selectable(true));
    }
    if !approval.can_allow {
        card = card.child(caption(if local {
            "This approval type is unavailable in this native preview. You can deny this request or stop the run."
        }else{"Review on your Aiden host"}, k));
    }
    card.child(
        row()
            .gap(SPACE_SM)
            .child(el().grow(1.0))
            .child(button(
                "Deny",
                &format!("deny-{}", approval.id),
                UiAction::DecideApproval {
                    id: deny_id,
                    allow: false,
                },
                !approval.busy,
                false,
                k,
            ))
            .child(button(
                if approval.busy {
                    "Submitting…"
                } else {
                    "Allow once"
                },
                &format!("allow-{}", approval.id),
                UiAction::DecideApproval {
                    id: allow_id,
                    allow: true,
                },
                !approval.busy && approval.can_allow,
                true,
                k,
            )),
    )
}

fn composer(s: &UiState, k: &Kit, overlays: &mut Vec<El>) -> El {
    // Provider labels disambiguate equal model display names without exposing opaque route IDs.
    let labels: Vec<String> = s
        .models
        .iter()
        .map(|m| {
            if m.provider.is_empty() {
                m.name.clone()
            } else {
                format!("{} · {}", m.name, m.provider)
            }
        })
        .collect();
    let current = s
        .models
        .iter()
        .position(|m| Some(&m.id) == s.selected_model.as_ref());
    let model = Select::new("model", &labels)
        .width(CHAT_MODEL_WIDTH)
        .current(current.map(|i| labels[i].as_str()))
        .placeholder("Choose model")
        .disabled(s.loading || s.busy || s.models.is_empty())
        .open(s.model_picker_open)
        .on_toggle(|s: &mut UiState| s.model_picker_open = !s.model_picker_open)
        .on_close(|s: &mut UiState| s.model_picker_open = false)
        .on_choose(|s: &mut UiState, label, _| {
            s.model_picker_open = false;
            if let Some(m) = s.models.iter().find(|m| {
                let display = if m.provider.is_empty() {
                    m.name.clone()
                } else {
                    format!("{} · {}", m.name, m.provider)
                };
                display == label
            }) {
                s.dispatch(UiAction::SelectModel(m.id.clone()));
            }
        })
        .build(k, overlays)
        .label("Model");
    // Use the same native editor/binding machinery as TextArea, with Aiden's
    // 14/21 editor metrics instead of the kit wrapper's fixed 17.5pt line height.
    let disabled = s.loading
        || (s.selected_workspace.is_none()
            && !(s.desktop_mode && s.host_mode == Some(HostMode::Local)));
    let field = text_input(&s.draft, EDITOR)
        .key("input")
        .w_full()
        .min_h(COMPOSER_INPUT_HEIGHT)
        .rich_style(theme::editor_rich_style(k))
        .color(k.c.text_base)
        .placeholder("Message Aiden…", k.c.text_faint)
        .caret(k.c.text_base, k.selection())
        .disabled(disabled)
        .label("Message Aiden");
    // Like the kit's EditActs, disabled fields must have no write bindings.
    let field = if disabled {
        field
    } else {
        field
            .on_edit(|s: &mut UiState| {
                if s.conversation_interactive() && !s.loading && s.pending_question.is_none() {
                    &mut s.draft
                } else {
                    &mut s.composer_rejected_edit
                }
            })
            .on_input_key(|s: &mut UiState, event, tx| {
                if !s.conversation_interactive() {
                    return true;
                }
                if event.key != rune::Key::Enter {
                    return false;
                }
                if event.mods.cmd || event.mods.ctrl {
                    if !tx.key_repeat() && s.can_send() {
                        s.dispatch(UiAction::Send);
                    }
                } else {
                    s.draft.insert("\n");
                }
                true
            })
            .on_submit(|s: &mut UiState, _| {
                if s.can_send() {
                    s.dispatch(UiAction::Send);
                }
            })
    };
    let editor = col()
        .key("composer-input")
        // Return only this real editor's focus when a question replaces it.
        // Rune resolves the target in the new tree; unrelated controls keep focus.
        .focus_return("question-options")
        .w_full()
        .child(rune::auto_grow(field, 1, 7).min_h(COMPOSER_INPUT_HEIGHT));
    let action_kit = theme::chat_action_kit(k);
    let action = if s.busy {
        IconButton::new(&STOP_ICON)
            .label("Stop")
            .variant(IconButtonVariant::Neutral)
            .control_size(ControlSize::Large)
            .on_press(|s: &mut UiState| s.dispatch(UiAction::Stop))
            .build(k)
            .continuous_corners()
            .key("stop")
    } else {
        IconButton::new(&SEND_ICON)
            .label("Send")
            .help("Send message")
            .shortcut("cmd+enter")
            .variant(IconButtonVariant::Submit)
            .control_size(ControlSize::Large)
            .disabled(!s.can_send())
            .on_press(|s: &mut UiState| s.dispatch(UiAction::Send))
            .build(&action_kit)
            .continuous_corners()
            .key("send")
    };
    col()
        .key("composer-dock")
        .description(if s.host_mode == Some(HostMode::Local) {
            "Command-Return sends. Runs on this Mac."
        } else {
            "Command-Return sends. Runs on your Aiden host."
        })
        .child(theme::composer_surface(
            col()
                .key("composer")
                .w_full()
                .padding(COMPOSER_PADDING)
                .gap(SPACE_MD)
                .child(editor)
                .child(
                    row()
                        .w_full()
                        .min_h(COMPOSER_ACTION_HEIGHT)
                        .center_y()
                        .gap(SPACE_SM)
                        .child(el().grow(1.0))
                        .child(model)
                        .child(action),
                ),
            k,
        ))
}

fn notice(message: &str, error: bool, k: &Kit) -> El {
    let status = if error { k.c.danger } else { k.c.info };
    text(message)
        .font(CAPTION)
        .color(status.fg)
        .wrap()
        .padding(SPACE_MD)
        .radius(RADIUS_CARD)
        .fill(status.bg)
        .role("status")
}

fn recovery_text(mode: Option<HostMode>, message: &str) -> &str {
    if mode != Some(HostMode::Local) {
        return message;
    }
    match message {
        "This reply is too large for the preview. Open it on your Aiden host." => {
            "This live reply exceeds Rune's preview limit. You can stop the run and try Refresh to load saved history."
        }
        "This run has a question. Answer it on your Aiden host, or stop the run here."
        | "This run needs an answer on your Aiden host. You can stop it here." => {
            "Questions cannot be answered in this native preview. Stop this run, then send your answer as a new message."
        }
        "Some earlier live updates are no longer available. Saved history is shown; open the host for full live details." => {
            "Some live updates are no longer available. Saved history is shown. Refresh to reconnect, or stop the active run."
        }
        _ => message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn connected() -> UiState {
        let mut s = UiState::default();
        s.host_mode = Some(HostMode::Remote);
        s.connected = true;
        s.workspaces.push(WorkspaceRow {
            id: "workspace-1".into(),
            name: "Project".into(),
            path: "/project".into(),
        });
        s.models.push(ModelRow {
            id: "model-1".into(),
            name: "A model".into(),
            provider: "Provider".into(),
        });
        s.selected_workspace = Some("workspace-1".into());
        s.selected_model = Some("model-1".into());
        s
    }

    fn runtime(s: UiState) -> Runtime<UiState> {
        let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<UiState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn question_visibility_hidden_composer_shortcuts_preserve_draft_until_wide_return() {
        let mut state = connected();
        state.draft.replace_text("Keep this 日本語 draft");
        let mut rt = runtime(state);
        rt.on_key = Some(crate::on_key);
        rt.set_viewport((680.0, 560.0), 1.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        click(&mut rt, "show-conversations");
        assert!(
            rt.find("close-conversations").is_some(),
            "compact navigation is open"
        );
        assert!(!rt.state.conversation_interactive());
        rt.pointer_down(670.0, 550.0);
        rt.pointer_up(670.0, 550.0);
        rt.frame(0.0);
        for key in [
            rune::Key::Enter,
            rune::Key::Text("n".into()),
            rune::Key::Text("r".into()),
        ] {
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            rt.frame(0.0);
            assert!(
                rt.state.pending_actions.is_empty(),
                "hidden chat shortcuts cannot act"
            );
            assert_eq!(rt.state.draft.text, "Keep this 日本語 draft");
        }
        rt.set_viewport((1200.0, 800.0), 1.0);
        rt.frame(0.0);
        assert!(rt.find("composer-input").is_some());
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(rt.state.pending_actions, vec![UiAction::Send]);
        assert_eq!(rt.state.draft.text, "Keep this 日本語 draft");
    }

    #[test]
    fn question_visibility_presentation_wakes_on_changes_and_stable_rebuilds_sleep() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let wakes = Arc::new(AtomicUsize::new(0));
        let observed = wakes.clone();
        let mut state = connected();
        state.set_action_waker(Arc::new(move || {
            observed.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(
            !state.conversation_interactive(),
            "no view has committed yet"
        );
        let mut rt = runtime(state);
        assert!(rt.state.conversation_interactive());
        let initial = wakes.load(Ordering::SeqCst);
        assert!(
            initial > 0,
            "first mounted presentation schedules a follow-up poll"
        );
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.0);
        assert_eq!(wakes.load(Ordering::SeqCst), initial);
        rt.set_viewport((680.0, 560.0), 1.0);
        rt.frame(0.0);
        let compact = wakes.load(Ordering::SeqCst);
        assert!(compact > initial);
        rt.state.narrow_sidebar_open = true;
        assert!(
            !rt.state.conversation_interactive(),
            "a hide rejects stale positive presentation metadata immediately"
        );
        rt.invalidate();
        rt.frame(0.0);
        let hidden = wakes.load(Ordering::SeqCst);
        assert!(
            hidden > compact,
            "the hidden presentation schedules the focus reset poll"
        );
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.0);
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            hidden,
            "stable hidden views do not busy-poll"
        );
        rt.set_viewport((1200.0, 800.0), 1.0);
        rt.frame(0.0);
        assert!(rt.state.conversation_interactive());
        let visible = wakes.load(Ordering::SeqCst);
        assert!(
            visible > hidden,
            "a wide return schedules the deferred focus poll"
        );
        rt.invalidate();
        rt.frame(0.0);
        assert_eq!(wakes.load(Ordering::SeqCst), visible);
    }

    #[test]
    fn send_requires_a_route_and_preserves_the_draft_until_host_acceptance() {
        let mut state = connected();
        state.draft = TextEdit::new("Help me with this project");
        state.selected_model = None;
        let mut rt = runtime(state);
        click(&mut rt, "send");
        assert!(
            rt.state.pending_actions.is_empty(),
            "a draft cannot be sent without a model"
        );
        rt.state.selected_model = Some("model-1".into());
        rt.invalidate();
        rt.frame(0.0);
        click(&mut rt, "send");
        assert_eq!(rt.state.pending_actions, vec![UiAction::Send]);
        assert_eq!(
            rt.state.draft.text, "Help me with this project",
            "only accepted sends may consume a draft"
        );
    }

    #[test]
    fn a_running_turn_exposes_stop_instead_of_send() {
        let mut state = connected();
        state.busy = true;
        let mut rt = runtime(state);
        assert!(rt.find("send").is_none());
        click(&mut rt, "stop");
        assert_eq!(rt.state.pending_actions, vec![UiAction::Stop]);
    }

    #[test]
    fn permission_decisions_carry_the_exact_card_identity_and_scope() {
        let mut state = connected();
        state.approvals.push(ApprovalRow {
            id: "approval-42".into(),
            tool: "Shell".into(),
            description: "Run a command".into(),
            can_allow: true,
            ..ApprovalRow::default()
        });
        let mut rt = runtime(state);
        click(&mut rt, "allow-approval-42");
        click(&mut rt, "deny-approval-42");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::DecideApproval {
                id: "approval-42".into(),
                allow: true
            }]
        );
        rt.state.pending_actions.clear();
        rt.state.approvals[0].busy = true;
        rt.invalidate();
        rt.frame(0.0);
        click(&mut rt, "deny-approval-42");
        assert!(
            rt.state.pending_actions.is_empty(),
            "a decision in flight cannot be replaced by another click"
        );
    }

    #[test]
    fn conversation_selection_keeps_the_composer_draft() {
        let mut state = connected();
        state.draft = TextEdit::new("Unsent thought");
        state.chats.push(ChatRow {
            id: "chat-42".into(),
            title: "A conversation".into(),
            ..ChatRow::default()
        });
        let mut rt = runtime(state);
        click(&mut rt, "chat-chat-42");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::SelectChat("chat-42".into())]
        );
        assert_eq!(rt.state.draft.text, "Unsent thought");
    }

    #[test]
    fn disconnected_setup_has_no_send_control() {
        let mut state = UiState::default();
        state.host_mode = Some(HostMode::Remote);
        state.draft = TextEdit::new("Unsent thought");
        let mut rt = runtime(state);
        assert!(rt.find("send").is_none());
        click(&mut rt, "connect");
        assert!(
            rt.state.pending_actions.is_empty(),
            "empty setup cannot initiate a connection"
        );
        assert_eq!(rt.state.draft.text, "Unsent thought");
    }

    #[test]
    fn a_host_only_approval_cannot_be_allowed_from_this_client() {
        let mut state = connected();
        state.approvals.push(ApprovalRow {
            id: "host-only".into(),
            tool: "Computer".into(),
            description: "Review this action on the host".into(),
            ..ApprovalRow::default()
        });
        let mut rt = runtime(state);
        click(&mut rt, "allow-host-only");
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "deny-host-only");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::DecideApproval {
                id: "host-only".into(),
                allow: false
            }]
        );
    }

    #[test]
    fn command_return_sends_and_plain_return_inserts_a_newline() {
        let mut state = connected();
        state.draft = TextEdit::new("First line");
        let mut rt = runtime(state);
        click(&mut rt, "composer-input/scroll/input");
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.draft.text, "First line\n");
        assert!(rt.state.pending_actions.is_empty());
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods {
                cmd: true,
                ..rune::Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(rt.state.pending_actions, vec![UiAction::Send]);
    }

    #[test]
    fn minimum_composer_edits_unicode_and_submits_without_consuming_the_draft() {
        // Twenty explicit lines exceed the accepted seven-line viewport at
        // either width. The independent 147px bound is seven 21px editor lines.
        for size in [(680.0, 560.0), (1200.0, 800.0)] {
            let mut state = connected();
            let original =
                "A long draft line with enough content to wrap at narrow widths.\n".repeat(20);
            state.draft = TextEdit::new(&original);
            let mut rt = Runtime::new(state, view, size, Env::new(false, 1.0));
            rt.frame(0.0);
            rt.frame(0.0);
            let editor = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("composer-input"))
                .unwrap();
            assert!(
                editor.rect[3] >= 64.0,
                "the blank editor hit area must remain at least64px"
            );
            assert!(
                editor.rect[3] <= 147.0,
                "long drafts must scroll within seven lines, got {:?} at {size:?}",
                editor.rect
            );
            let (x, y) = (editor.rect[0] + 20.0, editor.rect[1] + 10.0);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.ime(rune::Ime::Preedit("你".into(), None));
            rt.frame(0.0);
            rt.ime(rune::Ime::Commit("你好 👋".into()));
            rt.frame(0.0);
            assert!(rt.state.draft.text.contains("你好 👋"));
            assert_eq!(rt.state.draft.text.replace("你好 👋", ""), original);
            let draft = rt.state.draft.text.clone();
            let send = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("send"))
                .unwrap();
            assert!(send.rect[0] >= 0.0 && send.rect[1] >= 0.0);
            assert!(
                send.rect[0] + send.rect[2] <= size.0 && send.rect[1] + send.rect[3] <= size.1,
                "a long draft must keep Send inside the window"
            );
            assert_eq!(send.label.as_deref(), Some("Send"));
            click(&mut rt, "send");
            assert_eq!(rt.state.pending_actions, vec![UiAction::Send]);
            assert_eq!(
                rt.state.draft.text, draft,
                "only host admission may consume the draft"
            );
        }
    }

    #[test]
    fn the_empty_editor_surface_can_be_focused_below_its_first_line() {
        let mut rt = runtime(connected());
        let editor = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("composer-input"))
            .unwrap();
        rt.pointer_down(editor.rect[0] + 20.0, editor.rect[1] + editor.rect[3] - 4.0);
        rt.pointer_up(editor.rect[0] + 20.0, editor.rect[1] + editor.rect[3] - 4.0);
        rt.frame(0.0);
        rt.paste("Write in the full editor surface");
        rt.frame(0.0);
        assert_eq!(rt.state.draft.text, "Write in the full editor surface");
    }

    #[test]
    fn a_focused_composer_cannot_edit_after_its_workspace_is_removed() {
        let mut state = connected();
        state.draft = TextEdit::new("Keep this draft");
        let mut rt = runtime(state);
        click(&mut rt, "composer-input/scroll/input");
        rt.state.selected_workspace = None;
        rt.invalidate();
        rt.frame(0.0);
        rt.paste(" unexpected edit");
        rt.frame(0.0);
        assert_eq!(rt.state.draft.text, "Keep this draft");
        click(&mut rt, "send");
        assert!(rt.state.pending_actions.is_empty());
    }

    #[test]
    fn setup_can_be_scrolled_and_connected_at_the_minimum_window_size() {
        let mut state = UiState::default();
        state.host_mode = Some(HostMode::Remote);
        state.endpoint = TextEdit::new("https://example.local:49320/api/aiden/v1");
        state.pairing_code = TextEdit::new("123456");
        let mut rt = Runtime::new(state, view, (680.0, 560.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.wheel(340.0, 280.0, -800.0);
        rt.frame(0.0);
        click(&mut rt, "connect");
        assert_eq!(rt.state.pending_actions, vec![UiAction::Connect]);
    }

    #[test]
    fn a_saved_connection_can_retry_without_another_setup_code() {
        let mut state = UiState::default();
        state.host_mode = Some(HostMode::Remote);
        state.saved_connection = true;
        state.error = Some("The host is offline".into());
        let mut rt = runtime(state);
        click(&mut rt, "connect");
        assert_eq!(rt.state.pending_actions, vec![UiAction::Connect]);
        assert!(rt.find("forget-connection").is_some());
    }

    #[test]
    fn compact_navigation_returns_to_the_selected_conversation() {
        let mut state = connected();
        state.chats.push(ChatRow {
            id: "small-chat".into(),
            title: "A conversation".into(),
            ..ChatRow::default()
        });
        let mut rt = Runtime::new(state, view, (680.0, 560.0), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.0);
        click(&mut rt, "show-conversations");
        assert!(rt.find("close-conversations").is_some());
        // Native route transitions start at zero opacity. Interact once their presentation settles.
        rt.settle_all();
        rt.frame(0.0);
        click(&mut rt, "chat-small-chat");
        assert!(rt.find("close-conversations").is_none());
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::SelectChat("small-chat".into())]
        );
    }

    fn local_ready() -> UiState {
        let mut s = UiState::default();
        s.host_mode = Some(HostMode::Local);
        s.local_host.phase = LocalHostPhase::Ready;
        s.local_host.owned = true;
        s.local_host.providers.push(LocalProviderRow {
            id: "provider".into(),
            label: "A provider".into(),
            configured: false,
            supports_api_key: true,
            supports_oauth: true,
        });
        s.selected_local_provider = Some("provider".into());
        s
    }

    #[test]
    fn choosing_this_mac_does_not_automatically_start_a_server_or_authenticate() {
        let mut rt = runtime(UiState::default());
        assert!(rt.state.pending_actions.is_empty());
        assert!(rt.find("start-local-host").is_none());
        click(&mut rt, "choose-local");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::ChooseHostMode(HostMode::Local)]
        );
        rt.state.pending_actions.clear();
        rt.state.host_mode = Some(HostMode::Local);
        rt.invalidate();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "start-local-host");
        assert_eq!(rt.state.pending_actions, vec![UiAction::StartLocalHost]);
    }

    #[test]
    fn only_a_server_owned_by_rune_offers_stop() {
        let mut state = local_ready();
        state.local_host.owned = false;
        let mut rt = runtime(state);
        assert!(rt.find("stop-local-host").is_none());
        rt.state.local_host.owned = true;
        rt.invalidate();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        click(&mut rt, "stop-local-host");
        assert_eq!(rt.state.pending_actions, vec![UiAction::StopLocalHost]);
    }

    #[test]
    fn folder_selection_edits_the_path_and_add_requires_a_separate_action() {
        let mut rt = runtime(local_ready());
        click(&mut rt, "browse-local-workspace");
        assert_eq!(rt.file_dialog().unwrap().0, rune::FileDialogKind::Folder);
        rt.resolve_file_dialog(None).unwrap();
        rt.frame(0.0);
        assert!(rt.state.workspace_path.text.is_empty());
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "browse-local-workspace");
        rt.resolve_file_dialog(Some(std::path::PathBuf::from("/Users/example/Project")))
            .unwrap();
        rt.frame(0.0);
        assert_eq!(rt.state.workspace_path.text, "/Users/example/Project");
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "add-local-workspace");
        assert_eq!(rt.state.pending_actions, vec![UiAction::AddLocalWorkspace]);
    }

    #[test]
    fn provider_authentication_starts_only_from_an_explicit_supported_method() {
        let mut rt = runtime(local_ready());
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "connect-local-api-key");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::ConnectLocalProvider {
                provider_id: "provider".into(),
                auth_type: "api_key".into()
            }]
        );
        rt.state.pending_actions.clear();
        click(&mut rt, "connect-local-oauth");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::ConnectLocalProvider {
                provider_id: "provider".into(),
                auth_type: "oauth".into()
            }]
        );
    }

    #[test]
    fn host_settings_and_sign_in_do_not_enable_the_composer_send_shortcut() {
        let mut state = connected();
        state.host_mode = Some(HostMode::Local);
        state.local_host.phase = LocalHostPhase::Ready;
        state.draft.replace_text("A preserved chat draft");
        assert!(
            !state.can_send(),
            "host settings keep the chat shortcut inactive"
        );
        state.local_chat_open = true;
        assert!(state.can_send());
        state.auth_flow = Some(LocalAuthFlow {
            flow_id: "flow".into(),
            provider_id: "provider".into(),
            auth_type: "oauth".into(),
        });
        assert!(
            !state.can_send(),
            "provider sign-in cannot submit a preserved chat draft"
        );
    }

    #[test]
    fn secret_prompts_are_masked_and_submitted_only_when_continued() {
        let mut state = local_ready();
        state.local_host.operation = LocalOperation::Authenticating;
        state.auth_flow = Some(LocalAuthFlow {
            flow_id: "flow".into(),
            provider_id: "provider".into(),
            auth_type: "api_key".into(),
        });
        state.set_local_auth_prompt(Some(LocalAuthPrompt {
            prompt_id: "key".into(),
            message: "API key".into(),
            secret: true,
            options: vec![],
        }));
        state.auth_response.replace_text("fixture-secret-key");
        let mut rt = runtime(state);
        rt.wheel(600.0, 400.0, -1000.0);
        rt.frame(0.0);
        assert!(rt.elements().iter().all(|e| {
            e.text
                .as_ref()
                .is_none_or(|t| !t.contains("fixture-secret-key"))
        }));
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "respond-local-auth");
        assert_eq!(rt.state.pending_actions, vec![UiAction::RespondLocalAuth]);
    }

    #[test]
    fn a_new_auth_prompt_clears_the_previous_secret_and_restores_plain_input_when_requested() {
        let mut state = local_ready();
        state.set_local_auth_prompt(Some(LocalAuthPrompt {
            prompt_id: "secret".into(),
            message: "API key".into(),
            secret: true,
            options: vec![],
        }));
        state.auth_response.replace_text("fixture-secret");
        assert!(state.auth_response.is_secure());
        state.set_local_auth_prompt(Some(LocalAuthPrompt {
            prompt_id: "code".into(),
            message: "Verification code".into(),
            secret: false,
            options: vec![],
        }));
        assert!(state.auth_response.text.is_empty());
        assert!(!state.auth_response.is_secure());
    }

    #[test]
    fn one_auth_prompt_can_be_submitted_only_once_until_a_new_prompt_arrives() {
        let mut state = local_ready();
        state.local_host.operation = LocalOperation::Authenticating;
        state.auth_flow = Some(LocalAuthFlow {
            flow_id: "flow".into(),
            provider_id: "provider".into(),
            auth_type: "api_key".into(),
        });
        state.set_local_auth_prompt(Some(LocalAuthPrompt {
            prompt_id: "first".into(),
            message: "API key".into(),
            secret: true,
            options: vec![],
        }));
        state.auth_response.replace_text("fixture-key");
        let mut rt = runtime(state);
        rt.wheel(600.0, 400.0, -1000.0);
        rt.frame(0.0);
        click(&mut rt, "respond-local-auth");
        click(&mut rt, "respond-local-auth");
        rt.state.dispatch(UiAction::RespondLocalAuth);
        assert_eq!(rt.state.pending_actions, vec![UiAction::RespondLocalAuth]);
        assert!(rt.state.auth_submitting);
        rt.state.pending_actions.clear();
        rt.state.set_local_auth_prompt(Some(LocalAuthPrompt {
            prompt_id: "second".into(),
            message: "Verification code".into(),
            secret: false,
            options: vec![],
        }));
        assert!(!rt.state.auth_submitting);
        rt.state.auth_response.replace_text("123456");
        rt.state.dispatch(UiAction::RespondLocalAuth);
        assert_eq!(rt.state.pending_actions, vec![UiAction::RespondLocalAuth]);
        rt.state.pending_actions.clear();
        rt.state.set_local_auth_prompt(None);
        rt.state.dispatch(UiAction::RespondLocalAuth);
        assert!(rt.state.pending_actions.is_empty());
    }

    #[test]
    fn an_oversized_auth_response_stays_editable_and_a_shorter_response_can_retry() {
        let mut state = local_ready();
        state.local_host.operation = LocalOperation::Authenticating;
        state.auth_flow = Some(LocalAuthFlow {
            flow_id: "flow".into(),
            provider_id: "provider".into(),
            auth_type: "api_key".into(),
        });
        state.set_local_auth_prompt(Some(LocalAuthPrompt {
            prompt_id: "key".into(),
            message: "API key".into(),
            secret: true,
            options: vec![],
        }));
        state.auth_response.replace_text("x".repeat(8193));
        let mut rt = runtime(state);
        rt.wheel(600.0, 400.0, -1000.0);
        rt.frame(0.0);
        click(&mut rt, "respond-local-auth");
        assert!(rt.state.pending_actions.is_empty());
        assert!(!rt.state.auth_submitting);
        assert!(rt.state.local_host.error.is_some());
        assert!(rt.find("local-auth-error").is_some());
        assert_eq!(
            rt.state.auth_response.text.len(),
            8193,
            "validation must preserve the response for editing"
        );
        rt.settle_all();
        rt.frame(0.0);
        let input = rt
            .elements()
            .into_iter()
            .find(|e| e.path.contains("/local-auth-response/") && e.key.as_deref() == Some("input"))
            .expect("editable auth response");
        click(&mut rt, &input.path);
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('a'),
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.key(rune::KeyEvent {
            key: rune::Key::Text("shorter-fixture-key".into()),
            mods: Default::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.auth_response.text, "shorter-fixture-key");
        click(&mut rt, "respond-local-auth");
        assert_eq!(rt.state.pending_actions, vec![UiAction::RespondLocalAuth]);
        assert!(rt.state.auth_submitting);
        assert!(rt.state.local_host.error.is_none());
    }

    #[test]
    fn local_conversations_reject_selections_from_a_previous_host_inventory() {
        let mut state = connected();
        state.host_mode = Some(HostMode::Local);
        state.local_host.phase = LocalHostPhase::Ready;
        state.selected_workspace = Some("old-workspace".into());
        assert!(!state.show_local_conversations());
        assert!(!state.chat_visible());
        state.selected_workspace = Some("workspace-1".into());
        state.selected_model = Some("old-model".into());
        assert!(!state.show_local_conversations());
        assert!(!state.chat_visible());
        state.selected_model = Some("model-1".into());
        assert!(state.show_local_conversations());
        assert!(state.chat_visible());
    }

    #[test]
    fn local_recovery_explains_available_controls_and_remote_recovery_keeps_its_host_guidance() {
        for (kind, payload, expected) in [
            ("question_required", serde_json::json!({}), "Stop this run"),
            (
                "snapshot",
                serde_json::json!({"reason":"gap","state":"needs_input","pendingQuestionIds":["question"]}),
                "Stop this run",
            ),
        ] {
            let mut state = connected();
            state.host_mode = Some(HostMode::Local);
            state.local_host.phase = LocalHostPhase::Ready;
            assert!(state.show_local_conversations());
            crate::controller::apply_wire(&mut state, kind, &payload);
            let rt = runtime(state);
            let words: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
            assert!(words.iter().any(|t| t.contains(expected)));
            assert!(
                !words
                    .iter()
                    .any(|t| t.contains("Answer it on your Aiden host")
                        || t.contains("needs an answer on your Aiden host"))
            );
            assert!(rt.find("stop").is_some());
        }
        let original = "This reply is too large for the preview. Open it on your Aiden host.";
        let mut state = connected();
        state.host_mode = Some(HostMode::Local);
        state.local_host.phase = LocalHostPhase::Ready;
        state.busy = true;
        state.error = Some(original.into());
        assert!(state.show_local_conversations());
        let rt = runtime(state);
        let words: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            words
                .iter()
                .any(|t| t.contains("preview limit") && t.contains("Refresh"))
        );
        assert!(
            !words
                .iter()
                .any(|t| t.contains("Open it on your Aiden host"))
        );
        let mut remote = connected();
        remote.error = Some(original.into());
        assert!(
            runtime(remote)
                .elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(original))
        );
    }

    #[test]
    fn unsupported_local_approval_names_deny_and_stop_without_another_host_interface() {
        let mut state = connected();
        state.host_mode = Some(HostMode::Local);
        state.local_host.phase = LocalHostPhase::Ready;
        state.busy = true;
        state.approvals.push(ApprovalRow {
            id: "unsupported".into(),
            tool: "Structured approval".into(),
            ..Default::default()
        });
        assert!(state.show_local_conversations());
        let mut rt = runtime(state);
        let words: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            words
                .iter()
                .any(|t| t.contains("deny this request or stop the run"))
        );
        assert!(!words.iter().any(|t| t == "Review on your Aiden host"));
        click(&mut rt, "deny-unsupported");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::DecideApproval {
                id: "unsupported".into(),
                allow: false
            }]
        );
        assert!(rt.find("stop").is_some());
    }

    #[test]
    fn auth_options_use_their_ids_and_opening_the_browser_is_explicit() {
        let mut state = local_ready();
        state.local_host.operation = LocalOperation::Authenticating;
        state.auth_flow = Some(LocalAuthFlow {
            flow_id: "flow".into(),
            provider_id: "provider".into(),
            auth_type: "oauth".into(),
        });
        state.auth_url = Some("https://provider.example/sign-in".into());
        state.auth_note = "Enter device code ABCD".into();
        state.set_local_auth_prompt(Some(LocalAuthPrompt {
            prompt_id: "method".into(),
            message: "Choose an account".into(),
            secret: false,
            options: vec![
                ("personal".into(), "Personal".into()),
                ("work".into(), "Work".into()),
            ],
        }));
        let mut rt = runtime(state);
        rt.wheel(600.0, 400.0, -1000.0);
        rt.frame(0.0);
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "local-auth-options/items/item1");
        assert_eq!(rt.state.auth_response.text, "work");
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "respond-local-auth");
        assert_eq!(rt.state.pending_actions, vec![UiAction::RespondLocalAuth]);
        rt.state.pending_actions.clear();
        click(&mut rt, "open-auth-url");
        assert_eq!(rt.state.pending_actions, vec![UiAction::OpenAuthUrl]);
    }
}
