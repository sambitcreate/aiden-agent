//! Composer feature: shell, editor, chips, status lines, footer controls, slash palette, queued
//! messages, questions, docked notices and workspace picker; `ComposerHost`.
//!
//! Tier 2 Rune feature crate (docs/plans/rust-rune-port-plan.md, section 2.2; transcript.md
//! section 3). Headless rules (placeholder, submission gate, busy send mode, drafts, queue,
//! ask-user-question answers, todo snapshot, context pressure, approval keys) come from
//! `aiden-composer-core` and the slash catalog from `aiden-slash` (D21). Helpers with no Rust
//! port yet (`formatUsd`, `formatRelativeTime`, `workspaceMenuList`, `newChatWorkspaceChoices`,
//! the todo announcement and the context phase) live in [`format`] until a shared crate owns
//! them.
//!
//! The model trigger, the thinking control and the approval card are slots the host fills
//! ([`ComposerHost::slot`]): this crate never depends on another feature.

#![forbid(unsafe_code)]

pub mod design;
pub mod fake;
pub mod format;
pub mod grab;
pub mod quotes;
pub mod review_comments;
mod state;
mod views;
pub mod workspace_menu;

use std::path::PathBuf;

use aiden_composer_core::ask_user_question::{AskUserQuestionPrompt, AskUserQuestionResponse};
use aiden_composer_core::context_pressure::ChatContextPressure;
use aiden_composer_core::history::HistoryEntry;
use aiden_composer_core::mentions::MentionCandidate;
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_composer_core::submission::BusySendMode;
use aiden_composer_core::todo::TodoSnapshotView;
use aiden_kernel::composer_keys::ComposerKeys;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_protocol::Attachment;
use aiden_ui::{Pal, Type};
use rune::{El, Tx};

pub use aiden_approvals::approval_mode::ApprovalMode;
pub use design::{
    AddDesignChipResult, DESIGN_ELEMENT_CHIP_PER_CHAT, DESIGN_ELEMENTS_DATA_NOTE, DesignChip, DesignChipSendToken,
    DesignCommentBlockFn, DesignCommentSendToken, DesignCommentTray, DesignCrop, DesignElementChip,
    DesignElementChipStore, DesignElementChipTicket, DesignErrorChip, DesignErrorOrigin, DesignFrameKind, DesignLook,
    DesignModeControls, DesignModeSource, DesignTrayComment, DesignViewportSize, MarkDesignCommentsResult,
    PeekedDesignChips, design_chip_detail, design_chip_label, design_chip_labels, design_comment_attachments,
    design_element_attachments, design_elements_block, empty_design_chips_sentence, empty_design_comments_sentence,
    fit_design_block_attachments, page_text, same_design_chip,
};
pub use state::{
    ComposerState, PickerMode, PickerState, QuestionState, SlashUi, WorkspaceCloneOutcome, WorkspaceClonePreview,
    WorkspaceCloneProgress, WorkspaceCloneRequest, WorkspacePathInspection,
};
pub use views::approvals::{
    APPROVALS_CONTROL_KEY, APPROVALS_OPTIONS_KEY, APPROVALS_TRIGGER_KEY, APPROVALS_WORKSPACE_SETTINGS_KEY,
    approval_choice_key, open_approvals_menu,
};
pub use views::btw_card::{
    BTW_CANCEL_KEY, BTW_CARD_KEY, BTW_CLEAR_KEY, BTW_CLOSE_KEY, BTW_INPUT_KEY, BTW_SEND_KEY, BtwCardHost,
    BtwCardStatus, BtwCardView, BtwLiveView, btw_card, btw_slash_blocked_reason, reduce_btw_view,
};
pub use views::callbacks::{open_picker, present_question, request_attach, submit};
pub use views::chip_popover::{CHIP_POPOVER_CLOSE_DELAY_MS, CHIP_POPOVER_OPEN_DELAY_MS, ChipPopover};
pub use views::commands::{has_attachments_or_skill, payload_after_command};
pub use views::context_breakdown::{
    CONTEXT_TILE_COUNT, ContextBreakdownLayout, ContextSegment, ContextTile, PromptCacheTimerState, compaction_note,
    context_approaching, context_breakdown_view, context_pips_lit, context_segments, context_tiles,
    context_tiles_label, context_tiles_view, context_window_too_small, free_context_tokens, percent_of_window_label,
    prompt_cache_timer_view,
};
pub use views::context_panel::{
    ChatContextDetails, ContextPanelOptions, RecordedChatUsage, chat_context_panel, format_usage_tokens,
    recorded_chat_usage, resolve_context_icon_slug,
};
pub use views::design::{
    DESIGN_COMMENT_TRAY_KEY, DESIGN_COMMENT_TRAY_SEND_KEY, DESIGN_ELEMENT_CHIPS_KEY, design_element_chip_remove_key,
};
pub use views::follow_through_chips::{
    FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY, FOLLOW_THROUGH_FOLLOW_CHIP_KEY, FOLLOW_THROUGH_JOBS_CHIP_KEY,
    FollowThroughChipsHost, FollowThroughChipsState, FollowThroughPopover, JobOutputView, background_job_label,
    background_job_status, check_back_chip_label, follow_through_chips, follow_through_went_online,
    pull_request_follow_status,
};
pub use views::goal_bar::{goal_bar_el, goal_proposal_card_el};
pub use views::grabbed_chips::{GRAB_POPOVER_CLOSE_DELAY_MS, GRAB_POPOVER_OPEN_DELAY_MS};
pub use views::headline::new_chat_headline;
pub use views::history::{
    HISTORY_KEY, HISTORY_LIST_KEY, HISTORY_REPLY_KEY, HistoryList, OnPickHistory, close_history_for_external_update,
    history_list_popover, history_option_key, reply_status_label, settle_history, unwind_blocked_history,
};
pub use views::mentions::{
    MENTION_CHIPS_KEY, MENTION_LIST_KEY, MENTION_PICKER_KEY, mention_chip_key, mention_option_key,
};
pub use views::meter::{
    METER_KEY, context_meter, context_meter_with_options, context_pips, details as context_meter_details,
};
pub use views::notices::{ExpiryNotice, ask_user_question_countdown, expiry_notice, spending_notice};
pub use views::picker::{
    CLONE_DEST_KEY, CLONE_URL_KEY, PICKER_TRIGGER_KEY, close_picker, deliver_clone_outcome, deliver_clone_progress,
    deliver_path_inspection, finish_clone_selection, open_picker_in_mode, sync_picker_queries, workspace_picker,
};
pub use views::question::{
    CUSTOM_INPUT_KEY, QUESTION_KEY, ask_user_question_composer, ask_user_question_composer_within, focus_answers,
    option_key,
};
pub use views::quote_chips::{QUOTE_CHIPS_KEY, quote_chip_key};
pub use views::review_comment_chips::{REVIEW_COMMENT_CHIPS_KEY, review_comment_chip_key};
pub use views::shell::slash_palette_view;
pub use views::shell::{
    COMPOSER_INPUT_KEY, COMPOSER_INPUT_SCROLL_KEY, COMPOSER_KEY, DetachedSubmission, STAGED_TEXT_NOTICE,
    accept_attachments, attachment_intake_blocked, composer, context_bar_is_full, deliver_composer_images,
    deliver_draft, detach_pending_send, receive_dropped_paths, return_strip_focus, settle_design_comment_save,
    settle_design_comment_save_by_id, settle_design_comment_save_for_chat, settle_send, settle_steer_outcome,
    sync_design_chip_workspace, view,
};
pub use views::started_chats_chip::{
    STARTED_CHATS_CHIP_KEY, STARTED_CHATS_POPOVER_KEY, StartedChatsChipHost, StartedChatsChipState, started_chats_chip,
};
pub use views::subagent_composer_pill::{
    SUBAGENT_PILL_KEY, SUBAGENT_PILL_TRIGGER_KEY, SUBAGENT_TRAY_KEY, SubagentComposerPillHost, SubagentPillUiState,
    aria_key_shortcut, pretty_accelerator, subagent_composer_pill, subagent_pill_run_button_key, subagent_pill_run_key,
    toggle_tray_from_shortcut,
};
pub use views::todo::todo_panel;

