//! Operator menus, `/steer`, and the durable Bot stop fence.

use aiden_shared::generation_thinking::GENERATION_THINKING_LEVELS;
use serde_json::json;

use super::{CoreError, DurableBotSessionState, Inner, Route, TelegramRunInputRequest, TelegramRunInputResult};
use crate::bot_api::{
    EditMessageTextParams, SendMessageParams, TelegramInlineKeyboardButton, TelegramInlineKeyboardMarkup,
    TelegramMessage,
};
use crate::bot_reply_outbox::BotSessionStateKind;
use crate::controls::{
    TelegramControlStatus, TelegramRenderedMenu, TelegramSettingsMenuOptions, build_durable_bot_queue_menu,
    build_main_menu, build_model_menu, build_queue_menu, build_settings_menu, build_status_text, build_thinking_menu,
    build_workspace_menu, escape_html,
};
use crate::queue::{QueuedTelegramTurn, TelegramBotBindingSnapshot};
use crate::types::TelegramAppSettings;
use aiden_shared::js::trim;

/// Longest text one run input may carry, in UTF-16 units (`MAX_RUN_INPUT_TEXT`).
const MAX_RUN_INPUT_TEXT: usize = 200_000;
const MODEL_PAGE_SIZE: usize = 6;
const NOT_ACCEPTING_GUIDANCE: &str =
    "No response here is accepting guidance right now. Send a message, or use /queue to save a follow-up.";

pub(super) fn settings_menu(settings: &TelegramAppSettings) -> TelegramRenderedMenu {
    build_settings_menu(&TelegramSettingsMenuOptions {
        draft_previews: settings.telegram_draft_previews.unwrap_or(false),
        activity: settings.telegram_activity,
        rendering: settings.telegram_rendering,
        voice_mode: settings.telegram_voice_mode,
    })
}

fn chosen_provider(settings: &TelegramAppSettings) -> Option<&str> {
    settings.telegram_provider_id.as_deref().or(settings.last_provider_id.as_deref())
}

fn chosen_model(settings: &TelegramAppSettings) -> Option<&str> {
    settings.telegram_model.as_deref().or(settings.last_model.as_deref())
}

fn thinking_level(settings: &TelegramAppSettings) -> &str {
    settings.telegram_thinking_level.as_deref().unwrap_or("medium")
}

/// What `/status` says about a durable Bot session.
fn durable_status_label(state: Option<&DurableBotSessionState>) -> &'static str {
    match state.map(|state| state.kind) {
        None => "durable session",
        Some(BotSessionStateKind::Running) => "working",
        Some(BotSessionStateKind::Paused) => "paused",
        Some(BotSessionStateKind::Interrupted) => "interrupted (resume in Aiden)",
        Some(BotSessionStateKind::NeedsModel) => "needs model",
        Some(BotSessionStateKind::ModelError) => "model unavailable",
        Some(BotSessionStateKind::Unavailable) => "open in another window",
        Some(BotSessionStateKind::Idle) => "idle",
    }
}

impl DurableBotSessionState {
    fn running_submission(&self) -> Option<&str> {
        self.active_submission_id.as_deref().filter(|_| self.kind == BotSessionStateKind::Running)
    }
}

