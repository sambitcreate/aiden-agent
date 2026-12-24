//! Chat reads that answer `304` before projecting or serializing the chat
//! (`getConditional`, `messagesWindowConditional`; contract revision 74).

use aiden_json::Value;
use aiden_remote_host::HostResult;
use aiden_remote_host::chats::{
    ChatReadInputs, bounded_scalar_prefix, chat_read_etag, chat_revision, messages_window_end, project_chat_at,
    project_messages_window_at,
};
use aiden_remote_proto::Capability;

use super::ChatService;
use crate::devices::Device;
use crate::http::{Negotiation, Reply, if_none_match_satisfied, not_modified, write_json_tagged};
use crate::router::{Request, negotiation};

/// What a conditional chat read answers.
#[derive(Debug, Clone, PartialEq)]
pub struct ConditionalRead {
    /// The read's weak `ETag`.
    pub etag: String,
    /// The projection, or `None` when the client already holds it.
    pub value: Option<Value>,
}

/// The reader's side of a conditional chat read.
#[derive(Debug, Clone, Default)]
pub struct ConditionalReader {
    /// The request's validators and encodings.
    pub negotiation: Negotiation,
    /// The device reads structured chat panels (`app-controls:read`).
    pub app_controls: bool,
    /// The device reads structured App Proposal cards (`app-proposals:read`).
    pub app_proposals: bool,
}

impl ConditionalReader {
    /// The reader behind `request`.
    pub(crate) fn new(request: &Request, device: &Device) -> Self {
        Self {
            negotiation: negotiation(request),
            app_controls: device.has(Capability::AppControlsRead),
            app_proposals: device.has(Capability::AppProposalsRead),
        }
    }

    /// The HTTP reply for `read`.
    pub(crate) fn reply(&self, read: ConditionalRead) -> HostResult<Reply> {
        let Some(mut value) = read.value else { return Ok(not_modified(read.etag)) };
        self.cards_as_text(&mut value);
        write_json_tagged(&self.negotiation, 200, &value, Some(read.etag))
    }

    /// `withAppPanelFallback`: a device gets the plain text of each card it did not negotiate
    /// (`app-controls:read`, `app-proposals:read`) after the message instead of the card.
    fn cards_as_text(&self, value: &mut Value) {
        let unread: Vec<&str> = [("appPanels", self.app_controls), ("appProposals", self.app_proposals)]
            .into_iter()
            .filter_map(|(field, read)| (!read).then_some(field))
            .collect();
        let messages = value.as_object_mut().and_then(|body| body.get_mut("messages")).and_then(Value::as_array_mut);
        for message in messages.into_iter().flatten().filter_map(Value::as_object_mut) {
            let cards: Vec<Value> = unread.iter().filter_map(|field| message.remove(field)).collect();
            if cards.is_empty() {
                continue;
            }
            let text = message.get("text").and_then(Value::as_str).unwrap_or_default();
            let cards = cards.iter().filter_map(Value::as_array).flatten();
            let fallbacks = cards.filter_map(|card| card.get("fallback")?.as_str());
            let joined: Vec<&str> = std::iter::once(text).chain(fallbacks).filter(|part| !part.is_empty()).collect();
            let joined = bounded_scalar_prefix(&joined.join("\n\n"), 200_000);
            message.insert("text", joined.into());
        }
    }

    fn inputs<'a>(&self, title_pending: bool, window: Option<(Option<&'a str>, u32)>) -> ChatReadInputs<'a> {
        ChatReadInputs { title_pending, window, app_controls: self.app_controls, app_proposals: self.app_proposals }
    }

    fn holds(&self, etag: &str) -> bool {
        if_none_match_satisfied(self.negotiation.if_none_match.as_deref(), etag)
    }
}

impl ChatService {
    /// `getConditional(chatId, options)`.
    pub fn get_conditional(&self, chat_id: &str, reader: &ConditionalReader) -> HostResult<ConditionalRead> {
        let chat = self.chat(chat_id)?;
        let title_pending = self.title_pending(chat_id);
        let revision = chat_revision(&chat);
        let etag = chat_read_etag(&chat, &revision, reader.inputs(title_pending, None));
        let value = if reader.holds(&etag) { None } else { Some(project_chat_at(&chat, title_pending, &revision)?) };
        Ok(ConditionalRead { etag, value })
    }

    /// `messagesWindowConditional(chatId, input, options)`. A `before` anchor that left the chat is
    /// refused even when the client's validator would match.
    pub fn messages_window_conditional(
        &self,
        chat_id: &str,
        before: Option<&str>,
        limit: u32,
        reader: &ConditionalReader,
    ) -> HostResult<ConditionalRead> {
        let chat = self.chat(chat_id)?;
        let end = messages_window_end(&chat, before)?;
        let title_pending = self.title_pending(chat_id);
        let revision = chat_revision(&chat);
        let etag = chat_read_etag(&chat, &revision, reader.inputs(title_pending, Some((before, limit))));
        let value = if reader.holds(&etag) {
            None
        } else {
            Some(project_messages_window_at(&chat, end, limit, title_pending, &revision)?)
        };
        Ok(ConditionalRead { etag, value })
    }
}
