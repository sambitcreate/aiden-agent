//! Turn dispatch: one queued prompt at a time, from the queue to its reply.

use std::sync::Arc;

use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

use super::{ActiveStream, CoreError, DispatchCancellation, Inner, delivery::ReplyRoute};
use crate::activity::{TelegramActivityEvent, TelegramActivityOptions, TelegramActivityProjector};
use crate::queue::QueuedTelegramTurn;
use crate::telegram_turn::{
    SendTelegramTurnOptions, TelegramOwnerEvent, TelegramWorkspaceResolution, ensure_telegram_chat, send_telegram_turn,
    telegram_chat_id,
};
use crate::types::{TelegramActivityLevel, TelegramRenderingMode, TelegramVoiceMode};

const TYPING_INTERVAL_MS: u64 = 2_500;

/// Project a generation event the activity messages care about.
fn activity_event(event: &TelegramOwnerEvent) -> Option<TelegramActivityEvent> {
    match event {
        TelegramOwnerEvent::Delta(delta) => Some(TelegramActivityEvent::Delta(delta.clone())),
        TelegramOwnerEvent::Other { channel, payload } => {
            let text = |key: &str| payload.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
            match channel.as_str() {
                "chat:reasoning-delta" => text("delta").map(TelegramActivityEvent::ReasoningDelta),
                "chat:tool" => {
                    let tool_name = text("toolName")?;
                    Some(TelegramActivityEvent::Tool { tool_name, phase: text("phase").unwrap_or_default() })
                }
                _ => None,
            }
        }
        TelegramOwnerEvent::Done { .. } | TelegramOwnerEvent::Error { .. } => None,
    }
}

/// Reopens the gates and starts the next turn when a dispatch ends, however it ends.
struct DispatchGuard {
    core: Arc<Inner>,
}

impl Drop for DispatchGuard {
    fn drop(&mut self) {
        {
            let mut state = self.core.state();
            self.core.gates.set(false, false);
            state.active_chat_id = None;
            state.active_input = None;
            state.active_stream = None;
            state.dispatch_cancellation = None;
        }
        self.core.try_dispatch();
    }
}

impl Inner {
    /// Dispatch the next queued turn. No-op while a gate blocks.
    pub(super) fn try_dispatch(self: &Arc<Self>) {
        // Without a runtime the process is ending and nothing can run.
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        let (turn, cancel) = {
            let mut state = self.state();
            if !state.started || state.processing_updates || self.gates.busy() {
                return;
            }
            let Some(turn) = state.queue.dequeue() else {
                return;
            };
            let id = state.next_id();
            let token = CancellationToken::new();
            self.gates.set(false, true);
            state.active_input = Some(turn.clone());
            state.dispatch_cancellation = Some(DispatchCancellation { id, token: token.clone() });
            (turn, token)
        };
        let guard = DispatchGuard { core: Arc::clone(self) };
        runtime.spawn(async move {
            let core = Arc::clone(&guard.core);
            if let Err(cause) = core.dispatch_turn(&turn, &cancel).await {
                let text = cause.to_string();
                core.host.error("Telegram turn failed.", Some(&text));
                if !cancel.is_cancelled() {
                    core.say_quietly(turn.chat_id, turn.thread_id, format!("⚠️ Error: {text}")).await;
                }
            }
            drop(guard);
        });
    }