/// Live app-control guard attached to guarded composer elements (`data-live-guard`).
///
/// Main's Live app-control port reads the nearest guard via [`picked_live_guard`] on hit-tested
/// elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerLiveGuard(pub &'static str);

/// The nearest `data-live-guard` value on a hit-tested composer element or its ancestors.
pub fn picked_live_guard(picked: &rune::Picked) -> Option<&'static str> {
    picked.data::<ComposerLiveGuard>().map(|g| g.0)
}

/// A workspace as the composer lists it (`Workspace`, the fields the picker reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceEntry {
    /// Id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Folder, when it has one.
    pub folder_path: Option<String>,
    /// Created (epoch ms).
    pub created_at: i64,
    /// Made by Scratch chat.
    pub scratch: bool,
    /// The hidden folder of a No workspace chat.
    pub no_workspace: bool,
    /// A managed worktree (never listed).
    pub managed_worktree: bool,
    /// The managed worktree's branch.
    pub worktree_branch: Option<String>,
}

impl WorkspaceEntry {
    /// A plain workspace.
    pub fn new(id: &str, name: &str, created_at: i64) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            folder_path: Some(format!("/Users/me/projects/{name}")),
            created_at,
            scratch: false,
            no_workspace: false,
            managed_worktree: false,
            worktree_branch: None,
        }
    }
}

/// Who a spending notice is about (`SpendingStatusView` as the notice reads it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendingState {
    /// Under the limit: nothing shows.
    Under,
    /// Nearing it: one quiet line.
    Nearing,
    /// Reached: an alert with Allow more.
    Reached,
}

/// The spending status of the chat's owner (D18).
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingStatus {
    /// A Bot's name, `None` for a chat.
    pub bot_name: Option<String>,
    /// The owner is a Bot (named or not).
    pub bot: bool,
    /// `month`, `week`, `day` or `total`.
    pub period: String,
    /// The limit.
    pub limit_usd: f64,
    /// Extra allowed on top this period.
    pub extra_usd: f64,
    /// Spent this period.
    pub spent_usd: f64,
    /// Where it stands.
    pub state: SpendingState,
}

/// A late answer or an expired question (`AskUserQuestionExpiryNotice` state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpiryState {
    /// The question expired; Aiden continued.
    Expired,
    /// The person answered after it expired.
    LateAnswer,
    /// The app restarted while it waited.
    Restarted,
}

