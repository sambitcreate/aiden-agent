//! Floating Quick Chat state machine and host trait (`renderer/quick-chat/floating-chat-app.tsx`
//! and `floating-composer.tsx`).

use aiden_feature_models::{ModelSelection, ModelsUi};
use aiden_json::{Value, json};
use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
use aiden_provider_prefs::model_picker_data::InfoByProvider;
use aiden_provider_prefs::model_preferences::ModelPreferences;
use aiden_provider_prefs::types::Provider;
use aiden_shell_core::quick_chat::{
    HandoffQueuedMessage, QuickChatDefaultPersistence, QuickChatExpandRequest, QuickChatExpandResult,
    QuickChatHandoffCompletePayload, QuickChatWindowMode,
};
use aiden_ui::{Motion, Pal, Type};
use rune::TextEdit;

/// Target persistence mode selected in State 1's target chip (`QuickChatTargetMode`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum QuickChatTargetMode {
    #[default]
    Ephemeral,
    NoWorkspace,
    Workspace {
        workspace_id: String,
    },
}

/// Visual stage of the Floating Chat app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuickChatStage {
    #[default]
    Starter,
    Modal,
}

/// The model a Quick Chat turn runs on, with an optional Agent Slider stop effort.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuickChatSelection {
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
}

/// Attachment queued or attached in the floating composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickChatAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    pub text: Option<String>,
    pub kind: String,
    /// Base64 bytes (no `data:` prefix) for images.
    pub data: Option<String>,
}

impl QuickChatAttachment {
    pub fn to_value(&self) -> Value {
        let mut obj = aiden_json::Object::new();
        obj.insert("id", self.id.clone().into());
        obj.insert("name", self.name.clone().into());
        obj.insert("mimeType", self.mime_type.clone().into());
        obj.insert("size", (self.size as i64).into());
        if let Some(t) = &self.text {
            obj.insert("text", t.clone().into());
        }
        obj.insert("kind", self.kind.clone().into());
        if let Some(d) = &self.data {
            obj.insert("data", d.clone().into());
        }
        Value::Object(obj)
    }
}

/// A message rendered in the Quick Chat mini-modal transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub created_at: i64,
}

/// Active chat tracked by Quick Chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickChatChat {
    pub id: String,
    pub workspace_id: String,
    pub ephemeral: bool,
    pub title: String,
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
    pub messages: Vec<QuickChatMessage>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Workspace choice exposed to Quick Chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickChatWorkspace {
    pub id: String,
    pub name: String,
    pub folder_path: String,
    pub no_workspace: bool,
}

/// Provider exposed to Quick Chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickChatProvider {
    pub id: String,
    pub label: String,
    pub models: Vec<String>,
    pub needs_key: bool,
    pub has_key: bool,
}

impl QuickChatProvider {
    pub fn is_usable(&self) -> bool {
        !self.models.is_empty() && (!self.needs_key || self.has_key)
    }
}

/// One stop on the Agent Slider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickChatAgentSliderStop {
    pub id: String,
    pub label: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
}

/// Agent Slider configuration visible to Quick Chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickChatAgentSlider {
    pub home_stop_id: String,
    pub stops: Vec<QuickChatAgentSliderStop>,
}

/// Settings snapshot consumed by Quick Chat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuickChatSettingsData {
    pub last_provider_id: Option<String>,
    pub last_model: Option<String>,
    pub last_thinking_level: Option<String>,
    pub quick_chat_default_persistence: Option<QuickChatDefaultPersistence>,
    pub quick_chat_keep_open_on_blur: bool,
    pub last_workspace_id: Option<String>,
    pub agent_slider: Option<QuickChatAgentSlider>,
}

/// Metadata update notification (`chats:metadata-updated`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMetadataUpdate {
    pub chat_id: String,
    pub workspace_id: Option<String>,
    pub title: String,
    pub updated_at: i64,
    pub ephemeral: Option<bool>,
    /// `None` = omitted; `Some(None)` = explicitly cleared; `Some(Some(level))` = set.
    pub thinking_level: Option<Option<String>>,
}

/// `applyChatMetadataUpdate`: preserves Temporary (`ephemeral: true`) until explicit `ephemeral: Some(false)`.
#[must_use]
pub fn apply_chat_metadata_update(mut chat: QuickChatChat, update: &ChatMetadataUpdate) -> QuickChatChat {
    chat.title = update.title.clone();
    if let Some(ws) = &update.workspace_id {
        chat.workspace_id = ws.clone();
    }
    chat.updated_at = update.updated_at;
    if let Some(ephem) = update.ephemeral {
        chat.ephemeral = ephem;
    }
    if let Some(level) = &update.thinking_level {
        chat.thinking_level = level.clone();
    }
    chat
}

/// Queued follow-up message in the Quick Chat composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedFollowUp {
    pub content: String,
    pub attachments: Vec<QuickChatAttachment>,
}

/// Request to `chats:createWithFirstMessage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateFirstMessageReq {
    pub draft_id: String,
    pub workspace_id: String,
    pub ephemeral: bool,
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
    pub content: String,
    pub attachments: Vec<QuickChatAttachment>,
}

/// Request to `chat:start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartGenerationReq {
    pub stream_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
}

/// Result of `chat:start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartGenerationResult {
    pub stream_id: String,
    pub accepted: bool,
    pub started: bool,
    pub error: Option<String>,
}

/// Outcome of `chats:setModel` (supports synchronous or held async saves).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingModelSaveOutcome {
    Immediate(Result<QuickChatChat, String>),
    Pending,
}

/// Outcome of `settings:setAgentSlider` (supports synchronous or held async saves).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingSliderSaveOutcome {
    Immediate(Result<QuickChatAgentSlider, String>),
    Pending,
}

/// A stop reassignment currently awaiting `settings:setAgentSlider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingStopReassignment {
    pub stop_id: String,
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
}

/// Complete UI + controller state for `FloatingChatApp`.
#[derive(Debug, Clone)]
pub struct FloatingChatState {
    pub visible: bool,
    pub window_mode: QuickChatWindowMode,
    pub stage: QuickChatStage,
    pub target_mode: QuickChatTargetMode,
    pub target_mode_touched: bool,
    pub selected_model: QuickChatSelection,
    pub model_touched: bool,
    pub input: TextEdit,
    pub input_focused: bool,
    pub attachments: Vec<QuickChatAttachment>,
    pub chat: Option<QuickChatChat>,
    pub sending: bool,
    pub selection_saving: bool,
    pub pending_model_save: Option<QuickChatSelection>,
    pub queued_send_after_model_save: bool,
    pub pending_stop_reassignment: Option<PendingStopReassignment>,
    pub queued_messages: Vec<QueuedFollowUp>,
    pub active_stream_id: Option<String>,
    pub streaming_text: Option<String>,
    pub buffered_stream_text: String,
    pub stream_frame_dirty: bool,
    pub error: Option<String>,
    pub target_popover_open: bool,
    /// The shared Agent Slider popover's state (`AgentModelPopover`, `showDetails={false}`).
    /// Boxed: the main window's harness holds this state inline, deep in layout recursion.
    pub models_ui: Box<ModelsUi>,
    /// Shared approval card state (`ChatApprovalCard`) for the active Quick Chat turn.
    pub approvals: Box<aiden_feature_approvals::ApprovalsState>,
    pub status_menu_open: bool,
    pub attach_dialog_open: bool,
    pub promoting: bool,
    pub expanding: bool,
    pub starter_popover_active: bool,
    pub next_draft_seq: u64,
    pub next_stream_seq: u64,
    pub suppress_blur_until_ms: i64,
}

