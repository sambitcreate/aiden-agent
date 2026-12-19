//! The "Loading model" status of a local provider's turn (`llm-client.ts`'s `loadMonitor` around
//! `startLocalModelLoadMonitor`): while the turn waits on its first answer, the local server is
//! asked whether the model is resident, and the window shows `model_loading` until it is.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use aiden_chat_orchestration::service::GenerationSink;
use aiden_generation_core::contracts::{GenerationEvent, GenerationEventBody, GenerationOwner, StatusPhase};
use aiden_json::Object;
use aiden_provider_prefs::helpers::is_local_provider_deployment;
use aiden_provider_prefs::types::Provider;
use aiden_providers::http::HttpFetch;
use aiden_providers::local_runtime_status::{
    LOCAL_RUNTIME_POLL_INTERVAL_MS, LocalModelLoadEvent, LocalModelLoadMonitor,
};

/// Forwards every event to `inner` and ends a stream's monitor on its first model output.
pub struct ModelLoadSink {
    inner: Arc<dyn GenerationSink>,
    fetch: Arc<dyn HttpFetch>,
    monitors: Mutex<HashMap<String, LocalModelLoadMonitor>>,
}

impl ModelLoadSink {
    /// Wraps `inner`; probes go through `fetch`.
    pub fn new(inner: Arc<dyn GenerationSink>, fetch: Arc<dyn HttpFetch>) -> Self {
        Self { inner, fetch, monitors: Mutex::default() }
    }

    /// Watch `stream_id` while `provider` may be loading `model`. A hosted provider is never
    /// probed.
    pub fn watch(&self, stream_id: &str, owner: &GenerationOwner, provider: Provider, model: &str) {
        if !is_local_provider_deployment(provider.deployment.as_deref(), Some(&provider.base_url)) {
            return;
        }
        let inner: Weak<dyn GenerationSink> = Arc::downgrade(&self.inner);
        let (stream, owner) = (stream_id.to_owned(), owner.clone());
        let report = Arc::new(move |event: LocalModelLoadEvent| {
            let Some(inner) = inner.upgrade() else { return };
            let phase = match event {
                LocalModelLoadEvent::Loading => StatusPhase::ModelLoading,
                LocalModelLoadEvent::Ready => StatusPhase::ModelReady,
            };
            inner.emit(GenerationEvent {
                owner: owner.clone(),
                stream_id: stream.clone(),
                body: GenerationEventBody::Status { phase, fields: Object::new() },
            });
        });
        let monitor = LocalModelLoadMonitor::start(
            Arc::clone(&self.fetch),
            provider,
            model.to_owned(),
            Duration::from_millis(LOCAL_RUNTIME_POLL_INTERVAL_MS),
            report,
        );
        self.monitors.lock().unwrap_or_else(PoisonError::into_inner).insert(stream_id.to_owned(), monitor);
    }

    fn take(&self, stream_id: &str) -> Option<LocalModelLoadMonitor> {
        self.monitors.lock().unwrap_or_else(PoisonError::into_inner).remove(stream_id)
    }
}

impl GenerationSink for ModelLoadSink {
    fn emit(&self, event: GenerationEvent) {
        match &event.body {
            // `noteModelBecameReady`.
            GenerationEventBody::Delta { reset: false, .. } | GenerationEventBody::ReasoningDelta { .. } => {
                if let Some(monitor) = self.take(&event.stream_id) {
                    monitor.finish();
                }
            }
            // `endLoadMonitor(..., false)`: the ended stream clears its own status.
            GenerationEventBody::Done(_) | GenerationEventBody::Error { .. } => drop(self.take(&event.stream_id)),
            _ => {}
        }
        self.inner.emit(event);
    }
}

#[cfg(test)]
mod tests {
    use aiden_json::JsString;
    use aiden_providers::http::{FetchError, FetchRequest, FetchResponse};

    use super::*;

    struct Recorded(Mutex<std::sync::mpsc::Sender<GenerationEventBody>>);
    impl GenerationSink for Recorded {
        fn emit(&self, event: GenerationEvent) {
            self.0.lock().unwrap().send(event.body).unwrap();
        }
    }

    struct Cold;
    impl HttpFetch for Cold {
        fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
            assert_eq!(request.url, "http://127.0.0.1:11434/api/ps");
            Ok(FetchResponse::json(200, r#"{"models":[]}"#))
        }
    }

    fn phase(body: GenerationEventBody) -> Option<StatusPhase> {
        match body {
            GenerationEventBody::Status { phase, .. } => Some(phase),
            _ => None,
        }
    }

    #[test]
    fn a_cold_local_model_shows_loading_until_its_first_delta() {
        let (sender, events) = std::sync::mpsc::channel();
        let sink = ModelLoadSink::new(Arc::new(Recorded(Mutex::new(sender))), Arc::new(Cold));
        let provider = Provider {
            id: "ollama".to_owned(),
            base_url: "http://127.0.0.1:11434/v1".to_owned(),
            deployment: Some("local".to_owned()),
            ..Provider::default()
        };
        sink.watch("stream", &crate::app::owner(), provider, "gemma4");
        let next = || events.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(phase(next()), Some(StatusPhase::ModelLoading));
        sink.emit(GenerationEvent {
            owner: crate::app::owner(),
            stream_id: "stream".to_owned(),
            body: GenerationEventBody::Delta { delta: JsString::from("Hi"), reset: false },
        });
        assert_eq!(phase(next()), Some(StatusPhase::ModelReady));
        assert!(matches!(next(), GenerationEventBody::Delta { .. }));
    }
}
