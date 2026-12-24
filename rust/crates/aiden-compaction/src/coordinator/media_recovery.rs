//! `pi-compaction-core.ts` media recovery: when a provider refuses a request for its inline
//! images, the learned limits tighten and the request goes out again, before any compaction.

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::CompactionCheck;
use aiden_agent_runtime::media::limits::{
    MAX_MEDIA_RECOVERY_RETRIES, MediaLimitStore, MediaRejection, MediaRoute, classify_media_rejection,
    default_media_limit_store,
};
use aiden_agent_runtime::media::{
    InlineMediaMeasurement, MediaLimitsResolver, ScreenshotTrimLimits, measure_inline_media, trim_request_media,
};
use aiden_pi_ai::{AssistantMessage, Model};

use super::{Coordinator, lock, session_failed_check, without_retryable_assistant_tail};

/// The media limits a coordinator tightens, and the chat they belong to.
#[derive(Clone)]
pub(super) struct MediaBinding {
    store: MediaLimitStore,
    session_id: String,
}

impl Default for MediaBinding {
    fn default() -> Self {
        Self { store: MediaLimitStore::default(), session_id: "default".to_owned() }
    }
}

impl MediaBinding {
    pub(super) fn resolver(&self, model: &Model) -> MediaLimitsResolver {
        self.store.resolver(&self.session_id, model)
    }
}

impl Coordinator {
    /// `mediaLimits` / `mediaSessionId`: the limits shared with whatever projects this chat's
    /// requests. Without it the coordinator learns limits of its own for this run.
    #[must_use]
    pub fn with_media_limits(mut self, store: MediaLimitStore, session_id: impl Into<String>) -> Self {
        self.hooks.media = MediaBinding { store, session_id: session_id.into() };
        self
    }

    /// [`with_media_limits`](Self::with_media_limits) with the limits every chat on this computer
    /// shares per route.
    #[must_use]
    pub fn with_shared_media_limits(self, session_id: impl Into<String>) -> Self {
        self.with_media_limits(default_media_limit_store().clone(), session_id)
    }

    /// The inline media the next request would carry under `limits`.
    fn projected_media(&self, messages: &[AgentMessage], limits: ScreenshotTrimLimits) -> InlineMediaMeasurement {
        if !self.options.model.accepts_images() {
            return InlineMediaMeasurement::default();
        }
        measure_inline_media(&trim_request_media(messages.to_vec(), limits))
    }

    /// Tightens the limits after a media rejection and asks for a retry, but only when the next
    /// request really drops inline images or bytes. `None` leaves the reply to compaction and the
    /// provider retries.
    pub(super) async fn recover_media(
        &self,
        assistant: &AssistantMessage,
        live: &[AgentMessage],
    ) -> Option<CompactionCheck> {
        let rejection = classify_media_rejection(assistant)?;
        let messages = if live.is_empty() {
            match self.options.session.build_context().await {
                Ok(context) => without_retryable_assistant_tail(&context.messages),
                Err(_) => return Some(session_failed_check()),
            }
        } else {
            without_retryable_assistant_tail(live)
        };
        let MediaBinding { store, session_id } = &self.hooks.media;
        let route = MediaRoute::for_model(&self.options.model);
        let before = self.projected_media(&messages, store.limits_for(session_id, &route));
        if before.image_count == 0 {
            // Too large with every image already left out: the text was the cause, so later turns
            // keep their images.
            if rejection == MediaRejection::PayloadTooLarge {
                store.restore_route_bytes(&route);
            }
            return None;
        }
        if lock(&self.state).media_retries >= MAX_MEDIA_RECOVERY_RETRIES {
            return None;
        }
        store.record_rejection_if(session_id, &route, rejection, before, |limits| {
            let after = self.projected_media(&messages, limits);
            after.image_count < before.image_count || after.total_bytes < before.total_bytes
        })?;
        lock(&self.state).media_retries += 1;
        Some(CompactionCheck {
            should_retry: true,
            media_recovery: true,
            messages: Some(messages),
            retry_delay_ms: Some(0.0),
            ..CompactionCheck::default()
        })
    }
}
