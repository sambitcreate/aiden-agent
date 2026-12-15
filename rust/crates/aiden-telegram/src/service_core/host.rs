//! Injected dependencies and value types of the Telegram service core.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::bot_api::{TelegramBotApi, TelegramMessage, TelegramUpdate};
use crate::bot_reply_outbox::{AdmitError, AdmitResult, BotSessionStateKind, TelegramBotMessage};
use crate::config::{TelegramConfig, TelegramConfigSnapshot};
use crate::controls::{TelegramExtensionSectionButton, TelegramModelChoice, TelegramWorkspaceChoice};
use crate::extension_registry::TelegramVoiceSynthesisResult;
use crate::inbound::{StoreInboundFileInput, TelegramInboundContent, TranscribeAudioInput};
use crate::outbound::TelegramButtonStore;
use crate::ownership::OwnershipAcquireResult;
use crate::profile_config::DEFAULT_TELEGRAM_PROFILE;
use crate::queue::{TelegramBotBindingSnapshot, TelegramSkillInvocation};
use crate::session::TelegramCompactionResult;
use crate::telegram_turn::TelegramTurnDeps;
use crate::types::{TelegramAppSettings, TelegramSettingsPatch};

/// How long an album waits for its next item.
pub const MEDIA_GROUP_DEBOUNCE_MS: u64 = 1_200;

/// Exact route lookup input passed to `resolve_bot_binding`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramBotBindingLookup {
    pub profile: String,
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
}

/// Durable Bot session state exposed to `/status` and `/stop`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableBotSessionState {
    pub kind: BotSessionStateKind,
    /// The running submission; present only while `kind` is `Running`.
    pub active_submission_id: Option<String>,
}

/// Main's shared run-input admission request, as `/steer` sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramRunInputRequest {
    pub stream_id: String,
    pub chat_id: Option<String>,
    /// Always `steer`: Telegram never turns guidance into a follow-up by itself.
    pub mode: String,
    pub text: String,
    pub owner_document_id: String,
}

/// Outcome of a run-input admission.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelegramRunInputResult {
    pub admitted: bool,
    /// The text was refused but is already saved in the conversation.
    pub committed: bool,
    pub reason: Option<String>,
}

/// Expander closure for a custom Telegram prompt command.
pub type TelegramPromptExpander = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Reply of a command an extension handles itself.
pub type TelegramPromptHandlerFuture = Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>>;

/// Handler closure for an extension command.
pub type TelegramPromptHandler =
    Arc<dyn Fn(String, TelegramMessage, TelegramServiceExtensionContext) -> TelegramPromptHandlerFuture + Send + Sync>;

/// Prompt, skill or extension command exposed to Telegram slash command dispatch.
#[derive(Clone, Default)]
pub struct TelegramPromptCommand {
    pub command: String,
    pub description: String,
    pub expand: Option<TelegramPromptExpander>,
    pub skill_invocation: Option<TelegramSkillInvocation>,
    pub handle: Option<TelegramPromptHandler>,
}

/// Outbound file bytes returned by `read_outbound_attachment`.
#[derive(Debug, Clone)]
pub struct OutboundAttachmentBytes {
    pub bytes: Vec<u8>,
    pub name: String,
    pub mime_type: String,
}

/// Extension status projection for `/start` and `/status`.
#[derive(Debug, Clone, Default)]
pub struct TelegramExtensionStatus {
    pub rows: Vec<String>,
    pub sections: Vec<TelegramExtensionSectionButton>,
}

/// Route context passed to extension hooks and voice synthesis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramServiceExtensionContext {
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    pub workspace_id: Option<String>,
}

/// Polling offset and settings of one profile; production passes a [`TelegramConfig`].
#[async_trait]
pub trait TelegramServiceConfig: Send + Sync {
    async fn snapshot(&self) -> Result<TelegramConfigSnapshot, String>;
    async fn get_offset(&self) -> Result<Option<i64>, String>;
    async fn persist_offset(&self, update_id: i64) -> Result<(), String>;
    async fn clear_offset(&self) -> Result<(), String>;
    async fn get_settings(&self) -> Result<TelegramAppSettings, String>;
    async fn set_settings(&self, patch: TelegramSettingsPatch) -> Result<TelegramAppSettings, String>;
}

