//! An in-memory [`ComposerHost`] for tests and offscreen renders: it records every call the
//! composer makes and answers sends with a scripted result.

use std::path::PathBuf;

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_composer_core::history::HistoryEntry;
use aiden_composer_core::mentions::MentionCandidate;
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_composer_core::submission::BusySendMode;
use aiden_core::Platform;
use aiden_kernel::composer_keys::ComposerKeys;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Tx};

use crate::{
    ApprovalMode, ComposerApprovalsPatch, ComposerHost, ComposerSlot, ComposerSnapshot, ComposerState, SendCommand,
    SendMode, SubmittedDraft, WorkspaceApprovals, WorkspaceCloneOutcome, WorkspaceClonePreview, WorkspaceCloneRequest,
    WorkspaceEntry, WorkspacePathInspection,
};

/// Scripted handler for `inspect_workspace_path`.
pub type InspectPathHandler = Box<dyn Fn(&str, Option<&str>) -> Option<WorkspacePathInspection>>;
/// Scripted handler for `open_workspace_path`.
pub type OpenPathHandler = Box<dyn Fn(&str, bool, Option<&str>) -> Result<WorkspaceEntry, String>>;
/// Scripted handler for `preview_workspace_clone`.
pub type PreviewCloneHandler = Box<dyn Fn(&str) -> Option<WorkspaceClonePreview>>;
/// Scripted handler for `start_workspace_clone`.
pub type StartCloneHandler = Box<dyn Fn(&WorkspaceCloneRequest) -> Option<WorkspaceCloneOutcome>>;

/// Builds the approval dock element another feature supplies (tests mount the real card).
pub type ApprovalSlotBuilder = Box<dyn Fn(&Pal, &Type) -> El>;
/// Builds extra host-supplied banner slots returned by `extra_banner_slots`.
pub type ExtraBannersBuilder = std::rc::Rc<dyn Fn(&Pal, &Type) -> Vec<aiden_ui::components::banner_stack::BannerSlot>>;

/// Shared in-memory draft store wired into a mounted [`FakeComposerHost`].
pub type SharedDraftStore = std::rc::Rc<
    std::cell::RefCell<
        aiden_composer_core::draft_store::DraftStore<aiden_composer_core::draft_store::MemoryDraftStorage>,
    >,
>;

/// The stand-in the React stories put in a slot (`ComposerSlots` in `fixtures.jsx`): a small
/// transparent `Button`.
fn slot_button(key: &str, shown: &str, label: &str, p: &Pal, t: &Type) -> El {
    Button::<FakeComposerHost>::new(key, shown)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .aria_label(label)
        .build(p, t)
}

/// Scripted deferred `onSend` handler (analogous to React `<Composer onSend={...} />`).
pub type DeferredSendHandler = Box<dyn FnMut(&SubmittedDraft, SendMode)>;

