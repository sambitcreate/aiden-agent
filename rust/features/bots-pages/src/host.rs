//! Desktop mounting host trait for `aiden-feature-bots-pages`.
//!
//! `aiden-desktop` implements `BotPagesHost` to connect Bot chat panes, remote Bot sessions,
//! management pages, browser/computer tabs, and settings navigation to the real app services.

use crate::advanced::BotAdvancedAction;
use crate::browser_tab::BotBrowserToolbarAction;
use crate::chat_header::BotHeaderAction;
use crate::chat_pane::{BotChatEffect, BotChatPaneAction, SharedResumeJournalStore};
use crate::chat_pause::BotChatPauseAction;
use crate::chat_places::BotChatPlacesAction;
use crate::computer_section::BotComputerSectionAction;
use crate::computer_tab::BotComputerTabAction;
use crate::connector_watches::ConnectorWatchAction;
use crate::event_routines::BotEventRoutineAction;
use crate::interruptions_page::BotInterruptions;
use crate::learning_page::LessonDecision;
use crate::memory_page::BotMemoryAction;
use crate::open_work_page::BotOpenWorkAction;
use crate::peers::BotPeerDialogAction;
use crate::remote_bot_chat_view::{RemoteBotChatAction, RemoteBotChatEffect};
use crate::routine_models::BotRoutineModelAction;
use crate::routines::BotRoutinesAction;

/// Host boundary for mounting all Bot UI pages inside `aiden-desktop`.
///
/// Every method carries a no-op default so incremental desktop wiring never breaks compilation.
pub trait BotPagesHost {
    fn on_chat_header_action(&mut self, _bot_id: &str, _action: BotHeaderAction) {}
    fn on_chat_pause_action(&mut self, _bot_id: &str, _action: BotChatPauseAction) {}
    fn on_chat_pane_action(&mut self, _bot_id: &str, _action: BotChatPaneAction) {}
    /// Runs one host call produced by `BotChatPaneState::dispatch` or an event handler.
    fn on_chat_pane_effect(&mut self, _bot_id: &str, _effect: BotChatEffect) {}
    fn on_remote_bot_chat_action(&mut self, _host_id: &str, _bot_id: &str, _action: RemoteBotChatAction) {}
    /// Runs one remote peer call produced by `RemoteBotChatViewState::dispatch`.
    fn on_remote_bot_chat_effect(&mut self, _effect: RemoteBotChatEffect) {}
    fn on_chat_places_action(&mut self, _bot_id: &str, _action: BotChatPlacesAction) {}
    fn on_computer_section_action(&mut self, _bot_id: &str, _action: BotComputerSectionAction) {}
    fn on_computer_tab_action(&mut self, _bot_id: &str, _action: BotComputerTabAction) {}
    fn on_health_check(&mut self, _bot_id: &str) {}
    fn on_interruptions_change(&mut self, _bot_id: &str, _next: BotInterruptions) {}
    fn on_learning_remove_lesson(&mut self, _bot_id: &str, _lesson_id: &str) {}
    fn on_learning_undo_change(&mut self, _bot_id: &str, _change_id: &str) {}
    fn on_lesson_decision(&mut self, _bot_id: &str, _lesson_id: &str, _decision: LessonDecision) {}
    fn on_memory_action(&mut self, _bot_id: &str, _action: BotMemoryAction) {}
    fn on_open_work_action(&mut self, _bot_id: &str, _action: BotOpenWorkAction) {}
    fn on_peer_action(&mut self, _bot_id: &str, _action: BotPeerDialogAction) {}
    fn on_routine_model_action(&mut self, _bot_id: &str, _routine_id: &str, _action: BotRoutineModelAction) {}
    fn on_routines_action(&mut self, _bot_id: &str, _action: BotRoutinesAction) {}
    fn on_event_routine_action(&mut self, _bot_id: &str, _action: BotEventRoutineAction) {}
    fn on_connector_watch_action(&mut self, _bot_id: &str, _action: ConnectorWatchAction) {}
    fn on_advanced_action(&mut self, _bot_id: &str, _action: BotAdvancedAction) {}
    fn on_wake_up_cancel(&mut self, _bot_id: &str, _wake_up_id: &str) {}
    fn on_self_wake_ups_toggle(&mut self, _bot_id: &str, _enabled: bool) {}
    fn open_settings_section(&mut self, _section: &str) {}
    /// Handles a toolbar or tab-strip action from the Bot browser panel.
    fn on_browser_toolbar_action(&mut self, _bot_id: &str, _workspace_id: &str, _action: BotBrowserToolbarAction) {}
    /// Opens the native file/image picker for the Bot chat composer.
    fn on_pick_attachments(&mut self, _bot_id: &str) {}
    /// Starts (`start == true`) or stops (`start == false`) voice dictation for the Bot chat composer.
    fn on_voice_input(&mut self, _bot_id: &str, _start: bool) {}
    /// Opens a full-size preview for a shared transcript image.
    fn on_preview_image(&mut self, _bot_id: &str, _image_id: &str, _name: &str, _mime_type: &str, _data: &str) {}
    /// Grants an existing Aiden connection to this Bot (from a Connect card or Plan card).
    fn on_add_connection(&mut self, _bot_id: &str, _plugin_id: &str) {}
    /// Resolves a decoded [`rune::Image`] preview for a shared transcript image, if available.
    fn resolve_shared_image(
        &self,
        _bot_id: &str,
        _image_id: &str,
        _mime_type: &str,
        _data: &str,
    ) -> Option<rune::Image> {
        None
    }
    /// Returns the persistent resume-journal store for this host, or `None` for in-memory default.
    fn resume_journal_store(&self) -> Option<SharedResumeJournalStore> {
        None
    }
}