impl Inner {
    async fn control_status(
        &self,
        workspace_override: Option<String>,
        route: &Route<'_>,
    ) -> Result<TelegramControlStatus, CoreError> {
        let durable = route.binding.filter(|binding| self.is_durable_bot_route(Some(binding)));
        let (settings, models, workspaces, extension, bot_state) = tokio::try_join!(
            self.host.config().get_settings(),
            self.host.list_models(),
            self.host.list_workspaces(),
            self.host.extension_status(),
            async {
                match durable.filter(|_| self.host.has_bot_session()) {
                    Some(binding) => Ok(self.host.bot_session_state(&binding.bot_id).await.ok()),
                    None => Ok(None),
                }
            },
        )?;
        let (provider_id, model) = (chosen_provider(&settings), chosen_model(&settings));
        let choice = models
            .iter()
            .find(|choice| Some(choice.provider_id.as_str()) == provider_id && Some(choice.model.as_str()) == model);
        let workspace_id = route
            .binding
            .map(|binding| binding.workspace_id.clone())
            .or(workspace_override)
            .or_else(|| settings.telegram_workspace_id.clone())
            .filter(|id| !id.is_empty());
        let workspace_label = match &workspace_id {
            Some(id) => {
                workspaces.iter().find(|w| &w.id == id).map_or_else(|| "Unavailable".to_owned(), |w| w.name.clone())
            }
            None => "Assistant only".to_owned(),
        };
        let running = bot_state.as_ref().and_then(DurableBotSessionState::running_submission);
        let state = self.state();
        Ok(TelegramControlStatus {
            bot_username: state.bot_username.clone(),
            allowed_user_id: settings.telegram_allowed_user_id,
            provider_id: provider_id.map(str::to_owned),
            provider_label: choice.map(|choice| choice.provider_label.clone()),
            model: model.map(str::to_owned),
            thinking_level: thinking_level(&settings).to_owned(),
            queue_count: state.queued_count(route),
            active: if durable.is_some() {
                bot_state.as_ref().is_some_and(|state| state.kind == BotSessionStateKind::Running)
            } else {
                self.gates.busy() && state.active_input.as_ref().is_some_and(|turn| route.matches(turn))
            },
            status_label: durable.map(|_| durable_status_label(bot_state.as_ref()).to_owned()),
            durable_bot: durable.is_some(),
            active_submission_id: running.map(str::to_owned),
            workspace_label,
            last_error: state.last_error.clone(),
            extension_rows: extension.rows,
            extension_sections: extension.sections,
        })
    }

    pub(super) async fn render_control(
        &self,
        message: &TelegramMessage,
        text: String,
        markup: &TelegramInlineKeyboardMarkup,
        edit: bool,
    ) -> Result<(), CoreError> {
        if edit {
            self.host
                .api()
                .edit_message_text(EditMessageTextParams {
                    chat_id: message.chat.id,
                    message_id: message.message_id,
                    text,
                    parse_mode: Some("HTML".to_owned()),
                    reply_markup: Some(json!(markup)),
                    disable_preview: false,
                })
                .await?;
            return Ok(());
        }
        self.host
            .api()
            .send_message(SendMessageParams {
                chat_id: message.chat.id,
                thread_id: message.message_thread_id,
                text,
                parse_mode: Some("HTML".to_owned()),
                reply_markup: Some(json!(markup)),
                disable_preview: true,
            })
            .await?;
        Ok(())
    }

    pub(super) async fn render_menu(
        &self,
        message: &TelegramMessage,
        menu: TelegramRenderedMenu,
        edit: bool,
    ) -> Result<(), CoreError> {
        self.render_control(message, menu.text, &menu.markup, edit).await
    }

