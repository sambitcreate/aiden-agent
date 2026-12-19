//! `prompt-cache-lifetimes.ts`'s stream half: the hour-long retention a chat turn's requests ask
//! for, and nothing a side call or compaction did not name itself.

use std::sync::Arc;

use aiden_agent_core::{AgentError, AssistantEventStream, StreamFn, StreamRequest};
use aiden_pi_ai::prompt_cache_lifetimes::{
    ChatTurnCacheScope, PromptCacheModel, chat_turn_prompt_cache_retention, keeps_long_prompt_cache,
    supports_long_prompt_cache_retention,
};
use aiden_pi_ai::{CacheRetention, Model};
use async_trait::async_trait;

/// `withLongPromptCacheRetention(streamFn)`: asks for an hour-long cache on a model that keeps
/// one; a retention the request already names wins.
pub struct LongPromptCacheRetentionStream(pub Arc<dyn StreamFn>);

#[async_trait]
impl StreamFn for LongPromptCacheRetentionStream {
    async fn stream(&self, mut request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        if request.cache_retention.is_none()
            && supports_long_prompt_cache_retention(&PromptCacheModel::from(&request.model))
        {
            request.cache_retention = Some(CacheRetention::Long);
        }
        self.0.stream(request).await
    }
}

/// `chatTurnPromptCache(turn, streamFn, model)`: the stream a chat turn's requests go through, and
/// the retention its main requests use on `model`.
pub fn chat_turn_prompt_cache(
    turn: &ChatTurnCacheScope,
    stream: Arc<dyn StreamFn>,
    model: &Model,
) -> (Arc<dyn StreamFn>, CacheRetention) {
    let retention = chat_turn_prompt_cache_retention(turn, &PromptCacheModel::from(model));
    if keeps_long_prompt_cache(turn) {
        (Arc::new(LongPromptCacheRetentionStream(stream)), retention)
    } else {
        (stream, retention)
    }
}