impl Default for FloatingChatState {
    fn default() -> Self {
        Self {
            visible: false,
            window_mode: QuickChatWindowMode::Starter,
            stage: QuickChatStage::Starter,
            target_mode: QuickChatTargetMode::Ephemeral,
            target_mode_touched: false,
            selected_model: QuickChatSelection::default(),
            model_touched: false,
            input: TextEdit::new(""),
            input_focused: true,
            attachments: Vec::new(),
            chat: None,
            sending: false,
            selection_saving: false,
            pending_model_save: None,
            queued_send_after_model_save: false,
            pending_stop_reassignment: None,
            queued_messages: Vec::new(),
            active_stream_id: None,
            streaming_text: None,
            buffered_stream_text: String::new(),
            stream_frame_dirty: false,
            error: None,
            target_popover_open: false,
            models_ui: Box::default(),
            approvals: Box::new(quick_chat_approvals()),
            status_menu_open: false,
            attach_dialog_open: false,
            promoting: false,
            expanding: false,
            starter_popover_active: false,
            next_draft_seq: 0,
            next_stream_seq: 0,
            suppress_blur_until_ms: 0,
        }
    }
}

impl FloatingChatState {
    /// The model popover is open.
    #[must_use]
    pub fn model_popover_open(&self) -> bool {
        self.models_ui.popover.open
    }

    /// Whether a stream is currently running in Quick Chat.
    #[must_use]
    pub fn is_generating(&self) -> bool {
        self.streaming_text.is_some()
    }

    /// Whether Send is enabled.
    #[must_use]
    pub fn can_send(&self) -> bool {
        let has_content = !self.input.text.trim().is_empty() || !self.attachments.is_empty();
        let has_model = !self.selected_model.provider_id.is_empty() && !self.selected_model.model.is_empty();
        has_content && has_model && !self.sending && !self.selection_saving
    }
}

/// What the shared model popover reads in Quick Chat: the same providers, catalog, hidden
/// models, Agent Slider and pinned/recent models as the main window's composer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuickChatModels {
    pub providers: Vec<Provider>,
    /// `useProvidersModelInfo`: `None` while it loads.
    pub catalog: Option<InfoByProvider>,
    /// `hiddenModelsByProvider`.
    pub hidden: Option<Value>,
    pub slider: Option<AgentSliderSettings>,
    pub preferences: ModelPreferences,
    /// `settings !== undefined`.
    pub settings_loaded: bool,
}

/// The popover's slider settings from Quick Chat's.
#[must_use]
pub fn slider_view(slider: &QuickChatAgentSlider) -> AgentSliderSettings {
    AgentSliderSettings {
        stops: slider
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
        home_stop_id: slider.home_stop_id.clone(),
    }
}

/// Quick Chat's slider settings from the popover's.
#[must_use]
pub fn quick_chat_slider(slider: &AgentSliderSettings) -> QuickChatAgentSlider {
    QuickChatAgentSlider {
        home_stop_id: slider.home_stop_id.clone(),
        stops: slider
            .stops
            .iter()
            .map(|s| QuickChatAgentSliderStop {
                id: s.id.clone(),
                label: s.label.clone(),
                provider_id: s.provider_id.clone(),
                model: s.model.clone(),
                thinking_level: s.thinking_level.clone(),
            })
            .collect(),
    }
}

/// Host interface implemented by both `App` (real desktop) and `FakeQuickChatHost` (view parity tests).
pub trait QuickChatHost: 'static {
    fn qc_state(&self) -> &FloatingChatState;
    fn qc_state_mut(&mut self) -> &mut FloatingChatState;
    fn qc_settings(&self) -> QuickChatSettingsData;
    fn qc_providers(&self) -> Vec<QuickChatProvider>;
    fn qc_workspaces(&self) -> Vec<QuickChatWorkspace>;
    fn qc_look(&self) -> (Pal, Type, Motion);

    fn qc_set_mode(&mut self, mode: QuickChatWindowMode);
    fn qc_hide(&mut self);
    fn qc_suppress_blur(&mut self, ms: u64);
    fn qc_expand_to_main(&mut self, req: QuickChatExpandRequest) -> QuickChatExpandResult;
    fn qc_create_no_workspace(&mut self) -> Result<QuickChatWorkspace, String>;
    fn qc_create_with_first_message(&mut self, req: CreateFirstMessageReq) -> Result<QuickChatChat, String>;
    fn qc_append_message(
        &mut self,
        chat_id: &str,
        content: &str,
        attachments: &[QuickChatAttachment],
    ) -> Result<QuickChatChat, String>;
    fn qc_promote_ephemeral(&mut self, chat_id: &str) -> Result<Option<QuickChatChat>, String>;
    fn qc_attach_workspace(&mut self, chat_id: &str, workspace_id: &str) -> Result<Option<QuickChatChat>, String>;
    fn qc_remove_chat(&mut self, chat_id: &str) -> Result<(), String>;
    fn qc_set_chat_model(
        &mut self,
        chat_id: &str,
        provider_id: &str,
        model: &str,
        thinking_level: Option<&str>,
    ) -> PendingModelSaveOutcome;
    fn qc_set_agent_slider(&mut self, slider: QuickChatAgentSlider) -> PendingSliderSaveOutcome;
    fn qc_start_generation(&mut self, req: StartGenerationReq) -> StartGenerationResult;
    fn qc_cancel_generation(&mut self, stream_id: &str);
    /// `chats:approve`: send a decision for the active approval card to the turn's gate.
    fn qc_decide_approval(&mut self, _reply: &aiden_feature_approvals::ApprovalReply) {}
    fn qc_pick_attachments(&mut self) -> Vec<QuickChatAttachment>;
    /// Open the platform file picker and add what the person picks to `qc_state().attachments`
    /// when it answers (`attachments:pickAndRead`). Returns `false` when the host has no
    /// asynchronous picker, so [`handle_pick_attachments`] uses `qc_pick_attachments` instead.
    fn qc_open_attachment_picker(&mut self, _tx: &mut rune::Tx) -> bool {
        false
    }
    /// The model popover's data (providers, catalog, slider, pinned and recent models). A host
    /// that draws the popover keeps its own; the default (nothing) suits a host that only feeds
    /// Quick Chat's data, as the main `App` does.
    fn qc_models(&self) -> &QuickChatModels {
        static NONE: std::sync::LazyLock<QuickChatModels> = std::sync::LazyLock::new(QuickChatModels::default);
        &NONE
    }
    /// Rereads [`Self::qc_models`] after the host's data changed (a slider save, a settings change).
    fn qc_refresh_models(&mut self) {}
    /// `settings:set({ pinnedModels })`.
    fn qc_save_pinned_models(&mut self, pinned: Vec<String>) -> Result<Vec<String>, String> {
        Ok(pinned)
    }
    /// `settings:set({ recentModels })`.
    fn qc_save_recent_models(&mut self, _recent: Vec<String>) -> Result<(), String> {
        Ok(())
    }
    /// `quickChatApi.openSettings(section)`.
    fn qc_open_settings(&mut self, _section: &str) {}
    /// `toast.error`, in the Quick Chat window's own toaster (`quick-chat/main.tsx` mounts
    /// `<Toaster position="bottom-center" />` beside `FloatingChatApp`).
    fn qc_toast_error(&mut self, _message: &str) {}
    /// `toast(...)` / `toast.info`, in the same toaster.
    fn qc_toast(&mut self, message: &str) {
        self.qc_toast_error(message);
    }
    /// The platform, for shortcut labels.
    fn qc_platform(&self) -> aiden_core::Platform {
        aiden_core::Platform::MacOs
    }
    /// Whether the card is the whole window, on a Wayland tiling desktop.
    fn qc_compact_stage(&self) -> bool {
        false
    }
    /// The clock (ms).
    fn qc_now_ms(&self) -> i64 {
        0
    }
    /// The window's size, for popover sizing.
    fn qc_viewport(&self) -> (f32, f32) {
        (640.0, 720.0)
    }
}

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

