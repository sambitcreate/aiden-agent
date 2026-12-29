//! What a newer Aiden wrote into a chat that this build cannot read: message fields it does not
//! know, and attachments of a kind it does not know.
//!
//! The Electron app rebuilds every message from the fields it knows, and so does this one. When
//! one of them is older than the other, the first save by the older app would erase the rest
//! for good (a PDF, a Git checkpoint). So the store takes these parts aside when it reads a chat
//! and puts them back into the text it writes. They are never part of the chat it hands out:
//! nothing outside the store, so no model, phone, export or log, ever sees one.

use std::collections::HashMap;

use aiden_json::{Object, Value};
use aiden_shared::attachment_contract::{MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE};

use crate::images::is_image_sha256;
use crate::message_fields::{MAX_LEGACY_ATTACHMENT_INLINE_BYTES, is_unknown_attachment};

/// Every message field this build reads. One it finds malformed, or on the wrong role, is dropped
/// on purpose, as in TS.
const KNOWN_FIELDS: [&str; 26] = [
    "appPanels",
    "appProposals",
    "attachments",
    "content",
    "createdAt",
    "fromLeadChat",
    "grabbedElements",
    "hookBlocked",
    "htmlArtifactPlacements",
    "htmlArtifacts",
    "id",
    "imagePlacements",
    "inputSource",
    "model",
    "notice",
    "pi",
    "providerFailure",
    "reasoning",
    "role",
    "skill",
    "subagents",
    "timeline",
    "turnCheckpoint",
    "turnStats",
    "uiVisuals",
    "visualSnapshots",
];
/// Raw provider errors. The privacy migration removes them from a chat file; they don't come back.
const PRIVATE_FIELDS: [&str; 2] = ["diagnostics", "errorMessage"];
/// Unknown fields kept for one message, as JSON text.
const MAX_FIELD_BYTES: usize = MAX_ATTACHMENT_INLINE_BYTES as usize;
/// Unknown attachments kept for one message, as JSON text.
const MAX_ATTACHMENT_BYTES: usize = MAX_LEGACY_ATTACHMENT_INLINE_BYTES as usize;

/// One message's unknown parts.
#[derive(Clone, Default)]
struct MessageParts {
    fields: Object,
    /// Each with its place in the message's list.
    attachments: Vec<(usize, Value)>,
}

impl MessageParts {
    fn of(message: &Value) -> Self {
        let mut parts = Self::default();
        let Some(message) = message.as_object() else { return parts };
        let mut room = MAX_FIELD_BYTES;
        for (key, value) in message.iter() {
            let name: &str = key.as_ref();
            if KNOWN_FIELDS.binary_search(&name).is_ok() || PRIVATE_FIELDS.contains(&name) {
                continue;
            }
            if take_room(&mut room, value) {
                parts.fields.insert(key.clone(), value.clone());
            }
        }
        let mut room = MAX_ATTACHMENT_BYTES;
        for (index, attachment) in
            message.get("attachments").and_then(Value::as_array).into_iter().flatten().enumerate()
        {
            if parts.attachments.len() < MAX_ATTACHMENTS_PER_MESSAGE
                && is_unknown_attachment(attachment)
                && take_room(&mut room, attachment)
            {
                parts.attachments.push((index, attachment.clone()));
            }
        }
        parts
    }

    fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.attachments.is_empty()
    }
}

fn take_room(room: &mut usize, value: &Value) -> bool {
    let bytes = aiden_json::to_string(value).len();
    let fits = bytes <= *room;
    if fits {
        *room -= bytes;
    }
    fits
}

/// A message's id, and how many earlier messages have the same one.
type MessageKey = (String, usize);

fn keys(messages: &[Value]) -> impl Iterator<Item = MessageKey> + '_ {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    messages.iter().map(move |message| {
        let id = message.get("id").and_then(Value::as_str).unwrap_or_default();
        let before = seen.entry(id).or_default();
        let key = (id.to_owned(), *before);
        *before += 1;
        key
    })
}

/// The unknown parts of one chat file, by message.
pub(crate) struct UnknownParts(HashMap<MessageKey, MessageParts>);

impl UnknownParts {
    /// The unknown parts of messages just read from a chat file, if there are any.
    pub(crate) fn of(messages: &[Value]) -> Option<Self> {
        let parts: Vec<MessageParts> = messages.iter().map(MessageParts::of).collect();
        if parts.iter().all(MessageParts::is_empty) {
            return None;
        }
        Some(Self(keys(messages).zip(parts).filter(|(_, parts)| !parts.is_empty()).collect()))
    }

    /// The unknown attachments of each of `messages`, for a copy of them. The fields stay behind:
    /// a copy takes what a chat shows, and an unknown field may be a turn's private record.
    pub(crate) fn attachments_of(&self, messages: &[Value]) -> Vec<Vec<(usize, Value)>> {
        keys(messages).map(|key| self.0.get(&key).map(|parts| parts.attachments.clone()).unwrap_or_default()).collect()
    }

    /// Unknown attachments copied into new messages, by the new message's id.
    pub(crate) fn from_copied(copied: Vec<(String, Vec<(usize, Value)>)>) -> Option<Self> {
        let parts: HashMap<MessageKey, MessageParts> = copied
            .into_iter()
            .filter(|(_, attachments)| !attachments.is_empty())
            .map(|(id, attachments)| ((id, 0), MessageParts { fields: Object::new(), attachments }))
            .collect();
        (!parts.is_empty()).then_some(Self(parts))
    }

    /// Put the parts back into messages about to be written. `note_file` hears of every stored
    /// file they name.
    pub(crate) fn put_back(&self, messages: &mut [Value], note_file: &dyn Fn(&str)) {
        let keys: Vec<MessageKey> = keys(messages).collect();
        for (message, key) in messages.iter_mut().zip(&keys) {
            let (Some(parts), Some(message)) = (self.0.get(key), message.as_object_mut()) else { continue };
            for (name, value) in parts.fields.iter() {
                if !message.contains_key(name) {
                    message.insert(name.clone(), value.clone());
                    each_file(value, note_file);
                }
            }
            if parts.attachments.is_empty() {
                continue;
            }
            let mut list = message.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
            for (index, attachment) in &parts.attachments {
                list.insert((*index).min(list.len()), attachment.clone());
                each_file(attachment, note_file);
            }
            message.insert("attachments", Value::Array(list));
        }
    }
}

/// Every hash the image clean-up would read out of `value` in a chat file.
fn each_file(value: &Value, note_file: &dyn Fn(&str)) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| each_file(item, note_file)),
        Value::Object(object) => {
            for (key, value) in object.iter() {
                let name: &str = key.as_ref();
                match value.as_str() {
                    Some(hash) if name == "sha256" && is_image_sha256(hash) => note_file(hash),
                    _ => each_file(value, note_file),
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    #[test]
    fn known_fields_are_sorted_for_the_search() {
        assert!(KNOWN_FIELDS.is_sorted());
    }

    #[test]
    fn parts_go_back_to_their_own_message_when_ids_repeat() {
        let chat = json!([{ "id": "a" }, { "id": "a", "later": 1 }, { "later": 2 }, { "id": "b" }]);
        let messages = chat.as_array().cloned().unwrap_or_default();
        let parts = UnknownParts::of(&messages);
        let mut clean =
            json!([{ "id": "a" }, { "id": "a" }, {}, { "id": "b" }]).as_array().cloned().unwrap_or_default();
        if let Some(parts) = parts {
            parts.put_back(&mut clean, &|_| {});
        }
        assert_eq!(clean, messages);
        assert!(UnknownParts::of(&clean[..1]).is_none());
    }
}
