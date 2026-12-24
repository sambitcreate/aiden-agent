//! Messages a connector's app sends for the person.

use super::*;

impl BotChatPaneState {
    /// `appSend`: a message a connector's app asked to send, once the person confirmed it. It goes
    /// as the person's, waits while the Bot is busy, and leaves the composer alone.
    pub fn send_app_message(&mut self, text: &str) -> BotChatEffect {
        let identity = "photos:0:".to_owned();
        let request_id = self.send_request_id(text, &identity);
        self.sending_identity.insert(request_id.clone(), (identity, 0, Vec::new()));
        self.app_sends.insert(request_id.clone());
        self.echo_send(&request_id, text, self.is_running());
        self.content_changed();
        BotChatEffect::Send {
            bot_id: self.bot_id.clone(),
            text: text.to_owned(),
            request_id,
            when_busy: None,
            photos: 0,
        }
    }

    /// The same words and photos sent again after a failure replay under the first request id.
    pub(super) fn send_request_id(&mut self, text: &str, identity: &str) -> String {
        match self.unsettled_send.take() {
            Some((prev_text, prev_identity, prev_id)) if prev_text == text && prev_identity == identity => prev_id,
            _ => self.mint_uuid(),
        }
    }
}