/// The fake host.
pub struct FakeComposerHost {
    /// The view state.
    pub state: ComposerState,
    /// What the shell supplies.
    pub snap: ComposerSnapshot,
    /// The injected clock (ms).
    pub now: i64,
    /// Reduce Motion.
    pub reduced: bool,
    /// Messages sent, with how.
    pub sent: Vec<(SubmittedDraft, SendMode)>,
    /// The next send fails with this reason.
    pub fail_next_send: Option<String>,
    /// Every send the composer handed over, including ones that failed (`onSend` calls).
    pub send_attempts: usize,
    /// When true, `send_deferred` records the draft and returns `None` until the test settles it.
    pub defer_next_send: bool,
    /// Attachments returned when `pick_files` is invoked (staged via `accept_attachments` respecting limits).
    pub next_picked_attachments: Vec<aiden_protocol::Attachment>,
    /// Pasted image payloads received by `paste_image`.
    pub pasted_images: usize,
    /// Stop presses.
    pub stops: usize,
    /// File dialogs asked for.
    pub file_picks: usize,
    /// Workspaces chosen.
    pub selected: Vec<String>,
    /// Scratch chats made.
    pub scratch_created: usize,
    /// No workspace chosen.
    pub no_workspace_chosen: usize,
    /// Folders opened with Open folder….
    pub opened_folders: Vec<PathBuf>,
    /// Question responses.
    pub answers: Vec<AskUserQuestionResponse>,
    /// Late answers sent (`true`) or discarded.
    pub late_answers: Vec<bool>,
    /// "Allow $X more" presses.
    pub allow_more: usize,
    /// "Change limits" presses.
    pub spending_settings: usize,
    /// Slash commands run (`name`, `argument`).
    pub slash_runs: Vec<(String, String)>,
    /// Queued messages removed.
    pub removed_queued: Vec<String>,
    /// Compaction Cancel presses.
    pub compaction_cancels: usize,
    /// Dropped paths.
    pub dropped: Vec<PathBuf>,
    /// Toasts shown (title).
    pub toasts: Vec<String>,
    /// Fill the slots with stand-ins (a model trigger, a thinking control).
    pub fill_slots: bool,
    /// An extra approval dock drawn in the approval slot: another feature's card (the desktop
    /// shell fills this from `aiden-feature-approvals`; the composer never depends on it).
    pub approval_slot: Option<ApprovalSlotBuilder>,
    /// Extra host-supplied banner slots returned by `extra_banner_slots`.
    pub extra_banners: Option<ExtraBannersBuilder>,
    /// Decoded attachment thumbnails by id (absent: still decoding).
    pub thumbnails: std::collections::BTreeMap<String, rune::Image>,
    /// Active workspace's approval fields (`None` hides the chip).
    pub workspace_approvals: Option<WorkspaceApprovals>,
    /// Effective global approval mode.
    pub global_approval_mode: ApprovalMode,
    /// Whether a usable model exists for Auto approvals.
    pub approvals_usable_model: bool,
    /// Whether `change_workspace_approvals` mutates `workspace_approvals` immediately.
    pub apply_approval_patches: bool,
    /// Whether an approval save is in flight.
    pub approvals_saving: bool,
    /// Recorded approval patches from the footer chip.
    pub approval_patches: Vec<ComposerApprovalsPatch>,
    /// Recorded "Workspace settings…" clicks.
    pub opened_workspace_settings: Vec<String>,
    /// Prompt history entries offered on `ArrowUp`.
    pub history_entries: Vec<HistoryEntry>,
    /// Recorded calls to `persist_draft`.
    pub persisted_drafts: Vec<String>,
    /// Whether an external overlay layer is open (`overlay_open`).
    pub overlay_open: bool,
    /// Whether prompt history / slash / mention palettes are blocked (`composer_history_blocked`).
    pub composer_history_blocked: bool,
    /// Workspace file/folder candidates for `@` mentions.
    pub workspace_files: Vec<MentionCandidate>,
    /// The `@` index's state when it isn't simply [`Self::workspace_files`], ready.
    pub mention_files: Option<crate::MentionFiles>,
    /// How often the view asked for the `@` index.
    pub mention_file_reads: std::cell::Cell<usize>,
    /// Whether the message queue is paused.
    pub queue_paused: bool,
    /// Recorded `(id, new_text)` edits from the queued-message editor.
    pub edited_queued: Vec<(String, String)>,
    /// Recorded `(id, delta)` reorder requests from the queue strip/editor.
    pub reordered_queued: Vec<(String, isize)>,
    /// Optional "Open folder…" shortcut label (e.g. `⌘⇧O`).
    pub open_folder_shortcut: Option<String>,
    /// The message box keys (`None`: the defaults).
    pub keys: Option<ComposerKeys>,
    /// Key presses offered to the window ([`ComposerHost::window_key`]).
    pub window_keys: Vec<rune::KeyEvent>,
    /// Recorded queued-message ids sent immediately as Steer guidance.
    pub steered_queued: Vec<String>,
    /// The queued message the editor holds back (`queue.edit` .. `queue.closeEditor`).
    pub editing_queued: Option<String>,
    /// Recorded `(query, relative_to_workspace_id)` calls to `inspect_workspace_path`.
    pub inspected_paths: Vec<(String, Option<String>)>,
    /// Scripted `inspect_workspace_path` handler.
    pub inspect_path_handler: Option<InspectPathHandler>,
    /// Recorded `(query, create, relative_to_workspace_id)` calls to `open_workspace_path`.
    pub opened_paths: Vec<(String, bool, Option<String>)>,
    /// Scripted `open_workspace_path` handler.
    pub open_path_handler: Option<OpenPathHandler>,
    /// Scripted `preview_workspace_clone` handler.
    pub preview_clone_handler: Option<PreviewCloneHandler>,
    /// Recorded `start_workspace_clone` requests.
    pub clone_requests: Vec<WorkspaceCloneRequest>,
    /// Scripted `start_workspace_clone` handler.
    pub start_clone_handler: Option<StartCloneHandler>,
    /// Recorded `cancel_workspace_clone` clone ids.
    pub cancelled_clones: Vec<String>,
    /// When true, `select_cloned_workspace` defers settling until `finish_clone_selection` is called.
    pub defer_clone_select: bool,
    /// A host without `workspaces:clone` (the desktop until it ports workspace intake).
    pub clone_unsupported: bool,
    /// Deferred workspace id waiting for `select_cloned_workspace` to finish.
    pub pending_clone_select: Option<String>,
    /// Whether `supports_history_fork` returns true.
    pub supports_history_fork: bool,
    /// Session slash/fork block reason.
    pub slash_session_blocked_reason: Option<String>,
    /// Whether the slash palette overlay is blocked (`slashPaletteBlocked`).
    pub slash_palette_blocked: bool,
    /// Slash command names marked unavailable in this fake host (with reason).
    pub unavailable_slash_commands: std::collections::BTreeMap<String, String>,
    /// Offered commands the app cannot run after all.
    pub refused_slash_commands: Vec<String>,
    /// Skill catalog returned by `skill_catalog()`.
    pub skills: Vec<aiden_slash::catalog::SkillCatalogEntry>,
    /// Recorded `(message_id, position)` forks triggered by Alt+Enter in history.
    pub forks: Vec<(String, String)>,
    /// Whether Aiden slash commands are enabled (`false` on remote chats).
    pub slash_commands_enabled: bool,
    /// Whether argument slash commands (`/visualize`, `/btw`) are enabled.
    pub supports_argument_slash_commands: bool,
    /// Whether this chat has folder access enabled (for `/until`).
    pub has_folder_access: bool,
    /// Recorded `(chat_id, command)` `/until` goals.
    pub until_goals: Vec<(String, String)>,
    /// Visualize flag for each send (parallel to `sent`).
    pub sent_commands: Vec<SendCommand>,
    /// Target `chat_id` recorded alongside every send (`send`, `send_deferred`, `send_with_command`, `send_to_chat`).
    pub sent_chats: Vec<(String, SubmittedDraft, SendMode)>,
    /// The mic (`None` hides it, like a host without voice input; the desktop always shows it).
    pub voice: Option<crate::ComposerVoiceInput>,
    /// Optional explicit composer surfaces (`None` defaults to local surfaces honoring `slash_commands_enabled`).
    pub surfaces: Option<crate::ComposerSurfaces>,
    /// Optional remote host skill catalog (`hostSkills`).
    pub host_skills: Option<crate::HostSkillCatalog>,
    /// Scopes passed to `read_local_skills` during rendering (`__composerSkillScopes`).
    pub local_skill_scopes: std::cell::RefCell<Vec<Option<String>>>,
    /// `settings.aidenLiveChatAccess`: `None` or `Some(true)` allows Live; `Some(false)` guards
    /// the composer and Send as `"you"`.
    pub live_chat_access: Option<bool>,
    /// Optional shared `DraftStore` backed by `MemoryDraftStorage` (wires `persist_draft`,
    /// `mark_draft_submission`, and `settle_draft_submission` like the mounted React `Composer`).
    pub draft_store: Option<SharedDraftStore>,
    /// Optional deferred `onSend` callback invoked by `send_deferred` before returning `None`.
    pub on_send_deferred: Option<DeferredSendHandler>,
    /// Design mode controls for the open chat (`useDesignModeControls`).
    pub design_mode_controls: Option<crate::design::DesignModeControls>,
    /// Recorded `set_design_mode(enabled, source)` calls.
    pub design_mode_changes: Vec<(bool, crate::design::DesignModeSource)>,
    /// Whether live design apps are enabled (`useAppCapabilities().designLive`).
    pub design_live: bool,
    /// Queued design comments tray (`useDesignCommentTray`).
    pub design_comment_tray: Option<crate::design::DesignCommentTray>,
    /// Recorded design comment lifecycle events (`"marked ..."`, `"send"`, `"done"`, `"undo"`).
    pub design_comment_events: Vec<String>,
    /// When true, `mark_design_comments_sent` returns `Ready(None)` (canvas save failed).
    pub fail_next_design_comment_mark_sent: bool,
    /// When true, `mark_design_comments_sent` returns `Pending` until settled via
    /// [`crate::settle_design_comment_save_by_id`] (recording the `save_id` in
    /// `pending_design_comment_save_ids`).
    pub defer_next_design_comment_mark_sent: bool,
    /// `save_id`s received when `mark_design_comments_sent` returned `Pending`.
    pub pending_design_comment_save_ids: Vec<u64>,
    /// Monotonic token counter for `mark_design_comments_sent`.
    pub design_comment_next_token: u64,
    /// Shared per-chat store of pointed-at design element / error chips.
    pub design_element_chips: Option<std::rc::Rc<std::cell::RefCell<crate::design::DesignElementChipStore>>>,
    /// Recorded `finish_design_comment_send(token, accepted)` calls.
    pub finished_design_comment_tokens: Vec<(crate::design::DesignCommentSendToken, bool)>,
    /// Recorded `remove_design_comment(id)` calls.
    pub removed_design_comments: Vec<String>,
    /// Recorded `open_design_comment(id)` calls.
    pub opened_design_comments: Vec<String>,
}

