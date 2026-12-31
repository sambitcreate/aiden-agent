//! Messages on their way to a paired computer's Bot (`send` in `remote-bot-chat-view.tsx`). One whose
//! chat was left goes on: its photos go up, then the message, and a refused one comes back.

use super::*;

impl RemoteBotChatViewState {
    /// What goes on once the chat has left the screen: a state that holds only the messages without
    /// an answer yet. Nothing when there are none.
    pub fn leave_sends(&mut self) -> Option<Self> {
        if self.sends.is_empty() && self.unsettled_send.is_none() {
            return None;
        }
        let mut left = Self::new(&self.host_id, &self.host_name, &self.bot_id, &self.bot_name);
        // It follows no conversation.
        left.follower.stop();
        left.sends = std::mem::take(&mut self.sends);
        left.unsettled_send = self.unsettled_send.take();
        left.pending_sends = std::mem::take(&mut self.pending_sends);
        left.pending_sends.retain(|echo| left.sends.iter().any(|send| send.key == echo.request_id));
        Some(left)
    }

    /// Shows the messages the chat was left with, now that it is open again.
    pub fn return_sends(&mut self, left: Self) {
        self.sends = left.sends;
        self.unsettled_send = left.unsettled_send;
        self.pending_sends = left.pending_sends;
    }

    /// The words of the messages the paired computer has not taken yet, the oldest first.
    pub fn words_on_their_way(&self) -> Option<String> {
        let words: Vec<&str> = self.sends.iter().map(|send| send.draft.as_str()).filter(|w| !w.is_empty()).collect();
        (!words.is_empty()).then(|| words.join("\n\n"))
    }

    /// Nothing is left to wait for or to send again under its key.
    pub fn has_no_sends(&self) -> bool {
        self.sends.is_empty() && self.unsettled_send.is_none()
    }

    /// Sends the composer's words and files, or answers the hand-off card with them. An error is
    /// what to tell the person; the draft then stays.
    pub(super) fn send_draft(&mut self, queue: bool) -> Result<(), String> {
        if self.composer_blocked() {
            return Ok(());
        }
        if self.nothing_to_send() {
            return Ok(());
        }
        if let Some(handoff) = self.handoff().cloned() {
            return self.answer_handoff_with_note(&handoff);
        }
        if self.attachments.iter().any(|file| file.kind != "image" && file.kind != "text") {
            return Err("Bots take photos and text files for now.".to_owned());
        }
        if self.attachments.len() > MAX_ATTACHMENTS_PER_MESSAGE {
            return Err(format!("You can attach up to {MAX_ATTACHMENTS_PER_MESSAGE} files per message."));
        }
        let total_bytes =
            self.attachments.iter().fold(0usize, |acc, file| acc.saturating_add(estimate_attachment_bytes(file)));
        if total_bytes > MAX_ATTACHMENT_INLINE_BYTES {
            return Err("Attachments must total 16 MB or smaller.".to_owned());
        }
        let photo_count = self.attachments.iter().filter(|file| file.is_image()).count();
        if photo_count > 0 && !self.has_feature("bot-attachments-v1") {
            return Err(format!("Update Aiden on {} to send photos to {}.", self.host_name, self.bot_name));
        }
        if photo_count > MAX_REMOTE_BOT_PHOTOS {
            return Err(format!("You can send up to {MAX_REMOTE_BOT_PHOTOS} photos at a time."));
        }
        // Without the space around it (composer.tsx:3343).
        let draft = std::mem::take(&mut self.draft).trim().to_owned();
        let attachments = std::mem::take(&mut self.attachments);
        self.send(draft, attachments, queue);
        Ok(())
    }

    pub(super) fn send(&mut self, draft: String, attachments: Vec<RemoteBotAttachment>, queue: bool) {
        let files = attachments.iter().filter(|file| file.kind == "text" && !file.data.is_empty());
        let full_text = files.fold(draft.clone(), |text, file| format!("{text}\n\n{}:\n{}", file.name, file.data));
        let images: Vec<RemoteBotAttachment> = attachments.iter().filter(|file| file.is_image()).cloned().collect();
        // The same draft sent again replays the unsettled request as it was, even if the Bot has
        // started running since and the composer now queues it.
        let retry = self.unsettled_send.take().filter(|send| send.full_text == full_text && send.images == images);
        let replayed = retry.is_some();
        let (key, body) = match retry {
            Some(send) => (send.key, send.body),
            None => {
                let mut body = serde_json::json!({ "text": full_text });
                if queue && self.offers_queue() {
                    body["whenBusy"] = Value::String("queue".to_owned());
                }
                (Self::new_key(), body)
            }
        };
        let seen = self.snapshot().map(arrivals).unwrap_or_default().into_iter().map(|(id, _)| id).collect();
        self.pending_sends.push(RemotePendingSend {
            request_id: key.clone(),
            text: full_text.clone(),
            seen,
            at: self.now_ms,
            queued: self.running(),
            accepted_at: None,
        });
        let uploaded = if replayed { images.len() } else { 0 };
        self.sends.push(SendOnItsWay {
            key: key.clone(),
            draft,
            attachments,
            full_text,
            body,
            uploaded,
            attachment_ids: Vec::new(),
        });
        self.continue_send(&key);
    }

