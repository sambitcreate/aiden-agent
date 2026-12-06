//! `main/services/pi-provider-compatibility.ts`: reviewed transports Aiden adds over the pinned
//! Pi release, dispatched by `model.api`.
//!
//! A pinned provider may catalog an API whose transport it predates (`opencode-go` and
//! `openai-responses`). [`additional_aiden_pi_apis`] is the catalog half of that compatibility;
//! this module is the transport half: a provider's streams with a reviewed implementation per
//! API, and every other API left on the provider's own dispatcher.
//! [`crate::runtime::resolve_model_runtime_with`] applies it to every native turn.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_pi_ai::EventStream;
use aiden_pi_ai::api::{HttpRequest, ProtocolStream};
use aiden_pi_ai::transport::prepare;
use aiden_pi_ai::types::{Context, Model, SimpleStreamOptions};

use crate::pi_remote_catalog::additional_aiden_pi_apis;
use crate::runtime::{RuntimeStreamOptions, StreamSimple};

/// `ProviderStreams["stream"]`: the low-level protocol dispatch for one API. The pinned
/// transport's implementation is [`prepare`], which builds the request and parser the driver
/// runs.
pub type Stream = dyn Fn(&Model, &Context, &SimpleStreamOptions, f64) -> Result<(HttpRequest, Box<dyn ProtocolStream>), String>
    + Send
    + Sync;

/// `ProviderStreams`: the two streaming entry points one API exposes.
#[derive(Clone)]
pub struct ProviderStreams {
    /// `stream(model, context, options)`.
    pub stream: Arc<Stream>,
    /// `streamSimple(model, context, options)`.
    pub stream_simple: Arc<StreamSimple>,
}

/// `overrides: Partial<Record<Api, ProviderStreams>>`.
pub type ProviderStreamOverrides = HashMap<String, ProviderStreams>;

/// The pinned transports around `provider`: [`prepare`] for the low-level entry and the
/// provider's own dispatcher for `streamSimple`.
pub fn pinned_streams(provider: Arc<StreamSimple>) -> ProviderStreams {
    ProviderStreams { stream: Arc::new(prepare), stream_simple: provider }
}

/// `withProviderStreamOverrides`: dispatch every call by `model.api`; an API without a reviewed
/// transport keeps the provider's own implementation.
pub struct ProviderWithStreamOverrides {
    provider: ProviderStreams,
    overrides: ProviderStreamOverrides,
}

impl ProviderWithStreamOverrides {
    /// `withProviderStreamOverrides(provider, overrides)`.
    pub fn wrap(provider: ProviderStreams, overrides: ProviderStreamOverrides) -> Self {
        Self { provider, overrides }
    }

    /// `provider.stream(model, context, options)`.
    pub fn stream(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
        now: f64,
    ) -> Result<(HttpRequest, Box<dyn ProtocolStream>), String> {
        match self.overrides.get(&model.api) {
            Some(streams) => (streams.stream)(model, context, options, now),
            None => (self.provider.stream)(model, context, options, now),
        }
    }

    /// `provider.streamSimple(model, context, options)`.
    pub fn stream_simple(
        &self,
        model: &Model,
        context: &Context,
        options: &RuntimeStreamOptions,
    ) -> Result<EventStream, String> {
        match self.overrides.get(&model.api) {
            Some(streams) => (streams.stream_simple)(model, context, options),
            None => (self.provider.stream_simple)(model, context, options),
        }
    }
}

/// `withProviderStreamOverrides(provider, overrides)`: wraps `provider`'s `stream` and
/// `streamSimple` entry points to dispatch overridden APIs by `model.api`.
pub fn with_provider_stream_overrides(
    provider: ProviderStreams,
    overrides: ProviderStreamOverrides,
) -> ProviderWithStreamOverrides {
    ProviderWithStreamOverrides::wrap(provider, overrides)
}

/// `withAidenPiCompatibility`: add the reviewed transports `provider_id` needs over the pinned
/// dispatcher. Rust's pinned transport already serves every Aiden API, so a reviewed API reuses
/// the same implementation; the wrapper is the dispatch seam Pi's provider object exposes.
pub fn with_aiden_pi_compatibility(provider_id: &str, stream: Arc<StreamSimple>) -> Arc<StreamSimple> {
    let mut overrides = ProviderStreamOverrides::new();
    for api in additional_aiden_pi_apis(provider_id) {
        overrides.insert(api.to_owned(), pinned_streams(Arc::clone(&stream)));
    }
    let wrapped = with_provider_stream_overrides(pinned_streams(stream), overrides);
    Arc::new(move |model, context, options| wrapped.stream_simple(model, context, options))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use aiden_pi_ai::AbortHandle;

    use super::*;

    fn ended() -> EventStream {
        let (_, receiver) = mpsc::channel();
        EventStream::new(receiver, AbortHandle::new())
    }

    #[test]
    fn compatibility_wrapper_dispatches_additional_and_default_apis() {
        let calls = Arc::new(AtomicUsize::new(0));
        let base: Arc<StreamSimple> = {
            let calls = Arc::clone(&calls);
            Arc::new(move |_model, _context, _options| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(ended())
            })
        };
        let opencode_go = with_aiden_pi_compatibility("opencode-go", Arc::clone(&base));
        let anthropic = with_aiden_pi_compatibility("anthropic", base);
        let responses = Model { api: "openai-responses".to_owned(), ..Model::default() };
        let messages = Model { api: "anthropic-messages".to_owned(), ..Model::default() };
        opencode_go(&responses, &Context::default(), &RuntimeStreamOptions::default()).unwrap();
        opencode_go(&messages, &Context::default(), &RuntimeStreamOptions::default()).unwrap();
        anthropic(&messages, &Context::default(), &RuntimeStreamOptions::default()).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}
