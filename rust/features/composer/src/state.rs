//! Per-window composer view state (opencode-rune's `ViewState` pattern: handlers reach it
//! through [`crate::ComposerHost::composer_mut`]).

use std::collections::{BTreeMap, VecDeque};

use aiden_composer_core::ask_user_question::{
    AskUserQuestionAnswer, AskUserQuestionPrompt, AskUserQuestionResponse, recommended_ask_user_answers,
};
use aiden_protocol::Attachment;
use rune::TextEdit;

/// Inspection result for a typed path (`WorkspacePathInspection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspacePathInspection {
    /// Existing folder on disk.
    Folder { path: String, is_git_repo: bool },
    /// Missing folder whose parent exists and can be created.
    Creatable { path: String },
    /// Folder is already registered as a workspace.
    ExistingWorkspace { workspace_id: String, path: String },
    /// Path is invalid; show `reason` as a message, not a choice.
    Invalid { code: String, reason: String },
}

/// Preview result for a typed clone URL (`workspaces:clonePreview`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceClonePreview {
    /// Valid URL with resolved default destination.
    Ok { url: String, repo_name: String, destination: String },
    /// Invalid URL; `reason` describes the URL field.
    Invalid { code: String, reason: String },
}

/// Request sent to `ComposerHost::start_workspace_clone` (`workspaces:clone`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceCloneRequest {
    pub clone_id: String,
    pub url: String,
    pub destination: Option<String>,
}

/// Progress notification for an in-flight clone (`workspaces:clone-progress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceCloneProgress {
    pub clone_id: String,
    pub phase: String,
    pub percent: Option<u8>,
}

/// Outcome of a clone operation (`workspaces:clone`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceCloneOutcome {
    Ok {
        workspace: crate::WorkspaceEntry,
        destination: String,
    },
    /// `destination` is set when the repository is on disk but could not be registered.
    Err {
        code: String,
        reason: String,
        destination: Option<String>,
    },
}

/// Which view the workspace picker popover shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PickerMode {
    #[default]
    List,
    Clone,
}

/// The workspace picker's state.
#[derive(Debug, Clone, Default)]
pub struct PickerState {
    /// The popover is open.
    pub open: bool,
    /// Current view (`List` or `Clone`).
    pub mode: PickerMode,
    /// The search field.
    pub query: TextEdit,
    /// "All workspaces (N)" was chosen.
    pub expanded: bool,
    /// The row the keys are on.
    pub highlighted: usize,
    /// Monotonic sequence number for typed-path inspections.
    pub inspect_seq: u64,
    /// Last query string dispatched to `inspect_workspace_path`.
    pub inspected_query: String,
    /// Latest accepted typed-path inspection result.
    pub path_inspection: Option<WorkspacePathInspection>,
    /// Clone view URL input.
    pub clone_url: TextEdit,
    /// Clone view Destination input.
    pub clone_destination: TextEdit,
    /// True once the user edits the Destination field (otherwise main's default is used).
    pub clone_destination_edited: bool,
    /// Last URL string dispatched to `preview_workspace_clone`.
    pub clone_preview_url: String,
    /// Latest clone URL preview result.
    pub clone_preview: Option<WorkspaceClonePreview>,
    /// Active clone id while a clone is running.
    pub clone_id: Option<String>,
    /// Latest progress `(phase, percent)` for the active clone.
    pub clone_progress: Option<(String, Option<u8>)>,
    /// Inline failure message from the last clone attempt.
    pub clone_error: Option<String>,
    /// True after a clone finishes while waiting for the draft to move to the new workspace.
    pub clone_selecting: bool,
}

/// The slash palette's state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlashUi {
    /// The selected option id.
    pub selected: Option<String>,
    /// The token the person dismissed with Esc (stays closed until it changes).
    pub dismissed: Option<String>,
}

/// The ask-user-question composer's state for one prompt.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuestionState {
    /// The prompt these answers belong to.
    pub prompt_id: String,
    /// The question shown.
    pub active: usize,
    /// Answers by question index (recommended options start selected).
    pub answers: BTreeMap<usize, AskUserQuestionAnswer>,
    /// The custom answer field is open.
    pub custom_open: bool,
    /// Custom answer drafts by question index.
    pub custom_drafts: BTreeMap<usize, TextEdit>,
    /// A response is being sent.
    pub submitting: bool,
}

