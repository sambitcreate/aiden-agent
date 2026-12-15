//! Slash commands: the control lane that never reaches the model by itself.

use std::sync::Arc;

use super::{
    CoreError, Inner, Route, TELEGRAM_DURABLE_BOT_HELP_TEXT, TELEGRAM_HELP_TEXT, TelegramPromptCommand,
    TelegramServiceExtensionContext, controls::settings_menu, telegram_compaction_callback,
};
use crate::bot_api::TelegramMessage;
use crate::bot_reply_outbox::BotWhenBusy;
use crate::controls::{TelegramWorkspaceChoice, command_argument, command_name, confirmation_menu};
use crate::queue::{QueueLane, QueuedTelegramTurn, TelegramBotBindingSnapshot};
use crate::types::{PatchField, TelegramSettingsPatch};

/// The message a command came from and the route it acts on.
struct Command<'a> {
    message: &'a TelegramMessage,
    route: Route<'a>,
    argument: String,
    workspace_id: Option<&'a str>,
}

impl Command<'_> {
    fn owner_user_id(&self) -> i64 {
        self.message.from.as_ref().map_or(self.route.chat_id, |from| from.id)
    }

    fn turn(&self, lane: QueueLane, text: String) -> QueuedTelegramTurn {
        QueuedTelegramTurn {
            thread_id: self.route.thread_id,
            source_message_id: Some(self.message.message_id),
            owner_user_id: self.owner_user_id(),
            from_username: self.message.from.as_ref().and_then(|from| from.username.clone()),
            workspace_id: self.workspace_id.map(str::to_owned),
            binding: self.route.binding.cloned(),
            ..QueuedTelegramTurn::simple(lane, text, self.route.chat_id)
        }
    }
}

/// Pick a `/workspace` argument by menu position, id or exact name.
fn select_workspace<'a>(
    workspaces: &'a [TelegramWorkspaceChoice],
    selection: &str,
) -> Result<&'a TelegramWorkspaceChoice, String> {
    let matches: Vec<_> = workspaces.iter().filter(|w| w.id == selection || w.name == selection).collect();
    let numeric = selection.bytes().all(|b| b.is_ascii_digit());
    let position = numeric.then(|| selection.parse::<usize>().unwrap_or(usize::MAX)).and_then(|n| n.checked_sub(1));
    let chosen = match position {
        Some(index) => workspaces.get(index),
        None => matches.first().copied().filter(|_| matches.len() == 1),
    };
    chosen.ok_or_else(|| {
        if matches.len() > 1 {
            format!("More than one workspace is named \"{selection}\". Choose by number from /workspace.")
        } else {
            format!("Workspace \"{selection}\" was not found. Run /workspace to see configured folders.")
        }
    })
}

impl Inner {
    /// A confirmation of something already admitted: losing it must not repeat the prompt.
    async fn confirm(&self, command: &Command<'_>, text: &str) {
        self.say_quietly(command.route.chat_id, command.route.thread_id, text).await;
    }

    async fn reply(&self, command: &Command<'_>, text: impl Into<String>) -> Result<(), CoreError> {
        Ok(self.say(command.route.chat_id, command.route.thread_id, text).await?)
    }

