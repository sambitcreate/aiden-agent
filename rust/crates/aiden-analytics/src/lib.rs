//! Product analytics for the Rust port (`main/services/analytics/`): the event registry and prop
//! specs, the consent model, id sanitizers, flood control, the outgoing guard, and an
//! [`AnalyticsService`] over a [`ServiceTransport`].
//!
//! Every build in the default feature set contains exactly two transports, [`NoopTransport`] and
//! [`LogTransport`], neither of which touches the network. `PostHogTransport` (the fixed PostHog US
//! host) exists only with the `distribution` cargo feature, and its key is compiled in from the
//! build environment. Only registry events leave: never chats, prompts, files, paths, credentials
//! or free text (AGENTS.md "Network and privacy").

#![forbid(unsafe_code)]

pub mod build_config;
pub mod commands;
pub mod consent;
pub mod core;
pub mod crash;
pub mod crash_capture;
pub mod diagnostic_contract;
pub mod diagnostic_health;
pub mod diagnostic_journal;
pub mod diagnostic_ref_salt;
pub mod diagnostic_support;
pub mod event;
pub mod events;
pub mod feature_reports;
pub mod ids;
pub mod renderer_diagnostics;
pub mod report;
pub mod sanitize;
pub mod service;
pub mod subagent_diagnostics;
pub mod time;
pub mod transport;

pub use crate::build_config::{ANALYTICS_BUILD_CONFIG, AnalyticsBuildConfig, Channel};
pub use crate::consent::{AnalyticsState, BlockReason, SendStatus};
pub use crate::core::{
    AnalyticsCore, AnalyticsMessage, ExceptionContext, ExceptionLevel, ExceptionOrigin, ExceptionProcessType,
    ExceptionSource, SuperProperties, validate_outgoing_event,
};
pub use crate::event::Event;
pub use crate::events::AnalyticsEventName;
pub use crate::sanitize::{ErrorInput, SanitizedException, sanitize_exception};
pub use crate::service::{AnalyticsService, AnalyticsStatus};
#[cfg(feature = "distribution")]
pub use crate::transport::PostHogTransport;
pub use crate::transport::{LogTransport, NoopTransport, ServiceTransport, TransportKind, available_transports};
