//! `main/services/pi-provider-compatibility.ts`: reviewed transports Aiden adds over the pinned
//! Pi release, dispatched by `model.api`.
//!
//! A pinned provider may catalog an API whose transport it predates.
//! [`crate::pi_remote_catalog::additional_aiden_pi_apis`] is the catalog half of that
//! compatibility; this module is the transport half: a provider's streams with a reviewed
//! implementation per API, and every other API left on the provider's own dispatcher. Pi 1.10.0
//! needs neither, so both halves are pass-through hooks that
//! [`crate::runtime::resolve_model_runtime_with`] still applies to every native turn.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_pi_ai::EventStream;
use aiden_pi_ai::api::{HttpRequest, ProtocolStream};
use aiden_pi_ai::types::{Context, Model, SimpleStreamOptions};

use crate::runtime::{RuntimeStreamOptions, StreamSimple};

/// `ProviderStreams["stream"]`: the low-level protocol dispatch for one API. The pinned
/// transport's implementation is [`aiden_pi_ai::transport::prepare`], which builds the request
/// and parser the driver runs.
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

/// `adaptGoogleXHighStreamOptions`: Pi 1.10.0 maps Google `xhigh` itself on both
/// `google-generative-ai` and `google-vertex` (and falls back to the `high` budget for
/// budget-based Gemini 2.5 models), so the options pass through unchanged. Kept, as main keeps
/// it, as the hook the desktop and `aiden serve` call sites share.
pub fn adapt_google_xhigh_stream_options(_model: &Model, options: &RuntimeStreamOptions) -> RuntimeStreamOptions {
    options.clone()
}

/// `withAidenPiCompatibility`: the hook that adds reviewed transports or capabilities over the
/// pinned dispatcher. Pi 1.10.0 ships `opencode-go`'s `openai-responses` transport and Google
/// `xhigh` thinking, so no provider needs one on the 1.10.0 line and the stream passes through.
pub fn with_aiden_pi_compatibility(_provider_id: &str, stream: Arc<StreamSimple>) -> Arc<StreamSimple> {
    stream
}
