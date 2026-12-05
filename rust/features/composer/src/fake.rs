//! An in-memory [`ComposerHost`] for tests and offscreen renders: it records every call the
//! composer makes and answers sends with a scripted result.

use std::path::PathBuf;

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_composer_core::submission::BusySendMode;
use aiden_core::Platform;
use aiden_kernel::{AppEnv, AppFeedback, AppOverlays};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Tx, col, row, text};

use crate::{ComposerHost, ComposerSlot, ComposerSnapshot, ComposerState, SendMode, SubmittedDraft, WorkspaceEntry};

/// The fake host.
#[derive(Debug, Default)]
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
    /// Fill the slots with stand-ins (a model trigger, a thinking control, an approval card).
    pub fill_slots: bool,
}

impl FakeComposerHost {
    /// A ready, empty chat at a fixed clock.
    pub fn new() -> Self {
        Self {
            now: 1_700_000_000_000,
            snap: ComposerSnapshot { chat_id: "chat-1".to_owned(), ready: true, ..ComposerSnapshot::default() },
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
    fn stop(&mut self) {
        self.stops += 1;
        self.snap.stopping = true;
    }
    fn pick_files(&mut self, _tx: &mut Tx) {
        self.file_picks += 1;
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
            ComposerSlot::ApprovalCard => col()
                .key("slot-approval")
                .role("region")
                .label("Approval needed")
                .padding(12.0)
                .fill(p.popover)
                .child(text("Approval card").font(t.small).color(p.text)),
        })
    }
}

/// [`crate::view`] in the harness's mount shape.
pub fn view(host: &FakeComposerHost, cx: &mut Cx<FakeComposerHost>) -> El {
    crate::view(host, cx)
}