    /// The send's next step: each photo on its own, then the message.
    fn continue_send(&mut self, key: &str) {
        let Some(send) = self.sends.iter_mut().find(|send| send.key == key) else { return };
        let (host_id, resource_id) = (self.host_id.clone(), self.bot_id.clone());
        if let Some(image) = send.images().get(send.uploaded) {
            let body = serde_json::json!({
                "name": image.name, "mimeType": image.mime_type, "kind": "image", "data": image.data,
            });
            let send_key = key.to_owned();
            self.outbox.push(RemoteBotChatEffect::UploadAttachment { host_id, resource_id, send_key, body });
            return;
        }
        if !send.attachment_ids.is_empty() {
            send.body["attachmentIds"] = serde_json::json!(send.attachment_ids);
        }
        let body = send.body.clone();
        self.outbox.push(RemoteBotChatEffect::BotSend { host_id, resource_id, idempotency_key: key.to_owned(), body });
    }

    /// One photo reached the host, under the id it gave it.
    pub fn on_photo_uploaded(
        &mut self,
        send_key: &str,
        result: Result<Option<String>, RemoteCallError>,
    ) -> Vec<RemoteBotChatEffect> {
        match result {
            Ok(id) => {
                if let Some(send) = self.sends.iter_mut().find(|send| send.key == send_key) {
                    send.uploaded += 1;
                    send.attachment_ids.extend(id);
                }
                self.continue_send(send_key);
            }
            Err(error) => {
                self.give_back(send_key);
                self.toast_failure(&error, "Aiden couldn’t send that photo.");
            }
        }
        self.absorb(Vec::new())
    }

    /// Whether the send under `key` still waits for its answer, so a refusal gives its words back.
    pub fn is_sending(&self, key: &str) -> bool {
        self.sends.iter().any(|send| send.key == key)
    }

    /// The echo leaves, and the words and files go back in the composer, before anything added since.
    fn give_back(&mut self, key: &str) -> Option<SendOnItsWay> {
        self.pending_sends.retain(|send| send.request_id != key);
        let index = self.sends.iter().position(|send| send.key == key)?;
        let send = self.sends.remove(index);
        self.draft = failed_send_draft(&send.draft, &self.draft);
        let since = std::mem::replace(&mut self.attachments, send.attachments.clone());
        self.attachments.extend(since);
        Some(send)
    }

    pub fn on_send_result(&mut self, key: &str, result: Result<(), RemoteCallError>) -> Vec<RemoteBotChatEffect> {
        match result {
            Ok(()) => {
                self.sends.retain(|send| send.key != key);
                let now = self.now_ms;
                if let Some(echo) = self.pending_sends.iter_mut().find(|send| send.request_id == key) {
                    echo.accepted_at = Some(now);
                }
                self.reload_if_waiting();
            }
            Err(error) => {
                if let Some(send) = self.give_back(key)
                    && error.outcome_unknown()
                {
                    let images = send.images().into_iter().cloned().collect();
                    self.unsettled_send =
                        Some(UnsettledSend { full_text: send.full_text, images, key: send.key, body: send.body });
                }
                self.toast_failure(&error, &format!("Aiden couldn’t send to {}.", self.bot_name));
            }
        }
        self.absorb(Vec::new())
    }

    /// Answers the access card with `wait_id`. Another request may have taken its place since the card was
    /// drawn, and that one is not answered.
    pub(super) fn answer_access(&mut self, wait_id: String, choice: &str) {
        self.access_menu_open = false;
        let request = self.access_request().filter(|request| request.wait_id == wait_id).cloned();
        let Some(request) = request.filter(|_| !self.is_busy(RemoteBotOperation::Access)) else { return };
        self.answering_access = Some(request);
        self.started(RemoteBotOperation::Access);
        self.outbox.push(RemoteBotChatEffect::AnswerAccess {
            host_id: self.host_id.clone(),
            resource_id: self.bot_id.clone(),
            item_id: wait_id,
            idempotency_key: Self::new_key(),
            body: serde_json::json!({ "choice": choice }),
        });
    }
}
