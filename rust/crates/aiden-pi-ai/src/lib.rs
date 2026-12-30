//! Port of the pi-ai 1.10.0 subset Aiden uses: messages, `Model`, usage and cost, the
//! `AssistantMessageEvent` stream, the protocols of [`api`], the faux provider, Anthropic OAuth
//! refresh and the bundled catalog.
//!
//! Tier 3 headless crate (docs/plans/rust-rune-port-plan.md, section 2.2). Each protocol is
//! split into a pure request builder (`build_request`) and a pure stream parser fed with SSE
//! frames, so both are tested byte for byte against pi-ai without a network. [`transport`]
//! drives them over `ureq` on a worker thread with an [`event::AbortHandle`]; there is no async
//! runtime.

#![forbid(unsafe_code)]

pub mod api;
pub mod auth;
pub mod aws;
pub mod catalog;
pub mod catalog_generated;
pub mod credential_http;
pub mod env_api_keys;
pub mod error;
pub mod event;
pub mod faux;
pub mod google_credentials;
pub mod hash;
pub mod json_parse;
pub mod models;
pub mod options;
pub mod prompt_cache_lifetimes;
pub mod provider_env;
mod provider_requests;
pub mod sse;
pub mod streaming_json;
pub mod transcript;
pub mod transform;
pub mod transport;
pub mod types;

/// `PI_AI_VERSION`.
pub const PI_AI_VERSION: &str = "1.10.0";

pub use event::{AbortHandle, AssistantMessageEvent, EventStream, WeakAbortHandle};
pub use types::*;
