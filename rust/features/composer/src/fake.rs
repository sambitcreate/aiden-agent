//! An in-memory [`ComposerHost`] for tests and offscreen renders: it records every call the
//! composer makes and answers sends with a scripted result.

use std::path::PathBuf;

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_composer_core::history::HistoryEntry;
use aiden_composer_core::mentions::MentionCandidate;
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_composer_core::submission::BusySendMode;
use aiden_core::Platform;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Tx, row, text};

use crate::{
    ApprovalMode, ComposerApprovalsPatch, ComposerHost, ComposerSlot, ComposerSnapshot, ComposerState, SendMode,
    SubmittedDraft, WorkspaceApprovals, WorkspaceEntry,
};

/// Builds the approval dock element another feature supplies (tests mount the real card).
pub type ApprovalSlotBuilder = Box<dyn Fn(&Pal, &Type) -> El>;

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
    /// Whether the message queue is paused.
    pub queue_paused: bool,
    /// Recorded `(id, new_text)` edits from the queued-message editor.
    pub edited_queued: Vec<(String, String)>,
    /// Recorded `(id, delta)` reorder requests from the queue strip/editor.
    pub reordered_queued: Vec<(String, isize)>,
    /// Recorded queued-message ids sent immediately as Steer guidance.
    pub steered_queued: Vec<String>,
    /// The queued message the editor holds back (`queue.edit` .. `queue.closeEditor`).
    pub editing_queued: Option<String>,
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
            queue_paused: false,
            edited_queued: Vec::new(),
            reordered_queued: Vec::new(),
            steered_queued: Vec::new(),
            editing_queued: None,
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
}
impl AppOverlays for FakeComposerHost {}

impl ComposerHost for FakeComposerHost {
    fn composer(&self) -> &ComposerState {
        &self.state
    }
    fn composer_mut(&mut self) -> &mut ComposerState {
        &mut self.state
    }
    fn snapshot(&self) -> &ComposerSnapshot {
        &self.snap
    }
    fn send(&mut self, draft: SubmittedDraft, mode: SendMode) -> Result<(), String> {
        if let Some(reason) = self.fail_next_send.take() {
            return Err(reason);
        }
        if mode == SendMode::Queue {
            let id = format!("queued-{}", self.snap.queued.len() + 1);
            self.snap.queued.push(QueuedChatMessage::text(&id, &draft.text));
        }
        self.sent.push((draft, mode));
        Ok(())
    }
    fn send_deferred(&mut self, draft: SubmittedDraft, mode: SendMode) -> Option<Result<(), String>> {
        if self.defer_next_send {
            self.defer_next_send = false;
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
            ComposerSlot::ModelTrigger => row()
                .key("slot-model")
                .role("button")
                .label("Choose model")
                .child(text("GPT-5").font(t.small).color(p.text2)),
            ComposerSlot::ThinkingControl => row()
                .key("slot-thinking")
                .role("button")
                .label("Thinking")
                .child(text("Medium").font(t.small).color(p.text2)),
            ComposerSlot::ApprovalCard => return self.approval_slot.as_ref().map(|build| build(p, t)),
        })
    }
    fn attachment_thumbnail(&self, attachment: &aiden_protocol::Attachment) -> Option<rune::Image> {
        self.thumbnails.get(&attachment.id).cloned()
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
    fn queue_paused(&self) -> bool {
        self.queue_paused
    }
    fn set_queue_paused(&mut self, paused: bool) {
        self.queue_paused = paused;
        if !paused && !self.snap.is_generating && !self.snap.queued.is_empty() {
            let next = self.snap.queued.remove(0);
            self.sent.push((SubmittedDraft { text: next.text, attachments: next.attachments }, SendMode::Send));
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
            self.sent.push((SubmittedDraft { text: item.text, attachments: item.attachments }, SendMode::Steer));
        }
    }
}

/// [`crate::view`] in the harness's mount shape.
pub fn view(host: &FakeComposerHost, cx: &mut Cx<FakeComposerHost>) -> El {
    crate::view(host, cx)
}
