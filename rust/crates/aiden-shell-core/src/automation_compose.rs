//! `renderer/lib/assistant-dock.ts`: the scheduled-task surface asks for an ordinary chat draft
//! without owning workspace or navigation state itself. The shell listens while its window is open
//! and starts the chat.

use std::collections::VecDeque;

/// `ASSISTANT_AUTOMATION_DRAFT`: a sentence the person finishes.
pub const ASSISTANT_AUTOMATION_DRAFT: &str = "Create an automation that ";

/// The requests between the scheduled surface and the shell. One nobody listens for is dropped,
/// like an event without a listener.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomationComposer {
    listening: bool,
    drafts: VecDeque<String>,
}

impl AutomationComposer {
    /// `onAssistantAutomationComposerRequested`.
    pub fn subscribe(&mut self) {
        self.listening = true;
    }

    /// The function `onAssistantAutomationComposerRequested` returns. Requests already taken in are
    /// still delivered.
    pub fn unsubscribe(&mut self) {
        self.listening = false;
    }

    /// `requestAssistantAutomationComposer`: `None` seeds [`ASSISTANT_AUTOMATION_DRAFT`].
    pub fn request(&mut self, draft: Option<String>) {
        if self.listening {
            self.drafts.push_back(draft.unwrap_or_else(|| ASSISTANT_AUTOMATION_DRAFT.to_owned()));
        }
    }

    /// The next draft to open a chat with.
    pub fn take(&mut self) -> Option<String> {
        self.drafts.pop_front()
    }
}