/// The composer mic's state (`voice.recording` / `voice.transcribing`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ComposerVoiceInput {
    /// Recording: the mic reads "Stop recording" and turns destructive.
    pub recording: bool,
    /// Transcribing: the mic spins and is disabled.
    pub transcribing: bool,
    /// That transcription waits for an on-device model that is slow to load.
    pub loading_model: bool,
    /// Another surface (Aiden Live) holds the microphone.
    pub mic_busy: bool,
    /// Live dictation preview words are visible in the draft (`readOnly`).
    pub previewing: bool,
}

/// What the shell supplies each frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComposerSnapshot {
    /// The chat.
    pub chat_id: String,
    /// The chat can accept a message.
    pub ready: bool,
    /// Why it cannot.
    pub readiness_message: Option<String>,
    /// Settings section to open from the readiness action (`readinessSettingsSection`, e.g. `"providers"`).
    pub readiness_settings_section: Option<String>,
    /// The chat has messages.
    pub has_messages: bool,
    /// A reply is running.
    pub is_generating: bool,
    /// Background subagents are still active in this chat (keeps the to-do panel mark animated).
    pub has_active_subagents: bool,
    /// Stop was pressed and is settling.
    pub stopping: bool,
    /// "Send behavior while busy".
    pub busy_mode: BusySendMode,
    /// The running reply takes steering.
    pub steer_available: bool,
    /// Context is being compacted.
    pub compacting: bool,
    /// Messages sent while compacting queue until it finishes (`queueDuringCompaction`: the
    /// chat takes a queue), so the status line says so.
    pub queue_during_compaction: bool,
    /// The running compaction can be cancelled (`onCancelCompact`), so the status line offers
    /// Cancel.
    pub can_cancel_compaction: bool,
    /// Context was just compacted.
    pub recently_compacted: bool,
    /// The context projection (none until main supplies one).
    pub context: Option<ChatContextPressure>,
    /// Show the context meter (Settings → Appearance).
    pub show_context_meter: bool,
    /// Progressive disclosure (`quietWhenHealthy`): hide the context meter while healthy (<80%)
    /// and closed (used when `ChatViewStyle::Cards` is active).
    pub quiet_context_meter: bool,
    /// The chat's task snapshot.
    pub todo: Option<TodoSnapshotView>,
    /// The owner's spending status.
    pub spending: Option<SpendingStatus>,
    /// A question waiting for an answer.
    pub question: Option<AskUserQuestionPrompt>,
    /// The question's countdown, as ms left.
    pub question_ms_left: Option<i64>,
    /// An expired question's notice.
    pub expiry: Option<ExpiryState>,
    /// Messages queued behind the running reply.
    pub queued: Vec<QueuedChatMessage>,
    /// Workspaces, any order.
    pub workspaces: Vec<WorkspaceEntry>,
    /// Latest chat activity per workspace (`workspace id`, epoch ms).
    pub activity: Vec<(String, i64)>,
    /// The draft's workspace.
    pub active_workspace_id: Option<String>,
    /// Workspace changes are blocked, and why.
    pub workspace_blocked_reason: Option<String>,
    /// The draft is busy (sending), and why.
    pub workspace_busy_reason: Option<String>,
    /// Sending is blocked, and why (shown as a status line).
    pub send_blocked_reason: Option<String>,
    /// Transient session-command status shown above the footer (`Exporting chat…`,
    /// `Cloning chat…`, `Forking chat…`, `Compacting with LLM…`).
    pub session_command_status: Option<String>,
    /// The chat's prompt cache lapsed and the next message resends this many tokens: the
    /// "Compact first?" offer (`expiredCacheReturn.offer`).
    pub expired_cache_offer: Option<f64>,
    /// The chat's model reads text only (`visionSupported === false`): grabbed element chips
    /// say "Text context only for this model".
    pub text_only_model: bool,
    /// Whether the chat's model reads PDFs itself (`pdfSupported`); `None` when that is not known.
    pub native_pdf: Option<bool>,
}

/// The active workspace's approval fields (`ApprovalWorkspaceFields`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceApprovals {
    /// Legacy permission (`"ask"`, `"full"`, or `"none"` for Chat only).
    pub permission: Option<String>,
    /// Workspace-specific approval mode override; `None` follows Settings → Approvals.
    pub approval_mode: Option<ApprovalMode>,
}

/// A workspace patch from the footer approvals chip (`ComposerApprovalsPatch`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposerApprovalsPatch {
    /// `Some(Some(mode))` sets `approvalMode`; `Some(None)` clears to follow Settings; `None` leaves unchanged.
    pub approval_mode: Option<Option<ApprovalMode>>,
    /// `"ask"` or `"none"` when switching Chat only on a No workspace chat.
    pub permission: Option<String>,
}

/// A message the person sends.
#[derive(Debug, Clone, PartialEq)]
pub struct SubmittedDraft {
    /// The text, trimmed of nothing.
    pub text: String,
    /// The attachments.
    pub attachments: Vec<Attachment>,
    /// The explicitly selected `$skill` for this turn, if any.
    pub skill: Option<aiden_slash::core::SelectedSkillInvocation>,
    /// Grabbed browser elements sent with this message (`options.grabbedElements`); their linked
    /// `grab-thumb_<id>` thumbnails travel in `attachments`.
    pub grabbed_elements: Vec<aiden_shared::browser_element_grab::GrabbedElementContextV1>,
    /// The text without the review comments and quotes it carries: what goes back into the message
    /// box when the message is not sent.
    pub words: String,
    /// The review comments and quotes written into [`Self::text`].
    pub chips: aiden_composer_core::draft_store::DraftChips,
}