impl QuestionState {
    /// Fresh state for `prompt`.
    pub fn for_prompt(prompt: &AskUserQuestionPrompt) -> Self {
        Self {
            prompt_id: prompt.prompt_id.clone(),
            answers: recommended_ask_user_answers(&prompt.questions),
            ..Self::default()
        }
    }

    /// The response for this state.
    pub fn response(&self, cancelled: bool) -> AskUserQuestionResponse {
        AskUserQuestionResponse {
            prompt_id: self.prompt_id.clone(),
            cancelled,
            answers: if cancelled { Vec::new() } else { self.answers.values().cloned().collect() },
            timed_out: false,
        }
    }

    /// Commits the current question with `answer` (or skips it): moves on, or returns the
    /// response when it was the last.
    pub fn commit(&mut self, answer: Option<AskUserQuestionAnswer>, count: usize) -> Option<AskUserQuestionResponse> {
        match answer {
            Some(a) => {
                self.answers.insert(self.active, a);
            }
            None => {
                self.answers.remove(&self.active);
            }
        }
        if self.active + 1 < count {
            self.active += 1;
            self.custom_open = self.custom_drafts.contains_key(&self.active);
            None
        } else {
            Some(self.response(false))
        }
    }

    /// Moves to question `index`.
    pub fn move_to(&mut self, index: usize, count: usize) {
        if self.submitting || index >= count {
            return;
        }
        self.custom_open = self.custom_drafts.contains_key(&index);
        self.active = index;
    }

    /// Chooses a single-select option.
    pub fn select(&mut self, label: &str) {
        self.answers.insert(
            self.active,
            AskUserQuestionAnswer::Option { question_index: self.active, answer: label.to_owned() },
        );
        self.custom_drafts.remove(&self.active);
        self.custom_open = false;
    }

    /// Toggles a multi-select option.
    pub fn toggle(&mut self, label: &str) {
        if self.submitting {
            return;
        }
        let selected = match self.answers.get(&self.active) {
            Some(AskUserQuestionAnswer::Multi { selected, .. }) => {
                if selected.iter().any(|s| s == label) {
                    selected.iter().filter(|s| *s != label).cloned().collect()
                } else {
                    let mut next = selected.clone();
                    next.push(label.to_owned());
                    next
                }
            }
            _ => vec![label.to_owned()],
        };
        if selected.is_empty() {
            self.answers.remove(&self.active);
        } else {
            self.answers.insert(self.active, AskUserQuestionAnswer::Multi { question_index: self.active, selected });
        }
        self.custom_drafts.remove(&self.active);
        self.custom_open = false;
    }

    /// The custom draft of the current question changed.
    pub fn custom_changed(&mut self) {
        let text = self.custom_drafts.get(&self.active).map(|e| e.text.trim().to_owned()).unwrap_or_default();
        if text.is_empty() {
            self.answers.remove(&self.active);
        } else {
            self.answers
                .insert(self.active, AskUserQuestionAnswer::Custom { question_index: self.active, answer: text });
        }
    }
}

/// A send currently in flight, retained until settled so a failed send restores its payload.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingSend {
    /// The chat whose submission is in flight (captured when Send starts).
    pub chat_id: String,
    /// The submitted draft and attachments (text already includes formatted mentions, and
    /// attachments include any transient design comment / element attachments).
    pub draft: crate::SubmittedDraft,
    /// The person's own staged attachments before transient design attachments were appended;
    /// restored on failed send so `Design comments.txt` / `Design elements.txt` never enter the
    /// attachment row (`draftAttachments` in `composer.tsx`).
    pub draft_attachments: Vec<Attachment>,
    /// Raw editor text before mention prefixing, restored on failed send.
    pub raw_text: String,
    /// The text ran as a command, which only the person's own text does: restored, it is still theirs.
    pub was_command: bool,
    /// Staged `@` mention chips, restored on failed send.
    pub mentions: Vec<aiden_composer_core::mentions::ComposerMention>,
    /// Revision after `SendStarted` cleared the selected skill, for `SendFailed` restoration.
    pub optimistic_skill_revision: u64,
    /// Token from `mark_design_comments_sent` to `done()` / `undo()` on settle.
    pub design_comment_send: Option<crate::design::DesignCommentSendToken>,
    /// Token from `DesignElementChipStore::take` to `done()` / `undo()` on settle.
    pub design_chip_send: Option<crate::design::DesignChipSendToken>,
}