#[async_trait]
impl TelegramServiceConfig for TelegramConfig {
    async fn snapshot(&self) -> Result<TelegramConfigSnapshot, String> {
        TelegramConfig::snapshot(self).await
    }
    async fn get_offset(&self) -> Result<Option<i64>, String> {
        TelegramConfig::get_offset(self).map_err(|e| e.to_string())
    }
    async fn persist_offset(&self, update_id: i64) -> Result<(), String> {
        TelegramConfig::persist_offset(self, update_id).map_err(|e| e.to_string())
    }
    async fn clear_offset(&self) -> Result<(), String> {
        TelegramConfig::clear_offset(self).map_err(|e| e.to_string())
    }
    async fn get_settings(&self) -> Result<TelegramAppSettings, String> {
        TelegramConfig::get_settings(self).await
    }
    async fn set_settings(&self, patch: TelegramSettingsPatch) -> Result<TelegramAppSettings, String> {
        TelegramConfig::set_settings(self, patch).await
    }
}

/// Dependencies injected into [`super::TelegramServiceCore`].
///
/// Methods that return `Option<Result<..>>` are optional capabilities: the
/// default `None` means this runtime does not have them.
///
/// `acquire_ownership` and `release_ownership` run while the core serializes its
/// own lifecycle, so they must not call back into the core.
#[async_trait]
pub trait TelegramServiceHost: Send + Sync {
    fn api(&self) -> &TelegramBotApi;
    fn config(&self) -> &dyn TelegramServiceConfig;
    fn turn_deps(&self) -> &dyn TelegramTurnDeps;
    fn now(&self) -> i64;

    /// Telegram profile namespace. Production wiring must set it to isolate chats.
    fn profile(&self) -> &str {
        DEFAULT_TELEGRAM_PROFILE
    }
    /// Shared button store, so actions and receipts outlive this core.
    fn button_store(&self) -> Option<Arc<TelegramButtonStore>> {
        None
    }

