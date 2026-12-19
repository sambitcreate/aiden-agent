//! The summary transport (`createPiCompactionModels`): one standalone request per summary call,
//! carrying the request identity a chat's own turn would carry, and an accounting hook whose
//! result is awaited before the reply is published.

use std::sync::Arc;

use aiden_agent_core::AgentError;
use aiden_agent_runtime::{CompletionRequest, ContinuationRequest, ModelRuntimePort};
use aiden_generation_core::prompt_cache::{PayloadHook, StableHeadRegistry, prompt_cache_payload_hook};
use aiden_json::Value;
use aiden_pi_ai::{AssistantMessage, Model, StopReason};
use async_trait::async_trait;
use futures_util::future::{BoxFuture, FutureExt, Shared};

/// Pi's cache retention for an isolated summary request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheRetention {
    /// `"none"`: never write the parent's cache.
    None,
    /// `"short"`.
    Short,
}

impl CacheRetention {
    /// The TS value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Short => "short",
        }
    }

    /// The same retention as pi-ai's stream option.
    pub fn to_pi(self) -> aiden_pi_ai::CacheRetention {
        match self {
            Self::None => aiden_pi_ai::CacheRetention::None,
            Self::Short => aiden_pi_ai::CacheRetention::Short,
        }
    }
}

/// What one summary request carries besides its transcript: its own request identity, so two
/// summary calls (a split turn's history and prefix) never share one, and its retries do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SummaryRequestMeta {
    /// `sessionId`.
    pub session_id: Option<String>,
    /// `cacheRetention`.
    pub cache_retention: Option<CacheRetention>,
}

/// The transport a compaction's summary requests go through.
#[async_trait]
pub trait SummaryRuntimePort: Send + Sync {
    /// One complete summary request.
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError>;

    /// One summary sent as the continuation of the chat's recorded request
    /// (`summaryOnCachedPrefix`). A transport that cannot send one refuses, and the caller then
    /// sends Pi's isolated request.
    async fn complete_continuation(&self, _request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        Err(AgentError::new("This summary transport cannot continue a cached prefix."))
    }
}

/// A [`SummaryRuntimePort`] over the app's model runtime. Request metadata is advisory; a
/// runtime that understands cache retention reads [`SummaryRequestMeta`] itself when it
/// implements this trait directly.
pub struct ModelRuntimeSummary<'a>(pub &'a dyn ModelRuntimePort);

#[async_trait]
impl SummaryRuntimePort for ModelRuntimeSummary<'_> {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        self.0.complete_with_identity(request, meta.session_id, meta.cache_retention.map(CacheRetention::to_pi)).await
    }

    async fn complete_continuation(&self, request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        self.0.complete_continuation(request).await
    }
}

/// [`ModelRuntimeSummary`] that owns its runtime, for a summary that outlives its coordinator.
struct OwnedModelRuntimeSummary(Arc<dyn ModelRuntimePort>);

#[async_trait]
impl SummaryRuntimePort for OwnedModelRuntimeSummary {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        ModelRuntimeSummary(self.0.as_ref()).complete_summary(request, meta).await
    }

    async fn complete_continuation(&self, request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        ModelRuntimeSummary(self.0.as_ref()).complete_continuation(request).await
    }
}

/// `runtime` as the default summary transport.
pub(crate) fn owned_summary_runtime(runtime: Arc<dyn ModelRuntimePort>) -> Arc<dyn SummaryRuntimePort> {
    Arc::new(OwnedModelRuntimeSummary(runtime))
}

/// The accounting hook `createPiCompactionModels` runs once per finished summary request.
pub type SummaryAccounting = Arc<dyn Fn(AssistantMessage) -> BoxFuture<'static, ()> + Send + Sync>;

/// An optional refusal check run right before dispatching a summary call.
pub type SummaryRefusal = Arc<dyn Fn() -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// A shared handle to an in-flight accounted summary request; calling `.result()` multiple
/// times joins the same dispatch and awaits the accounting hook once before resolving.
#[derive(Clone)]
pub struct SharedSummaryCall {
    future: Shared<BoxFuture<'static, Result<AssistantMessage, AgentError>>>,
}

impl SharedSummaryCall {
    /// Await the terminal summary reply, guaranteed not to resolve until accounting finishes.
    pub async fn result(&self) -> Result<AssistantMessage, AgentError> {
        self.future.clone().await
    }
}

/// A transport that awaits exactly one accounting record for every finished request before it
/// publishes the reply, for successes, provider errors and aborts alike.
pub struct AccountedSummaryRuntime {
    inner: Arc<dyn SummaryRuntimePort>,
    accounting: SummaryAccounting,
    before_refusal: Option<SummaryRefusal>,
}

impl AccountedSummaryRuntime {
    /// Wrap `inner` with `accounting`.
    pub fn new(inner: Arc<dyn SummaryRuntimePort>, accounting: SummaryAccounting) -> Self {
        Self { inner, accounting, before_refusal: None }
    }

    /// Attach a `beforeSummaryRefusal` check evaluated before dispatching to `inner`.
    pub fn with_refusal(mut self, before_refusal: SummaryRefusal) -> Self {
        self.before_refusal = Some(before_refusal);
        self
    }

