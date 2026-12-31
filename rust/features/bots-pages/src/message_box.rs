//! A Bot's message box while another Bot's chat is open (`<Composer key={"bot:" + id}>` with
//! `composer-draft-store.ts`): each Bot keeps its own unsent words and files.

use crate::chat_pane::{BotChatAttachment, BotChatPaneState, BotPendingSend, failed_send_draft};

/// A message still on its way when the person left the chat.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OnItsWay {
    send: BotPendingSend,
    identity: String,
    attachments: Vec<BotChatAttachment>,
}

/// What a person left in one Bot's message box.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotMessageBox {
    pub text: String,
    pub attachments: Vec<BotChatAttachment>,
    on_their_way: Vec<OnItsWay>,
    /// The refused message, so the same words sent again count as the same message.
    refused: Option<(String, String, String)>,
}

impl BotMessageBox {
    /// A box that holds only `text`.
    pub fn with_text(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    /// Nothing typed, nothing attached and nothing on its way.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.attachments.is_empty() && self.on_their_way.is_empty()
    }

    /// The words that would be lost with the app: what is in the box, or a message not taken yet.
    pub fn unsent_words(&self) -> &str {
        match self.on_their_way.last() {
            Some(sent) if self.text.is_empty() => &sent.send.text,
            _ => &self.text,
        }
    }

    /// The files that would be lost with the app, told like [`Self::unsent_words`].
    pub fn unsent_files(&self) -> &[BotChatAttachment] {
        match self.on_their_way.last() {
            Some(sent) if self.text.is_empty() && self.attachments.is_empty() => &sent.attachments,
            _ => &self.attachments,
        }
    }

    /// The answer to a message sent before the person left. A refused one comes back, before
    /// anything already waiting in the box. False for a message this box does not know.
    pub fn settle(&mut self, request_id: &str, refused: bool) -> bool {
        let Some(at) = self.on_their_way.iter().position(|sent| sent.send.request_id == request_id) else {
            return false;
        };
        let sent = self.on_their_way.remove(at);
        if refused {
            self.text = failed_send_draft(&sent.send.text, &self.text);
            self.attachments.splice(0..0, sent.attachments);
            self.refused = Some((sent.send.text, sent.identity, request_id.to_owned()));
        }
        true
    }
}

impl BotChatPaneState {
    /// [`BotMessageBox::unsent_words`] of the open chat.
    pub fn unsent_words(&self) -> &str {
        match self.pending_sends.iter().rfind(|send| !send.accepted) {
            Some(sent) if self.draft.is_empty() => &sent.text,
            _ => &self.draft,
        }
    }

    /// [`BotMessageBox::unsent_files`] of the open chat.
    pub fn unsent_files(&self) -> &[BotChatAttachment] {
        let sent = self.pending_sends.iter().rfind(|send| !send.accepted);
        match sent.and_then(|send| self.sending_attachments.get(&send.request_id)) {
            Some(files) if self.draft.is_empty() && self.attachments.is_empty() => files,
            _ => &self.attachments,
        }
    }

    /// What this chat's box leaves behind when another Bot's chat opens.
    pub fn leave_message_box(&self) -> BotMessageBox {
        let on_their_way = self.pending_sends.iter().filter(|send| !send.accepted).map(|send| OnItsWay {
            send: send.clone(),
            identity: self
                .sending_identity
                .get(&send.request_id)
                .map_or_else(|| "photos:0:".to_owned(), |sent| sent.0.clone()),
            attachments: self.sending_attachments.get(&send.request_id).cloned().unwrap_or_default(),
        });
        BotMessageBox {
            text: self.draft.clone(),
            attachments: self.attachments.clone(),
            on_their_way: on_their_way.collect(),
            refused: self.unsettled_send.clone(),
        }
    }

    /// Puts back what was left in this Bot's box.
    pub fn return_message_box(&mut self, left: BotMessageBox) {
        self.draft = left.text;
        self.clear_attachments();
        for attachment in left.attachments {
            self.add_attachment(attachment);
        }
        self.unsettled_send = left.refused;
        for OnItsWay { send, identity, attachments } in left.on_their_way {
            let names = attachments.iter().map(|attachment| attachment.name.clone()).collect();
            self.sending_identity.insert(send.request_id.clone(), (identity, attachments.len(), names));
            self.sending_attachments.insert(send.request_id.clone(), attachments);
            self.pending_sends.push(send);
        }
    }
}
