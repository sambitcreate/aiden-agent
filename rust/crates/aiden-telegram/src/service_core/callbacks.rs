//! Inline keyboard callbacks: assistant buttons and the operator menus.

use std::sync::Arc;

use super::{
    CoreError, Inner, Route, TelegramServiceExtensionContext, controls::settings_menu, telegram_bot_binding_key,
    telegram_compaction_callback,
};
use crate::bot_api::{TelegramButtonStyle, TelegramCallbackQuery, TelegramMessage};
use crate::bot_reply_outbox::BotWhenBusy;
use crate::controls::{build_queue_item_menu, confirmation_menu};
use crate::outbound::{TelegramButtonScope, mark_telegram_button_selected};
use crate::queue::{QueueLane, QueuedTelegramTurn, TelegramBotBindingSnapshot};
use crate::telegram_turn::telegram_chat_id;
use crate::types::{
    PatchField, TelegramActivityLevel, TelegramRenderingMode, TelegramSettingsPatch, TelegramVoiceMode,
};
use aiden_shared::generation_thinking::GENERATION_THINKING_LEVELS;
use aiden_shared::js::locale_integer;

const CONTROL_GONE: &str = "This control is no longer available.";

/// `<prefix><digits>`; a number too large to hold stays out of range.
fn number_after(data: &str, prefix: &str) -> Option<u64> {
    let digits = data.strip_prefix(prefix)?;
    let numeric = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    numeric.then(|| digits.parse().unwrap_or(u64::MAX))
}

fn index_after(data: &str, prefix: &str) -> Option<usize> {
    number_after(data, prefix).map(|number| usize::try_from(number).unwrap_or(usize::MAX))
}

/// The text after `<action>:`, or an empty target for the bare action.
fn target_of<'a>(data: &'a str, action: &str) -> Option<Option<&'a str>> {
    let rest = data.strip_prefix(action)?;
    if rest.is_empty() {
        return Some(None);
    }
    rest.strip_prefix(':').map(|target| Some(target).filter(|target| !target.is_empty()))
}