    pub(super) async fn open_main_menu(
        &self,
        message: &TelegramMessage,
        edit: bool,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Result<(), CoreError> {
        let thread_workspace_id = self.thread_workspace(message.message_thread_id).await?;
        let status = self.control_status(thread_workspace_id, &Route::of(message, binding)).await?;
        self.render_control(message, build_status_text(&status), &build_main_menu(&status), edit).await
    }

    pub(super) async fn open_model_menu(
        &self,
        message: &TelegramMessage,
        page: usize,
        edit: bool,
    ) -> Result<(), CoreError> {
        let (settings, models) = tokio::try_join!(self.host.config().get_settings(), self.host.list_models())?;
        let menu =
            build_model_menu(&models, chosen_provider(&settings), chosen_model(&settings), page, MODEL_PAGE_SIZE);
        self.render_menu(message, menu, edit).await
    }

    pub(super) async fn open_thinking_menu(&self, message: &TelegramMessage, edit: bool) -> Result<(), CoreError> {
        let (settings, models) = tokio::try_join!(self.host.config().get_settings(), self.host.list_models())?;
        let (provider_id, model) = (chosen_provider(&settings), chosen_model(&settings));
        let active = models
            .iter()
            .find(|choice| Some(choice.provider_id.as_str()) == provider_id && Some(choice.model.as_str()) == model);
        let supported: Vec<&str> = match active.filter(|choice| choice.reasoning) {
            Some(choice) => match choice.thinking_levels.as_deref().filter(|levels| !levels.is_empty()) {
                Some(levels) => levels.iter().map(String::as_str).collect(),
                None => GENERATION_THINKING_LEVELS.to_vec(),
            },
            None => vec!["off"],
        };
        self.render_menu(message, build_thinking_menu(thinking_level(&settings), &supported), edit).await
    }

    pub(super) async fn open_workspace_menu(
        &self,
        message: &TelegramMessage,
        edit: bool,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Result<(), CoreError> {
        let (settings, workspaces) = tokio::try_join!(self.host.config().get_settings(), self.host.list_workspaces())?;
        let fixed_workspace_id = match binding {
            Some(binding) => Some(binding.workspace_id.clone()),
            None => self.thread_workspace(message.message_thread_id).await?,
        };
        let Some(fixed_workspace_id) = fixed_workspace_id else {
            let menu = build_workspace_menu(&workspaces, settings.telegram_workspace_id.as_deref());
            return self.render_menu(message, menu, edit).await;
        };
        let folder = workspaces.iter().find(|workspace| workspace.id == fixed_workspace_id).map_or_else(
            || "an unavailable workspace".to_owned(),
            |workspace| {
                format!("<b>{}</b>\n<code>{}</code>", escape_html(&workspace.name), escape_html(&workspace.folder_path))
            },
        );
        let (title, subject, remedy) = match binding {
            Some(_) => ("Bot", "bot binding", "the binding from Bots"),
            None => ("Thread", "thread", "thread targets from Aiden Settings"),
        };
        let text =
            format!("<b>🗂 {title} workspace</b>\n\nThis {subject} is durably routed to {folder}. Change {remedy}.");
        let back = TelegramInlineKeyboardMarkup {
            inline_keyboard: vec![vec![TelegramInlineKeyboardButton {
                text: "⬆️ Main menu".to_owned(),
                callback_data: Some("menu:back".to_owned()),
                url: None,
                style: None,
            }]],
        };
        self.render_control(message, text, &back, edit).await
    }

    pub(super) async fn open_queue_menu(
        &self,
        message: &TelegramMessage,
        edit: bool,
        binding: Option<&TelegramBotBindingSnapshot>,
    ) -> Result<(), CoreError> {
        let route = Route::of(message, binding);
        let menu = if self.is_durable_bot_route(binding) {
            build_durable_bot_queue_menu(self.queued_count(&route))
        } else {
            let turns: Vec<QueuedTelegramTurn> =
                self.state().queue.list().into_iter().filter(|turn| route.matches(turn)).collect();
            build_queue_menu(&turns)
        };
        self.render_menu(message, menu, edit).await
    }

    /// `/steer`: add guidance to this route's running turn through main's shared
    /// run-input admission. It never aborts, queues, or retries; a receipt that
    /// main already committed is reported as saved history, not as a failure.
    pub(super) async fn steer_active_turn(&self, guidance: &str, route: &Route<'_>) {
        let text = self.steer_reply(guidance, route).await;
        self.say_quietly(route.chat_id, route.thread_id, text).await;
    }

    async fn steer_reply(&self, guidance: &str, route: &Route<'_>) -> &'static str {
        if self.is_durable_bot_route(route.binding) {
            return "Steering is unavailable on Bot-bound Telegram chats. Use /queue to send a follow-up instead.";
        }
        if trim(guidance).is_empty() {
            return "Use /steer followed by guidance for the running response.";
        }
        if guidance.encode_utf16().count() > MAX_RUN_INPUT_TEXT {
            return "That guidance is too long to steer. Use /queue to save it as a follow-up.";
        }
        let request = {
            let state = self.state();
            let on_route =
                self.gates.is_active() && state.active_input.as_ref().is_some_and(|turn| route.matches(turn));
            state.active_stream.clone().filter(|_| on_route).map(|stream| TelegramRunInputRequest {
                stream_id: stream.stream_id,
                chat_id: state.active_chat_id.clone(),
                mode: "steer".to_owned(),
                text: guidance.to_owned(),
                owner_document_id: stream.owner_document_id,
            })
        };
        let Some(request) = request.filter(|_| self.host.can_admit_run_input()) else {
            return NOT_ACCEPTING_GUIDANCE;
        };
        match self.host.admit_run_input(request).await {
            Err(cause) => {
                self.host.error("Telegram: steer admission outcome is unknown.", Some(&cause));
                "⚠️ Aiden couldn't confirm the guidance. Check the conversation before sending it again."
            }
            Ok(TelegramRunInputResult { admitted: true, .. }) => {
                "🧭 Guidance accepted. Aiden will read it at the next step."
            }
            Ok(TelegramRunInputResult { committed: true, .. }) => {
                "The response ended before reading your guidance, so it was saved to the conversation. Send a message to continue."
            }
            Ok(TelegramRunInputResult { reason, .. }) => match reason.as_deref() {
                Some("capacity") => {
                    "This response already has the maximum pending guidance. Use /queue to save a follow-up."
                }
                Some("cancelled") => {
                    "This response is stopping, so it can't take guidance. Use /queue to save a follow-up."
                }
                _ => NOT_ACCEPTING_GUIDANCE,
            },
        }
    }

    /// Stop a durable Bot session's running reply, fenced to the running submission
    /// observed when this Telegram Stop arrived (or encoded in a menu button) so an
    /// update replay or stale menu tap cannot stop a successor turn.
    pub(super) async fn stop_durable_bot_turn(
        &self,
        bot_id: &str,
        stop_identity: &str,
        explicit_submission_id: Option<&str>,
        cleared_albums: usize,
    ) -> Result<String, CoreError> {
        let plural = if cleared_albums == 1 { "" } else { "s" };
        let albums = match cleared_albums {
            0 => String::new(),
            count => format!(" Cleared {count} buffered album{plural}."),
        };
        if !self.host.has_bot_session() {
            return Ok(format!(
                "Stopping this Bot from Telegram is unavailable in this runtime. Stop it in Aiden instead.{albums}"
            ));
        }
        let stopped = format!("🛑 Stopped the Bot's active reply and withdrew any queued follow-ups.{albums}");
        let finished = format!("That Bot reply already finished.{albums}");

        let receipt = self.buttons.get_stop_target(stop_identity)?;
        let target = match &receipt {
            Some(receipt) => receipt.target_submission_id.clone(),
            None => {
                let target = match explicit_submission_id {
                    Some(id) => Some(id.to_owned()),
                    None => self.host.bot_session_state(bot_id).await?.running_submission().map(str::to_owned),
                };
                self.buttons.record_stop_target(stop_identity, target.clone(), false)?;
                target
            }
        };

        let current = self.host.bot_session_state(bot_id).await?;
        let waiting = match current.kind {
            BotSessionStateKind::Interrupted => Some(format!(
                "No Bot reply is running. An interrupted turn is waiting for Resume or Dismiss in Aiden.{albums}"
            )),
            BotSessionStateKind::Paused => Some(format!("This Bot is paused. Resume it in Aiden to continue.{albums}")),
            _ => None,
        };
        let Some(target) = target else {
            return Ok(waiting.unwrap_or_else(|| match cleared_albums {
                0 => "No Bot reply is running.".to_owned(),
                count => format!("🧹 Cleared {count} buffered album{plural}. No Bot reply is running."),
            }));
        };
        if receipt.is_some_and(|receipt| receipt.stopped) {
            return Ok(stopped);
        }
        if current.kind != BotSessionStateKind::Running {
            if explicit_submission_id.is_some() {
                return Ok(finished);
            }
            return Ok(waiting.unwrap_or_else(|| format!("No Bot reply is running.{albums}")));
        }
        if current.running_submission() != Some(target.as_str()) {
            return Ok(finished);
        }
        let after = self.host.bot_session_stop(bot_id, &target).await?;
        if after.kind == BotSessionStateKind::Running && after.running_submission() != Some(target.as_str()) {
            return Ok(finished);
        }
        self.buttons.record_stop_target(stop_identity, Some(target), true)?;
        Ok(stopped)
    }
}
