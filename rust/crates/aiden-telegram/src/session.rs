//! Port of `main/services/telegram/telegram-session.ts`.

use std::sync::Arc;

use async_trait::async_trait;

/// Closed failure reason returned by the shared context lifecycle service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactChatFailureReason {
    AlreadyCompact,
    Busy,
    Archived,
    NotCanonical,
    ProviderUnavailable,
    ContextMetadataInvalid,
    Cancelled,
    CompactionFailed,
}

/// Content-free lifecycle result from `ContextLifecycleService::compactChat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactChatResult {
    Compacted { tokens_before: u64, estimated_tokens_after: u64 },
    Failed { reason: CompactChatFailureReason },
}

/// Telegram-owned presentation result for manual `/compact`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramCompactionResult {
    pub compacted: bool,
    pub error: Option<String>,
    pub tokens_before: Option<u64>,
    pub estimated_tokens_after: Option<u64>,
}

fn closed_reason_copy(reason: CompactChatFailureReason) -> &'static str {
    match reason {
        CompactChatFailureReason::AlreadyCompact => "The session is already compact enough.",
        CompactChatFailureReason::Busy => "Wait for the active turn to finish or abort it first.",
        CompactChatFailureReason::Archived => "This session is archived or no longer available.",
        CompactChatFailureReason::NotCanonical => "This legacy Bot conversation is read-only.",
        CompactChatFailureReason::ProviderUnavailable => "The saved provider is unavailable.",
        CompactChatFailureReason::ContextMetadataInvalid => "The saved model context is invalid.",
        CompactChatFailureReason::Cancelled => "Compaction was cancelled.",
        CompactChatFailureReason::CompactionFailed => "Compaction failed.",
    }
}

/// Convert the content-free lifecycle result into Telegram-owned presentation copy.
pub fn telegram_compaction_result(result: CompactChatResult) -> TelegramCompactionResult {
    match result {
        CompactChatResult::Compacted { tokens_before, estimated_tokens_after } => TelegramCompactionResult {
            compacted: true,
            error: None,
            tokens_before: Some(tokens_before),
            estimated_tokens_after: Some(estimated_tokens_after),
        },
        CompactChatResult::Failed { reason } => TelegramCompactionResult {
            compacted: false,
            error: Some(closed_reason_copy(reason).to_owned()),
            tokens_before: None,
            estimated_tokens_after: None,
        },
    }
}

/// Shared context lifecycle port used by the Telegram lifecycle adapter.
#[async_trait]
pub trait ContextLifecyclePort: Send + Sync {
    async fn compact_chat(&self, chat_id: &str, profile: &str) -> CompactChatResult;
    async fn cancel_chat(&self, chat_id: &str, profile: &str);
}

/// Production shared-lifecycle adapter for a Telegram profile.
#[derive(Clone)]
pub struct TelegramLifecycleAdapter {
    service: Arc<dyn ContextLifecyclePort>,
    profile: String,
}

impl TelegramLifecycleAdapter {
    pub fn new(service: Arc<dyn ContextLifecyclePort>, profile: impl Into<String>) -> Self {
        Self { service, profile: profile.into() }
    }

    pub async fn compact_chat(&self, chat_id: &str) -> TelegramCompactionResult {
        let result = self.service.compact_chat(chat_id, &self.profile).await;
        telegram_compaction_result(result)
    }

    pub async fn cancel_chat(&self, chat_id: &str) {
        self.service.cancel_chat(chat_id, &self.profile).await;
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }
}

/// Construct the production shared-lifecycle adapter for a Telegram profile.
pub fn create_telegram_lifecycle_adapter(
    service: Arc<dyn ContextLifecyclePort>,
    profile: impl Into<String>,
) -> TelegramLifecycleAdapter {
    TelegramLifecycleAdapter::new(service, profile)
}