impl std::fmt::Debug for FakeComposerHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeComposerHost")
            .field("state", &self.state)
            .field("snap", &self.snap)
            .field("now", &self.now)
            .field("fill_slots", &self.fill_slots)
            .finish_non_exhaustive()
    }
}

impl Default for FakeComposerHost {
    fn default() -> Self {
        Self {
            state: ComposerState::default(),
            snap: ComposerSnapshot::default(),
            now: 0,
            reduced: false,
            sent: Vec::new(),
            fail_next_send: None,
            send_attempts: 0,
            defer_next_send: false,
            next_picked_attachments: Vec::new(),
            pasted_images: 0,
            stops: 0,
            file_picks: 0,
            selected: Vec::new(),
            scratch_created: 0,
            no_workspace_chosen: 0,
            opened_folders: Vec::new(),
            answers: Vec::new(),
            late_answers: Vec::new(),
            allow_more: 0,
            spending_settings: 0,
            slash_runs: Vec::new(),
            removed_queued: Vec::new(),
            compaction_cancels: 0,
            dropped: Vec::new(),
            toasts: Vec::new(),
            fill_slots: false,
            approval_slot: None,
            extra_banners: None,
            thumbnails: std::collections::BTreeMap::new(),
            workspace_approvals: None,
            global_approval_mode: ApprovalMode::Ask,
            approvals_usable_model: false,
            apply_approval_patches: false,
            approvals_saving: false,
            approval_patches: Vec::new(),
            opened_workspace_settings: Vec::new(),
            history_entries: Vec::new(),
            persisted_drafts: Vec::new(),
            overlay_open: false,
            composer_history_blocked: false,
            workspace_files: Vec::new(),
            mention_files: None,
            mention_file_reads: std::cell::Cell::new(0),
            queue_paused: false,
            edited_queued: Vec::new(),
            reordered_queued: Vec::new(),
            open_folder_shortcut: None,
            keys: None,
            window_keys: Vec::new(),
            steered_queued: Vec::new(),
            editing_queued: None,
            inspected_paths: Vec::new(),
            inspect_path_handler: None,
            opened_paths: Vec::new(),
            open_path_handler: None,
            preview_clone_handler: None,
            clone_requests: Vec::new(),
            start_clone_handler: None,
            cancelled_clones: Vec::new(),
            defer_clone_select: false,
            clone_unsupported: false,
            pending_clone_select: None,
            supports_history_fork: false,
            slash_session_blocked_reason: None,
            slash_palette_blocked: false,
            unavailable_slash_commands: std::collections::BTreeMap::new(),
            refused_slash_commands: Vec::new(),
            skills: Vec::new(),
            forks: Vec::new(),
            slash_commands_enabled: true,
            supports_argument_slash_commands: false,
            has_folder_access: true,
            until_goals: Vec::new(),
            sent_commands: Vec::new(),
            sent_chats: Vec::new(),
            voice: None,
            surfaces: None,
            host_skills: None,
            local_skill_scopes: std::cell::RefCell::new(Vec::new()),
            live_chat_access: None,
            draft_store: None,
            on_send_deferred: None,
            design_mode_controls: None,
            design_mode_changes: Vec::new(),
            design_live: false,
            design_comment_tray: None,
            design_comment_events: Vec::new(),
            fail_next_design_comment_mark_sent: false,
            defer_next_design_comment_mark_sent: false,
            pending_design_comment_save_ids: Vec::new(),
            design_comment_next_token: 0,
            finished_design_comment_tokens: Vec::new(),
            design_element_chips: None,
            removed_design_comments: Vec::new(),
            opened_design_comments: Vec::new(),
        }
    }
}

