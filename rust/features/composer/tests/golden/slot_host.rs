//! One state that is both the composer's and the approval card's host, as the desktop `App` is:
//! the card the shell docks in the approval slot registers its handlers against the same state
//! the composer's do, so the harness (one state type) can mount both.

use std::path::PathBuf;

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_composer_core::history::HistoryEntry;
use aiden_composer_core::keys::ShortcutTarget;
use aiden_composer_core::mentions::MentionCandidate;
use aiden_composer_core::submission::BusySendMode;
use aiden_core::Platform;
use aiden_feature_approvals::fake::FakeApprovalsHost;
use aiden_feature_approvals::{ApprovalReply, ApprovalsHost, ApprovalsState};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{
    ApprovalMode, ComposerApprovalsPatch, ComposerHost, ComposerSlot, ComposerSnapshot, ComposerState, SendMode,
    SubmittedDraft, WorkspaceApprovals,
};
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Tx};

/// The composer fake with the approval card's fake beside it; the approval slot draws the real
/// card from `approvals`.
pub struct SlotHost {
    pub composer: FakeComposerHost,
    pub approvals: FakeApprovalsHost,
}

impl SlotHost {
    pub fn new(composer: FakeComposerHost, approvals: ApprovalsState) -> Self {
        Self { composer, approvals: FakeApprovalsHost::new(approvals) }
    }
}

/// The composer page (`aiden_feature_composer::view`) over a [`SlotHost`].
pub fn view(host: &SlotHost, cx: &mut Cx<SlotHost>) -> El {
    aiden_feature_composer::view(host, cx)
}

impl AppEnv for SlotHost {
    fn now_ms(&self) -> i64 {
        self.composer.now_ms()
    }
    fn platform(&self) -> Platform {
        self.composer.platform()
    }
    fn reduced_motion(&self) -> bool {
        self.composer.reduced_motion()
    }
}

impl AppFeedback for SlotHost {
    fn toast(&mut self, title: &str, description: Option<&str>) {
        self.composer.toast(title, description);
    }
}

impl AppOverlays for SlotHost {}

impl ApprovalsHost for SlotHost {
    fn approvals(&self) -> &ApprovalsState {
        self.approvals.approvals()
    }
    fn approvals_mut(&mut self) -> &mut ApprovalsState {
        self.approvals.approvals_mut()
    }
    fn send_decision(&mut self, reply: &ApprovalReply) {
        self.approvals.send_decision(reply);
    }
    fn copy_text(&mut self, text: &str, tx: &mut Tx) {
        self.approvals.copy_text(text, tx);
    }
    fn shortcut_target(&self, focused: Option<&str>) -> ShortcutTarget {
        self.approvals.shortcut_target(focused)
    }
    fn message_drafts(&self) -> Vec<String> {
        vec![self.composer.draft().to_owned()]
    }
    fn window_height(&self) -> Option<f32> {
        let height = self.composer.composer().viewport[1];
        (height > 0.0).then_some(height)
    }
}