/// Quick Chat's approval card state: React's `FloatingChatApp` renders `ChatApprovalCard`
/// without `keyboardShortcuts` (default `false`), so ⌘↩ / ⌘⌫ never answer it and the card shows
/// no shortcut keycaps.
#[must_use]
pub fn quick_chat_approvals() -> aiden_feature_approvals::ApprovalsState {
    aiden_feature_approvals::ApprovalsState { keyboard_shortcuts: false, ..Default::default() }
}

/// What the focused element is, for Quick Chat's approval card shortcuts (unused: Quick Chat's card has no
/// keyboard shortcuts, see [`quick_chat_approvals`]).
#[must_use]
pub fn approval_shortcut_target<H: QuickChatHost>(
    host: &H,
    focused: Option<&str>,
) -> aiden_composer_core::keys::ShortcutTarget {
    let st = host.qc_state();
    let message_box = focused.is_some_and(|f| f.ends_with(crate::quick_chat::view::INPUT_KEY));
    aiden_composer_core::keys::ShortcutTarget {
        reserved_surface: false,
        editable: message_box,
        message_box,
        overlay_open: st.status_menu_open || st.attach_dialog_open || st.target_popover_open || st.model_popover_open(),
    }
}

/// Drafts currently in Quick Chat's composer (for ⌘↩ / ⌘⌫ shortcut gating).
#[must_use]
pub fn approval_message_drafts<H: QuickChatHost>(host: &H) -> Vec<String> {
    let st = host.qc_state();
    let mut drafts = vec![st.input.text.clone()];
    if !st.attachments.is_empty() {
        drafts.push("[attachment]".to_owned());
    }
    drafts
}

