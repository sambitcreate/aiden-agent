//! Inbound updates: authorization, binding, commands, prompts, albums and reactions.

use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{
    AlbumTimer, CoreError, Inner, MAX_UPDATE_ATTEMPTS, MediaGroup, RetryingMediaGroup, Route, TelegramBotBindingLookup,
    TelegramServiceExtensionContext, TelegramServiceHost, retry_pause_ms, same_binding, telegram_bot_binding_key,
};
use crate::bot_api::{TelegramFile, TelegramMessageReactionUpdated, TelegramReactionTypeEmoji, TelegramUpdate};
use crate::bot_reply_outbox::{AdmitResult, BotInputAttachment, BotWhenBusy, TelegramBotMessage};
use crate::controls::command_name;
use crate::inbound::{StoreInboundFileInput, TelegramInboundDeps, TranscribeAudioInput, normalize_telegram_inbound};
use crate::markdown::slice_utf16_prefix;
use crate::queue::{QueuedTelegramTurn, TelegramBotBindingSnapshot, classify_message};
use crate::types::{PatchField, TelegramSettingsPatch};
use aiden_shared::js::trim;

const ATTACHMENT_ONLY_PROMPT: &str = "Please review the attached file.";
const ALREADY_QUEUED: &str = "This message is already queued; its saved text is unchanged. Use /queue to manage it.";
const EDIT_NOT_QUEUED: &str = "This command edit was not sent because the original message is not queued.";
const PROMOTING_REACTIONS: &[&str] = &["👍", "⚡", "❤", "🕊", "🔥"];
const REMOVING_REACTIONS: &[&str] = &["👎", "👻", "💔", "💩", "🗑"];
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

struct InboundDeps<'a> {
    host: &'a dyn TelegramServiceHost,
    workspace_id: Option<&'a str>,
    bot_id: Option<&'a str>,
}

#[async_trait]
impl TelegramInboundDeps for InboundDeps<'_> {
    async fn download_file(&self, file_id: &str) -> Result<(TelegramFile, Vec<u8>), String> {
        self.host.api().download_file(file_id).await.map_err(|e| e.to_string())
    }
    async fn transcribe_audio(&self, input: TranscribeAudioInput) -> Option<Result<String, String>> {
        self.host.transcribe_audio(input).await
    }
    async fn store_file(&self, input: StoreInboundFileInput) -> Option<Result<String, String>> {
        self.host.store_inbound_file(input, self.workspace_id, self.bot_id).await
    }
}