impl ComposerHost for SlotHost {
    fn voice_input(&self) -> Option<aiden_feature_composer::ComposerVoiceInput> {
        self.composer.voice_input()
    }
    fn composer(&self) -> &ComposerState {
        self.composer.composer()
    }
    fn composer_mut(&mut self) -> &mut ComposerState {
        self.composer.composer_mut()
    }
    fn snapshot(&self) -> &ComposerSnapshot {
        self.composer.snapshot()
    }
    fn send(&mut self, draft: SubmittedDraft, mode: SendMode) -> Result<(), String> {
        self.composer.send(draft, mode)
    }
    fn send_deferred(&mut self, draft: SubmittedDraft, mode: SendMode) -> Option<Result<(), String>> {
        self.composer.send_deferred(draft, mode)
    }
    fn paste_image(&mut self, png_bytes: &[u8]) {
        self.composer.paste_image(png_bytes);
    }
    fn stop(&mut self) {
        self.composer.stop();
    }
    fn pick_files(&mut self, tx: &mut Tx) {
        self.composer.pick_files(tx);
    }
    fn select_workspace(&mut self, id: &str) {
        self.composer.select_workspace(id);
    }
    fn create_scratch_workspace(&mut self) {
        self.composer.create_scratch_workspace();
    }
    fn choose_no_workspace(&mut self) {
        self.composer.choose_no_workspace();
    }
    fn open_folder(&mut self, path: PathBuf) {
        self.composer.open_folder(path);
    }
    fn answer_question(&mut self, response: AskUserQuestionResponse) {
        self.composer.answer_question(response);
    }
    fn late_answer(&mut self, send: bool) {
        self.composer.late_answer(send);
    }
    fn allow_more_spending(&mut self) {
        self.composer.allow_more_spending();
    }
    fn open_spending_settings(&mut self) {
        self.composer.open_spending_settings();
    }
    fn run_slash_command(&mut self, name: &str, argument: &str) {
        self.composer.run_slash_command(name, argument);
    }
    fn cancel_compaction(&mut self) {
        self.composer.cancel_compaction();
    }
    fn remove_queued(&mut self, id: &str) {
        self.composer.remove_queued(id);
    }
    fn set_busy_mode(&mut self, mode: BusySendMode) {
        self.composer.set_busy_mode(mode);
    }
    fn attach_paths(&mut self, paths: &[PathBuf]) {
        self.composer.attach_paths(paths);
    }
    /// The approval slot draws the real card against this state, as the desktop shell does.
    fn slot(&self, slot: ComposerSlot, p: &Pal, t: &Type) -> Option<El> {
        match slot {
            ComposerSlot::ApprovalCard => Some(aiden_feature_approvals::view_with(self, p, t)),
            other => self.composer.slot(other, p, t),
        }
    }
    fn attachment_thumbnail(&self, attachment: &aiden_protocol::Attachment) -> Option<rune::Image> {
        self.composer.attachment_thumbnail(attachment)
    }
    fn workspace_approvals(&self) -> Option<WorkspaceApprovals> {
        self.composer.workspace_approvals()
    }
    fn global_approval_mode(&self) -> ApprovalMode {
        self.composer.global_approval_mode()
    }
    fn approvals_usable_model(&self) -> bool {
        self.composer.approvals_usable_model()
    }
    fn approvals_saving(&self) -> bool {
        self.composer.approvals_saving()
    }
    fn change_workspace_approvals(&mut self, patch: ComposerApprovalsPatch) -> Result<(), String> {
        self.composer.change_workspace_approvals(patch)
    }
    fn open_workspace_settings(&mut self, workspace_id: &str) {
        self.composer.open_workspace_settings(workspace_id);
    }
    fn history_entries(&self) -> Vec<HistoryEntry> {
        self.composer.history_entries()
    }
    fn persist_draft(&mut self, text: &str) {
        self.composer.persist_draft(text);
    }
    fn overlay_open(&self) -> bool {
        self.composer.overlay_open()
    }
    fn composer_history_blocked(&self) -> bool {
        self.composer.composer_history_blocked()
    }
    fn workspace_files(&self) -> Vec<MentionCandidate> {
        self.composer.workspace_files()
    }
    fn queue_paused(&self) -> bool {
        self.composer.queue_paused()
    }
    fn set_queue_paused(&mut self, paused: bool) {
        self.composer.set_queue_paused(paused);
    }
    fn begin_queued_edit(&mut self, id: &str) -> bool {
        self.composer.begin_queued_edit(id)
    }
    fn end_queued_edit(&mut self) {
        self.composer.end_queued_edit();
    }
    fn edit_queued(&mut self, id: &str, text: &str) {
        self.composer.edit_queued(id, text);
    }
    fn reorder_queued(&mut self, id: &str, delta: isize) {
        self.composer.reorder_queued(id, delta);
    }
    fn steer_queued(&mut self, id: &str) {
        self.composer.steer_queued(id);
    }
}