    /// Start one accounted continuation summary: the same refusal check and accounting as
    /// [`AccountedSummaryRuntime::start_summary`].
    pub fn start_continuation(&self, request: ContinuationRequest) -> SharedSummaryCall {
        let inner = self.inner.clone();
        let accounting = self.accounting.clone();
        let before_refusal = self.before_refusal.clone();
        let fut: BoxFuture<'static, Result<AssistantMessage, AgentError>> = Box::pin(async move {
            if let Some(refusal) = before_refusal
                && let Some(reason) = refusal().await
            {
                return Err(AgentError::new(reason));
            }
            let model = request.model.clone();
            match inner.complete_continuation(request).await {
                Ok(message) => {
                    (accounting)(message.clone()).await;
                    Ok(message)
                }
                Err(error) => {
                    let mut failed = AssistantMessage::pending(&model, 0.0);
                    failed.stop_reason = StopReason::Error;
                    failed.error_message = Some(error.0.clone());
                    (accounting)(failed).await;
                    Err(error)
                }
            }
        });
        SharedSummaryCall { future: fut.shared() }
    }

    /// Start one accounted summary request whose `.result()` can be awaited multiple times.
    pub fn start_summary(&self, request: CompletionRequest, meta: SummaryRequestMeta) -> SharedSummaryCall {
        let inner = self.inner.clone();
        let accounting = self.accounting.clone();
        let before_refusal = self.before_refusal.clone();
        let fut: BoxFuture<'static, Result<AssistantMessage, AgentError>> = Box::pin(async move {
            if let Some(refusal) = before_refusal
                && let Some(reason) = refusal().await
            {
                return Err(AgentError::new(reason));
            }
            let model = request.model.clone();
            match inner.complete_summary(request, meta).await {
                Ok(message) => {
                    (accounting)(message.clone()).await;
                    Ok(message)
                }
                Err(error) => {
                    // A transport that failed without a reply still finished one request: record it
                    // as a zero-usage error, as pi-ai's error stream event would carry.
                    let mut failed = AssistantMessage::pending(&model, 0.0);
                    failed.stop_reason = StopReason::Error;
                    failed.error_message = Some(error.0.clone());
                    (accounting)(failed).await;
                    Err(error)
                }
            }
        });
        SharedSummaryCall { future: fut.shared() }
    }
}

#[async_trait]
impl SummaryRuntimePort for AccountedSummaryRuntime {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        self.start_summary(request, meta).result().await
    }

    async fn complete_continuation(&self, request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        self.start_continuation(request).result().await
    }
}

/// The prompt-cache payload hook a summary request shares with the chat's foreground turns,
/// reading the chat's registered stable head from [`StableHeadRegistry`].
pub fn summary_payload_hook(
    registry: &StableHeadRegistry,
    model: &Model,
    session_id: Option<&str>,
    host_on_payload: Option<PayloadHook>,
) -> Option<PayloadHook> {
    prompt_cache_payload_hook(&model.api, registry.head_for(session_id).map(str::to_owned), host_on_payload)
}

/// Apply the chat's prompt-cache breakpoints to an outgoing summary payload using the same
/// [`StableHeadRegistry`] the chat's foreground turns populate.
pub fn apply_summary_cache_breakpoints(
    payload: &Value,
    registry: &StableHeadRegistry,
    model: &Model,
    session_id: Option<&str>,
) -> Value {
    let Some(hook) = summary_payload_hook(registry, model, session_id, None) else {
        return payload.clone();
    };
    let payload_model = aiden_generation_core::prompt_cache::PayloadModel {
        api: model.api.clone(),
        id: model.id.clone(),
        name: (!model.name.is_empty()).then(|| model.name.clone()),
    };
    hook(payload, &payload_model).unwrap_or_else(|| payload.clone())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use aiden_agent_core::CancelSignal;

    use super::*;

    struct FailingTransport;

    #[async_trait]
    impl SummaryRuntimePort for FailingTransport {
        async fn complete_summary(
            &self,
            _request: CompletionRequest,
            _meta: SummaryRequestMeta,
        ) -> Result<AssistantMessage, AgentError> {
            Err(AgentError::new("socket closed"))
        }
    }

    #[tokio::test]
    async fn a_transport_failure_without_a_reply_still_records_one_zero_usage_error() {
        let records: Arc<Mutex<Vec<AssistantMessage>>> = Arc::default();
        let sink = records.clone();
        let accounted = AccountedSummaryRuntime::new(
            Arc::new(FailingTransport),
            Arc::new(move |message| {
                sink.lock().unwrap().push(message);
                Box::pin(async {})
            }),
        );
        let request = CompletionRequest {
            model: aiden_pi_ai::faux::faux_model(),
            system_prompt: String::new(),
            messages: Vec::new(),
            max_tokens: 100.0,
            temperature: None,
            reasoning: None,
            signal: CancelSignal::new(),
        };
        let call = accounted.start_summary(request, SummaryRequestMeta::default());
        assert_eq!(call.result().await.unwrap_err().0, "socket closed");
        assert_eq!(call.result().await.unwrap_err().0, "socket closed");
        let records = records.lock().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].stop_reason, StopReason::Error);
        assert_eq!(records[0].usage.total_tokens, 0.0);
    }
}
