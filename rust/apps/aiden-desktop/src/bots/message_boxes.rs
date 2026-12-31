//! Each Bot on this computer keeps its own unsent words and files (`<Composer chatId={"bot:" + id}>`
//! in `bot-chat-pane.tsx`). They are saved with those of every other chat
//! ([`crate::composer::drafts`]) and outlive a restart.

use std::collections::HashMap;

use aiden_composer_core::history::CLOSED_COMPOSER_HISTORY;
use aiden_feature_bots_pages::chat_pane::BotChatAttachment;
use aiden_feature_bots_pages::message_box::BotMessageBox;

use super::composer_sync::open_box;
use super::ui::{BotsUiState, DesktopBotsRoute};
use crate::app::App;

/// What the saved drafts call a Bot's chat, before the Bot's id.
pub(crate) const BOT_DRAFT: &str = "bot:";

/// The boxes of the Bots whose chat is not open, by their name in the saved drafts.
#[derive(Debug, Default)]
pub struct MessageBoxes(HashMap<String, BotMessageBox>);

fn draft_id(bot_id: &str) -> String {
    format!("{BOT_DRAFT}{bot_id}")
}

impl MessageBoxes {
    /// Puts back the words a Bot's box held when the app was last closed.
    pub(crate) fn restore(&mut self, draft_id: &str, text: &str) {
        self.0.insert(draft_id.to_owned(), BotMessageBox::with_text(text));
    }

    pub(crate) fn holds(&self, draft_id: &str) -> bool {
        self.0.contains_key(draft_id)
    }

    /// The words and files waiting in these boxes.
    pub(crate) fn unsent(&self) -> impl Iterator<Item = (&str, &str, &[BotChatAttachment])> {
        self.0.iter().map(|(id, left)| (id.as_str(), left.unsent_words(), left.unsent_files()))
    }

    /// The answer to a message sent to a Bot whose chat the person has left since.
    pub(super) fn settle(&mut self, bot_id: &str, request_id: &str, refused: bool) {
        if let Some(left) = self.0.get_mut(&draft_id(bot_id)) {
            left.settle(request_id, refused);
        }
    }

    /// A deleted Bot's words and files go with it.
    pub(super) fn forget(&mut self, bot_id: &str) {
        self.0.remove(&draft_id(bot_id));
    }
}

impl BotsUiState {
    /// The history on screen belongs to the open Bot's box.
    fn browses_history(&self) -> bool {
        let chat = &self.composer_history.chat;
        self.composer_history.state.open
            && matches!(chat, Some(DesktopBotsRoute::Bot { bot_id }) if *bot_id == self.chat_pane.bot_id)
    }

    /// Keeps the open Bot's box before another Bot's chat takes its place.
    pub(super) fn leave_box(&mut self) {
        let mut left = self.chat_pane.leave_message_box();
        if self.browses_history() {
            // A message that was only being looked at is nobody's draft.
            left.text.clone_from(&self.composer_history.state.saved_draft);
            self.composer_history.state = CLOSED_COMPOSER_HISTORY;
        }
        let id = draft_id(&self.chat_pane.bot_id);
        if left.is_empty() {
            self.message_boxes.0.remove(&id);
        } else {
            self.message_boxes.0.insert(id, left);
        }
    }

    /// Shows what was left in the box of the Bot whose chat just opened.
    pub(super) fn return_box(&mut self) {
        self.composer_slash_dismissed = None;
        if let Some(left) = self.message_boxes.0.remove(&draft_id(&self.chat_pane.bot_id)) {
            self.chat_pane.return_message_box(left);
        }
        self.chat_pane.sync_edits(&mut self.chat_edits);
        self.composer_mode_edit = rune::TextEdit::new(&self.chat_pane.draft);
    }
}

/// Files read at launch, for the box that `draft_id` names in the saved drafts.
pub(crate) fn receive_files(s: &mut App, draft_id: &str, mut files: Vec<BotChatAttachment>) {
    let ui = &mut s.bots_ui;
    if draft_id.strip_prefix(BOT_DRAFT) == Some(ui.chat_pane.bot_id.as_str()) {
        let added = std::mem::take(&mut ui.chat_pane.attachments);
        ui.chat_pane.clear_attachments();
        for file in files.into_iter().chain(added) {
            ui.chat_pane.add_attachment(file);
        }
        return;
    }
    let left = ui.message_boxes.0.entry(draft_id.to_owned()).or_default();
    files.append(&mut left.attachments);
    left.attachments = files;
}

/// The unsent words and files of the Bot chat that was opened last, with their name in the saved
/// drafts.
pub(crate) fn open_unsent(s: &App) -> Option<(String, &str, &[BotChatAttachment])> {
    let ui = &s.bots_ui;
    if ui.chat_pane.bot_id.is_empty() {
        return None;
    }
    let words = if ui.browses_history() { &ui.composer_history.state.saved_draft } else { ui.chat_pane.unsent_words() };
    Some((draft_id(&ui.chat_pane.bot_id), words, ui.chat_pane.unsent_files()))
}

/// The person types to a Bot of this computer: its chat is on screen, not one with an own box.
pub(crate) fn on_screen(s: &App) -> bool {
    matches!(open_box(s), Some(DesktopBotsRoute::Bot { .. }))
}
