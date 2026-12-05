//! Per-window composer view state (opencode-rune's `ViewState` pattern: handlers reach it
//! through [`crate::ComposerHost::composer_mut`]).

use std::collections::BTreeMap;

use aiden_composer_core::ask_user_question::{
    AskUserQuestionAnswer, AskUserQuestionPrompt, AskUserQuestionResponse, recommended_ask_user_answers,
};
use aiden_protocol::Attachment;
use rune::TextEdit;

/// The workspace picker's state.
#[derive(Debug, Clone, Default)]
pub struct PickerState {
    /// The popover is open.
    pub open: bool,
    /// The search field.
    pub query: TextEdit,
    /// "All workspaces (N)" was chosen.
    pub expanded: bool,
    /// The row the keys are on.
    pub highlighted: usize,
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

/// Everything the composer view keeps.
#[derive(Debug, Clone, Default)]
pub struct ComposerState {
    /// The message box.
    pub edit: TextEdit,
    /// Attachments staged for the next send.
    pub attachments: Vec<Attachment>,
    /// The message box has focus.
    pub focused: bool,
    /// Files are dragged over the shell.
    pub drop_hover: bool,
    /// A send is in flight.
    pub sending: bool,
    /// The last send failed, and why.
    pub send_error: Option<String>,
    /// The slash palette.
    pub slash: SlashUi,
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
}