/// A prepared send waiting for an asynchronous `mark_design_comments_sent` save to settle.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingDesignCommentSave {
    /// Monotonic identifier assigned when this save was started, so concurrent saves never swap.
    pub save_id: u64,
    pub chat_id: String,
    pub draft: crate::SubmittedDraft,
    pub draft_attachments: Vec<Attachment>,
    pub raw_text: String,
    pub submission_text: String,
    pub mentions: Vec<aiden_composer_core::mentions::ComposerMention>,
    pub submitted_skill_revision: u64,
    pub mode: crate::SendMode,
    pub command: Option<crate::SendCommand>,
    pub peeked_chip_ids: Vec<String>,
}

/// Everything the composer view keeps.
#[derive(Debug, Clone, Default)]
pub struct ComposerState {
    /// The message box.
    pub edit: TextEdit,
    /// Which text the person typed. Anything else in [`Self::edit`] is words: it is sent as it is
    /// and opens and runs no command ([`Self::is_typed`]).
    pub typed: aiden_ui::typed_text::TypedText,
    /// The message box as it was when dictation into it began.
    pub before_dictation: Option<TextEdit>,
    /// The key being handled comes from Aiden Live, not from the person.
    pub driven: bool,
    /// Attachments staged for the next send.
    pub attachments: Vec<Attachment>,
    /// The message box has focus.
    pub focused: bool,
    /// Files are dragged over the shell.
    pub drop_hover: bool,
    /// A send is in flight.
    pub sending: bool,
    /// The in-flight send payload, cleared on settle or restored on failure.
    pub pending_send: Option<PendingSend>,
    /// Attachment intake operation fence.
    pub attach_op: aiden_composer_core::attach::AttachmentOperation,
    /// The last send failed, and why.
    pub send_error: Option<String>,
    /// The slash palette.
    pub slash: SlashUi,
    /// Explicitly selected `$skill` for the next message (`selectedSkillComposerReducer`).
    pub skill_selection: aiden_slash::core::SelectedSkillComposerState,
    /// The workspace picker.
    pub picker: PickerState,
    /// The waiting question's answers.
    pub question: QuestionState,
    /// The tasks chip's card is open (hover or focus).
    pub todo_open: bool,
    /// The context meter's details are open.
    pub meter_open: bool,
    /// "Allow $X more" is in flight.
    pub spending_allowing: bool,
    /// A late answer is being sent.
    pub late_sending: bool,
    /// The shell's width at the last layout (the slash palette spans it, less 12 pt a side).
    pub shell_width: f32,
    /// The window's size in points, as the host lays it out (`[0, 0]` until known). The slash
    /// palette caps its list at `52vh` and hides its detail column under a 520 pt wide window.
    pub viewport: [f32; 2],
    /// The busy send control's mode menu is open.
    pub busy_menu_open: bool,
    /// The mode menu's highlighted row.
    pub busy_menu_highlight: Option<usize>,
    /// A held press opened the mode menu, so its release is not also a send.
    pub busy_hold_opened: bool,
    /// The footer approvals menu is open.
    pub approvals_menu_open: bool,
    /// The approvals menu's keyboard/focused option index.
    pub approvals_highlighted: Option<usize>,
    /// Focus is currently within the approvals control or menu.
    pub approvals_focus_within: bool,
    /// Whether an approval mode save is in flight.
    pub approvals_saving: bool,
    /// Prompt history browsing state.
    pub history: aiden_composer_core::history::HistoryState,
    /// Recalled prompt text for which `/` and `@` palettes remain suppressed until edited or cleared.
    pub history_palette_suppress: Option<String>,
    /// Staged `@` workspace mention chips.
    pub mentions: Vec<aiden_composer_core::mentions::ComposerMention>,
    /// The workspace [`Self::mentions`] point into; another workspace drops them.
    pub mentions_workspace: Option<String>,
    /// Polite screen-reader announcement after a mention chip is added or removed.
    pub mention_announcement: String,
    /// Highlighted path in the `@` mention picker.
    pub mention_selected: Option<String>,
    /// Trigger start offset where `@` mention picker was dismissed via Escape.
    pub mention_dismissed_trigger: Option<usize>,
    /// Active queued-message editor dialog id (`None` when closed).
    pub queued_editing_id: Option<String>,
    /// Separate `TextEdit` for the queued-message editor dialog (never touches `edit`).
    pub queued_edit_text: TextEdit,
    /// The queued-message editor's text field holds focus (its fill deepens to `control`).
    pub queued_edit_focused: bool,
    /// Last laid-out window rect of `"composer-busy-send"` for hold-drag-release menu selection.
    pub busy_send_rect: [f32; 4],
    /// Last laid-out window rects of `[Steer, Queue]` rows inside the busy menu.
    pub busy_item_rects: [Option<[f32; 4]>; 2],
    /// Client-side blocked-send explanation (e.g. >1 MiB UTF-8 or steer receipt/validation), cleared on draft edit.
    pub client_send_blocked_reason: Option<String>,
    /// Grabbed browser elements staged for the next send (`grabbedElements`, in memory only).
    pub grabbed_elements: Vec<aiden_shared::browser_element_grab::GrabbedElementContextV1>,
    /// The polite status line for grabbed elements (`attachmentStatus`).
    pub grabbed_status: Option<String>,
    /// The grabbed element chip whose inspect popover is open.
    pub grabbed_chip_open: Option<String>,
    /// The open popover was pinned by a click (not a hover preview).
    pub grabbed_chip_pinned: bool,
    /// The open popover shows its extra details.
    pub grabbed_details_open: bool,
    /// The open popover's context was just copied (`Copied` for 1.5 s).
    pub grabbed_copied: bool,
    /// `hoverTimerRef` (open): the chip whose hover preview opens at this time (ms).
    pub grabbed_hover_open_at: Option<(String, i64)>,
    /// `hoverTimerRef` (close): an unpinned popover's grace period ends at this time (ms).
    pub grabbed_close_at: Option<i64>,
    /// `copyTimerRef`: "Copied element context" turns back at this time (ms).
    pub grabbed_copied_until: Option<i64>,
    /// Review comments and quotes staged for the next message (`reviewComments`, `quotes`).
    pub chips: aiden_composer_core::draft_store::DraftChips,
    /// The open card of one of [`Self::chips`].
    pub chip_popover: crate::views::chip_popover::ChipPopover,
    /// True while `mark_design_comments_sent` is in flight before the message sends.
    pub comment_send_pending: bool,
    /// Prepared send waiting on an asynchronous `mark_design_comments_sent` reply.
    pub pending_comment_save: Option<PendingDesignCommentSave>,
    /// Asynchronous design-comment saves detached when switching away from their originating chat.
    pub detached_comment_saves: VecDeque<PendingDesignCommentSave>,
    /// Whether the design comment tray's comment list is expanded.
    pub design_comments_expanded: bool,
    /// Polite screen-reader announcement after removing a design element chip.
    pub design_chip_announcement: String,
    /// Monotonic id counter for generated `Design comments.txt` / `Design elements.txt` attachments.
    pub design_attachment_seq: u64,
    /// Monotonic id counter for parked asynchronous `mark_design_comments_sent` saves.
    pub design_comment_save_seq: u64,
}

