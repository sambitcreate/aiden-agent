//! Messages to a paired computer's Bot whose chat the person left before the answer. `send` in
//! `remote-bot-chat-view.tsx` runs on after its view is gone, and `composer.tsx` puts a refused
//! message back in the draft of the chat it came from.

use std::collections::HashMap;

use aiden_feature_bots_pages::remote_bot_chat_view::{RemoteBotChatEffect, RemoteBotChatViewState};

use super::ui::{remote_bot_draft_key, save_remote_bot_draft, save_remote_bot_words, show_notices};
use crate::app::App;

/// What each closed chat still sends, by its name in the saved drafts.
#[derive(Debug, Default)]
pub struct LeftSends(HashMap<String, RemoteBotChatViewState>);

impl LeftSends {
    pub(super) fn keep(&mut self, draft_key: String, left: RemoteBotChatViewState) {
        self.0.insert(draft_key, left);
    }

    /// The chat is open again and takes its messages back.
    pub(super) fn take(&mut self, draft_key: &str) -> Option<RemoteBotChatViewState> {
        self.0.remove(draft_key)
    }

    fn take_sending(&mut self, key: &str) -> Option<RemoteBotChatViewState> {
        let draft_key = self.0.iter().find(|(_, left)| left.is_sending(key))?.0.clone();
        self.0.remove(&draft_key)
    }
}

/// Gives the answer to a step of the message `key` to the chat that sent it, open or not. False
/// when no chat waits for it.
pub(super) fn answered(
    app: &mut App,
    key: &str,
    refused: bool,
    queued_effects: &mut Vec<(u64, Vec<RemoteBotChatEffect>)>,
    apply: impl FnOnce(&mut RemoteBotChatViewState) -> Vec<RemoteBotChatEffect>,
) -> bool {
    if app.bots_ui.remote_bot.as_ref().is_some_and(|active| active.state.is_sending(key)) {
        if refused {
            super::composer_sync::before_remote_give_back(app);
        }
        if let Some(active) = &mut app.bots_ui.remote_bot {
            let effects = apply(&mut active.state);
            active.state.sync_edits(&mut active.edits);
            queued_effects.push((active.generation, effects));
        }
        super::ui::save_remote_draft(app);
        return true;
    }
    let Some(mut left) = app.bots_ui.left_sends.take_sending(key) else { return false };
    let draft_key = remote_bot_draft_key(&left.host_id, &left.bot_id);
    left.draft = app.bots_ui.remote_drafts.typed_text(&draft_key);
    if refused {
        // The message goes before what waits in the closed chat's box.
        left.attachments = app.bots_ui.remote_staged_attachments.remove(&draft_key).unwrap_or_default();
    }
    let effects = apply(&mut left);
    let now_ms = app.now();
    let bots = &mut app.bots_ui;
    if refused {
        save_remote_bot_draft(&mut bots.remote_drafts, &mut bots.remote_staged_attachments, &left, now_ms);
        left.attachments.clear();
    } else {
        save_remote_bot_words(&mut bots.remote_drafts, &left, now_ms);
    }
    left.draft.clear();
    show_notices(app, std::mem::take(&mut left.toasts));
    if !left.has_no_sends() {
        app.bots_ui.left_sends.keep(draft_key, left);
    }
    // A closed chat only sends: no answer to its steps asks for a generation.
    queued_effects.push((0, effects));
    true
}
