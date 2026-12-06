//! `main/services/chat-generation-start.ts` and `main/services/chat-cancel.ts`: generation start
//! gating, title-start coordination, desktop execution options, and Stop provenance checks.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_json::Value;

/// `ChatCancelOrigin` lives with the `chat:cancel` envelope parser.
pub use crate::parse::{ChatCancelOrigin, parse_chat_cancel_origin};

/// `isExplicitUserStop(value)`: only the visible Stop control produces packaged-acceptance Stop evidence.
pub fn is_explicit_user_stop(value: Option<&str>) -> bool {
    value == Some("user_stop")
}

/// Parameters passed to [`start_generation_and_maybe_title`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatGenerationStartParams {
    /// Chat id.
    pub chat_id: String,
    /// Workspace id.
    pub workspace_id: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
}

/// Input handed to `start_title` after chat initialization succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTitleStartInput {
    /// Chat id.
    pub chat_id: String,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
}

/// Dependencies for [`start_generation_and_maybe_title`].
pub trait ChatGenerationStartDependencies: Send + Sync {
    /// Attempts to start the generation for `stream_id` and `params`.
    fn start<'a>(
        &'a self,
        stream_id: &'a str,
        params: &'a ChatGenerationStartParams,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;

    /// Starts title generation once chat initialization succeeded.
    fn start_title(&self, input: ChatTitleStartInput);

    /// Counts the send (desktop turns increment; phone turns leave this as a no-op).
    fn on_started(&self, _params: &ChatGenerationStartParams) {}
}

/// `startGenerationAndMaybeTitle`: keeps a stopped initialization from starting a second
/// background model request.
pub async fn start_generation_and_maybe_title(
    dependencies: &dyn ChatGenerationStartDependencies,
    stream_id: &str,
    params: &ChatGenerationStartParams,
) -> bool {
    let started = dependencies.start(stream_id, params).await;
    if started {
        dependencies.start_title(ChatTitleStartInput {
            chat_id: params.chat_id.clone(),
            provider_id: params.provider_id.clone(),
            model: params.model.clone(),
        });
        dependencies.on_started(params);
    }
    started
}

/// Optional callback receiving the resolved turn settings snapshot.
pub type TurnSettingsHook = Arc<dyn Fn(&Value) + Send + Sync>;

/// The main-owned execution policy used by the ordinary desktop chat handler.
#[derive(Clone)]
pub struct DesktopChatExecutionOptions {
    /// Subagents allowed (`true`).
    pub allow_subagents: bool,
    /// Usage source (`"chat"`).
    pub usage_source: &'static str,
    /// Turn id handed to `ChatTurnAdmission::handoff`.
    pub turn_id: String,
    /// Called once the turn is accepted.
    pub on_turn_accepted: Arc<dyn Fn() + Send + Sync>,
    /// Optional settings snapshot hook.
    pub on_turn_settings: Option<TurnSettingsHook>,
}

impl std::fmt::Debug for DesktopChatExecutionOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopChatExecutionOptions")
            .field("allow_subagents", &self.allow_subagents)
            .field("usage_source", &self.usage_source)
            .field("turn_id", &self.turn_id)
            .finish_non_exhaustive()
    }
}

/// `desktopChatExecutionOptions(turnId, onTurnAccepted, onTurnSettings)`.
pub fn desktop_chat_execution_options(
    turn_id: impl Into<String>,
    on_turn_accepted: Arc<dyn Fn() + Send + Sync>,
    on_turn_settings: Option<TurnSettingsHook>,
) -> DesktopChatExecutionOptions {
    DesktopChatExecutionOptions {
        allow_subagents: true,
        usage_source: "chat",
        turn_id: turn_id.into(),
        on_turn_accepted,
        on_turn_settings,
    }
}
