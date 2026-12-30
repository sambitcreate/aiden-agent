//! The files beside the chats that attachments name by hash: pictures and PDFs.

use aiden_json::{Object, Value};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use super::{ChatStore, Inner, Policy, Result, as_str, messages_of};
use crate::message_fields::node_base64_decode;

/// Whether a chat file keeps only this attachment's hash (`image` and `document`).
pub(super) fn has_stored_file(attachment: &Value) -> bool {
    matches!(attachment.get("kind").and_then(Value::as_str), Some("image" | "document"))
}

impl ChatStore {
    /// `get(id)`: the chat with every stored image's bytes read back. A PDF stays a reference: this
    /// app shows it as a file card and does not send it to a model.
    pub fn get(&self, id: &str) -> Result<Option<Object>> {
        self.get_with_files(id, &["image"])
    }

    /// [`Self::get`] for an export, or to send a message again: PDFs carry their bytes as well.
    pub fn get_with_all_files(&self, id: &str) -> Result<Option<Object>> {
        self.get_with_files(id, &["image", "document"])
    }

    fn get_with_files(&self, id: &str, kinds: &[&str]) -> Result<Option<Object>> {
        self.shared(&[id], false, |inner| {
            let mut chat = self.read_chat(inner, id, Policy::Owner)?;
            if let Some(messages) = chat.as_mut().and_then(|c| c.get_mut("messages")).and_then(Value::as_array_mut) {
                self.with_file_data(inner, messages, kinds);
            }
            Ok(chat)
        })
    }

    /// `withStoredImages`: the bytes of images and PDFs go to the image store before the chat that
    /// names them.
    pub(super) fn with_stored_images(&self, chat: &Object) -> Result<Option<Vec<Value>>> {
        let messages = messages_of(chat);
        let has_file =
            |m: &Value| m.get("attachments").and_then(Value::as_array).is_some_and(|a| a.iter().any(has_stored_file));
        if !messages.iter().any(has_file) {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(messages.len());
        for message in messages {
            if !has_file(message) {
                out.push(message.clone());
                continue;
            }
            let mut next = message.clone();
            if let Some(attachments) =
                next.as_object_mut().and_then(|m| m.get_mut("attachments")).and_then(Value::as_array_mut)
            {
                for attachment in attachments.iter_mut() {
                    if !has_stored_file(attachment) {
                        continue;
                    }
                    let Some(a) = attachment.as_object_mut() else { continue };
                    if let Some(data) = as_str(a, "data") {
                        // A new message's data is canonical (checked by `safe_stored_attachments`);
                        // a legacy inline image on disk decodes as Node's `Buffer.from` does.
                        let bytes = match STANDARD.decode(data) {
                            Ok(bytes) => bytes,
                            Err(_) => node_base64_decode(data),
                        };
                        let sha256 = self.images.put(&bytes)?;
                        let size = as_str(a, "mimeType")
                            .filter(|_| as_str(a, "kind") == Some("image"))
                            .and_then(|mime| crate::image_dimensions::image_pixel_size(mime, data));
                        a.remove("data");
                        a.remove("url");
                        a.insert("sha256", sha256.clone().into());
                        // `imagePixelSize`: stored once so every reader draws the same box.
                        if let Some((width, height)) = size {
                            a.insert("width", f64::from(width).into());
                            a.insert("height", f64::from(height).into());
                        }
                        self.sweeper.note_reference(&sha256);
                    } else {
                        a.remove("url");
                        if let Some(sha256) = as_str(a, "sha256") {
                            self.sweeper.note_reference(sha256);
                        }
                    }
                }
            }
            out.push(next);
        }
        Ok(Some(out))
    }

    /// Fill the bytes of every stored file of these kinds back in, in place (`withImageData`).
    fn with_file_data(&self, inner: &mut Inner, messages: &mut [Value], kinds: &[&str]) {
        for message in messages.iter_mut() {
            let message_id = message.get("id").and_then(Value::as_str).map(str::to_owned);
            let Some(attachments) =
                message.as_object_mut().and_then(|m| m.get_mut("attachments")).and_then(Value::as_array_mut)
            else {
                continue;
            };
            for attachment in attachments.iter_mut() {
                let Some(a) = attachment.as_object_mut() else { continue };
                if !as_str(a, "kind").is_some_and(|kind| kinds.contains(&kind)) || a.contains_key("data") {
                    continue;
                }
                let Some(sha256) = as_str(a, "sha256").map(str::to_owned) else { continue };
                let size = a.get("size").and_then(Value::as_f64).filter(|n| *n >= 0.0).map(|n| n as u64);
                let bytes = size.and_then(|size| self.images.read(&sha256, size).ok().flatten());
                let Some(bytes) = bytes else {
                    if inner.reported_missing_images.insert(sha256)
                        && let Some(signal) = &self.on_image_unavailable
                    {
                        signal();
                    }
                    continue;
                };
                if let (Some(message_id), Some(attachment_id)) =
                    (message_id.as_deref(), a.get("id").and_then(Value::as_str))
                {
                    inner.stored_image_refs.insert((message_id.to_owned(), attachment_id.to_owned()), sha256.clone());
                }
                a.insert("data", STANDARD.encode(bytes).into());
                for key in ["sha256", "width", "height"] {
                    a.remove(key);
                }
            }
        }
    }
}