impl SubmittedDraft {
    /// A message of nothing but text.
    pub fn text_only(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            words: text.clone(),
            text,
            attachments: Vec::new(),
            skill: None,
            grabbed_elements: Vec::new(),
            chips: aiden_composer_core::draft_store::DraftChips::default(),
        }
    }
}

/// The command a message was typed with. Only the composer reads commands: text that reaches a host
/// without one is always an ordinary message, whoever wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendCommand {
    /// `/visualize`: the answer should draw a visual.
    Visualize,
    /// `/goal`: the text is the objective of the chat's new goal.
    Goal,
}

/// How Send delivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    /// Start a reply.
    Send,
    /// Queue behind the running reply.
    Queue,
    /// Hand the text to the running reply.
    Steer,
}

/// Composer affordances that act on this computer rather than on the chat's host (`ComposerSurfaces`).
/// A remote chat hides them instead of quietly running them locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposerSurfaces {
    /// Attach button, file drop, and image paste.
    pub attachments: bool,
    /// The slash palette: this computer's skills, commands, `/btw`, compact, clone, fork and export.
    pub slash_commands: bool,
    /// Workspace, Git and pull request context bar plus the workspace access control.
    pub local_context: bool,
}

impl Default for ComposerSurfaces {
    fn default() -> Self {
        LOCAL_COMPOSER_SURFACES
    }
}

/// All local composer surfaces enabled (chats on this computer).
pub const LOCAL_COMPOSER_SURFACES: ComposerSurfaces =
    ComposerSurfaces { attachments: true, slash_commands: true, local_context: true };

/// Remote chat without attachment upload grant.
pub const REMOTE_COMPOSER_SURFACES: ComposerSurfaces =
    ComposerSurfaces { attachments: false, slash_commands: false, local_context: false };

/// Remote chat whose host stages uploaded attachments.
pub const REMOTE_ATTACHING_COMPOSER_SURFACES: ComposerSurfaces =
    ComposerSurfaces { attachments: true, slash_commands: false, local_context: false };

/// `composerSurfacesFor`: only a chat whose host is this computer (`"localPanels"`) gets local
/// surfaces; a remote chat may attach files when its host grants `"attach"`.
pub fn composer_surfaces_for<I, S>(capabilities: I) -> ComposerSurfaces
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut local_panels = false;
    let mut attach = false;
    for cap in capabilities {
        match cap.as_ref() {
            "localPanels" => local_panels = true,
            "attach" => attach = true,
            _ => {}
        }
    }
    if local_panels {
        LOCAL_COMPOSER_SURFACES
    } else if attach {
        REMOTE_ATTACHING_COMPOSER_SURFACES
    } else {
        REMOTE_COMPOSER_SURFACES
    }
}

/// Skill catalog supplied by a remote host (`hostSkills`) instead of this computer's local catalog.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostSkillCatalog {
    pub scope_id: String,
    pub skills: Vec<aiden_slash::catalog::SkillCatalogEntry>,
}

/// The slots the host fills with other features' views.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerSlot {
    /// The model trigger (`aiden-feature-models`).
    ModelTrigger,
    /// The thinking control.
    ThinkingControl,
    /// The approval card dock (`aiden-feature-approvals`).
    ApprovalCard,
}

/// What the `@` picker can list (`useWorkspaceFileIndex`'s query state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionFiles {
    /// No folder to list: `@` stays text.
    Unavailable,
    Loading,
    Failed,
    Ready(Vec<MentionCandidate>),
}

/// What became of a command that does something in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandEnd {
    Ran,
    /// It did not run, and the person has been told why.
    Explained,
    /// It did not run, and nobody said anything yet.
    Unavailable,
}