    pub(super) async fn handle_command(
        self: &Arc<Self>,
        text: &str,
        message: &TelegramMessage,
        workspace_id: Option<&str>,
        managed_thread: bool,
        binding: Option<&TelegramBotBindingSnapshot>,
        is_edited: bool,
    ) -> Result<(), CoreError> {
        let name = command_name(text);
        let command =
            Command { message, route: Route::of(message, binding), argument: command_argument(text), workspace_id };
        let durable = binding.filter(|binding| self.is_durable_bot_route(Some(binding)));
        match name.as_str() {
            "/start" | "/status" => self.open_main_menu(message, false, binding).await,
            "/help" => {
                let help = if durable.is_some() { TELEGRAM_DURABLE_BOT_HELP_TEXT } else { TELEGRAM_HELP_TEXT };
                self.reply(&command, help).await
            }
            "/model" => self.open_model_menu(message, 0, false).await,
            "/thinking" => self.open_thinking_menu(message, false).await,
            "/steer" => {
                self.steer_active_turn(&command.argument, &command.route).await;
                Ok(())
            }
            "/queue" => self.queue_command(&command).await,
            "/interrupt" => self.interrupt_command(&command).await,
            "/settings" => {
                let settings = self.host.config().get_settings().await?;
                self.render_menu(message, settings_menu(&settings), false).await
            }
            "/new" if binding.is_none() => {
                self.reply(&command, "This route is not bound to a Bot. Use /compact to reduce context without replacing the conversation.").await
            }
            "/new" | "/compact" => {
                let title = if name == "/new" {
                    "This Bot keeps one permanent conversation. Compact its context while preserving its identity and history?"
                } else {
                    "Compact the current Aiden session?"
                };
                self.render_menu(message, confirmation_menu(title, &telegram_compaction_callback(binding)), false).await
            }
            "/continue" => self.continue_command(&command).await,
            "/workspace" => self.workspace_command(&command, managed_thread).await,
            "/abort" | "/cancel" => {
                if let Some(binding) = durable {
                    return self.stop_durable_command(&command, binding, 0).await;
                }
                let aborted = self.abort_current_turn(&command.route).await?;
                let text =
                    if aborted { "⏹ Active turn aborted. The queue is preserved." } else { "No turn is active." };
                self.reply(&command, text).await
            }
            "/next" => {
                if durable.is_some() {
                    return self.reply(&command, "/next is unavailable on Bot-bound Telegram chats because stopping a Bot also withdraws queued follow-ups. Use /stop to stop the active reply.").await;
                }
                let aborted = self.abort_current_turn(&command.route).await?;
                let text = if aborted {
                    "⏭ Active turn aborted. The next queued prompt will run."
                } else if self.queued_count(&command.route) > 0 {
                    "⏭ The next queued prompt will run."
                } else {
                    "No active turn or queued prompt."
                };
                self.reply(&command, text).await?;
                self.try_dispatch();
                Ok(())
            }
            "/stop" => {
                let cleared = self.clear_queued(&command.route);
                if let Some(binding) = durable {
                    return self.stop_durable_command(&command, binding, cleared).await;
                }
                let aborted = self.abort_current_turn(&command.route).await?;
                let mut text = match cleared {
                    0 => "No messages were queued.".to_owned(),
                    count => format!("🧹 Cleared {count} queued message(s)."),
                };
                if aborted {
                    text.push_str("\nThe active turn was aborted.");
                }
                self.reply(&command, text).await
            }
            _ => self.prompt_command(&name, &command, is_edited).await,
        }
    }

    /// Admit a command's prompt to the Bot's durable session. True when it was newly accepted.
    async fn admit_follow_up(
        self: &Arc<Self>,
        command: &Command<'_>,
        lane: QueueLane,
        text: String,
    ) -> Result<bool, CoreError> {
        let admitted = self.admit_bot_turn(&command.turn(lane, text), Some(BotWhenBusy::FollowUp), None).await?;
        Ok(!admitted.paused && !admitted.deduped)
    }

    async fn queue_command(self: &Arc<Self>, command: &Command<'_>) -> Result<(), CoreError> {
        if command.argument.is_empty() {
            return self.open_queue_menu(command.message, false, command.route.binding).await;
        }
        let prompt = command.argument.clone();
        let accepted = if self.is_durable_bot_route(command.route.binding) {
            if !self.admit_follow_up(command, QueueLane::Default, prompt).await? {
                return Ok(());
            }
            true
        } else {
            self.enqueue_prompt(command.turn(QueueLane::Default, prompt), false).await?
        };
        if accepted {
            self.confirm(command, "Follow-up accepted.").await;
        } else {
            self.say_already_queued(command.route.chat_id, command.route.thread_id).await;
        }
        Ok(())
    }

    async fn interrupt_command(&self, command: &Command<'_>) -> Result<(), CoreError> {
        let route = &command.route;
        if self.is_durable_bot_route(route.binding) {
            return self.reply(command, "Interrupt is unavailable on Bot-bound Telegram chats because stopping a Bot also withdraws queued follow-ups. Use /stop first, or /queue to send a follow-up after the current reply.").await;
        }
        if command.argument.is_empty() {
            return self.reply(command, "Use /interrupt followed by the replacement prompt.").await;
        }
        let (on_route, interrupted) = {
            let state = self.state();
            (
                self.gates.is_active() && state.active_input.as_ref().is_some_and(|turn| route.matches(turn)),
                state.dispatch_cancellation.as_ref().map(|dispatch| dispatch.id),
            )
        };
        if on_route && !self.host.can_abort_chat() {
            return self
                .reply(command, "Interrupt is unavailable for this turn. Use /queue to save a follow-up.")
                .await;
        }
        let replacement =
            QueuedTelegramTurn { dispatch_next: true, ..command.turn(QueueLane::Priority, command.argument.clone()) };
        if !self.enqueue_prompt(replacement, false).await? {
            self.say_already_queued(route.chat_id, route.thread_id).await;
            return Ok(());
        }
        // Only the turn seen above is interrupted; its successor may be the replacement itself.
        if interrupted.is_some() && self.abort_turn_where(|turn| route.matches(turn), interrupted).await.is_err() {
            self.confirm(command, "The replacement is queued, but the active turn has not stopped yet.").await;
            return Ok(());
        }
        self.confirm(command, "Replacement accepted as a priority follow-up.").await;
        Ok(())
    }