impl FakeComposerHost {
    /// A ready, empty chat at a fixed clock.
    pub fn new() -> Self {
        Self {
            now: 1_700_000_000_000,
            snap: ComposerSnapshot { chat_id: "chat-1".to_owned(), ready: true, ..ComposerSnapshot::default() },
            global_approval_mode: ApprovalMode::Ask,
            approvals_usable_model: true,
            apply_approval_patches: true,
            ..Self::default()
        }
    }

    /// With `workspaces` and the draft in `active`.
    pub fn with_workspaces(mut self, workspaces: Vec<WorkspaceEntry>, active: Option<&str>) -> Self {
        self.snap.workspaces = workspaces;
        self.snap.active_workspace_id = active.map(str::to_owned);
        self
    }

    /// Attaches a shared [`DraftStore`] for `self.snap.chat_id`, mounting it and loading its
    /// stored draft text when `initial_text` is `None` (`Composer` mount in `composer.tsx`).
    pub fn with_draft_store(mut self, store: SharedDraftStore, initial_text: Option<&str>) -> Self {
        let chat_id = self.snap.chat_id.clone();
        let text = {
            let mut drafts = store.borrow_mut();
            drafts.mount(&chat_id);
            match initial_text {
                Some(text) => text.to_owned(),
                None => drafts.load(&chat_id).text,
            }
        };
        self.state.edit = rune::TextEdit::new(&text);
        self.draft_store = Some(store);
        self
    }

    /// Unmounts from the attached [`DraftStore`], flushing any pending edits and detaching any
    /// in-flight submission so its async settlement still updates `DraftStore`.
    pub fn unmount_draft_store(&mut self) -> Option<crate::DetachedSubmission> {
        let detached = crate::detach_pending_send(self);
        if let Some(store) = &self.draft_store {
            let mut drafts = store.borrow_mut();
            drafts.flush(&self.snap.chat_id);
            drafts.unmount(&self.snap.chat_id);
        }
        detached
    }