/// Implements `AppEnv`, `AppFeedback` and `ModelsHost` for a [`QuickChatHost`], so Quick Chat
/// draws the main window's `AgentModelPopover` over its own selection (`floating-composer.tsx`).
#[macro_export]
macro_rules! impl_quick_chat_models_host {
    ($ty:ty) => {
        impl ::aiden_kernel::host::AppEnv for $ty {
            fn now_ms(&self) -> i64 {
                $crate::quick_chat::state::QuickChatHost::qc_now_ms(self)
            }
            fn platform(&self) -> ::aiden_core::Platform {
                $crate::quick_chat::state::QuickChatHost::qc_platform(self)
            }
            fn reduced_motion(&self) -> bool {
                $crate::quick_chat::state::QuickChatHost::qc_look(self).2.reduced
            }
        }
        impl ::aiden_kernel::host::AppFeedback for $ty {
            fn toast(&mut self, title: &str, _description: Option<&str>) {
                $crate::quick_chat::state::QuickChatHost::qc_toast(self, title);
            }
            fn toast_error(&mut self, title: &str, _description: Option<&str>) {
                $crate::quick_chat::state::QuickChatHost::qc_toast_error(self, title);
            }
        }
        impl ::aiden_feature_models::ModelsHost for $ty {
            fn models_ui(&self) -> &::aiden_feature_models::ModelsUi {
                &$crate::quick_chat::state::QuickChatHost::qc_state(self).models_ui
            }
            fn models_ui_mut(&mut self) -> &mut ::aiden_feature_models::ModelsUi {
                &mut $crate::quick_chat::state::QuickChatHost::qc_state_mut(self).models_ui
            }
            fn model_providers(&self) -> &[::aiden_provider_prefs::types::Provider] {
                &$crate::quick_chat::state::QuickChatHost::qc_models(self).providers
            }
            fn model_catalog(&self) -> Option<&::aiden_provider_prefs::model_picker_data::InfoByProvider> {
                $crate::quick_chat::state::QuickChatHost::qc_models(self).catalog.as_ref()
            }
            fn hidden_models(&self) -> Option<&::aiden_json::Value> {
                $crate::quick_chat::state::QuickChatHost::qc_models(self).hidden.as_ref()
            }
            fn model_preferences(&self) -> ::aiden_provider_prefs::model_preferences::ModelPreferences {
                $crate::quick_chat::state::QuickChatHost::qc_models(self).preferences.clone()
            }
            fn save_pinned_models(&mut self, pinned: Vec<String>) -> Result<Vec<String>, String> {
                let saved = $crate::quick_chat::state::QuickChatHost::qc_save_pinned_models(self, pinned)?;
                $crate::quick_chat::state::QuickChatHost::qc_refresh_models(self);
                Ok(saved)
            }
            fn save_recent_models(&mut self, recent: Vec<String>) -> Result<(), String> {
                $crate::quick_chat::state::QuickChatHost::qc_save_recent_models(self, recent)?;
                $crate::quick_chat::state::QuickChatHost::qc_refresh_models(self);
                Ok(())
            }
            fn model_selection(&self) -> ::aiden_feature_models::ModelSelection {
                $crate::quick_chat::state::models_selection(self)
            }
            fn choose_model(&mut self, provider_id: &str, model: &str) {
                $crate::quick_chat::state::choose_list_model(self, provider_id, model);
            }
            fn choose_stop(&mut self, provider_id: &str, model: &str, thinking_level: Option<&str>) {
                $crate::quick_chat::state::select_agent_slider_stop(
                    self,
                    provider_id.to_owned(),
                    model.to_owned(),
                    thinking_level.map(str::to_owned),
                );
            }
            fn reassign_stop(
                &mut self,
                next: ::aiden_provider_prefs::agent_slider_view::AgentSliderSettings,
                provider_id: &str,
                model: &str,
                thinking_level: Option<&str>,
            ) -> Result<(), String> {
                $crate::quick_chat::state::reassign_models_stop(self, &next, provider_id, model, thinking_level)
            }
            fn agent_slider(&self) -> Option<&::aiden_provider_prefs::agent_slider_view::AgentSliderSettings> {
                $crate::quick_chat::state::QuickChatHost::qc_models(self).slider.as_ref()
            }
            fn settings_loaded(&self) -> bool {
                $crate::quick_chat::state::QuickChatHost::qc_models(self).settings_loaded
            }
            fn save_agent_slider(
                &mut self,
                next: ::aiden_provider_prefs::agent_slider_view::AgentSliderSettings,
            ) -> Result<(), String> {
                $crate::quick_chat::state::save_models_slider(self, &next)
            }
            fn seed_agent_slider(
                &mut self,
                provider_id: &str,
                model: &str,
                thinking_level: Option<&str>,
                levels: &[&'static str],
            ) -> Result<(), String> {
                $crate::quick_chat::state::seed_models_slider(self, provider_id, model, thinking_level, levels)
            }
            fn generation_busy(&self) -> bool {
                $crate::quick_chat::state::models_busy(self)
            }
            fn open_settings_section(&mut self, section: &str) {
                $crate::quick_chat::state::QuickChatHost::qc_open_settings(self, section);
            }
            fn on_popover_open_change(&mut self, open: bool) {
                $crate::quick_chat::state::model_popover_open_changed(self, open);
            }
            fn provider_artwork(&self, artwork: &::aiden_json::Value) -> Option<::rune::Pixels> {
                $crate::providers::artwork::provider_artwork_pixels(artwork)
            }
            fn show_details(&self) -> bool {
                false
            }
            fn viewport(&self) -> (f32, f32) {
                $crate::quick_chat::state::QuickChatHost::qc_viewport(self)
            }
        }
        impl ::aiden_kernel::host::AppOverlays for $ty {}
        impl ::aiden_feature_approvals::ApprovalsHost for $ty {
            fn approvals(&self) -> &::aiden_feature_approvals::ApprovalsState {
                &$crate::quick_chat::state::QuickChatHost::qc_state(self).approvals
            }
            fn approvals_mut(&mut self) -> &mut ::aiden_feature_approvals::ApprovalsState {
                &mut $crate::quick_chat::state::QuickChatHost::qc_state_mut(self).approvals
            }
            fn send_decision(&mut self, reply: &::aiden_feature_approvals::ApprovalReply) {
                $crate::quick_chat::state::QuickChatHost::qc_decide_approval(self, reply);
            }
            fn shortcut_target(&self, focused: Option<&str>) -> ::aiden_composer_core::keys::ShortcutTarget {
                $crate::quick_chat::state::approval_shortcut_target(self, focused)
            }
            fn message_drafts(&self) -> Vec<String> {
                $crate::quick_chat::state::approval_message_drafts(self)
            }
            fn window_height(&self) -> Option<f32> {
                Some($crate::quick_chat::state::QuickChatHost::qc_viewport(self).1)
            }
        }
    };
}

/// Resolve the default target mode from settings and workspaces (`resolveDefaultTargetMode`).
#[must_use]
pub fn resolve_default_target_mode(
    settings: &QuickChatSettingsData,
    workspaces: &[QuickChatWorkspace],
) -> QuickChatTargetMode {
    match settings.quick_chat_default_persistence {
        Some(QuickChatDefaultPersistence::NoWorkspace) => QuickChatTargetMode::NoWorkspace,
        Some(QuickChatDefaultPersistence::LastWorkspace) => {
            let real: Vec<&QuickChatWorkspace> = workspaces.iter().filter(|w| !w.no_workspace).collect();
            let chosen = settings
                .last_workspace_id
                .as_deref()
                .and_then(|id| real.iter().find(|w| w.id == id).copied())
                .or_else(|| real.first().copied());
            match chosen {
                Some(ws) => QuickChatTargetMode::Workspace { workspace_id: ws.id.clone() },
                None => QuickChatTargetMode::Ephemeral,
            }
        }
        _ => QuickChatTargetMode::Ephemeral,
    }
}

/// Synchronize default target mode and initial model from host settings/providers/workspaces.
pub fn sync_from_host<H: QuickChatHost>(host: &mut H) {
    host.qc_refresh_models();
    let settings = host.qc_settings();
    let workspaces = host.qc_workspaces();
    let providers = host.qc_providers();

    if !host.qc_state().target_mode_touched {
        let next_mode = resolve_default_target_mode(&settings, &workspaces);
        host.qc_state_mut().target_mode = next_mode;
    }

    if !host.qc_state().model_touched && !providers.is_empty() {
        // Resolve from saved provider/model if usable, else first usable provider/model.
        let saved_pid = settings.last_provider_id.as_deref().unwrap_or("");
        let saved_model = settings.last_model.as_deref().unwrap_or("");
        let models = host.qc_models();
        // `resolveVisibleModelSelection`: the saved new-chat model unless it is gone or hidden,
        // else a usable provider's default or first visible model.
        let visible = (!models.providers.is_empty()).then(|| {
            let saved = aiden_provider_prefs::model_selection::ModelSelection::new(saved_pid, saved_model);
            aiden_provider_prefs::model_selection::resolve_visible_model_selection(
                &saved,
                Some(&models.providers),
                models.hidden.as_ref(),
            )
            .map(|r| {
                let same = r.provider_id == saved_pid && r.model == saved_model;
                (r.provider_id, r.model, if same { settings.last_thinking_level.clone() } else { None })
            })
        });
        let resolved = if let Some(visible) = visible {
            visible
        } else {
            providers
                .iter()
                .find(|p| p.id == saved_pid && p.is_usable() && p.models.iter().any(|m| m == saved_model))
                .map(|p| (p.id.clone(), saved_model.to_owned(), settings.last_thinking_level.clone()))
                .or_else(|| {
                    providers
                        .iter()
                        .find(|p| p.is_usable())
                        .and_then(|p| p.models.first().map(|m| (p.id.clone(), m.clone(), None)))
                })
        };
        if let Some((provider_id, model, thinking_level)) = resolved {
            host.qc_state_mut().selected_model = QuickChatSelection { provider_id, model, thinking_level };
        }
    }
}

/// Return the currently matching Agent Slider stop, if the host has an Agent Slider configured.
#[must_use]
pub fn active_slider_stop(
    slider: &QuickChatAgentSlider,
    selection: &QuickChatSelection,
) -> Option<(usize, QuickChatAgentSliderStop)> {
    // Match exact (provider, model, thinkingLevel) first.
    if let Some((idx, stop)) = slider.stops.iter().enumerate().find(|(_, s)| {
        s.provider_id.as_deref() == Some(selection.provider_id.as_str())
            && s.model.as_deref() == Some(selection.model.as_str())
            && s.thinking_level == selection.thinking_level
    }) {
        return Some((idx, stop.clone()));
    }
    // Fall back to home stop if assigned.
    if let Some((idx, stop)) = slider.stops.iter().enumerate().find(|(_, s)| s.id == slider.home_stop_id) {
        return Some((idx, stop.clone()));
    }
    slider.stops.first().cloned().map(|s| (0, s))
}

/// Dismiss any open starter popovers (`dismissStarterPopovers`).
pub fn dismiss_starter_popovers<H: QuickChatHost>(host: &mut H, sync_main_mode: bool) {
    let st = host.qc_state();
    if st.stage != QuickChatStage::Starter {
        return;
    }
    let had_active = st.starter_popover_active || st.target_popover_open || st.models_ui.popover.open;
    close_model_popover(host);
    let st = host.qc_state_mut();
    st.starter_popover_active = false;
    st.target_popover_open = false;
    if sync_main_mode && had_active {
        st.window_mode = QuickChatWindowMode::Starter;
        host.qc_set_mode(QuickChatWindowMode::Starter);
    }
}

/// Reset Quick Chat back to State 1 Starter (`resetToStarter`).
pub fn reset_to_starter<H: QuickChatHost>(host: &mut H, cancel_active: bool) {
    if cancel_active && let Some(stream_id) = host.qc_state().active_stream_id.clone() {
        host.qc_cancel_generation(&stream_id);
    }
    dismiss_starter_popovers(host, false);
    let st = host.qc_state_mut();
    st.active_stream_id = None;
    st.streaming_text = None;
    st.buffered_stream_text.clear();
    st.stream_frame_dirty = false;
    *st.approvals = quick_chat_approvals();
    st.chat = None;
    st.sending = false;
    st.selection_saving = false;
    st.pending_model_save = None;
    st.queued_send_after_model_save = false;
    st.pending_stop_reassignment = None;
    st.input = TextEdit::new("");
    st.attachments.clear();
    st.queued_messages.clear();
    st.error = None;
    st.attach_dialog_open = false;
    st.status_menu_open = false;
    st.stage = QuickChatStage::Starter;
    st.window_mode = QuickChatWindowMode::Starter;
    host.qc_set_mode(QuickChatWindowMode::Starter);
}

/// Open/close the starter target popover.
pub fn toggle_target_popover<H: QuickChatHost>(host: &mut H) {
    let opening = !host.qc_state().target_popover_open;
    if opening {
        close_model_popover(host);
        host.qc_state_mut().target_popover_open = true;
        if host.qc_state().stage == QuickChatStage::Starter {
            host.qc_state_mut().starter_popover_active = true;
            host.qc_state_mut().window_mode = QuickChatWindowMode::StarterPopover;
            host.qc_set_mode(QuickChatWindowMode::StarterPopover);
        }
    } else {
        host.qc_state_mut().target_popover_open = false;
        if host.qc_state().stage == QuickChatStage::Starter && !host.qc_state().model_popover_open() {
            host.qc_state_mut().starter_popover_active = false;
            host.qc_state_mut().window_mode = QuickChatWindowMode::Starter;
            host.qc_set_mode(QuickChatWindowMode::Starter);
        }
    }
}

/// Handle `quickChat:opened` notification.
pub fn on_quick_chat_opened<H: QuickChatHost>(host: &mut H) {
    dismiss_starter_popovers(host, true);
    sync_from_host(host);
    host.qc_state_mut().visible = true;
    host.qc_state_mut().input_focused = true;
}

/// Handle `quickChat:hidden` notification.
pub fn on_quick_chat_hidden<H: QuickChatHost>(host: &mut H) {
    dismiss_starter_popovers(host, false);
    host.qc_state_mut().visible = false;
}

/// Handle `quickChat:handoff-complete` notification: resets to State 1 WITHOUT cancelling.
pub fn on_handoff_complete<H: QuickChatHost>(host: &mut H, _payload: QuickChatHandoffCompletePayload) {
    reset_to_starter(host, false);
    host.qc_state_mut().expanding = false;
}

/// Handle `settings:controls-changed` notification.
pub fn on_settings_controls_changed<H: QuickChatHost>(host: &mut H) {
    sync_from_host(host);
}

/// Handle `chats:metadata-updated` notification.
pub fn on_chat_metadata_updated<H: QuickChatHost>(host: &mut H, update: &ChatMetadataUpdate) {
    let matches_chat = host.qc_state().chat.as_ref().is_some_and(|c| c.id == update.chat_id);
    if !matches_chat {
        return;
    }
    let st = host.qc_state_mut();
    if let Some(chat) = st.chat.take() {
        if let Some(reconciled) = &update.thinking_level
            && st.selected_model.provider_id == chat.provider_id
            && st.selected_model.model == chat.model
        {
            st.selected_model.thinking_level = reconciled.clone();
        }
        st.chat = Some(apply_chat_metadata_update(chat, update));
    }
}

/// Buffer a `chat:delta` token until the next frame flush (`flush_stream_frame`).
pub fn on_chat_delta<H: QuickChatHost>(host: &mut H, stream_id: &str, delta: &str) {
    let st = host.qc_state_mut();
    if st.active_stream_id.as_deref() != Some(stream_id) {
        return;
    }
    st.buffered_stream_text.push_str(delta);
    st.stream_frame_dirty = true;
}

/// Flush buffered streamed deltas once per animation frame.
pub fn flush_stream_frame<H: QuickChatHost>(host: &mut H) {
    let st = host.qc_state_mut();
    if !st.stream_frame_dirty {
        return;
    }
    st.stream_frame_dirty = false;
    st.streaming_text = Some(st.buffered_stream_text.clone());
}

/// Handle `chat:done` notification.
pub fn on_chat_done<H: QuickChatHost>(host: &mut H, stream_id: &str, full_content: &str) {
    let st = host.qc_state_mut();
    if st.active_stream_id.as_deref() != Some(stream_id) {
        return;
    }
    let final_text = if !full_content.is_empty() { full_content.to_owned() } else { st.buffered_stream_text.clone() };
    if let Some(chat) = &mut st.chat
        && !final_text.is_empty()
    {
        let msg_id = format!("m-assistant-{}", chat.messages.len() + 1);
        chat.messages.push(QuickChatMessage {
            id: msg_id,
            role: "assistant".to_owned(),
            content: final_text,
            created_at: chat.updated_at + 1,
        });
        chat.updated_at += 1;
    }
    st.active_stream_id = None;
    st.streaming_text = None;
    st.buffered_stream_text.clear();
    st.stream_frame_dirty = false;
    *st.approvals = quick_chat_approvals();
    drain_queued_follow_up(host);
}

/// Step the Agent Slider left (`delta = -1`) or right (`delta = 1`) among assigned stops.
pub fn step_agent_slider<H: QuickChatHost>(host: &mut H, delta: isize) {
    if host.qc_state().sending {
        return;
    }
    let Some(slider) = host.qc_settings().agent_slider else {
        return;
    };
    let assigned: Vec<&QuickChatAgentSliderStop> =
        slider.stops.iter().filter(|s| s.provider_id.is_some() && s.model.is_some()).collect();
    if assigned.is_empty() {
        return;
    }
    let cur = host.qc_state().selected_model.clone();
    let cur_idx = assigned
        .iter()
        .position(|s| {
            s.provider_id.as_deref() == Some(cur.provider_id.as_str())
                && s.model.as_deref() == Some(cur.model.as_str())
                && s.thinking_level == cur.thinking_level
        })
        .unwrap_or(0);
    let next_idx = (cur_idx as isize + delta).clamp(0, (assigned.len() - 1) as isize) as usize;
    let stop = assigned[next_idx];
    let (Some(provider_id), Some(model)) = (stop.provider_id.clone(), stop.model.clone()) else {
        return;
    };
    select_agent_slider_stop(host, provider_id, model, stop.thinking_level.clone());
}

/// Select an Agent Slider stop (updating `selected_model` and persisting via `chats:setModel` if a chat exists).
pub fn select_agent_slider_stop<H: QuickChatHost>(
    host: &mut H,
    provider_id: String,
    model: String,
    thinking_level: Option<String>,
) {
    if host.qc_state().sending {
        return;
    }
    let selection = QuickChatSelection {
        provider_id: provider_id.clone(),
        model: model.clone(),
        thinking_level: thinking_level.clone(),
    };
    host.qc_state_mut().model_touched = true;
    host.qc_state_mut().selected_model = selection.clone();

    let existing_chat_id = host.qc_state().chat.as_ref().map(|c| c.id.clone());
    if let Some(chat_id) = existing_chat_id {
        match host.qc_set_chat_model(&chat_id, &provider_id, &model, thinking_level.as_deref()) {
            PendingModelSaveOutcome::Immediate(result) => {
                finish_model_save(host, result);
            }
            PendingModelSaveOutcome::Pending => {
                host.qc_state_mut().pending_model_save = Some(selection);
            }
        }
    }
}

/// Complete a held `chats:setModel` save. If a Send was waiting for it, run that Send now!
pub fn finish_model_save<H: QuickChatHost>(host: &mut H, result: Result<QuickChatChat, String>) {
    host.qc_state_mut().pending_model_save = None;
    match result {
        Ok(updated_chat) => {
            host.qc_state_mut().selected_model = QuickChatSelection {
                provider_id: updated_chat.provider_id.clone(),
                model: updated_chat.model.clone(),
                thinking_level: updated_chat.thinking_level.clone(),
            };
            host.qc_state_mut().chat = Some(updated_chat);
        }
        Err(_) => {
            // Refused: revert slider back to the chat's own selection.
            if let Some(chat) = host.qc_state().chat.clone() {
                host.qc_state_mut().selected_model = QuickChatSelection {
                    provider_id: chat.provider_id,
                    model: chat.model,
                    thinking_level: chat.thinking_level,
                };
            }
        }
    }
    if host.qc_state().queued_send_after_model_save {
        host.qc_state_mut().queued_send_after_model_save = false;
        host.qc_state_mut().sending = false;
        send_now(host);
    }
}

/// Complete a held `settings:setAgentSlider` save from stop reassignment.
pub fn finish_slider_reassignment<H: QuickChatHost>(host: &mut H, result: Result<QuickChatAgentSlider, String>) {
    let pending = host.qc_state_mut().pending_stop_reassignment.take();
    if result.is_ok()
        && let Some(p) = pending
    {
        host.qc_state_mut().model_touched = true;
        host.qc_state_mut().selected_model = QuickChatSelection {
            provider_id: p.provider_id.clone(),
            model: p.model.clone(),
            thinking_level: p.thinking_level.clone(),
        };
        let existing_chat_id = host.qc_state().chat.as_ref().map(|c| c.id.clone());
        if let Some(chat_id) = existing_chat_id {
            match host.qc_set_chat_model(&chat_id, &p.provider_id, &p.model, p.thinking_level.as_deref()) {
                PendingModelSaveOutcome::Immediate(res) => {
                    finish_model_save(host, res);
                }
                PendingModelSaveOutcome::Pending => {
                    host.qc_state_mut().pending_model_save = Some(host.qc_state().selected_model.clone());
                }
            }
        }
    }
    host.qc_state_mut().selection_saving = false;
}

/// Handle Send button or Enter key (`handleSend`).
pub fn handle_send<H: QuickChatHost>(host: &mut H) {
    if host.qc_state().selection_saving {
        return;
    }
    if host.qc_state().sending {
        return;
    }
    let text = host.qc_state().input.text.trim().to_owned();
    let attachments = host.qc_state().attachments.clone();
    if text.is_empty() && attachments.is_empty() {
        return;
    }

    // If currently generating in State 2, queue the follow-up.
    if host.qc_state().is_generating() {
        let st = host.qc_state_mut();
        st.queued_messages.push(QueuedFollowUp { content: text, attachments });
        st.input = TextEdit::new("");
        st.attachments.clear();
        return;
    }

    // If a chats:setModel save is still in flight, lock Send and wait for it.
    if host.qc_state().pending_model_save.is_some() {
        host.qc_state_mut().sending = true;
        host.qc_state_mut().queued_send_after_model_save = true;
        return;
    }

    send_now(host);
}

fn send_now<H: QuickChatHost>(host: &mut H) {
    let raw_text = host.qc_state().input.text.clone();
    let text = raw_text.trim().to_owned();
    let attachments = host.qc_state().attachments.clone();
    if text.is_empty() && attachments.is_empty() {
        return;
    }
    let selection = host.qc_state().selected_model.clone();
    if selection.provider_id.is_empty() || selection.model.is_empty() {
        return;
    }

    host.qc_state_mut().sending = true;
    host.qc_state_mut().error = None;

    let existing_chat = host.qc_state().chat.clone();
    let active_chat = match existing_chat {
        None => {
            // State 1 -> State 2: resolve workspace + createWithFirstMessage.
            let target_mode = host.qc_state().target_mode.clone();
            let (workspace_id, ephemeral) = match target_mode {
                QuickChatTargetMode::Ephemeral => match host.qc_create_no_workspace() {
                    Ok(ws) => (ws.id, true),
                    Err(err) => {
                        host.qc_state_mut().sending = false;
                        host.qc_state_mut().error = Some(err);
                        return;
                    }
                },
                QuickChatTargetMode::NoWorkspace => match host.qc_create_no_workspace() {
                    Ok(ws) => (ws.id, false),
                    Err(err) => {
                        host.qc_state_mut().sending = false;
                        host.qc_state_mut().error = Some(err);
                        return;
                    }
                },
                QuickChatTargetMode::Workspace { workspace_id } => (workspace_id, false),
            };

            host.qc_state_mut().next_draft_seq += 1;
            let draft_id = format!("qc-chat-{}", host.qc_state().next_draft_seq);

            // Morph to modal mode before persisting (rolls back on error).
            let prev_stage = host.qc_state().stage;
            // The starter's composer (and its open model popover) unmounts; the modal's is new.
            close_model_popover(host);
            host.qc_state_mut().stage = QuickChatStage::Modal;
            host.qc_state_mut().window_mode = QuickChatWindowMode::Modal;
            host.qc_set_mode(QuickChatWindowMode::Modal);

            let req = CreateFirstMessageReq {
                draft_id,
                workspace_id,
                ephemeral,
                provider_id: selection.provider_id.clone(),
                model: selection.model.clone(),
                thinking_level: selection.thinking_level.clone(),
                content: text.clone(),
                attachments: attachments.clone(),
            };
            match host.qc_create_with_first_message(req) {
                Ok(created) => {
                    let st = host.qc_state_mut();
                    st.chat = Some(created.clone());
                    st.input = TextEdit::new("");
                    st.attachments.clear();
                    created
                }
                Err(err) => {
                    // Roll back cleanly to State 1 Starter with original text & attachments preserved.
                    let st = host.qc_state_mut();
                    st.stage = prev_stage;
                    st.window_mode = QuickChatWindowMode::Starter;
                    st.sending = false;
                    st.error = Some(err);
                    st.input = TextEdit::new(&raw_text);
                    st.attachments = attachments;
                    host.qc_set_mode(QuickChatWindowMode::Starter);
                    return;
                }
            }
        }
        Some(chat) => match host.qc_append_message(&chat.id, &text, &attachments) {
            Ok(updated) => {
                let st = host.qc_state_mut();
                st.chat = Some(updated.clone());
                st.input = TextEdit::new("");
                st.attachments.clear();
                updated
            }
            Err(err) => {
                host.qc_state_mut().sending = false;
                host.qc_state_mut().error = Some(err);
                return;
            }
        },
    };

    start_turn_stream(host, &active_chat, selection);
}

/// `startTurnStream`: start generation for the chat's latest user message.
fn start_turn_stream<H: QuickChatHost>(host: &mut H, active_chat: &QuickChatChat, selection: QuickChatSelection) {
    host.qc_state_mut().next_stream_seq += 1;
    let stream_id = format!("qc-stream-{}", host.qc_state().next_stream_seq);
    host.qc_state_mut().active_stream_id = Some(stream_id.clone());
    host.qc_state_mut().streaming_text = Some(String::new());
    host.qc_state_mut().buffered_stream_text.clear();
    host.qc_state_mut().stream_frame_dirty = false;
    *host.qc_state_mut().approvals = quick_chat_approvals();

    let start_res = host.qc_start_generation(StartGenerationReq {
        stream_id: stream_id.clone(),
        chat_id: active_chat.id.clone(),
        workspace_id: active_chat.workspace_id.clone(),
        provider_id: selection.provider_id,
        model: selection.model,
        thinking_level: selection.thinking_level,
    });
    host.qc_state_mut().sending = false;

    if !start_res.accepted || !start_res.started {
        let st = host.qc_state_mut();
        st.active_stream_id = None;
        st.streaming_text = None;
        st.buffered_stream_text.clear();
        st.stream_frame_dirty = false;
        let reason = start_res.error.unwrap_or_else(|| "Generation was rejected.".to_owned());
        st.error = Some(format!("Generation was rejected: {reason}"));
    }
}

/// Drain the next queued follow-up once the chat is idle and error-free (`floating-chat-app.tsx`
/// "Drain next queued follow-up automatically once idle and without errors"). Returns whether a
/// follow-up was sent.
pub fn drain_queued_follow_up<H: QuickChatHost>(host: &mut H) -> bool {
    let st = host.qc_state();
    if st.is_generating() || st.sending || st.selection_saving || st.error.is_some() || st.queued_messages.is_empty() {
        return false;
    }
    let Some(chat_id) = st.chat.as_ref().map(|c| c.id.clone()) else {
        return false;
    };
    let selection = st.selected_model.clone();
    let next = host.qc_state_mut().queued_messages.remove(0);
    match host.qc_append_message(&chat_id, &next.content, &next.attachments) {
        Ok(updated) => {
            host.qc_state_mut().chat = Some(updated.clone());
            start_turn_stream(host, &updated, selection);
            true
        }
        Err(err) => {
            host.qc_state_mut().error =
                Some(if err.trim().is_empty() { "Could not send queued message.".to_owned() } else { err });
            false
        }
    }
}

/// Handle Stop button: cancel stream and restore any queued follow-ups + attachments to composer.
pub fn handle_stop<H: QuickChatHost>(host: &mut H) {
    // TS `handleStop` (`floating-chat-app.tsx:836-852`): restore ONLY the first queued follow-up
    // into an empty draft/attachment list (preserving any typed text or attachments), then cancel.
    let queued = std::mem::take(&mut host.qc_state_mut().queued_messages);
    if let Some(first_queued) = queued.into_iter().next() {
        if host.qc_state().input.text.trim().is_empty() && !first_queued.content.is_empty() {
            host.qc_state_mut().input = TextEdit::new(&first_queued.content);
        }
        if host.qc_state().attachments.is_empty() && !first_queued.attachments.is_empty() {
            host.qc_state_mut().attachments = first_queued.attachments;
        }
    }
    if let Some(stream_id) = host.qc_state().active_stream_id.clone() {
        host.qc_cancel_generation(&stream_id);
    }
}

/// Handle Expand button in State 1 (draft) or State 2 (chat).
pub fn handle_expand<H: QuickChatHost>(host: &mut H) {
    if host.qc_state().expanding || host.qc_state().sending {
        return;
    }
    host.qc_state_mut().expanding = true;
    let request = match host.qc_state().chat.clone() {
        Some(chat) => {
            let draft_text = {
                let t = host.qc_state().input.text.clone();
                if t.is_empty() { None } else { Some(t) }
            };
            let draft_attachments = {
                let atts: Vec<Value> = host.qc_state().attachments.iter().map(QuickChatAttachment::to_value).collect();
                if atts.is_empty() { None } else { Some(atts) }
            };
            let queued_messages = {
                let q: Vec<HandoffQueuedMessage> = host
                    .qc_state()
                    .queued_messages
                    .iter()
                    .map(|m| HandoffQueuedMessage {
                        content: m.content.clone(),
                        attachments: m.attachments.iter().map(QuickChatAttachment::to_value).collect(),
                    })
                    .collect();
                if q.is_empty() { None } else { Some(q) }
            };
            QuickChatExpandRequest::Chat { chat_id: chat.id, draft_text, draft_attachments, queued_messages }
        }
        None => {
            let target_mode = host.qc_state().target_mode.clone();
            let (workspace_id, ephemeral) = match target_mode {
                QuickChatTargetMode::Ephemeral => ("default".to_owned(), true),
                QuickChatTargetMode::NoWorkspace => ("default".to_owned(), false),
                QuickChatTargetMode::Workspace { workspace_id } => (workspace_id, false),
            };
            let sel = host.qc_state().selected_model.clone();
            QuickChatExpandRequest::Draft {
                workspace_id,
                text: host.qc_state().input.text.clone(),
                attachments: host.qc_state().attachments.iter().map(QuickChatAttachment::to_value).collect(),
                provider_id: (!sel.provider_id.is_empty()).then_some(sel.provider_id),
                model: (!sel.model.is_empty()).then_some(sel.model),
                ephemeral,
            }
        }
    };
    let result = host.qc_expand_to_main(request);
    if !result.ok {
        host.qc_state_mut().expanding = false;
    }
}

/// Promote active ephemeral chat to regular Chats.
pub fn handle_promote_ephemeral<H: QuickChatHost>(host: &mut H) {
    let Some(chat) = host.qc_state().chat.clone() else {
        return;
    };
    if !chat.ephemeral || host.qc_state().promoting {
        return;
    }
    host.qc_state_mut().promoting = true;
    host.qc_state_mut().status_menu_open = false;
    if let Ok(Some(promoted)) = host.qc_promote_ephemeral(&chat.id) {
        host.qc_state_mut().chat = Some(promoted);
    }
    host.qc_state_mut().promoting = false;
}

/// Attach active chat to a real project workspace.
pub fn handle_attach_workspace<H: QuickChatHost>(host: &mut H, workspace_id: &str) {
    let Some(chat) = host.qc_state().chat.clone() else {
        return;
    };
    host.qc_suppress_blur(10_000);
    match host.qc_attach_workspace(&chat.id, workspace_id) {
        Ok(Some(attached)) => {
            host.qc_state_mut().chat = Some(attached);
            host.qc_state_mut().attach_dialog_open = false;
            host.qc_state_mut().status_menu_open = false;
        }
        Ok(None) => {}
        Err(message) => host.qc_toast_error(&message),
    }
}

/// `chatsApi.attachToWorkspace`: the files in the chat's temporary folder come along, so nothing it
/// made is lost; an existing file in the project is never overwritten.
pub(crate) fn attach_quick_chat(
    chats: &aiden_chats::application::ChatApplicationService<crate::chat_application::DesktopChatApplicationDeps>,
    chat_id: &str,
    workspace_id: &str,
) -> Result<aiden_json::Object, String> {
    use aiden_chats::application::{AttachFileAction, AttachOptions, AttachTarget, ChatMutationOptions};
    let has_files = chats.inspect_attach_files(chat_id)?.has_files;
    let options = AttachOptions {
        mutation: ChatMutationOptions { reject_feature_owned: true, ..ChatMutationOptions::default() },
        file_action: has_files.then_some(AttachFileAction::Copy),
        owner: None,
    };
    let target = AttachTarget::Workspace(workspace_id.to_owned());
    chats.attach_to_workspace(chat_id, &target, &options).map(|result| result.chat)
}

/// Discard active ephemeral chat and return to State 1 Starter.
pub fn handle_discard<H: QuickChatHost>(host: &mut H) {
    let active = host.qc_state().chat.clone();
    reset_to_starter(host, true);
    // `chatsApi.remove(active.id).catch(() => undefined)`: a failed removal is not reported.
    if let Some(chat) = active
        && chat.ephemeral
    {
        host.qc_remove_chat(&chat.id).ok();
    }
}

/// Start a new quick chat (discarding previous ephemeral chat if any).
pub fn handle_new_chat<H: QuickChatHost>(host: &mut H) {
    handle_discard(host);
    host.qc_state_mut().input_focused = true;
}

/// Pick attachments from the host and append them to the composer.
pub fn handle_pick_attachments<H: QuickChatHost>(host: &mut H, tx: &mut rune::Tx) {
    host.qc_suppress_blur(10_000);
    if host.qc_open_attachment_picker(tx) {
        return;
    }
    let picked = host.qc_pick_attachments();
    if !picked.is_empty() {
        host.qc_state_mut().attachments.extend(picked);
    }
}

/// Helper to build a JSON representation of `QuickChatExpandRequest` for handler core / logging.
#[must_use]
pub fn expand_request_to_json(req: &QuickChatExpandRequest) -> Value {
    match req {
        QuickChatExpandRequest::Draft { workspace_id, text, attachments, provider_id, model, ephemeral } => {
            let mut obj = aiden_json::Object::new();
            obj.insert("kind", "draft".into());
            obj.insert("workspaceId", workspace_id.clone().into());
            obj.insert("text", text.clone().into());
            obj.insert("attachments", Value::Array(attachments.clone()));
            if let Some(p) = provider_id {
                obj.insert("providerId", p.clone().into());
            }
            if let Some(m) = model {
                obj.insert("model", m.clone().into());
            }
            if *ephemeral {
                obj.insert("ephemeral", true.into());
            }
            Value::Object(obj)
        }
        QuickChatExpandRequest::Chat { chat_id, draft_text, draft_attachments, queued_messages } => {
            let mut obj = aiden_json::Object::new();
            obj.insert("kind", "chat".into());
            obj.insert("chatId", chat_id.clone().into());
            if let Some(t) = draft_text {
                obj.insert("draftText", t.clone().into());
            }
            if let Some(a) = draft_attachments {
                obj.insert("draftAttachments", Value::Array(a.clone()));
            }
            if let Some(q) = queued_messages {
                let arr: Vec<Value> = q
                    .iter()
                    .map(|item| {
                        json!({
                            "content": item.content,
                            "attachments": item.attachments,
                        })
                    })
                    .collect();
                obj.insert("queuedMessages", Value::Array(arr));
            }
            Value::Object(obj)
        }
    }
}