impl ComposerState {
    /// Whether the person wrote the draft, so that it may open the palette and run a command.
    #[must_use]
    pub fn is_typed(&self) -> bool {
        self.typed.is_typed(&self.edit)
    }

    /// Whether the draft holds something its text does not show (the message box's `data-message-draft`).
    #[must_use]
    pub fn has_staged_items(&self) -> bool {
        !self.attachments.is_empty()
            || !self.grabbed_elements.is_empty()
            || !self.chips.is_empty()
            || !self.mentions.is_empty()
            || self.skill_selection.selected.is_some()
    }

    /// Ends dictation with `text`, the draft with the spoken words in it. Speech starts no command,
    /// but it may finish one: the draft is still the person's when its first word is one they typed.
    pub fn finish_dictation(&mut self, text: &str) {
        let typed = self.before_dictation.take().is_some_and(|before| {
            let first = before.text.split_whitespace().next();
            first.is_some() && first == text.split_whitespace().next() && self.typed.is_typed(&before)
        });
        self.put_back(text, typed);
    }

    /// The message box went aside with its chat. What dictation kept of it may come back in another
    /// chat's box, so it becomes a box of its own with the same authorship.
    pub fn part_dictation_draft(&mut self) {
        if let Some(before) = &mut self.before_dictation {
            let typed = self.typed.is_typed(before);
            *before = TextEdit::new(&before.text);
            before.set_caret(before.text.len());
            if typed {
                self.typed.keep(before);
            }
        }
    }

    /// Puts `text` in the message box with the caret after it. `typed` says that the person wrote
    /// all of it before.
    pub fn put_back(&mut self, text: &str, typed: bool) {
        self.edit = TextEdit::new(text);
        self.edit.set_caret(text.len());
        if typed {
            self.typed.keep(&self.edit);
        }
    }
}