/// What the composer needs from the app.
pub trait ComposerHost: AppEnv + AppFeedback + AppOverlays {
    /// The applied appearance (theme, accent, contrast, font sizes). `None` draws the built-in
    /// fallback palette at 14 pt (tests and goldens).
    fn appearance(&self) -> Option<&aiden_theme::AppliedAppearance> {
        None
    }
    /// A staged image attachment's decoded thumbnail (`kind == image` with `data`). `None` draws
    /// an image-sized placeholder until it decodes.
    fn attachment_thumbnail(&self, _attachment: &Attachment) -> Option<rune::Image> {
        None
    }
    /// The effective "Open folder" shortcut, pretty-printed for the platform
    /// (`useOptionalShortcutLabel("workspace.openFolder")`); `None` when unassigned.
    fn open_folder_shortcut(&self) -> Option<String> {
        None
    }
    /// The keys that send, break the line and take the other busy action, as the person set them.
    fn composer_keys(&self) -> ComposerKeys {
        ComposerKeys::defaults(self.platform())
    }
    /// Runs the window's own command on `ev`, a Return with a modifier that no message box key names.
    fn window_key(&mut self, _ev: &rune::KeyEvent, _tx: &mut Tx) -> bool {
        false
    }
    /// Opens the Context tab from the meter's "View context details" (`onViewDetails`); `None` leaves
    /// the button out.
    fn context_details(&self) -> Option<fn(&mut Self, &mut rune::Tx)>
    where
        Self: Sized,
    {
        None
    }
    /// The view state.
    fn composer(&self) -> &ComposerState;
    /// The view state, mutably.
    fn composer_mut(&mut self) -> &mut ComposerState;
    /// What the shell supplies.
    fn snapshot(&self) -> &ComposerSnapshot;
    /// Sends, queues or steers a message. `Err` keeps the draft and says why.
    fn send(&mut self, draft: SubmittedDraft, mode: SendMode) -> Result<(), String>;
    /// Sends, queues or steers a message, returning `None` when settlement is deferred until
    /// [`settle_send`]. Default delegates synchronously to [`ComposerHost::send`].
    fn send_deferred(&mut self, draft: SubmittedDraft, mode: SendMode) -> Option<Result<(), String>> {
        Some(self.send(draft, mode))
    }
    /// Handles a raster image pasted into the message box (`png_bytes`).
    fn paste_image(&mut self, png_bytes: &[u8]) {
        let _ = png_bytes;
    }
    /// Stops the running reply.
    fn stop(&mut self);
    /// Asks for files to attach (Rune file dialog).
    fn pick_files(&mut self, tx: &mut Tx);
    /// Moves the draft to a workspace.
    fn select_workspace(&mut self, id: &str);
    /// Scratch chat: a new folder in ~/aiden.
    fn create_scratch_workspace(&mut self);
    /// No workspace.
    fn choose_no_workspace(&mut self);
    /// Registers a folder chosen with Open folder… and moves the draft there.
    fn open_folder(&mut self, path: PathBuf);
    /// The user's home directory for expanding `~/...` typed paths in the workspace picker.
    fn home_dir(&self) -> Option<PathBuf> {
        None
    }
    /// Inspects a typed path (`workspaces:inspectPath`). Returns `Some` for synchronous answers,
    /// or `None` when the host will deliver asynchronously via [`deliver_path_inspection`].
    fn inspect_workspace_path(
        &mut self,
        query: &str,
        relative_to_workspace_id: Option<&str>,
    ) -> Option<WorkspacePathInspection> {
        let _ = relative_to_workspace_id;
        let trimmed = query.trim();
        let candidate = if let Some(rest) = trimmed.strip_prefix("~/") {
            self.home_dir()?.join(rest)
        } else if trimmed == "~" {
            self.home_dir()?
        } else if trimmed.starts_with('/') {
            PathBuf::from(trimmed)
        } else {
            return None;
        };
        if candidate.is_dir() {
            let is_git_repo = candidate.join(".git").exists();
            Some(WorkspacePathInspection::Folder { path: candidate.to_string_lossy().into_owned(), is_git_repo })
        } else {
            None
        }
    }
    /// Opens or creates a workspace at a typed path (`workspaces:openPath`).
    fn open_workspace_path(
        &mut self,
        query: &str,
        create: bool,
        relative_to_workspace_id: Option<&str>,
    ) -> Result<WorkspaceEntry, String> {
        let _ = (create, relative_to_workspace_id);
        let path = if let Some(rest) = query.trim().strip_prefix("~/") {
            self.home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(query.trim()))
        } else {
            PathBuf::from(query.trim())
        };
        self.open_folder(path.clone());
        let snap = self.snapshot();
        if let Some(ws) =
            snap.active_workspace_id.as_deref().and_then(|id| snap.workspaces.iter().find(|w| w.id == id)).cloned()
        {
            return Ok(ws);
        }
        Ok(WorkspaceEntry::new(&path.to_string_lossy(), &path.to_string_lossy(), 0))
    }
    /// Whether the host runs `workspaces:clone` end to end. A host without it hides "Clone repository…"
    /// (plan D10: unported actions are hidden, never stubbed).
    fn supports_workspace_clone(&self) -> bool {
        false
    }
    /// Previews a clone URL (`workspaces:clonePreview`).
    fn preview_workspace_clone(&mut self, _url: &str) -> Option<WorkspaceClonePreview> {
        None
    }
    /// Starts cloning a repository (`workspaces:clone`). Returns `Some` when settled synchronously,
    /// or `None` when the host will deliver via [`deliver_clone_outcome`].
    fn start_workspace_clone(&mut self, _request: WorkspaceCloneRequest) -> Option<WorkspaceCloneOutcome> {
        None
    }
    /// Cancels an in-flight clone (`workspaces:cloneCancel`).
    fn cancel_workspace_clone(&mut self, _clone_id: &str) {}
    /// Registers a workspace returned by a clone (even after Cancel) into the host's workspace list.
    fn register_cloned_workspace(&mut self, _workspace: WorkspaceEntry) {}
    /// Moves the draft to `id` after a clone finishes. Returns `true` when settled synchronously,
    /// or `false` when deferred until [`finish_clone_selection`].
    fn select_cloned_workspace(&mut self, id: &str) -> bool {
        self.select_workspace(id);
        true
    }
    /// Summary content for the collapsed `"Composer workspace bar"` on persisted chats (e.g.
    /// current Git branch button or `"Approvals: Chat only."` chip). `None` hides the bar.
    fn context_bar_summary(&self, _p: &Pal, _t: &Type) -> Option<El> {
        None
    }
    /// Answers or skips the waiting question.
    fn answer_question(&mut self, response: AskUserQuestionResponse);
    /// Sends or discards a late answer.
    fn late_answer(&mut self, send: bool) {
        let _ = send;
    }
    /// "Allow $X more".
    fn allow_more_spending(&mut self) {}
    /// "Change limits".
    fn open_spending_settings(&mut self) {}
    /// Runs a v0.1 slash command (`new`, `model`, `settings`, ...).
    fn run_slash_command(&mut self, name: &str, argument: &str);
    /// Runs a command that does something in the app (`attemptSlashCommandAction`): a page, a
    /// dialog, a panel or the chat's own actions. The draft keeps it unless it ran.
    fn run_command_action(
        &mut self,
        command: &aiden_slash::catalog::SlashCommandDefinition,
        argument: &str,
        _tx: &mut Tx,
    ) -> CommandEnd {
        self.run_slash_command(command.name, argument);
        CommandEnd::Ran
    }
    /// A command the person sent cannot run, and the composer says why with `reason`. The app may
    /// show what the reason speaks of.
    fn command_refused(&mut self, _reason: &str) {}
    /// Whether the slash palette overlay is temporarily blocked (closes the palette while keeping the draft).
    fn slash_palette_blocked(&self) -> bool {
        false
    }
    /// Availability of a slash command in the current chat/composer context.
    fn slash_command_availability(
        &self,
        _command: &aiden_slash::catalog::SlashCommandDefinition,
    ) -> aiden_slash::actions::SlashCommandAvailabilityResult {
        aiden_slash::actions::SlashCommandAvailabilityResult::ok()
    }
    /// [`Self::slash_command_availability`] of each of `commands`: the palette asks for its whole
    /// list at once, so a host reads its chat, its workspace and its Git state one time.
    fn slash_command_availabilities(
        &self,
        commands: &[aiden_slash::catalog::SlashCommandDefinition],
    ) -> Vec<aiden_slash::actions::SlashCommandAvailabilityResult> {
        commands.iter().map(|command| self.slash_command_availability(command)).collect()
    }
    /// Skill catalog for the composer's active workspace (`skills:catalog`).
    /// Empty when Skills are disabled or no skills are available.
    fn skill_catalog(&self) -> Vec<aiden_slash::catalog::SkillCatalogEntry> {
        Vec::new()
    }
    /// The workspace id the composer's skill catalog is scoped to.
    fn skill_workspace_id(&self) -> Option<String> {
        self.snapshot().active_workspace_id.clone()
    }
    /// Composer affordances that act on this computer rather than on the chat's host (`ComposerSurfaces`).
    /// Defaults to all local surfaces (honoring `slash_commands_enabled`).
    fn surfaces(&self) -> ComposerSurfaces {
        ComposerSurfaces { attachments: true, slash_commands: self.slash_commands_enabled(), local_context: true }
    }
    /// Optional host-supplied skill catalog for a remote chat (`hostSkills`). When `Some`,
    /// the composer reads skills from this catalog and never queries this computer's local skills.
    fn host_skills(&self) -> Option<HostSkillCatalog> {
        None
    }
    /// Reads this computer's local discovered skills for `workspace_id` (`useDiscoveredSkills`).
    /// Called with `None` for remote chats that supply `host_skills`.
    fn read_local_skills(&self, workspace_id: Option<&str>) -> Vec<aiden_slash::catalog::SkillCatalogEntry> {
        if workspace_id.is_some() { self.skill_catalog() } else { Vec::new() }
    }
    /// "Compact first?": compacts with the model before the next message.
    fn accept_expired_cache_offer(&mut self) {}
    /// "Dismiss compaction suggestion".
    fn dismiss_expired_cache_offer(&mut self) {}
    /// Cancels the running compaction (`onCancelCompact`).
    fn cancel_compaction(&mut self) {}
    /// Removes a queued message.
    fn remove_queued(&mut self, id: &str) {
        let _ = id;
    }
    /// "Send behavior while busy" changed (the busy send button's menu).
    fn set_busy_mode(&mut self, mode: BusySendMode) {
        let _ = mode;
    }
    /// Files dropped on the shell: the host reads them in and stages them on
    /// [`ComposerState::attachments`].
    fn attach_paths(&mut self, paths: &[PathBuf]) {
        let _ = paths;
    }
    /// Another feature's view for a slot.
    fn slot(&self, slot: ComposerSlot, p: &Pal, t: &Type) -> Option<El> {
        let _ = (slot, p, t);
        None
    }
    /// Extra host-supplied banner slots merged into the composer's single priority-ordered
    /// `BannerStack` (`Environment` → `Status` → `Attention`, `#1153`).
    fn extra_banner_slots(&self, _p: &Pal, _t: &Type) -> Vec<aiden_ui::components::banner_stack::BannerSlot> {
        Vec::new()
    }
    /// The composer mic (`useVoiceRecorder`): `None` hides it (hosts without voice input).
    fn voice_input(&self) -> Option<ComposerVoiceInput> {
        None
    }
    /// The mic's press: start voice input, or stop the recording.
    fn toggle_voice_input(&mut self, _tx: &mut rune::Tx) {}
    /// The context bar for a chat whose project lives on another Mac (`remoteContext`): shown in
    /// place of this computer's workspace bar when `surfaces().local_context` is off. `None`
    /// draws no bar.
    fn remote_context(&self, _p: &Pal, _t: &Type) -> Option<El> {
        None
    }
    /// Optional trailing controls inside the `"Composer workspace bar"` strip (e.g. git branch / worktree picker).
    fn context_bar_extra(&self, _p: &Pal, _t: &Type) -> Option<El> {
        None
    }
    /// The active workspace's approval fields (`None` hides the footer approvals chip).
    fn workspace_approvals(&self) -> Option<WorkspaceApprovals> {
        None
    }
    /// The effective global approval mode (Settings → Approvals).
    fn global_approval_mode(&self) -> ApprovalMode {
        ApprovalMode::Ask
    }
    /// Whether a usable model exists for Auto approvals.
    fn approvals_usable_model(&self) -> bool {
        false
    }
    /// Whether an approval change is currently saving.
    fn approvals_saving(&self) -> bool {
        false
    }
    /// Applies an approval choice from the footer approvals chip.
    fn change_workspace_approvals(&mut self, patch: ComposerApprovalsPatch) -> Result<(), String> {
        let _ = patch;
        Ok(())
    }
    /// Opens Workspace settings for `workspace_id` (from a Chat only workspace's approvals chip).
    fn open_workspace_settings(&mut self, workspace_id: &str) {
        let _ = workspace_id;
    }
    /// Prompt history entries for ↑/↓ live-fill (`composerHistoryFromMessages` / `FromBotEntries`).
    fn history_entries(&self) -> Vec<HistoryEntry> {
        Vec::new()
    }
    /// Persists the live draft when a prompt edit/commit/detach settles outside transient browsing.
    fn persist_draft(&mut self, text: &str) {
        let _ = text;
    }
    /// Records the text being sent in the draft store before optimistic clearing
    /// (`markComposerSubmission` in `composer.tsx:1812`). `Err` aborts the send without clearing.
    fn mark_draft_submission(&mut self, chat_id: &str, text: &str) -> Result<(), String> {
        let _ = (chat_id, text);
        Ok(())
    }
    /// Settles a submission in the draft store once the send resolves
    /// (`settleComposerSubmission` in `composer.tsx:1877`).
    fn settle_draft_submission(&mut self, chat_id: &str, accepted: bool, current_text: &str) {
        let _ = (chat_id, accepted, current_text);
    }
    /// Whether an external overlay layer is open (`hasOpenLayer`), leaving ↑ untouched.
    fn overlay_open(&self) -> bool {
        false
    }
    /// Whether prompt history browsing is blocked (`slashPaletteBlocked` / approval card).
    fn composer_history_blocked(&self) -> bool {
        false
    }
    /// Workspace file and folder candidates for `@` mention autocomplete.
    fn workspace_files(&self) -> Vec<MentionCandidate> {
        Vec::new()
    }
    /// The `@` picker's file index and how far it has come (`useWorkspaceFileIndex`). Asked for
    /// only while a mention is being typed. A host that lists no files offers no mentions.
    fn mention_files(&self) -> MentionFiles {
        let files = self.workspace_files();
        if files.is_empty() { MentionFiles::Unavailable } else { MentionFiles::Ready(files) }
    }
    /// Whether queued messages are paused (stopped while queue has items).
    fn queue_paused(&self) -> bool {
        false
    }
    /// Pauses or resumes sending queued messages.
    fn set_queue_paused(&mut self, paused: bool) {
        let _ = paused;
    }
    /// The queued-message editor opened on `id` (`queue.edit`): the host holds that row back from
    /// automatic delivery until [`ComposerHost::end_queued_edit`]. `false` refuses (the row is
    /// already sending). Default: allow.
    fn begin_queued_edit(&mut self, id: &str) -> bool {
        let _ = id;
        true
    }
    /// The queued-message editor closed, saved or not (`queue.closeEditor`).
    fn end_queued_edit(&mut self) {}
    /// Opens a Settings section from a composer readiness action (e.g. `"providers"`).
    fn open_settings_section(&mut self, section: &str) {
        let _ = section;
    }
    /// Replaces the text of a queued message by `id`.
    fn edit_queued(&mut self, id: &str, text: &str) {
        let _ = (id, text);
    }
    /// Reorders a queued message by `delta` (`-1` up, `+1` down).
    fn reorder_queued(&mut self, id: &str, delta: isize) {
        let _ = (id, delta);
    }
    /// Sends a queued message immediately as Steer guidance.
    fn steer_queued(&mut self, id: &str) {
        let _ = id;
    }
    /// Whether this chat supports Edit in fork (`Alt+Enter` from prompt history).
    fn supports_history_fork(&self) -> bool {
        false
    }
    /// If set, blocks session slash commands and `Alt+Enter` fork from history.
    fn slash_session_blocked_reason(&self) -> Option<String> {
        None
    }
    /// Forks the chat at `message_id` (`position`: `"before"` or `"after"`).
    fn fork_chat_at(&mut self, message_id: &str, position: &str) {
        let _ = (message_id, position);
    }
    /// Whether Aiden slash commands are enabled for this chat (`false` on remote hosts).
    fn slash_commands_enabled(&self) -> bool {
        true
    }
    /// Whether argument slash commands (`/visualize`, `/btw`) are shown in the palette and run on Send.
    fn supports_argument_slash_commands(&self) -> bool {
        false
    }
    /// Sends a draft the person typed after `command`. Defaults to calling [`ComposerHost::send`].
    fn send_with_command(&mut self, draft: SubmittedDraft, mode: SendMode, command: SendCommand) -> Result<(), String> {
        let _ = command;
        self.send(draft, mode)
    }
    /// Sends a prepared message to `chat_id`, used when an async pre-send step (such as
    /// `mark_design_comments_sent`) settles after the person switched to a different chat.
    ///
    /// When `chat_id == snapshot().chat_id`, delegates to [`ComposerHost::send_with_command`] /
    /// [`ComposerHost::send`]. Otherwise returns `Err` by default so hosts that only route to the
    /// open chat never deliver a message into the wrong chat; hosts that can target a background
    /// chat override this method.
    fn send_to_chat(
        &mut self,
        chat_id: &str,
        draft: SubmittedDraft,
        mode: SendMode,
        command: Option<SendCommand>,
    ) -> Result<(), String> {
        if chat_id != self.snapshot().chat_id {
            return Err("Chat changed before the message could be sent.".to_owned());
        }
        match command {
            Some(command) => self.send_with_command(draft, mode, command),
            None => self.send(draft, mode),
        }
    }
    /// Whether this chat has folder access enabled (required by `/until`).
    fn has_folder_access(&self) -> bool {
        true
    }
    /// Sets a `/until <command>` keep-going goal for the active chat.
    fn set_until_goal(&mut self, chat_id: &str, command: &str) -> Result<(), String> {
        let _ = (chat_id, command);
        Ok(())
    }
    /// `firstSendPending`: a chat's first message is on its way. The composer names it above itself
    /// and takes no input until the send settles.
    fn first_send_pending(&self) -> bool {
        false
    }
    /// Whether Aiden Live may type in and send from the open chat (`aidenLiveChatAccess` setting).
    /// Defaults to `true` (`settings?.aidenLiveChatAccess !== false`); when `false`, the composer
    /// carries `data-live-guard="you"`.
    fn live_chat_access(&self) -> bool {
        true
    }
    /// The Aiden Live button, while it takes the Send button's place (`primaryAction.action ===
    /// "live"`): the slot holds one button.
    fn live_send_slot(&self, p: &Pal, t: &Type) -> Option<El> {
        let _ = (p, t);
        None
    }
    /// The window's height (`dvh`), which bounds the questionnaire card; `None` leaves it unbounded.
    fn composer_window_height(&self) -> Option<f32> {
        None
    }
    /// The open chat's design mode controls (`useDesignModeControls`), or `None` when design mode
    /// is unavailable. Controls whose `chat_id != snapshot().chat_id` are ignored.
    fn design_mode_controls(&self) -> Option<crate::design::DesignModeControls> {
        None
    }
    /// Turns design mode on or off (`designControls.set(enabled, source)`).
    fn set_design_mode(&mut self, _enabled: bool, _source: crate::design::DesignModeSource) -> bool {
        false
    }
    /// Whether live design apps are enabled (`useAppCapabilities().designLive`).
    fn design_live(&self) -> bool {
        false
    }
    /// Queued design comments tray for the open chat (`useDesignCommentTray`).
    fn design_comment_tray(&self) -> Option<crate::design::DesignCommentTray> {
        None
    }
    /// Marks queued design comments sent and saves the canvas before the message goes
    /// (`tray.markSent(ids)`).
    ///
    /// When returning [`crate::design::MarkDesignCommentsResult::Pending`], pass `save_id` back to
    /// [`settle_design_comment_save_by_id`] once the asynchronous save finishes.
    fn mark_design_comments_sent(
        &mut self,
        _chat_id: &str,
        _ids: &[String],
        _save_id: u64,
    ) -> crate::design::MarkDesignCommentsResult {
        crate::design::MarkDesignCommentsResult::Ready(None)
    }
    /// Finishes a comment send once the message settles (`done()` when `accepted`, `undo()` when
    /// failed or cancelled).
    fn finish_design_comment_send(&mut self, _token: crate::design::DesignCommentSendToken, _accepted: bool) {}
    /// Removes a comment from the design comment tray (`tray.remove(id)`).
    fn remove_design_comment(&mut self, _id: &str) {}
    /// Opens a comment on the design canvas (`tray.open(id)`).
    fn open_design_comment(&mut self, _id: &str) {}
    /// Shared per-chat store of pointed-at design element and error chips (`element-chip-store.ts`).
    fn design_element_chip_store(
        &self,
    ) -> Option<std::rc::Rc<std::cell::RefCell<crate::design::DesignElementChipStore>>> {
        None
    }
    /// Whether a host that keeps the chips itself has some for this chat. They make a message on
    /// their own, and [`ComposerHost::send`] puts them on it.
    fn has_host_design_chips(&self) -> bool {
        false
    }
    /// The chips of [`ComposerHost::has_host_design_chips`], drawn where the composer shows its own.
    fn host_design_chips(&self, _p: &aiden_ui::Pal, _t: &aiden_ui::Type) -> Option<rune::El> {
        None
    }
}