    /// Back off; returns early once `cancel` fires.
    async fn sleep(&self, ms: u64, cancel: CancellationToken) {
        tokio::select! {
            () = cancel.cancelled() => {}
            () = tokio::time::sleep(Duration::from_millis(ms)) => {}
        }
    }
    fn media_group_debounce_ms(&self) -> u64 {
        MEDIA_GROUP_DEBOUNCE_MS
    }
    /// The album timer. The core drops the wait when the album changes or is cleared.
    async fn debounce(&self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    fn warn(&self, _message: &str) {}
    fn error(&self, _message: &str, _cause: Option<&str>) {}
    fn info(&self, _message: &str) {}

    async fn list_workspaces(&self) -> Result<Vec<TelegramWorkspaceChoice>, String>;
    async fn list_models(&self) -> Result<Vec<TelegramModelChoice>, String> {
        Ok(Vec::new())
    }

    /// Fail closed before pairing or ordinary routing when the durable registry is not trustworthy.
    async fn assert_bot_binding_store_healthy(&self) -> Result<(), String> {
        Ok(())
    }
    /// Resolve an exact private-chat/topic route after owner authorization.
    async fn resolve_bot_binding(
        &self,
        _lookup: TelegramBotBindingLookup,
    ) -> Result<Option<TelegramBotBindingSnapshot>, String> {
        Ok(None)
    }
    /// Validate that a resolved binding still points to a live, non-archived Bot.
    async fn validate_bot_binding(&self, _binding: &TelegramBotBindingSnapshot) -> Result<(), String> {
        Ok(())
    }

    /// Durable Bot ingress. When present, a Bot-bound message is admitted to the
    /// Bot's durable session before the update offset advances, instead of
    /// entering the in-memory queue.
    fn has_bot_ingress(&self) -> bool {
        false
    }
    async fn admit_bot_message(&self, _message: TelegramBotMessage) -> Result<AdmitResult, AdmitError> {
        Err(AdmitError::Rejected("Durable Bot admission requires an active Bot binding and botIngress.".to_owned()))
    }
    /// Whether `bot_session_state` and `bot_session_stop` are wired.
    fn has_bot_session(&self) -> bool {
        false
    }
    async fn bot_session_state(&self, _bot_id: &str) -> Result<DurableBotSessionState, String> {
        Err("Bot sessions are unavailable in this runtime.".to_owned())
    }
    async fn bot_session_stop(
        &self,
        _bot_id: &str,
        _expected_submission_id: &str,
    ) -> Result<DurableBotSessionState, String> {
        Err("Bot sessions are unavailable in this runtime.".to_owned())
    }

    /// Whether `abort_chat` can end a running turn.
    fn can_abort_chat(&self) -> bool {
        false
    }
    async fn abort_chat(&self, _chat_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Main's shared run-input admission (the same boundary as Remote and desktop Steer).
    fn can_admit_run_input(&self) -> bool {
        false
    }
    async fn admit_run_input(&self, _request: TelegramRunInputRequest) -> Result<TelegramRunInputResult, String> {
        Err("Run input admission is unavailable in this runtime.".to_owned())
    }
    async fn compact_chat(&self, _chat_id: &str) -> Option<Result<TelegramCompactionResult, String>> {
        None
    }

    async fn transcribe_audio(&self, _input: TranscribeAudioInput) -> Option<Result<String, String>> {
        None
    }
    /// `bot_id` is main-owned binding identity, present only for a validated Bot route.
    async fn store_inbound_file(
        &self,
        _input: StoreInboundFileInput,
        _workspace_id: Option<&str>,
        _bot_id: Option<&str>,
    ) -> Option<Result<String, String>> {
        None
    }
    async fn read_outbound_attachment(
        &self,
        _workspace_id: Option<&str>,
        _requested_path: &str,
    ) -> Option<Result<OutboundAttachmentBytes, String>> {
        None
    }
    async fn synthesize_voice(
        &self,
        _text: &str,
        _lang: Option<&str>,
        _rate: Option<&str>,
        _context: &TelegramServiceExtensionContext,
    ) -> Option<Result<Option<TelegramVoiceSynthesisResult>, String>> {
        None
    }

    async fn list_prompt_commands(&self, _workspace_id: Option<&str>) -> Result<Vec<TelegramPromptCommand>, String> {
        Ok(Vec::new())
    }
    async fn validate_skill_invocation(&self, _selection: &TelegramSkillInvocation) -> Option<Result<(), String>> {
        None
    }
    /// `None` saves the choice through the profile settings instead.
    async fn apply_model_selection(&self, _choice: &TelegramModelChoice) -> Option<Result<(), String>> {
        None
    }

    async fn extension_status(&self) -> Result<TelegramExtensionStatus, String> {
        Ok(TelegramExtensionStatus::default())
    }
    async fn handle_extension_callback(
        &self,
        _data: &str,
        _context: &TelegramServiceExtensionContext,
    ) -> Option<Result<Option<String>, String>> {
        None
    }
    /// `Ok(true)` means an extension consumed the update.
    async fn handle_extension_update(
        &self,
        _update: &TelegramUpdate,
        _context: &TelegramServiceExtensionContext,
    ) -> Result<bool, String> {
        Ok(false)
    }
    async fn transform_inbound(
        &self,
        content: TelegramInboundContent,
        _message: &TelegramMessage,
        _context: &TelegramServiceExtensionContext,
    ) -> Result<TelegramInboundContent, String> {
        Ok(content)
    }
    async fn transform_outbound(
        &self,
        markdown: String,
        _context: &TelegramServiceExtensionContext,
    ) -> Result<String, String> {
        Ok(markdown)
    }

    async fn resolve_thread_workspace(&self, _thread_id: i64) -> Result<Option<String>, String> {
        Ok(None)
    }
    async fn ensure_thread_targets(&self, _chat_id: i64) -> Result<(), String> {
        Ok(())
    }
    async fn clear_thread_targets(&self) -> Result<(), String> {
        Ok(())
    }

    fn acquire_ownership(&self) -> Result<OwnershipAcquireResult, String> {
        Ok(OwnershipAcquireResult { acquired: true, recovered: false, owner_pid: None })
    }
    fn release_ownership(&self) {}
}