/// How a handled control answers its callback query.
enum Answered {
    Plain,
    With(&'static str),
    /// The control was replaced by a fresh menu; TypeScript leaves the query unanswered too.
    No,
}

impl Inner {
    pub(super) async fn handle_callback(
        self: &Arc<Self>,
        callback: &TelegramCallbackQuery,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Result<(), CoreError> {
        let data = callback.data.as_deref().unwrap_or_default();
        let Some(message) = &callback.message else {
            self.answer(&callback.id, Some(CONTROL_GONE)).await?;
            return Ok(());
        };
        if data.starts_with("tgbtn:") {
            return self.handle_assistant_button(callback, message, data, binding).await;
        }
        let outcome = match self.handle_control(callback, message, data, binding).await {
            Ok(Answered::Plain) => self.answer(&callback.id, None).await.map_err(CoreError::from),
            Ok(Answered::With(text)) => self.answer(&callback.id, Some(text)).await.map_err(CoreError::from),
            Ok(Answered::No) => Ok(()),
            Err(cause) => Err(cause),
        };
        if let Err(cause) = outcome {
            let text = cause.to_string();
            self.answer_quietly(&callback.id, &text).await;
            self.say_quietly(message.chat.id, message.message_thread_id, format!("⚠️ {text}")).await;
        }
        Ok(())
    }

    /// An assistant-authored button: run its prompt once, for its owner, in its own message.
    async fn handle_assistant_button(
        self: &Arc<Self>,
        callback: &TelegramCallbackQuery,
        message: &TelegramMessage,
        token: &str,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Result<(), CoreError> {
        let (chat_id, thread_id) = (message.chat.id, message.message_thread_id);
        let scope = TelegramButtonScope {
            profile: Some(self.host.profile().to_owned()),
            chat_id,
            thread_id,
            owner_user_id: callback.from.id,
            message_id: Some(message.message_id),
            binding_key: Some(telegram_bot_binding_key(binding)),
        };
        let Some(prepared) = self.buttons.prepare_callback(&callback.id, token, &scope)? else {
            self.answer_quietly(&callback.id, "This action has expired.").await;
            return Ok(());
        };
        let action = prepared.action;
        let turn = QueuedTelegramTurn {
            thread_id,
            owner_user_id: callback.from.id,
            from_username: callback.from.username.clone(),
            binding: binding.cloned(),
            ..QueuedTelegramTurn::simple(QueueLane::Priority, action.prompt.clone(), chat_id)
        };
        if self.is_durable_bot_route(binding) {
            // Admission errors reach the poll loop, so transient failures back off and
            // retry, and an admitted turn without a reply row stays unskippable.
            let turn = QueuedTelegramTurn { source_message_id: Some(message.message_id), ..turn };
            self.admit_bot_turn(&turn, Some(BotWhenBusy::FollowUp), Some(&callback.id)).await?;
        } else if !prepared.already_completed {
            let settings = self.host.config().get_settings().await?;
            let workspace_id = self.thread_workspace(thread_id).await?.or(settings.telegram_workspace_id);
            self.enqueue_prompt(QueuedTelegramTurn { workspace_id, ..turn }, true).await?;
        }
        if let Err(cause) = self.buttons.complete_callback(&callback.id, token) {
            self.host.warn(&format!("Telegram button completion state could not be saved: {cause}"));
        }
        let style = action.selected_style.unwrap_or(TelegramButtonStyle::Primary);
        let selected =
            message.reply_markup.as_ref().and_then(|markup| mark_telegram_button_selected(markup, token, style));
        if let Some(markup) = selected {
            let _cosmetic = self.host.api().edit_message_reply_markup(chat_id, message.message_id, Some(markup)).await;
        }
        let _cosmetic = self.answer(&callback.id, Some(&action.label)).await;
        Ok(())
    }

    async fn save_settings_choice(
        &self,
        message: &TelegramMessage,
        patch: TelegramSettingsPatch,
    ) -> Result<Answered, CoreError> {
        let updated = self.host.config().set_settings(patch).await?;
        self.render_menu(message, settings_menu(&updated), true).await?;
        Ok(Answered::Plain)
    }

    async fn handle_control(
        self: &Arc<Self>,
        callback: &TelegramCallbackQuery,
        message: &TelegramMessage,
        data: &str,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Result<Answered, CoreError> {
        let route = Route::of(message, binding);
        let (chat_id, thread_id) = (route.chat_id, route.thread_id);
        let config = self.host.config();
        match data {
            "noop" => return Ok(Answered::Plain),
            "menu:back" => self.open_main_menu(message, true, binding).await?,
            "menu:model" => self.open_model_menu(message, 0, true).await?,
            "menu:thinking" => self.open_thinking_menu(message, true).await?,
            "menu:queue" => self.open_queue_menu(message, true, binding).await?,
            "menu:workspace" => self.open_workspace_menu(message, true, binding).await?,
            "menu:settings" => {
                let settings = config.get_settings().await?;
                self.render_menu(message, settings_menu(&settings), true).await?;
            }
            "settings:drafts:toggle" => {
                let enabled = config.get_settings().await?.telegram_draft_previews.unwrap_or(false);
                let patch = TelegramSettingsPatch {
                    telegram_draft_previews: Some(!enabled),
                    ..TelegramSettingsPatch::default()
                };
                return self.save_settings_choice(message, patch).await;
            }
            "settings:activity:next" => {
                use TelegramActivityLevel::{Quiet, Thinking, Tools, Verbose};
                let next = match config.get_settings().await?.telegram_activity.unwrap_or(Quiet) {
                    Quiet => Thinking,
                    Thinking => Tools,
                    Tools => Verbose,
                    Verbose => Quiet,
                };
                let patch = TelegramSettingsPatch { telegram_activity: Some(next), ..TelegramSettingsPatch::default() };
                return self.save_settings_choice(message, patch).await;
            }
            "settings:rendering:toggle" => {
                let next = match config.get_settings().await?.telegram_rendering {
                    Some(TelegramRenderingMode::Html) => TelegramRenderingMode::Rich,
                    _ => TelegramRenderingMode::Html,
                };
                let patch =
                    TelegramSettingsPatch { telegram_rendering: Some(next), ..TelegramSettingsPatch::default() };
                return self.save_settings_choice(message, patch).await;
            }
            "settings:voice:next" => {
                use TelegramVoiceMode::{Always, Hidden, Mirror};
                let next = match config.get_settings().await?.telegram_voice_mode.unwrap_or(Hidden) {
                    Hidden => Mirror,
                    Mirror => Always,
                    Always => Hidden,
                };
                let patch =
                    TelegramSettingsPatch { telegram_voice_mode: Some(next), ..TelegramSettingsPatch::default() };
                return self.save_settings_choice(message, patch).await;
            }
            "compact:ask" => {
                let menu =
                    confirmation_menu("Compact the current Aiden session?", &telegram_compaction_callback(binding));
                self.render_menu(message, menu, true).await?;
            }
            "turn:next" if self.is_durable_bot_route(binding) => {
                self.say(chat_id, thread_id, "Next is unavailable on Bot-bound Telegram chats because stopping a Bot also withdraws queued follow-ups. Use /stop to stop the active reply.").await?;
            }
            "turn:next" => {
                let aborted = self.abort_current_turn(&route).await?;
                let text = if aborted { "⏭ Moving to the next queued prompt." } else { "No turn is active." };
                self.say(chat_id, thread_id, text).await?;
            }
            _ if data.starts_with("queue:") => return self.handle_queue_control(message, data, binding).await,
            _ if data.starts_with("ext:") => {
                let settings = config.get_settings().await?;
                let thread_workspace_id = self.thread_workspace(thread_id).await?;
                let context = TelegramServiceExtensionContext {
                    chat_id,
                    thread_id,
                    owner_user_id: callback.from.id,
                    workspace_id: binding
                        .map(|b| b.backing_workspace_id.clone())
                        .or(thread_workspace_id)
                        .or(settings.telegram_workspace_id),
                };
                let Some(reply) = self.host.handle_extension_callback(data, &context).await else {
                    return Ok(Answered::With(CONTROL_GONE));
                };
                if let Some(reply) = reply?.filter(|reply| !reply.is_empty()) {
                    self.say(chat_id, thread_id, reply).await?;
                }
            }
            _ => {
                if let Some(page) = index_after(data, "model:page:") {
                    self.open_model_menu(message, page, true).await?;
                } else if let Some(index) = index_after(data, "model:set:") {
                    self.choose_model(message, index, &route).await?;
                } else if let Some(level) = data.strip_prefix("thinking:set:") {
                    if !GENERATION_THINKING_LEVELS.contains(&level) {
                        return Err("Unknown thinking level.".into());
                    }
                    config
                        .set_settings(TelegramSettingsPatch {
                            telegram_thinking_level: PatchField::some(level.to_owned()),
                            ..TelegramSettingsPatch::default()
                        })
                        .await?;
                    self.open_main_menu(message, true, binding).await?;
                } else if let Some(selection) = data.strip_prefix("workspace:set:") {
                    self.choose_workspace(message, selection, &route).await?;
                } else if target_of(data, "compact:yes").is_some() {
                    self.compact(callback.from.id, message, data, binding).await?;
                } else if let Some(target) = target_of(data, "turn:abort") {
                    self.stop_from_menu(callback, message, target, binding, false).await?;
                } else if let Some(target) = target_of(data, "turn:stop") {
                    self.stop_from_menu(callback, message, target, binding, true).await?;
                } else {
                    return Ok(Answered::With(CONTROL_GONE));
                }
            }
        }
        Ok(Answered::Plain)
    }

    async fn handle_queue_control(
        &self,
        message: &TelegramMessage,
        data: &str,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Result<Answered, CoreError> {
        let route = Route::of(message, binding);
        let [item, priority, delete] =
            ["queue:item:", "queue:priority:", "queue:delete:"].map(|prefix| number_after(data, prefix));
        let known = item.or(priority).or(delete).is_some() || data == "queue:clear:ask" || data == "queue:clear:yes";
        if !known {
            return Ok(Answered::With(CONTROL_GONE));
        }
        if self.is_durable_bot_route(binding) {
            self.open_queue_menu(message, true, binding).await?;
            return Ok(Answered::With("Per-item queue editing is unavailable on durable Bot chats."));
        }
        if let Some(id) = item.or(priority) {
            let selected = {
                let mut state = self.state();
                let found = state.queue.find(id).filter(|turn| route.matches(turn)).cloned();
                match found {
                    Some(turn) if priority.is_some() => {
                        state.queue.set_priority(id, turn.lane != QueueLane::Priority);
                        state.queue.find(id).cloned()
                    }
                    found => found,
                }
            };
            let Some(turn) = selected else {
                self.open_queue_menu(message, true, binding).await?;
                return Ok(Answered::No);
            };
            self.render_menu(message, build_queue_item_menu(&turn), true).await?;
            return Ok(Answered::Plain);
        }
        if data == "queue:clear:ask" {
            let menu = confirmation_menu("Clear every queued prompt?", "queue:clear:yes");
            self.render_menu(message, menu, true).await?;
            return Ok(Answered::Plain);
        }
        if let Some(id) = delete {
            let mut state = self.state();
            if state.queue.find(id).is_some_and(|turn| route.matches(turn)) {
                state.queue.remove(id);
            }
        } else {
            self.clear_queued(&route);
        }
        self.open_queue_menu(message, true, binding).await?;
        Ok(Answered::Plain)
    }

    async fn choose_model(&self, message: &TelegramMessage, index: usize, route: &Route<'_>) -> Result<(), CoreError> {
        let models = self.host.list_models().await?;
        let Some(choice) = models.get(index) else {
            return Err("That model is no longer available.".into());
        };
        if self.gates.is_active() && !self.host.can_abort_chat() {
            return Err("Wait for the active turn to finish or abort it before switching models.".into());
        }
        match self.host.apply_model_selection(choice).await {
            Some(applied) => applied?,
            None => {
                self.host
                    .config()
                    .set_settings(TelegramSettingsPatch {
                        telegram_provider_id: PatchField::some(choice.provider_id.clone()),
                        telegram_model: PatchField::some(choice.model.clone()),
                        last_provider_id: PatchField::some(choice.provider_id.clone()),
                        last_model: PatchField::some(choice.model.clone()),
                        telegram_thinking_level: PatchField::Set((!choice.reasoning).then(|| "off".to_owned())),
                        ..TelegramSettingsPatch::default()
                    })
                    .await?;
            }
        }
        let continued = {
            let mut state = self.state();
            let active = state.active_input.clone().filter(|turn| self.gates.is_active() && route.matches(turn));
            match active {
                Some(turn) => {
                    let continuation = QueuedTelegramTurn {
                        id: None,
                        lane: QueueLane::Priority,
                        text: format!(
                            "Continue the interrupted task using {}/{}. Preserve the existing conversation context and do not repeat completed work.",
                            choice.provider_label, choice.model
                        ),
                        source_message_id: None,
                        source_media_group_id: None,
                        attachments: None,
                        ..turn
                    };
                    state.check_pending_capacity(&continuation, None, None)?;
                    state.queue.enqueue(continuation)?;
                    true
                }
                None => false,
            }
        };
        if continued {
            self.abort_current_turn(route).await?;
        }
        self.open_main_menu(message, true, route.binding).await
    }

    async fn choose_workspace(
        &self,
        message: &TelegramMessage,
        selection: &str,
        route: &Route<'_>,
    ) -> Result<(), CoreError> {
        if route.binding.is_some() {
            return Err("This bot's workspace is fixed. Rebind it from Bots to change workspace.".into());
        }
        if self.thread_workspace(route.thread_id).await?.is_some() {
            return Err("Thread workspace routing is fixed. Change thread targets from Aiden Settings.".into());
        }
        let workspace_id = if selection == "off" {
            None
        } else {
            let workspaces = self.host.list_workspaces().await?;
            let chosen = index_after(selection, "").and_then(|index| workspaces.into_iter().nth(index));
            let Some(workspace) = chosen else {
                return Err("That workspace is unavailable.".into());
            };
            Some(workspace.id)
        };
        let cleared = self.clear_queued(route);
        self.host
            .config()
            .set_settings(TelegramSettingsPatch {
                telegram_workspace_id: PatchField::Set(workspace_id),
                ..TelegramSettingsPatch::default()
            })
            .await?;
        self.open_main_menu(message, true, route.binding).await?;
        if cleared > 0 {
            self.say(
                route.chat_id,
                route.thread_id,
                format!("Cleared {cleared} queued prompt(s) because the workspace changed."),
            )
            .await?;
        }
        Ok(())
    }

    async fn compact(
        &self,
        owner_user_id: i64,
        message: &TelegramMessage,
        data: &str,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Result<(), CoreError> {
        if data != telegram_compaction_callback(binding) {
            return Err("This compaction confirmation has expired. Open /compact again.".into());
        }
        if self.gates.is_active() {
            return Err("Wait for the active turn to finish or abort it first.".into());
        }
        let settings = self.host.config().get_settings().await?;
        let workspace_id = self.thread_workspace(message.message_thread_id).await?.or(settings.telegram_workspace_id);
        let session_chat_id = binding.map_or_else(
            || telegram_chat_id(owner_user_id, workspace_id.as_deref(), Some(self.host.profile())),
            |binding| binding.backing_chat_id.clone(),
        );
        let Some(result) = self.host.compact_chat(&session_chat_id).await else {
            return Err("Manual compaction is unavailable in this runtime.".into());
        };
        let result = result?;
        let text = if result.compacted {
            let from = result.tokens_before.filter(|tokens| *tokens > 0).map_or_else(String::new, |tokens| {
                #[allow(clippy::cast_precision_loss)]
                let tokens = locale_integer(tokens as f64);
                format!(" from about {tokens} tokens")
            });
            format!("🗜 Session compacted{from}.")
        } else {
            format!("⚠️ {}", result.error.as_deref().unwrap_or("Compaction did not run."))
        };
        self.say(message.chat.id, None, text).await?;
        self.open_main_menu(message, true, binding).await
    }

    /// The menu's Abort (the queue survives) and Stop (it does not).
    async fn stop_from_menu(
        &self,
        callback: &TelegramCallbackQuery,
        message: &TelegramMessage,
        submission_id: Option<&str>,
        binding: Option<&TelegramBotBindingSnapshot>,
        clear_queue: bool,
    ) -> Result<(), CoreError> {
        let route = Route::of(message, binding);
        let (chat_id, thread_id) = (route.chat_id, route.thread_id);
        let cleared = if clear_queue { self.clear_queued(&route) } else { 0 };
        if let Some(binding) = binding.filter(|binding| self.is_durable_bot_route(Some(binding))) {
            let identity = format!("cb:{}:{chat_id}:{}:{}", binding.bot_id, thread_id.unwrap_or(0), callback.id);
            let text = self.stop_durable_bot_turn(&binding.bot_id, &identity, submission_id, cleared).await?;
            self.say_quietly(chat_id, thread_id, text).await;
            let _cosmetic = self.open_main_menu(message, true, Some(binding)).await;
            return Ok(());
        }
        let aborted = self.abort_current_turn(&route).await?;
        let text = match (clear_queue, aborted) {
            (true, true) => format!("🛑 Active turn aborted. Cleared {cleared} queued prompt(s)."),
            (true, false) => format!("🛑 Cleared {cleared} queued prompt(s)."),
            (false, true) => "⏹ Active turn aborted.".to_owned(),
            (false, false) => "No turn is active.".to_owned(),
        };
        self.say(chat_id, thread_id, text).await?;
        self.open_main_menu(message, true, binding).await
    }
}