    /// The draft's text.
    pub fn draft(&self) -> &str {
        &self.state.edit.text
    }
}

impl AppEnv for FakeComposerHost {
    fn now_ms(&self) -> i64 {
        self.now
    }
    fn platform(&self) -> Platform {
        Platform::current()
    }
    fn reduced_motion(&self) -> bool {
        self.reduced
    }
}

impl AppFeedback for FakeComposerHost {
    fn toast(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(title.to_owned());
    }
    fn toast_error(&mut self, title: &str, _description: Option<&str>) {
        self.toasts.push(title.to_owned());
    }
}
impl AppOverlays for FakeComposerHost {}

impl ComposerHost for FakeComposerHost {
    fn voice_input(&self) -> Option<crate::ComposerVoiceInput> {
        self.voice
    }
    fn composer(&self) -> &ComposerState {
        &self.state
    }
    fn supports_workspace_clone(&self) -> bool {
        !self.clone_unsupported
    }
    fn composer_mut(&mut self) -> &mut ComposerState {
        &mut self.state
    }
    fn snapshot(&self) -> &ComposerSnapshot {
        &self.snap
    }
    fn send(&mut self, draft: SubmittedDraft, mode: SendMode) -> Result<(), String> {
        self.send_attempts += 1;
        if self.design_comment_tray.is_some() {
            self.design_comment_events.push("send".to_owned());
        }
        if let Some(reason) = self.fail_next_send.take() {
            return Err(reason);
        }
        if mode == SendMode::Queue {
            let id = format!("queued-{}", self.snap.queued.len() + 1);
            self.snap.queued.push(QueuedChatMessage::text(&id, &draft.text));
        }
        self.sent_chats.push((self.snap.chat_id.clone(), draft.clone(), mode));
        self.sent.push((draft, mode));
        Ok(())
    }
    fn send_deferred(&mut self, draft: SubmittedDraft, mode: SendMode) -> Option<Result<(), String>> {
        if let Some(mut handler) = self.on_send_deferred.take() {
            self.sent_chats.push((self.snap.chat_id.clone(), draft.clone(), mode));
            self.sent.push((draft.clone(), mode));
            handler(&draft, mode);
            self.on_send_deferred = Some(handler);
            return None;
        }
        if self.defer_next_send {
            self.defer_next_send = false;
            self.sent_chats.push((self.snap.chat_id.clone(), draft.clone(), mode));
            self.sent.push((draft, mode));
            return None;
        }
        Some(self.send(draft, mode))
    }
    fn paste_image(&mut self, _png_bytes: &[u8]) {
        self.pasted_images += 1;
    }
    fn stop(&mut self) {
        self.stops += 1;
        self.snap.stopping = true;
        if !self.snap.queued.is_empty() {
            self.queue_paused = true;
        }
    }
    fn pick_files(&mut self, _tx: &mut Tx) {
        self.file_picks += 1;
        if !self.next_picked_attachments.is_empty()
            && let Some(token) = self.state.attach_op.begin()
        {
            let picked = std::mem::take(&mut self.next_picked_attachments);
            let _ = crate::accept_attachments(self, &picked, true);
            self.state.attach_op.finish(token);
        }
    }
    fn select_workspace(&mut self, id: &str) {
        self.selected.push(id.to_owned());
        self.snap.active_workspace_id = Some(id.to_owned());
        crate::sync_design_chip_workspace(self);
    }
    fn create_scratch_workspace(&mut self) {
        self.scratch_created += 1;
    }
    fn choose_no_workspace(&mut self) {
        self.no_workspace_chosen += 1;
    }
    fn open_folder(&mut self, path: PathBuf) {
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let id = format!("opened-{}", self.opened_folders.len() + 1);
        let mut entry = WorkspaceEntry::new(&id, &name, self.now);
        entry.folder_path = Some(path.to_string_lossy().into_owned());
        self.snap.workspaces.push(entry);
        self.snap.active_workspace_id = Some(id);
        self.opened_folders.push(path);
    }
    fn answer_question(&mut self, response: AskUserQuestionResponse) {
        self.answers.push(response);
        self.snap.question = None;
        self.state.question.submitting = false;
    }
    fn late_answer(&mut self, send: bool) {
        self.late_answers.push(send);
    }
    fn allow_more_spending(&mut self) {
        self.allow_more += 1;
    }
    fn open_spending_settings(&mut self) {
        self.spending_settings += 1;
    }
    fn run_slash_command(&mut self, name: &str, argument: &str) {
        self.slash_runs.push((name.to_owned(), argument.to_owned()));
    }
    fn run_command_action(
        &mut self,
        command: &aiden_slash::catalog::SlashCommandDefinition,
        argument: &str,
        _tx: &mut rune::Tx,
    ) -> crate::CommandEnd {
        if self.refused_slash_commands.iter().any(|name| name == command.name) {
            return crate::CommandEnd::Unavailable;
        }
        self.run_slash_command(command.name, argument);
        crate::CommandEnd::Ran
    }
    fn slash_palette_blocked(&self) -> bool {
        self.slash_palette_blocked
    }
    fn slash_command_availability(
        &self,
        command: &aiden_slash::catalog::SlashCommandDefinition,
    ) -> aiden_slash::actions::SlashCommandAvailabilityResult {
        match self.unavailable_slash_commands.get(command.name) {
            Some(reason) => aiden_slash::actions::SlashCommandAvailabilityResult::unavailable(reason),
            None => aiden_slash::actions::SlashCommandAvailabilityResult::ok(),
        }
    }
    fn skill_catalog(&self) -> Vec<aiden_slash::catalog::SkillCatalogEntry> {
        self.skills.clone()
    }
    fn surfaces(&self) -> crate::ComposerSurfaces {
        self.surfaces.unwrap_or(crate::ComposerSurfaces {
            attachments: true,
            slash_commands: self.slash_commands_enabled,
            local_context: true,
        })
    }
    fn host_skills(&self) -> Option<crate::HostSkillCatalog> {
        self.host_skills.clone()
    }
    fn read_local_skills(&self, workspace_id: Option<&str>) -> Vec<aiden_slash::catalog::SkillCatalogEntry> {
        self.local_skill_scopes.borrow_mut().push(workspace_id.map(str::to_owned));
        if workspace_id.is_some() { self.skills.clone() } else { Vec::new() }
    }
    fn cancel_compaction(&mut self) {
        self.compaction_cancels += 1;
    }
    fn remove_queued(&mut self, id: &str) {
        self.removed_queued.push(id.to_owned());
        self.snap.queued.retain(|m| m.id != id);
    }
    fn set_busy_mode(&mut self, mode: BusySendMode) {
        self.snap.busy_mode = mode;
    }
    fn attach_paths(&mut self, paths: &[PathBuf]) {
        self.dropped.extend(paths.iter().cloned());
    }
    fn slot(&self, slot: ComposerSlot, p: &Pal, t: &Type) -> Option<El> {
        if !self.fill_slots {
            return None;
        }
        Some(match slot {
            ComposerSlot::ModelTrigger => slot_button("slot-model", "GPT-5", "Choose model", p, t),
            ComposerSlot::ThinkingControl => slot_button("slot-thinking", "Medium", "Thinking", p, t),
            ComposerSlot::ApprovalCard => return self.approval_slot.as_ref().map(|build| build(p, t)),
        })
    }
    fn extra_banner_slots(&self, p: &Pal, t: &Type) -> Vec<aiden_ui::components::banner_stack::BannerSlot> {
        self.extra_banners.as_ref().map_or_else(Vec::new, |build| build(p, t))
    }
    fn attachment_thumbnail(&self, attachment: &aiden_protocol::Attachment) -> Option<rune::Image> {
        self.thumbnails.get(&attachment.id).cloned()
    }
    fn composer_keys(&self) -> ComposerKeys {
        self.keys.clone().unwrap_or_else(|| ComposerKeys::defaults(self.platform()))
    }
    fn window_key(&mut self, ev: &rune::KeyEvent, _tx: &mut Tx) -> bool {
        self.window_keys.push(ev.clone());
        true
    }
    fn open_folder_shortcut(&self) -> Option<String> {
        self.open_folder_shortcut.clone()
    }
    fn workspace_approvals(&self) -> Option<WorkspaceApprovals> {
        self.workspace_approvals.clone()
    }
    fn global_approval_mode(&self) -> ApprovalMode {
        self.global_approval_mode
    }
    fn approvals_usable_model(&self) -> bool {
        self.approvals_usable_model
    }
    fn approvals_saving(&self) -> bool {
        self.approvals_saving
    }
    fn change_workspace_approvals(&mut self, patch: ComposerApprovalsPatch) -> Result<(), String> {
        self.approval_patches.push(patch.clone());
        if self.apply_approval_patches {
            let entry = self.workspace_approvals.get_or_insert_with(WorkspaceApprovals::default);
            if entry.permission.as_deref() == Some("full") && patch.approval_mode.is_some() {
                entry.permission = Some("ask".to_owned());
            }
            if let Some(mode) = patch.approval_mode {
                entry.approval_mode = mode;
            }
            if let Some(perm) = patch.permission {
                entry.permission = Some(perm);
            }
        }
        Ok(())
    }
    fn open_workspace_settings(&mut self, workspace_id: &str) {
        self.opened_workspace_settings.push(workspace_id.to_owned());
    }
    fn history_entries(&self) -> Vec<HistoryEntry> {
        self.history_entries.clone()
    }
    fn persist_draft(&mut self, text: &str) {
        self.persisted_drafts.push(text.to_owned());
        if let Some(store) = &self.draft_store {
            store.borrow_mut().save_text(&self.snap.chat_id, text, self.now as f64);
        }
    }
    fn mark_draft_submission(&mut self, chat_id: &str, text: &str) -> Result<(), String> {
        if let Some(store) = &self.draft_store {
            store.borrow_mut().mark_submission(chat_id, text).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn settle_draft_submission(&mut self, chat_id: &str, accepted: bool, current_text: &str) {
        if let Some(store) = &self.draft_store {
            store.borrow_mut().settle_submission(chat_id, accepted, current_text);
        }
    }
    fn overlay_open(&self) -> bool {
        self.overlay_open
    }
    fn composer_history_blocked(&self) -> bool {
        self.composer_history_blocked
    }
    fn workspace_files(&self) -> Vec<MentionCandidate> {
        self.workspace_files.clone()
    }
    fn mention_files(&self) -> crate::MentionFiles {
        self.mention_file_reads.set(self.mention_file_reads.get() + 1);
        match &self.mention_files {
            Some(files) => files.clone(),
            None if self.workspace_files.is_empty() => crate::MentionFiles::Unavailable,
            None => crate::MentionFiles::Ready(self.workspace_files.clone()),
        }
    }
    fn queue_paused(&self) -> bool {
        self.queue_paused
    }
    fn set_queue_paused(&mut self, paused: bool) {
        self.queue_paused = paused;
        if !paused && !self.snap.is_generating && !self.snap.queued.is_empty() {
            let next = self.snap.queued.remove(0);
            self.sent.push((
                SubmittedDraft { attachments: next.attachments, ..SubmittedDraft::text_only(next.text) },
                SendMode::Send,
            ));
        }
    }
    fn begin_queued_edit(&mut self, id: &str) -> bool {
        self.editing_queued = Some(id.to_owned());
        true
    }
    fn end_queued_edit(&mut self) {
        self.editing_queued = None;
    }
    fn edit_queued(&mut self, id: &str, text: &str) {
        self.edited_queued.push((id.to_owned(), text.to_owned()));
        if let Some(item) = self.snap.queued.iter_mut().find(|m| m.id == id) {
            item.text = text.to_owned();
        }
    }
    fn reorder_queued(&mut self, id: &str, delta: isize) {
        self.reordered_queued.push((id.to_owned(), delta));
        if let Some(pos) = self.snap.queued.iter().position(|m| m.id == id) {
            let next = (pos as isize + delta).clamp(0, self.snap.queued.len().saturating_sub(1) as isize) as usize;
            if next != pos {
                let item = self.snap.queued.remove(pos);
                self.snap.queued.insert(next, item);
            }
        }
    }
    fn steer_queued(&mut self, id: &str) {
        self.steered_queued.push(id.to_owned());
        if let Some(pos) = self.snap.queued.iter().position(|m| m.id == id) {
            let item = self.snap.queued.remove(pos);
            self.sent.push((
                SubmittedDraft { attachments: item.attachments, ..SubmittedDraft::text_only(item.text) },
                SendMode::Steer,
            ));
        }
    }
    fn inspect_workspace_path(
        &mut self,
        query: &str,
        relative_to_workspace_id: Option<&str>,
    ) -> Option<WorkspacePathInspection> {
        self.inspected_paths.push((query.to_owned(), relative_to_workspace_id.map(str::to_owned)));
        self.inspect_path_handler.as_ref().and_then(|f| f(query, relative_to_workspace_id))
    }
    fn open_workspace_path(
        &mut self,
        query: &str,
        create: bool,
        relative_to_workspace_id: Option<&str>,
    ) -> Result<WorkspaceEntry, String> {
        self.opened_paths.push((query.to_owned(), create, relative_to_workspace_id.map(str::to_owned)));
        match &self.open_path_handler {
            Some(f) => f(query, create, relative_to_workspace_id),
            None => Ok(WorkspaceEntry::new(query, query, self.now)),
        }
    }
    fn preview_workspace_clone(&mut self, url: &str) -> Option<WorkspaceClonePreview> {
        self.preview_clone_handler.as_ref().and_then(|f| f(url))
    }
    fn start_workspace_clone(&mut self, request: WorkspaceCloneRequest) -> Option<WorkspaceCloneOutcome> {
        self.clone_requests.push(request.clone());
        self.start_clone_handler.as_ref().and_then(|f| f(&request))
    }
    fn cancel_workspace_clone(&mut self, clone_id: &str) {
        self.cancelled_clones.push(clone_id.to_owned());
    }
    fn register_cloned_workspace(&mut self, workspace: WorkspaceEntry) {
        if !self.snap.workspaces.iter().any(|w| w.id == workspace.id) {
            self.snap.workspaces.push(workspace);
        }
    }
    fn select_cloned_workspace(&mut self, id: &str) -> bool {
        if self.defer_clone_select {
            self.pending_clone_select = Some(id.to_owned());
            false
        } else {
            self.select_workspace(id);
            true
        }
    }
    fn supports_history_fork(&self) -> bool {
        self.supports_history_fork
    }
    fn slash_session_blocked_reason(&self) -> Option<String> {
        self.slash_session_blocked_reason.clone()
    }
    fn fork_chat_at(&mut self, message_id: &str, position: &str) {
        self.forks.push((message_id.to_owned(), position.to_owned()));
    }
    fn slash_commands_enabled(&self) -> bool {
        self.slash_commands_enabled
    }
    fn supports_argument_slash_commands(&self) -> bool {
        self.supports_argument_slash_commands
    }
    fn has_folder_access(&self) -> bool {
        self.has_folder_access
    }
    fn set_until_goal(&mut self, chat_id: &str, command: &str) -> Result<(), String> {
        self.until_goals.push((chat_id.to_owned(), command.to_owned()));
        Ok(())
    }
    fn send_with_command(&mut self, draft: SubmittedDraft, mode: SendMode, command: SendCommand) -> Result<(), String> {
        if let Some(reason) = self.fail_next_send.take() {
            return Err(reason);
        }
        self.sent_chats.push((self.snap.chat_id.clone(), draft.clone(), mode));
        self.sent.push((draft, mode));
        self.sent_commands.push(command);
        Ok(())
    }
    fn send_to_chat(
        &mut self,
        chat_id: &str,
        draft: SubmittedDraft,
        mode: SendMode,
        command: Option<SendCommand>,
    ) -> Result<(), String> {
        if chat_id == self.snap.chat_id {
            if let Some(command) = command {
                return self.send_with_command(draft, mode, command);
            }
            return self.send(draft, mode);
        }
        self.send_attempts += 1;
        if self.design_comment_tray.as_ref().is_some_and(|t| t.chat_id == chat_id)
            || draft.attachments.iter().any(|a| a.name.as_str() == "Design comments.txt")
        {
            self.design_comment_events.push("send".to_owned());
        }
        if let Some(reason) = self.fail_next_send.take() {
            return Err(reason);
        }
        self.sent_chats.push((chat_id.to_owned(), draft.clone(), mode));
        self.sent.push((draft, mode));
        self.sent_commands.extend(command);
        Ok(())
    }
    fn live_chat_access(&self) -> bool {
        self.live_chat_access.unwrap_or(true)
    }
    fn design_mode_controls(&self) -> Option<crate::design::DesignModeControls> {
        self.design_mode_controls.clone()
    }
    fn set_design_mode(&mut self, enabled: bool, source: crate::design::DesignModeSource) -> bool {
        let Some(controls) = self.design_mode_controls.as_mut() else {
            return false;
        };
        if controls.chat_id != self.snap.chat_id {
            return false;
        }
        self.design_mode_changes.push((enabled, source));
        controls.on = enabled;
        true
    }
    fn design_live(&self) -> bool {
        self.design_live
    }
    fn design_comment_tray(&self) -> Option<crate::design::DesignCommentTray> {
        self.design_comment_tray.clone()
    }
    fn mark_design_comments_sent(
        &mut self,
        _chat_id: &str,
        ids: &[String],
        save_id: u64,
    ) -> crate::design::MarkDesignCommentsResult {
        self.design_comment_events.push(format!("marked {}", ids.join(",")));
        if self.fail_next_design_comment_mark_sent {
            self.fail_next_design_comment_mark_sent = false;
            return crate::design::MarkDesignCommentsResult::Ready(None);
        }
        if self.defer_next_design_comment_mark_sent {
            self.defer_next_design_comment_mark_sent = false;
            self.pending_design_comment_save_ids.push(save_id);
            return crate::design::MarkDesignCommentsResult::Pending;
        }
        self.design_comment_next_token += 1;
        crate::design::MarkDesignCommentsResult::Ready(Some(crate::design::DesignCommentSendToken(
            self.design_comment_next_token,
        )))
    }
    fn finish_design_comment_send(&mut self, token: crate::design::DesignCommentSendToken, accepted: bool) {
        self.finished_design_comment_tokens.push((token, accepted));
        self.design_comment_events.push(if accepted { "done" } else { "undo" }.to_owned());
    }
    fn remove_design_comment(&mut self, id: &str) {
        self.removed_design_comments.push(id.to_owned());
    }
    fn open_design_comment(&mut self, id: &str) {
        self.opened_design_comments.push(id.to_owned());
    }
    fn design_element_chip_store(
        &self,
    ) -> Option<std::rc::Rc<std::cell::RefCell<crate::design::DesignElementChipStore>>> {
        self.design_element_chips.clone()
    }
}

/// [`crate::view`] in the harness's mount shape.
pub fn view(host: &FakeComposerHost, cx: &mut Cx<FakeComposerHost>) -> El {
    crate::view(host, cx)
}