fn joined(parts: [&str; 2]) -> String {
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn or_attachment_prompt(text: &str) -> String {
    if text.is_empty() { ATTACHMENT_ONLY_PROMPT.to_owned() } else { text.to_owned() }
}

/// The emoji of `type: "emoji"` reactions without their presentation selectors.
fn plain_emoji(reaction: &TelegramReactionTypeEmoji) -> String {
    reaction.emoji.replace(['\u{FE0E}', '\u{FE0F}'], "")
}

impl Inner {
    /// Resolve and freeze a route only after the private-chat and paired-owner
    /// gates have passed. The snapshot is then carried through queue admission;
    /// rebinding the same Telegram source cannot retarget accepted work.
    async fn resolve_binding(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        owner_user_id: i64,
    ) -> Result<Option<TelegramBotBindingSnapshot>, String> {
        let profile = self.host.profile().to_owned();
        let lookup = TelegramBotBindingLookup { profile: profile.clone(), chat_id, thread_id, owner_user_id };
        let Some(resolved) = self.host.resolve_bot_binding(lookup).await? else {
            return Ok(None);
        };
        let blank = |value: &str| trim(value).is_empty();
        if resolved.profile != profile
            || resolved.chat_id != chat_id
            || resolved.thread_id != thread_id
            || resolved.owner_user_id != owner_user_id
            || blank(&resolved.bot_id)
            || blank(&resolved.workspace_id)
            || blank(&resolved.backing_workspace_id)
            || blank(&resolved.backing_chat_id)
        {
            return Err("Telegram bot binding did not match the source chat exactly.".to_owned());
        }
        if resolved.enabled == Some(false) {
            return Err("This Telegram bot binding is disabled. Restore it from Bots to continue.".to_owned());
        }
        self.host.validate_bot_binding(&resolved).await?;
        Ok(Some(resolved))
    }

    async fn reject_binding(&self, chat_id: i64, thread_id: Option<i64>, cause: &str) {
        self.host.warn(&format!("Telegram bot binding rejected: {cause}"));
        self.say_quietly(chat_id, thread_id, format!("⚠️ {cause}")).await;
    }

    pub(super) async fn thread_workspace(&self, thread_id: Option<i64>) -> Result<Option<String>, String> {
        match thread_id {
            Some(thread_id) => self.host.resolve_thread_workspace(thread_id).await,
            None => Ok(None),
        }
    }

    pub(super) async fn handle_update(self: &Arc<Self>, update: &TelegramUpdate) -> Result<(), CoreError> {
        if let Some(reaction) = &update.message_reaction {
            return self.handle_reaction(reaction).await;
        }
        let callback = update.callback_query.as_ref();
        let message = update
            .message
            .as_ref()
            .or(update.edited_message.as_ref())
            .or_else(|| callback.and_then(|callback| callback.message.as_ref()));
        let from = update
            .message
            .as_ref()
            .and_then(|m| m.from.as_ref())
            .or_else(|| update.edited_message.as_ref().and_then(|m| m.from.as_ref()))
            .or_else(|| callback.map(|callback| &callback.from));
        let (Some(message), Some(from)) = (message, from) else {
            return Ok(());
        };
        let (chat_id, thread_id) = (message.chat.id, message.message_thread_id);

        self.host.info(&format!(
            "Telegram update {}: from={} ({}) chat={chat_id} type={} text=\"{}\"",
            update.update_id,
            from.id,
            from.username.as_deref().unwrap_or("no-username"),
            message.chat.chat_type,
            slice_utf16_prefix(message.text.as_deref().unwrap_or_default(), 80),
        ));

        // Restrict to private chats — group/supergroup messages are ignored.
        if message.chat.chat_type != "private" {
            return Ok(());
        }

        if let Err(cause) = self.host.assert_bot_binding_store_healthy().await {
            self.reject_binding(chat_id, thread_id, &cause).await;
            return Ok(());
        }

        // Authorization / pairing gate (checked before answering callbacks).
        let Some(allowed_user_id) = self.host.config().snapshot().await?.allowed_user_id else {
            // First non-bot user to message becomes the owner.
            if from.is_bot {
                return Ok(());
            }
            return self.pair(chat_id, from.id, callback.map(|callback| callback.id.as_str())).await;
        };

        // Only the paired owner is authorized.
        if from.id != allowed_user_id {
            self.host.warn(&format!("Telegram: unauthorized user {} ignored.", from.id));
            return Ok(());
        }

        let binding = match self.resolve_binding(chat_id, thread_id, from.id).await {
            Ok(binding) => binding,
            Err(cause) => {
                self.reject_binding(chat_id, thread_id, &cause).await;
                return Ok(());
            }
        };
        let binding = binding.as_ref();

        let settings = self.host.config().get_settings().await?;
        let thread_workspace_id = self.thread_workspace(thread_id).await?;
        let selected_workspace_id = binding
            .map(|b| b.backing_workspace_id.clone())
            .or_else(|| thread_workspace_id.clone())
            .or_else(|| settings.telegram_workspace_id.clone());

        let context = TelegramServiceExtensionContext {
            chat_id,
            thread_id,
            owner_user_id: from.id,
            workspace_id: selected_workspace_id.clone(),
        };
        if self.host.handle_extension_update(update, &context).await? {
            return Ok(());
        }

        if let Some(callback) = callback {
            return self.handle_callback(callback, binding).await;
        }

        // Control lane: commands are handled immediately (no LLM).
        let is_edited = update.edited_message.is_some();
        if let Some(raw) = message.text.as_deref().or(message.caption.as_deref()).filter(|raw| raw.starts_with('/')) {
            if is_edited {
                let command = command_name(raw);
                if command == "/steer" {
                    // Guidance may already be in the transcript; an edit never resends it.
                    self.say_quietly(
                        chat_id,
                        thread_id,
                        "Edited /steer commands are not sent. Send a new /steer message instead.",
                    )
                    .await;
                    return Ok(());
                }
                if ["/queue", "/continue", "/interrupt"].contains(&command.as_str()) {
                    if self.is_durable_bot_route(binding) {
                        self.say_quietly(
                            chat_id,
                            thread_id,
                            "Edited commands are not sent to this Bot. Send a new message instead.",
                        )
                        .await;
                    } else {
                        self.explain_unsent_edit(chat_id, thread_id, message.message_id, binding).await;
                    }
                    return Ok(());
                }
            }
            return self
                .handle_command(
                    trim(raw),
                    message,
                    selected_workspace_id.as_deref(),
                    thread_workspace_id.is_some(),
                    binding,
                    is_edited,
                )
                .await;
        }

        if settings.telegram_threaded_mode == Some(true)
            && thread_id.is_some()
            && thread_workspace_id.is_none()
            && binding.is_none()
        {
            self.say(
                chat_id,
                thread_id,
                "⚠️ This Telegram thread is not bound to a live Aiden workspace. Re-enable Private-chat threads in Aiden Settings to reconcile targets.",
            )
            .await?;
            return Ok(());
        }

        let deps = InboundDeps {
            host: self.host.as_ref(),
            workspace_id: selected_workspace_id.as_deref(),
            bot_id: binding.map(|b| b.bot_id.as_str()),
        };
        let inbound = normalize_telegram_inbound(&deps, message).await;
        let inbound = self.host.transform_inbound(inbound, message, &context).await?;
        for notice in &inbound.notices {
            self.say(chat_id, thread_id, format!("⚠️ {notice}")).await?;
        }
        if inbound.text.is_empty() && inbound.attachments.is_empty() {
            return Ok(());
        }

        if is_edited {
            let updated = {
                let mut state = self.state();
                let existing = state.queue.list().into_iter().find(|turn| {
                    turn.chat_id == chat_id
                        && turn.source_message_id == Some(message.message_id)
                        && same_binding(turn.binding.as_ref(), binding)
                });
                match existing.and_then(|turn| turn.id.map(|id| (id, turn))) {
                    Some((id, turn)) => {
                        let replacement = QueuedTelegramTurn {
                            text: or_attachment_prompt(&inbound.text),
                            attachments: Some(inbound.attachments),
                            ..turn
                        };
                        state.check_pending_capacity(&replacement, Some(id), None)?;
                        state.queue.replace(id, replacement)?;
                        true
                    }
                    None => false,
                }
            };
            if updated {
                self.say(chat_id, thread_id, "✏️ Updated the queued prompt.").await?;
            }
            return Ok(());
        }

        let turn = QueuedTelegramTurn {
            id: None,
            lane: classify_message(&inbound.text),
            dispatch_next: false,
            text: or_attachment_prompt(&inbound.text),
            skill_invocation: None,
            attachments: Some(inbound.attachments),
            chat_id,
            source_message_id: Some(message.message_id),
            source_media_group_id: message.media_group_id.clone(),
            thread_id,
            owner_user_id: from.id,
            from_username: from.username.clone(),
            workspace_id: selected_workspace_id,
            has_voice_input: inbound.has_voice_input,
            binding: binding.cloned(),
        };

        if let Some(group_id) = message.media_group_id.as_deref().filter(|id| !id.is_empty()) {
            let turn =
                QueuedTelegramTurn { workspace_id: thread_workspace_id.or(settings.telegram_workspace_id), ..turn };
            self.collect_album_item(group_id, turn, inbound.text)?;
            return Ok(());
        }
        if self.is_durable_bot_route(binding) {
            // Failing leaves the offset where it is, so Telegram redelivers.
            self.admit_bot_turn(&turn, None, None).await?;
            return Ok(());
        }
        self.enqueue_prompt(turn, true).await?;
        Ok(())
    }

    async fn pair(&self, chat_id: i64, owner_user_id: i64, callback_id: Option<&str>) -> Result<(), CoreError> {
        self.host
            .config()
            .set_settings(TelegramSettingsPatch {
                telegram_allowed_user_id: PatchField::some(owner_user_id),
                ..TelegramSettingsPatch::default()
            })
            .await?;
        // Answer any pending callback after pairing.
        if let Some(callback_id) = callback_id {
            self.answer(callback_id, None).await?;
        }
        self.say(
            chat_id,
            None,
            "✅ Telegram bridge paired with this account.\n\nSend any message and I'll respond. Use /stop to clear queued messages.",
        )
        .await?;
        let settings = self.host.config().get_settings().await?;
        let topics_enabled = self.state().bot_topics_enabled == Some(true);
        if settings.telegram_threaded_mode == Some(true) && !topics_enabled {
            self.say(
                chat_id,
                None,
                "⚠️ Private-chat threads require Threaded Mode to be enabled for this bot in @BotFather. Classic DM routing remains active.",
            )
            .await?;
        } else {
            self.provision_threads(chat_id).await;
        }
        Ok(())
    }

    /// Say what an edited command did to the prompt it once queued: nothing.
    pub(super) async fn explain_unsent_edit(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        message_id: i64,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) {
        let pending = self.state().queue.find_by_source(chat_id, message_id, thread_id, binding).is_some();
        self.say_quietly(chat_id, thread_id, if pending { ALREADY_QUEUED } else { EDIT_NOT_QUEUED }).await;
    }

    /// Add a prompt to the queue, with the workspace captured now: a later Settings or
    /// Telegram /workspace change must not retarget it. False when its message is already queued.
    pub(super) async fn enqueue_prompt(
        &self,
        turn: QueuedTelegramTurn,
        acknowledge_busy: bool,
    ) -> Result<bool, CoreError> {
        if self.is_durable_bot_route(turn.binding.as_ref()) {
            return Err(
                "Durable Bot turns must be admitted through botIngress, never the legacy Telegram queue.".into()
            );
        }
        let (chat_id, thread_id, dispatch_next) = (turn.chat_id, turn.thread_id, turn.dispatch_next);
        let busy = {
            let mut state = self.state();
            if let Some(message_id) = turn.source_message_id
                && state.queue.find_by_source(chat_id, message_id, thread_id, turn.binding.as_ref()).is_some()
            {
                return Ok(false);
            }
            state.check_pending_capacity(&turn, None, None)?;
            state.queue.enqueue(turn)?;
            self.gates.busy()
        };
        if acknowledge_busy && !dispatch_next && busy {
            // Admission already succeeded; a failed acknowledgement must not replay it.
            self.say_quietly(
                chat_id,
                thread_id,
                "⏳ Queued for the next turn. Use /queue to manage pending prompts or /stop to clear them.",
            )
            .await;
        }
        Ok(true)
    }

    pub(super) async fn say_already_queued(&self, chat_id: i64, thread_id: Option<i64>) {
        self.say_quietly(chat_id, thread_id, ALREADY_QUEUED).await;
    }

    /// Hand a Bot-bound message to the Bot's durable session.
    pub(super) async fn admit_bot_turn(
        self: &Arc<Self>,
        turn: &QueuedTelegramTurn,
        when_busy: Option<BotWhenBusy>,
        callback_query_id: Option<&str>,
    ) -> Result<AdmitResult, CoreError> {
        let Some(binding) = turn.binding.as_ref().filter(|_| self.host.has_bot_ingress()) else {
            return Err("Durable Bot admission requires an active Bot binding and botIngress.".into());
        };
        self.host.validate_bot_binding(binding).await?;
        let attachments = turn.attachments.as_deref().unwrap_or_default();
        let files = attachments.iter().filter(|attachment| attachment.kind == "text").filter_map(|file| {
            file.text.as_ref().map(|text| format!("<file name=\"{}\">\n{text}\n</file>", file.name))
        });
        let text = std::iter::once(turn.text.clone()).chain(files).collect::<Vec<_>>().join("\n\n");
        let images = attachments
            .iter()
            .filter(|attachment| attachment.kind == "image")
            .filter_map(|image| {
                image.data.clone().map(|data| BotInputAttachment { mime_type: image.mime_type.clone(), data })
            })
            .collect();
        let callback_query_id = callback_query_id.map(trim).filter(|id| !id.is_empty());
        if callback_query_id.is_none() && !turn.source_message_id.is_some_and(|id| (1..=MAX_SAFE_INTEGER).contains(&id))
        {
            return Err("Telegram Bot admission requires a positive source message ID or callback query ID.".into());
        }
        let admitted = self
            .host
            .admit_bot_message(TelegramBotMessage {
                bot_id: binding.bot_id.clone(),
                chat_id: turn.chat_id,
                thread_id: turn.thread_id,
                message_id: turn.source_message_id,
                callback_query_id: callback_query_id.map(str::to_owned),
                owner_user_id: turn.owner_user_id,
                text,
                when_busy,
                attachments: images,
            })
            .await?;
        // A paused Bot already answered with its one line; it is not typing.
        if !admitted.paused {
            let core = Arc::clone(self);
            let (chat_id, thread_id) = (turn.chat_id, turn.thread_id);
            tokio::spawn(async move {
                let _undelivered = core.host.api().send_chat_action(chat_id, "typing", thread_id).await;
            });
        }
        Ok(admitted)
    }

    /// Merge one album item into its pending or already queued prompt, or start collecting.
    fn collect_album_item(
        self: &Arc<Self>,
        group_id: &str,
        turn: QueuedTelegramTurn,
        text: String,
    ) -> Result<(), CoreError> {
        let thread = turn.thread_id.map_or_else(|| "dm".to_owned(), |id| id.to_string());
        let key = format!("{}:{thread}:{}:{group_id}", turn.chat_id, telegram_bot_binding_key(turn.binding.as_ref()));
        let mut state = self.state();

        if let Some(pending) = state.media_groups.get(&key) {
            let explicit_text = joined([&pending.explicit_text, &text]);
            let mut merged = pending.turn.clone();
            merged.text = or_attachment_prompt(&explicit_text);
            merged.attachments.get_or_insert_default().extend(turn.attachments.unwrap_or_default());
            state.check_pending_capacity(&merged, None, Some(&key))?;
            let id = state.next_id();
            let timer = self.schedule_album(&key, id);
            if let Some(pending) = state.media_groups.get_mut(&key) {
                pending.turn = merged;
                pending.explicit_text = explicit_text;
                std::mem::replace(&mut pending.timer, timer).cancel.cancel();
            }
            return Ok(());
        }

        let queued = state.queue.list().into_iter().find(|item| {
            item.chat_id == turn.chat_id
                && item.source_media_group_id.as_deref() == Some(group_id)
                && same_binding(item.binding.as_ref(), turn.binding.as_ref())
        });
        if let Some(mut replacement) = queued
            && let Some(id) = replacement.id
        {
            replacement.text = joined([&replacement.text, &text]);
            replacement.attachments.get_or_insert_default().extend(turn.attachments.unwrap_or_default());
            state.check_pending_capacity(&replacement, Some(id), None)?;
            state.queue.replace(id, replacement)?;
            return Ok(());
        }

        state.check_pending_capacity(&turn, None, None)?;
        let id = state.next_id();
        let timer = self.schedule_album(&key, id);
        state.media_groups.insert(key, MediaGroup { turn, explicit_text: text, timer });
        Ok(())
    }

    fn schedule_album(self: &Arc<Self>, key: &str, id: u64) -> AlbumTimer {
        let cancel = CancellationToken::new();
        let core = Arc::clone(self);
        let (key, cancelled) = (key.to_owned(), cancel.clone());
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = cancelled.cancelled() => {}
                () = core.host.debounce(core.host.media_group_debounce_ms()) => core.finish_album(&key, id).await,
            }
        });
        AlbumTimer { id, cancel }
    }

    async fn finish_album(self: &Arc<Self>, key: &str, timer_id: u64) {
        let durable = self.host.has_bot_ingress();
        let refused = {
            let mut state = self.state();
            // A timer that fired while its album changed no longer speaks for it.
            if state.media_groups.get(key).is_none_or(|group| group.timer.id != timer_id) {
                return;
            }
            let Some(group) = state.media_groups.shift_remove(key) else {
                return;
            };
            let Some(session) = state.session.clone().filter(|_| state.started) else {
                return;
            };
            if durable && group.turn.binding.is_some() {
                let id = state.next_id();
                let cancel = session.child_token();
                state.retrying_media_groups.insert(
                    id,
                    RetryingMediaGroup { turn: group.turn.clone(), cancel: cancel.clone(), admitted: false },
                );
                let core = Arc::clone(self);
                tokio::spawn(async move { core.admit_album(id, group.turn, cancel).await });
                return;
            }
            let (chat_id, thread_id) = (group.turn.chat_id, group.turn.thread_id);
            state.queue.enqueue(group.turn).err().map(|cause| (chat_id, thread_id, cause.to_string()))
        };
        match refused {
            Some((chat_id, thread_id, text)) => self.say_quietly(chat_id, thread_id, text).await,
            None => self.try_dispatch(),
        }
    }

    /// Hand an album to its Bot. Its updates are already acknowledged, so the retries happen here.
    async fn admit_album(self: Arc<Self>, id: u64, turn: QueuedTelegramTurn, cancel: CancellationToken) {
        let _entry = AlbumAdmission { core: Arc::clone(&self), id };
        let mut attempts = 0;
        while !cancel.is_cancelled() {
            let Err(cause) = self.admit_bot_turn(&turn, None, None).await else {
                return;
            };
            if cancel.is_cancelled() {
                return;
            }
            attempts += 1;
            let admitted = {
                let mut state = self.state();
                state.retrying_media_groups.get_mut(&id).is_some_and(|entry| {
                    entry.admitted |= cause.is_admitted_unrecorded();
                    entry.admitted
                })
            };
            self.host.error("Telegram could not hand an album to its Bot.", Some(&cause.to_string()));
            if !admitted && (attempts >= MAX_UPDATE_ATTEMPTS || cause.is_terminal_bot_session()) {
                self.say_quietly(turn.chat_id, turn.thread_id, format!("⚠️ Error: {cause}")).await;
                return;
            }
            self.host.sleep(retry_pause_ms(attempts), cancel.clone()).await;
        }
    }

    async fn handle_reaction(&self, reaction: &TelegramMessageReactionUpdated) -> Result<(), CoreError> {
        let Some(from) = reaction.user.as_ref().filter(|user| !user.is_bot) else {
            return Ok(());
        };
        if reaction.chat.chat_type != "private" {
            return Ok(());
        }
        let (chat_id, thread_id) = (reaction.chat.id, reaction.message_thread_id);
        if let Err(cause) = self.host.assert_bot_binding_store_healthy().await {
            self.reject_binding(chat_id, thread_id, &cause).await;
            return Ok(());
        }
        if self.host.config().snapshot().await?.allowed_user_id != Some(from.id) {
            return Ok(());
        }
        let binding = match self.resolve_binding(chat_id, thread_id, from.id).await {
            Ok(binding) => binding,
            Err(cause) => {
                self.reject_binding(chat_id, thread_id, &cause).await;
                return Ok(());
            }
        };
        let settings = self.host.config().get_settings().await?;
        let thread_workspace_id = self.thread_workspace(thread_id).await?;
        let update = TelegramUpdate {
            update_id: 0,
            message: None,
            edited_message: None,
            callback_query: None,
            message_reaction: Some(reaction.clone()),
        };
        let context = TelegramServiceExtensionContext {
            chat_id,
            thread_id,
            owner_user_id: from.id,
            workspace_id: binding
                .as_ref()
                .map(|b| b.backing_workspace_id.clone())
                .or(thread_workspace_id)
                .or(settings.telegram_workspace_id),
        };
        if self.host.handle_extension_update(&update, &context).await? {
            return Ok(());
        }

        let old: Vec<String> = reaction.old_reaction.iter().map(plain_emoji).collect();
        let added: Vec<String> = reaction.new_reaction.iter().map(plain_emoji).filter(|e| !old.contains(e)).collect();
        let includes = |wanted: &[&str]| added.iter().any(|emoji| wanted.contains(&emoji.as_str()));
        let notice = {
            let mut state = self.state();
            let item = state.queue.find_by_source(chat_id, reaction.message_id, thread_id, binding.as_ref());
            let Some(id) = item.and_then(|turn| turn.id) else {
                return Ok(());
            };
            if includes(PROMOTING_REACTIONS) {
                state.queue.set_priority(id, true);
                "⚡ Queued prompt promoted."
            } else if includes(REMOVING_REACTIONS) {
                state.queue.remove(id);
                "🗑 Queued prompt removed."
            } else {
                return Ok(());
            }
        };
        self.say(chat_id, None, notice).await?;
        Ok(())
    }

    pub(super) fn queued_count(&self, route: &Route<'_>) -> usize {
        self.state().queued_count(route)
    }

    pub(super) fn clear_queued(&self, route: &Route<'_>) -> usize {
        self.state().clear_queued(route)
    }
}

/// Forgets an album's entry when its admission ends, however it ends.
struct AlbumAdmission {
    core: Arc<Inner>,
    id: u64,
}

impl Drop for AlbumAdmission {
    fn drop(&mut self) {
        self.core.state().retrying_media_groups.shift_remove(&self.id);
    }
}
