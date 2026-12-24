//! Desktop UI state & Rune views for Bots (`aiden-feature-bots` + `aiden-feature-bots-pages` +
//! `aiden-feature-bot-bubbles` + `aiden-feature-peers` remote Bots + `aiden-feature-browser` Bot tab).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use aiden_bot_runtime::bot_handoffs::BotHandoffAnswerOutcome;
use aiden_bot_runtime::bot_questions::BotQuestionAnswerOutcome;
use aiden_bot_runtime::bot_resume_operations::BotResumeOperationOptions;
use aiden_bot_runtime::bot_session_service::BotInputAttachment;
use aiden_bots::application_service::{AppBotAccessUpdate, UpdateBotAccessInput};
use aiden_bots::capability::shared::{BotCapabilityOption, BotCustomSelection, BotFileScopeKind, BotFileScopeOption};
use aiden_bots::plans::model::BotPlanDecision;
use aiden_bots::plans::plans::BotPlanRespondOutcome;
use aiden_bots::types::BotDefinition;
use aiden_browser::engine::BrowserHistoryStep;
use aiden_browser::types::{BrowserHoldReason, BrowserState};
use aiden_core::OpenRequest;
use aiden_feature_bot_bubbles::head_layout::BubbleArea;
use aiden_feature_bot_bubbles::heads::BotBubbleHeadsState;
use aiden_feature_bot_bubbles::shared::{BotBubbleHost as BubblesHost, BotBubbleState};
use aiden_feature_bots::bot_create_flow::{BotCreateUi, bot_create_dialog, bot_templates_dialog, bots_create_page};
use aiden_feature_bots::bot_model_picker::{
    BotModelPickerHost, BotModelPickerProps, BotModelPickerState, ModelPickerProvider, bot_model_picker,
};
use aiden_feature_bots::bot_profile_photo::{BotPhotoUi, ChosenPhotoFile, bot_profile_photo_panel, choose_photo};
use aiden_feature_bots::bot_sidebar::{BotMenuAction, BotSidebarState};
use aiden_feature_bots::host::host_look;
use aiden_feature_bots::sidebar_preferences::SidebarPreferencesStorage;
use aiden_feature_bots_pages::advanced::{
    BotAdvancedAction, BotAdvancedEdits, BotAdvancedState, BotAvatarSpec, UnsavedBotSettingsDraft,
    bot_advanced_view_with_edits,
};
use aiden_feature_bots_pages::browser_tab::{
    BotBrowserTabInfo, BotBrowserTabState, BotBrowserToolbarAction, BotPanelTab,
    BrowserPanelVariant as BotBrowserVariant, bot_browser_activity_card_for, bot_browser_panel_with_actions,
};
use aiden_feature_bots_pages::chat_header::{
    BotBubbleHost as HeaderBubbleHost, BotChatHeaderState, BotHeaderAction, BotHeaderBubbleState, bot_chat_actions,
    bot_chat_name_pill,
};
use aiden_feature_bots_pages::chat_mode::{BOT_CHAT_COMPOSER_SURFACES, bot_mode_composer_bar};
use aiden_feature_bots_pages::chat_pane::{
    BotCard, BotChatAttachment, BotChatEffect, BotChatPaneAction, BotChatPaneEdits, BotChatPaneState, BotPaneText,
    BotQuestionResponse, BusySendMode,
};
use aiden_feature_bots_pages::chat_pane_view::{
    BotChatPaneViewHooks, BotComposerExtras, bot_chat_pane_view_with_hooks_and_composer, bot_panel_handoff,
};
use aiden_feature_bots_pages::chat_pause::{
    BotChatPauseAction, BotChatPauseState, BotSessionState, bot_chat_pause_slot,
};
use aiden_feature_bots_pages::computer_section::{
    BotComputerSectionAction, BotComputerSectionState, bot_computer_section,
};
use aiden_feature_bots_pages::computer_tab::{
    BotComputerTabAction, BotComputerTabState, bot_computer_activity_card, bot_computer_tab_view,
};
use aiden_feature_bots_pages::connector_watches::{
    BotConnectorWatchCreateInput, BotConnectorWatchEnableInput, BotConnectorWatchIdentityInput,
    BotConnectorWatchUpdateInput, BotConnectorWatchesState, ConnectorWatchAction, ConnectorWatchDraft,
    ConnectorWatchEdit, ConnectorWatchEdits, PendingConnectorWatchOp, bot_connector_watches_view_with_edits,
};
use aiden_feature_bots_pages::event_routines::{
    BotEventRoutineAction, BotEventRoutineView, EventRoutineDraft, EventRoutineEditorChange, EventRoutineEditorEdits,
    bot_event_routines_view_with_edits,
};
use aiden_feature_bots_pages::health_section::{BotHealthReport, BotHealthStatus, bot_health_group};
use aiden_feature_bots_pages::interruptions_page::{BotInterruptions, BotInterruptionsEdits, bot_interruptions_fields};
use aiden_feature_bots_pages::learning_page::{BotLearningOverview, bot_learning_sections};
use aiden_feature_bots_pages::memory_page::{
    BotMemoryAction, BotMemoryEdit, BotMemoryPageState, BotMemoryView, MemoryEditDialog, MemoryPageEdits,
    PendingMemoryDelete, bot_memory_page_with_edits,
};
use aiden_feature_bots_pages::open_work_page::{
    BotOpenWorkAction, BotOpenWorkItem, BotOpenWorkMutation, BotOpenWorkPageState, BotOpenWorkSnapshot,
    OpenWorkEditField, OpenWorkEditor, OpenWorkEdits, PendingOpenWorkEntry, bot_open_work_content_with_edits,
};
use aiden_feature_bots_pages::peers::{
    BotPeerAttempt, BotPeerAttemptKind, BotPeerConfirmation, BotPeerDialogAction, BotPeerExchangeDetail,
    BotPeerExchangeRow, BotPeerManagerState, BotPeerMutation, BotPeerSettings, BotPeerStopMutation,
    bot_peer_exchange_dialog, bot_peer_manager_dialog_with_edits,
};
use aiden_feature_bots_pages::remote_bot_chat_view::{
    RemoteBotAttachment, RemoteBotChatAction, RemoteBotChatEffect, RemoteBotChatViewHooks, RemoteBotChatViewState,
    RemoteBotSeen, remote_bot_chat_view_with_hooks,
};
use aiden_feature_bots_pages::remote_bot_session::{
    RemoteBotSessionEntriesPage, RemoteBotSessionEvent, RemoteBotSessionWire, parse_created_at,
};
use aiden_feature_bots_pages::remote_bot_session_follower::{RemoteBotStream, RemoteCallError};
use aiden_feature_bots_pages::routine_models::{
    BotRoutineModelDialogState, BotRoutineModelSave, BotRoutineModelSelection, BotRoutineModelUiAction,
    BotRoutineThinkingLevel, RoutineModelAttempt, RoutineModelChoiceTarget, bot_routine_model_dialog_with_picker,
};
use aiden_feature_bots_pages::routines::{
    BotRoutinesAction, BotScheduledRoutine, RoutineEditorChange, RoutineEditorDraft, RoutineEditorEdits,
    bot_routines_view_with_edits,
};
use aiden_feature_bots_pages::wake_ups::{BotWakeUpRoutine, bot_routines_with_wake_ups_list, bot_self_wake_ups_switch};
use aiden_feature_browser::{BrowserPanelVariant as FeatureBrowserVariant, browser_hold_notice};
use aiden_generation_core::contracts::UsageOwner;
use aiden_shell_core::route::Route;
use aiden_ui::ShapeExt as _;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Density, Focus, textarea};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, dialog, dialog_footer,
};
use rune::{Cx, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text};

use super::BotChatMessage;
use aiden_feature_bots_pages::chat_places::{
    BotChatPlacesAction, BotChatPlacesDialogState, BotChatPlacesView, bot_chat_places_dialog, bot_chat_places_summary,
    started_chat_working,
};

use super::panel::{BotComputerTask, BotPanelPart};
use super::pending_changes::{Attempt, ChangeSlot, NotSent, SavedChange};
use super::runtime::DESKTOP_AUDIENCE_ID;
use crate::app::App;
use crate::hosts::kit;

/// Route prefix for Bots views (`/bots`, `/bots/new`, `/bots/<botId>`, `/bots/<botId>/chat`).
pub const BOTS_PATH: &str = "/bots";
pub const BOTS_NEW_PATH: &str = "/bots/new";

/// Parsed desktop Bots route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopBotsRoute {
    Home,
    Create,
    Bot { bot_id: String },
    RemoteBot { host_id: String, bot_id: String },
}

fn decode_route_segment(segment: &str) -> Option<String> {
    if segment.is_empty() {
        return None;
    }
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = |byte: u8| match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                b'A'..=b'F' => Some(byte - b'A' + 10),
                _ => None,
            };
            let high = hex(*bytes.get(index + 1)?)?;
            let low = hex(*bytes.get(index + 2)?)?;
            out.push((high << 4) | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Parse a desktop pathname into a [`DesktopBotsRoute`], if it belongs to the Bots surface.
pub fn parse_bots_route(pathname: &str) -> Option<DesktopBotsRoute> {
    if pathname == BOTS_PATH || pathname == "/bots/" {
        return Some(DesktopBotsRoute::Home);
    }
    if pathname == BOTS_NEW_PATH {
        return Some(DesktopBotsRoute::Create);
    }
    if let Some(rest) = pathname.strip_prefix("/bots/") {
        let trimmed = rest.trim_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        if let Some((bot_id, sub)) = trimmed.split_once('/') {
            if sub == "chat" && !bot_id.is_empty() {
                return Some(DesktopBotsRoute::Bot { bot_id: bot_id.to_owned() });
            }
            return None;
        }
        return Some(DesktopBotsRoute::Bot { bot_id: trimmed.to_owned() });
    }
    if let Some(rest) = pathname.strip_prefix("/host/") {
        let (host_raw, after_host) = rest.split_once('/')?;
        let after_bots = after_host.strip_prefix("bots/")?;
        let trimmed = after_bots.trim_end_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        let bot_raw = match trimmed.split_once('/') {
            Some((bot, "chat")) => bot,
            Some(_) => return None,
            None => trimmed,
        };
        let host_id = decode_route_segment(host_raw)?;
        let bot_id = decode_route_segment(bot_raw)?;
        return Some(DesktopBotsRoute::RemoteBot { host_id, bot_id });
    }
    None
}

/// Live Inbox summary for one Bot projected into the desktop sidebar Inbox.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BotInboxSummary {
    pub preview: String,
    pub updated_at: f64,
    pub state_kind: String,
    pub needs_you: bool,
    pub last_reply_at: Option<f64>,
}

/// Recorded Bot create payload (for desktop telemetry & e2e assertions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedBotCreate {
    pub bot_id: String,
    pub name: String,
    pub description: Option<String>,
    pub access_mode: String,
    pub catalog_revision: String,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
}

/// Recorded Bot access update payload (for desktop telemetry & e2e assertions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedBotAccessUpdate {
    pub bot_id: String,
    pub expected_revision: String,
    pub access_mode: String,
    pub provider_id: String,
    pub model_id: String,
    pub shell_enabled: bool,
    pub file_scope_ids: Vec<String>,
    pub connection_ids: Vec<String>,
    pub skill_ids: Vec<String>,
    pub other_capability_ids: Vec<String>,
}

struct DesktopSidebarPrefsStorage {
    path: PathBuf,
    cache: std::cell::RefCell<Option<String>>,
}

impl DesktopSidebarPrefsStorage {
    fn new(profile_dir: &std::path::Path) -> Self {
        Self { path: profile_dir.join(crate::ui_state::RUST_UI_STATE_FILE), cache: std::cell::RefCell::new(None) }
    }

    fn load_object(&self) -> aiden_json::Object {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| aiden_json::parse(&text).ok())
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default()
    }
}

impl SidebarPreferencesStorage for DesktopSidebarPrefsStorage {
    fn get_item(&self, key: &str) -> Option<String> {
        if let Some(value) = self.cache.borrow().clone() {
            return Some(value);
        }
        let value = self.load_object().get(key).and_then(aiden_json::Value::as_str).map(str::to_owned)?;
        *self.cache.borrow_mut() = Some(value.clone());
        Some(value)
    }

    fn set_item(&self, key: &str, value: &str) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut state = self.load_object();
        state.insert(key.to_owned(), aiden_json::Value::from(value));
        let options =
            aiden_fs::WriteJson { space: Some(2), trailing_newline: true, write: aiden_fs::WriteAtomic::default() };
        aiden_fs::write_json_atomic(&self.path, &aiden_json::Value::Object(state), options)
            .map_err(|error| error.to_string())?;
        *self.cache.borrow_mut() = Some(value.to_owned());
        Ok(())
    }
}

/// The exchange between two Bots the person opened.
#[derive(Debug, Clone, Default)]
pub struct BotPeerExchangeView {
    pub exchange_id: String,
    pub exchange: Option<BotPeerExchangeDetail>,
    pub confirm_stop: bool,
    pub busy: bool,
    pub error: Option<String>,
    /// Stops already sent whose outcome isn't known.
    pub saved_stops: Vec<BotPeerAttempt>,
}

/// A Bot's proposed instructions while the person edits them.
#[derive(Debug, Clone)]
pub struct HeldInstructionsEdit {
    pub bot_id: String,
    pub change_id: String,
    pub edit: TextEdit,
    pub focused: bool,
    pub error: Option<String>,
}

/// A delete confirmation waiting in the window overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotDeleteConfirm {
    pub bot_id: String,
    pub bot_name: String,
    pub busy: bool,
}

/// The mounted paired-computer Bot chat (`/host/<hostId>/bots/<botId>/chat`).
pub struct ActiveRemoteBot {
    pub(super) generation: u64,
    pub state: RemoteBotChatViewState,
    pub edits: BotChatPaneEdits,
    pub(super) last_host_connected: bool,
    pub(super) last_host_generation: Option<u64>,
    /// Why the computer could not be reached when the stream was last woken: waking it again for
    /// the same reason would send that reason, wake this window and ask again, without end.
    pub(super) last_unavailable_reason: Option<String>,
}

/// Background peer responses and stream frames queued for the open remote Bot chat.
pub(super) enum RemoteBotIncoming {
    Subscribed {
        generation: u64,
        result: Result<(String, RemoteBotStream, Option<String>), String>,
    },
    StreamState {
        host_id: String,
        bot_id: String,
        stream: RemoteBotStream,
    },
    StreamEvent {
        host_id: String,
        bot_id: String,
        event: RemoteBotSessionEvent,
    },
    StreamResync {
        host_id: String,
        bot_id: String,
    },
    StreamFailed {
        host_id: String,
        bot_id: String,
        message: String,
    },
    Read {
        generation: u64,
        request: u64,
        result: Result<Box<RemoteBotSessionWire>, RemoteCallError>,
    },
    Older {
        generation: u64,
        request: u64,
        result: Result<RemoteBotSessionEntriesPage, RemoteCallError>,
    },
    PhotoUploaded {
        generation: u64,
        send_key: String,
        result: Result<Option<String>, RemoteCallError>,
    },
    SendResult {
        generation: u64,
        key: String,
        result: Result<(), RemoteCallError>,
    },
    ApprovalAnswer {
        generation: u64,
        wait_id: String,
        result: Result<(), RemoteCallError>,
    },
    QuestionAnswer {
        generation: u64,
        wait_id: String,
        result: Result<(), RemoteCallError>,
    },
    HandoffAnswer {
        generation: u64,
        wait_id: String,
        result: Result<(), RemoteCallError>,
    },
    HandoffOpen {
        generation: u64,
        wait_id: String,
        result: Result<bool, RemoteCallError>,
    },
    AccessAnswer {
        generation: u64,
        wait_id: String,
        result: Result<(), RemoteCallError>,
    },
    PlanAnswer {
        generation: u64,
        plan_id: String,
        decision: String,
        result: Result<(), RemoteCallError>,
    },
    WithdrawResult {
        generation: u64,
        submission_id: String,
        result: Result<String, RemoteCallError>,
    },
    ProposalAnswer {
        generation: u64,
        proposal_id: String,
        result: Result<(String, Option<String>), RemoteCallError>,
    },
    ConnectionRequest {
        generation: u64,
        result: Result<Option<String>, RemoteCallError>,
    },
    PauseResult {
        generation: u64,
        pause: bool,
        result: Result<(), RemoteCallError>,
    },
    StopResult {
        generation: u64,
        result: Result<(), RemoteCallError>,
    },
    TurnResult {
        generation: u64,
        result: Result<(), RemoteCallError>,
    },
    ImageResult {
        generation: u64,
        item_id: String,
        result: Result<(String, Vec<u8>), RemoteCallError>,
    },
    AvatarPhoto {
        host_id: String,
        bot_id: String,
        revision: String,
        result: Result<(String, Vec<u8>), RemoteCallError>,
    },
}

/// Transport state bridging [`RemoteBotChatViewState`] effects to [`crate::peers::DesktopPeersHost`].
pub(super) struct RemoteBotTransport {
    pub(super) inbox: Arc<std::sync::Mutex<Vec<RemoteBotIncoming>>>,
    pub(super) streams: Option<Arc<aiden_peer::PeerBotSessionStreams>>,
    pub(super) stream_tokens: Arc<std::sync::Mutex<HashMap<String, (u64, tokio_util::sync::CancellationToken)>>>,
    pub(super) next_generation: u64,
    pub(super) dirty: bool,
    #[cfg(test)]
    pub(super) recorded_effects: Vec<RemoteBotChatEffect>,
}

impl Default for RemoteBotTransport {
    fn default() -> Self {
        Self {
            inbox: Arc::new(std::sync::Mutex::new(Vec::new())),
            streams: None,
            stream_tokens: Arc::new(std::sync::Mutex::new(HashMap::new())),
            next_generation: 0,
            dirty: false,
            #[cfg(test)]
            recorded_effects: Vec::new(),
        }
    }
}

/// Storage key for the Bot side panel's preferred width (`BOT_PANEL_WIDTH_KEY` in `bot-panel-context.tsx`).
pub const BOT_PANEL_WIDTH_KEY: &str = "aiden-agent.bot-panel.width";
/// Element key of the Bot side panel's resize handle.
pub const BOT_PANEL_RESIZE_KEY: &str = "bot-panel-resize";

/// Persistent [`aiden_composer_core::draft_store::DraftStorage`] backed by `<userData>/rust-ui-state.json`.
#[derive(Debug, Clone)]
pub struct UiStateDraftStorage {
    user_data: PathBuf,
}

impl UiStateDraftStorage {
    pub fn new(user_data: PathBuf) -> Self {
        Self { user_data }
    }
}

impl aiden_composer_core::draft_store::DraftStorage for UiStateDraftStorage {
    fn get(&self, key: &str) -> Option<String> {
        crate::ui_state::load_from(&self.user_data).get(key).and_then(aiden_json::Value::as_str).map(str::to_owned)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), aiden_composer_core::draft_store::DraftStorageFull> {
        crate::ui_state::persist_to(&self.user_data, key, value);
        Ok(())
    }

    fn remove(&mut self, key: &str) {
        crate::ui_state::remove_from(&self.user_data, key);
    }
}

/// All desktop-side Bots UI state kept on [`App`].
pub struct BotsUiState {
    pub sidebar: BotSidebarState,
    /// What the list was last told, and what it asked for.
    pub(super) sidebar_link: super::sidebar::SidebarLink,
    /// Mirrors `location.state.aidenBotList`: true once the person asked for the Bot list and
    /// carried across Bots routes until leaving Bots.
    pub sidebar_bot_list_requested: bool,
    /// Timestamp when `/bots` was entered, for the 800 ms `SUMMARIES_GRACE_MS` fallback before
    /// auto-opening the leading Bot.
    pub bots_home_entered_at_ms: Option<i64>,
    /// Last laid-out bounding box (`[x, y, w, h]`) of the open Bot chat pane, used as the
    /// shrink animation's source rect when bubbling a Bot.
    pub last_chat_rect: std::cell::Cell<Option<[f32; 4]>>,
    /// Preferred and resizing state of the Bot side panel, persisted under [`BOT_PANEL_WIDTH_KEY`].
    pub panel_width: aiden_shell::workbench::WorkbenchWidth,
    /// Active drag on the Bot side panel's resize handle.
    pub panel_resize_drag: Option<aiden_shell::resize::ResizeDrag>,
    pub create: BotCreateUi,
    pub photo_ui: BotPhotoUi,
    pub create_menu_open: bool,
    pub create_dialog_open: bool,
    pub create_calls: usize,
    /// Lets a test refuse the next create. Not in release builds.
    #[cfg(any(test, debug_assertions))]
    pub fail_next_create_error: Option<String>,
    pub recorded_creates: Vec<RecordedBotCreate>,
    pub recorded_access_updates: Vec<RecordedBotAccessUpdate>,
    pub chat_pane: BotChatPaneState,
    pub chat_edits: BotChatPaneEdits,
    /// The live feeds the open chat has been drawn from.
    pub live_epochs: super::live::LiveEpochs,
    /// Text waiting for the clipboard, which only the event loop can reach.
    pub copy_next: Option<String>,
    /// The Bot whose composer dictation writes to; `None` while it writes to the main one.
    pub voice_bot: Option<String>,
    /// The Bot waiting for the file dialog, which only the event loop can open.
    pub pick_files_for: Option<String>,
    /// The Bot whose new photo the next poll asks for.
    pub pick_photo_for: Option<String>,
    /// The Files tab.
    pub files: super::files::BotFilesPanel,
    /// The instructions a Bot proposed, open for the person to change first.
    pub held_instructions: Option<HeldInstructionsEdit>,
    /// The shared image shown in full.
    pub image_preview: Option<(String, rune::Image)>,
    /// Which chat's saved details were read last, and when.
    pub chat_details_read: Option<(String, i64)>,
    pub active_bot_id: Option<String>,
    pub panel_open: bool,
    pub panel_tab: String,
    pub advanced: BotAdvancedState,
    pub advanced_edits: BotAdvancedEdits,
    pub quiet_hours_open: bool,
    pub quiet_hours_edits: BotInterruptionsEdits,
    /// The Bot's own model and its model for photos, as (provider, model) choices.
    pub model_choice: Option<(String, String)>,
    pub photo_model_choice: Option<(String, String)>,
    /// Whether the model picker is choosing the model for photos.
    pub picking_photo_model: bool,
    pub disable_tool_dialog_open: bool,
    pub advanced_saved_notice: bool,
    pub inbox_summaries: HashMap<String, BotInboxSummary>,
    pub seen_reply_at: HashMap<String, f64>,
    /// The live reads behind the Bot lists and heads.
    pub feeds: super::bubble_feed::BotFeeds,
    seen_record_started: bool,
    /// What each paired computer's Bots have shown here, as last saved; `None` until it is read.
    remote_seen_saved: Option<aiden_shared::bots::remote_bot_seen::RemoteBotSeen>,
    pub(super) heads_board_seen: u64,
    pub(super) heads_results_seen: u64,
    pub(super) heads_ticked_at: i64,
    pub last_viewed: HashMap<String, f64>,
    pub bubble_heads: BotBubbleHeadsState,
    pub resume_journal_path: PathBuf,
    pub cached_bots: Vec<BotDefinition>,
    // What the chat's header, pause banner, model picker and mode bar show.
    pub chat_header: BotChatHeaderState,
    pub chat_pause: BotChatPauseState,
    pub model_picker: BotModelPickerState,
    pub composer_mode_bar_open: bool,
    pub composer_mode_edit: TextEdit,
    pub composer_slash_selected: usize,
    pub composer_slash_dismissed: Option<String>,
    pub delete_confirm: Option<BotDeleteConfirm>,
    // Real Bot side-panel tab states (Browser, Computer, Routines, Event routines, Watches, Wake-ups,
    // Routine models, Memory, Learning, Open Work, Health, Peers)
    pub browser_tab: BotBrowserTabState,
    pub computer_section: BotComputerSectionState,
    pub computer_tab: BotComputerTabState,
    pub computer_tab_grants_seen: usize,
    pub routines: Vec<BotScheduledRoutine>,
    pub routines_load_error: bool,
    pub routine_editor: Option<RoutineEditorDraft>,
    pub routine_editor_edits: RoutineEditorEdits,
    pub event_routines: Vec<BotEventRoutineView>,
    pub event_routine_draft: Option<EventRoutineDraft>,
    pub event_routine_edits: EventRoutineEditorEdits,
    pub event_routine_shown_link: Option<Option<String>>,
    pub connector_watches: BotConnectorWatchesState,
    pub connector_watch_edits: ConnectorWatchEdits,
    pub pending_connector_watch: Option<PendingConnectorWatchOp>,
    pub routine_model_dialog: Option<BotRoutineModelDialogState>,
    pub routine_model_routine_id: Option<String>,
    pub routine_model_pending: Vec<RoutineModelAttempt>,
    pub wake_ups: Vec<BotWakeUpRoutine>,
    pub cancelled_wake_ups: HashSet<String>,
    pub self_wake_ups_enabled: bool,
    pub memory_page: BotMemoryPageState,
    pub memory_edits: MemoryPageEdits,
    pub learning_overview: BotLearningOverview,
    pub open_work_page: BotOpenWorkPageState,
    pub open_work_edits: OpenWorkEdits,
    pub open_work_pending: Vec<PendingOpenWorkEntry>,
    pub spending: super::spending::BotSpendingState,
    pub health_report: Option<BotHealthReport>,
    pub health_status: Option<BotHealthStatus>,
    pub health_checking: bool,
    pub peers_manager: BotPeerManagerState,
    pub peers_pending: Vec<BotPeerAttempt>,
    pub peer_description: TextEdit,
    /// The change being saved describes this Bot, so its draft is settled by the answer.
    pub peer_describes: bool,
    pub peer_exchanges: Vec<BotPeerExchangeRow>,
    pub peer_exchange: Option<BotPeerExchangeView>,
    /// The "Start chats in workspaces" dialog, while it is open.
    pub chat_places: Option<BotChatPlacesDialogState>,
    /// The open Bot's saved list, so the dialog opens with it.
    pub chat_places_view: Option<BotChatPlacesView>,
    /// When the dialog last asked for the chats the Bot started.
    pub started_chats_read_at: i64,
    /// The channel an open editor is saving through. The editor closes when the save succeeds.
    pub saving: Option<&'static str>,
    /// The paired computer's Bot chat currently open on `/host/<hostId>/bots/<botId>/chat`.
    pub remote_bot: Option<ActiveRemoteBot>,
    /// Pending file picker target `(host_id, bot_id)` for a paired computer's Bot chat.
    pub pick_remote_files_for: Option<(String, String)>,
    /// Persistent composer draft store keyed by `"remote-bot:{host_id}:{bot_id}"` so drafts
    /// survive navigation, remounts, and app restarts (`composer-draft-store`).
    pub remote_drafts: aiden_composer_core::draft_store::DraftStore<UiStateDraftStorage>,
    /// Staged attachments per `"remote-bot:{host_id}:{bot_id}"` key, kept in session memory
    /// alongside persistent text drafts (matching `composer-draft-store.ts`).
    pub remote_staged_attachments: HashMap<String, Vec<RemoteBotAttachment>>,
    /// Decoded pixel surfaces for fetched paired Bot photos keyed by `"{host_id}/{bot_id}"`.
    pub remote_photo_pixels: HashMap<String, (String, rune::Pixels)>,
    /// In-flight `botAvatar` peer fetch keys `(host_id, bot_id, revision)` to avoid duplicate reads.
    pub remote_photo_inflight: HashSet<(String, String, String)>,
    pub(super) remote_bot_fallback_edits: BotChatPaneEdits,
    pub(super) remote_bot_transport: RemoteBotTransport,
}

const SET_CHAT_PLACES: &str = "bots:setChatPlaces";
const STOP_STARTED_CHAT: &str = "bots:stopStartedChat";

fn default_advanced_state() -> BotAdvancedState {
    BotAdvancedState {
        platform: std::env::consts::OS.to_owned(),
        saved_name: String::new(),
        saved_description: None,
        saved_model_id: String::new(),
        saved_model_label: "Default model".to_owned(),
        saved_model_supports_images: true,
        saved_thinking_level: BotRoutineThinkingLevel::Medium,
        supported_thinking_levels: None,
        interruptions: BotInterruptions::default(),
        remembered_daily_limit: 0,
        global_bot_messaging_enabled: false,
        accepts_bot_messages: false,
        messages_other_bots: false,
        chat_places_summary: bot_chat_places_summary(None),
        avatar: BotAvatarSpec::default(),
        renaming: false,
        rename_input: String::new(),
        draft: UnsavedBotSettingsDraft::default(),
        saving: false,
        error: None,
    }
}

fn default_browser_tab() -> BotBrowserTabState {
    BotBrowserTabState {
        bot_name: String::new(),
        workspace_id: String::new(),
        panel_open: false,
        saved_tab: BotPanelTab::Activity,
        active_tab: BotPanelTab::Activity,
        browser_revealed: true,
        tabs: Vec::new(),
        active_browser_tab_id: None,
        history: Vec::new(),
        menu_open: false,
        menu_generation: 0,
        dismissed_menu_count: 0,
        seen_held_tabs: HashSet::new(),
        focus_moved_to_panel: false,
    }
}

fn default_chat_header() -> BotChatHeaderState {
    BotChatHeaderState {
        bot_id: String::new(),
        bot_name: String::new(),
        pinned: false,
        paused: false,
        bubbles: BotHeaderBubbleState {
            host: HeaderBubbleHost::Window,
            bubbled_bot_ids: Vec::new(),
            recent_bot_ids: Vec::new(),
        },
        menu_open: false,
        active_index: 0,
        focus_returned_to_trigger: false,
    }
}

fn default_chat_pause() -> BotChatPauseState {
    BotChatPauseState {
        bot_name: String::new(),
        session_state: BotSessionState::Idle,
        unpausing: false,
        resuming: false,
        running_routines: HashSet::new(),
        started_routines: HashSet::new(),
    }
}

fn default_connector_watches() -> BotConnectorWatchesState {
    BotConnectorWatchesState {
        supported: true,
        unavailable_reason: None,
        templates: Vec::new(),
        watches: Vec::new(),
        discovered: Vec::new(),
        draft: None,
        preview: Vec::new(),
        preview_meta: None,
        confirm_remove_id: None,
        error: None,
        notice: None,
        now_ms: None,
    }
}

fn default_memory_page() -> BotMemoryPageState {
    BotMemoryPageState {
        bot_id: String::new(),
        bot_name: String::new(),
        view: BotMemoryView { readable: true, ..BotMemoryView::default() },
        pending_delete: None,
        edit_dialog: None,
        confirm_forget_all: false,
    }
}

fn default_open_work_page() -> BotOpenWorkPageState {
    BotOpenWorkPageState {
        snapshot: BotOpenWorkSnapshot::default(),
        show_history: false,
        editor: None,
        evidence: None,
        error: None,
        notice: None,
    }
}

fn default_peers_manager() -> BotPeerManagerState {
    BotPeerManagerState {
        bot_id: String::new(),
        bot_name: String::new(),
        settings: None,
        catalog: None,
        baseline: None,
        conflict: None,
        draft: None,
        candidate: String::new(),
        confirmation: None,
        busy: false,
        error: None,
        message: None,
    }
}

impl BotsUiState {
    pub fn new(profile_dir: PathBuf, clock: std::sync::Arc<dyn aiden_core::Clock>) -> Self {
        let sidebar_link = super::sidebar::SidebarLink::default();
        let mut sidebar = BotSidebarState::new(
            Box::new(sidebar_link.clone()),
            Rc::new(DesktopSidebarPrefsStorage::new(&profile_dir)),
            Rc::new(move || clock.now_ms()),
        );
        sidebar.prefs_snapshot = sidebar.prefs.snapshot();
        let saved_ui = crate::ui_state::load_from(&profile_dir);
        let saved_panel_width = saved_ui.get(BOT_PANEL_WIDTH_KEY).and_then(aiden_json::Value::as_str);
        let panel_width = aiden_shell::workbench::WorkbenchWidth::restore(
            saved_panel_width,
            aiden_shell_core::environment_layout::BOT_PANEL_WIDTH_BOUNDS,
        );
        Self {
            sidebar,
            sidebar_link,
            sidebar_bot_list_requested: false,
            bots_home_entered_at_ms: None,
            last_chat_rect: std::cell::Cell::new(None),
            panel_width,
            panel_resize_drag: None,
            create: BotCreateUi::default(),
            photo_ui: BotPhotoUi::default(),
            create_menu_open: false,
            create_dialog_open: false,
            create_calls: 0,
            #[cfg(any(test, debug_assertions))]
            fail_next_create_error: None,
            recorded_creates: Vec::new(),
            recorded_access_updates: Vec::new(),
            chat_pane: BotChatPaneState::default(),
            chat_edits: BotChatPaneEdits::default(),
            voice_bot: None,
            pick_files_for: None,
            pick_photo_for: None,
            files: super::files::BotFilesPanel::default(),
            held_instructions: None,
            image_preview: None,
            chat_details_read: None,
            live_epochs: Default::default(),
            copy_next: None,
            active_bot_id: None,
            panel_open: false,
            panel_tab: "settings".to_owned(),
            advanced: default_advanced_state(),
            advanced_edits: BotAdvancedEdits::default(),
            quiet_hours_open: false,
            quiet_hours_edits: BotInterruptionsEdits::default(),
            model_choice: None,
            photo_model_choice: None,
            picking_photo_model: false,
            disable_tool_dialog_open: false,
            advanced_saved_notice: false,
            inbox_summaries: HashMap::new(),
            seen_reply_at: HashMap::new(),
            feeds: super::bubble_feed::BotFeeds::default(),
            seen_record_started: false,
            remote_seen_saved: None,
            heads_board_seen: 0,
            heads_results_seen: 0,
            heads_ticked_at: 0,
            last_viewed: HashMap::new(),
            bubble_heads: BotBubbleHeadsState::new(
                Vec::new(),
                None,
                BubbleArea { width: 1280.0, height: 800.0 },
                BubblesHost::Window,
            ),
            resume_journal_path: profile_dir.join("bot-resume-journal.json"),
            cached_bots: Vec::new(),
            chat_header: default_chat_header(),
            chat_pause: default_chat_pause(),
            model_picker: BotModelPickerState::new(),
            composer_mode_bar_open: false,
            composer_mode_edit: TextEdit::new(""),
            composer_slash_selected: 0,
            composer_slash_dismissed: None,
            delete_confirm: None,
            browser_tab: default_browser_tab(),
            computer_section: BotComputerSectionState {
                bot_id: String::new(),
                bot_name: String::new(),
                supported: cfg!(target_os = "macos"),
                status: None,
                status_error: false,
                acting: false,
                confirm: None,
            },
            computer_tab: BotComputerTabState::new(
                String::new(),
                String::new(),
                cfg!(target_os = "macos"),
                false,
                BotPanelTab::Activity,
            ),
            computer_tab_grants_seen: 0,
            routines: Vec::new(),
            routines_load_error: false,
            routine_editor: None,
            routine_editor_edits: RoutineEditorEdits::default(),
            event_routines: Vec::new(),
            event_routine_draft: None,
            event_routine_edits: EventRoutineEditorEdits::default(),
            event_routine_shown_link: None,
            connector_watches: default_connector_watches(),
            connector_watch_edits: ConnectorWatchEdits::default(),
            pending_connector_watch: None,
            routine_model_dialog: None,
            routine_model_routine_id: None,
            routine_model_pending: Vec::new(),
            wake_ups: Vec::new(),
            cancelled_wake_ups: HashSet::new(),
            self_wake_ups_enabled: false,
            memory_page: default_memory_page(),
            memory_edits: MemoryPageEdits::default(),
            learning_overview: BotLearningOverview { lessons: Vec::new(), follow_ups: Vec::new(), changes: Vec::new() },
            open_work_page: default_open_work_page(),
            open_work_edits: OpenWorkEdits::default(),
            open_work_pending: Vec::new(),
            spending: super::spending::BotSpendingState::default(),
            health_report: None,
            health_status: None,
            health_checking: false,
            peers_manager: default_peers_manager(),
            peers_pending: Vec::new(),
            peer_description: TextEdit::new(""),
            peer_describes: false,
            peer_exchanges: Vec::new(),
            peer_exchange: None,
            chat_places: None,
            chat_places_view: None,
            started_chats_read_at: 0,
            saving: None,
            remote_bot: None,
            pick_remote_files_for: None,
            remote_drafts: aiden_composer_core::draft_store::DraftStore::new(UiStateDraftStorage::new(profile_dir)),
            remote_staged_attachments: HashMap::new(),
            remote_photo_pixels: HashMap::new(),
            remote_photo_inflight: HashSet::new(),
            remote_bot_fallback_edits: BotChatPaneEdits::default(),
            remote_bot_transport: RemoteBotTransport::default(),
        }
    }

    pub fn sync_bubbles(&mut self, state: &BotBubbleState) {
        super::bubbles::sync_heads_state(&mut self.bubble_heads, state);
    }

    /// Closes every editor: another Bot's draft is never saved to this one.
    fn close_editors(&mut self) {
        self.saving = None;
        self.routine_editor = None;
        self.routine_editor_edits.sync(None);
        self.event_routine_draft = None;
        self.event_routine_edits.sync(None);
        self.event_routine_shown_link = None;
        self.connector_watches.draft = None;
        self.connector_watch_edits.sync(None);
        self.pending_connector_watch = None;
        self.open_work_pending.clear();
        self.peers_pending.clear();
        self.routine_model_pending.clear();
        self.open_work_page.editor = None;
        self.open_work_edits.sync(None);
        self.memory_page.edit_dialog = None;
        self.memory_edits.sync(None);
        self.routine_model_dialog = None;
        self.routine_model_routine_id = None;
        self.advanced.renaming = false;
        self.quiet_hours_open = false;
        self.peers_manager = default_peers_manager();
        self.peer_description = TextEdit::new("");
        self.peer_exchanges.clear();
        self.peer_exchange = None;
        self.chat_places = None;
        self.picking_photo_model = false;
        self.model_picker.set_open(false);
    }

    /// Record a Bot's latest reply as seen without recording a visit (`last_viewed`).
    pub fn mark_bot_reply_seen(&mut self, bot_id: &str) {
        let reply_at = self.inbox_summaries.get(bot_id).and_then(|s| s.last_reply_at).unwrap_or(1.0);
        self.seen_reply_at.insert(bot_id.to_owned(), reply_at);
        if self.sidebar.prefs.mark_reply_seen(bot_id, Some(reply_at as i64)) {
            self.sidebar.prefs_snapshot = self.sidebar.prefs.snapshot();
        }
    }

    /// A head's chat showed this Bot's replies up to `reply_at`.
    pub fn mark_bot_viewed(&mut self, bot_id: &str, reply_at: Option<i64>) {
        if let Some(at) = reply_at {
            let seen = self.seen_reply_at.entry(bot_id.to_owned()).or_default();
            *seen = seen.max(at as f64);
        }
        if self.sidebar.prefs.mark_viewed(bot_id, reply_at) {
            self.sidebar.prefs_snapshot = self.sidebar.prefs.snapshot();
        }
    }

    /// The newest reply of this Bot the person has seen, also from before a restart.
    pub fn seen_up_to(&self, bot_id: &str) -> Option<i64> {
        let saved = self.sidebar.prefs_snapshot.seen_reply_at.get(bot_id).copied();
        saved.max(self.seen_reply_at.get(bot_id).map(|at| *at as i64))
    }

    /// Starts the record of seen replies with the first Bot.
    pub fn start_seen_record(&mut self) {
        if !std::mem::replace(&mut self.seen_record_started, true) {
            self.sidebar.prefs.persist_if_missing();
            self.sidebar.prefs_snapshot = self.sidebar.prefs.snapshot();
        }
    }

    /// Select a Bot for the active chat pane and sync its basic metadata.
    pub fn open_bot(&mut self, bot: Option<&BotDefinition>, bot_id: &str) {
        self.active_bot_id = Some(bot_id.to_owned());
        if !self.chat_pane.bot_id.is_empty() && self.chat_pane.bot_id != bot_id {
            // Another Bot's conversation, draft and cards never show under this one's name.
            self.chat_pane = BotChatPaneState::default();
            self.chat_edits = BotChatPaneEdits::default();
            self.live_epochs.clear();
            self.held_instructions = None;
            self.image_preview = None;
            self.peer_exchange = None;
            self.close_editors();
            self.advanced.draft = UnsavedBotSettingsDraft::default();
            self.advanced.remembered_daily_limit = 0;
            self.advanced.error = None;
            self.advanced_saved_notice = false;
            self.chat_places_view = None;
            self.advanced.chat_places_summary = bot_chat_places_summary(None);
        }
        self.chat_pane.bot_id = bot_id.to_owned();
        self.chat_header.bot_id = bot_id.to_owned();
        self.browser_tab.workspace_id = format!("bot:{bot_id}");
        self.computer_section.bot_id = bot_id.to_owned();
        self.computer_tab.bot_id = bot_id.to_owned();
        self.memory_page.bot_id = bot_id.to_owned();
        self.memory_page.view.bot_id = bot_id.to_owned();
        self.open_work_page.snapshot.bot_id = bot_id.to_owned();
        self.peers_manager.bot_id = bot_id.to_owned();
        self.chat_header.pinned = self.sidebar.is_pinned(bot_id);
        let seen_at = self.seen_up_to(bot_id);
        self.mark_bot_viewed(bot_id, seen_at);
        self.computer_tab_grants_seen = self.computer_tab.viewer_grants_requested.len();
        if let Some(bot) = bot {
            self.chat_pane.bot_found = true;
            self.chat_pane.bot_name = bot.name.clone();
            self.chat_header.bot_name = bot.name.clone();
            self.chat_pause.bot_name = bot.name.clone();
            self.browser_tab.bot_name = bot.name.clone();
            self.computer_section.bot_name = bot.name.clone();
            self.computer_tab.bot_name = bot.name.clone();
            self.memory_page.bot_name = bot.name.clone();
            self.peers_manager.bot_name = bot.name.clone();
            self.advanced.saved_name = bot.name.clone();
            self.advanced.saved_description = bot.description.clone();
        } else {
            self.chat_pane.bot_found = false;
            self.chat_pane.bot_name = String::new();
            self.chat_header.bot_name = String::new();
            self.chat_pause.bot_name = String::new();
        }
        if self.chat_pane.journal.store.is_none() {
            let journal = super::chat_sync::resume_journal_at(&self.resume_journal_path);
            self.chat_pane.attach_resume_journal_store(journal);
        }
    }
}

impl BotModelPickerHost for App {
    fn picker_state(&self) -> &BotModelPickerState {
        &self.bots_ui.model_picker
    }

    fn picker_state_mut(&mut self) -> &mut BotModelPickerState {
        &mut self.bots_ui.model_picker
    }

    fn picker_select(&mut self, provider_id: &str, model_id: &str) {
        self.bots_ui.model_picker.set_open(false);
        let choice = Some((provider_id.to_owned(), model_id.to_owned()));
        let photos = std::mem::take(&mut self.bots_ui.picking_photo_model);
        // Tools waiting on Save stay waiting: choosing a model saves only the model.
        let saved =
            if photos { save_bot_access(self, None, choice, &[]) } else { save_bot_access(self, choice, None, &[]) };
        match saved {
            Ok(()) => load_bot_settings(self),
            Err(error) => self.toast_error_now(&error, None),
        }
        self.sync();
    }
}

/// Render `/bots`, `/bots/new`, `/bots/<id>`, or `/host/<hostId>/bots/<botId>/chat` inside the
/// desktop's chat shell.
pub fn route_view(s: &App, cx: &Cx<App>, pathname: &str) -> El {
    route_view_with_inset(s, cx, pathname, None)
}

pub(crate) fn route_view_with_inset(s: &App, cx: &Cx<App>, pathname: &str, collapsed_header_inset: Option<f32>) -> El {
    let Some(route) = parse_bots_route(pathname) else {
        return col().key("bots-route-empty");
    };
    let dark = cx.system_dark();
    let look = host_look(s, dark);
    match route {
        DesktopBotsRoute::Home => bots_home_index_view(s, &look),
        DesktopBotsRoute::Create => bots_create_page(s, &look, s.viewport()),
        DesktopBotsRoute::Bot { .. } => {
            if let Some(rect) = cx.layout("bot-chat-pane").or_else(|| cx.layout("bot-chat-split")) {
                s.bots_ui.last_chat_rect.set(Some(rect));
            }
            bot_chat_pane_route_view(s, collapsed_header_inset)
        }
        DesktopBotsRoute::RemoteBot { host_id, bot_id } => remote_bot_chat_route_view(s, &host_id, &bot_id),
    }
}

/// `/bots` index content (`BotsIndex` in `renderer/main/bots-view.tsx`): while Bots exist it
/// shows a brief opening skeleton until `maybe_auto_open_latest_bot` replaces the route with the
/// last-viewed or newest-active Bot; with no Bots it offers New bot and Templates.
fn bots_home_index_view(s: &App, look: &aiden_feature_bots::Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let creating = s.bots_ui.create_dialog_open || s.bots_ui.create.create_open || s.bots_ui.create.templates_open;
    let has_bots = s.bots_ui.sidebar.bots_data.as_ref().is_some_and(|bots| !bots.is_empty());
    let mut body = col()
        .key("bots-index-page")
        .w_full()
        .h_full()
        .min_h(0.0)
        .padding(24.0)
        .items_center()
        .justify_center()
        .gap(12.0);
    if has_bots && !creating {
        return body.child(
            el().key("bots-opening-skeleton")
                .role("status")
                .label("Opening your Bot")
                .child(text("Opening your Bot…").font(t.small).color(p.text2)),
        );
    }
    if let Some(raw) = s.bots_ui.sidebar.list_error.as_deref() {
        let err = aiden_shared::bots::secret_service_errors::bots_load_error(Some(raw));
        let mut alert = row()
            .key("bots-load-error")
            .role("alert")
            .items_center()
            .gap(12.0)
            .padding(12.0)
            .radius(aiden_theme::generated::RADII.card)
            .fill(p.status(aiden_ui::pal::Tone::Red).surface)
            .child(
                col()
                    .gap(2.0)
                    .child(
                        text("Your Bots couldn’t be loaded")
                            .font(t.small_strong)
                            .color(p.status(aiden_ui::pal::Tone::Red).ink),
                    )
                    .child(text(err.detail).font(t.small).color(p.text2)),
            );
        if err.retry {
            alert = alert.child(
                Button::new("bots-retry-load", "Try again")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(|app: &mut App, _| {
                        app.bots_ui.sidebar.load_bots();
                        app.sync();
                    })
                    .build(p, t),
            );
        }
        return body.child(alert);
    }
    if s.bots_ui.sidebar.bots_data.is_none() {
        return body.child(
            el().key("bots-loading-skeleton")
                .role("status")
                .label("Loading Bots")
                .child(text("Loading Bots…").font(t.small).color(p.text2)),
        );
    }
    body = body
        .child(text("No Bots yet").font(t.strong).color(p.text))
        .child(
            text("A Bot is a helper with its own chat, memory and routines. Name one and tell it what you need, or start from a template.")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::new("bots-empty-new", "New bot")
                        .variant(Variant::Accent)
                        .on_press(|app: &mut App, tx: &mut Tx| {
                            aiden_feature_bots::bot_create_flow::open_create_dialog(app, tx);
                            app.bots_ui.create_dialog_open = true;
                            app.sync();
                        })
                        .build(p, t),
                )
                .child(
                    Button::new("bots-empty-templates", "Templates")
                        .variant(Variant::Filled)
                        .on_press(|app: &mut App, _| {
                            aiden_feature_bots::bot_create_flow::open_templates_dialog(app);
                            app.sync();
                        })
                        .build(p, t),
                ),
        );
    body
}

fn bot_chat_pane_route_view(s: &App, collapsed_header_inset: Option<f32>) -> El {
    let (p, t, _) = kit(s);
    let hooks = BotChatPaneViewHooks::<App>::default();
    let slash_options = bot_slash_options(&s.bots_ui.chat_pane.draft);
    let slash_open = !slash_options.is_empty()
        && s.bots_ui.composer_slash_dismissed.as_deref() != Some(s.bots_ui.chat_pane.draft.as_str());
    let slash_selected = s.bots_ui.composer_slash_selected.min(slash_options.len().saturating_sub(1));
    let slash_palette = slash_open.then(|| {
        let mut palette = col()
            .key("bot-composer-slash-palette")
            .role("listbox")
            .label("Bot commands")
            .gap(2.0)
            .radius(aiden_theme::generated::RADII.control)
            .fill(p.control)
            .padding(4.0);
        for (index, command) in slash_options.iter().enumerate() {
            let selected = index == slash_selected;
            let action = command.action;
            let name = command.name;
            let label = command.label;
            let hint = command.hint;
            palette = palette.child(
                el().key(format!("bot-slash-opt-{name}"))
                    .role("option")
                    .label(format!("{} — {}", label, hint))
                    .focusable(true)
                    .focus_selected(selected)
                    .px(8.0)
                    .py(4.0)
                    .fill(if selected { p.list_hover } else { aiden_ui::pal::CLEAR })
                    .on_press(move |app: &mut App| apply_bot_slash_command(app, action))
                    .child(
                        row()
                            .gap(8.0)
                            .items_center()
                            .child(text(format!("/{name}")).font(t.small_strong).color(p.text))
                            .child(text(label.to_owned()).font(t.small).color(p.text))
                            .child(text(hint.to_owned()).font(t.small).color(p.text2)),
                    ),
            );
        }
        palette
    });
    let composer_extras = BotComposerExtras::<App> {
        palette: slash_palette,
        on_key_preview: Some(Rc::new(|app: &mut App, ev: &KeyEvent, _tx: &mut Tx| {
            let draft = app.bots_ui.chat_pane.draft.clone();
            let options = bot_slash_options(&draft);
            if options.is_empty() || app.bots_ui.composer_slash_dismissed.as_deref() == Some(draft.as_str()) {
                return false;
            }
            let len = options.len();
            let current = app.bots_ui.composer_slash_selected.min(len - 1);
            match ev.key {
                Key::Up | Key::Left => {
                    app.bots_ui.composer_slash_selected = (current + len - 1) % len;
                    app.sync();
                    true
                }
                Key::Down | Key::Right => {
                    app.bots_ui.composer_slash_selected = (current + 1) % len;
                    app.sync();
                    true
                }
                Key::Enter | Key::Tab => {
                    if let Some(command) = options.get(current) {
                        apply_bot_slash_command(app, command.action);
                    }
                    true
                }
                Key::Escape => {
                    app.bots_ui.composer_slash_dismissed = Some(draft);
                    app.sync();
                    true
                }
                _ => false,
            }
        })),
    };
    let pane = bot_chat_pane_view_with_hooks_and_composer::<App>(
        &s.bots_ui.chat_pane,
        &s.bots_ui.chat_edits,
        |app: &mut App| &mut app.bots_ui.chat_edits,
        Rc::new(|app: &mut App, action: BotChatPaneAction| {
            handle_bot_pane_action(app, action);
        }),
        Rc::new(|app: &mut App, text: BotPaneText| {
            handle_bot_pane_text(app, text);
        }),
        &hooks,
        Some(composer_extras),
        &p,
        &t,
    );

    let mut main_col = col().key("bot-chat-main-col").grow(1.0).min_w(0.0).min_h(0.0).fill(p.window_base);
    if s.bots_ui.chat_pane.bot_found && !s.bots_ui.chat_pane.bot_name.is_empty() {
        let header_state = &s.bots_ui.chat_header;
        let name_pill = bot_chat_name_pill(
            &s.bots_ui.chat_pane.bot_name,
            |app: &mut App, _| {
                open_bot_settings_panel(app);
            },
            &p,
            &t,
        );
        let actions = bot_chat_actions::<App>(
            header_state,
            Rc::new(|app: &mut App, open: bool| {
                app.bots_ui.chat_header.menu_open = open;
                app.sync();
            }),
            Rc::new(|app: &mut App, key: rune::Key, _tx: &mut rune::Tx| {
                if matches!(key, rune::Key::Escape) {
                    app.bots_ui.chat_header.menu_open = false;
                    app.bots_ui.chat_header.focus_returned_to_trigger = true;
                    app.sync();
                }
            }),
            Rc::new(|app: &mut App, action: BotHeaderAction| {
                handle_bot_header_action(app, action);
            }),
            &p,
            &t,
        );
        let header_row = row()
            .key("bot-chat-top-header")
            .items_center()
            .pl(collapsed_header_inset.map_or(12.0, |inset| inset + 12.0))
            .pr(12.0)
            .py(6.0)
            .gap(8.0)
            .child(name_pill)
            .child(actions);
        main_col = main_col.child(header_row);
    }

    // Pause banner (`aiden_feature_bots_pages::chat_pause`).
    if s.bots_ui.chat_pause.session_state.is_paused() {
        main_col = main_col.child(bot_chat_pause_slot::<App>(
            &s.bots_ui.chat_pause,
            Rc::new(|app: &mut App, action: BotChatPauseAction| {
                handle_bot_pause_action(app, action);
            }),
            &p,
            &t,
        ));
    }
    main_col = main_col.child(pane);

    // The Bot composer's mode bar, which offers no local-only slash commands.
    if s.bots_ui.composer_mode_bar_open {
        main_col = main_col.child(bot_mode_composer_bar::<App>(
            BOT_CHAT_COMPOSER_SURFACES,
            &s.bots_ui.composer_mode_edit,
            &s.bots_ui.chat_pane.draft,
            |app: &mut App| &mut app.bots_ui.composer_mode_edit,
            Rc::new(|app: &mut App, draft: String| {
                app.bots_ui.chat_pane.draft = draft;
                app.sync();
            }),
            "Ask",
            &p,
            &t,
        ));
    }

    let mut container = row().key("bot-chat-split").w_full().h_full().min_w(0.0).min_h(0.0).child(main_col);
    if s.bots_ui.panel_open {
        let layout = bot_panel_layout(s);
        let mut panel = bot_side_panel_view(s, layout, &p, &t);
        if !layout.inline {
            // Too narrow to sit beside the chat: the panel floats over its right side.
            panel = panel.pin(None, Some(0.0), Some(0.0), Some(0.0)).paint_order(60);
        }
        container = container.child(panel);
    }
    container
}

/// Where the Bot panel goes: beside the chat while the chat keeps a usable column, else over it.
fn bot_panel_layout(s: &App) -> crate::environment_ui::PanelLayout {
    // Below the split view's breakpoint the sidebar is a sheet over the page and takes no room.
    let container = if s.shell.split.state().compact() { s.viewport().0 } else { s.environment_container_width() };
    let bounds = aiden_shell_core::environment_layout::BOT_PANEL_WIDTH_BOUNDS;
    crate::environment_ui::resolve_panel_layout_within(
        s.bots_ui.panel_width.preferred as f32,
        container,
        bounds.min as f32,
        bounds.max as f32,
    )
}

/// Applies a resize event from the Bot panel's divider and persists committed widths under
/// [`BOT_PANEL_WIDTH_KEY`] (separate from the workspace Environment panel).
pub(crate) fn apply_bot_panel_resize(app: &mut App, event: aiden_shell::resize::ResizeEvent) {
    let bounds = aiden_shell_core::environment_layout::BOT_PANEL_WIDTH_BOUNDS;
    let clamp = |w: f32| f64::from(w).clamp(bounds.min, bounds.max);
    let change = match event {
        aiden_shell::resize::ResizeEvent::Resizing(on) => aiden_shell::workbench::WorkbenchResize::Resizing(on),
        aiden_shell::resize::ResizeEvent::Resize(w) => aiden_shell::workbench::WorkbenchResize::Live(clamp(w)),
        aiden_shell::resize::ResizeEvent::Commit(w) => aiden_shell::workbench::WorkbenchResize::Commit(clamp(w)),
        aiden_shell::resize::ResizeEvent::ToggleCollapse => return,
    };
    if let Some(saved) = app.bots_ui.panel_width.apply(change) {
        crate::ui_state::persist(app, BOT_PANEL_WIDTH_KEY, &saved);
    }
}

fn handle_bot_header_action(app: &mut App, action: BotHeaderAction) {
    app.bots_ui.chat_header.menu_open = false;
    match action {
        BotHeaderAction::OpenProfile => open_bot_settings_panel(app),
        // The live view shows the Bot paused, or working again, once it is.
        BotHeaderAction::Pause => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.pause_bot_async(&bot_id);
            }
        }
        BotHeaderAction::Unpause => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.unpause_bot_async(&bot_id);
            }
        }
        BotHeaderAction::Bubble | BotHeaderAction::BubbleButtonClick => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                super::bubbles::bubble_bot_with_shrink(app, &bot_id, None);
            }
        }
        BotHeaderAction::OpenBubble => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.bubbles.service.open(Some(&bot_id), None);
                app.bots_ui.sync_bubbles(&app.services.bots.bubbles.current_state());
            }
        }
        BotHeaderAction::BringBack => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.bubbles.service.close(&bot_id);
                app.bots_ui.sync_bubbles(&app.services.bots.bubbles.current_state());
            }
        }
        BotHeaderAction::Pin => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.bots_ui.sidebar.perform_row_action(&bot_id, BotMenuAction::Pin);
                app.bots_ui.chat_header.pinned = app.bots_ui.sidebar.is_pinned(&bot_id);
            }
        }
        BotHeaderAction::Delete => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                let bot_name = if app.bots_ui.chat_pane.bot_name.is_empty() {
                    app.bots_ui.chat_header.bot_name.clone()
                } else {
                    app.bots_ui.chat_pane.bot_name.clone()
                };
                app.bots_ui.delete_confirm = Some(BotDeleteConfirm { bot_id, bot_name, busy: false });
            }
        }
    }
    app.sync();
}

fn handle_bot_pause_action(app: &mut App, action: BotChatPauseAction) {
    match action {
        BotChatPauseAction::Unpause | BotChatPauseAction::ResumeInterrupted => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.unpause_bot_async(&bot_id);
            }
        }
        BotChatPauseAction::RunSkippedRoutine { routine_id } => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone()
                && app.bots_ui.chat_pause.running_routines.insert(routine_id.clone())
            {
                app.services.bots.run_skipped_async(&bot_id, routine_id);
            }
        }
        BotChatPauseAction::DismissInterrupted => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                let request_id = app
                    .bots_ui
                    .chat_pane
                    .dismiss_clicked()
                    .ok()
                    .and_then(|effect| match effect {
                        BotChatEffect::Dismiss { request_id, .. } => Some(request_id),
                        _ => None,
                    })
                    .unwrap_or_else(|| {
                        let submission =
                            app.bots_ui.chat_pause.session_state.interrupted_submission_id().unwrap_or("paused");
                        format!("pause-dismiss:{submission}")
                    });
                app.services.bots.dismiss_bot_async(&bot_id, request_id);
            }
        }
    }
    app.sync();
}

fn bot_side_panel_view(
    s: &App,
    layout: crate::environment_ui::PanelLayout,
    p: &aiden_ui::Pal,
    t: &aiden_ui::Type,
) -> El {
    let tabs = [
        ("settings", "Settings"),
        ("files", "Files"),
        ("browser", "Browser"),
        ("computer", "Computer"),
        ("routines", "Routines"),
        ("watches", "Watches"),
        ("memory", "Memory"),
        ("learning", "Learning"),
        ("open_work", "Open work"),
        ("peers", "Peers"),
    ];
    let mut tablist = row().key("bot-panel-tablist").role("tablist").flex_wrap().gap(4.0).px(10.0).py(6.0);
    for (id, label) in tabs {
        let selected = s.bots_ui.panel_tab == id;
        let tab_id = id.to_owned();
        tablist = tablist.child(
            el().key(format!("bot-panel-tab-{id}"))
                .role("tab")
                .label(label)
                .focusable(true)
                .focus_selected(selected)
                .px(8.0)
                .py(4.0)
                .on_press(move |app: &mut App| {
                    open_bot_panel(app, &tab_id);
                    app.sync();
                })
                .child(text(label).font(t.small).color(if selected { p.text } else { p.text2 })),
        );
    }

    let mut body = col()
        .key("bot-panel-body")
        .grow(1.0)
        .min_h(0.0)
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .scroll(ScrollSpec { stick_bottom: false });

    match s.bots_ui.panel_tab.as_str() {
        "files" => body = body.child(super::files::view(s, p, t)),
        "settings" => {
            let look = aiden_feature_bots::Look { p: *p, t: *t, m: kit(s).2 };
            // The Bot's live browser and computer, when it has them.
            if let Some(bot_id) = &s.bots_ui.active_bot_id {
                body = body
                    .child(bot_browser_activity_card_for::<App>(
                        bot_id,
                        &s.bots_ui.browser_tab,
                        Rc::new(|app: &mut App| {
                            open_bot_panel(app, "browser");
                            app.sync();
                        }),
                        p,
                        t,
                    ))
                    .child(bot_computer_activity_card::<App>(
                        &s.bots_ui.computer_tab,
                        Rc::new(|app: &mut App, action: BotComputerTabAction| {
                            handle_bot_computer_tab_action(app, action);
                        }),
                        p,
                        t,
                    ));
            }
            body = body.child(el().key("bot-look-section").w_full().child(bot_profile_photo_panel::<App>(s, &look)));
            body = body.child(bot_advanced_view_with_edits::<App>(
                &s.bots_ui.advanced,
                &s.bots_ui.advanced_edits,
                |app: &mut App| &mut app.bots_ui.advanced_edits,
                Rc::new(|app: &mut App, action: BotAdvancedAction| {
                    handle_bot_advanced_action(app, action);
                }),
                p,
                t,
            ));
            if s.bots_ui.quiet_hours_open {
                let mut qh = col()
                    .key("ba-quiet-hours-dialog")
                    .role("dialog")
                    .label("Quiet hours")
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .padding(12.0)
                    .radius(aiden_theme::generated::RADII.card)
                    .fill(p.popover)
                    .border(1.0, p.border_field);
                for sh in p.elevation.popover {
                    qh = qh.box_shadow(aiden_ui::pal::to_shadow(sh));
                }
                body = body.child(
                    qh.child(bot_interruptions_fields::<App>(
                        &s.bots_ui.advanced.interruptions,
                        &s.bots_ui.quiet_hours_edits,
                        |app: &mut App| &mut app.bots_ui.quiet_hours_edits,
                        Rc::new(|app: &mut App, next: BotInterruptions| {
                            save_interruptions(app, &next);
                            app.sync();
                        }),
                        p,
                        t,
                    ))
                    .child(
                        Button::new("ba-quiet-hours-done", "Done")
                            .size(Size::Small)
                            .on_press(|app: &mut App, _| {
                                app.bots_ui.quiet_hours_open = false;
                                app.sync();
                            })
                            .build(p, t),
                    ),
                );
            }
            // Real Bot model picker (`aiden_feature_bots::bot_model_picker`).
            let picker_catalog = s
                .services
                .bots
                .runtime
                .capability_catalog_snapshot()
                .map(|snap| aiden_feature_bots::bot_access_draft::BotCapabilityCatalog {
                    revision: snap.catalog.revision,
                    providers: snap
                        .catalog
                        .providers
                        .into_iter()
                        .map(|prov| {
                            aiden_feature_bots::bot_access_draft::BotProviderOption::new(
                                prov.id,
                                prov.label,
                                prov.available,
                                prov.models
                                    .into_iter()
                                    .map(|m| aiden_feature_bots::bot_access_draft::BotModelOption {
                                        id: m.id,
                                        label: m.label,
                                        available: m.available,
                                        supports_images: m.supports_images,
                                    })
                                    .collect(),
                            )
                        })
                        .collect(),
                    ..Default::default()
                })
                .unwrap_or_default();
            let providers: Vec<ModelPickerProvider> = picker_catalog
                .providers
                .iter()
                .map(|prov| ModelPickerProvider::new(prov.id.clone(), prov.label.clone()))
                .collect();
            let photos = s.bots_ui.picking_photo_model;
            let chosen = if photos { &s.bots_ui.photo_model_choice } else { &s.bots_ui.model_choice };
            let picker_props = BotModelPickerProps {
                catalog: &picker_catalog,
                label: if photos { "Model for photos" } else { "AI model" },
                provider_id: chosen.as_ref().map(|(provider, _)| provider.as_str()),
                model_id: chosen.as_ref().map(|(_, model)| model.as_str()),
                images_only: photos,
                recommended: None,
                disabled: false,
            };
            body = body.child(bot_model_picker(s, &picker_props, &providers, p, t));
            // Real Bot health section (`aiden_feature_bots_pages::health_section`).
            body = body.child(bot_health_group::<App>(
                s.bots_ui.health_report.as_ref(),
                s.bots_ui.health_status,
                s.bots_ui.health_checking,
                |app: &mut App, _| {
                    if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                        app.bots_ui.health_checking = true;
                        app.services.bots.check_health_async(&bot_id);
                    }
                    app.sync();
                },
                p,
                t,
            ));
            // Real Bot computer section (`aiden_feature_bots_pages::computer_section`).
            body = body.child(bot_computer_section::<App>(
                &s.bots_ui.computer_section,
                Rc::new(|app: &mut App, action: BotComputerSectionAction| {
                    handle_bot_computer_section_action(app, action);
                }),
                p,
                t,
            ));
            body = body.child(
                Button::new("ba-disable-tool-btn", "Disable a tool")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(|app: &mut App, _| {
                        app.bots_ui.disable_tool_dialog_open = true;
                        app.sync();
                    })
                    .build(p, t),
            );
            if s.bots_ui.disable_tool_dialog_open {
                let mut dialog = col()
                    .key("ba-disable-tool-dialog")
                    .role("dialog")
                    .label("Disable a tool")
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .padding(10.0)
                    .radius(aiden_theme::generated::RADII.card)
                    .fill(p.popover)
                    .border(1.0, p.border_field);
                for sh in p.elevation.popover {
                    dialog = dialog.box_shadow(aiden_ui::pal::to_shadow(sh));
                }
                for tool_label in ["Run commands", "Web search", "Browser"] {
                    let tool = tool_label.to_owned();
                    dialog = dialog.child(
                        el().key(format!("ba-disable-opt-{tool_label}"))
                            .role("option")
                            .label(tool_label)
                            .focusable(true)
                            .px(8.0)
                            .py(6.0)
                            .radius(aiden_theme::generated::RADII.control)
                            .hover_fill(p.list_hover)
                            .on_press(move |app: &mut App| {
                                app.bots_ui.disable_tool_dialog_open = false;
                                handle_bot_advanced_action(app, BotAdvancedAction::DisableTool(tool.clone()));
                            })
                            .child(text(tool_label).font(t.small).color(p.text)),
                    );
                }
                body = body.child(dialog);
            }
            body = body.children(super::spending::view(s, p, t));
            if s.bots_ui.advanced_saved_notice {
                body = body.child(text("Saved").font(t.small).color(p.text2));
            }
        }
        "browser" => {
            // Bot Browser variant (`aiden_feature_browser::BrowserPanelVariant::Bot` +
            // `aiden_feature_bots_pages::browser_tab::bot_browser_panel_with_actions`).
            let _variant = FeatureBrowserVariant::Bot;
            if let Some(held) = s.bots_ui.browser_tab.tabs.iter().find_map(|tab| tab.held_for_person.as_ref()) {
                let reason = match held.reason.as_str() {
                    "sign_in" => BrowserHoldReason::SignIn,
                    "handoff" => BrowserHoldReason::Handoff,
                    _ => BrowserHoldReason::Takeover,
                };
                let notice = browser_hold_notice(reason, Some(&s.bots_ui.browser_tab.bot_name));
                body = body.child(
                    el().key("bot-browser-hold-banner").role("status").child(text(notice).font(t.small).color(p.text2)),
                );
            }
            body = body.child(bot_browser_panel_with_actions::<App>(
                &s.bots_ui.browser_tab,
                BotBrowserVariant::Bot,
                Rc::new(|app: &mut App, action: BotBrowserToolbarAction| {
                    handle_bot_browser_action(app, action);
                }),
                p,
                t,
            ));
        }
        "computer" => {
            if s.bots_ui.computer_tab.computer.is_some() {
                body = body.child(bot_computer_tab_view::<App>(
                    &s.bots_ui.computer_tab,
                    Rc::new(|app: &mut App, action: BotComputerTabAction| {
                        handle_bot_computer_tab_action(app, action);
                    }),
                    p,
                    t,
                ));
            } else {
                body = body.child(bot_computer_section::<App>(
                    &s.bots_ui.computer_section,
                    Rc::new(|app: &mut App, action: BotComputerSectionAction| {
                        handle_bot_computer_section_action(app, action);
                    }),
                    p,
                    t,
                ));
            }
        }
        "routines" => {
            let bot_name = s.bots_ui.chat_pane.bot_name.as_str();
            let now_ms = s.now();
            body = body
                .child(bot_routines_view_with_edits::<App>(
                    bot_name,
                    Some(&s.bots_ui.routines),
                    s.bots_ui.routines_load_error,
                    s.bots_ui.routine_editor.as_ref(),
                    &s.bots_ui.routine_editor_edits,
                    |app: &mut App| &mut app.bots_ui.routine_editor_edits,
                    Rc::new(|app: &mut App, action: BotRoutinesAction| {
                        handle_bot_routines_action(app, action);
                    }),
                    Rc::new(|app: &mut App, change: RoutineEditorChange| {
                        handle_routine_editor_change(app, change);
                    }),
                    Rc::new(|app: &mut App, (routine_id, routine_name): (String, String)| {
                        open_routine_model_dialog(app, &routine_id, &routine_name);
                    }),
                    p,
                    t,
                ))
                .child(bot_event_routines_view_with_edits::<App>(
                    bot_name,
                    &s.bots_ui.event_routines,
                    s.bots_ui.event_routine_draft.as_ref(),
                    s.bots_ui.event_routine_shown_link.as_ref().map(|opt| opt.as_deref()),
                    now_ms,
                    &s.bots_ui.event_routine_edits,
                    |app: &mut App| &mut app.bots_ui.event_routine_edits,
                    Rc::new(|app: &mut App, action: BotEventRoutineAction| {
                        handle_bot_event_routine_action(app, action);
                    }),
                    Rc::new(|app: &mut App, change: EventRoutineEditorChange| {
                        handle_event_routine_editor_change(app, change);
                    }),
                    Rc::new(|app: &mut App, url: String| {
                        app.bots_ui.copy_next = Some(url);
                        app.sync();
                    }),
                    Rc::new(|app: &mut App, (routine_id, routine_name): (String, String)| {
                        open_routine_model_dialog(app, &routine_id, &routine_name);
                    }),
                    p,
                    t,
                ))
                .child(bot_self_wake_ups_switch::<App>(
                    s.bots_ui.self_wake_ups_enabled,
                    Rc::new(|app: &mut App, enabled: bool| {
                        if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                            match app.services.bots.set_self_wake_ups(&bot_id, enabled) {
                                Ok(saved) => app.bots_ui.self_wake_ups_enabled = saved,
                                Err(error) => app.toast_error_now(&error, None),
                            }
                        }
                        app.sync();
                    }),
                    p,
                    t,
                ))
                .child(bot_routines_with_wake_ups_list::<App>(
                    &s.bots_ui.wake_ups,
                    now_ms,
                    &s.bots_ui.cancelled_wake_ups,
                    Rc::new(|app: &mut App, routine_id: String| {
                        if let Some(routine) =
                            app.bots_ui.routines.iter().find(|routine| routine.id == routine_id).cloned()
                        {
                            app.bots_ui.routine_editor = Some(RoutineEditorDraft::from_existing(&routine));
                            app.bots_ui.routine_editor_edits.sync(app.bots_ui.routine_editor.as_ref());
                        }
                        app.sync();
                    }),
                    Rc::new(|app: &mut App, wake_up_id: String| {
                        if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                            app.services.bots.cancel_wake_up_async(&bot_id, wake_up_id);
                        }
                    }),
                    p,
                    t,
                ));
        }
        "watches" => {
            body = body.child(bot_connector_watches_view_with_edits::<App>(
                &s.bots_ui.connector_watches,
                s.bots_ui.pending_connector_watch.as_ref(),
                &s.bots_ui.connector_watch_edits,
                |app: &mut App| &mut app.bots_ui.connector_watch_edits,
                Rc::new(|app: &mut App, action: ConnectorWatchAction| {
                    handle_bot_connector_watch_action(app, action);
                }),
                Rc::new(|app: &mut App, edit: ConnectorWatchEdit| {
                    handle_connector_watch_edit(app, edit);
                }),
                p,
                t,
            ));
        }
        "memory" => {
            body = body.child(bot_memory_page_with_edits::<App>(
                &s.bots_ui.memory_page,
                &s.bots_ui.memory_edits,
                |app: &mut App| &mut app.bots_ui.memory_edits,
                Rc::new(|app: &mut App, action: BotMemoryAction| {
                    handle_bot_memory_action(app, action);
                }),
                p,
                t,
            ));
        }
        "learning" => {
            body = body.child(bot_learning_sections::<App>(
                &s.bots_ui.chat_pane.bot_name,
                Some(&s.bots_ui.learning_overview),
                Rc::new(|app: &mut App, lesson_id: String| {
                    change_bot(app, "bots:lessons:remove", BotPanelPart::Learning, |bot_id| {
                        learning_remove_payload(bot_id, &lesson_id)
                    });
                    app.sync();
                }),
                Rc::new(|app: &mut App, change_id: String| {
                    change_bot(app, "bots:learning:undo", BotPanelPart::Learning, |bot_id| {
                        learning_undo_payload(bot_id, &change_id)
                    });
                    app.sync();
                }),
                p,
                t,
            ));
        }
        "open_work" => {
            body = body.child(bot_open_work_content_with_edits::<App>(
                &s.bots_ui.open_work_page,
                &s.bots_ui.open_work_pending,
                &s.bots_ui.open_work_edits,
                |app: &mut App| &mut app.bots_ui.open_work_edits,
                Rc::new(|app: &mut App, (field, value): (OpenWorkEditField, String)| {
                    if let Some(editor) = &mut app.bots_ui.open_work_page.editor {
                        match field {
                            OpenWorkEditField::Title => editor.set_title(&value),
                            OpenWorkEditField::Note => editor.set_note(&value),
                        }
                    }
                    app.sync();
                }),
                Rc::new(|app: &mut App, action: BotOpenWorkAction| {
                    handle_bot_open_work_action(app, action);
                }),
                p,
                t,
            ));
        }
        "peers" => {
            body = body.child(bot_peer_manager_dialog_with_edits::<App>(
                &s.bots_ui.peers_manager,
                &s.bots_ui.peers_pending,
                &s.bots_ui.peer_exchanges,
                &s.bots_ui.peer_description,
                |app: &mut App| &mut app.bots_ui.peer_description,
                Rc::new(|app: &mut App, action: BotPeerDialogAction| {
                    handle_bot_peer_action(app, action);
                }),
                p,
                t,
            ));
        }
        _ => {
            body = body.child(bot_memory_page_with_edits::<App>(
                &s.bots_ui.memory_page,
                &s.bots_ui.memory_edits,
                |app: &mut App| &mut app.bots_ui.memory_edits,
                Rc::new(|app: &mut App, action: BotMemoryAction| {
                    handle_bot_memory_action(app, action);
                }),
                p,
                t,
            ));
        }
    }
    if let Some(dialog) = &s.bots_ui.routine_model_dialog {
        body = body.child(bot_routine_model_dialog_with_picker::<App>(
            dialog,
            &s.bots_ui.routine_model_pending,
            Rc::new(|app: &mut App, action: BotRoutineModelUiAction| {
                handle_bot_routine_model_ui_action(app, action);
            }),
            p,
            t,
        ));
    }

    let mut panel_body = col().grow(1.0).min_w(0.0).h_full().min_h(0.0).child(tablist);
    // Floating, the panel covers the hand-off card above the composer; it carries the card's
    // buttons instead (`BotPanelHandoff`).
    if !layout.inline && s.bots_ui.chat_pane.handoff().is_some() {
        panel_body = panel_body.child(col().px(12.0).py(8.0).child(bot_panel_handoff::<App>(
            &s.bots_ui.chat_pane,
            Rc::new(|app: &mut App, action: BotChatPaneAction| handle_bot_pane_action(app, action)),
            p,
            t,
        )));
    }
    panel_body = panel_body.child(body);
    let mut resize_opts = aiden_shell::resize::ResizeOptions::new(layout.width, layout.min, layout.max);
    resize_opts.panel = aiden_shell::resize::PanelSide::End;
    resize_opts.disabled = layout.max <= layout.min;
    let divider_line = el().w(4.0).h_full().fill(p.separator);
    let divider = aiden_shell::resize::resize_divider::<App>(
        BOT_PANEL_RESIZE_KEY,
        "Resize Bot panel",
        resize_opts,
        |app: &mut App| &mut app.bots_ui.panel_resize_drag,
        Rc::new(|app: &mut App, event: aiden_shell::resize::ResizeEvent, _tx: &mut Tx| {
            apply_bot_panel_resize(app, event);
        }),
        divider_line,
    );
    row().key("bot-side-panel").w(layout.width).h_full().min_h(0.0).fill(p.sidebar).child(divider).child(panel_body)
}

fn apply_browser_state(app: &mut App, state: &BrowserState) {
    let workspace_id = state.workspace_id.clone();
    let tabs: Vec<BotBrowserTabInfo> = state
        .tabs
        .iter()
        .map(|tab| BotBrowserTabInfo {
            id: tab.id.clone(),
            workspace_id: tab.workspace_id.clone(),
            url: tab.url.clone(),
            title: tab.title.clone(),
            agent_controlling: tab.agent_controlling,
            held_for_person: tab.held_for_person.as_ref().map(|held| {
                aiden_feature_bots_pages::browser_tab::BrowserTabHold {
                    reason: match held.reason {
                        BrowserHoldReason::SignIn => "sign_in",
                        BrowserHoldReason::Handoff => "handoff",
                        BrowserHoldReason::Takeover => "takeover",
                    }
                    .to_owned(),
                }
            }),
            can_go_back: tab.can_go_back,
            can_go_forward: tab.can_go_forward,
            loading: tab.loading,
        })
        .collect();
    app.bots_ui.browser_tab.workspace_id = workspace_id.clone();
    app.bots_ui.browser_tab.on_browser_state(&workspace_id, tabs, state.active_tab_id.clone());
}

fn apply_browser_result(
    app: &mut App,
    result: Result<aiden_browser::types::BrowserCommandResult, aiden_browser::engine::BrowserEngineError>,
) {
    match result {
        Ok(result) => apply_browser_state(app, &result.state),
        Err(error) => app.toast_error_now(&error.to_string(), None),
    }
}

fn handle_bot_browser_action(app: &mut App, action: BotBrowserToolbarAction) {
    let workspace_id = app.bots_ui.browser_tab.workspace_id.clone();
    match &action {
        BotBrowserToolbarAction::BackToActivity => {
            app.bots_ui.panel_tab = "settings".to_owned();
            app.bots_ui.browser_tab.back_to_activity();
        }
        BotBrowserToolbarAction::ToggleMenu => {}
        BotBrowserToolbarAction::GoBack { tab_id } => {
            let result = app.services.bots.runtime.browser.history_tab(&workspace_id, tab_id, BrowserHistoryStep::Back);
            apply_browser_result(app, result);
        }
        BotBrowserToolbarAction::GoForward { tab_id } => {
            let result =
                app.services.bots.runtime.browser.history_tab(&workspace_id, tab_id, BrowserHistoryStep::Forward);
            apply_browser_result(app, result);
        }
        BotBrowserToolbarAction::Reload { tab_id, ignore_cache } => {
            let result = app.services.bots.runtime.browser.history_tab(
                &workspace_id,
                tab_id,
                BrowserHistoryStep::Reload { ignore_cache: *ignore_cache },
            );
            apply_browser_result(app, result);
        }
        BotBrowserToolbarAction::Stop { tab_id } => {
            let result = app.services.bots.runtime.browser.stop_tab(&workspace_id, tab_id);
            apply_browser_result(app, result);
        }
        BotBrowserToolbarAction::OpenExternal { url, .. } => {
            if let Err(error) = app.env.opener.open(OpenRequest::Url(url.clone())) {
                app.toast_error_now(&error, None);
            }
        }
        BotBrowserToolbarAction::SelectTab { tab_id } => {
            let result = app.services.bots.runtime.browser.select_tab(&workspace_id, tab_id, None);
            apply_browser_result(app, result);
        }
        BotBrowserToolbarAction::CloseTab { tab_id } => {
            let result = app.services.bots.runtime.browser.close_tab(&workspace_id, tab_id);
            apply_browser_result(app, result);
        }
    }
    app.bots_ui.browser_tab.apply_toolbar_action(&action);
    app.sync();
}

fn handle_bot_computer_section_action(app: &mut App, action: BotComputerSectionAction) {
    let bot_id = app.bots_ui.active_bot_id.clone();
    match action {
        BotComputerSectionAction::OpenSettings => {
            app.navigate(Route::Settings { section: Some("bot-computers".to_owned()) });
        }
        BotComputerSectionAction::Give => {
            app.bots_ui.computer_section.acting = true;
            app.bots_ui.computer_section.confirm = None;
            if let Some(bot_id) = bot_id {
                app.services.bots.bot_computer_task_async(&bot_id, BotComputerTask::Give);
            }
        }
        BotComputerSectionAction::Stop => {
            app.bots_ui.computer_section.acting = true;
            if let Some(bot_id) = bot_id {
                app.services.bots.bot_computer_task_async(&bot_id, BotComputerTask::Stop);
            }
        }
        BotComputerSectionAction::OpenConfirm(confirm) => {
            app.bots_ui.computer_section.confirm = Some(confirm);
        }
        BotComputerSectionAction::CancelConfirm => {
            app.bots_ui.computer_section.confirm = None;
        }
        BotComputerSectionAction::ConfirmReset => {
            app.bots_ui.computer_section.confirm = None;
            app.bots_ui.computer_section.acting = true;
            if let Some(bot_id) = bot_id {
                app.services.bots.bot_computer_task_async(&bot_id, BotComputerTask::Reset);
            }
        }
        BotComputerSectionAction::ConfirmRemove => {
            app.bots_ui.computer_section.confirm = None;
            app.bots_ui.computer_section.acting = true;
            if let Some(bot_id) = bot_id {
                app.services.bots.bot_computer_task_async(&bot_id, BotComputerTask::Remove);
            }
        }
        BotComputerSectionAction::RetryStatus => {
            app.bots_ui.computer_section.status_error = false;
            if let Some(bot_id) = bot_id {
                app.services.bots.bot_computer_refresh_async(&bot_id);
            }
        }
    }
    app.sync();
}

pub(super) fn drain_computer_grants(app: &mut App) {
    let seen = app.bots_ui.computer_tab_grants_seen.min(app.bots_ui.computer_tab.viewer_grants_requested.len());
    let requests: Vec<_> = app.bots_ui.computer_tab.viewer_grants_requested[seen..].to_vec();
    app.bots_ui.computer_tab_grants_seen = app.bots_ui.computer_tab.viewer_grants_requested.len();
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    for request in requests {
        if request.start {
            app.services.bots.start_computer_async(&bot_id);
        } else {
            app.services.bots.viewer_grant_async(&bot_id, false);
        }
    }
}

fn handle_bot_computer_tab_action(app: &mut App, action: BotComputerTabAction) {
    let bot_id = app.bots_ui.active_bot_id.clone();
    match action {
        BotComputerTabAction::OpenComputerCard => {
            open_bot_panel(app, "computer");
            app.bots_ui.computer_tab.open_from_activity();
            drain_computer_grants(app);
        }
        BotComputerTabAction::BackToActivity => {
            app.bots_ui.computer_tab.back_to_activity();
            app.bots_ui.panel_tab = "settings".to_owned();
        }
        BotComputerTabAction::StartComputer => {
            app.bots_ui.computer_tab.start();
            drain_computer_grants(app);
        }
        BotComputerTabAction::TakeOver => {
            app.bots_ui.computer_tab.control_busy = true;
            if let Some(bot_id) = bot_id {
                app.services.bots.computer_control_async(&bot_id, true);
            }
        }
        BotComputerTabAction::GiveBack => {
            app.bots_ui.computer_tab.control_busy = true;
            if let Some(bot_id) = bot_id {
                app.services.bots.computer_control_async(&bot_id, false);
            }
        }
        BotComputerTabAction::FloatOverChat => {
            app.bots_ui.computer_tab.float_over_chat();
            drain_computer_grants(app);
        }
        BotComputerTabAction::DockInPanel => {
            app.bots_ui.computer_tab.dock_in_panel();
            drain_computer_grants(app);
        }
        BotComputerTabAction::ScreenInput => {
            let bot_drives = app.bots_ui.computer_tab.computer.as_ref().is_some_and(|computer| {
                computer.state == aiden_bot_computers::shared::BotComputerRunState::Running
                    && computer.controller == aiden_bot_computers::shared::BotComputerController::Bot
            });
            app.bots_ui.computer_tab.on_screen_input();
            if bot_drives && let Some(bot_id) = bot_id {
                app.services.bots.computer_control_async(&bot_id, true);
            }
        }
        BotComputerTabAction::ReconnectScreen => {
            app.bots_ui.computer_tab.reconnect_stream();
            if let Some(bot_id) = bot_id {
                app.services.bots.viewer_grant_async(&bot_id, false);
            }
        }
    }
    app.sync();
}

fn handle_routine_editor_change(app: &mut App, change: RoutineEditorChange) {
    if let Some(draft) = &mut app.bots_ui.routine_editor {
        match change {
            RoutineEditorChange::Name(value) => draft.name = value,
            RoutineEditorChange::Prompt(value) => draft.prompt = value,
            RoutineEditorChange::Time(value) => draft.time = value,
            RoutineEditorChange::Date(value) => draft.date = value,
            RoutineEditorChange::Timezone(value) => draft.timezone = value,
            RoutineEditorChange::Kind(kind) => {
                draft.kind = kind;
                draft.error = None;
            }
            RoutineEditorChange::ToggleDay(day) => draft.toggle_day(day),
        }
    }
    app.sync();
}

fn routine_create_payload(bot_id: &str, draft: &RoutineEditorDraft) -> Result<serde_json::Value, &'static str> {
    let schedule = draft.validate()?;
    let mut payload = serde_json::json!({
        "botId": bot_id,
        "name": draft.name.trim(),
        "schedule": schedule,
        "prompt": draft.prompt.trim(),
    });
    let timezone = draft.timezone.trim();
    if !timezone.is_empty() {
        payload["timezone"] = serde_json::json!(timezone);
    }
    Ok(payload)
}

fn routine_update_payload(bot_id: &str, draft: &RoutineEditorDraft) -> Result<serde_json::Value, &'static str> {
    let schedule = draft.validate()?;
    let id = draft.editing_id.clone().ok_or("This routine is not saved yet.")?;
    let mut payload = serde_json::json!({
        "botId": bot_id,
        "id": id,
        "expectedUpdatedAt": draft.expected_updated_at.unwrap_or(0),
        "name": draft.name.trim(),
        "schedule": schedule,
        "prompt": draft.prompt.trim(),
    });
    let timezone = draft.timezone.trim();
    if !timezone.is_empty() {
        payload["timezone"] = serde_json::json!(timezone);
    }
    Ok(payload)
}

fn handle_bot_routines_action(app: &mut App, action: BotRoutinesAction) {
    match action {
        BotRoutinesAction::OpenAdd => {
            app.bots_ui.routine_editor = Some(RoutineEditorDraft::blank(aiden_schedule::tz::system_timezone()));
            app.bots_ui.routine_editor_edits.sync(app.bots_ui.routine_editor.as_ref());
        }
        BotRoutinesAction::OpenDailyCheckIn => {
            app.bots_ui.routine_editor = Some(RoutineEditorDraft::daily_checkin(aiden_schedule::tz::system_timezone()));
            app.bots_ui.routine_editor_edits.sync(app.bots_ui.routine_editor.as_ref());
        }
        BotRoutinesAction::OpenEdit(id) => {
            if let Some(routine) = app.bots_ui.routines.iter().find(|routine| routine.id == id).cloned() {
                app.bots_ui.routine_editor = Some(RoutineEditorDraft::from_existing(&routine));
                app.bots_ui.routine_editor_edits.sync(app.bots_ui.routine_editor.as_ref());
            }
        }
        BotRoutinesAction::CancelEditor => {
            app.bots_ui.routine_editor = None;
            app.bots_ui.routine_editor_edits.sync(None);
        }
        BotRoutinesAction::RetryLoad => load_bot_panel(app, "routines"),
        BotRoutinesAction::ToggleEnabled { id, enabled } => {
            if let Some((bot_id, updated_at)) = shown_routine(app, &id) {
                app.services.bots.set_routine_enabled_async(&bot_id, id, updated_at, enabled);
            }
        }
        BotRoutinesAction::Delete(id) => {
            if let Some((bot_id, updated_at)) = shown_routine(app, &id) {
                app.services.bots.delete_routine_async(&bot_id, id, updated_at);
                app.bots_ui.routine_editor = None;
                app.bots_ui.routine_editor_edits.sync(None);
            }
        }
        BotRoutinesAction::Save => {
            let Some(draft) = app.bots_ui.routine_editor.clone() else { return };
            let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
            let editing = draft.editing_id.is_some();
            let payload =
                if editing { routine_update_payload(&bot_id, &draft) } else { routine_create_payload(&bot_id, &draft) };
            match payload {
                Ok(input) => {
                    let channel = if editing { "bots:routines:update" } else { "bots:routines:create" };
                    if let Some(editor) = &mut app.bots_ui.routine_editor {
                        editor.error = None;
                    }
                    save_editor(app, &bot_id, channel, input, BotPanelPart::Routines);
                }
                Err(message) => {
                    if let Some(editor) = &mut app.bots_ui.routine_editor {
                        editor.error = Some(message.to_owned());
                    }
                }
            }
        }
    }
    app.sync();
}

fn handle_event_routine_editor_change(app: &mut App, change: EventRoutineEditorChange) {
    if let Some(draft) = &mut app.bots_ui.event_routine_draft {
        match change {
            EventRoutineEditorChange::Name(value) => draft.name = value,
            EventRoutineEditorChange::Prompt(value) => draft.prompt = value,
            EventRoutineEditorChange::Folder(value) => draft.folder = value,
            EventRoutineEditorChange::WatchUrl(value) => draft.set_watch_url(value),
            EventRoutineEditorChange::WatchScript(value) => draft.watch_script = value,
            EventRoutineEditorChange::EveryMinutes(value) => {
                if let Ok(minutes) = value.trim().parse::<u32>() {
                    draft.every_minutes = minutes.max(1);
                }
            }
            EventRoutineEditorChange::Kind(kind) => draft.kind = kind,
            EventRoutineEditorChange::WatchIsScript(value) => draft.watch_is_script = value,
        }
    }
    app.sync();
}

fn event_routine_payload(bot_id: &str, draft: &EventRoutineDraft) -> Result<(bool, serde_json::Value), String> {
    let trigger = serde_json::to_value(draft.build_trigger()).map_err(|error| error.to_string())?;
    if let Some(id) = &draft.editing_id {
        let mut payload = serde_json::json!({
            "botId": bot_id,
            "id": id,
            "name": draft.name.trim(),
            "prompt": draft.prompt.trim(),
            "trigger": trigger,
        });
        if draft.approve_owner_url && draft.shows_private_approval_switch() {
            payload["approveOwnerUrl"] = serde_json::json!(true);
        }
        if let Some(original) = &draft.original_trigger {
            payload["expectedTrigger"] = serde_json::to_value(original).map_err(|error| error.to_string())?;
        }
        Ok((true, payload))
    } else {
        Ok((
            false,
            serde_json::json!({
                "botId": bot_id,
                "name": draft.name.trim(),
                "prompt": draft.prompt.trim(),
                "trigger": trigger,
            }),
        ))
    }
}

fn handle_bot_event_routine_action(app: &mut App, action: BotEventRoutineAction) {
    match action {
        BotEventRoutineAction::OpenAdd => {
            app.bots_ui.event_routine_draft = Some(EventRoutineDraft::default());
            app.bots_ui.event_routine_edits.sync(app.bots_ui.event_routine_draft.as_ref());
        }
        BotEventRoutineAction::OpenEdit(id) => {
            if let Some(routine) = app.bots_ui.event_routines.iter().find(|routine| routine.id == id).cloned() {
                app.bots_ui.event_routine_draft = Some(EventRoutineDraft::from_existing(&routine));
                app.bots_ui.event_routine_edits.sync(app.bots_ui.event_routine_draft.as_ref());
            }
        }
        BotEventRoutineAction::ToggleEnabled { id, enabled } => {
            change_bot(
                app,
                "bots:eventRoutines:update",
                BotPanelPart::EventRoutines,
                |bot_id| serde_json::json!({ "botId": bot_id, "id": id, "enabled": enabled }),
            );
        }
        BotEventRoutineAction::ToggleApproveOwnerUrl(on) => {
            if let Some(draft) = &mut app.bots_ui.event_routine_draft {
                draft.approve_owner_url = on;
            }
        }
        BotEventRoutineAction::RotateLink(id) => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.rotate_event_routine_link_async(&bot_id, &id);
            }
        }
        BotEventRoutineAction::Submit => {
            let Some(draft) = app.bots_ui.event_routine_draft.clone() else { return };
            if !draft.can_submit() {
                return;
            }
            let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
            match event_routine_payload(&bot_id, &draft) {
                Ok((editing, input)) => {
                    let channel = if editing { "bots:eventRoutines:update" } else { "bots:eventRoutines:create" };
                    save_editor(app, &bot_id, channel, input, BotPanelPart::EventRoutines);
                }
                Err(error) => app.toast_error_now(&error, None),
            }
        }
    }
    app.sync();
}

fn connector_watch_condition_json(draft: &ConnectorWatchDraft) -> Result<serde_json::Value, String> {
    serde_json::to_value(draft.build_condition()).map_err(|error| error.to_string())
}

fn connector_watch_change(
    bot_id: &str,
    draft: &ConnectorWatchDraft,
    mutation_id: &str,
) -> Result<PendingConnectorWatchOp, String> {
    let (bot_id, mutation_id) = (bot_id.to_owned(), mutation_id.to_owned());
    let (name, prompt) = (draft.name.trim().to_owned(), draft.prompt.trim().to_owned());
    let (condition, every_minutes) = (draft.build_condition(), draft.every_minutes);
    Ok(match &draft.editing_id {
        Some(id) => PendingConnectorWatchOp::Update(BotConnectorWatchUpdateInput {
            bot_id,
            id: id.clone(),
            expected_revision: draft.expected_revision.clone().unwrap_or_default(),
            mutation_id,
            name,
            prompt,
            source_choice_id: draft.source_choice_id.clone(),
            condition,
            every_minutes,
        }),
        None => PendingConnectorWatchOp::Create(BotConnectorWatchCreateInput {
            bot_id,
            mutation_id,
            name,
            prompt,
            source_choice_id: draft.source_choice_id.clone().ok_or("Choose a connected source first.")?,
            condition,
            every_minutes,
        }),
    })
}

/// Sends a watch change, saving it first. Returns whether it went out.
fn send_watch_change(app: &mut App, op: &PendingConnectorWatchOp, retry: bool) -> bool {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return false };
    app.bots_ui.connector_watches.notice = None;
    let editor = matches!(op, PendingConnectorWatchOp::Create(_) | PendingConnectorWatchOp::Update(_));
    send_change(
        app,
        &bot_id,
        OutgoingChange {
            slot: ChangeSlot::Watch,
            channel: op.channel(),
            mutation_id: op.mutation_id(),
            request: serde_json::json!(op),
            input: op.input(),
            part: BotPanelPart::Watches,
            retry,
            editor,
        },
    )
}

/// One change as it leaves a panel.
struct OutgoingChange<'a> {
    slot: ChangeSlot,
    channel: &'static str,
    mutation_id: &'a str,
    /// What is saved, so the same change can be shown and sent again.
    request: serde_json::Value,
    /// What the handler reads.
    input: serde_json::Value,
    part: BotPanelPart,
    retry: bool,
    /// An open editor waits for the answer.
    editor: bool,
}

/// Saves a change, then sends it. Returns whether it went out.
fn send_change(app: &mut App, bot_id: &str, change: OutgoingChange<'_>) -> bool {
    if change.editor && app.bots_ui.saving.is_some() {
        return false;
    }
    let saved = Arc::clone(&app.services.bots.runtime.pending_changes);
    let now = app.env.clock.now_ms();
    let attempt = if change.retry { Attempt::Again } else { Attempt::First };
    match saved.record(bot_id, &change.slot, change.mutation_id, &change.request, now, attempt) {
        Ok(sent) => {
            if change.editor {
                app.bots_ui.saving = Some(change.channel);
            }
            app.services.bots.send_saved_change_async(bot_id, change.channel, change.input, sent, change.part);
            true
        }
        Err(NotSent::Busy) => false,
        Err(NotSent::Refused(error)) => {
            app.toast_error_now(&error, None);
            show_waiting_changes(app);
            false
        }
    }
}

/// Shows the open Bot's changes whose outcome isn't known, each with its Retry.
pub(super) fn show_waiting_changes(app: &mut App) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let saved = Arc::clone(&app.services.bots.runtime.pending_changes);
    // One that can't be read is refused, with the reason, when the next change is sent.
    let waiting = |slot: ChangeSlot| saved.waiting(&bot_id, &slot).unwrap_or_default();
    let ui = &mut app.bots_ui;

    let watch = waiting(ChangeSlot::Watch)
        .into_iter()
        .find_map(|change| serde_json::from_value::<PendingConnectorWatchOp>(change.request).ok());
    if ui.pending_connector_watch != watch {
        if let Some(draft) = watch.as_ref().and_then(ConnectorWatchDraft::from_pending) {
            ui.connector_watch_edits.sync(Some(&draft));
            ui.connector_watches.draft = Some(draft);
        }
        ui.pending_connector_watch = watch;
    }
    ui.open_work_pending = waiting(ChangeSlot::OpenWork)
        .into_iter()
        .filter_map(|change| {
            Some(PendingOpenWorkEntry {
                bot_id: bot_id.clone(),
                mutation: serde_json::from_value(change.request).ok()?,
                attempts: change.attempts,
                created_at: change.created_at,
            })
        })
        .collect();
    let peer_attempt = |change: SavedChange, stop: bool| {
        Some(BotPeerAttempt {
            kind: if stop {
                BotPeerAttemptKind::Stop { request: serde_json::from_value(change.request).ok()? }
            } else {
                BotPeerAttemptKind::Settings { request: serde_json::from_value(change.request).ok()? }
            },
            created_at: change.created_at,
            attempts: change.attempts,
        })
    };
    ui.peers_pending =
        waiting(ChangeSlot::PeerSettings).into_iter().filter_map(|change| peer_attempt(change, false)).collect();
    if let Some(view) = &mut ui.peer_exchange {
        view.saved_stops = waiting(ChangeSlot::PeerStop { exchange_id: view.exchange_id.clone() })
            .into_iter()
            .filter_map(|change| peer_attempt(change, true))
            .collect();
    }
    ui.routine_model_pending = match &ui.routine_model_routine_id {
        Some(routine_id) => waiting(ChangeSlot::RoutineModel { routine_id: routine_id.clone() })
            .into_iter()
            .filter_map(|change| {
                Some(RoutineModelAttempt {
                    version: 1,
                    created_at: change.created_at,
                    attempts: change.attempts,
                    request: serde_json::from_value(change.request).ok()?,
                })
            })
            .collect(),
        None => Vec::new(),
    };
}

/// Settles saved changes the host itself reports done. Equal content alone proves nothing.
pub(super) fn settle_from_host(app: &mut App, part: BotPanelPart, value: &serde_json::Value) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let saved = Arc::clone(&app.services.bots.runtime.pending_changes);
    let text = |value: &serde_json::Value, path: &str| {
        value.pointer(path).and_then(serde_json::Value::as_str).map(str::to_owned)
    };
    let confirm = |slot: &ChangeSlot, mutation_id: &str| saved.confirm(&bot_id, slot, mutation_id) == Ok(true);
    let settled =
        |state: Option<String>| state.is_some_and(|state| !matches!(state.as_str(), "requested" | "uncertain"));
    match part {
        BotPanelPart::OpenWork => {
            let rows = |key: &str| value.get(key).and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
            for change in saved.waiting(&bot_id, &ChangeSlot::OpenWork).unwrap_or_default() {
                let id = Some(change.mutation_id.clone());
                let done = match text(&change.request, "/action").as_deref() {
                    Some("add" | "edit" | "dismiss") => rows("undo").iter().any(|undo| text(undo, "/mutationId") == id),
                    Some("stop" | "stop_and_dismiss") => rows("items")
                        .iter()
                        .any(|item| text(item, "/lastStop/mutationId") == id && settled(text(item, "/lastStop/state"))),
                    _ => false,
                };
                if done && confirm(&ChangeSlot::OpenWork, &change.mutation_id) {
                    app.bots_ui.open_work_page.editor = None;
                    app.bots_ui.open_work_edits.sync(None);
                }
            }
        }
        BotPanelPart::PeerSettings => {
            if let Some(id) = text(value, "/lastMutationId")
                && confirm(&ChangeSlot::PeerSettings, &id)
            {
                app.bots_ui.peers_manager.message = Some("The computer confirmed the saved change.".to_owned());
            }
        }
        BotPanelPart::PeerExchange => {
            if let (Some(exchange_id), Some(id)) =
                (text(value, "/exchangeId"), text(value, "/exchange/lastStop/mutationId"))
                && settled(text(value, "/exchange/lastStop/state"))
            {
                confirm(&ChangeSlot::PeerStop { exchange_id }, &id);
            }
        }
        BotPanelPart::RoutineModelLoad => {
            if let (Some(routine_id), Some(id)) =
                (text(value, "/settings/routineId"), text(value, "/settings/lastMutationId"))
                && confirm(&ChangeSlot::RoutineModel { routine_id }, &id)
                && let Some(dialog) = &mut app.bots_ui.routine_model_dialog
            {
                dialog.error = None;
                dialog.message = Some("The computer confirmed the saved model change.".to_owned());
            }
        }
        _ => {}
    }
}

fn connector_watch_test_payload(bot_id: &str, draft: &ConnectorWatchDraft) -> Result<serde_json::Value, String> {
    if let Some(id) = &draft.editing_id {
        Ok(serde_json::json!({
            "botId": bot_id,
            "id": id,
            "expectedRevision": draft.expected_revision.clone().unwrap_or_default(),
        }))
    } else {
        let source = draft.source_choice_id.clone().ok_or("Choose a connected source first.")?;
        Ok(serde_json::json!({
            "botId": bot_id,
            "sourceChoiceId": source,
            "condition": connector_watch_condition_json(draft)?,
        }))
    }
}

fn handle_bot_connector_watch_action(app: &mut App, action: ConnectorWatchAction) {
    let bot_id = app.bots_ui.active_bot_id.clone();
    match action {
        ConnectorWatchAction::OpenAdd => {
            app.bots_ui.connector_watches.draft = Some(ConnectorWatchDraft {
                timezone: aiden_schedule::tz::system_timezone(),
                ..ConnectorWatchDraft::default()
            });
            app.bots_ui.connector_watch_edits.sync(app.bots_ui.connector_watches.draft.as_ref());
            app.bots_ui.connector_watches.discovered.clear();
            app.bots_ui.connector_watches.preview.clear();
            app.bots_ui.connector_watches.preview_meta = None;
            app.bots_ui.connector_watches.error = None;
            app.bots_ui.connector_watches.notice = None;
        }
        ConnectorWatchAction::OpenEdit(id) => {
            if let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() {
                app.bots_ui.connector_watches.draft = Some(ConnectorWatchDraft::from_existing(&watch));
                app.bots_ui.connector_watch_edits.sync(app.bots_ui.connector_watches.draft.as_ref());
                app.bots_ui.connector_watches.preview.clear();
                app.bots_ui.connector_watches.preview_meta = None;
                app.bots_ui.connector_watches.error = None;
                app.bots_ui.connector_watches.notice = None;
            }
        }
        ConnectorWatchAction::DiscoverSources => {
            if let Some(bot_id) = bot_id {
                app.bots_ui.connector_watches.error = None;
                app.services.bots.watch_discover_async(&bot_id);
            }
        }
        ConnectorWatchAction::TestCheck => {
            if let (Some(bot_id), Some(draft)) = (bot_id, app.bots_ui.connector_watches.draft.clone()) {
                match connector_watch_test_payload(&bot_id, &draft) {
                    Ok(input) => {
                        app.bots_ui.connector_watches.preview.clear();
                        app.bots_ui.connector_watches.preview_meta = None;
                        app.services.bots.watch_test_async(&bot_id, input);
                    }
                    Err(error) => app.bots_ui.connector_watches.error = Some(error),
                }
            }
        }
        ConnectorWatchAction::TestWatch(id) => {
            let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() else {
                return;
            };
            let Some(bot_id) = bot_id else { return };
            app.bots_ui.connector_watches.error = None;
            app.bots_ui.connector_watches.preview.clear();
            app.bots_ui.connector_watches.preview_meta = None;
            let input = serde_json::json!({
                "botId": bot_id,
                "id": watch.id,
                "expectedRevision": watch.revision,
            });
            app.services.bots.watch_test_async(&bot_id, input);
        }
        ConnectorWatchAction::OpenModel(id) => {
            if let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() {
                open_routine_model_dialog(app, &watch.id, &watch.name);
            }
        }
        ConnectorWatchAction::LoadSavedVersion => {
            if let Some(conflict) =
                app.bots_ui.connector_watches.draft.as_mut().and_then(|draft| draft.conflict_watch.take())
            {
                app.bots_ui.connector_watches.draft = Some(ConnectorWatchDraft::from_existing(&conflict));
                app.bots_ui.connector_watch_edits.sync(app.bots_ui.connector_watches.draft.as_ref());
                app.bots_ui.connector_watches.preview.clear();
                app.bots_ui.connector_watches.preview_meta = None;
                app.bots_ui.connector_watches.error = None;
            }
        }
        ConnectorWatchAction::Refresh => {
            app.bots_ui.connector_watches.error = None;
            load_bot_panel(app, "watches");
        }
        ConnectorWatchAction::Submit => {
            let Some(draft) = app.bots_ui.connector_watches.draft.clone() else { return };
            if !draft.can_submit(false) {
                return;
            }
            let Some(bot_id) = bot_id else { return };
            let mutation_id = app.env.ids.uuid();
            match connector_watch_change(&bot_id, &draft, &mutation_id) {
                Ok(op) => {
                    send_watch_change(app, &op, false);
                }
                Err(error) => app.bots_ui.connector_watches.error = Some(error),
            }
        }
        ConnectorWatchAction::KeepEditsAgainstNewer => {
            if let Some(draft) = &mut app.bots_ui.connector_watches.draft
                && let Some(conflict) = draft.conflict_watch.take()
            {
                draft.expected_revision = Some(conflict.revision);
            }
        }
        ConnectorWatchAction::ToggleEnabled { id, enabled } => {
            let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() else {
                return;
            };
            let Some(bot_id) = bot_id else { return };
            let op = PendingConnectorWatchOp::SetEnabled(BotConnectorWatchEnableInput {
                bot_id,
                id: id.clone(),
                mutation_id: app.env.ids.uuid(),
                expected_revision: watch.revision,
                enabled,
            });
            if send_watch_change(app, &op, false)
                && let Some(current) = app.bots_ui.connector_watches.watches.iter_mut().find(|watch| watch.id == id)
            {
                current.enabled = enabled;
            }
        }
        ConnectorWatchAction::RunNow(id) => {
            let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() else {
                return;
            };
            let Some(bot_id) = bot_id else { return };
            let op = PendingConnectorWatchOp::RunNow(BotConnectorWatchIdentityInput {
                bot_id,
                id,
                mutation_id: app.env.ids.uuid(),
                expected_revision: watch.revision,
            });
            send_watch_change(app, &op, false);
        }
        ConnectorWatchAction::RequestRemove(id) => {
            app.bots_ui.connector_watches.confirm_remove_id = Some(id);
        }
        ConnectorWatchAction::CancelRemove => {
            app.bots_ui.connector_watches.confirm_remove_id = None;
        }
        ConnectorWatchAction::ConfirmRemove => {
            let Some(id) = app.bots_ui.connector_watches.confirm_remove_id.take() else { return };
            let Some(watch) = app.bots_ui.connector_watches.watches.iter().find(|watch| watch.id == id).cloned() else {
                return;
            };
            let Some(bot_id) = bot_id else { return };
            let op = PendingConnectorWatchOp::Remove(BotConnectorWatchIdentityInput {
                bot_id,
                id: id.clone(),
                mutation_id: app.env.ids.uuid(),
                expected_revision: watch.revision,
            });
            if send_watch_change(app, &op, false) {
                app.bots_ui.connector_watches.watches.retain(|watch| watch.id != id);
            }
        }
        ConnectorWatchAction::RetryPending => {
            if let Some(op) = app.bots_ui.pending_connector_watch.clone() {
                send_watch_change(app, &op, true);
            }
        }
    }
    app.sync();
}

fn handle_connector_watch_edit(app: &mut App, edit: ConnectorWatchEdit) {
    let mut resynced = false;
    if let Some(draft) = &mut app.bots_ui.connector_watches.draft {
        match edit {
            ConnectorWatchEdit::Name(value) => draft.name = value,
            ConnectorWatchEdit::Prompt(value) => draft.prompt = value,
            ConnectorWatchEdit::Sender(value) => draft.sender = value,
            ConnectorWatchEdit::Subject(value) => draft.subject = value,
            ConnectorWatchEdit::Timezone(value) => draft.timezone = value,
            ConnectorWatchEdit::LookAheadMinutes(value) => {
                if let Ok(minutes) = value.trim().parse::<u32>() {
                    draft.look_ahead_minutes = minutes.max(1);
                }
            }
            ConnectorWatchEdit::Template(id) => {
                if draft.template_id != id {
                    draft.template_id = id.clone();
                    draft.source_choice_id = None;
                    if id == "calendar_upcoming" {
                        draft.look_ahead_minutes = 60;
                        if draft.timezone.trim().is_empty() {
                            draft.timezone = aiden_schedule::tz::system_timezone();
                        }
                    } else {
                        draft.unread_only = false;
                    }
                    resynced = true;
                }
            }
            ConnectorWatchEdit::SourceChoice(id) => draft.source_choice_id = Some(id),
            ConnectorWatchEdit::SetInterval(minutes) => draft.every_minutes = minutes,
            ConnectorWatchEdit::SetUnreadOnly(value) => draft.unread_only = value,
            ConnectorWatchEdit::CancelDraft => {
                app.bots_ui.connector_watches.draft = None;
                app.bots_ui.connector_watch_edits.sync(None);
            }
        }
    }
    if resynced {
        app.bots_ui.connector_watch_edits.sync(app.bots_ui.connector_watches.draft.as_ref());
    }
    app.sync();
}

fn open_routine_model_dialog(app: &mut App, routine_id: &str, routine_name: &str) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    app.bots_ui.routine_model_routine_id = Some(routine_id.to_owned());
    app.bots_ui.routine_model_dialog = Some(BotRoutineModelDialogState {
        routine_name: routine_name.to_owned(),
        settings: None,
        load_error: false,
        catalog: None,
        mode_selected: false,
        primary: None,
        fallback_enabled: false,
        fallback: None,
        conflict: None,
        busy: true,
        error: None,
        message: None,
        runs: Vec::new(),
    });
    app.services.bots.load_routine_model_async(&bot_id, routine_id);
    show_waiting_changes(app);
    app.sync();
}

fn apply_routine_selection_to_dialog(dialog: &mut BotRoutineModelDialogState, selection: &BotRoutineModelSelection) {
    match selection {
        BotRoutineModelSelection::Inherit => {
            dialog.mode_selected = false;
            dialog.primary = None;
            dialog.fallback_enabled = false;
            dialog.fallback = None;
        }
        BotRoutineModelSelection::Selected { primary, fallback } => {
            dialog.mode_selected = true;
            dialog.primary = Some(primary.clone());
            dialog.fallback_enabled = fallback.is_some();
            dialog.fallback = fallback.clone();
        }
    }
}

fn handle_bot_routine_model_ui_action(app: &mut App, action: BotRoutineModelUiAction) {
    let bot_id = app.bots_ui.active_bot_id.clone();
    let routine_id = app.bots_ui.routine_model_routine_id.clone();
    match action {
        BotRoutineModelUiAction::Close => {
            app.bots_ui.routine_model_dialog = None;
            app.bots_ui.routine_model_routine_id = None;
        }
        BotRoutineModelUiAction::SetMode { selected } => {
            if let Some(dialog) = &mut app.bots_ui.routine_model_dialog {
                dialog.mode_selected = selected;
                dialog.error = None;
            }
        }
        BotRoutineModelUiAction::ToggleFallback(on) => {
            if let Some(dialog) = &mut app.bots_ui.routine_model_dialog {
                dialog.fallback_enabled = on;
                if !on {
                    dialog.fallback = None;
                }
            }
        }
        BotRoutineModelUiAction::SelectModel { target, choice } => {
            if let Some(dialog) = &mut app.bots_ui.routine_model_dialog {
                dialog.mode_selected = true;
                match target {
                    RoutineModelChoiceTarget::Primary => dialog.primary = Some(choice),
                    RoutineModelChoiceTarget::Fallback => dialog.fallback = Some(choice),
                }
            }
        }
        BotRoutineModelUiAction::SelectThinking { target, thinking_level } => {
            if let Some(dialog) = &mut app.bots_ui.routine_model_dialog {
                let choice = match target {
                    RoutineModelChoiceTarget::Primary => dialog.primary.as_mut(),
                    RoutineModelChoiceTarget::Fallback => dialog.fallback.as_mut(),
                };
                if let Some(choice) = choice {
                    choice.thinking_level = thinking_level;
                }
            }
        }
        BotRoutineModelUiAction::UseLatestRevision => {
            if let Some(dialog) = &mut app.bots_ui.routine_model_dialog
                && let Some(conflict) = dialog.conflict.take()
            {
                dialog.settings = Some(conflict.clone());
                apply_routine_selection_to_dialog(dialog, &conflict.selection);
                dialog.error = None;
            }
        }
        BotRoutineModelUiAction::RetryLoad => {
            if let (Some(bot_id), Some(routine_id)) = (bot_id, routine_id)
                && let Some(dialog) = &mut app.bots_ui.routine_model_dialog
            {
                dialog.busy = true;
                dialog.load_error = false;
                app.services.bots.load_routine_model_async(&bot_id, &routine_id);
            }
        }
        BotRoutineModelUiAction::Save | BotRoutineModelUiAction::RetrySaved(_) => {
            let retry = match &action {
                BotRoutineModelUiAction::RetrySaved(request) => Some(request.clone()),
                _ => None,
            };
            if let (Some(bot_id), Some(routine_id)) = (bot_id.clone(), routine_id.clone())
                && let Some(dialog) = &mut app.bots_ui.routine_model_dialog
            {
                let attempt = if retry.is_some() { Attempt::Again } else { Attempt::First };
                let request =
                    retry.or_else(|| routine_model_save_request(&bot_id, &routine_id, app.env.ids.uuid(), dialog));
                if let Some(request) = request {
                    let slot = ChangeSlot::RoutineModel { routine_id: routine_id.clone() };
                    let recorded = app.services.bots.runtime.pending_changes.record(
                        &bot_id,
                        &slot,
                        &request.mutation_id,
                        &serde_json::json!(request),
                        app.env.clock.now_ms(),
                        attempt,
                    );
                    match recorded {
                        Ok(sent) => {
                            dialog.busy = true;
                            dialog.error = None;
                            dialog.message = None;
                            app.services.bots.save_routine_model_async(&bot_id, &routine_id, &request, sent);
                        }
                        Err(NotSent::Busy) => {}
                        Err(NotSent::Refused(error)) => dialog.error = Some(error),
                    }
                }
            }
        }
    }
    app.sync();
}

fn handle_bot_memory_action(app: &mut App, action: BotMemoryAction) {
    match action {
        BotMemoryAction::CloseEdit => {
            app.bots_ui.memory_page.edit_dialog = None;
            app.bots_ui.memory_edits.sync(None);
        }
        BotMemoryAction::CancelForgetAll => {
            app.bots_ui.memory_page.confirm_forget_all = false;
        }
        BotMemoryAction::OpenForgetAll => {
            app.bots_ui.memory_page.confirm_forget_all = true;
        }
        BotMemoryAction::ConfirmForgetAll => {
            app.bots_ui.memory_page.confirm_forget_all = false;
            app.bots_ui.memory_page.pending_delete = None;
            edit_bot_memory(app, &BotMemoryEdit::Clear);
        }
        BotMemoryAction::StageDelete { target, entry } => {
            // One delete waits to be undone at a time; staging another carries out the first.
            flush_memory_delete(app);
            app.bots_ui.memory_page.pending_delete = Some(PendingMemoryDelete { target, entry });
        }
        BotMemoryAction::UndoDelete => app.bots_ui.memory_page.pending_delete = None,
        BotMemoryAction::OpenEdit { target, entry } => {
            app.bots_ui.memory_page.edit_dialog =
                Some(MemoryEditDialog { target, entry_id: entry.id, draft: entry.text, error: None });
            app.bots_ui.memory_edits.sync(app.bots_ui.memory_page.edit_dialog.as_ref());
        }
        BotMemoryAction::ChangeDraft(draft) => {
            if let Some(dialog) = &mut app.bots_ui.memory_page.edit_dialog {
                dialog.draft = draft;
            }
        }
        BotMemoryAction::SaveEdit => {
            if let Some(dialog) = &mut app.bots_ui.memory_page.edit_dialog
                && let Some(bot_id) = app.bots_ui.active_bot_id.clone()
            {
                dialog.error = None;
                let edit = BotMemoryEdit::Replace {
                    target: dialog.target,
                    entry_id: dialog.entry_id.clone(),
                    text: dialog.draft.clone(),
                };
                let input = serde_json::json!({ "botId": bot_id, "edit": edit });
                save_editor(app, &bot_id, "bots:memory:edit", input, BotPanelPart::Memory);
            }
        }
    }
    app.sync();
}

fn learning_remove_payload(bot_id: &str, lesson_id: &str) -> serde_json::Value {
    serde_json::json!({ "botId": bot_id, "lessonId": lesson_id })
}

fn learning_undo_payload(bot_id: &str, change_id: &str) -> serde_json::Value {
    serde_json::json!({ "botId": bot_id, "changeId": change_id })
}

fn open_work_add_mutation(
    mutation_id: String,
    expected_revision: String,
    editor: &OpenWorkEditor,
) -> BotOpenWorkMutation {
    BotOpenWorkMutation::Add {
        mutation_id,
        expected_revision,
        title: editor.title.trim().to_owned(),
        note: editor.note.trim().to_owned(),
    }
}

fn open_work_edit_mutation(mutation_id: String, id: String, editor: &OpenWorkEditor) -> BotOpenWorkMutation {
    let waiting_reason = (editor.state == "waiting").then(|| editor.waiting_reason.trim().to_owned());
    BotOpenWorkMutation::Edit {
        mutation_id,
        id,
        expected_revision: editor.expected_revision.clone(),
        title: editor.title.trim().to_owned(),
        note: editor.note.trim().to_owned(),
        state: editor.state.clone(),
        waiting_reason,
    }
}

fn routine_model_save_request(
    bot_id: &str,
    routine_id: &str,
    mutation_id: String,
    dialog: &BotRoutineModelDialogState,
) -> Option<BotRoutineModelSave> {
    let settings = dialog.settings.as_ref()?;
    let catalog = dialog.catalog.as_ref()?;
    let selection = dialog.build_selection()?;
    Some(BotRoutineModelSave {
        bot_id: bot_id.to_owned(),
        routine_id: routine_id.to_owned(),
        mutation_id,
        expected_revision: settings.revision.clone(),
        catalog_revision: catalog.revision.clone(),
        selection,
    })
}

fn handle_bot_open_work_action(app: &mut App, action: BotOpenWorkAction) {
    match action {
        BotOpenWorkAction::OpenAdd => {
            app.bots_ui.open_work_page.editor = Some(OpenWorkEditor::default());
            app.bots_ui.open_work_edits.sync(app.bots_ui.open_work_page.editor.as_ref());
        }
        BotOpenWorkAction::OpenEdit(id) => {
            if let Some(item) = app.bots_ui.open_work_page.snapshot.items.iter().find(|item| item.id == id).cloned() {
                app.bots_ui.open_work_page.editor = Some(OpenWorkEditor {
                    editing_id: Some(item.id.clone()),
                    expected_revision: item.revision.clone(),
                    title: item.title.clone(),
                    note: item.note.clone(),
                    state: item.state.clone(),
                    waiting_reason: item.waiting_reason.clone().unwrap_or_default(),
                    conflict_item: None,
                });
                app.bots_ui.open_work_edits.sync(app.bots_ui.open_work_page.editor.as_ref());
            }
        }
        BotOpenWorkAction::SubmitAdd => {
            let Some(editor) = app.bots_ui.open_work_page.editor.clone() else { return };
            if !editor.can_save(false, !app.bots_ui.open_work_pending.is_empty()) {
                return;
            }
            let mutation = open_work_add_mutation(
                app.env.ids.uuid(),
                app.bots_ui.open_work_page.snapshot.revision.clone(),
                &editor,
            );
            save_open_work(app, &mutation);
        }
        BotOpenWorkAction::SaveEdit => {
            let Some(editor) = app.bots_ui.open_work_page.editor.clone() else { return };
            let Some(id) = editor.editing_id.clone() else { return };
            if !editor.can_save(false, !app.bots_ui.open_work_pending.is_empty()) {
                return;
            }
            let mutation = open_work_edit_mutation(app.env.ids.uuid(), id, &editor);
            save_open_work(app, &mutation);
        }
        BotOpenWorkAction::KeepEditsAgainstNewer => {
            if let Some(editor) = &mut app.bots_ui.open_work_page.editor
                && let Some(conflict) = editor.conflict_item.take()
            {
                editor.expected_revision = conflict.revision;
            }
        }
        BotOpenWorkAction::RetryPending(mutation) => {
            let editor = app.bots_ui.open_work_page.editor.is_some()
                && matches!(mutation, BotOpenWorkMutation::Add { .. } | BotOpenWorkMutation::Edit { .. });
            send_open_work(app, &mutation, editor, true);
        }
        BotOpenWorkAction::ToggleHistory => {
            app.bots_ui.open_work_page.show_history = !app.bots_ui.open_work_page.show_history;
        }
        BotOpenWorkAction::CancelEditor => {
            app.bots_ui.open_work_page.editor = None;
            app.bots_ui.open_work_edits.sync(None);
        }
        BotOpenWorkAction::CloseEvidence => {
            app.bots_ui.open_work_page.evidence = None;
        }
        BotOpenWorkAction::MarkDone(id) => mutate_open_work(app, &id, |item, mutation_id| BotOpenWorkMutation::Edit {
            mutation_id,
            id: item.id,
            expected_revision: item.revision,
            title: item.title,
            note: item.note,
            state: "done".to_owned(),
            waiting_reason: None,
        }),
        BotOpenWorkAction::Dismiss(id) => mutate_open_work(app, &id, |item, mutation_id| {
            BotOpenWorkMutation::Dismiss { mutation_id, id: item.id, expected_revision: item.revision }
        }),
        BotOpenWorkAction::StopAndDismiss(id) => mutate_open_work(app, &id, |item, mutation_id| {
            BotOpenWorkMutation::StopAndDismiss { mutation_id, id: item.id, expected_revision: item.revision }
        }),
        BotOpenWorkAction::Undo(undo_of) => {
            let handle = app.bots_ui.open_work_page.snapshot.undo.iter().find(|undo| undo.mutation_id == undo_of);
            if let Some(expected_revision) = handle.map(|undo| undo.expected_revision.clone()) {
                let mutation_id = app.env.ids.uuid();
                let undo = BotOpenWorkMutation::Undo { mutation_id, undo_of, expected_revision };
                send_open_work(app, &undo, false, false);
            }
        }
        BotOpenWorkAction::ViewEvidence { item_id, kind } => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.view_open_work_evidence_async(&bot_id, &item_id, &kind);
            }
        }
    }
    app.sync();
}

fn handle_bot_peer_action(app: &mut App, action: BotPeerDialogAction) {
    match action {
        BotPeerDialogAction::CancelConfirmation => {
            app.bots_ui.peers_manager.confirmation = None;
        }
        BotPeerDialogAction::ReviewApprove { peer_bot_id, peer_name } => {
            let peers = &app.bots_ui.peers_manager;
            if let (Some(settings), Some(catalog)) = (&peers.settings, &peers.catalog) {
                let request = BotPeerMutation::Approve {
                    bot_id: settings.bot_id.clone(),
                    mutation_id: app.env.ids.uuid(),
                    expected_revision: settings.revision.clone(),
                    catalog_revision: catalog.revision.clone(),
                    peer_bot_id,
                };
                app.bots_ui.peers_manager.confirmation = Some(BotPeerConfirmation { peer_name, request });
            }
        }
        BotPeerDialogAction::ConfirmMutation(request) => {
            app.bots_ui.peers_manager.confirmation = None;
            save_peer_change(app, &request, false);
        }
        BotPeerDialogAction::RetrySavedChange(request) => {
            app.bots_ui.peers_manager.confirmation = None;
            save_peer_change(app, &request, true);
        }
        BotPeerDialogAction::ReviewRevoke { pair_id, pair_revision, peer_name } => {
            let peers = &mut app.bots_ui.peers_manager;
            if let Some(settings) = &peers.settings {
                let request = BotPeerMutation::Revoke {
                    bot_id: settings.bot_id.clone(),
                    mutation_id: app.env.ids.uuid(),
                    expected_revision: settings.revision.clone(),
                    pair_id,
                    pair_revision,
                };
                peers.confirmation = Some(BotPeerConfirmation { peer_name, request });
            }
        }
        BotPeerDialogAction::EditDescription(value) => app.bots_ui.peers_manager.draft = Some(value),
        BotPeerDialogAction::ChooseCandidate(id) => app.bots_ui.peers_manager.candidate = id,
        BotPeerDialogAction::SaveDescription => {
            let peers = &app.bots_ui.peers_manager;
            if let (Some(baseline), Some(draft)) = (&peers.baseline, &peers.draft) {
                let request = BotPeerMutation::Describe {
                    bot_id: baseline.bot_id.clone(),
                    mutation_id: app.env.ids.uuid(),
                    expected_revision: baseline.revision.clone(),
                    routing_description: draft.trim().to_owned(),
                };
                save_peer_change(app, &request, false);
            }
        }
        BotPeerDialogAction::UseLatestRevision => {
            let peers = &mut app.bots_ui.peers_manager;
            if let Some(latest) = peers.conflict.take() {
                peers.baseline = Some(latest);
                peers.error = None;
            }
        }
        BotPeerDialogAction::ViewExchange(id) => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                open_peer_exchange(app, &bot_id, &id);
            }
        }
        BotPeerDialogAction::CloseExchange => app.bots_ui.peer_exchange = None,
        BotPeerDialogAction::RefreshExchange => {
            if let (Some(bot_id), Some(view)) = (app.bots_ui.active_bot_id.clone(), &mut app.bots_ui.peer_exchange) {
                view.busy = true;
                view.error = None;
                app.services.bots.view_peer_exchange_async(&bot_id, &view.exchange_id);
            }
        }
        BotPeerDialogAction::RequestStop => {
            if let Some(view) = &mut app.bots_ui.peer_exchange {
                view.confirm_stop = true;
            }
        }
        BotPeerDialogAction::CancelStop => {
            if let Some(view) = &mut app.bots_ui.peer_exchange {
                view.confirm_stop = false;
            }
        }
        BotPeerDialogAction::ConfirmStop => {
            let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
            let request = app.bots_ui.peer_exchange.as_ref().and_then(|view| view.exchange.as_ref()).map(|exchange| {
                BotPeerStopMutation {
                    bot_id,
                    exchange_id: exchange.id.clone(),
                    mutation_id: app.env.ids.uuid(),
                    expected_revision: exchange.revision.clone(),
                }
            });
            if let Some(request) = request {
                stop_peer_exchange(app, request, false);
            }
        }
        BotPeerDialogAction::RetrySavedStop(request) => stop_peer_exchange(app, request, true),
    }
    app.sync();
}

fn save_peer_change(app: &mut App, request: &BotPeerMutation, retry: bool) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    if app.bots_ui.saving.is_some() {
        return;
    }
    match serde_json::to_value(request) {
        Ok(input) => {
            let change = OutgoingChange {
                slot: ChangeSlot::PeerSettings,
                channel: "bots:peers:mutate",
                mutation_id: request.mutation_id(),
                request: input.clone(),
                input,
                part: BotPanelPart::PeerSettings,
                retry,
                editor: true,
            };
            if send_change(app, &bot_id, change) {
                app.bots_ui.peer_describes = matches!(request, BotPeerMutation::Describe { .. });
                let peers = &mut app.bots_ui.peers_manager;
                peers.busy = true;
                peers.error = None;
                peers.message = None;
            }
        }
        Err(error) => app.toast_error_now(&error.to_string(), None),
    }
}

/// Shows the host's peer settings. Text the person is still writing stays in the field.
pub(super) fn show_peer_settings(app: &mut App, latest: BotPeerSettings, described: bool) {
    let peers = &mut app.bots_ui.peers_manager;
    peers.accept_settings(latest, described);
    let draft = peers.draft.clone().unwrap_or_default();
    if app.bots_ui.peer_description.text != draft {
        app.bots_ui.peer_description = TextEdit::new(draft.as_str());
    }
}

fn open_peer_exchange(app: &mut App, bot_id: &str, exchange_id: &str) {
    app.bots_ui.peer_exchange =
        Some(BotPeerExchangeView { exchange_id: exchange_id.to_owned(), busy: true, ..Default::default() });
    app.services.bots.view_peer_exchange_async(bot_id, exchange_id);
}

fn stop_peer_exchange(app: &mut App, request: BotPeerStopMutation, retry: bool) {
    if let Some(view) = &mut app.bots_ui.peer_exchange {
        view.confirm_stop = false;
        view.busy = true;
        view.error = None;
        let bot_id = request.bot_id.clone();
        let now = app.env.clock.now_ms();
        app.services.bots.stop_peer_exchange_async(&bot_id, request, now, retry);
    }
}

/// The exchange the person opened, over whichever chat or panel it was opened from.
fn peer_exchange_view(s: &App, view: &BotPeerExchangeView) -> El {
    let (p, t, m) = kit(s);
    let on_action: aiden_feature_bots_pages::ActionCallback<App, BotPeerDialogAction> = Rc::new(handle_bot_peer_action);
    let stopped = view.exchange.as_ref().and_then(|exchange| exchange.last_stop.as_ref());
    let message = match stopped.map(|stop| stop.state.as_str()) {
        Some("stopped") => Some("The exchange stopped."),
        Some("not_running") => Some("This exchange wasn’t running."),
        Some("blocked") => Some("The computer couldn’t stop only this exchange."),
        _ => None,
    };
    let body = bot_peer_exchange_dialog::<App>(
        view.exchange.as_ref(),
        &view.saved_stops,
        view.confirm_stop,
        view.busy,
        view.error.as_deref(),
        message,
        on_action,
        &p,
        &t,
    );
    let state = DialogState::new();
    let footer = dialog_footer(
        DialogActions {
            key: "bot-peer-exchange",
            cancel_label: Some("Close"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|app: &mut App, _: &mut Tx| {
                handle_bot_peer_action(app, BotPeerDialogAction::CloseExchange);
            }),
            on_confirm: Box::new(|_: &mut App, _: &mut Tx| {}),
        },
        &state,
        &p,
        &t,
    );
    dialog(
        DialogFrame {
            key: "bot-peer-exchange",
            title: "Bot exchange",
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        body,
        Some(footer),
        |app: &mut App, _: &mut Tx| handle_bot_peer_action(app, BotPeerDialogAction::CloseExchange),
        &m,
        &p,
        &t,
    )
}

fn load_chat_places(app: &App, parts: &'static [BotPanelPart]) {
    if let Some(bot_id) = &app.bots_ui.active_bot_id {
        app.services.bots.load_panel_async(bot_id, parts);
    }
}

/// A started chat changed: the open dialog reads the Bot's list again.
pub(crate) fn started_chats_changed(app: &App) {
    if app.bots_ui.chat_places.is_some() {
        load_chat_places(app, &[BotPanelPart::StartedChats]);
    }
}

/// While one of them works, the open dialog reads the started chats every 15 seconds.
pub(super) fn refresh_started_chats(app: &mut App) {
    const EVERY_MS: i64 = 15_000;
    let working = app
        .bots_ui
        .chat_places
        .as_ref()
        .is_some_and(|dialog| dialog.started.iter().flatten().any(started_chat_working));
    let now = app.now();
    if working && now - app.bots_ui.started_chats_read_at >= EVERY_MS {
        app.bots_ui.started_chats_read_at = now;
        load_chat_places(app, &[BotPanelPart::StartedChats]);
    }
}

fn handle_chat_places_action(app: &mut App, action: BotChatPlacesAction) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let Some(dialog) = &mut app.bots_ui.chat_places else { return };
    match action {
        BotChatPlacesAction::Save(places) => {
            if !dialog.saving {
                dialog.saving = true;
                dialog.error = None;
                dialog.close_menus();
                let input = serde_json::json!({ "botId": bot_id, "places": places });
                app.services.bots.change_async(&bot_id, SET_CHAT_PLACES, input, BotPanelPart::ChatPlaces);
            }
        }
        BotChatPlacesAction::SelectCandidate(id) => dialog.select_candidate(id),
        BotChatPlacesAction::TogglePicker => dialog.toggle_picker(),
        BotChatPlacesAction::ToggleApprovalMenu(id) => dialog.toggle_approval_menu(&id),
        BotChatPlacesAction::OpenChat(chat_id) => {
            app.bots_ui.chat_places = None;
            app.navigate(Route::Chat { chat_id });
        }
        BotChatPlacesAction::StopChat(chat_id) => {
            let listed =
                dialog.started.iter().flatten().any(|chat| chat.chat_id == chat_id && started_chat_working(chat));
            if dialog.stopping.is_none() && listed {
                dialog.error = None;
                let input = serde_json::json!({ "botId": bot_id, "chatId": chat_id });
                dialog.stopping = Some(chat_id);
                app.services.bots.change_async(&bot_id, STOP_STARTED_CHAT, input, BotPanelPart::StartedChats);
            }
        }
        BotChatPlacesAction::RetryStarted => load_chat_places(app, &[BotPanelPart::StartedChats]),
        BotChatPlacesAction::RetryPlaces => load_chat_places(app, &[BotPanelPart::ChatPlaces]),
        BotChatPlacesAction::Close => app.bots_ui.chat_places = None,
    }
    app.sync();
}

/// Settles a save or stop asked for in the dialog.
fn land_chat_places_change(app: &mut App, shown: bool, channel: &str, result: Result<serde_json::Value, String>) {
    let Some(dialog) = app.bots_ui.chat_places.as_mut().filter(|_| shown) else {
        if let Err(error) = result {
            app.toast_error_now(&error, None);
        }
        return;
    };
    if channel == STOP_STARTED_CHAT {
        dialog.stopping = None;
    } else {
        dialog.saving = false;
        if result.is_ok() {
            dialog.candidate.clear();
        }
    }
    if let Err(error) = result {
        dialog.error = Some(error);
    }
}

fn chat_places_view(s: &App, state: &BotChatPlacesDialogState) -> El {
    let (p, t, m) = kit(s);
    let body = bot_chat_places_dialog::<App>(state, Rc::new(handle_chat_places_action), &p, &t);
    let dialog_state = DialogState::new();
    let footer = dialog_footer(
        DialogActions {
            key: "bot-chat-places",
            cancel_label: Some("Close"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|app: &mut App, _: &mut Tx| {
                handle_chat_places_action(app, BotChatPlacesAction::Close);
            }),
            on_confirm: Box::new(|_: &mut App, _: &mut Tx| {}),
        },
        &dialog_state,
        &p,
        &t,
    );
    let title = format!("Start chats in workspaces · {}", state.bot_name);
    dialog(
        DialogFrame {
            key: "bot-chat-places",
            title: &title,
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &dialog_state,
        body,
        Some(footer),
        |app: &mut App, _: &mut Tx| handle_chat_places_action(app, BotChatPlacesAction::Close),
        &m,
        &p,
        &t,
    )
}

/// Shows a panel tab and reads what it is about.
fn open_bot_panel(app: &mut App, tab: &str) {
    flush_memory_delete(app);
    app.bots_ui.panel_open = true;
    app.bots_ui.panel_tab = tab.to_owned();
    // Only a tab the Bot or a sign-in opens from here on brings the Browser tab back.
    app.bots_ui.browser_tab.active_tab = if tab == "browser" { BotPanelTab::Browser } else { BotPanelTab::Activity };
    match tab {
        "browser" => app.bots_ui.browser_tab.panel_open = true,
        "computer" => {
            app.bots_ui.computer_tab.panel_open = true;
            app.bots_ui.computer_tab.active_tab = BotPanelTab::Computer;
            app.bots_ui.computer_tab.saved_tab = BotPanelTab::Computer;
        }
        _ => {}
    }
    load_bot_panel(app, tab);
}

pub(super) fn load_bot_panel(app: &mut App, tab: &str) {
    if tab == "files" {
        super::files::load(app);
    }
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    if tab == "routines"
        && let Ok(Some(bot)) = app.services.bots.get_bot(&bot_id)
    {
        app.bots_ui.self_wake_ups_enabled = bot.self_wake_ups != Some(false);
    }
    if tab == "settings" {
        super::spending::load(app, &bot_id);
    }
    show_waiting_changes(app);
    app.services.bots.load_panel_async(&bot_id, BotPanelPart::of_tab(tab));
}

/// Sends one change for the open Bot; the part it belongs to is read again when it settles.
fn change_bot(app: &App, channel: &'static str, part: BotPanelPart, input: impl FnOnce(&str) -> serde_json::Value) {
    if let Some(bot_id) = &app.bots_ui.active_bot_id {
        app.services.bots.change_async(bot_id, channel, input(bot_id), part);
    }
}

fn shown_routine(app: &App, id: &str) -> Option<(String, i64)> {
    app.bots_ui.routines.iter().find(|routine| routine.id == id).map(|found| (found.bot_id.clone(), found.updated_at))
}

fn edit_bot_memory(app: &App, edit: &BotMemoryEdit) {
    change_bot(
        app,
        "bots:memory:edit",
        BotPanelPart::Memory,
        |bot_id| serde_json::json!({ "botId": bot_id, "edit": edit }),
    );
}

/// Carries out the staged delete once it can no longer be undone.
fn flush_memory_delete(app: &mut App) {
    if let Some(edit) = app.bots_ui.memory_page.flush_pending_delete() {
        edit_bot_memory(app, &edit);
    }
}

fn mutate_open_work(app: &mut App, id: &str, change: impl FnOnce(BotOpenWorkItem, String) -> BotOpenWorkMutation) {
    if let Some(item) = app.bots_ui.open_work_page.snapshot.items.iter().find(|item| item.id == id).cloned() {
        let mutation = change(item, app.env.ids.uuid());
        send_open_work(app, &mutation, false, false);
    }
}

fn save_open_work(app: &mut App, mutation: &BotOpenWorkMutation) {
    app.bots_ui.open_work_page.error = None;
    send_open_work(app, mutation, true, false);
}

/// Sends what an open editor holds. One save runs at a time, and the editor waits for it.
fn save_editor(app: &mut App, bot_id: &str, channel: &'static str, input: serde_json::Value, part: BotPanelPart) {
    if app.bots_ui.saving.is_some() {
        return;
    }
    app.bots_ui.saving = Some(channel);
    app.services.bots.change_async(bot_id, channel, input, part);
}

/// Settles a change the panel asked for. `shown` is whether its Bot is still the open one.
pub(super) fn land_change(
    app: &mut App,
    shown: bool,
    channel: &'static str,
    result: Result<serde_json::Value, String>,
) {
    if matches!(channel, SET_CHAT_PLACES | STOP_STARTED_CHAT) {
        return land_chat_places_change(app, shown, channel, result);
    }
    let saved = shown && app.bots_ui.saving == Some(channel);
    if saved {
        app.bots_ui.saving = None;
    }
    if saved && channel == "bots:peers:mutate" {
        app.bots_ui.peers_manager.busy = false;
    }
    let reply = match result {
        Ok(reply) => reply,
        Err(error) => {
            if saved {
                let ui = &mut app.bots_ui;
                match channel {
                    "bots:routines:create" | "bots:routines:update" => {
                        if let Some(editor) = &mut ui.routine_editor {
                            editor.error = Some(error.clone());
                        }
                    }
                    "bots:memory:edit" => {
                        if let Some(dialog) = &mut ui.memory_page.edit_dialog {
                            dialog.error = Some(error.clone());
                        }
                    }
                    "bots:peers:mutate" => ui.peers_manager.error = Some(error.clone()),
                    _ => {}
                }
            }
            app.toast_error_now(&error, None);
            show_waiting_changes(app);
            return;
        }
    };
    if !shown {
        return;
    }
    show_waiting_changes(app);
    let notice = match channel {
        "bots:connectorWatches:runNow" => {
            Some(if reply.get("admitted").and_then(serde_json::Value::as_bool) == Some(true) {
                "Run request confirmed. The Bot’s current limits and pause state still apply."
            } else {
                "Run was not admitted. Check the watch and Bot status before trying again."
            })
        }
        "bots:connectorWatches:setEnabled" | "bots:connectorWatches:remove" => Some("Watch change saved."),
        _ => None,
    };
    if let Some(notice) = notice {
        app.bots_ui.connector_watches.notice = Some(notice.to_owned());
    }
    if channel.starts_with("bots:eventRoutines:")
        && let Some(link) = reply.get("link").and_then(serde_json::Value::as_str)
    {
        app.bots_ui.event_routine_shown_link = Some(Some(link.to_owned()));
    }
    if !saved {
        return;
    }
    let ui = &mut app.bots_ui;
    match channel {
        "bots:routines:create" | "bots:routines:update" => {
            ui.routine_editor = None;
            ui.routine_editor_edits.sync(None);
        }
        "bots:eventRoutines:create" | "bots:eventRoutines:update" => {
            ui.event_routine_draft = None;
            ui.event_routine_edits.sync(None);
        }
        "bots:connectorWatches:create" | "bots:connectorWatches:update" => {
            ui.connector_watches.draft = None;
            ui.connector_watch_edits.sync(None);
            ui.connector_watches.notice = Some("Watch change saved.".to_owned());
        }
        "bots:memory:edit" => {
            ui.memory_page.edit_dialog = None;
            ui.memory_edits.sync(None);
        }
        "bots:openWork:mutate" => {
            ui.open_work_page.editor = None;
            ui.open_work_edits.sync(None);
        }
        "bots:peers:mutate" => {
            ui.peers_manager.candidate.clear();
            ui.peers_manager.message = Some("Bot messaging settings saved.".to_owned());
            let described = ui.peer_describes;
            if let Some(latest) =
                reply.get("snapshot").and_then(|snapshot| serde_json::from_value(snapshot.clone()).ok())
            {
                show_peer_settings(app, latest, described);
            }
        }
        _ => {}
    }
}

fn send_open_work(app: &mut App, mutation: &BotOpenWorkMutation, editor: bool, retry: bool) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let input = serde_json::json!({ "botId": bot_id, "mutation": mutation.request() });
    send_change(
        app,
        &bot_id,
        OutgoingChange {
            slot: ChangeSlot::OpenWork,
            channel: "bots:openWork:mutate",
            mutation_id: mutation.mutation_id(),
            request: serde_json::json!(mutation),
            input,
            part: BotPanelPart::OpenWork,
            retry,
            editor,
        },
    );
}

pub(super) fn open_bot_settings_panel(app: &mut App) {
    open_bot_panel(app, "settings");
    app.bots_ui.advanced_saved_notice = false;
    app.bots_ui.disable_tool_dialog_open = false;
    app.bots_ui.advanced.platform = match app.env.platform {
        aiden_core::Platform::MacOs => "darwin".to_owned(),
        aiden_core::Platform::Linux => "linux".to_owned(),
        aiden_core::Platform::Other => std::env::consts::OS.to_owned(),
    };
    load_bot_settings(app);
    app.sync();
}

/// Reads what the settings panel shows from the Bot and its access. Unsaved edits stay.
fn load_bot_settings(app: &mut App) {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return };
    let bot = match app.services.bots.get_bot(&bot_id) {
        Ok(Some(bot)) => bot,
        Ok(None) => return,
        Err(error) => {
            app.bots_ui.advanced.error = Some(error);
            return;
        }
    };
    show_bot_settings(app, &bot);
    let runtime = Arc::clone(&app.services.bots.runtime);
    app.bots_ui.advanced.global_bot_messaging_enabled = super::tools::bots_may_message(&app.services.stores);
    let choice = runtime.app_service.model_selection(DESKTOP_AUDIENCE_ID, &bot_id).ok().flatten();
    app.bots_ui.photo_model_choice = runtime
        .capability_store
        .get_bot_vision_model_authority(&bot_id)
        .ok()
        .flatten()
        .map(|stored| (stored.selection.provider_id, stored.selection.model_id));
    let state = &mut app.bots_ui.advanced;
    state.saved_model_id = String::new();
    state.saved_model_label = "Choose a model".to_owned();
    state.saved_model_supports_images = true;
    state.supported_thinking_levels = None;
    if let Some((provider_id, model_id)) = &choice {
        state.saved_model_id.clone_from(model_id);
        if let Ok(snapshot) = runtime.capability_catalog_snapshot()
            && let Some(model) = snapshot
                .catalog
                .providers
                .iter()
                .find(|provider| &provider.id == provider_id)
                .and_then(|provider| provider.models.iter().find(|model| &model.id == model_id))
        {
            state.saved_model_label.clone_from(&model.label);
            state.saved_model_supports_images = model.supports_images != Some(false);
        }
        state.supported_thinking_levels = runtime
            .app_service
            .model_thinking_levels(DESKTOP_AUDIENCE_ID, Some(&bot_id), provider_id, model_id)
            .ok()
            .flatten()
            .and_then(|levels| serde_json::from_value(serde_json::json!(levels)).ok())
            .filter(|levels: &Vec<BotRoutineThinkingLevel>| !levels.is_empty());
    }
    app.bots_ui.model_choice = choice;
}

/// Shows a saved Bot's own settings.
fn show_bot_settings(app: &mut App, bot: &BotDefinition) {
    let interruptions = bot.interruptions.clone().unwrap_or_else(aiden_bots::types::default_bot_interruptions);
    let ui = &mut app.bots_ui;
    if bot.id == ui.chat_pane.bot_id {
        ui.chat_pane.bot_name.clone_from(&bot.name);
        ui.chat_header.bot_name.clone_from(&bot.name);
    }
    let state = &mut ui.advanced;
    state.saved_name.clone_from(&bot.name);
    state.saved_description.clone_from(&bot.description);
    state.saved_thinking_level = bot
        .thinking_level
        .and_then(|level| serde_json::from_value(serde_json::json!(level)).ok())
        .unwrap_or(BotRoutineThinkingLevel::Off);
    state.accepts_bot_messages = bot.accepts_bot_messages != Some(false);
    state.messages_other_bots = bot.messages_other_bots != Some(false);
    state.interruptions = BotInterruptions {
        quiet_hours: aiden_feature_bots_pages::interruptions_page::BotQuietHours {
            enabled: interruptions.quiet_hours.enabled,
            start: interruptions.quiet_hours.start,
            end: interruptions.quiet_hours.end,
        },
        daily_limit: interruptions.daily_limit,
    };
    if !state.renaming {
        ui.advanced_edits.sync(&ui.advanced);
    }
}

/// Saves part of the open Bot's settings and shows what was saved.
fn update_open_bot(app: &mut App, change: impl FnOnce(&mut aiden_bots::types::BotUpdateInput)) -> Result<(), String> {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return Ok(()) };
    let saved = app.services.bots.update_bot(&bot_id, change)?;
    show_bot_settings(app, &saved);
    Ok(())
}

fn save_interruptions(app: &mut App, next: &BotInterruptions) {
    let interruptions = aiden_bots::types::BotInterruptions {
        quiet_hours: aiden_bots::types::BotQuietHours {
            enabled: next.quiet_hours.enabled,
            start: next.quiet_hours.start.clone(),
            end: next.quiet_hours.end.clone(),
        },
        daily_limit: next.daily_limit,
    };
    if let Err(error) = update_open_bot(app, |input| input.interruptions = Some(interruptions)) {
        app.toast_error_now(&error, None);
    }
}

/// Saves the waiting edits. Each clears only once its own write lands, so a failed Save can be
/// tried again.
fn save_bot_settings(app: &mut App) -> Result<(), String> {
    app.bots_ui.advanced.validate_save()?;
    let disabled = app.bots_ui.advanced.draft.disabled_tools.clone();
    if !disabled.is_empty() {
        save_bot_access(app, None, None, &disabled)?;
        app.bots_ui.advanced.draft.disabled_tools.clear();
    }
    let draft = app.bots_ui.advanced.draft.clone();
    if draft.name.is_some() || draft.description.is_some() || draft.thinking_level.is_some() {
        let thinking = match draft.thinking_level {
            Some(level) => Some(serde_json::from_value(serde_json::json!(level)).map_err(|error| error.to_string())?),
            None => None,
        };
        update_open_bot(app, |input| {
            if let Some(name) = &draft.name {
                input.name = name.trim().to_owned();
            }
            if let Some(description) = &draft.description {
                let description = description.trim();
                input.description = (!description.is_empty()).then(|| description.to_owned());
            }
            if thinking.is_some() {
                input.thinking_level = thinking;
            }
        })?;
    }
    app.bots_ui.advanced.draft = UnsavedBotSettingsDraft::default();
    app.bots_ui.advanced_edits.sync(&app.bots_ui.advanced);
    Ok(())
}

fn handle_bot_advanced_action(app: &mut App, action: BotAdvancedAction) {
    match action {
        BotAdvancedAction::DisableTool(tool) => {
            if !app.bots_ui.advanced.draft.disabled_tools.contains(&tool) {
                app.bots_ui.advanced.draft.disabled_tools.push(tool);
            }
            app.bots_ui.advanced_saved_notice = false;
        }
        BotAdvancedAction::EnableTool(tool) => {
            app.bots_ui.advanced.draft.disabled_tools.retain(|t| t != &tool);
            app.bots_ui.advanced_saved_notice = false;
        }
        BotAdvancedAction::Revert => {
            app.bots_ui.advanced.revert();
            app.bots_ui.advanced_edits.sync(&app.bots_ui.advanced);
            app.bots_ui.advanced_saved_notice = false;
        }
        BotAdvancedAction::OpenApprovalsSettings => {
            app.navigate(Route::Settings { section: Some("approvals".to_owned()) });
        }
        BotAdvancedAction::OpenChatPlaces => {
            app.bots_ui.chat_places = Some(BotChatPlacesDialogState {
                bot_name: app.bots_ui.advanced.saved_name.clone(),
                view: app.bots_ui.chat_places_view.clone(),
                ..Default::default()
            });
            app.bots_ui.started_chats_read_at = app.now();
            load_chat_places(app, &[BotPanelPart::ChatPlaces, BotPanelPart::StartedChats]);
        }
        BotAdvancedAction::Save => {
            match save_bot_settings(app) {
                Ok(()) => {
                    app.bots_ui.advanced.error = None;
                    app.bots_ui.advanced_saved_notice = true;
                }
                // The unsaved change stays, so it can be tried again.
                Err(error) => {
                    app.bots_ui.advanced_saved_notice = false;
                    app.bots_ui.advanced.error = Some(error.clone());
                    app.toast_error_now(&error, None);
                }
            }
        }
        BotAdvancedAction::StartRename => {
            let state = &mut app.bots_ui.advanced;
            state.rename_input = state.display_name().to_owned();
            state.renaming = true;
            app.bots_ui.advanced_edits.name = TextEdit::new(app.bots_ui.advanced.rename_input.as_str());
        }
        BotAdvancedAction::EditName(name) => app.bots_ui.advanced.rename_input = name,
        BotAdvancedAction::CommitRename => {
            let state = &mut app.bots_ui.advanced;
            let name = state.rename_input.trim().to_owned();
            if name.is_empty() {
                state.error = Some("A Bot needs a name.".to_owned());
            } else {
                state.renaming = false;
                state.error = None;
                state.draft.name = (name != state.saved_name).then_some(name);
            }
            app.bots_ui.advanced_saved_notice = false;
        }
        BotAdvancedAction::CancelRename => {
            app.bots_ui.advanced.renaming = false;
            app.bots_ui.advanced.rename_input.clear();
        }
        BotAdvancedAction::EditSubtitle(subtitle) => {
            let state = &mut app.bots_ui.advanced;
            let changed = subtitle != state.saved_description.as_deref().unwrap_or_default();
            state.draft.description = changed.then_some(subtitle);
            app.bots_ui.advanced_saved_notice = false;
        }
        BotAdvancedAction::SetThinking(level) => {
            let state = &mut app.bots_ui.advanced;
            state.draft.thinking_level = (level != state.saved_thinking_level).then_some(level);
            app.bots_ui.advanced_saved_notice = false;
        }
        BotAdvancedAction::OpenModelPicker | BotAdvancedAction::OpenPhotoModelPicker => {
            app.bots_ui.picking_photo_model = action == BotAdvancedAction::OpenPhotoModelPicker;
            app.bots_ui.model_picker.set_open(true);
        }
        BotAdvancedAction::ToggleNotifications(on) => {
            let state = &mut app.bots_ui.advanced;
            let mut next = state.interruptions.clone();
            if on {
                // Turning them back on brings back the limit they were turned off with.
                next.daily_limit = match state.remembered_daily_limit {
                    0 => BotInterruptions::default().daily_limit,
                    limit => limit,
                };
            } else {
                state.remembered_daily_limit = next.daily_limit;
                next.daily_limit = 0;
            }
            save_interruptions(app, &next);
        }
        BotAdvancedAction::OpenQuietHours => {
            app.bots_ui.quiet_hours_edits = BotInterruptionsEdits::from_value(&app.bots_ui.advanced.interruptions);
            app.bots_ui.quiet_hours_open = true;
        }
        BotAdvancedAction::ToggleBotMessaging(on) => {
            let saved = update_open_bot(app, |input| {
                input.accepts_bot_messages = Some(on);
                input.messages_other_bots = Some(on);
            });
            if let Err(error) = saved {
                app.toast_error_now(&error, None);
            }
        }
        BotAdvancedAction::ResetDefaultLook => {
            let saved = update_open_bot(app, |input| input.avatar = aiden_bots::types::DEFAULT_BOT_AVATAR);
            if let Err(error) = saved {
                app.toast_error_now(&error, None);
            }
        }
    }
    app.sync();
}

/// The widest file access a Custom Bot can name: the whole computer when offered, else its own
/// folder with the approved locations. The two can't be combined.
fn widest_file_scopes(scopes: &[BotFileScopeOption]) -> Vec<String> {
    let offered = |kind: BotFileScopeKind| {
        scopes.iter().filter(move |scope| scope.available && scope.kind == kind).map(|scope| scope.id.clone())
    };
    if let Some(whole) = offered(BotFileScopeKind::FullMac).next() {
        return vec![whole];
    }
    match offered(BotFileScopeKind::BotHome).next() {
        Some(home) => std::iter::once(home).chain(offered(BotFileScopeKind::ApprovedLocation)).collect(),
        None => Vec::new(),
    }
}

/// Saves the Bot's access: `model` or its own, `photo_model` or the saved one, and its grants minus
/// the tools in `disabled`.
fn save_bot_access(
    app: &mut App,
    model: Option<(String, String)>,
    photo_model: Option<(String, String)>,
    disabled: &[String],
) -> Result<(), String> {
    let Some(bot_id) = app.bots_ui.active_bot_id.clone() else { return Ok(()) };
    let runtime = &app.services.bots.runtime;
    let policy = runtime.capability_store.get_bot_policy(&bot_id).map_err(|e| e.to_string())?;
    let catalog = runtime.capability_catalog_snapshot()?.catalog;
    let saved_model = runtime.app_service.model_selection(DESKTOP_AUDIENCE_ID, &bot_id).map_err(|e| e.to_string())?;
    let (provider_id, model_id) = model.or(saved_model).ok_or("Choose a model for this Bot first.")?;
    let turned_off = |tool: &str| disabled.iter().any(|name| name == tool);
    let full = policy.access_mode == "full";
    let web_search = runtime.capability_store.get_bot_web_search_enabled(&bot_id).map_err(|e| e.to_string())?;
    // An Everything Bot without web search is still an Everything Bot.
    let only_web_search = full && disabled.iter().all(|name| name == "Web search");
    // Otherwise it becomes a Custom Bot with every other tool on and the widest files it can name,
    // so turning a tool off only ever narrows what it can reach.
    let mut custom = policy.custom.unwrap_or_else(|| {
        let offered = |options: &[BotCapabilityOption]| -> Vec<String> {
            options.iter().filter(|option| option.available).map(|option| option.id.clone()).collect()
        };
        BotCustomSelection {
            provider_id: String::new(),
            model_id: String::new(),
            shell_enabled: catalog.shell_available,
            file_scope_ids: widest_file_scopes(&catalog.file_scopes),
            connection_ids: offered(&catalog.connections),
            skill_ids: offered(&catalog.skills),
            other_capability_ids: offered(&catalog.other_capabilities),
        }
    });
    custom.provider_id.clone_from(&provider_id);
    custom.model_id.clone_from(&model_id);
    if turned_off("Run commands") {
        custom.shell_enabled = false;
    }
    for (tool, label) in [("Web search", "web search"), ("Browser", "browser")] {
        if turned_off(tool) {
            let ids: Vec<&str> = catalog
                .other_capabilities
                .iter()
                .filter(|capability| capability.label.to_lowercase().contains(label))
                .map(|capability| capability.id.as_str())
                .collect();
            custom.other_capability_ids.retain(|id| !ids.contains(&id.as_str()));
        }
    }
    let record = RecordedBotAccessUpdate {
        bot_id: bot_id.clone(),
        expected_revision: policy.revision.clone(),
        access_mode: if only_web_search { "full" } else { "custom" }.to_owned(),
        provider_id: provider_id.clone(),
        model_id: model_id.clone(),
        shell_enabled: custom.shell_enabled,
        file_scope_ids: custom.file_scope_ids.clone(),
        connection_ids: custom.connection_ids.clone(),
        skill_ids: custom.skill_ids.clone(),
        other_capability_ids: custom.other_capability_ids.clone(),
    };
    runtime
        .app_service
        .update_bot_access(&UpdateBotAccessInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id,
            expected_revision: policy.revision,
            refuse_drifted_grants: None,
            no_wider_than_full: full,
            access: AppBotAccessUpdate {
                access_mode: record.access_mode.clone(),
                catalog_revision: catalog.revision,
                confirmed_foreground: only_web_search.then_some(true),
                web_search_enabled: only_web_search.then_some(web_search && !turned_off("Web search")),
                provider_id: only_web_search.then_some(provider_id),
                model_id: only_web_search.then_some(model_id),
                custom: (!only_web_search).then_some(custom),
                vision_model: photo_model, // none keeps the saved one
            },
        })
        .map_err(|e| e.to_string())?;
    app.bots_ui.recorded_access_updates.push(record);
    Ok(())
}

/// The text files of a send, as the words Bots read them in.
fn text_files_body(attachments: &[BotChatAttachment]) -> Result<String, String> {
    let files = attachments
        .iter()
        .filter(|attachment| !attachment.mime_type.starts_with("image/"))
        .map(|attachment| match &attachment.path {
            Some(path) => crate::attachment_intake::read_attachment(std::path::Path::new(path)),
            None => Err(format!("Couldn’t read {}.", attachment.name)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(aiden_shared::attachment_contract::text_attachment_body(&files))
}

/// Opens the file dialog the Bot composer asked for, and drains settled remote Bot peer events.
pub(super) fn pick_bot_files(app: &mut App, tx: &mut Tx) {
    if poll_remote_bot(app, tx) {
        app.bots_ui.remote_bot_transport.dirty = true;
    }
    if let Some((host_id, bot_id)) = app.bots_ui.pick_remote_files_for.take() {
        tx.open_files(
            rune::FileDialogOptions { title: "Attach files".to_owned(), ..rune::FileDialogOptions::default() },
            move |app: &mut App, result: rune::FileDialogFilesResult, _tx: &mut Tx| {
                let Ok(Some(paths)) = result else { return };
                attach_remote_bot_files(app, &host_id, &bot_id, &paths);
            },
        );
    }
    let Some(bot_id) = app.bots_ui.pick_files_for.take() else { return };
    tx.open_files(
        rune::FileDialogOptions { title: "Attach files".to_owned(), ..rune::FileDialogOptions::default() },
        move |app: &mut App, result: rune::FileDialogFilesResult, _tx: &mut Tx| {
            let Ok(Some(paths)) = result else { return };
            attach_bot_files(app, &bot_id, &paths);
        },
    );
}

/// Adds picked files to the open paired-computer Bot chat using the shared attachment reader.
pub(super) fn attach_remote_bot_files(app: &mut App, host_id: &str, bot_id: &str, paths: &[PathBuf]) {
    let mut incoming = Vec::new();
    for path in paths {
        match crate::attachment_intake::read_attachment(path) {
            Ok(file) => {
                let kind = if file.kind == aiden_protocol::AttachmentKind::Image { "image" } else { "text" };
                let data = match file.kind {
                    aiden_protocol::AttachmentKind::Image => file.data.unwrap_or_default(),
                    aiden_protocol::AttachmentKind::Text => file.text.map(|t| t.to_string()).unwrap_or_default(),
                };
                incoming.push(RemoteBotAttachment {
                    name: file.name.to_string(),
                    mime_type: file.mime_type,
                    kind: kind.to_owned(),
                    data,
                });
            }
            Err(error) => app.toast_error_now(&error, None),
        }
    }
    if incoming.is_empty() {
        return;
    }
    if let Some(active) = app
        .bots_ui
        .remote_bot
        .as_mut()
        .filter(|active| active.state.host_id == host_id && active.state.bot_id == bot_id)
    {
        active.state.add_attachments(incoming);
        save_remote_bot_draft(
            &mut app.bots_ui.remote_drafts,
            &mut app.bots_ui.remote_staged_attachments,
            host_id,
            bot_id,
            &active.state.draft,
            &active.state.attachments,
            app.env.clock.now_ms(),
        );
    }
    show_remote_bot_notices(app);
    app.sync();
}

/// Opens the file dialog "Choose photo" asked for.
pub(super) fn pick_bot_photo(app: &mut App, tx: &mut Tx) {
    let Some(bot_id) = app.bots_ui.pick_photo_for.take() else { return };
    tx.open_files(
        rune::FileDialogOptions { title: "Choose photo".to_owned(), ..rune::FileDialogOptions::default() },
        move |app: &mut App, result: rune::FileDialogFilesResult, _tx: &mut Tx| {
            if let Ok(Some(paths)) = result
                && let Some(path) = paths.first()
            {
                use_bot_photo(app, &bot_id, path);
            }
        },
    );
}

/// Gives the Bot the photo the person picked for it.
pub(super) fn use_bot_photo(app: &mut App, bot_id: &str, path: &std::path::Path) {
    if app.bots_ui.active_bot_id.as_deref() != Some(bot_id) {
        return;
    }
    let most = aiden_feature_bots::bot_profile_photo::BOT_AVATAR_SOURCE_MAX_BYTES as u64;
    if std::fs::metadata(path).is_ok_and(|file| file.len() > most) {
        app.toast_error_now("Choose a photo smaller than 4 MB.", None);
        return;
    }
    let Ok(bytes) = std::fs::read(path) else {
        app.toast_error_now("Aiden couldn’t read that photo.", None);
        return;
    };
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let kind = aiden_feature_bots::bot_profile_photo::sniff_avatar_mime(&bytes);
    choose_photo(app, ChosenPhotoFile::new(name, kind.map_or("", |kind| kind.as_str()), bytes));
    app.sync();
}

/// Adds the files the person picked to the composer of the Bot they picked them for.
pub(super) fn attach_bot_files(app: &mut App, bot_id: &str, paths: &[PathBuf]) {
    if app.bots_ui.chat_pane.bot_id != bot_id {
        return;
    }
    for path in paths {
        match crate::attachment_intake::read_attachment(path) {
            Ok(file) => {
                let id = format!("attachment-{}", app.env.ids.uuid());
                app.bots_ui.chat_pane.add_attachment(BotChatAttachment {
                    id,
                    name: file.name.to_string(),
                    mime_type: file.mime_type,
                    path: Some(path.to_string_lossy().into_owned()),
                    data: file.data,
                });
            }
            Err(error) => app.toast_error_now(&error, None),
        }
    }
    app.sync();
}

/// Reads the composer's photos for a send.
fn read_attachments(attachments: &[BotChatAttachment]) -> Result<Vec<BotInputAttachment>, String> {
    use base64::Engine as _;
    attachments
        .iter()
        .filter(|attachment| attachment.mime_type.starts_with("image/"))
        .map(|attachment| {
            let data = match (&attachment.data, &attachment.path) {
                (Some(data), _) => data.clone(),
                (None, Some(path)) => {
                    let bytes = std::fs::read(path).map_err(|_| format!("Couldn’t read {}.", attachment.name))?;
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                }
                (None, None) => return Err(format!("Couldn’t read {}.", attachment.name)),
            };
            Ok(BotInputAttachment { mime_type: attachment.mime_type.clone(), data })
        })
        .collect()
}

fn handle_bot_pane_action(app: &mut App, action: BotChatPaneAction) {
    let effects = app.bots_ui.chat_pane.dispatch(action, &mut app.bots_ui.chat_edits);
    run_effects(app, effects);
    app.sync();
}

fn question_answer(response: &BotQuestionResponse) -> aiden_json::Value {
    let answers: Vec<serde_json::Value> = response.answers.iter().map(|answer| answer.to_wire()).collect();
    let wire = serde_json::json!({
        "version": response.version,
        "promptId": response.prompt_id,
        "cancelled": response.cancelled,
        "answers": answers,
    });
    aiden_json::parse(&wire.to_string()).unwrap_or(aiden_json::Value::Null)
}

fn respond_plan(app: &App, bot_id: &str, plan_id: &str, decision: &str) -> Result<String, String> {
    let decision = match decision {
        "approve" => BotPlanDecision::Approve,
        "not_now" => BotPlanDecision::NotNow,
        "stop" => BotPlanDecision::Stop,
        _ => return Err("That answer could not be sent. Please try again.".to_owned()),
    };
    let outcome = app.services.bots.runtime.plans.respond(bot_id, plan_id, decision).wait();
    match outcome {
        Ok(BotPlanRespondOutcome::Done) => Ok("done".to_owned()),
        Ok(BotPlanRespondOutcome::NotWaiting) => Ok("not_waiting".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// Carries out what the chat asked for. Anything this build has no service for says so.
pub(super) fn run_effects(app: &mut App, effects: Vec<BotChatEffect>) {
    // One card can answer several identical waits; the chat hears about them together.
    let (mut answered_waits, mut answers) = (Vec::new(), Vec::new());
    for effect in effects {
        match effect {
            BotChatEffect::Send { bot_id, request_id, text, when_busy, photos } => {
                let files = app.bots_ui.chat_pane.sending_attachments.get(&request_id).cloned().unwrap_or_default();
                let expected_images = files.iter().filter(|file| file.mime_type.starts_with("image/")).count();
                match read_attachments(&files).and_then(|attachments| {
                    if files.len() != photos || attachments.len() != expected_images {
                        return Err("The attached photo is no longer available. Attach it again and resend.".to_owned());
                    }
                    Ok((attachments, text_files_body(&files)?))
                }) {
                    Ok((attachments, files)) => app.services.bots.send_message_async(
                        &bot_id,
                        BotChatMessage {
                            text: format!("{text}{files}"),
                            attachments,
                            request_id: Some(request_id),
                            when_busy: when_busy.map(|mode| {
                                match mode {
                                    BusySendMode::Steer => "steer",
                                    BusySendMode::Queue => "queue",
                                }
                                .to_owned()
                            }),
                        },
                    ),
                    Err(error) => app.bots_ui.chat_pane.on_send_failed(&request_id, &error),
                }
            }
            BotChatEffect::Stop { bot_id } => app.services.bots.stop_bot_async(&bot_id),
            BotChatEffect::ResumeStatus { bot_id, submission_id, token, request_id } => {
                app.services.bots.resume_status_async(&bot_id, submission_id, token, request_id);
            }
            BotChatEffect::Resume { bot_id, request_id, acknowledgement, .. } => app.services.bots.resume_bot_async(
                &bot_id,
                request_id,
                BotResumeOperationOptions {
                    acknowledge_unknown_cost: acknowledgement.acknowledge_unknown_cost,
                    expected_submission_id: acknowledgement.expected_submission_id,
                    expected_cost_receipt_id: acknowledgement.expected_cost_receipt_id,
                },
            ),
            BotChatEffect::Dismiss { bot_id, request_id } => app.services.bots.dismiss_bot_async(&bot_id, request_id),
            BotChatEffect::UnpauseBot { bot_id } => app.services.bots.unpause_bot_async(&bot_id),
            BotChatEffect::WithdrawQueued { bot_id, submission_id } => {
                app.services.bots.withdraw_async(&bot_id, submission_id);
            }
            BotChatEffect::CopyText { text } | BotChatEffect::CopyToClipboard { text } => {
                app.bots_ui.copy_next = Some(text);
            }
            BotChatEffect::SubscribeLive { bot_id } => app.services.bots.watch_bot(&bot_id),
            BotChatEffect::MarkViewed { bot_id, .. } => app.bots_ui.mark_bot_reply_seen(&bot_id),
            BotChatEffect::OpenBotSettings { .. } => {
                open_bot_settings_panel(app);
            }
            BotChatEffect::OpenBotPanel { path: Some(path), .. } => {
                super::files::open_file(app, &path);
                open_bot_panel(app, "files");
            }
            BotChatEffect::OpenBotPanel { tab, .. } => {
                open_bot_panel(app, &tab);
            }
            BotChatEffect::OpenSettings { section } => {
                app.navigate(Route::Settings { section: Some(section) });
            }
            BotChatEffect::Approve { wait_id, decision, scope, .. } => {
                let answered = app.services.bots.runtime.approvals.decide(&wait_id, &decision, scope.as_deref(), None);
                answered_waits.push(wait_id);
                answers.push(Ok(answered));
            }
            BotChatEffect::AnswerHandoff { bot_id, wait_id, outcome, note } => {
                let answer = serde_json::json!({ "outcome": outcome, "note": note });
                let result = app.services.bots.runtime.handoffs.answer(&bot_id, &wait_id, &answer);
                let (answered, error) = match result {
                    BotHandoffAnswerOutcome::Answered => (true, None),
                    BotHandoffAnswerOutcome::NotWaiting => (false, None),
                    BotHandoffAnswerOutcome::Invalid => (false, Some("That answer doesn’t match the card.")),
                };
                app.bots_ui.chat_pane.on_handoff_answer(&wait_id, &outcome, note.as_deref(), answered, error);
            }
            BotChatEffect::OpenHandoff { bot_id, wait_id } => {
                app.services.bots.open_handoff_async(&bot_id, &wait_id);
            }
            BotChatEffect::OpenHandoffPage { url } => {
                if let Err(error) = app.env.opener.open(OpenRequest::Url(url)) {
                    app.toast_error_now(&error, None);
                }
            }
            BotChatEffect::AddConnection { bot_id, plugin_id } => {
                let granted = app.services.bots.runtime.connect_cards().grant(&bot_id, &plugin_id);
                if granted.is_ok() {
                    app.services.bots.runtime.services.announce_settings_change(&bot_id);
                    app.services.bots.refresh_live_async(&bot_id);
                }
                app.bots_ui.chat_pane.on_connection_result(granted);
            }
            BotChatEffect::DismissConnection { bot_id, plugin_id } => {
                let dismissed = app.services.bots.runtime.connect_cards().dismiss(&bot_id, &plugin_id);
                if dismissed.is_ok() {
                    app.services.bots.refresh_live_async(&bot_id);
                }
                app.bots_ui.chat_pane.on_connection_result(dismissed);
            }
            BotChatEffect::AnswerAccess { bot_id, wait_id, choice } => {
                app.services.bots.answer_access_async(&bot_id, wait_id, choice);
            }
            BotChatEffect::AnswerQuestion { bot_id, wait_id, response } => {
                let answer = question_answer(&response);
                let outcome = app.services.bots.runtime.questions.answer(&bot_id, &wait_id, &answer);
                app.bots_ui.chat_pane.on_question_answer(outcome == BotQuestionAnswerOutcome::Answered, None);
            }
            BotChatEffect::RespondPlan { bot_id, plan_id, decision } => {
                let result = respond_plan(app, &bot_id, &plan_id, &decision);
                app.bots_ui.chat_pane.on_plan_answer(&plan_id, &decision, result);
            }
            BotChatEffect::AnswerCard { bot_id, card, decision } => {
                app.services.bots.answer_card_async(&bot_id, card, decision);
            }
            BotChatEffect::AnswerIssue { bot_id, issue_id, action } => {
                app.services.bots.act_on_issue_async(&bot_id, issue_id, action);
            }
            BotChatEffect::RespondProposal { bot_id, proposal_id, decision, reason } => {
                app.services.bots.respond_proposal_async(&bot_id, proposal_id, decision, reason);
            }
            BotChatEffect::AllowMoreSpending { bot_id } => super::chat_sync::allow_more_spending(app, &bot_id),
            BotChatEffect::RetryUsageLimit { bot_id } => {
                app.services.limits.retry_now_for(&UsageOwner::Bot(bot_id));
            }
            BotChatEffect::PickAttachments { bot_id } => app.bots_ui.pick_files_for = Some(bot_id),
            BotChatEffect::SetApprovalMode { mode } => {
                match app.services.settings.set(&aiden_json::json!({ "approvalMode": mode.as_str() })) {
                    Ok(_) => app.reload_settings(),
                    Err(error) => {
                        // The saved mode is shown again when the chat's details are next read.
                        app.bots_ui.chat_pane.approval_mode_changed = None;
                        app.bots_ui.chat_details_read = None;
                        app.toast_error_now("The approval mode could not be changed.", Some(&error.to_string()));
                    }
                }
            }
            BotChatEffect::ViewExchange { bot_id, exchange_id } => open_peer_exchange(app, &bot_id, &exchange_id),
            BotChatEffect::StartVoiceInput { bot_id } => super::chat_sync::start_voice(app, &bot_id),
            BotChatEffect::StopVoiceInput { .. } => super::chat_sync::stop_voice(app),
            BotChatEffect::EditHeldInstructions { bot_id, change_id, instructions } => {
                let edit = TextEdit::new(instructions.as_str());
                app.bots_ui.held_instructions =
                    Some(HeldInstructionsEdit { bot_id, change_id, edit, focused: false, error: None });
            }
            BotChatEffect::Connect { plugin_id, .. } => {
                app.bots_ui.chat_pane.on_connection_result(Ok(()));
                open_connection_setup(app, &plugin_id);
            }
            BotChatEffect::PreviewImage { id, name, data, .. } => {
                use base64::Engine as _;
                let shown = app.bots_ui.chat_pane.shared_images.get(&id).cloned().or_else(|| {
                    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
                    Some(app.shell_cores.image_cache.load(bytes))
                });
                match shown {
                    Some(image) => app.bots_ui.image_preview = Some((name, image)),
                    None => app.toast_error_now("This image could not be shown.", None),
                }
            }
        }
    }
    if !answered_waits.is_empty() {
        app.bots_ui.chat_pane.on_approve_results(&answered_waits, answers);
    }
}

/// Lands the answer to a suggested routine, with the link of one that starts from a link.
pub(super) fn land_proposal(
    app: &mut App,
    shown: bool,
    proposal_id: &str,
    decision: &str,
    reason: Option<&str>,
    result: Result<serde_json::Value, String>,
) {
    let field =
        |reply: &serde_json::Value, key: &str| reply.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
    if !shown {
        // The chat reads its card again when it opens; only a refusal needs saying.
        if let Err(error) = result {
            app.toast_error_now(&error, None);
        }
        return;
    }
    let pane = &mut app.bots_ui.chat_pane;
    match result {
        Ok(reply) => {
            let Some(status) = field(&reply, "status") else {
                let unconfirmed = Some(super::panel::UNCONFIRMED_ANSWER.to_owned());
                pane.on_proposal_result(proposal_id, decision, reason, None, None, unconfirmed);
                return;
            };
            pane.on_proposal_result(proposal_id, decision, reason, Some(status), field(&reply, "routineId"), None);
            if let Some(link) = field(&reply, "link") {
                // The link is shown once, where the Bot's event routines are.
                open_bot_panel(app, "routines");
                app.bots_ui.event_routine_shown_link = Some(Some(link));
            }
        }
        Err(error) if reason.is_some() => pane.on_proposal_why_not(proposal_id, Err(error)),
        Err(error) => pane.on_proposal_result(proposal_id, decision, reason, None, None, Some(error)),
    }
}

fn save_held_instructions(app: &mut App) {
    let Some(held) = app.bots_ui.held_instructions.clone() else { return };
    let text = held.edit.text.clone();
    match app.services.bots.update_bot(&held.bot_id, |input| input.instructions = text) {
        Ok(_) => {
            app.bots_ui.held_instructions = None;
            let card = BotCard::Settings { change_id: held.change_id };
            app.services.bots.answer_card_async(&held.bot_id, card, "edited".to_owned());
        }
        Err(error) => {
            if let Some(held) = &mut app.bots_ui.held_instructions {
                held.error = Some(error);
            }
        }
    }
    app.sync();
}

fn held_instructions_edit(app: &mut App) -> &mut TextEdit {
    &mut app
        .bots_ui
        .held_instructions
        .get_or_insert_with(|| HeldInstructionsEdit {
            bot_id: String::new(),
            change_id: String::new(),
            edit: TextEdit::new(""),
            focused: false,
            error: None,
        })
        .edit
}

fn held_instructions_dialog(s: &App, held: &HeldInstructionsEdit) -> El {
    let (p, t, m) = kit(s);
    let state = DialogState::new();
    let mut body = col().w_full().gap(8.0).child(textarea::<App>(
        "bot-held-instructions",
        "Instructions",
        &held.edit,
        held_instructions_edit,
        "",
        (held.error.is_some(), false),
        Density::Default,
        Focus {
            focused: held.focused,
            set: |app: &mut App, on| {
                if let Some(held) = &mut app.bots_ui.held_instructions {
                    held.focused = on;
                }
            },
        },
        &p,
        &t,
    ));
    if let Some(error) = &held.error {
        body = body.child(
            el().key("bot-held-instructions-error")
                .role("alert")
                .child(text(error.clone()).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink)),
        );
    }
    let footer = dialog_footer(
        DialogActions {
            key: "bot-held-instructions",
            cancel_label: None,
            confirm_label: Some("Save"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|app: &mut App, _: &mut Tx| app.bots_ui.held_instructions = None),
            on_confirm: Box::new(|app: &mut App, _: &mut Tx| save_held_instructions(app)),
        },
        &state,
        &p,
        &t,
    );
    dialog(
        DialogFrame {
            key: "bot-held-instructions-dialog",
            title: "Edit instructions",
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        body,
        Some(footer),
        |app: &mut App, _: &mut Tx| app.bots_ui.held_instructions = None,
        &m,
        &p,
        &t,
    )
}

/// A shared image at its natural size, up to what the dialog has room for.
fn image_preview_dialog(s: &App, name: &str, image: &rune::Image) -> El {
    let (p, t, m) = kit(s);
    let viewport = s.viewport();
    let max_w = (DialogSize::Full.width(viewport.0) - 64.0).max(0.0);
    let max_h = (viewport.1 * 0.94 - 160.0).max(0.0);
    let mut picture = el()
        .key("bot-image-full")
        .role("image")
        .label(name.to_owned())
        .squircle(aiden_theme::generated::RADII.card)
        .pixels(image.pixels());
    if let Some([w, h]) = image.size() {
        let (w, h) = ((w as f32).max(1.0), (h as f32).max(1.0));
        let scale = (max_w / w).min(max_h / h).min(1.0);
        picture = picture.w(w * scale).h(h * scale);
    }
    dialog(
        DialogFrame {
            key: "bot-image-preview",
            title: name,
            description: None,
            size: DialogSize::Full,
            layer: DialogLayer::Modal,
            viewport,
        },
        &DialogState::new(),
        col().w_full().h_full().min_h(0.0).items_center().justify_center().child(picture),
        None,
        |app: &mut App, _: &mut Tx| app.bots_ui.image_preview = None,
        &m,
        &p,
        &t,
    )
}

fn handle_bot_pane_text(app: &mut App, text: BotPaneText) {
    if let BotPaneText::Composer(val) = text {
        app.bots_ui.composer_slash_selected = 0;
        if app.bots_ui.composer_slash_dismissed.as_deref() != Some(val.as_str()) {
            app.bots_ui.composer_slash_dismissed = None;
        }
        app.bots_ui.chat_pane.draft = val;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BotSlashAction {
    OpenPanel(&'static str),
    TogglePin,
    Pause,
    Resume,
    ToggleModeBar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BotSlashCommand {
    name: &'static str,
    label: &'static str,
    hint: &'static str,
    action: BotSlashAction,
}

const BOT_SLASH_COMMANDS: &[BotSlashCommand] = &[
    BotSlashCommand {
        name: "settings",
        label: "Bot settings",
        hint: "Open this Bot’s settings panel",
        action: BotSlashAction::OpenPanel("settings"),
    },
    BotSlashCommand {
        name: "model",
        label: "Choose AI model",
        hint: "Open the Bot’s model settings",
        action: BotSlashAction::OpenPanel("settings"),
    },
    BotSlashCommand {
        name: "memory",
        label: "Memory",
        hint: "See and edit what this Bot remembers",
        action: BotSlashAction::OpenPanel("memory"),
    },
    BotSlashCommand {
        name: "learning",
        label: "Learning",
        hint: "See what this Bot has learned",
        action: BotSlashAction::OpenPanel("learning"),
    },
    BotSlashCommand {
        name: "routines",
        label: "Routines",
        hint: "Manage scheduled and event routines",
        action: BotSlashAction::OpenPanel("routines"),
    },
    BotSlashCommand {
        name: "watches",
        label: "Watched apps",
        hint: "Manage connected-app watches",
        action: BotSlashAction::OpenPanel("watches"),
    },
    BotSlashCommand {
        name: "browser",
        label: "Browser",
        hint: "Open this Bot’s browser",
        action: BotSlashAction::OpenPanel("browser"),
    },
    BotSlashCommand {
        name: "computer",
        label: "Computer",
        hint: "Open this Bot’s computer",
        action: BotSlashAction::OpenPanel("computer"),
    },
    BotSlashCommand {
        name: "openwork",
        label: "Open work",
        hint: "See work this Bot is tracking",
        action: BotSlashAction::OpenPanel("open_work"),
    },
    BotSlashCommand {
        name: "peers",
        label: "Peers",
        hint: "Manage Bots this Bot can message",
        action: BotSlashAction::OpenPanel("peers"),
    },
    BotSlashCommand {
        name: "mode",
        label: "Composer mode",
        hint: "Toggle the Bot composer mode bar",
        action: BotSlashAction::ToggleModeBar,
    },
    BotSlashCommand {
        name: "pin",
        label: "Pin or unpin",
        hint: "Pin this Bot to the top of the sidebar",
        action: BotSlashAction::TogglePin,
    },
    BotSlashCommand {
        name: "pause", label: "Pause Bot", hint: "Pause this Bot’s work", action: BotSlashAction::Pause
    },
    BotSlashCommand {
        name: "resume",
        label: "Resume Bot",
        hint: "Let this Bot work again",
        action: BotSlashAction::Resume,
    },
];

fn bot_slash_options(draft: &str) -> Vec<BotSlashCommand> {
    let Some(rest) = draft.strip_prefix('/') else {
        return Vec::new();
    };
    if rest.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    let query = rest.to_ascii_lowercase();
    BOT_SLASH_COMMANDS
        .iter()
        .copied()
        .filter(|command| {
            query.is_empty()
                || command.name.to_ascii_lowercase().contains(&query)
                || command.label.to_ascii_lowercase().contains(&query)
                || command.hint.to_ascii_lowercase().contains(&query)
        })
        .collect()
}

fn apply_bot_slash_command(app: &mut App, action: BotSlashAction) {
    app.bots_ui.composer_slash_selected = 0;
    app.bots_ui.composer_slash_dismissed = None;
    app.bots_ui.chat_pane.draft.clear();
    app.bots_ui.chat_edits.composer.replace_text("");
    match action {
        BotSlashAction::OpenPanel(tab) => open_bot_panel(app, tab),
        BotSlashAction::ToggleModeBar => {
            app.bots_ui.composer_mode_bar_open = !app.bots_ui.composer_mode_bar_open;
            if app.bots_ui.composer_mode_bar_open {
                app.bots_ui.composer_mode_edit = TextEdit::new(app.bots_ui.chat_pane.draft.clone());
            }
        }
        BotSlashAction::TogglePin => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.bots_ui.sidebar.perform_row_action(&bot_id, BotMenuAction::Pin);
                app.bots_ui.chat_header.pinned = app.bots_ui.sidebar.is_pinned(&bot_id);
            }
        }
        BotSlashAction::Pause => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.pause_bot_async(&bot_id);
            }
        }
        BotSlashAction::Resume => {
            if let Some(bot_id) = app.bots_ui.active_bot_id.clone() {
                app.services.bots.unpause_bot_async(&bot_id);
            }
        }
    }
    app.sync();
}

fn confirm_delete_bot(app: &mut App) {
    let Some(confirm) = app.bots_ui.delete_confirm.clone() else { return };
    if confirm.busy {
        return;
    }
    match app.services.bots.delete_bot(&confirm.bot_id) {
        Ok(()) => {
            app.bots_ui.delete_confirm = None;
            let _ = app.bots_ui.sidebar.prefs.forget(&confirm.bot_id);
            app.bots_ui.sidebar.prefs_snapshot = app.bots_ui.sidebar.prefs.snapshot();
            app.bots_ui.cached_bots.retain(|bot| bot.id != confirm.bot_id);
            if app.bots_ui.active_bot_id.as_deref() == Some(confirm.bot_id.as_str()) {
                app.bots_ui.active_bot_id = None;
                app.bots_ui.chat_pane = BotChatPaneState::default();
                app.bots_ui.chat_edits = BotChatPaneEdits::default();
                app.bots_ui.live_epochs.clear();
                app.bots_ui.panel_open = false;
            }
            app.navigate(Route::NotFound { pathname: BOTS_PATH.to_owned() });
        }
        Err(error) => {
            if let Some(confirm) = &mut app.bots_ui.delete_confirm {
                confirm.busy = false;
            }
            app.toast_error_now(&error, None);
        }
    }
    app.sync();
}

/// Window-level Bot overlays (create dialog, delete confirmation dialog, and floating bubble heads).
pub fn overlays(s: &App, cx: &Cx<App>) -> Vec<El> {
    let mut out = Vec::new();
    let look = host_look(s, cx.system_dark());
    // `/bots/new` shows its own dialogs.
    let create_page = s.route().path() == "/bots/new";
    if s.bots_ui.create.templates_open && !create_page {
        out.push(bot_templates_dialog(s, &look, s.viewport()));
    }
    if s.bots_ui.create_dialog_open && s.bots_ui.create.create_open && !create_page {
        out.push(bot_create_dialog(s, &look, s.viewport()));
    }
    if let Some(confirm) = &s.bots_ui.delete_confirm {
        let p = &look.p;
        let t = &look.t;
        let title = format!("Delete {}?", confirm.bot_name);
        let description = format!(
            "This permanently erases {}’s chat, memory, instructions, routines, files, and photo. This can’t be undone.",
            confirm.bot_name
        );
        out.push(
            col()
                .key("bot-delete-dialog")
                .role("alertdialog")
                .label(title.clone())
                .gap(8.0)
                .padding(16.0)
                .fill(p.background)
                .child(text(title).font(t.strong).color(p.text))
                .child(text(description).font(t.small).color(p.text2))
                .child(
                    row()
                        .gap(8.0)
                        .justify_end()
                        .child(
                            Button::new("bot-delete-cancel", "Cancel")
                                .size(Size::Small)
                                .variant(Variant::Transparent)
                                .disabled(confirm.busy)
                                .on_press(|app: &mut App, _| {
                                    app.bots_ui.delete_confirm = None;
                                    app.sync();
                                })
                                .build(p, t),
                        )
                        .child(
                            Button::new("bot-delete-confirm", "Delete Bot")
                                .size(Size::Small)
                                .variant(Variant::Destructive)
                                .disabled(confirm.busy)
                                .on_press(|app: &mut App, _| confirm_delete_bot(app))
                                .build(p, t),
                        ),
                ),
        );
    }
    if let Some(view) = &s.bots_ui.peer_exchange {
        out.push(peer_exchange_view(s, view));
    }
    if let Some(state) = &s.bots_ui.chat_places {
        out.push(chat_places_view(s, state));
    }
    if let Some(held) = &s.bots_ui.held_instructions {
        out.push(held_instructions_dialog(s, held));
    }
    if let Some((name, image)) = &s.bots_ui.image_preview {
        out.push(image_preview_dialog(s, name, image));
    }
    let on_mcp_settings = matches!(s.route(), Route::Settings { .. })
        && s.settings_ui.section == aiden_settings_core::SettingsSection::Mcp;
    if !on_mcp_settings {
        let look = aiden_feature_settings::Look::applied(&s.applied, cx.is_reduced_motion());
        if let Some(setup_dialog) = aiden_feature_settings::mcp::view::preset_setup_overlay(s, &look) {
            out.push(setup_dialog);
        }
    }
    if let Some(heads) = super::bubbles::bubble_heads_overlay(s) {
        out.push(heads);
    }
    out
}

/// Opens a Bot connection's shared catalog preset setup dialog (`openConnectionSetup` /
/// `BotConnectionSetupHost` -> `PresetSetupDialog`). Validates `plugin_id` against the Bot
/// connection catalog, resolves `McpPreset` and `Composio` entries via `suggestion.setup_entry`,
/// and never auto-connects without explicit user action inside the shared setup dialog (which
/// supports API keys, Composio, and real OAuth sign-in/authorize/save/test).
pub(crate) fn open_connection_setup(app: &mut App, plugin_id: &str) -> bool {
    let Some(suggestion) = aiden_bots::suggest_connection::connection_suggestion_for(plugin_id) else {
        app.toast_error_now("This connection can't be set up from here.", None);
        return false;
    };
    let preset_id = match &suggestion.setup_entry {
        aiden_bots::suggest_connection::ConnectionSetupEntry::McpPreset { preset_id } => preset_id.as_str(),
        aiden_bots::suggest_connection::ConnectionSetupEntry::Composio { preset_id, .. } => *preset_id,
    };
    let controls = crate::hosts::mcp_controls::mcp_controls(app);
    let presets = controls.presets();
    let Some(preset) = presets.into_iter().find(|item| item.preset.id == preset_id) else {
        app.toast_error_now(
            &format!("{} isn't available to connect right now. Try again in a moment.", suggestion.name),
            None,
        );
        return false;
    };
    let existing = app.services.mcp.configured_servers().into_iter().find(|server| server.id == preset.server_id);
    aiden_feature_settings::mcp::view::open_preset_setup_for(app, preset, existing);
    app.sync();
    true
}

const REMOTE_BOT_STREAM_OWNER: &str = "desktop-remote-bot";
const REMOTE_BOT_CLOCK_TICK: std::time::Duration = std::time::Duration::from_millis(1_000);

fn remote_bot_lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn push_remote_bot_incoming(
    inbox: &Arc<std::sync::Mutex<Vec<RemoteBotIncoming>>>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    item: RemoteBotIncoming,
) {
    remote_bot_lock(inbox).push(item);
    wake();
}

struct RemoteBotStreamConnection {
    manager: Arc<aiden_peer::PeerHostManager>,
    host_id: String,
    generation: u64,
    token: tokio_util::sync::CancellationToken,
}

impl aiden_peer::PeerBotSessionConnection for RemoteBotStreamConnection {
    fn token(&self) -> tokio_util::sync::CancellationToken {
        self.token.clone()
    }

    fn current(&self) -> bool {
        !self.token.is_cancelled()
            && self.manager.statuses().into_iter().any(|status| {
                status.host_id == self.host_id
                    && status.generation == self.generation
                    && matches!(status.state, aiden_peer::PeerSupervisorState::Connected { .. })
            })
    }

    fn fail(&self, error: &aiden_peer::PeerTransportError) -> bool {
        self.manager.report_bot_stream_failure(&self.host_id, self.generation, error)
    }
}

fn remote_bot_stream_state_from_peer(state: aiden_peer::PeerBotSessionStreamState) -> RemoteBotStream {
    match state {
        aiden_peer::PeerBotSessionStreamState::Waiting => RemoteBotStream::Waiting,
        aiden_peer::PeerBotSessionStreamState::Streaming => RemoteBotStream::Streaming,
        aiden_peer::PeerBotSessionStreamState::Gone => RemoteBotStream::Gone,
    }
}

fn remote_bot_stream_state_from_str(state: &str) -> Option<RemoteBotStream> {
    match state {
        "waiting" => Some(RemoteBotStream::Waiting),
        "streaming" => Some(RemoteBotStream::Streaming),
        "gone" => Some(RemoteBotStream::Gone),
        _ => None,
    }
}

fn ensure_remote_bot_streams(app: &mut App) -> Arc<aiden_peer::PeerBotSessionStreams> {
    if let Some(streams) = &app.bots_ui.remote_bot_transport.streams {
        return Arc::clone(streams);
    }
    let manager = Arc::clone(&app.peers.manager);
    let manager_unavail = Arc::clone(&app.peers.manager);
    let registry = Arc::clone(&app.peers.registry);
    let inbox = Arc::clone(&app.bots_ui.remote_bot_transport.inbox);
    let tokens = Arc::clone(&app.bots_ui.remote_bot_transport.stream_tokens);
    let wake = app.peers.wake_fn();
    let streams = Arc::new(aiden_peer::PeerBotSessionStreams::new(aiden_peer::PeerBotSessionStreamsOptions {
        connection: Arc::new(move |host_id: &str| {
            let status = manager.statuses().into_iter().find(|status| status.host_id == host_id)?;
            if !matches!(status.state, aiden_peer::PeerSupervisorState::Connected { .. }) {
                return None;
            }
            let token = {
                let mut map = remote_bot_lock(&tokens);
                match map.get(host_id) {
                    Some((generation, existing)) if *generation == status.generation && !existing.is_cancelled() => {
                        existing.clone()
                    }
                    _ => {
                        if let Some((_, previous)) = map.remove(host_id) {
                            previous.cancel();
                        }
                        let fresh = tokio_util::sync::CancellationToken::new();
                        map.insert(host_id.to_owned(), (status.generation, fresh.clone()));
                        fresh
                    }
                }
            };
            Some(Arc::new(RemoteBotStreamConnection {
                manager: Arc::clone(&manager),
                host_id: host_id.to_owned(),
                generation: status.generation,
                token,
            }) as Arc<dyn aiden_peer::PeerBotSessionConnection>)
        }),
        unavailable_reason: Some(Arc::new(move |host_id| manager_unavail.unavailable_reason(host_id))),
        request: Arc::new(move |host_id, req, on_frame, partition| {
            let reg = Arc::clone(&registry);
            Box::pin(async move {
                let cb: Box<dyn for<'a> FnMut(&'a str) + Send + 'static> =
                    Box::new(move |frame: &str| on_frame(frame.to_owned()));
                reg.request(
                    &host_id,
                    req,
                    Some(cb),
                    aiden_peer::PeerRegistryRequestOptions { partition: Some(partition), ..Default::default() },
                )
                .await
                .map_err(|error| match error {
                    aiden_peer::PeerRegistryError::Transport(transport) => transport,
                    _ => aiden_peer::PeerTransportError::new(
                        aiden_peer::PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ),
                })
            })
        }),
        broadcast: Arc::new(move |channel, payload| {
            if channel != aiden_peer::PEER_BOT_SESSION_CHANNEL {
                return;
            }
            let Some(host_id) = payload.get("hostId").and_then(aiden_json::Value::as_str).map(str::to_owned) else {
                return;
            };
            let Some(bot_id) = payload.get("botId").and_then(aiden_json::Value::as_str).map(str::to_owned) else {
                return;
            };
            match payload.get("kind").and_then(aiden_json::Value::as_str) {
                Some("state") => {
                    if let Some(stream) = payload
                        .get("state")
                        .and_then(aiden_json::Value::as_str)
                        .and_then(remote_bot_stream_state_from_str)
                    {
                        push_remote_bot_incoming(
                            &inbox,
                            &wake,
                            RemoteBotIncoming::StreamState { host_id, bot_id, stream },
                        );
                    }
                }
                Some("event") => {
                    let parsed = payload
                        .get("event")
                        .map(serde_json::Value::from)
                        .and_then(|value| RemoteBotSessionEvent::from_wire(&value));
                    let item = match parsed {
                        Some(event) => RemoteBotIncoming::StreamEvent { host_id, bot_id, event },
                        None => RemoteBotIncoming::StreamResync { host_id, bot_id },
                    };
                    push_remote_bot_incoming(&inbox, &wake, item);
                }
                Some("resync") => {
                    push_remote_bot_incoming(&inbox, &wake, RemoteBotIncoming::StreamResync { host_id, bot_id });
                }
                Some("failed") => {
                    if let Some(message) = payload.get("message").and_then(aiden_json::Value::as_str).map(str::to_owned)
                    {
                        push_remote_bot_incoming(
                            &inbox,
                            &wake,
                            RemoteBotIncoming::StreamFailed { host_id, bot_id, message },
                        );
                    }
                }
                _ => {}
            }
        }),
        backoff: Arc::new(|failures| aiden_peer::peer_backoff_delay(failures as u32, aiden_peer::peer_default_random)),
        recycle_delay: Some(Arc::new(|| aiden_peer::peer_recycle_reconnect_delay(aiden_peer::peer_default_random))),
        timers: Arc::new(aiden_peer::TokioRunTimers::on_runtime(app.peers.runtime_slot())),
        liveness: Some(app.peers.manager.liveness()),
    }));
    app.bots_ui.remote_bot_transport.streams = Some(Arc::clone(&streams));
    streams
}

fn spawn_remote_bot_task<F: std::future::Future<Output = ()> + Send + 'static>(app: &App, fut: F) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else if let Some(handle) = super::locked(&app.services.bots.tokio_handle).clone() {
        handle.spawn(fut);
    } else {
        app.peers.spawn(fut);
    }
}

struct RemoteHostMeta {
    name: String,
    features: Vec<String>,
    capabilities: Vec<String>,
}

fn remote_host_meta(app: &App, host_id: &str) -> Option<RemoteHostMeta> {
    if let Some(host) = app.peers.cached_hosts.iter().find(|host| host.id == host_id) {
        return Some(RemoteHostMeta {
            name: if host.name.is_empty() { host.id.clone() } else { host.name.clone() },
            features: host.features.clone(),
            capabilities: host.capabilities.clone(),
        });
    }
    app.bots_ui.sidebar.remote_hosts.iter().find(|host| host.id == host_id).map(|host| RemoteHostMeta {
        name: if host.name.is_empty() { host.id.clone() } else { host.name.clone() },
        features: host.features.clone(),
        capabilities: host.capabilities.clone(),
    })
}

fn remote_host_connection_status(app: &App, host_id: &str) -> (bool, Option<u64>, bool) {
    if let Some(status) = app.peers.live_statuses().into_iter().find(|status| status.host_id == host_id) {
        return match status.state {
            aiden_peer::PeerSupervisorState::Connected { .. } => (true, Some(status.generation), false),
            aiden_peer::PeerSupervisorState::Backoff { .. }
            | aiden_peer::PeerSupervisorState::Blocked { .. }
            | aiden_peer::PeerSupervisorState::Disabled => (false, Some(status.generation), true),
            aiden_peer::PeerSupervisorState::Connecting { .. } => (false, Some(status.generation), false),
        };
    }
    if let Some(status) = app.bots_ui.sidebar.remote_statuses.iter().find(|status| status.host_id == host_id) {
        let generation = u64::try_from(status.generation).ok();
        return match status.kind {
            aiden_feature_bots::bot_sidebar::PeerStatusKind::Connected => (true, generation, false),
            aiden_feature_bots::bot_sidebar::PeerStatusKind::Backoff
            | aiden_feature_bots::bot_sidebar::PeerStatusKind::Blocked => (false, generation, true),
            aiden_feature_bots::bot_sidebar::PeerStatusKind::Connecting => (false, generation, false),
        };
    }
    (false, None, true)
}

fn remote_bot_feed_meta(app: &App, host_id: &str, bot_id: &str) -> (Option<String>, Option<String>, Option<i64>) {
    if let Some(row) =
        app.bots_ui.sidebar.remote_feeds.get(host_id).and_then(|feed| feed.bots.iter().find(|bot| bot.id == bot_id))
    {
        let name = (!row.name.is_empty()).then(|| row.name.clone());
        let last_reply_at = parse_created_at(row.last_reply_at.as_deref());
        return (name, row.session_state.clone(), last_reply_at);
    }
    if let Ok(Some(feed)) = app.peers.manager.feed_snapshot(host_id)
        && let Some(row) =
            feed.bots.iter().find(|row| row.get("id").and_then(aiden_json::Value::as_str) == Some(bot_id))
    {
        let name =
            row.get("name").and_then(aiden_json::Value::as_str).filter(|name| !name.is_empty()).map(str::to_owned);
        let session_state = row.get("sessionState").and_then(aiden_json::Value::as_str).map(str::to_owned);
        let last_reply_at = parse_created_at(row.get("lastReplyAt").and_then(aiden_json::Value::as_str));
        return (name, session_state, last_reply_at);
    }
    (None, None, None)
}

fn apply_remote_bot_metadata(app: &App, state: &mut RemoteBotChatViewState) {
    state.computer_noun = if cfg!(target_os = "macos") { "Mac" } else { "computer" }.to_owned();
    state.now_ms = app.now();
    state.seen = RemoteBotSeen {
        host_since: app.bots_ui.sidebar.remote_seen.host_since.iter().map(|(k, v)| (k.clone(), *v)).collect(),
        seen_reply_at: app.bots_ui.sidebar.remote_seen.seen_reply_at.iter().map(|(k, v)| (k.clone(), *v)).collect(),
    };
    match remote_host_meta(app, &state.host_id) {
        Some(host) => {
            state.host_unpaired = false;
            state.host_name = host.name;
            state.host_features = host.features;
            state.host_capabilities = host.capabilities;
        }
        None => {
            state.host_unpaired = true;
        }
    }
    let (bot_name, row_session_state, feed_last_reply_at) = remote_bot_feed_meta(app, &state.host_id, &state.bot_id);
    if let Some(name) = bot_name {
        state.bot_name = name;
    }
    state.row_session_state = row_session_state;
    if feed_last_reply_at.is_some() {
        state.feed_last_reply_at = feed_last_reply_at;
    }
    state.show_tool_activity_setting = app.appearance.show_tool_activity;
    state.local_bots_show_tool_activity = app.bots_ui.cached_bots.iter().any(|bot| {
        aiden_bots::types::resolve_bot_chat_activity(bot.chat_activity).level
            == aiden_bots::types::BotChatActivityLevel::Detailed
    });
}

fn remote_bot_draft_key(host_id: &str, bot_id: &str) -> String {
    format!("remote-bot:{host_id}:{bot_id}")
}

fn save_remote_bot_draft(
    drafts: &mut aiden_composer_core::draft_store::DraftStore<UiStateDraftStorage>,
    staged: &mut HashMap<String, Vec<RemoteBotAttachment>>,
    host_id: &str,
    bot_id: &str,
    text: &str,
    attachments: &[RemoteBotAttachment],
    now_ms: i64,
) {
    let key = remote_bot_draft_key(host_id, bot_id);
    if text.is_empty() {
        drafts.discard(&key);
    } else {
        drafts.save_text(&key, text, now_ms as f64);
        drafts.flush(&key);
    }
    if attachments.is_empty() {
        staged.remove(&key);
    } else {
        staged.insert(key, attachments.to_vec());
    }
}

fn build_remote_bot_state(app: &App, host_id: &str, bot_id: &str) -> RemoteBotChatViewState {
    let mut state = RemoteBotChatViewState::new(host_id, host_id, bot_id, "Bot");
    apply_remote_bot_metadata(app, &mut state);
    state
}

fn map_peer_call_error(error: aiden_peer::PeerOperationError, host_name: &str, host_offline: bool) -> RemoteCallError {
    let message = if host_offline
        && (error.code == "unavailable"
            || error.message.is_empty()
            || error.message == "This device is disabled or unavailable.")
    {
        format!("{host_name} is offline.")
    } else {
        error.message
    };
    RemoteCallError {
        code: error.code,
        message,
        status: error.status,
        remote_code: error.remote_code,
        retryable: error.retryable,
    }
}

/// Reads what paired computers' Bots have shown here, once, before their rows are listed
/// (`localStorage[REMOTE_BOT_SEEN_KEY]`, kept in `rust-ui-state.json`).
pub(super) fn load_remote_seen(app: &mut App) {
    use aiden_shared::bots::remote_bot_seen::{REMOTE_BOT_SEEN_KEY, parse_remote_bot_seen};
    if app.bots_ui.remote_seen_saved.is_some() {
        return;
    }
    let saved = crate::ui_state::load(app);
    let seen = parse_remote_bot_seen(saved.get(REMOTE_BOT_SEEN_KEY).and_then(aiden_json::Value::as_str));
    app.bots_ui.sidebar.remote_seen = seen.clone();
    app.bots_ui.remote_seen_saved = Some(seen);
}

/// Saves that record when it changed, so a reply already read stays read after a restart.
pub(super) fn save_remote_seen(app: &mut App) {
    use aiden_shared::bots::remote_bot_seen::{REMOTE_BOT_SEEN_KEY, serialize_remote_bot_seen};
    load_remote_seen(app);
    let seen = app.bots_ui.sidebar.remote_seen.clone();
    if app.bots_ui.remote_seen_saved.as_ref() == Some(&seen) {
        return;
    }
    crate::ui_state::persist(app, REMOTE_BOT_SEEN_KEY, &serialize_remote_bot_seen(&seen));
    app.bots_ui.remote_seen_saved = Some(seen);
}

/// Shows what the open chat has to say the way the rest of the app does.
fn show_remote_bot_notices(app: &mut App) {
    let Some(active) = &mut app.bots_ui.remote_bot else { return };
    for (kind, message) in std::mem::take(&mut active.state.toasts) {
        let kind = match kind.as_str() {
            "error" => aiden_ui::toast::ToastKind::Error,
            "success" => aiden_ui::toast::ToastKind::Success,
            _ => aiden_ui::toast::ToastKind::Info,
        };
        app.toast_now(kind, &message, None);
    }
}

/// Mounts the paired-computer Bot chat for `(host_id, bot_id)` and starts following its session.
pub(super) fn open_remote_bot(app: &mut App, host_id: &str, bot_id: &str) {
    if app
        .bots_ui
        .remote_bot
        .as_ref()
        .is_some_and(|active| active.state.host_id == host_id && active.state.bot_id == bot_id)
    {
        sync_remote_bot_route(app);
        return;
    }
    close_remote_bot(app);
    app.bots_ui.remote_bot_transport.next_generation = app.bots_ui.remote_bot_transport.next_generation.wrapping_add(1);
    let generation = app.bots_ui.remote_bot_transport.next_generation;
    let mut state = build_remote_bot_state(app, host_id, bot_id);
    let draft_key = remote_bot_draft_key(host_id, bot_id);
    app.bots_ui.remote_drafts.mount(&draft_key);
    let stored = app.bots_ui.remote_drafts.load(&draft_key);
    if !stored.text.is_empty() {
        state.draft = stored.text;
    }
    if let Some(saved_attachments) = app.bots_ui.remote_staged_attachments.get(&draft_key) {
        state.attachments = saved_attachments.clone();
    }
    let mut edits = BotChatPaneEdits::default();
    state.sync_edits(&mut edits);
    let effects = state.begin();
    let (connected, host_generation, _) = remote_host_connection_status(app, host_id);
    app.bots_ui.remote_bot = Some(ActiveRemoteBot {
        generation,
        state,
        edits,
        last_host_connected: connected,
        last_host_generation: host_generation,
        last_unavailable_reason: None,
    });
    run_remote_bot_effects(app, generation, effects);
}

/// Unmounts the open paired-computer Bot chat and releases its live stream subscription.
pub(super) fn close_remote_bot(app: &mut App) {
    let Some(mut active) = app.bots_ui.remote_bot.take() else {
        return;
    };
    let draft_key = remote_bot_draft_key(&active.state.host_id, &active.state.bot_id);
    let now_ms = app.now();
    save_remote_bot_draft(
        &mut app.bots_ui.remote_drafts,
        &mut app.bots_ui.remote_staged_attachments,
        &active.state.host_id,
        &active.state.bot_id,
        &active.state.draft,
        &active.state.attachments,
        now_ms,
    );
    app.bots_ui.remote_drafts.unmount(&draft_key);
    let effects = active.state.end();
    run_remote_bot_effects(app, active.generation, effects);
}

/// Keeps the mounted remote Bot chat aligned with the current route and live host status.
pub(super) fn sync_remote_bot_route(app: &mut App) {
    let Some(DesktopBotsRoute::RemoteBot { host_id, bot_id }) = parse_bots_route(&app.route().path()) else {
        close_remote_bot(app);
        return;
    };
    let same = app
        .bots_ui
        .remote_bot
        .as_ref()
        .is_some_and(|active| active.state.host_id == host_id && active.state.bot_id == bot_id);
    if !same {
        open_remote_bot(app, &host_id, &bot_id);
        return;
    }
    let (connected, host_generation, _) = remote_host_connection_status(app, &host_id);
    let unavailable_reason = (!connected).then(|| app.peers.manager.unavailable_reason(&host_id)).flatten();
    let mut follow_up: Option<(u64, Vec<RemoteBotChatEffect>)> = None;
    let mut wake_host = false;
    let mut drop_host = false;
    let mut cancel_token = false;
    if let Some(mut active) = app.bots_ui.remote_bot.take() {
        let was_sharing = !active.state.host_unpaired && active.state.shares_sessions();
        let was_connected = active.last_host_connected;
        let prev_generation = active.last_host_generation;
        let reason_changed = active.last_unavailable_reason != unavailable_reason;
        apply_remote_bot_metadata(app, &mut active.state);
        active.last_host_connected = connected;
        active.last_host_generation = host_generation;
        active.last_unavailable_reason.clone_from(&unavailable_reason);
        if active.state.host_unpaired {
            drop_host = true;
            cancel_token = true;
        } else {
            if !connected || (prev_generation.is_some() && host_generation != prev_generation) {
                cancel_token = true;
            }
            if !was_sharing && active.state.shares_sessions() {
                let effects = active.state.begin();
                if !effects.is_empty() {
                    follow_up = Some((active.generation, effects));
                }
            } else if connected && (!was_connected || host_generation != prev_generation) {
                wake_host = true;
                if active.state.follower.failed.is_some() && active.state.session().is_none() {
                    let effects = active.state.reload();
                    if !effects.is_empty() {
                        follow_up = Some((active.generation, effects));
                    }
                }
            } else if !connected
                && (host_generation != prev_generation || (reason_changed && unavailable_reason.is_some()))
            {
                wake_host = true;
            }
        }
        app.bots_ui.remote_bot = Some(active);
    }
    if cancel_token
        && let Some((_, token)) = remote_bot_lock(&app.bots_ui.remote_bot_transport.stream_tokens).remove(&host_id)
    {
        token.cancel();
    }
    if drop_host && let Some(streams) = &app.bots_ui.remote_bot_transport.streams {
        streams.drop_host(&host_id);
    } else if wake_host && let Some(streams) = &app.bots_ui.remote_bot_transport.streams {
        streams.wake_host(&host_id);
    }
    if let Some((generation, effects)) = follow_up {
        run_remote_bot_effects(app, generation, effects);
    }
}

fn apply_remote_bot_stream(
    app: &mut App,
    host_id: &str,
    bot_id: &str,
    queued_effects: &mut Vec<(u64, Vec<RemoteBotChatEffect>)>,
    changed: &mut bool,
    f: impl FnOnce(&mut RemoteBotChatViewState) -> Vec<RemoteBotChatEffect>,
) {
    if let Some(active) =
        app.bots_ui.remote_bot.as_mut().filter(|a| a.state.host_id == host_id && a.state.bot_id == bot_id)
    {
        let effects = f(&mut active.state);
        active.state.sync_edits(&mut active.edits);
        if !effects.is_empty() {
            queued_effects.push((active.generation, effects));
        }
        *changed = true;
    }
}

fn apply_remote_bot_gen(
    app: &mut App,
    generation: u64,
    queued_effects: &mut Vec<(u64, Vec<RemoteBotChatEffect>)>,
    changed: &mut bool,
    f: impl FnOnce(&mut RemoteBotChatViewState) -> Vec<RemoteBotChatEffect>,
) {
    if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|a| a.generation == generation) {
        let effects = f(&mut active.state);
        active.state.sync_edits(&mut active.edits);
        if !effects.is_empty() {
            queued_effects.push((generation, effects));
        }
        *changed = true;
    }
}

/// Drains settled remote Bot peer responses and stream frames and ticks the open chat clock.
pub(super) fn poll_remote_bot(app: &mut App, tx: &mut Tx) -> bool {
    sync_remote_bot_route(app);
    let incoming = std::mem::take(&mut *remote_bot_lock(&app.bots_ui.remote_bot_transport.inbox));
    let mut changed = false;
    let mut queued_effects: Vec<(u64, Vec<RemoteBotChatEffect>)> = Vec::new();
    let mut stale_unsubscribes: Vec<String> = Vec::new();

    for item in incoming {
        match item {
            RemoteBotIncoming::Subscribed { generation, result } => {
                if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation) {
                    let effects = active.state.on_subscribed_with_failure(result);
                    active.state.sync_edits(&mut active.edits);
                    if !effects.is_empty() {
                        queued_effects.push((generation, effects));
                    }
                    changed = true;
                } else if let Ok((subscription_id, _, _)) = result {
                    stale_unsubscribes.push(subscription_id);
                }
            }
            RemoteBotIncoming::StreamState { host_id, bot_id, stream } => {
                apply_remote_bot_stream(app, &host_id, &bot_id, &mut queued_effects, &mut changed, |s| {
                    s.on_stream(stream)
                });
            }
            RemoteBotIncoming::StreamEvent { host_id, bot_id, event } => {
                apply_remote_bot_stream(app, &host_id, &bot_id, &mut queued_effects, &mut changed, |s| {
                    s.on_event(&event)
                });
            }
            RemoteBotIncoming::StreamResync { host_id, bot_id } => {
                apply_remote_bot_stream(app, &host_id, &bot_id, &mut queued_effects, &mut changed, |s| s.on_resync());
            }
            RemoteBotIncoming::StreamFailed { host_id, bot_id, message } => {
                apply_remote_bot_stream(app, &host_id, &bot_id, &mut queued_effects, &mut changed, |s| {
                    s.on_stream_failed(message)
                });
            }
            RemoteBotIncoming::Read { generation, request, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_read(request, result.map(|wire| *wire))
                });
            }
            RemoteBotIncoming::Older { generation, request, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_older(request, result)
                });
            }
            RemoteBotIncoming::PhotoUploaded { generation, send_key, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_photo_uploaded(&send_key, result)
                });
            }
            RemoteBotIncoming::SendResult { generation, key, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_send_result(&key, result)
                });
            }
            RemoteBotIncoming::ApprovalAnswer { generation, wait_id, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_approval_answer(&wait_id, result)
                });
            }
            RemoteBotIncoming::QuestionAnswer { generation, wait_id, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_question_answer(&wait_id, result)
                });
            }
            RemoteBotIncoming::HandoffAnswer { generation, wait_id, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_handoff_answer(&wait_id, result)
                });
            }
            RemoteBotIncoming::HandoffOpen { generation, wait_id, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_handoff_open(&wait_id, result)
                });
            }
            RemoteBotIncoming::AccessAnswer { generation, wait_id, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_access_answer(&wait_id, result)
                });
            }
            RemoteBotIncoming::PlanAnswer { generation, plan_id, decision, result } => {
                apply_remote_bot_gen(app, generation, &mut queued_effects, &mut changed, |s| {
                    s.on_plan_answer(&plan_id, &decision, result)
                });
            }
            RemoteBotIncoming::WithdrawResult { generation, submission_id, result } => {
                if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation) {
                    let effects = active.state.on_withdraw_result(&submission_id, result);
                    active.state.sync_edits(&mut active.edits);
                    if !effects.is_empty() {
                        queued_effects.push((generation, effects));
                    }
                    changed = true;
                }
            }
            RemoteBotIncoming::ProposalAnswer { generation, proposal_id, result } => {
                if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation) {
                    let effects = active.state.on_proposal_answer(&proposal_id, result);
                    active.state.sync_edits(&mut active.edits);
                    if !effects.is_empty() {
                        queued_effects.push((generation, effects));
                    }
                    changed = true;
                }
            }
            RemoteBotIncoming::ConnectionRequest { generation, result } => {
                if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation) {
                    active.state.on_connection_request(result);
                    changed = true;
                }
            }
            RemoteBotIncoming::PauseResult { generation, pause, result } => {
                if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation) {
                    let effects = active.state.on_pause_result(pause, result);
                    active.state.sync_edits(&mut active.edits);
                    if !effects.is_empty() {
                        queued_effects.push((generation, effects));
                    }
                    changed = true;
                }
            }
            RemoteBotIncoming::StopResult { generation, result } => {
                if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation) {
                    active.state.on_stop_result(result);
                    changed = true;
                }
            }
            RemoteBotIncoming::TurnResult { generation, result } => {
                if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation) {
                    active.state.on_turn_result(result);
                    changed = true;
                }
            }
            RemoteBotIncoming::ImageResult { generation, item_id, result } => {
                if let Some(active) = app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation) {
                    let effects = active.state.on_image_result(&item_id, result);
                    if let Some(data) = active.state.images_loaded.get(&item_id)
                        && !data.is_empty()
                        && !active.state.shared_images.contains_key(&item_id)
                        && let Ok(bytes) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)
                    {
                        active.state.shared_images.insert(item_id.clone(), app.shell_cores.image_cache.load(bytes));
                    }
                    active.state.sync_edits(&mut active.edits);
                    if !effects.is_empty() {
                        queued_effects.push((generation, effects));
                    }
                    changed = true;
                }
            }
            RemoteBotIncoming::AvatarPhoto { host_id, bot_id, revision, result } => {
                app.bots_ui.remote_photo_inflight.remove(&(host_id.clone(), bot_id.clone(), revision.clone()));
                if let Ok((mime, bytes)) = result
                    && apply_remote_bot_photo(app, &host_id, &bot_id, &revision, &mime, &bytes)
                {
                    changed = true;
                }
            }
        }
    }

    if !stale_unsubscribes.is_empty()
        && let Some(streams) = &app.bots_ui.remote_bot_transport.streams
    {
        for subscription_id in stale_unsubscribes {
            streams.unsubscribe(&subscription_id, REMOTE_BOT_STREAM_OWNER);
        }
    }
    for (generation, effects) in queued_effects {
        run_remote_bot_effects(app, generation, effects);
    }
    show_remote_bot_notices(app);

    let now = app.now();
    if let Some(active) = &mut app.bots_ui.remote_bot {
        let before = (active.state.pending_sends.len(), active.state.approval_status.is_some());
        let earlier = active.state.now_ms;
        active.state.tick(now);
        let after = (active.state.pending_sends.len(), active.state.approval_status.is_some());
        let working = active.state.running() || active.state.status_activity().is_some();
        if working || after.0 > 0 || after.1 {
            tx.wake_after(REMOTE_BOT_CLOCK_TICK);
        }
        if before != after || (working && earlier / 1_000 != now / 1_000) {
            changed = true;
        }
    }

    changed
}

pub(super) fn take_remote_bot_changed(app: &mut App) -> bool {
    std::mem::take(&mut app.bots_ui.remote_bot_transport.dirty)
}

/// Validates and stores a fetched paired Bot avatar PNG (`remoteBotPhotoAsset` contract:
/// `image/png` MIME, `<= MAX_INLINE_IMAGE_BYTES`, valid PNG decode, matching current revision).
pub(super) fn apply_remote_bot_photo(
    app: &mut App,
    host_id: &str,
    bot_id: &str,
    revision: &str,
    mime: &str,
    bytes: &[u8],
) -> bool {
    if !mime.eq_ignore_ascii_case("image/png")
        || bytes.is_empty()
        || bytes.len() > aiden_feature_bots_pages::remote_bot_chat_view::MAX_INLINE_IMAGE_BYTES
    {
        return false;
    }
    let Ok(decoded) = image::load_from_memory_with_format(bytes, image::ImageFormat::Png) else {
        return false;
    };
    let rgba = decoded.to_rgba8();
    let pixels = rune::Pixels::new();
    pixels.set(rgba.width(), rgba.height(), rgba.into_raw());
    let key = format!("{host_id}/{bot_id}");
    if let Some(existing) = app.bots_ui.sidebar.remote_photos.get(&key)
        && existing.revision != revision
    {
        return false;
    }
    let data_url =
        format!("data:image/png;base64,{}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes));
    app.bots_ui.sidebar.remote_photos.insert(
        key.clone(),
        aiden_feature_bots::bot_sidebar::RemotePhotoState { revision: revision.to_owned(), src: Some(data_url) },
    );
    app.bots_ui.remote_photo_pixels.insert(key, (revision.to_owned(), pixels));
    true
}

/// Drains `BotSidebarState::remote_photo_requests` and fetches each paired Bot's avatar PNG via
/// `botAvatar` (`remote:peerCall`), deduplicating in-flight requests.
pub(super) fn drain_remote_photo_requests(app: &mut App) {
    let pending = std::mem::take(&mut app.bots_ui.sidebar.remote_photo_requests);
    for (host_id, bot_id, revision) in pending {
        let key = format!("{host_id}/{bot_id}");
        if app
            .bots_ui
            .sidebar
            .remote_photos
            .get(&key)
            .is_some_and(|photo| photo.revision == revision && photo.src.is_some())
        {
            continue;
        }
        let inflight_key = (host_id.clone(), bot_id.clone(), revision.clone());
        if !app.bots_ui.remote_photo_inflight.insert(inflight_key) {
            continue;
        }
        let op = aiden_json::json!({
            "operation": "botAvatar",
            "resourceId": bot_id,
            "itemId": revision,
        });
        let h_id = host_id.clone();
        let b_id = bot_id.clone();
        let rev = revision.clone();
        spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::AvatarPhoto {
            host_id: h_id,
            bot_id: b_id,
            revision: rev,
            result: res.and_then(|value| {
                let mime = value
                    .get("mimeType")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| RemoteCallError::new("invalid_response", "Invalid avatar response."))?;
                let bytes = value
                    .get("bytes")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|items| {
                        items
                            .iter()
                            .map(|item| item.as_u64().and_then(|byte| u8::try_from(byte).ok()))
                            .collect::<Option<Vec<u8>>>()
                    })
                    .ok_or_else(|| RemoteCallError::new("invalid_response", "Invalid avatar response."))?;
                Ok((mime, bytes))
            }),
        });
    }
}

fn spawn_peer_bot_call<F>(app: &App, host_id: String, operation: aiden_json::Value, map_outcome: F)
where
    F: FnOnce(Result<serde_json::Value, RemoteCallError>) -> RemoteBotIncoming + Send + 'static,
{
    let manager = Arc::clone(&app.peers.manager);
    let inbox = Arc::clone(&app.bots_ui.remote_bot_transport.inbox);
    let wake = app.peers.wake_fn();
    let host_name = remote_host_meta(app, &host_id).map_or_else(|| host_id.clone(), |meta| meta.name);
    let (_, _, host_offline) = remote_host_connection_status(app, &host_id);
    spawn_remote_bot_task(app, async move {
        let mapped = match manager.call(&host_id, &operation, None, None).await {
            aiden_peer::PeerOperationOutcome::Ok { value, .. } => Ok(serde_json::Value::from(&value)),
            aiden_peer::PeerOperationOutcome::Err { error, .. } => {
                Err(map_peer_call_error(error, &host_name, host_offline))
            }
        };
        push_remote_bot_incoming(&inbox, &wake, map_outcome(mapped));
    });
}

fn run_remote_bot_effects(app: &mut App, generation: u64, effects: Vec<RemoteBotChatEffect>) {
    for effect in effects {
        #[cfg(test)]
        app.bots_ui.remote_bot_transport.recorded_effects.push(effect.clone());
        match effect {
            RemoteBotChatEffect::Subscribe { host_id, bot_id } => {
                let streams = ensure_remote_bot_streams(app);
                let inbox = Arc::clone(&app.bots_ui.remote_bot_transport.inbox);
                let wake = app.peers.wake_fn();
                spawn_remote_bot_task(app, async move {
                    let result = streams
                        .subscribe(&host_id, &bot_id, REMOTE_BOT_STREAM_OWNER)
                        .map(|sub| (sub.subscription_id, remote_bot_stream_state_from_peer(sub.state), sub.failed));
                    push_remote_bot_incoming(&inbox, &wake, RemoteBotIncoming::Subscribed { generation, result });
                });
            }
            RemoteBotChatEffect::Unsubscribe { subscription_id } => {
                if let Some(streams) = &app.bots_ui.remote_bot_transport.streams {
                    streams.unsubscribe(&subscription_id, REMOTE_BOT_STREAM_OWNER);
                }
            }
            RemoteBotChatEffect::ReadSession { host_id, bot_id, request } => {
                let op = aiden_json::json!({ "operation": "botSession", "resourceId": bot_id });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::Read {
                    generation,
                    request,
                    result: res.and_then(|value| {
                        RemoteBotSessionWire::from_wire(&value)
                            .map(Box::new)
                            .ok_or_else(|| RemoteCallError::new("invalid_response", "Aiden couldn’t read this chat."))
                    }),
                });
            }
            RemoteBotChatEffect::LoadOlder { host_id, bot_id, request, before, limit } => {
                let mut op = aiden_json::json!({
                    "operation": "botSessionEntries",
                    "resourceId": bot_id,
                    "before": before,
                });
                if let Some(lim) = limit
                    && let Some(obj) = op.as_object_mut()
                {
                    obj.insert("limit".to_owned(), aiden_json::Value::from(lim.clamp(1, 100) as i64));
                }
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::Older {
                    generation,
                    request,
                    result: res.and_then(|value| {
                        RemoteBotSessionEntriesPage::from_wire(&value).ok_or_else(|| {
                            RemoteCallError::new("invalid_response", "Aiden couldn’t load older messages.")
                        })
                    }),
                });
            }
            RemoteBotChatEffect::UploadAttachment { host_id, resource_id, send_key, body } => {
                let op = aiden_json::json!({
                    "operation": "uploadBotAttachment",
                    "resourceId": resource_id,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::PhotoUploaded {
                    generation,
                    send_key,
                    result: res.map(|value| value.get("id").and_then(serde_json::Value::as_str).map(str::to_owned)),
                });
            }
            RemoteBotChatEffect::BotSend { host_id, resource_id, idempotency_key, body } => {
                let op = aiden_json::json!({
                    "operation": "botSend",
                    "resourceId": resource_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::SendResult {
                    generation,
                    key: idempotency_key,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::RespondApproval { host_id, resource_id, idempotency_key, body } => {
                let op = aiden_json::json!({
                    "operation": "respondApproval",
                    "resourceId": resource_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::ApprovalAnswer {
                    generation,
                    wait_id: resource_id,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::AnswerQuestion { host_id, resource_id, item_id, idempotency_key, body } => {
                let op = aiden_json::json!({
                    "operation": "botAnswerQuestion",
                    "resourceId": resource_id,
                    "itemId": item_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::QuestionAnswer {
                    generation,
                    wait_id: item_id,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::AnswerHandoff { host_id, resource_id, item_id, idempotency_key, body } => {
                let op = aiden_json::json!({
                    "operation": "botAnswerHandoff",
                    "resourceId": resource_id,
                    "itemId": item_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::HandoffAnswer {
                    generation,
                    wait_id: item_id,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::HandoffOpenOnMac { host_id, resource_id, item_id, idempotency_key } => {
                let op = aiden_json::json!({
                    "operation": "botHandoffOpenOnMac",
                    "resourceId": resource_id,
                    "itemId": item_id,
                    "idempotencyKey": idempotency_key,
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::HandoffOpen {
                    generation,
                    wait_id: item_id,
                    result: res.map(|value| value.get("opened").and_then(serde_json::Value::as_bool).unwrap_or(false)),
                });
            }
            RemoteBotChatEffect::OpenExternal { url } => {
                if app.env.opener.open(OpenRequest::Url(url)).is_err()
                    && let Some(active) =
                        app.bots_ui.remote_bot.as_mut().filter(|active| active.generation == generation)
                {
                    active.state.on_open_external_failed();
                }
            }
            RemoteBotChatEffect::AnswerAccess { host_id, resource_id, item_id, idempotency_key, body } => {
                let op = aiden_json::json!({
                    "operation": "botAnswerAccessRequest",
                    "resourceId": resource_id,
                    "itemId": item_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::AccessAnswer {
                    generation,
                    wait_id: item_id,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::RespondPlan { host_id, resource_id, item_id, idempotency_key, body } => {
                let decision = body.get("decision").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
                let op = aiden_json::json!({
                    "operation": "botRespondPlan",
                    "resourceId": resource_id,
                    "itemId": item_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::PlanAnswer {
                    generation,
                    plan_id: item_id,
                    decision,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::WithdrawQueued { host_id, resource_id, item_id, idempotency_key, body } => {
                let op = aiden_json::json!({
                    "operation": "botWithdrawQueued",
                    "resourceId": resource_id,
                    "itemId": item_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::WithdrawResult {
                    generation,
                    submission_id: item_id,
                    result: res.map(|value| {
                        value.get("outcome").and_then(serde_json::Value::as_str).unwrap_or("withdrawn").to_owned()
                    }),
                });
            }
            RemoteBotChatEffect::RespondProposal { host_id, resource_id, item_id, idempotency_key, body } => {
                let op = aiden_json::json!({
                    "operation": "botRespondRoutineProposal",
                    "resourceId": resource_id,
                    "itemId": item_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::ProposalAnswer {
                    generation,
                    proposal_id: item_id,
                    result: res.and_then(|value| {
                        let status =
                            value.get("status").and_then(serde_json::Value::as_str).map(str::to_owned).ok_or_else(
                                || RemoteCallError::new("invalid_response", "Aiden couldn’t send that answer."),
                            )?;
                        let routine_id = value.get("routineId").and_then(serde_json::Value::as_str).map(str::to_owned);
                        Ok((status, routine_id))
                    }),
                });
            }
            RemoteBotChatEffect::RequestConnection { host_id, resource_id, idempotency_key, body } => {
                let op = aiden_json::json!({
                    "operation": "botConnectionRequest",
                    "resourceId": resource_id,
                    "idempotencyKey": idempotency_key,
                    "body": aiden_json::Value::from(body),
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::ConnectionRequest {
                    generation,
                    result: res.map(|value| {
                        value
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned)
                    }),
                });
            }
            RemoteBotChatEffect::BotPause { host_id, resource_id, idempotency_key } => {
                let op = aiden_json::json!({
                    "operation": "botPause",
                    "resourceId": resource_id,
                    "idempotencyKey": idempotency_key,
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::PauseResult {
                    generation,
                    pause: true,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::BotUnpause { host_id, resource_id, idempotency_key } => {
                let op = aiden_json::json!({
                    "operation": "botUnpause",
                    "resourceId": resource_id,
                    "idempotencyKey": idempotency_key,
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::PauseResult {
                    generation,
                    pause: false,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::BotStop { host_id, resource_id, idempotency_key } => {
                let op = aiden_json::json!({
                    "operation": "botStop",
                    "resourceId": resource_id,
                    "idempotencyKey": idempotency_key,
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::StopResult {
                    generation,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::BotResume { host_id, resource_id, idempotency_key } => {
                let op = aiden_json::json!({
                    "operation": "botResume",
                    "resourceId": resource_id,
                    "idempotencyKey": idempotency_key,
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::TurnResult {
                    generation,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::BotDismiss { host_id, resource_id, idempotency_key } => {
                let op = aiden_json::json!({
                    "operation": "botDismiss",
                    "resourceId": resource_id,
                    "idempotencyKey": idempotency_key,
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::TurnResult {
                    generation,
                    result: res.map(|_| ()),
                });
            }
            RemoteBotChatEffect::LoadImage { host_id, resource_id, item_id } => {
                let op = aiden_json::json!({
                    "operation": "botSessionImage",
                    "resourceId": resource_id,
                    "itemId": item_id,
                });
                spawn_peer_bot_call(app, host_id, op, move |res| RemoteBotIncoming::ImageResult {
                    generation,
                    item_id,
                    result: res.and_then(|value| {
                        let mime = value
                            .get("mimeType")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                            .ok_or_else(|| RemoteCallError::new("invalid_response", "Invalid image response."))?;
                        let bytes = value
                            .get("bytes")
                            .and_then(serde_json::Value::as_array)
                            .and_then(|items| {
                                items
                                    .iter()
                                    .map(|item| item.as_u64().and_then(|byte| u8::try_from(byte).ok()))
                                    .collect::<Option<Vec<u8>>>()
                            })
                            .ok_or_else(|| RemoteCallError::new("invalid_response", "Invalid image response."))?;
                        Ok((mime, bytes))
                    }),
                });
            }
            RemoteBotChatEffect::CopyText { text } => {
                app.bots_ui.copy_next = Some(text);
            }
            RemoteBotChatEffect::MarkSeen { key, reply_at } => {
                app.bots_ui.sidebar.remote_seen = aiden_shared::bots::remote_bot_seen::with_remote_bot_seen(
                    &app.bots_ui.sidebar.remote_seen,
                    &key,
                    Some(reply_at),
                );
                save_remote_seen(app);
            }
            RemoteBotChatEffect::OpenBotList => {
                app.navigate(Route::NotFound { pathname: BOTS_PATH.to_owned() });
            }
            RemoteBotChatEffect::PickAttachments { host_id, bot_id } => {
                app.bots_ui.pick_remote_files_for = Some((host_id, bot_id));
            }
        }
    }
}

fn ensure_active_remote_bot(app: &mut App, host_id: &str, bot_id: &str) {
    let matches = app
        .bots_ui
        .remote_bot
        .as_ref()
        .is_some_and(|active| active.state.host_id == host_id && active.state.bot_id == bot_id);
    if !matches {
        open_remote_bot(app, host_id, bot_id);
    }
}

fn handle_remote_bot_action(app: &mut App, host_id: &str, bot_id: &str, action: RemoteBotChatAction) {
    ensure_active_remote_bot(app, host_id, bot_id);
    if matches!(action, RemoteBotChatAction::Reload) {
        app.peers.manager.wake();
    }
    let Some(active) = &mut app.bots_ui.remote_bot else {
        return;
    };
    let generation = active.generation;
    let effects = active.state.dispatch(action, &mut active.edits);
    let (draft, attachments) = (active.state.draft.clone(), active.state.attachments.clone());
    let now_ms = app.env.clock.now_ms();
    save_remote_bot_draft(
        &mut app.bots_ui.remote_drafts,
        &mut app.bots_ui.remote_staged_attachments,
        host_id,
        bot_id,
        &draft,
        &attachments,
        now_ms,
    );
    run_remote_bot_effects(app, generation, effects);
    show_remote_bot_notices(app);
    app.sync();
}

fn handle_remote_bot_text(app: &mut App, host_id: &str, bot_id: &str, text: BotPaneText) {
    ensure_active_remote_bot(app, host_id, bot_id);
    let now_ms = app.env.clock.now_ms();
    if let Some(active) = &mut app.bots_ui.remote_bot {
        active.state.on_text(text);
        let (draft, attachments) = (active.state.draft.clone(), active.state.attachments.clone());
        save_remote_bot_draft(
            &mut app.bots_ui.remote_drafts,
            &mut app.bots_ui.remote_staged_attachments,
            host_id,
            bot_id,
            &draft,
            &attachments,
            now_ms,
        );
    }
}

fn remote_bot_edits_mut(app: &mut App) -> &mut BotChatPaneEdits {
    match &mut app.bots_ui.remote_bot {
        Some(active) => &mut active.edits,
        None => &mut app.bots_ui.remote_bot_fallback_edits,
    }
}

fn remote_bot_chat_route_view(s: &App, host_id: &str, bot_id: &str) -> El {
    let (p, t, _) = kit(s);
    let host_a = host_id.to_owned();
    let bot_a = bot_id.to_owned();
    let host_t = host_id.to_owned();
    let bot_t = bot_id.to_owned();
    let on_action = Rc::new(move |app: &mut App, action: RemoteBotChatAction| {
        handle_remote_bot_action(app, &host_a, &bot_a, action);
    });
    let on_text = Rc::new(move |app: &mut App, text: BotPaneText| {
        handle_remote_bot_text(app, &host_t, &bot_t, text);
    });
    let feed_row =
        s.bots_ui.sidebar.remote_feeds.get(host_id).and_then(|feed| feed.bots.iter().find(|bot| bot.id == bot_id));
    let semantic_avatar =
        feed_row.and_then(|row| row.avatar.as_ref()).and_then(|av| av.semantic.as_ref()).cloned().unwrap_or_default();
    let bot_display_name = feed_row
        .map(|row| row.name.clone())
        .filter(|n| !n.is_empty())
        .or_else(|| {
            s.bots_ui
                .remote_bot
                .as_ref()
                .filter(|active| active.state.host_id == host_id && active.state.bot_id == bot_id)
                .map(|active| active.state.bot_name.clone())
        })
        .unwrap_or_else(|| "Bot".to_owned());
    let photo_key = format!("{host_id}/{bot_id}");
    let photo_entry = s.bots_ui.sidebar.remote_photos.get(&photo_key);
    let photo_url = photo_entry.and_then(|photo| photo.src.clone());
    let photo_pixels = photo_entry.and_then(|photo| {
        s.bots_ui
            .remote_photo_pixels
            .get(&photo_key)
            .filter(|(rev, _)| rev == &photo.revision)
            .map(|(_, pixels)| pixels.clone())
    });
    let avatar_bot_id = bot_id.to_owned();
    let avatar_pal = p;
    let md_theme = aiden_markdown::MarkdownTheme::new(&s.applied, s.applied.reduce_motion);
    let hooks = RemoteBotChatViewHooks {
        render_avatar: Some(Rc::new(move |working: bool| {
            let mut props =
                aiden_feature_bots::bot_avatar::BotAvatarProps::new(semantic_avatar.clone(), bot_display_name.clone())
                    .bot_id(avatar_bot_id.clone())
                    .size(aiden_feature_bots::bot_avatar::BotAvatarSize::Small)
                    .working(working);
            if let Some(url) = &photo_url {
                props = props
                    .photo_loading(aiden_feature_bots::bot_avatar::PhotoLoading::Visible)
                    .photo(url.clone(), photo_pixels.clone());
            }
            aiden_feature_bots::bot_avatar::bot_avatar(&props, &avatar_pal)
        })),
        render_markdown: Some(Rc::new(
            move |row_key: &str, body: &str, _pal: &aiden_ui::Pal, _typo: &aiden_ui::Type| {
                aiden_markdown::ChatMarkdown::<App>::new(row_key.to_owned(), body.to_owned()).build(&md_theme)
            },
        )),
    };
    let inner = match s
        .bots_ui
        .remote_bot
        .as_ref()
        .filter(|active| active.state.host_id == host_id && active.state.bot_id == bot_id)
    {
        Some(active) => remote_bot_chat_view_with_hooks(
            &active.state,
            &active.edits,
            remote_bot_edits_mut,
            &hooks,
            on_action,
            on_text,
            &p,
            &t,
        ),
        None => {
            let preview = build_remote_bot_state(s, host_id, bot_id);
            remote_bot_chat_view_with_hooks(
                &preview,
                &s.bots_ui.remote_bot_fallback_edits,
                remote_bot_edits_mut,
                &hooks,
                on_action,
                on_text,
                &p,
                &t,
            )
        }
    };
    col().key("remote-bot-chat-page").w_full().h_full().min_h(0.0).fill(p.window_base).child(inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use aiden_rune_test::Harness;

    fn base_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = crate::app::LaunchEnv {
            platform: aiden_core::Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        let paths = crate::launch::test_profile(dir.path());
        crate::launch::bootstrap(&paths).expect("bootstrap");
        let mut app = App::new(paths, env);
        drop(aiden_feature_onboarding::host::OnboardingHost::set_onboarding_outcome(
            &mut app,
            aiden_settings_core::onboarding::OnboardingOutcome::Completed,
            None,
        ));
        app.onboarding_ui.open = false;
        (dir, app)
    }

    fn test_app() -> (tempfile::TempDir, App) {
        let (dir, mut app) = base_app();
        let bot = app
            .services
            .bots
            .runtime
            .bot_store
            .create_with_id(
                "bot-ui-test",
                &aiden_bots::types::BotCreateInput::new("Planner", "Helps plan meals").description("Helps plan meals"),
            )
            .expect("seed bot");
        app.services.bots.run_on_test_runtime();
        app.bots_ui.open_bot(Some(&bot), &bot.id);
        app.bots_ui.panel_open = true;
        (dir, app)
    }

    fn configured_app() -> (tempfile::TempDir, App) {
        let (dir, mut app) = base_app();
        crate::providers::save_provider(
            &app.services.stores,
            &aiden_provider_prefs::types::Provider {
                id: "custom:box".to_owned(),
                kind: "openai".to_owned(),
                label: "Box".to_owned(),
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                models: vec!["local-model".to_owned()],
                default_model: Some("local-model".to_owned()),
                deployment: Some("local".to_owned()),
                ..Default::default()
            },
        )
        .expect("save provider");
        app.reload_providers();
        let runtime = &app.services.bots.runtime;
        runtime.app_service.initialize().expect("initialize");
        app.services.bots.acknowledge_notice("continue_full", false).expect("notice");
        let catalog = runtime.capability_catalog_snapshot().expect("catalog");
        let (provider_id, model_id) = catalog
            .catalog
            .providers
            .iter()
            .find_map(|provider| provider.models.first().map(|model| (provider.id.clone(), model.id.clone())))
            .expect("provider in catalog");
        let bot = runtime
            .app_service
            .create_bot(aiden_bots::application_service::CreateBotApplicationInput {
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: None,
                bot: aiden_bots::types::BotCreateInput::new("Planner", "Helps plan meals"),
                access: Some(aiden_bots::application_service::AppBotAccessUpdate {
                    access_mode: "full".to_owned(),
                    catalog_revision: catalog.catalog.revision,
                    confirmed_foreground: Some(true),
                    provider_id: Some(provider_id),
                    model_id: Some(model_id),
                    vision_model: None,
                    web_search_enabled: None,
                    custom: None,
                }),
                grant_full_web_search: false,
                preset_id: None,
                source: None,
            })
            .expect("create bot");
        app.services.bots.run_on_test_runtime();
        app.bots_ui.open_bot(Some(&bot), &bot.id);
        app.bots_ui.panel_open = true;
        (dir, app)
    }

    #[test]
    fn every_bot_panel_tab_renders_real_feature_view_without_placeholders() {
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);

        let tab_expectations: &[(&str, &str)] = &[
            ("settings", "bot-model-picker-trigger"),
            ("browser", "bot-browser-panel"),
            ("computer", "bot-panel-body"),
            ("routines", "bot-routines-view"),
            ("watches", "bot-connector-watches"),
            ("memory", "bot-memory-page"),
            ("learning", "bot-panel-body"),
            ("open_work", "bot-open-work-content"),
            ("peers", "bot-peer-manager-dialog"),
        ];

        for (tab, expected_key) in tab_expectations {
            h.update(|s, _| {
                s.bots_ui.panel_tab = (*tab).to_owned();
                if *tab == "routines" {
                    s.bots_ui.routine_model_dialog = Some(BotRoutineModelDialogState {
                        routine_name: "Morning check".to_owned(),
                        settings: None,
                        load_error: false,
                        catalog: None,
                        mode_selected: false,
                        primary: None,
                        fallback_enabled: false,
                        fallback: None,
                        conflict: None,
                        busy: false,
                        error: None,
                        message: None,
                        runs: Vec::new(),
                    });
                }
            });
            assert!(
                h.by_key(expected_key).is_some(),
                "tab `{tab}` should render real feature view key `{expected_key}`"
            );
            assert!(h.by_label(&format!("Bot panel: {tab}")).is_none(), "tab `{tab}` must not render placeholder text");
            if *tab == "routines" {
                assert!(h.by_key("bot-event-routines").is_some());
                assert!(h.by_key("bot-routines-list").is_some());
                assert!(h.by_key("bot-routine-model-dialog").is_some());
            }
        }
    }

    #[test]
    fn bot_chat_pane_mounts_header_pause_and_mode_bar() {
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);
        h.update(|s, _| {
            s.bots_ui.chat_pause.session_state =
                BotSessionState::Paused { since: 1_000, by: "person".to_owned(), interrupted: None };
            s.bots_ui.composer_mode_bar_open = true;
        });

        assert!(h.by_key("bot-chat-name-pill").is_some(), "bot_chat_name_pill mounted");
        assert!(h.by_key("bot-chat-actions").is_some(), "bot_chat_actions mounted");
        assert!(h.by_key("bot-chat-pause-slot").is_some(), "bot_chat_pause_slot mounted");
        assert!(h.by_key("composer-send").is_some(), "bot_mode_composer_bar mounted");
    }

    /// Lets background work land until `done`.
    fn wait_for(h: &mut Harness<App>, what: &str, done: impl Fn(&App) -> bool) {
        wait_until(h, what, |h| done(h.state()));
    }

    fn wait_until(h: &mut Harness<App>, what: &str, done: impl Fn(&Harness<App>) -> bool) {
        for _ in 0..400 {
            h.update(|s, tx| {
                super::super::live::poll(s, tx);
            });
            h.settle();
            if done(h) {
                return;
            }
            // Real workers, so a real (short) wait.
            std::thread::park_timeout(std::time::Duration::from_millis(10));
        }
        panic!("{what} never happened; notices: {:?}", h.state().live_toasts());
    }

    #[test]
    fn the_permissions_dialog_saves_where_a_bot_may_start_chats() {
        let (dir, app) = test_app();
        let folder = dir.path().join("repo");
        std::fs::create_dir_all(&folder).expect("project folder");
        let record = aiden_json::json!({
            "id": "repo", "name": "Repo", "folderPath": folder.to_string_lossy().into_owned(), "permission": "ask",
            "createdAt": 1_767_225_600_000.0, "updatedAt": 1_767_225_600_000.0,
        });
        app.services.bots.runtime.tool_ctx.stores.save_workspace(&record, None).expect("save workspace");
        let mut h = Harness::mount(
            app,
            |s, cx| rune::col().child(route_view(s, cx, "/bots/bot-ui-test")).children(overlays(s, cx)),
            (1280.0, 4000.0),
            true,
        );
        h.update(|s, _| open_bot_settings_panel(s));
        wait_for(&mut h, "the summary", |s| s.bots_ui.advanced.chat_places_summary == "Nowhere yet");
        h.click("ba-chat-places-btn");
        wait_for(&mut h, "the workspaces", |s| {
            s.bots_ui.chat_places.as_ref().is_some_and(|dialog| dialog.view.is_some() && dialog.started.is_some())
        });
        h.click("bot-chat-places-picker");
        h.settle();
        h.click("bot-chat-places-option-repo");
        h.settle();
        h.click("bot-chat-places-add");
        wait_for(&mut h, "the save", |s| {
            s.bots_ui.advanced.chat_places_summary == "Repo"
                && s.bots_ui.chat_places.as_ref().is_some_and(|dialog| !dialog.saving && dialog.candidate.is_empty())
        });
        let store = &h.state().services.bots.runtime.services.chat_place_store;
        assert_eq!(store.list("bot-ui-test").len(), 1);

        // A refused stop shows in the dialog and frees its buttons.
        h.update(|s, _| {
            if let Some(dialog) = &mut s.bots_ui.chat_places {
                dialog.stopping = Some("chat-1".to_owned());
            }
            land_change(s, true, STOP_STARTED_CHAT, Err("This Bot didn't start that chat.".to_owned()));
        });
        let dialog = h.state().bots_ui.chat_places.as_ref().expect("still open");
        assert_eq!(dialog.error.as_deref(), Some("This Bot didn't start that chat."));
        assert!(dialog.stopping.is_none());
        h.click("bot-chat-places-cancel");
        assert!(h.state().bots_ui.chat_places.is_none());
    }

    #[test]
    fn the_bots_list_opens_pins_pauses_and_asks_before_a_delete() {
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, crate::view::view, (1280.0, 900.0), true);
        h.update(|s, _| {
            s.navigate(aiden_shell_core::route::Route::parse("/bots"));
            s.sync();
        });
        let more = aiden_feature_bots::bot_sidebar::more_key("bot-ui-test");
        wait_for(&mut h, "the list", |s| s.bots_ui.sidebar.bots_data.as_ref().is_some_and(|bots| bots.len() == 1));

        assert!(h.click(&more), "the row has its menu button");
        h.settle();
        assert!(h.click("bot-menu-item-pause"), "the menu opens: {:?}", h.state().bots_ui.sidebar.menu);
        assert!(h.state().bots_ui.sidebar.menu.is_none(), "the press reached Pause");
        wait_for(&mut h, "the pause", |s| {
            s.services.bots.runtime.pause_store.get("bot-ui-test").is_ok_and(|p| p.is_some())
        });

        h.click(&more);
        h.settle();
        h.click("bot-menu-item-delete");
        h.settle();
        assert_eq!(
            h.state().bots_ui.delete_confirm.as_ref().map(|confirm| confirm.bot_id.as_str()),
            Some("bot-ui-test"),
            "a delete asks first"
        );
        assert!(h.state().services.bots.get_bot("bot-ui-test").expect("read").is_some());
        h.update(|s, _| s.bots_ui.delete_confirm = None);

        h.click(&aiden_feature_bots::bot_sidebar::row_key("bot-ui-test"));
        h.settle();
        assert_eq!(h.state().route().path(), "/bots/bot-ui-test");
    }

    #[test]
    fn the_files_tab_lists_and_shows_only_the_bots_own_files() {
        let (dir, app) = test_app();
        let home = app.services.bots.runtime.managed_workspace.provision("bot-ui-test", None).expect("bot home");
        let home = std::path::PathBuf::from(home.home_path);
        std::fs::write(home.join("notes.md"), "Milk and eggs").expect("bot file");
        let secret = dir.path().join("secret.md");
        std::fs::write(&secret, "private").expect("outside file");
        std::os::unix::fs::symlink(&secret, home.join("planted.md")).expect("planted link");
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 2000.0), true);
        h.update(|s, _| open_bot_panel(s, "files"));
        wait_until(&mut h, "the note is listed", |h| h.by_role("button", "notes.md").is_some());
        let note = h.by_role("button", "notes.md").expect("the note");
        h.click_node(&note);
        wait_until(&mut h, "the note is shown", |h| h.by_key("bot-files-contents").is_some());

        h.update(|s, _| super::super::files::open_file(s, "planted.md"));
        wait_until(&mut h, "the link is refused", |h| h.by_key("bot-files-retry").is_some());
        assert!(h.by_key("bot-files-contents").is_none(), "a link out of the folder is not followed");
    }

    #[test]
    fn the_settings_tab_changes_the_bots_monthly_limit() {
        let (_dir, app) = test_app();
        app.services.limits.spending.set_bot_limit("bot-ui-test", Some(Some(5.0))).expect("limit");
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 4000.0), true);
        h.update(|s, _| open_bot_panel(s, "settings"));
        h.settle();
        h.click("bot-spending-limit-select");
        h.settle();
        h.click("bot-spending-limit-option--25.00");
        h.settle();
        let saved = h.state().services.limits.spending.own_bot_limit("bot-ui-test").expect("read");
        assert_eq!(saved, Some(Some(25.0)));
        assert!(h.by_key("bot-spending-limit-options").is_none(), "the choices close");
    }

    fn assert_no_refusal(app: &App) {
        let toasts = app.live_toasts();
        assert!(!toasts.iter().any(|title| title.contains("here yet")), "refused notice shown: {toasts:?}");
    }

    fn project_skill(app: &App, name: &str) -> String {
        let runtime = &app.services.bots.runtime;
        if runtime.managed_workspace.resolve("bot-ui-test").is_err() {
            runtime.managed_workspace.provision("bot-ui-test", None).expect("provision bot home");
        }
        let proposed = app
            .services
            .bots
            .runtime
            .services
            .skill_proposals
            .propose(
                "bot-ui-test",
                &aiden_bots::skills::BotSkillDraft {
                    name: name.to_owned(),
                    description: "Summarize the day.".to_owned(),
                    instructions: "Check calendar and tasks.".to_owned(),
                },
                Some("Helpful each morning."),
            )
            .expect("propose skill");
        match proposed {
            aiden_bots::skills::BotSkillProposeOutcome::Ok { proposal_id } => proposal_id,
            other => panic!("expected skill proposal, got {other:?}"),
        }
    }

    #[test]
    fn a_skill_card_is_added_or_dropped_for_real() {
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);
        // One card at a time: the next skill is only offered once this one is answered.
        for (name, decision, settled) in [("daily-brief", "add", "added"), ("weekly-review", "dismiss", "dismissed")] {
            let card = BotCard::Skill { proposal_id: project_skill(h.state(), name) };
            h.state().services.bots.answer_card_async("bot-ui-test", card.clone(), decision.to_owned());
            wait_for(&mut h, "the skill answer lands", |s| s.bots_ui.chat_pane.card_receipt(&card) == Some(settled));
        }
        assert_no_refusal(h.state());
    }

    #[test]
    fn browser_tab_actions_use_the_real_browser_service_without_notices() {
        let (_dir, mut app) = test_app();
        app.bots_ui.browser_tab.workspace_id = "ws-ui-test".to_owned();
        app.bots_ui.browser_tab.menu_open = true;
        app.bots_ui.panel_tab = "browser".to_owned();
        handle_bot_browser_action(&mut app, BotBrowserToolbarAction::ToggleMenu);
        assert!(!app.bots_ui.browser_tab.menu_open);
        handle_bot_browser_action(&mut app, BotBrowserToolbarAction::BackToActivity);
        assert_eq!(app.bots_ui.panel_tab, "settings");
        for action in [
            BotBrowserToolbarAction::GoBack { tab_id: "tab-1".to_owned() },
            BotBrowserToolbarAction::GoForward { tab_id: "tab-1".to_owned() },
            BotBrowserToolbarAction::Reload { tab_id: "tab-1".to_owned(), ignore_cache: true },
            BotBrowserToolbarAction::Stop { tab_id: "tab-1".to_owned() },
            BotBrowserToolbarAction::OpenExternal {
                tab_id: "tab-1".to_owned(),
                url: "https://example.com/".to_owned(),
            },
            BotBrowserToolbarAction::SelectTab { tab_id: "tab-1".to_owned() },
            BotBrowserToolbarAction::CloseTab { tab_id: "tab-1".to_owned() },
        ] {
            handle_bot_browser_action(&mut app, action);
        }
        assert_no_refusal(&app);
        run_effects(
            &mut app,
            vec![
                BotChatEffect::OpenHandoff { bot_id: "bot-ui-test".to_owned(), wait_id: "wait-1".to_owned() },
                BotChatEffect::OpenHandoffPage { url: "https://example.com/".to_owned() },
            ],
        );
        assert_no_refusal(&app);
    }

    #[test]
    fn chat_header_pin_persists_and_delete_confirms_with_real_delete() {
        let (_dir, mut app) = configured_app();
        let bot_id = app.bots_ui.active_bot_id.clone().expect("open bot");
        handle_bot_header_action(&mut app, BotHeaderAction::Pin);
        assert!(app.bots_ui.chat_header.pinned);
        assert!(app.bots_ui.sidebar.is_pinned(&bot_id));
        let persisted = std::fs::read_to_string(app.paths.user_data.join(crate::ui_state::RUST_UI_STATE_FILE))
            .expect("pin persisted to disk");
        assert!(persisted.contains(&bot_id), "{persisted}");
        handle_bot_header_action(&mut app, BotHeaderAction::Pin);
        assert!(!app.bots_ui.chat_header.pinned);
        assert!(!app.bots_ui.sidebar.is_pinned(&bot_id));

        handle_bot_header_action(&mut app, BotHeaderAction::Delete);
        let confirm = app.bots_ui.delete_confirm.clone().expect("delete confirmation");
        assert_eq!(confirm.bot_id, bot_id);
        assert_eq!(confirm.bot_name, "Planner");
        confirm_delete_bot(&mut app);
        assert!(app.bots_ui.delete_confirm.is_none());
        assert!(app.services.bots.get_bot(&bot_id).expect("lookup").is_none(), "Bot deleted");
        assert_eq!(app.bots_ui.active_bot_id, None);
        assert_eq!(parse_bots_route(&app.route().path()), Some(DesktopBotsRoute::Home));
        assert_no_refusal(&app);
    }

    #[test]
    fn bot_composer_slash_menu_filters_and_selects_with_keyboard_and_click() {
        let (_dir, mut app) = test_app();
        app.bots_ui.chat_pane.on_snapshot(aiden_feature_bots_pages::chat_pane::BotLiveSnapshot::empty("bot-ui-test"));
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);
        h.focus("bcp-composer");
        h.type_text("/mem");
        h.settle();
        assert!(h.by_key("bot-composer-slash-palette").is_some(), "slash palette opens");
        let options: Vec<String> =
            h.all_by_role("option").into_iter().filter_map(|node| node.info.label.clone()).collect();
        assert!(options.iter().any(|label| label.contains("Memory")), "{options:?}");
        assert!(!options.iter().any(|label| label.contains("Bot settings")), "{options:?}");
        h.press("Enter");
        h.settle();
        assert_eq!(h.state().bots_ui.panel_tab, "memory");
        assert_eq!(h.state().bots_ui.chat_pane.draft, "");
        assert_no_refusal(h.state());

        h.update(|s, _| {
            s.bots_ui.panel_tab = "memory".to_owned();
            s.bots_ui.chat_pane.draft = "/".to_owned();
            s.bots_ui.chat_edits.composer.replace_text("/");
            s.bots_ui.composer_slash_selected = 0;
            s.bots_ui.composer_slash_dismissed = None;
        });
        h.settle();
        h.focus("bcp-composer");
        h.press("ArrowDown");
        h.press("Enter");
        h.settle();
        assert_eq!(h.state().bots_ui.panel_tab, "settings");

        h.update(|s, _| {
            s.bots_ui.chat_pane.draft = "/openwork".to_owned();
            s.bots_ui.chat_edits.composer.replace_text("/openwork");
            s.bots_ui.composer_slash_selected = 0;
            s.bots_ui.composer_slash_dismissed = None;
        });
        h.settle();
        let option = h.by_key("bot-slash-opt-openwork").expect("openwork option");
        h.click_node(&option);
        h.settle();
        assert_eq!(h.state().bots_ui.panel_tab, "open_work");
        assert_eq!(h.state().bots_ui.chat_pane.draft, "");

        h.update(|s, _| {
            s.bots_ui.chat_pane.draft = "/".to_owned();
            s.bots_ui.chat_edits.composer.replace_text("/");
            s.bots_ui.composer_slash_dismissed = None;
        });
        h.settle();
        h.focus("bcp-composer");
        h.press("Escape");
        h.settle();
        assert!(h.by_key("bot-composer-slash-palette").is_none(), "Escape dismisses the slash menu");
        assert_no_refusal(h.state());
    }

    #[test]
    fn pause_card_dismiss_uses_the_real_dismiss_request() {
        let (_dir, mut app) = test_app();
        let mut snapshot = aiden_feature_bots_pages::chat_pane::BotLiveSnapshot::empty("bot-ui-test");
        snapshot.epoch = "e1".to_owned();
        snapshot.state = BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None };
        app.bots_ui.chat_pane.on_snapshot(snapshot);
        app.bots_ui.chat_pause.session_state =
            BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None };
        handle_bot_pause_action(&mut app, BotChatPauseAction::DismissInterrupted);
        assert_eq!(app.bots_ui.chat_pane.hidden_interrupted_submission.as_deref(), Some("s1"));
        assert_no_refusal(&app);
    }

    #[test]
    fn computer_section_and_tab_actions_use_the_real_bot_computer_service() {
        let (_dir, mut app) = test_app();
        handle_bot_computer_section_action(
            &mut app,
            BotComputerSectionAction::OpenConfirm(
                aiden_feature_bots_pages::computer_section::BotComputerConfirm::Reset,
            ),
        );
        assert_eq!(
            app.bots_ui.computer_section.confirm,
            Some(aiden_feature_bots_pages::computer_section::BotComputerConfirm::Reset)
        );
        handle_bot_computer_section_action(&mut app, BotComputerSectionAction::CancelConfirm);
        assert!(app.bots_ui.computer_section.confirm.is_none());
        handle_bot_computer_section_action(&mut app, BotComputerSectionAction::Give);
        assert!(app.bots_ui.computer_section.acting);
        handle_bot_computer_section_action(&mut app, BotComputerSectionAction::ConfirmRemove);
        assert!(app.bots_ui.computer_section.acting);
        assert!(app.bots_ui.computer_section.confirm.is_none());

        let status = serde_json::json!({
            "supported": true,
            "status": {
                "setup": { "kind": "ready", "baseVersion": "26.6.2", "baseBuild": "25G83", "updateAvailable": false },
                "settings": { "maxRunning": 2, "idleStopMinutes": 10 },
                "diskUsedBytes": 0,
                "computers": [{
                    "botId": "bot-ui-test",
                    "vmName": "aiden-bot-0123456789abcdef",
                    "state": "running",
                    "baseBuild": "25G83",
                    "outdated": false,
                    "controller": "bot",
                    "activity": "Clicking Save"
                }],
                "requirements": {
                    "downloadBytes": 1,
                    "baseDiskBytes": 1,
                    "setupFreeBytes": 1,
                    "memoryPerComputerBytes": 1,
                    "baseVersion": "26.6.2"
                }
            }
        });
        super::super::panel::land(&mut app, BotPanelPart::Computer, Ok(status));
        assert!(!app.bots_ui.computer_section.acting);
        assert!(app.bots_ui.computer_section.status.is_some());
        assert!(app.bots_ui.computer_tab.computer.is_some());

        app.bots_ui.computer_tab.supported = true;
        handle_bot_computer_tab_action(&mut app, BotComputerTabAction::StartComputer);
        assert!(app.bots_ui.computer_tab.starting);
        assert!(app.bots_ui.computer_tab.viewer_grants_requested.iter().any(|request| request.start));
        handle_bot_computer_tab_action(&mut app, BotComputerTabAction::TakeOver);
        assert!(app.bots_ui.computer_tab.control_busy);
        handle_bot_computer_tab_action(&mut app, BotComputerTabAction::ScreenInput);
        assert_eq!(
            app.bots_ui.computer_tab.computer.as_ref().expect("computer").controller,
            aiden_bot_computers::shared::BotComputerController::Person
        );
        handle_bot_computer_tab_action(&mut app, BotComputerTabAction::FloatOverChat);
        assert!(app.bots_ui.computer_tab.floating);
        handle_bot_computer_tab_action(&mut app, BotComputerTabAction::DockInPanel);
        assert!(!app.bots_ui.computer_tab.floating);
        app.bots_ui.computer_tab.on_stream_error("lost");
        handle_bot_computer_tab_action(&mut app, BotComputerTabAction::ReconnectScreen);
        assert!(app.bots_ui.computer_tab.stream_error.is_none());
        handle_bot_computer_tab_action(&mut app, BotComputerTabAction::BackToActivity);
        assert_eq!(app.bots_ui.panel_tab, "settings");
        assert_no_refusal(&app);
    }

    #[test]
    fn connector_watch_form_edits_create_update_toggle_and_remove_payloads_are_real() {
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);
        h.update(|s, _| {
            s.bots_ui.panel_tab = "watches".to_owned();
            handle_bot_connector_watch_action(s, ConnectorWatchAction::OpenAdd);
        });
        h.settle();
        h.focus("cw-name");
        h.type_text("Work receipts");
        h.settle();
        assert_eq!(h.state().bots_ui.connector_watches.draft.as_ref().map(|d| d.name.as_str()), Some("Work receipts"));
        h.update(|s, _| {
            handle_connector_watch_edit(s, ConnectorWatchEdit::Prompt("File the new receipts.".to_owned()));
            handle_connector_watch_edit(s, ConnectorWatchEdit::Template("mail_messages".to_owned()));
            handle_connector_watch_edit(s, ConnectorWatchEdit::SourceChoice("source-1".to_owned()));
            handle_connector_watch_edit(s, ConnectorWatchEdit::Sender("billing@example.com".to_owned()));
            handle_connector_watch_edit(s, ConnectorWatchEdit::Subject(" receipt ".to_owned()));
            handle_connector_watch_edit(s, ConnectorWatchEdit::SetInterval(15));
        });
        let draft = h.state().bots_ui.connector_watches.draft.clone().expect("draft");
        let create = connector_watch_change("bot-ui-test", &draft, "mutation-1").expect("create payload");
        assert_eq!(create.channel(), "bots:connectorWatches:create");
        let payload = create.input();
        assert_eq!(payload["botId"], "bot-ui-test");
        assert_eq!(payload["mutationId"], "mutation-1");
        assert_eq!(payload["sourceChoiceId"], "source-1");
        assert_eq!(payload["name"], "Work receipts");
        assert_eq!(payload["prompt"], "File the new receipts.");
        assert_eq!(payload["everyMinutes"], 15);
        assert_eq!(
            payload["condition"],
            serde_json::json!({
                "kind": "email", "unreadOnly": false, "sender": "billing@example.com", "subject": "receipt"
            })
        );
        h.update(|s, _| {
            handle_connector_watch_edit(s, ConnectorWatchEdit::Template("calendar_upcoming".to_owned()));
            handle_connector_watch_edit(s, ConnectorWatchEdit::SourceChoice("calendar-source".to_owned()));
            handle_connector_watch_edit(s, ConnectorWatchEdit::Timezone("America/New_York".to_owned()));
            handle_connector_watch_edit(s, ConnectorWatchEdit::LookAheadMinutes("120".to_owned()));
        });
        let draft = h.state().bots_ui.connector_watches.draft.clone().expect("draft");
        let calendar_payload =
            connector_watch_change("bot-ui-test", &draft, "mutation-2").expect("calendar payload").input();
        assert_eq!(calendar_payload["sourceChoiceId"], "calendar-source");
        assert_eq!(
            calendar_payload["condition"],
            serde_json::json!({ "kind": "calendar", "lookAheadMinutes": 120, "timezone": "America/New_York" })
        );

        h.update(|s, _| {
            let watch = aiden_feature_bots_pages::connector_watches::BotConnectorWatchView {
                id: "w-1".to_owned(),
                bot_id: "bot-ui-test".to_owned(),
                name: "Receipts".to_owned(),
                prompt: "File receipts".to_owned(),
                condition: aiden_feature_bots_pages::connector_watches::BotConnectorWatchCondition::Email {
                    unread_only: false,
                    sender: None,
                    subject: Some("receipt".to_owned()),
                },
                every_minutes: 30,
                revision: "r1".to_owned(),
                template_id: "mail_messages".to_owned(),
                enabled: true,
                state: "waiting".to_owned(),
                source: Default::default(),
                last_check_at: None,
                last_error: None,
            };
            s.bots_ui.connector_watches.watches.push(watch);
            handle_bot_connector_watch_action(s, ConnectorWatchAction::OpenEdit("w-1".to_owned()));
            assert_eq!(
                s.bots_ui.connector_watches.draft.as_ref().and_then(|draft| draft.editing_id.as_deref()),
                Some("w-1")
            );
            assert_eq!(s.bots_ui.connector_watch_edits.name.text, "Receipts");
            assert_eq!(
                s.bots_ui.connector_watch_edits.subject.text, "receipt",
                "editing keeps a filter the watch already has"
            );
            handle_connector_watch_edit(s, ConnectorWatchEdit::CancelDraft);
            assert!(s.bots_ui.connector_watches.draft.is_none());
            handle_bot_connector_watch_action(s, ConnectorWatchAction::RequestRemove("w-1".to_owned()));
            assert_eq!(s.bots_ui.connector_watches.confirm_remove_id.as_deref(), Some("w-1"));
            handle_bot_connector_watch_action(s, ConnectorWatchAction::ConfirmRemove);
            assert!(s.bots_ui.connector_watches.watches.is_empty());
            handle_bot_connector_watch_action(s, ConnectorWatchAction::OpenEdit("missing".to_owned()));
        });
        h.settle();
        h.update(|s, _| {
            let update_draft = ConnectorWatchDraft {
                editing_id: Some("w-1".to_owned()),
                expected_revision: Some("r1".to_owned()),
                name: "Receipts".to_owned(),
                prompt: "File receipts".to_owned(),
                sender: String::new(),
                every_minutes: 30,
                ..ConnectorWatchDraft::default()
            };
            let update = connector_watch_change("bot-ui-test", &update_draft, "mutation-3").expect("update payload");
            assert_eq!(update.channel(), "bots:connectorWatches:update");
            let payload = update.input();
            assert_eq!(payload["id"], "w-1");
            assert_eq!(payload["expectedRevision"], "r1");
            assert!(payload.get("sourceChoiceId").is_none());
            assert_no_refusal(s);
        });
    }

    #[test]
    fn event_routine_and_routine_editors_use_text_inputs_and_valid_payloads() {
        let (_dir, mut app) = test_app();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("rt");
        app.scheduled.runtime_handle = Some(rt.handle().clone());
        crate::bots::routine_events::ensure_desktop_bot_routines(&mut app).expect("the routine host starts");
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);
        h.update(|s, _| {
            s.bots_ui.panel_tab = "routines".to_owned();
            s.bots_ui.routines.clear();
        });
        h.settle();

        h.click("er-open-add");
        h.settle();
        h.focus("er-name");
        h.type_text("Orders");
        h.settle();
        h.focus("er-prompt");
        h.type_text("Summarize the order.");
        h.settle();
        h.update(|s, _| {
            handle_event_routine_editor_change(
                s,
                EventRoutineEditorChange::Kind(aiden_feature_bots_pages::event_routines::EventRoutineKind::FileChange),
            );
            handle_event_routine_editor_change(s, EventRoutineEditorChange::Folder("Inbox".to_owned()));
        });
        h.settle();
        h.focus("er-folder");
        h.press("mod+a");
        h.type_text("Inbox Extra");
        h.settle();
        let draft = h.state().bots_ui.event_routine_draft.as_ref().expect("event draft");
        assert_eq!(draft.name, "Orders");
        assert_eq!(draft.prompt, "Summarize the order.");
        assert_eq!(draft.folder, "Inbox Extra");
        let (editing, create) = event_routine_payload("bot-ui-test", draft).expect("create payload");
        assert!(!editing);
        assert_eq!(create["botId"], "bot-ui-test");
        assert_eq!(create["name"], "Orders");
        assert_eq!(create["trigger"], serde_json::json!({ "kind": "file_change", "folder": "Inbox Extra" }));
        h.update(|s, _| handle_bot_event_routine_action(s, BotEventRoutineAction::Submit));
        wait_for(&mut h, "saving closes the event editor", |s| s.bots_ui.event_routine_draft.is_none());
        assert_no_refusal(h.state());

        h.click("bot-routines-add");
        h.settle();
        h.focus("re-name");
        h.type_text("Weekly meal prep");
        h.settle();
        h.focus("re-prompt");
        h.type_text("Plan this week's meals.");
        h.settle();
        h.update(|s, _| {
            handle_routine_editor_change(s, RoutineEditorChange::Kind("weekly".to_owned()));
            handle_routine_editor_change(s, RoutineEditorChange::ToggleDay(0));
            handle_routine_editor_change(s, RoutineEditorChange::Time("08:41".to_owned()));
        });
        h.settle();
        let routine_draft = h.state().bots_ui.routine_editor.as_ref().expect("routine draft");
        assert_eq!(routine_draft.name, "Weekly meal prep");
        assert_eq!(routine_draft.prompt, "Plan this week's meals.");
        assert_eq!(routine_draft.time, "08:41");
        assert_eq!(routine_draft.days, vec![0, 1]);
        let create = routine_create_payload("bot-ui-test", routine_draft).expect("routine payload");
        let parsed = aiden_bots::scheduled_routines::parse_bot_routine_create(&create)
            .expect("real routine parser accepts the payload");
        assert_eq!(parsed.name, "Weekly meal prep");
        assert_eq!(parsed.prompt, "Plan this week's meals.");
        assert_eq!(
            parsed.schedule,
            aiden_bots::scheduled_routines::BotRoutineSchedule::Weekly { days: vec![0, 1], time: "08:41".to_owned() }
        );
        let mut update_draft = routine_draft.clone();
        update_draft.editing_id = Some("task-1".to_owned());
        update_draft.expected_updated_at = Some(10);
        let update = routine_update_payload("bot-ui-test", &update_draft).expect("update payload");
        let parsed_update = aiden_bots::scheduled_routines::parse_bot_routine_update(&update)
            .expect("real update parser accepts the payload");
        assert_eq!(parsed_update.id, "task-1");
        assert_eq!(parsed_update.expected_updated_at, 10);
        h.update(|s, _| handle_bot_routines_action(s, BotRoutinesAction::Save));
        wait_for(&mut h, "saving closes the editor", |s| s.bots_ui.routine_editor.is_none());
        assert_no_refusal(h.state());
    }

    #[test]
    fn an_open_work_change_left_unanswered_is_sent_again_as_the_same_change() {
        use crate::bots::pending_changes::ChangeOutcome;
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);
        h.update(|s, _| open_bot_panel(s, "open_work"));
        wait_for(&mut h, "open work is read", |s| !s.bots_ui.open_work_page.snapshot.revision.is_empty());
        // Aiden closed after saving the request and before it went out.
        let revision = h.state().bots_ui.open_work_page.snapshot.revision.clone();
        let editor = OpenWorkEditor { title: "Review invoice".to_owned(), ..OpenWorkEditor::default() };
        let add = open_work_add_mutation("00000000-0000-4000-8000-000000000001".to_owned(), revision, &editor);
        let saved = Arc::clone(&h.state().services.bots.runtime.pending_changes);
        let request = serde_json::json!(add);
        let now = h.state().env.clock.now_ms();
        let sent = saved
            .record("bot-ui-test", &ChangeSlot::OpenWork, add.mutation_id(), &request, now, Attempt::First)
            .expect("saved");
        saved.settle(&sent, ChangeOutcome::Unknown).expect("settle");

        h.update(|s, _| open_bot_panel(s, "open_work"));
        h.settle();
        assert_eq!(h.state().bots_ui.open_work_pending.len(), 1);
        h.click(&format!("ow-retry-{}", add.mutation_id()));
        wait_for(&mut h, "the change is confirmed", |s| {
            s.bots_ui.open_work_pending.is_empty() && s.bots_ui.open_work_page.snapshot.items.len() == 1
        });
        assert!(h.by_key(&format!("ow-retry-{}", add.mutation_id())).is_none());
        assert_eq!(saved.waiting("bot-ui-test", &ChangeSlot::OpenWork), Ok(Vec::new()));

        // Had the computer done it before Aiden closed, its own record settles the change.
        let sent = saved
            .record("bot-ui-test", &ChangeSlot::OpenWork, add.mutation_id(), &request, now, Attempt::First)
            .expect("saved");
        saved.settle(&sent, ChangeOutcome::Unknown).expect("settle");
        h.update(|s, _| open_bot_panel(s, "open_work"));
        wait_for(&mut h, "the computer's record settles it", |s| s.bots_ui.open_work_pending.is_empty());
        assert_eq!(h.state().bots_ui.open_work_page.snapshot.items.len(), 1);
    }

    #[test]
    fn learning_memory_and_open_work_pages_wire_real_inputs_and_actions() {
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);

        // Learning: real entries and Undo / Remove callbacks.
        h.update(|s, _| {
            s.bots_ui.panel_tab = "learning".to_owned();
            s.bots_ui.learning_overview = BotLearningOverview {
                lessons: vec![aiden_feature_bots_pages::learning_page::BotLearnedLesson {
                    id: "l1".to_owned(),
                    bot_id: "bot-ui-test".to_owned(),
                    lesson: "Put the totals first.".to_owned(),
                    source: "correction".to_owned(),
                    status: "active".to_owned(),
                    created_at: 1,
                }],
                follow_ups: Vec::new(),
                changes: vec![aiden_feature_bots_pages::learning_page::BotLearningChange {
                    id: "c1".to_owned(),
                    bot_id: "bot-ui-test".to_owned(),
                    at: 1,
                    kind: "memory_tidy".to_owned(),
                    summary: "Tidied memory".to_owned(),
                    undone_at: None,
                    undo_of: None,
                }],
            };
        });
        h.settle();
        assert_eq!(
            learning_remove_payload("bot-ui-test", "l1"),
            serde_json::json!({ "botId": "bot-ui-test", "lessonId": "l1" })
        );
        assert_eq!(
            learning_undo_payload("bot-ui-test", "c1"),
            serde_json::json!({ "botId": "bot-ui-test", "changeId": "c1" })
        );
        let remove = h.by_role("button", "Remove lesson: Put the totals first.").expect("remove lesson");
        h.click_node(&remove);
        h.settle();
        let undo = h.by_role("button", "Undo: Tidied memory").expect("undo change");
        h.click_node(&undo);
        h.settle();
        assert_no_refusal(h.state());

        // Memory: edit dialog uses a real Rune TextInput and Save submits the new text.
        let memory = Arc::clone(&h.state().services.bots.runtime.memory);
        std::fs::create_dir_all(h.state().paths.user_data.join("bots").join("bot-ui-test")).expect("bot folder");
        memory
            .apply(
                "bot-ui-test",
                aiden_bots::memory::BotMemoryTarget::Memory,
                &[aiden_bots::memory::BotMemoryOperation::Add { content: "Likes tea.".to_owned() }],
                &Default::default(),
            )
            .expect("seed memory");
        h.update(|s, _| open_bot_panel(s, "memory"));
        wait_for(&mut h, "memory is read", |s| !s.bots_ui.memory_page.view.memory.entries.is_empty());
        let entry = h.state().bots_ui.memory_page.view.memory.entries[0].id.clone();
        h.click(&format!("mem-edit-{entry}"));
        h.settle();
        h.focus("bot-memory-edit-input");
        h.press("mod+a");
        h.type_text("Likes oolong tea.");
        h.settle();
        assert_eq!(
            h.state().bots_ui.memory_page.edit_dialog.as_ref().map(|dialog| dialog.draft.as_str()),
            Some("Likes oolong tea.")
        );
        h.click("bot-memory-edit-save");
        wait_for(&mut h, "saving closes the dialog", |s| s.bots_ui.memory_page.edit_dialog.is_none());
        assert_eq!(memory.view("bot-ui-test").expect("memory").memory.entries[0].text, "Likes oolong tea.");
        assert_no_refusal(h.state());

        // Open work: add and reword items through real Rune TextInputs.
        h.update(|s, _| open_bot_panel(s, "open_work"));
        wait_for(&mut h, "open work is read", |s| !s.bots_ui.open_work_page.snapshot.revision.is_empty());
        h.click("ow-open-add");
        h.settle();
        h.focus("ow-title-input");
        h.type_text("Review invoice");
        h.settle();
        h.focus("ow-note-input");
        h.type_text("Check the totals.");
        h.settle();
        let editor = h.state().bots_ui.open_work_page.editor.clone().expect("open work editor");
        assert_eq!(editor.title, "Review invoice");
        assert_eq!(editor.note, "Check the totals.");
        let revision = h.state().bots_ui.open_work_page.snapshot.revision.clone();
        let add_mutation = open_work_add_mutation("m1".to_owned(), revision.clone(), &editor);
        assert!(matches!(
            &add_mutation,
            BotOpenWorkMutation::Add { expected_revision, title, note, .. }
                if *expected_revision == revision && title == "Review invoice" && note == "Check the totals."
        ));
        h.click("ow-editor-submit");
        wait_for(&mut h, "adding closes the editor and shows the item", |s| {
            s.bots_ui.open_work_page.editor.is_none() && s.bots_ui.open_work_page.snapshot.items.len() == 1
        });
        let item = h.state().bots_ui.open_work_page.snapshot.items[0].clone();
        assert_eq!((item.title.as_str(), item.note.as_str()), ("Review invoice", "Check the totals."));
        h.click(&format!("ow-edit-{}", item.id));
        h.settle();
        h.focus("ow-title-input");
        h.press("mod+a");
        h.type_text("Review invoice again");
        h.settle();
        assert_eq!(
            h.state().bots_ui.open_work_page.editor.as_ref().map(|editor| editor.title.as_str()),
            Some("Review invoice again")
        );
        let edit_mutation = open_work_edit_mutation(
            "m2".to_owned(),
            item.id.clone(),
            h.state().bots_ui.open_work_page.editor.as_ref().expect("editor"),
        );
        assert!(matches!(
            &edit_mutation,
            BotOpenWorkMutation::Edit { expected_revision, title, state, .. }
                if *expected_revision == item.revision && title == "Review invoice again" && state == "open"
        ));
        h.click("ow-editor-submit");
        wait_for(&mut h, "the reworded item is saved", |s| {
            s.bots_ui.open_work_page.editor.is_none()
                && s.bots_ui.open_work_page.snapshot.items.iter().any(|item| item.title == "Review invoice again")
        });
        assert_no_refusal(h.state());
    }

    #[test]
    fn an_editor_stays_open_with_its_text_when_the_save_is_refused() {
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 800.0), true);
        h.update(|s, _| open_bot_panel(s, "open_work"));
        wait_for(&mut h, "open work is read", |s| !s.bots_ui.open_work_page.snapshot.revision.is_empty());
        h.click("ow-open-add");
        h.settle();
        h.focus("ow-title-input");
        h.type_text("Review invoice");
        h.settle();
        // Another window changed the list since it was read.
        h.update(|s, _| s.bots_ui.open_work_page.snapshot.revision = "stale".to_owned());
        h.click("ow-editor-submit");
        wait_for(&mut h, "the refusal is shown", |s| s.bots_ui.saving.is_none() && !s.live_toasts().is_empty());
        let editor = h.state().bots_ui.open_work_page.editor.as_ref().expect("still open");
        assert_eq!(editor.title, "Review invoice");
    }

    #[test]
    fn routine_model_dialog_chooses_and_saves_the_real_selection_payload() {
        let (_dir, mut app) = test_app();
        let catalog = aiden_feature_bots_pages::routine_models::BotRoutineModelCatalog {
            revision: "catalog-1".to_owned(),
            providers: vec![aiden_feature_bots_pages::routine_models::BotRoutineCatalogProvider {
                id: "provider_1".to_owned(),
                label: "Local provider".to_owned(),
                available: true,
                models: vec![aiden_feature_bots_pages::routine_models::BotRoutineCatalogModel {
                    id: "model_a".to_owned(),
                    label: "Reasoner".to_owned(),
                    available: true,
                    supports_images: true,
                    thinking_levels: vec![BotRoutineThinkingLevel::Low, BotRoutineThinkingLevel::High],
                }],
            }],
        };
        let settings = aiden_feature_bots_pages::routine_models::BotRoutineModelSettings {
            bot_id: "bot-ui-test".to_owned(),
            routine_id: "routine-1".to_owned(),
            revision: "revision_1".to_owned(),
            selection: BotRoutineModelSelection::Inherit,
            updated_at: 1,
            last_mutation_id: None,
        };
        app.bots_ui.routine_model_routine_id = Some("routine-1".to_owned());
        app.bots_ui.routine_model_dialog = Some(BotRoutineModelDialogState {
            routine_name: "Morning review".to_owned(),
            settings: Some(settings.clone()),
            load_error: false,
            catalog: Some(catalog.clone()),
            mode_selected: false,
            primary: None,
            fallback_enabled: false,
            fallback: None,
            conflict: None,
            busy: false,
            error: None,
            message: None,
            runs: Vec::new(),
        });
        handle_bot_routine_model_ui_action(&mut app, BotRoutineModelUiAction::SetMode { selected: true });
        handle_bot_routine_model_ui_action(
            &mut app,
            BotRoutineModelUiAction::SelectModel {
                target: RoutineModelChoiceTarget::Primary,
                choice: aiden_feature_bots_pages::routine_models::BotRoutineModelChoice {
                    provider_id: "provider_1".to_owned(),
                    model_id: "model_a".to_owned(),
                    thinking_level: BotRoutineThinkingLevel::Low,
                },
            },
        );
        handle_bot_routine_model_ui_action(
            &mut app,
            BotRoutineModelUiAction::SelectThinking {
                target: RoutineModelChoiceTarget::Primary,
                thinking_level: BotRoutineThinkingLevel::High,
            },
        );
        let dialog = app.bots_ui.routine_model_dialog.as_ref().expect("dialog");
        let request = routine_model_save_request("bot-ui-test", "routine-1", "mutation-1".to_owned(), dialog)
            .expect("save request");
        assert_eq!(request.expected_revision, "revision_1");
        assert_eq!(request.catalog_revision, "catalog-1");
        assert_eq!(
            request.selection,
            BotRoutineModelSelection::Selected {
                primary: aiden_feature_bots_pages::routine_models::BotRoutineModelChoice {
                    provider_id: "provider_1".to_owned(),
                    model_id: "model_a".to_owned(),
                    thinking_level: BotRoutineThinkingLevel::High,
                },
                fallback: None,
            }
        );

        let load = serde_json::json!({
            "settings": settings.clone(),
            "catalog": catalog.clone(),
            "runs": [],
        });
        super::super::panel::land(&mut app, BotPanelPart::RoutineModelLoad, Ok(load));
        assert!(!app.bots_ui.routine_model_dialog.as_ref().expect("dialog").mode_selected);
        let saved = serde_json::json!({
            "ok": true,
            "settings": {
                "botId": "bot-ui-test",
                "routineId": "routine-1",
                "revision": "revision_2",
                "selection": {
                    "mode": "selected",
                    "primary": { "providerId": "provider_1", "modelId": "model_a", "thinkingLevel": "high" }
                },
                "updatedAt": 2,
                "lastMutationId": "mutation-1"
            },
            "mutationId": "mutation-1",
            "replayed": false
        });
        super::super::panel::land(&mut app, BotPanelPart::RoutineModelSave, Ok(saved));
        let dialog = app.bots_ui.routine_model_dialog.as_ref().expect("dialog");
        assert_eq!(dialog.message.as_deref(), Some("Routine model saved. Future runs use this choice."));
        assert!(dialog.mode_selected);
        assert_eq!(dialog.settings.as_ref().map(|settings| settings.revision.as_str()), Some("revision_2"));
        assert_no_refusal(&app);

        let conflict = serde_json::json!({
            "ok": false,
            "code": "conflict",
            "error": "The routine's model settings changed. Review them and try again.",
            "settings": settings,
        });
        super::super::panel::land(&mut app, BotPanelPart::RoutineModelSave, Ok(conflict));
        let dialog = app.bots_ui.routine_model_dialog.as_ref().expect("dialog");
        assert!(dialog.conflict.is_some());
        assert!(dialog.error.as_deref().expect("error").contains("changed"));
    }

    fn paired_studio_host(
        host_id: &str,
        host_name: &str,
        kind: aiden_feature_bots::bot_sidebar::PeerStatusKind,
        bot_id: &str,
        bot_name: &str,
    ) -> (
        aiden_feature_bots::bot_sidebar::PeerHostView,
        aiden_feature_bots::bot_sidebar::PeerHostStatus,
        aiden_feature_bots::bot_sidebar::PeerHostFeed,
    ) {
        use aiden_feature_bots::bot_sidebar::{PeerFeedBotRow, PeerHostFeed, PeerHostStatus, PeerHostView};
        let host = PeerHostView {
            id: host_id.to_owned(),
            name: host_name.to_owned(),
            enabled: true,
            features: vec![
                aiden_peer::registry::AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE.to_owned(),
                "bot-activity-v1".to_owned(),
                "bot-attachments-v1".to_owned(),
                "bot-connection-requests-v1".to_owned(),
            ],
            capabilities: vec![
                "bot:read".to_owned(),
                "bot:write".to_owned(),
                "chat:read".to_owned(),
                "chat:write".to_owned(),
                "bot:handoffs".to_owned(),
                "bot:activity".to_owned(),
                "bot:images".to_owned(),
            ],
        };
        let status = PeerHostStatus {
            host_id: host_id.to_owned(),
            generation: 1,
            kind,
            feed: if kind == aiden_feature_bots::bot_sidebar::PeerStatusKind::Connected {
                "live".to_owned()
            } else {
                "stale".to_owned()
            },
            stale: kind != aiden_feature_bots::bot_sidebar::PeerStatusKind::Connected,
        };
        let row = PeerFeedBotRow::new(bot_id, bot_name, Some("idle"));
        let feed = PeerHostFeed::new(host_id, vec![row]);
        (host, status, feed)
    }

    fn sample_remote_session_wire(bot_id: &str, state: &str) -> RemoteBotSessionWire {
        let value = serde_json::json!({
            "botId": bot_id,
            "epoch": "epoch-1",
            "seq": 1,
            "state": state,
            "entries": [
                {
                    "type": "message",
                    "id": "m-1",
                    "role": "assistant",
                    "text": "Hello from Studio!",
                    "createdAt": "2026-12-17T01:00:00.000Z"
                }
            ],
            "hasOlder": false,
            "approval": null,
            "handoff": null,
            "accessRequest": null,
            "plan": null,
            "activity": null,
            "queued": [],
            "question": null
        });
        RemoteBotSessionWire::from_wire(&value).expect("valid remote session wire")
    }

    #[test]
    fn parse_bots_route_handles_paired_computer_bot_chat() {
        assert_eq!(
            parse_bots_route("/host/host-studio/bots/bot-1/chat"),
            Some(DesktopBotsRoute::RemoteBot { host_id: "host-studio".to_owned(), bot_id: "bot-1".to_owned() })
        );
        assert_eq!(
            parse_bots_route("/host/host%20one/bots/bot%20two/chat/"),
            Some(DesktopBotsRoute::RemoteBot { host_id: "host one".to_owned(), bot_id: "bot two".to_owned() })
        );
        assert_eq!(
            parse_bots_route("/host/host-studio/bots/bot-1"),
            Some(DesktopBotsRoute::RemoteBot { host_id: "host-studio".to_owned(), bot_id: "bot-1".to_owned() })
        );
        assert_eq!(parse_bots_route("/host/host-studio/chat/chat-1"), None);
        assert_eq!(parse_bots_route("/host/host-studio/new"), None);
    }

    #[test]
    fn opening_paired_mac_bot_mounts_remote_bot_chat_view_and_dispatches_effects() {
        use aiden_feature_bots::bot_sidebar::{PeerStatusKind, remote_row_key};
        use aiden_feature_bots_pages::remote_bot_session::{RemoteBotApproval, RemoteBotHandoff};

        let (_dir, mut app) = test_app();
        let opener = Arc::new(aiden_core::RecordingOpener::default());
        app.env.opener = opener.clone();
        let (host, status, feed) =
            paired_studio_host("host-studio", "Studio", PeerStatusKind::Connected, "bot-remote-1", "Reviewer");
        app.bots_ui.sidebar.bots_data = Some(Vec::new());
        app.bots_ui.sidebar.remote_hosts = vec![host];
        app.bots_ui.sidebar.remote_statuses = vec![status];
        app.bots_ui.sidebar.remote_feeds.insert("host-studio".to_owned(), feed);

        let mut h = Harness::mount(app, crate::view::view, (1280.0, 900.0), true);
        h.update(|s, _| {
            s.navigate(Route::NotFound { pathname: BOTS_PATH.to_owned() });
            s.sync();
        });
        h.settle();

        // Click the paired Mac's Bot row in the Bots list.
        let key = remote_row_key("host-studio", "bot-remote-1");
        assert!(h.click(&key), "paired Mac Bot row renders and clicks");
        h.settle();

        assert_eq!(h.state().route().path(), "/host/host-studio/bots/bot-remote-1/chat");
        assert_no_refusal(h.state());
        assert!(h.by_key("remote-bot-chat-view").is_some(), "remote_bot_chat_view is mounted");
        assert!(
            h.state()
                .bots_ui
                .remote_bot_transport
                .recorded_effects
                .iter()
                .any(|e| matches!(e, RemoteBotChatEffect::Subscribe { host_id, bot_id } if host_id == "host-studio" && bot_id == "bot-remote-1")),
            "Subscribe effect dispatched on open"
        );

        // Land the subscribed stream and initial session snapshot with approval, handoff, and question.
        h.update(|s, tx| {
            let generation = s.bots_ui.remote_bot.as_ref().expect("active remote bot").generation;
            let mut wire = sample_remote_session_wire("bot-remote-1", "running");
            wire.approval = Some(RemoteBotApproval {
                wait_id: "wait-app-1".to_owned(),
                tool_call_id: "call-1".to_owned(),
                tool_name: "bash".to_owned(),
                summary: "Run tests".to_owned(),
                can_allow: true,
            });
            wire.handoff = Some(RemoteBotHandoff {
                wait_id: "wait-ho-1".to_owned(),
                kind: "action".to_owned(),
                action: "Confirm deployment".to_owned(),
                why: Some("Requires confirmation".to_owned()),
                open_url: Some("https://example.com/deploy".to_owned()),
                origin: None,
                target: None,
                takes_note: true,
                on_mac: true,
            });
            wire.question = Some(serde_json::json!({
                "waitId": "wait-q-1",
                "toolCallId": "call-q-1",
                "questions": [{
                    "question": "Which branch?",
                    "header": "Branch",
                    "multiSelect": false,
                    "options": [{ "label": "main", "description": "Default branch" }]
                }]
            }));
            let inbox = &s.bots_ui.remote_bot_transport.inbox;
            remote_bot_lock(inbox).push(RemoteBotIncoming::Subscribed {
                generation,
                result: Ok(("bot_sub_1".to_owned(), RemoteBotStream::Streaming, None)),
            });
            remote_bot_lock(inbox).push(RemoteBotIncoming::Read { generation, request: 1, result: Ok(Box::new(wire)) });
            assert!(poll_remote_bot(s, tx));
        });
        h.settle();
        // Main reads a session once its stream joins an open connection, not before
        // (`renderer/lib/hosts/remote-bot-session-follower.ts:277`, #1160).
        assert!(
            h.state()
                .bots_ui
                .remote_bot_transport
                .recorded_effects
                .iter()
                .any(|e| matches!(e, RemoteBotChatEffect::ReadSession { host_id, bot_id, .. } if host_id == "host-studio" && bot_id == "bot-remote-1")),
            "ReadSession effect dispatched once the stream has joined"
        );

        assert!(h.by_key("rb-header").is_some(), "header rendered");
        assert!(h.by_key("remote-bot-transcript").is_some(), "transcript rendered");

        // Dispatch real session effects: handoff open external, finish on Mac, answer handoff,
        // answer approval, answer question, stop, send, pause/unpause, resume/dismiss, and open list.
        h.update(|s, _| {
            s.bots_ui.remote_bot_transport.recorded_effects.clear();
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::TakeHandoff);
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::FinishHandoffOnHost);
            handle_remote_bot_action(
                s,
                "host-studio",
                "bot-remote-1",
                RemoteBotChatAction::AnswerHandoff { outcome: "done".to_owned() },
            );
            handle_remote_bot_action(
                s,
                "host-studio",
                "bot-remote-1",
                RemoteBotChatAction::AnswerApproval { decision: "allow".to_owned() },
            );
            handle_remote_bot_action(
                s,
                "host-studio",
                "bot-remote-1",
                RemoteBotChatAction::SelectQuestionOption { label: "main".to_owned() },
            );
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::SubmitQuestion);
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::Stop);
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::Pause);
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::ResumeTurn);
        });

        let effects = h.state().bots_ui.remote_bot_transport.recorded_effects.clone();
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, RemoteBotChatEffect::OpenExternal { url } if url == "https://example.com/deploy"))
        );
        assert_eq!(opener.requests(), vec![OpenRequest::Url("https://example.com/deploy".to_owned())]);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, RemoteBotChatEffect::HandoffOpenOnMac { item_id, .. } if item_id == "wait-ho-1"))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, RemoteBotChatEffect::AnswerHandoff { item_id, .. } if item_id == "wait-ho-1"))
        );
        assert!(effects.iter().any(
            |e| matches!(e, RemoteBotChatEffect::RespondApproval { resource_id, .. } if resource_id == "wait-app-1")
        ));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, RemoteBotChatEffect::AnswerQuestion { item_id, .. } if item_id == "wait-q-1"))
        );
        assert!(
            effects.iter().any(
                |e| matches!(e, RemoteBotChatEffect::BotStop { resource_id, .. } if resource_id == "bot-remote-1")
            )
        );
        assert!(
            effects.iter().any(
                |e| matches!(e, RemoteBotChatEffect::BotPause { resource_id, .. } if resource_id == "bot-remote-1")
            )
        );
        assert!(
            effects.iter().any(
                |e| matches!(e, RemoteBotChatEffect::BotResume { resource_id, .. } if resource_id == "bot-remote-1")
            )
        );

        // Settle idle session and test sending a message + dismissing interrupted turn + leaving via All Bots.
        h.update(|s, tx| {
            let generation = s.bots_ui.remote_bot.as_ref().expect("active").generation;
            let idle = sample_remote_session_wire("bot-remote-1", "idle");
            let event = RemoteBotSessionEvent {
                bot_id: "bot-remote-1".to_owned(),
                epoch: "epoch-2".to_owned(),
                seq: 1,
                kind: aiden_feature_bots_pages::remote_bot_session::RemoteBotEventKind::Snapshot(Box::new(idle)),
            };
            let inbox = &s.bots_ui.remote_bot_transport.inbox;
            remote_bot_lock(inbox).push(RemoteBotIncoming::StreamEvent {
                host_id: "host-studio".to_owned(),
                bot_id: "bot-remote-1".to_owned(),
                event,
            });
            remote_bot_lock(inbox).push(RemoteBotIncoming::TurnResult { generation, result: Ok(()) });
            remote_bot_lock(inbox).push(RemoteBotIncoming::HandoffOpen {
                generation,
                wait_id: "wait-ho-1".to_owned(),
                result: Ok(true),
            });
            poll_remote_bot(s, tx);
            s.bots_ui.remote_bot_transport.recorded_effects.clear();
            handle_remote_bot_text(s, "host-studio", "bot-remote-1", BotPaneText::Composer("Ship it".to_owned()));
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::Send);
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::DismissTurn);
            handle_remote_bot_action(s, "host-studio", "bot-remote-1", RemoteBotChatAction::OpenBotList);
        });
        h.settle();

        let effects = h.state().bots_ui.remote_bot_transport.recorded_effects.clone();
        assert!(effects.iter().any(|e| matches!(e, RemoteBotChatEffect::BotSend { resource_id, body, .. } if resource_id == "bot-remote-1" && body["text"] == "Ship it")));
        assert!(effects.iter().any(
            |e| matches!(e, RemoteBotChatEffect::BotDismiss { resource_id, .. } if resource_id == "bot-remote-1")
        ));
        assert!(effects.iter().any(
            |e| matches!(e, RemoteBotChatEffect::Unsubscribe { subscription_id } if subscription_id == "bot_sub_1")
        ));
        assert_eq!(h.state().route().path(), BOTS_PATH);
        assert!(h.state().bots_ui.remote_bot.is_none(), "remote Bot state unmounted after leaving route");
    }

    #[test]
    fn remote_bot_chat_handles_offline_retry_reconnect_and_unpaired_honestly() {
        use aiden_feature_bots::bot_sidebar::PeerStatusKind;

        let (_dir, mut app) = test_app();
        let (host, status, feed) =
            paired_studio_host("host-laptop", "Laptop", PeerStatusKind::Backoff, "bot-offline-1", "Planner");
        app.bots_ui.sidebar.bots_data = Some(Vec::new());
        app.bots_ui.sidebar.remote_hosts = vec![host];
        app.bots_ui.sidebar.remote_statuses = vec![status];
        app.bots_ui.sidebar.remote_feeds.insert("host-laptop".to_owned(), feed);

        let runtime = super::super::locked(&app.services.bots.tokio_handle).clone().expect("test runtime");
        app.peers.attach_runtime(runtime);

        let mut h = Harness::mount(
            app,
            |s, cx| {
                let path = s.route().path();
                route_view(s, cx, &path)
            },
            (1280.0, 900.0),
            true,
        );
        h.update(|s, _| {
            s.navigate(Route::NotFound { pathname: "/host/host-laptop/bots/bot-offline-1/chat".to_owned() });
            s.sync();
        });

        // The real stream says why it waits: this host is not in the manager's list
        // (`main/services/peer-host-manager.ts:353`, #1160).
        wait_until(&mut h, "offline failure notice renders", |h| h.by_key("rb-open-failed").is_some());
        assert!(h.by_key("rb-try-again").is_some(), "Try again retry button is shown");
        assert_eq!(
            h.state().bots_ui.remote_bot.as_ref().and_then(|active| active.state.follower.failed.as_deref()),
            Some("This device is disabled or unavailable.")
        );

        // Clicking Try again dispatches a new ReadSession attempt.
        let reads_before = h
            .state()
            .bots_ui
            .remote_bot_transport
            .recorded_effects
            .iter()
            .filter(|e| matches!(e, RemoteBotChatEffect::ReadSession { .. }))
            .count();
        assert!(h.click("rb-try-again"), "Try again button clicks");
        h.settle();
        let reads_after = h
            .state()
            .bots_ui
            .remote_bot_transport
            .recorded_effects
            .iter()
            .filter(|e| matches!(e, RemoteBotChatEffect::ReadSession { .. }))
            .count();
        assert!(reads_after > reads_before, "Try again dispatches a fresh ReadSession");

        // When Laptop reconnects and sends a snapshot, the chat recovers cleanly.
        h.update(|s, tx| {
            s.bots_ui.sidebar.remote_statuses[0].kind = PeerStatusKind::Connected;
            let snapshot = sample_remote_session_wire("bot-offline-1", "idle");
            let event = RemoteBotSessionEvent {
                bot_id: "bot-offline-1".to_owned(),
                epoch: "epoch-1".to_owned(),
                seq: 1,
                kind: aiden_feature_bots_pages::remote_bot_session::RemoteBotEventKind::Snapshot(Box::new(snapshot)),
            };
            let inbox = &s.bots_ui.remote_bot_transport.inbox;
            remote_bot_lock(inbox).push(RemoteBotIncoming::StreamState {
                host_id: "host-laptop".to_owned(),
                bot_id: "bot-offline-1".to_owned(),
                stream: RemoteBotStream::Streaming,
            });
            remote_bot_lock(inbox).push(RemoteBotIncoming::StreamEvent {
                host_id: "host-laptop".to_owned(),
                bot_id: "bot-offline-1".to_owned(),
                event,
            });
            poll_remote_bot(s, tx);
        });
        h.settle();
        assert!(h.by_key("rb-open-failed").is_none(), "offline error clears once snapshot lands");
        assert!(h.by_key("remote-bot-transcript").is_some(), "live transcript renders");

        // Stream dropping into Waiting shows the reconnecting banner without losing transcript.
        h.update(|s, tx| {
            remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).push(RemoteBotIncoming::StreamState {
                host_id: "host-laptop".to_owned(),
                bot_id: "bot-offline-1".to_owned(),
                stream: RemoteBotStream::Waiting,
            });
            poll_remote_bot(s, tx);
        });
        h.settle();
        assert!(h.by_key("rb-reconnecting").is_some(), "Reconnecting status line renders while stream waits");

        // What the chat has to say shows as the app's own notice, never as text left in the chat.
        h.update(|s, tx| {
            s.bots_ui.sidebar.remote_hosts[0].capabilities.push("bot:activity".to_owned());
            let generation = s.bots_ui.remote_bot.as_ref().expect("active").generation;
            remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).push(RemoteBotIncoming::WithdrawResult {
                generation,
                submission_id: "sub-1".to_owned(),
                result: Ok("started".to_owned()),
            });
            poll_remote_bot(s, tx);
        });
        h.settle();
        let notices = h.state().live_toasts();
        assert!(notices.iter().any(|title| title == "That message already started, so it stays."), "{notices:?}");
        assert!(h.by_key("rb-toasts").is_none(), "nothing piles up under the composer");

        // Unpairing the host switches cleanly to the unpaired empty state.
        h.update(|s, tx| {
            s.bots_ui.sidebar.remote_hosts.clear();
            poll_remote_bot(s, tx);
        });
        h.settle();
        assert!(h.by_key("rb-unpaired").is_some(), "unpaired host shows honest unpaired screen");
    }

    #[test]
    fn an_open_chat_on_an_unreachable_computer_does_not_keep_the_window_awake() {
        use aiden_feature_bots::bot_sidebar::PeerStatusKind;

        let (_dir, mut app) = test_app();
        let (host, status, feed) =
            paired_studio_host("host-away", "Laptop", PeerStatusKind::Backoff, "bot-away-1", "Planner");
        app.bots_ui.sidebar.bots_data = Some(Vec::new());
        app.bots_ui.sidebar.remote_hosts = vec![host];
        app.bots_ui.sidebar.remote_statuses = vec![status];
        app.bots_ui.sidebar.remote_feeds.insert("host-away".to_owned(), feed);
        let runtime = super::super::locked(&app.services.bots.tokio_handle).clone().expect("test runtime");
        app.peers.attach_runtime(runtime);
        let mut h = Harness::mount(
            app,
            |s, cx| {
                let path = s.route().path();
                route_view(s, cx, &path)
            },
            (1280.0, 900.0),
            true,
        );
        h.update(|s, _| {
            s.navigate(Route::NotFound { pathname: "/host/host-away/bots/bot-away-1/chat".to_owned() });
            s.sync();
        });
        wait_until(&mut h, "the reason it cannot open", |h| h.by_key("rb-open-failed").is_some());

        // The conversation was read before the computer went away, so no reason is on screen.
        h.update(|s, tx| {
            let event = RemoteBotSessionEvent {
                bot_id: "bot-away-1".to_owned(),
                epoch: "epoch-1".to_owned(),
                seq: 1,
                kind: aiden_feature_bots_pages::remote_bot_session::RemoteBotEventKind::Snapshot(Box::new(
                    sample_remote_session_wire("bot-away-1", "idle"),
                )),
            };
            remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).push(RemoteBotIncoming::StreamEvent {
                host_id: "host-away".to_owned(),
                bot_id: "bot-away-1".to_owned(),
                event,
            });
            poll_remote_bot(s, tx);
        });
        let mut messages = 0;
        for _ in 0..40 {
            std::thread::park_timeout(std::time::Duration::from_millis(5));
            h.update(|s, tx| {
                messages += remote_bot_lock(&s.bots_ui.remote_bot_transport.inbox).len();
                poll_remote_bot(s, tx);
            });
        }
        assert!(messages <= 1, "each stream message wakes the window; {messages} came while nothing changed");
    }

    #[test]
    fn a_reply_read_on_a_paired_computer_stays_read_after_a_restart() {
        use aiden_shared::bots::remote_bot_seen::is_remote_bot_unread;
        let (_dir, mut app) = test_app();
        load_remote_seen(&mut app);
        let effects = vec![RemoteBotChatEffect::MarkSeen { key: "host-a/bot-1".to_owned(), reply_at: 2_000 }];
        run_remote_bot_effects(&mut app, 1, effects);
        let (paths, env) = (app.paths.clone(), app.env.clone());
        drop(app);

        let mut again = App::new(paths, env);
        again.sync();
        load_remote_seen(&mut again);
        let seen = &again.bots_ui.sidebar.remote_seen;
        assert!(!is_remote_bot_unread(seen, "host-a", "bot-1", Some(2_000)), "the read reply");
        assert!(is_remote_bot_unread(seen, "host-a", "bot-1", Some(2_001)), "a newer one");
    }

    #[test]
    fn bots_route_replaces_main_sidebar_and_auto_opens_last_viewed_or_latest_bot() {
        let (_dir, app) = base_app();
        // With 0 Bots, `/bots` replaces the main sidebar with the Bots sidebar and stays on empty state.
        let mut h = Harness::mount(app, crate::view::view, (1280.0, 900.0), true);
        h.update(|s, _| {
            s.bots_ui.sidebar.bots_data = Some(Vec::new());
            s.navigate(Route::NotFound { pathname: BOTS_PATH.to_owned() });
            s.sync();
        });
        assert!(h.by_role("navigation", "Primary").is_none(), "main sidebar replaced on /bots");
        assert!(h.by_role("navigation", "Bots").is_some(), "Bots sidebar mounted in main slot");
        assert!(h.by_key("bots-empty-new").is_some(), "empty state shown when 0 Bots exist");

        // Creating two Bots and visiting `/bots` auto-opens the last-viewed Bot (or first row if none).
        let mut ids = (String::new(), String::new());
        h.update(|s, _| {
            let a = s
                .services
                .bots
                .runtime
                .bot_store
                .create_with_id("bot-alpha", &aiden_bots::types::BotCreateInput::new("Alpha", "First"))
                .expect("Alpha");
            let b = s
                .services
                .bots
                .runtime
                .bot_store
                .create_with_id("bot-beta", &aiden_bots::types::BotCreateInput::new("Beta", "Second"))
                .expect("Beta");
            let listed = s.services.bots.list_bots().expect("list");
            s.bots_ui.cached_bots = listed.clone();
            crate::bots::sidebar::refresh(s, Ok(listed));
            s.bots_ui.mark_bot_viewed(&b.id, None);
            ids = (a.id, b.id);
        });
        let (first_id, second_id) = ids;
        h.update(|s, tx| {
            crate::bots::sidebar::tick_faces(s, tx);
            s.sync();
        });
        assert_eq!(h.state().route().path(), format!("/bots/{second_id}"), "auto-opened last-viewed Bot");
        assert_ne!(first_id, second_id);

        // Navigating back to `/bots` while the New Bot dialog is open must NOT auto-redirect away.
        h.update(|s, tx| {
            s.bots_ui.create_dialog_open = true;
            s.navigate(Route::NotFound { pathname: BOTS_PATH.to_owned() });
            crate::bots::sidebar::tick_faces(s, tx);
            s.sync();
        });
        assert_eq!(h.state().route().path(), BOTS_PATH, "create dialog suppresses auto-open");
    }

    #[test]
    fn bot_panel_resizes_clamps_persists_independently_of_environment_panel() {
        use aiden_shell::resize::ResizeEvent;
        use aiden_shell_core::environment_layout::BOT_PANEL_WIDTH_BOUNDS;

        let (_dir, mut app) = test_app();
        // Seed a distinct workspace environment width so we prove Bot panel width is stored separately.
        crate::ui_state::persist(&mut app, crate::environment_ui::ENVIRONMENT_WIDTH_STORAGE_KEY, "460");
        let listed = app.services.bots.list_bots().expect("list");
        app.bots_ui.cached_bots = listed.clone();
        crate::bots::sidebar::refresh(&mut app, Ok(listed));
        app.navigate(Route::NotFound { pathname: "/bots/bot-ui-test/chat".to_owned() });
        app.bots_ui.panel_open = true;
        app.sync();

        let (paths, env) = (app.paths.clone(), app.env.clone());
        let mut h = Harness::mount(
            app,
            |s, cx| {
                let path = s.route().path();
                route_view(s, cx, &path)
            },
            (1280.0, 900.0),
            true,
        );
        assert!(h.by_key(BOT_PANEL_RESIZE_KEY).is_some(), "Bot panel resize divider mounted");
        let before = h.state().bots_ui.panel_width.preferred;
        h.update(|s, _| {
            apply_bot_panel_resize(s, ResizeEvent::Commit((before + 40.0) as f32));
        });
        h.settle();
        let after = h.state().bots_ui.panel_width.preferred;
        assert!(after > before, "resize widens Bot panel ({before} -> {after})");
        assert!(after <= BOT_PANEL_WIDTH_BOUNDS.max, "clamped to Bot panel max");

        // Clamping past bounds never exceeds BOT_PANEL_WIDTH_BOUNDS.
        h.update(|s, _| {
            apply_bot_panel_resize(s, ResizeEvent::Commit(5_000.0));
        });
        assert_eq!(h.state().bots_ui.panel_width.preferred, BOT_PANEL_WIDTH_BOUNDS.max);
        let saved = crate::ui_state::load_from(&paths.user_data);
        assert_eq!(
            saved.get(crate::environment_ui::ENVIRONMENT_WIDTH_STORAGE_KEY).and_then(aiden_json::Value::as_str),
            Some("460"),
            "workspace Environment panel width untouched"
        );
        let expected_max = format!("{}", BOT_PANEL_WIDTH_BOUNDS.max as u32);
        assert_eq!(
            saved.get(BOT_PANEL_WIDTH_KEY).and_then(aiden_json::Value::as_str),
            Some(expected_max.as_str()),
            "Bot panel width persisted under its own key"
        );
        drop(h);

        // Fresh App instance restores the saved Bot panel width.
        let reloaded = App::new(paths, env);
        assert_eq!(reloaded.bots_ui.panel_width.preferred, BOT_PANEL_WIDTH_BOUNDS.max);
    }

    #[test]
    fn bubbling_open_bot_chat_starts_and_ticks_shrink_transition_in_main_window() {
        let (_dir, mut app) = test_app();
        let listed = app.services.bots.list_bots().expect("list");
        app.bots_ui.cached_bots = listed.clone();
        crate::bots::sidebar::refresh(&mut app, Ok(listed));
        app.navigate(Route::NotFound { pathname: "/bots/bot-ui-test/chat".to_owned() });
        app.bots_ui.last_chat_rect.set(Some([260.0, 48.0, 900.0, 780.0]));
        app.applied.reduce_motion = false;
        let mut h = Harness::mount(
            app,
            |s, cx| {
                let path = s.route().path();
                let page = route_view(s, cx, &path);
                el().w_full().h_full().child(page).children(overlays(s, cx))
            },
            (1280.0, 900.0),
            true,
        );
        h.update(|s, _| {
            crate::bots::bubbles::bubble_bot_with_shrink(s, "bot-ui-test", None);
            s.sync();
        });
        let active = h.state().services.bots.bubbles.active_transition().expect("shrink transition started");
        assert_eq!(active.transition.kind, aiden_feature_bot_bubbles::shared::BotBubbleTransitionKind::Shrink);
        assert_eq!(active.transition.bot_id, "bot-ui-test");

        // Tick transition to completion via main-window poll without getting stuck.
        h.update(|s, tx| {
            for _ in 0..40 {
                s.services.bots.bubbles.tick_transition(25);
                crate::bots::bubbles::poll(s, tx);
                if s.services.bots.bubbles.active_transition().is_none() {
                    break;
                }
            }
        });
        assert!(h.state().services.bots.bubbles.active_transition().is_none(), "shrink transition settles cleanly");
    }

    #[test]
    fn remote_bot_chat_persists_draft_and_attachments_across_reopen() {
        use aiden_feature_bots::bot_sidebar::PeerStatusKind;
        use aiden_feature_bots_pages::remote_bot_chat_view::RemoteBotAttachment;

        let (_dir, mut app) = test_app();
        let (host, status, feed) =
            paired_studio_host("host-studio", "Studio", PeerStatusKind::Connected, "bot-remote-1", "Chief");
        app.bots_ui.sidebar.bots_data = Some(Vec::new());
        app.bots_ui.sidebar.remote_hosts = vec![host];
        app.bots_ui.sidebar.remote_statuses = vec![status];
        app.bots_ui.sidebar.remote_feeds.insert("host-studio".to_owned(), feed);

        let mut h = Harness::mount(
            app,
            |s, cx| {
                let path = s.route().path();
                route_view(s, cx, &path)
            },
            (1280.0, 900.0),
            true,
        );
        h.update(|s, _| {
            s.navigate(Route::NotFound { pathname: "/host/host-studio/bots/bot-remote-1/chat".to_owned() });
            s.sync();
        });
        h.update(|s, _| {
            handle_remote_bot_text(s, "host-studio", "bot-remote-1", BotPaneText::Composer("Draft to keep".to_owned()));
            if let Some(active) = s.bots_ui.remote_bot.as_mut() {
                active.state.host_features.push("bot-attachments-v1".to_owned());
                active.state.add_attachments(vec![RemoteBotAttachment {
                    name: "doc.png".to_owned(),
                    mime_type: "image/png".to_owned(),
                    kind: "image".to_owned(),
                    data: "AAAA".to_owned(),
                }]);
            }
            // Leave the route (saving draft + staged attachments via `close_remote_bot`) and come back.
            s.navigate(Route::NotFound { pathname: BOTS_PATH.to_owned() });
            s.sync();
        });
        assert!(h.state().bots_ui.remote_bot.is_none());
        h.update(|s, _| {
            s.navigate(Route::NotFound { pathname: "/host/host-studio/bots/bot-remote-1/chat".to_owned() });
            s.sync();
        });
        let active = h.state().bots_ui.remote_bot.as_ref().expect("reopened remote Bot");
        assert_eq!(active.state.draft, "Draft to keep");
        assert_eq!(active.state.attachments.len(), 1);
        assert_eq!(active.state.attachments[0].name, "doc.png");

        // Fresh App instance restores the persisted remote Bot draft from disk (`rust-ui-state.json`).
        let (paths, env) = (h.state().paths.clone(), h.state().env.clone());
        drop(h);
        let mut restarted = App::new(paths, env);
        let (host2, status2, feed2) =
            paired_studio_host("host-studio", "Studio", PeerStatusKind::Connected, "bot-remote-1", "Reviewer");
        restarted.bots_ui.sidebar.remote_hosts = vec![host2];
        restarted.bots_ui.sidebar.remote_statuses = vec![status2];
        restarted.bots_ui.sidebar.remote_feeds.insert("host-studio".to_owned(), feed2);
        restarted.navigate(Route::NotFound { pathname: "/host/host-studio/bots/bot-remote-1/chat".to_owned() });
        restarted.sync();
        let restored = restarted.bots_ui.remote_bot.as_ref().expect("restarted remote Bot");
        assert_eq!(restored.state.draft, "Draft to keep", "draft survives app restart via rust-ui-state.json");
    }

    #[test]
    fn in_chat_connect_card_opens_connection_setup_dialog_at_root() {
        let (_dir, app) = test_app();
        let mut h =
            Harness::mount(app, |s, cx| el().w_full().h_full().children(overlays(s, cx)), (1280.0, 900.0), true);
        // OAuth preset ("linear") opens the shared PresetSetupDialog with OAuth sign-in flow.
        h.update(|s, _| {
            run_effects(
                s,
                vec![BotChatEffect::Connect { bot_id: "bot-ui-test".to_owned(), plugin_id: "linear".to_owned() }],
            );
            s.sync();
        });
        assert_eq!(
            h.state().settings_ui.mcp.setup.as_ref().map(|d| d.state.preset.id.as_str()),
            Some("linear"),
            "shared PresetSetupState opens for OAuth preset"
        );
        assert!(h.by_role("dialog", "Set up Linear").is_some(), "shared PresetSetupDialog mounted at root");
        assert!(
            h.by_role("button", "Sign in with Linear").is_some() || h.by_role("button", "Connect").is_some(),
            "shared OAuth sign-in action rendered in dialog"
        );
        let cancel = h.by_role("button", "Cancel").expect("Cancel button");
        h.click_node(&cancel);
        h.settle();
        assert!(h.state().settings_ui.mcp.setup.is_none());

        // Composio apps ("gmail", "slack") resolve to the Composio preset via `setup_entry`.
        for plugin_id in ["gmail", "slack"] {
            h.update(|s, _| {
                run_effects(
                    s,
                    vec![BotChatEffect::Connect { bot_id: "bot-ui-test".to_owned(), plugin_id: plugin_id.to_owned() }],
                );
                s.sync();
            });
            assert_eq!(
                h.state().settings_ui.mcp.setup.as_ref().map(|d| d.state.preset.id.as_str()),
                Some("composio"),
                "Composio app {plugin_id} resolves to composio preset"
            );
            assert!(
                h.by_role("dialog", "Set up Composio").is_some(),
                "shared Composio PresetSetupDialog mounted for {plugin_id}"
            );
            h.update(|s, _| s.settings_ui.mcp.setup = None);
            h.settle();
        }
    }

    #[test]
    fn connection_setup_dialog_mounts_once_on_non_connectors_and_connectors_settings_routes() {
        let (_dir, app) = test_app();
        let mut h = Harness::mount(app, crate::view::view, (1280.0, 900.0), true);

        // On `/settings?section=providers` (non-Connectors Settings route), root overlay mounts
        // the shared PresetSetupDialog exactly once for Composio ("gmail") and OAuth ("linear"),
        // and rejects unknown plugin IDs cleanly.
        h.update(|s, _| {
            s.navigate(Route::Settings { section: Some("providers".to_owned()) });
            s.sync();
        });
        assert_eq!(h.state().settings_ui.section, aiden_settings_core::SettingsSection::Providers);

        h.update(|s, _| {
            assert!(
                open_connection_setup(s, "gmail"),
                "gmail opens Composio preset setup on /settings?section=providers"
            );
        });
        h.settle();
        let composio_dialogs: Vec<_> =
            h.all_by_role("dialog").into_iter().filter(|n| n.name() == Some("Set up Composio")).collect();
        assert_eq!(composio_dialogs.len(), 1, "Composio dialog mounts exactly once on /settings?section=providers");

        h.update(|s, _| {
            s.settings_ui.mcp.setup = None;
            assert!(
                open_connection_setup(s, "linear"),
                "linear opens OAuth preset setup on /settings?section=providers"
            );
        });
        h.settle();
        let linear_dialogs: Vec<_> =
            h.all_by_role("dialog").into_iter().filter(|n| n.name() == Some("Set up Linear")).collect();
        assert_eq!(linear_dialogs.len(), 1, "Linear OAuth dialog mounts exactly once on /settings?section=providers");

        h.update(|s, _| {
            s.settings_ui.mcp.setup = None;
            assert!(!open_connection_setup(s, "unknown-plugin"), "unknown plugin rejected on Settings route");
        });
        h.settle();
        assert!(h.state().settings_ui.mcp.setup.is_none());

        // On `/settings?section=mcp` (Connectors page), `mcp::page` renders the dialog and root
        // overlay skips it so the dialog still appears exactly once (no duplicate modal).
        h.update(|s, _| {
            s.navigate(Route::Settings { section: Some("mcp".to_owned()) });
            s.sync();
        });
        assert_eq!(h.state().settings_ui.section, aiden_settings_core::SettingsSection::Mcp);
        h.update(|s, _| {
            assert!(open_connection_setup(s, "gmail"), "gmail opens Composio preset setup on /settings?section=mcp");
        });
        h.settle();
        let mcp_composio_dialogs: Vec<_> =
            h.all_by_role("dialog").into_iter().filter(|n| n.name() == Some("Set up Composio")).collect();
        assert_eq!(mcp_composio_dialogs.len(), 1, "Composio dialog mounts exactly once on /settings?section=mcp");
    }

    #[test]
    fn paired_bot_photo_fetches_validates_and_renders_avatar_photo_in_header() {
        use aiden_feature_bots::bot_sidebar::PeerStatusKind;

        let (_dir, mut app) = test_app();
        let (host, status, mut feed) =
            paired_studio_host("host-studio", "Studio", PeerStatusKind::Connected, "bot-remote-1", "Reviewer");
        feed.bots[0].avatar = Some(aiden_feature_bots::bot_sidebar::PeerFeedBotAvatar {
            semantic: None,
            asset: Some(aiden_feature_bots::bot_sidebar::RemoteBotPhotoAsset {
                asset_revision: "rev-1".to_owned(),
                byte_size: 67,
            }),
        });
        app.bots_ui.sidebar.remote_hosts = vec![host];
        app.bots_ui.sidebar.remote_statuses = vec![status];
        app.bots_ui.sidebar.remote_feeds.insert("host-studio".to_owned(), feed);
        app.bots_ui.sidebar.remote_photos.insert(
            "host-studio/bot-remote-1".to_owned(),
            aiden_feature_bots::bot_sidebar::RemotePhotoState { revision: "rev-1".to_owned(), src: None },
        );

        // Build a valid 1x1 PNG in memory.
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([20, 120, 220, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png).expect("encode png");

        // Invalid MIME is rejected; valid PNG for matching revision stores src + pixels.
        assert!(!apply_remote_bot_photo(&mut app, "host-studio", "bot-remote-1", "rev-1", "image/jpeg", &png_bytes));
        assert!(apply_remote_bot_photo(&mut app, "host-studio", "bot-remote-1", "rev-1", "image/png", &png_bytes));

        let mut h = Harness::mount(
            app,
            |s, cx| {
                let path = s.route().path();
                route_view(s, cx, &path)
            },
            (1280.0, 900.0),
            true,
        );
        h.update(|s, _| {
            s.navigate(Route::NotFound { pathname: "/host/host-studio/bots/bot-remote-1/chat".to_owned() });
            s.sync();
        });
        h.update(|s, tx| {
            let generation = s.bots_ui.remote_bot.as_ref().expect("active remote bot").generation;
            let inbox = Arc::clone(&s.bots_ui.remote_bot_transport.inbox);
            let wake = s.peers.wake_fn();
            push_remote_bot_incoming(
                &inbox,
                &wake,
                RemoteBotIncoming::Subscribed {
                    generation,
                    result: Ok((
                        "sub-1".to_owned(),
                        aiden_feature_bots_pages::remote_bot_session_follower::RemoteBotStream::Streaming,
                        None,
                    )),
                },
            );
            let wire =
                aiden_feature_bots_pages::remote_bot_session::RemoteBotSessionWire::from_wire(&serde_json::json!({
                    "botId": "bot-remote-1",
                    "epoch": "e1",
                    "seq": 1,
                    "state": "idle",
                    "interrupted": false,
                    "hasOlder": false,
                    "question": null,
                    "approval": null,
                    "entries": [],
                }))
                .expect("wire");
            push_remote_bot_incoming(
                &inbox,
                &wake,
                RemoteBotIncoming::Read { generation, request: 1, result: Ok(Box::new(wire)) },
            );
            poll_remote_bot(s, tx);
        });
        h.settle();
        assert!(h.by_key("avatar-photo").is_some(), "paired Bot chat header renders fetched avatar-photo");
    }

    #[test]
    fn connector_watch_refresh_reloads_watches_tab_not_routines() {
        let (_dir, mut app) = test_app();
        app.bots_ui.active_bot_id = Some("bot-ui-test".to_owned());
        app.bots_ui.connector_watches.error = Some("Temporary failure".to_owned());
        drop(app.services.bots.live.take_outcomes());
        handle_bot_connector_watch_action(&mut app, ConnectorWatchAction::Refresh);
        assert!(app.bots_ui.connector_watches.error.is_none());
        let mut parts = Vec::new();
        for _ in 0..200 {
            for outcome in app.services.bots.live.take_outcomes() {
                if let super::super::live::BotUiOutcome::Panel { part, .. } = outcome {
                    parts.push(part);
                }
            }
            if !parts.is_empty() {
                break;
            }
            std::thread::park_timeout(std::time::Duration::from_millis(10));
        }
        assert!(parts.contains(&BotPanelPart::Watches), "Refresh reloads BotPanelPart::Watches: {parts:?}");
        assert!(!parts.contains(&BotPanelPart::Routines), "Refresh does not reload unrelated Routines tab: {parts:?}");

        // Clicking Model on a saved watch row while on the Watches tab mounts the routine-model dialog.
        app.bots_ui.panel_open = true;
        app.bots_ui.panel_tab = "watches".to_owned();
        app.bots_ui.connector_watches.watches.push(
            aiden_feature_bots_pages::connector_watches::BotConnectorWatchView {
                id: "watch-model-1".to_owned(),
                bot_id: "bot-ui-test".to_owned(),
                name: "Receipts".to_owned(),
                prompt: "File receipts".to_owned(),
                condition: aiden_feature_bots_pages::connector_watches::BotConnectorWatchCondition::Email {
                    unread_only: true,
                    sender: None,
                    subject: None,
                },
                every_minutes: 30,
                revision: "r1".to_owned(),
                template_id: "mail_messages".to_owned(),
                enabled: true,
                state: "waiting".to_owned(),
                source: Default::default(),
                last_check_at: None,
                last_error: None,
            },
        );
        let mut h = Harness::mount(app, |s, cx| route_view(s, cx, "/bots/bot-ui-test"), (1280.0, 900.0), true);
        let model_btn = h.by_role("button", "Model for Receipts").expect("Watch Model button on Watches tab");
        h.click_node(&model_btn);
        h.settle();
        assert!(h.state().bots_ui.routine_model_dialog.is_some(), "Watch row Model opens routine_model_dialog state");
        assert!(
            h.by_key("bot-routine-model-dialog").is_some(),
            "routine-model dialog is visibly mounted while on the Watches tab"
        );
    }

    #[test]
    fn bot_list_request_is_tracked_per_history_entry_for_inbox_view() {
        let (_dir, mut app) = test_app();
        app.shell.view = aiden_shell_core::sidebar::organize::SidebarView::Inbox;
        // Opening a Bot directly from Inbox keeps Inbox sidebar (no explicit Bot-list ask).
        app.open_bot_route("bot-ui-test");
        assert!(!app.bot_list_requested());
        assert!(!crate::bots::sidebar::shows_bot_sidebar(&app, &app.route().path()));

        // Explicitly clicking "Bots" in the sidebar sets aidenBotList on the new history entry.
        app.navigate_to_bot_list();
        assert!(app.bot_list_requested());
        assert!(crate::bots::sidebar::shows_bot_sidebar(&app, &app.route().path()));

        // Moving to a Bot route carries the ask.
        app.open_bot_route("bot-ui-test");
        assert!(app.bot_list_requested());
        assert!(crate::bots::sidebar::shows_bot_sidebar(&app, &app.route().path()));

        // Stepping Back past the ask restores the pre-ask Inbox Bot entry.
        app.traverse_history(-1); // back to /bots (ask = true)
        assert!(app.bot_list_requested());
        app.traverse_history(-1); // back to Inbox-opened /bots/bot-ui-test (ask = false)
        assert!(!app.bot_list_requested());
        assert!(!crate::bots::sidebar::shows_bot_sidebar(&app, &app.route().path()));
    }

    #[test]
    fn bot_chat_send_fails_closed_when_photo_count_mismatches_staged_attachments() {
        let (_dir, mut app) = test_app();
        // Emit a Send effect claiming 1 attachment when `sending_attachments` has none: must fail closed.
        run_effects(
            &mut app,
            vec![BotChatEffect::Send {
                bot_id: "bot-ui-test".to_owned(),
                request_id: "req-missing-photo".to_owned(),
                text: "Here is the receipt".to_owned(),
                photos: 1,
                when_busy: None,
            }],
        );
        assert!(
            app.bots_ui.chat_pane.toasts.iter().any(|t| t.message.contains("photo")),
            "mismatch fails closed with a photo error toast: {:?}",
            app.bots_ui.chat_pane.toasts
        );

        // Text-only attachment and image+text pair both succeed without tripping the photo check.
        app.bots_ui.chat_pane.toasts.clear();
        let notes_path = _dir.path().join("notes.txt");
        std::fs::write(&notes_path, "Buy milk").expect("write notes.txt");
        let text_file = aiden_feature_bots_pages::chat_pane::BotChatAttachment {
            id: "att-txt".to_owned(),
            name: "notes.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            path: Some(notes_path.to_string_lossy().into_owned()),
            data: None,
        };
        app.bots_ui.chat_pane.sending_attachments.insert("req-text-only".to_owned(), vec![text_file.clone()]);
        run_effects(
            &mut app,
            vec![BotChatEffect::Send {
                bot_id: "bot-ui-test".to_owned(),
                request_id: "req-text-only".to_owned(),
                text: "Read this".to_owned(),
                photos: 1,
                when_busy: None,
            }],
        );
        assert!(
            app.bots_ui.chat_pane.toasts.is_empty(),
            "text-file attachment must not fail photo check: {:?}",
            app.bots_ui.chat_pane.toasts
        );

        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([10, 20, 30, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png).expect("png");
        let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &png_bytes);
        let photo_file = aiden_feature_bots_pages::chat_pane::BotChatAttachment {
            id: "att-img".to_owned(),
            name: "receipt.png".to_owned(),
            mime_type: "image/png".to_owned(),
            path: None,
            data: Some(encoded),
        };
        app.bots_ui.chat_pane.sending_attachments.insert("req-mixed".to_owned(), vec![photo_file, text_file]);
        run_effects(
            &mut app,
            vec![BotChatEffect::Send {
                bot_id: "bot-ui-test".to_owned(),
                request_id: "req-mixed".to_owned(),
                text: "Photo and notes".to_owned(),
                photos: 2,
                when_busy: None,
            }],
        );
        assert!(
            app.bots_ui.chat_pane.toasts.is_empty(),
            "image + text attachment pair must not fail photo check: {:?}",
            app.bots_ui.chat_pane.toasts
        );
    }
}