    async fn dispatch_turn(
        self: &Arc<Self>,
        turn: &QueuedTelegramTurn,
        cancel: &CancellationToken,
    ) -> Result<(), CoreError> {
        let host = self.host.as_ref();
        let deps = host.turn_deps();
        let binding = turn.binding.as_ref();
        if self.is_durable_bot_route(binding) {
            return Err(
                "Durable Bot turns must be admitted through botIngress, never executed on backingChatId.".into()
            );
        }
        let workspace = match binding {
            Some(binding) => {
                host.validate_bot_binding(binding).await?;
                // A bound conversation is created with a durable workspace by the Bots binding
                // flow. Read that metadata now, so a later /workspace change cannot retarget it.
                let backing = deps.chat_store().get(&binding.backing_chat_id).await?;
                let intact = backing.is_some_and(|chat| {
                    chat.bot_id.as_ref() == Some(&binding.bot_id)
                        && chat.workspace_id.as_ref() == Some(&binding.backing_workspace_id)
                });
                if !intact {
                    return Err("This bot's Telegram conversation no longer matches its binding.".into());
                }
                TelegramWorkspaceResolution::Project { workspace_id: binding.backing_workspace_id.clone() }
            }
            None => deps.resolve_workspace(turn.workspace_id.as_deref()).await?,
        };
        let workspace_id = match &workspace {
            TelegramWorkspaceResolution::Project { workspace_id } => Some(workspace_id.as_str()),
            TelegramWorkspaceResolution::Assistant | TelegramWorkspaceResolution::Stale => None,
        };
        if let Some(selection) = &turn.skill_invocation {
            let validated = if workspace_id == Some(selection.workspace_id.as_str()) {
                host.validate_skill_invocation(selection).await
            } else {
                None
            };
            validated.unwrap_or_else(|| {
                Err("This queued skill is no longer available for the Telegram workspace.".to_owned())
            })?;
        }
        let chat_id = binding.map_or_else(
            || telegram_chat_id(turn.owner_user_id, workspace_id, Some(host.profile())),
            |binding| binding.backing_chat_id.clone(),
        );

        if workspace != TelegramWorkspaceResolution::Stale
            && let Err(cause) = self.ensure_chat(turn, workspace_id).await
        {
            host.error("Telegram: failed to ensure chat for turn.", Some(&cause));
            // A bot route must never fall through to append/generate against an unverified or
            // mismatched backing chat. Unbound Telegram keeps its best-effort behavior.
            if binding.is_some() {
                return Err(cause.into());
            }
        }

        {
            // One step with the cancellation check: an abort either lands before it or
            // finds the chat to abort.
            let mut state = self.state();
            if cancel.is_cancelled() {
                return Ok(());
            }
            self.gates.set(true, false);
            state.active_chat_id = Some(chat_id.clone());
        }

        let settings = host.config().get_settings().await?;
        let voice_mode = settings.telegram_voice_mode.unwrap_or(TelegramVoiceMode::Hidden);
        let rendering = settings.telegram_rendering.unwrap_or(TelegramRenderingMode::Rich);
        let automatic_voice = voice_mode == TelegramVoiceMode::Always
            || (voice_mode == TelegramVoiceMode::Mirror && turn.has_voice_input);
        let clock = Arc::clone(&self.host);
        let activity = TelegramActivityProjector::new(TelegramActivityOptions {
            api: host.api().clone(),
            chat_id: turn.chat_id,
            draft_previews: settings.telegram_draft_previews.unwrap_or(false) && !automatic_voice,
            verbosity: settings.telegram_activity.unwrap_or(TelegramActivityLevel::Quiet),
            rendering,
            thread_id: turn.thread_id,
            now: Arc::new(move || clock.now()),
            sleep: None,
        });
        self.start_typing();

        let observed = activity.clone();
        let streaming = Arc::clone(self);
        let result = send_telegram_turn(
            deps,
            &chat_id,
            &turn.text,
            Some(workspace),
            turn.attachments.as_deref().unwrap_or_default(),
            SendTelegramTurnOptions {
                binding: turn.binding.clone(),
                skill_invocation: turn.skill_invocation.clone(),
                cancel: Some(cancel.clone()),
                observer: Some(Arc::new(move |event| {
                    if let Some(event) = activity_event(event) {
                        observed.observe(event);
                    }
                })),
                on_stream: Some(Arc::new(move |stream_id, owner_document_id| {
                    streaming.state().active_stream = Some(ActiveStream {
                        stream_id: stream_id.to_owned(),
                        owner_document_id: owner_document_id.to_owned(),
                    });
                })),
            },
        )
        .await?;
        activity.settle().await;
        if cancel.is_cancelled() {
            return Ok(());
        }
        let route = ReplyRoute {
            chat_id: turn.chat_id,
            thread_id: turn.thread_id,
            owner_user_id: turn.owner_user_id,
            workspace_id: binding.map(|b| b.workspace_id.clone()).or_else(|| turn.workspace_id.clone()),
            binding,
        };
        self.deliver_reply(&route, result, activity.draft_message_id(), rendering, automatic_voice).await
    }

    async fn ensure_chat(&self, turn: &QueuedTelegramTurn, workspace_id: Option<&str>) -> Result<String, String> {
        let settings = self.host.config().get_settings().await?;
        let title = match turn.from_username.as_deref().filter(|username| !username.is_empty()) {
            Some(username) => format!("Telegram (@{username})"),
            None => "Telegram".to_owned(),
        };
        ensure_telegram_chat(
            self.host.turn_deps(),
            turn.owner_user_id,
            &title,
            settings.last_provider_id.as_deref(),
            settings.last_model.as_deref(),
            workspace_id,
            Some(self.host.profile()),
            turn.binding.as_ref(),
        )
        .await
    }

    /// Keep "typing…" visible while a turn runs. One loop serves every turn and follows
    /// the active one, so a quick successor never inherits the previous chat.
    fn start_typing(self: &Arc<Self>) {
        {
            let mut state = self.state();
            if state.typing_active {
                return;
            }
            state.typing_active = true;
        }
        let core = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let route = {
                    let mut state = core.state();
                    let active = state.active_input.as_ref().map(|turn| (turn.chat_id, turn.thread_id));
                    let running = state.started && core.gates.is_active();
                    let Some(route) = active.filter(|_| running) else {
                        state.typing_active = false;
                        return;
                    };
                    route
                };
                let _undelivered = core.host.api().send_chat_action(route.0, "typing", route.1).await;
                core.host.sleep(TYPING_INTERVAL_MS, CancellationToken::new()).await;
            }
        });
    }
}