    async fn continue_command(self: &Arc<Self>, command: &Command<'_>) -> Result<(), CoreError> {
        let text = if command.argument.is_empty() { "Continue.".to_owned() } else { command.argument.clone() };
        if self.is_durable_bot_route(command.route.binding) {
            if self.admit_follow_up(command, QueueLane::Priority, text).await? {
                self.confirm(command, "▶️ Continuation queued.").await;
            }
            return Ok(());
        }
        if self.enqueue_prompt(command.turn(QueueLane::Priority, text), false).await? {
            self.confirm(command, "▶️ Continuation queued.").await;
        } else {
            self.say_already_queued(command.route.chat_id, command.route.thread_id).await;
        }
        Ok(())
    }

    async fn stop_durable_command(
        &self,
        command: &Command<'_>,
        binding: &TelegramBotBindingSnapshot,
        cleared: usize,
    ) -> Result<(), CoreError> {
        let Route { chat_id, thread_id, .. } = command.route;
        let identity =
            format!("msg:{}:{chat_id}:{}:{}", binding.bot_id, thread_id.unwrap_or(0), command.message.message_id);
        let text = self.stop_durable_bot_turn(&binding.bot_id, &identity, None, cleared).await?;
        self.confirm(command, &text).await;
        Ok(())
    }

    async fn workspace_command(&self, command: &Command<'_>, managed_thread: bool) -> Result<(), CoreError> {
        let selection = command.argument.as_str();
        if command.route.binding.is_some() || managed_thread || selection.is_empty() {
            return self.open_workspace_menu(command.message, false, command.route.binding).await;
        }
        let (workspace_id, confirmation) = if selection.to_lowercase() == "off" {
            (None, "Telegram workspace cleared. Future turns will run in assistant-only mode.".to_owned())
        } else {
            let workspaces = self.host.list_workspaces().await?;
            match select_workspace(&workspaces, selection) {
                Ok(workspace) => (
                    Some(workspace.id.clone()),
                    format!(
                        "Telegram workspace set to {}. Future turns will run in {}.",
                        workspace.name, workspace.folder_path
                    ),
                ),
                Err(text) => return self.reply(command, text).await,
            }
        };
        let cleared = self.clear_queued(&command.route);
        self.host
            .config()
            .set_settings(TelegramSettingsPatch {
                telegram_workspace_id: PatchField::Set(workspace_id),
                ..TelegramSettingsPatch::default()
            })
            .await?;
        let cleared = if cleared > 0 { format!("\nCleared {cleared} queued message(s).") } else { String::new() };
        self.reply(command, format!("{confirmation}{cleared}")).await
    }

    /// Prompt templates, skills and extension commands.
    async fn prompt_command(
        self: &Arc<Self>,
        name: &str,
        command: &Command<'_>,
        is_edited: bool,
    ) -> Result<(), CoreError> {
        let Route { chat_id, thread_id, binding } = command.route;
        let templates = self.host.list_prompt_commands(command.workspace_id).await?;
        let Some(template) = templates.into_iter().find(|t| name.strip_prefix('/') == Some(t.command.as_str())) else {
            return self
                .reply(
                    command,
                    format!("Unknown command {name}. Use /start for controls or /help for the command list."),
                )
                .await;
        };
        let TelegramPromptCommand { command: template_name, expand, skill_invocation, handle, .. } = template;
        if let Some(handle) = handle {
            let context = TelegramServiceExtensionContext {
                chat_id,
                thread_id,
                owner_user_id: command.owner_user_id(),
                workspace_id: command.workspace_id.map(str::to_owned),
            };
            let reply = handle(command.argument.clone(), command.message.clone(), context).await?;
            if let Some(reply) = reply.filter(|reply| !reply.is_empty()) {
                self.reply(command, reply).await?;
            }
            return Ok(());
        }
        if expand.is_none() && skill_invocation.is_none() {
            return Err(format!("Telegram command /{template_name} has no handler.").into());
        }
        let durable = self.is_durable_bot_route(binding);
        if is_edited {
            if durable {
                self.confirm(command, "Edited commands are not sent to this Bot. Send a new command instead.").await;
            } else {
                self.explain_unsent_edit(chat_id, thread_id, command.message.message_id, binding).await;
            }
            return Ok(());
        }
        if durable && skill_invocation.is_some() {
            return self.reply(command, format!("/{template_name} is unavailable on Bot-bound Telegram chats because explicit skill commands are not supported on durable Bot sessions yet. Ask the Bot in a plain message instead.")).await;
        }
        let text = match (&skill_invocation, expand) {
            (None, Some(expand)) => expand(&command.argument),
            _ if command.argument.is_empty() => format!("Use the {template_name} skill."),
            _ => command.argument.clone(),
        };
        if durable {
            self.admit_follow_up(command, QueueLane::Default, text).await?;
            return Ok(());
        }
        let turn = QueuedTelegramTurn { skill_invocation, ..command.turn(QueueLane::Default, text) };
        self.enqueue_prompt(turn, true).await?;
        Ok(())
    }
}
