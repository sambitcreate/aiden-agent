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

pub mod fake;
pub mod format;
mod state;
mod views;

use std::path::PathBuf;

use aiden_composer_core::ask_user_question::{AskUserQuestionPrompt, AskUserQuestionResponse};
use aiden_composer_core::context_pressure::ChatContextPressure;
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_composer_core::submission::BusySendMode;
use aiden_composer_core::todo::TodoSnapshotView;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_protocol::Attachment;
use aiden_ui::{Pal, Type};
use rune::{El, Tx};

pub use state::{ComposerState, PickerState, QuestionState, SlashUi};
pub use views::headline::new_chat_headline;
pub use views::meter::METER_KEY;
pub use views::meter::context_meter;
pub use views::notices::{ExpiryNotice, ask_user_question_countdown, expiry_notice, spending_notice};
pub use views::picker::close_picker;
pub use views::picker::{PICKER_TRIGGER_KEY, open_picker, workspace_picker};
pub use views::question::{
    CUSTOM_INPUT_KEY, QUESTION_KEY, ask_user_question_composer, focus_answers, option_key, present_question,
};
pub use views::shell::{COMPOSER_INPUT_KEY, COMPOSER_KEY, STAGED_TEXT_NOTICE, composer, deliver_draft, submit, view};
pub use views::todo::todo_panel;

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

/// What the shell supplies each frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComposerSnapshot {
    /// The chat.
    pub chat_id: String,
    /// The chat can accept a message.
    pub ready: bool,
    /// Why it cannot.
    pub readiness_message: Option<String>,
    /// The chat has messages.
    pub has_messages: bool,
    /// A reply is running.
    pub is_generating: bool,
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
}

/// A message the person sends.
#[derive(Debug, Clone, PartialEq)]
pub struct SubmittedDraft {
    /// The text, trimmed of nothing.
    pub text: String,
    /// The attachments.
    pub attachments: Vec<Attachment>,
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
    /// The view state.
    fn composer(&self) -> &ComposerState;
    /// The view state, mutably.
    fn composer_mut(&mut self) -> &mut ComposerState;
    /// What the shell supplies.
    fn snapshot(&self) -> &ComposerSnapshot;
    /// Sends, queues or steers a message. `Err` keeps the draft and says why.
    fn send(&mut self, draft: SubmittedDraft, mode: SendMode) -> Result<(), String>;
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
}
