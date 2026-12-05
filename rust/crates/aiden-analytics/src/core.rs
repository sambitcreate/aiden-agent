//! The transport-agnostic heart of product analytics (`analytics-core.ts`): validate against the
//! registry, attach super properties, apply flood control, and hand a finished message to the
//! transport. It never panics into or fails the caller.
//!
//! Exception capture (`captureException`, `$exception_list`) ports with the Rust crash sanitiser at
//! v0.3 (integrations.md R6); until then [`validate_outgoing_event`] rejects every `$exception`,
//! which is the fail-closed answer for a payload no v0.1 code path builds.

use std::collections::HashMap;
use std::sync::Mutex;

use aiden_json::{Object, Value};

use crate::events::{
    AnalyticsEventName, EXCEPTION_EVENT, PropsSpec, SUPER_PROPERTIES, is_valid_prop_value, pick_valid_props, spec_of,
};

/// A finished event, ready for a transport.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyticsMessage {
    /// The install id.
    pub distinct_id: String,
    /// The event name.
    pub event: String,
    /// Validated properties, super properties and `$process_person_profile: false`.
    pub properties: Object,
    /// A crash sent twice keeps one id (crash replay, v0.3).
    pub uuid: Option<String>,
    /// When a replayed crash happened (crash replay, v0.3).
    pub timestamp: Option<String>,
}

/// A transport failed to accept a message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TransportError(pub String);

/// `AnalyticsTransport`: where the core hands finished messages.
pub trait CoreTransport: Send + Sync {
    /// Accept one message.
    fn capture(&self, message: AnalyticsMessage) -> Result<(), TransportError>;
}

/// `AnalyticsLimits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalyticsLimits {
    /// Exceptions and `app_crashed` events per app session.
    pub max_exceptions_per_session: u32,
    /// Non-fatal repeats of the same exception fingerprint per app session.
    pub max_per_fingerprint: u32,
}

/// `DEFAULT_ANALYTICS_LIMITS`.
pub const DEFAULT_ANALYTICS_LIMITS: AnalyticsLimits =
    AnalyticsLimits { max_exceptions_per_session: 25, max_per_fingerprint: 3 };

/// `AnalyticsSuperProperties`, as values (validated when the core is created).
#[derive(Debug, Clone, PartialEq)]
pub struct SuperProperties {
    /// `app_version`.
    pub app_version: String,
    /// `platform`: darwin, linux, win32 or other.
    pub platform: String,
    /// `arch`: arm64, x64 or other.
    pub arch: String,
    /// `os_major`: 0–999.
    pub os_major: i64,
    /// `surface`: desktop or server.
    pub surface: String,
    /// `channel`: release, beta or dev.
    pub channel: String,
}

impl SuperProperties {
    /// The properties as an object in registry order.
    pub fn to_object(&self) -> Object {
        let mut o = Object::new();
        o.insert("app_version", self.app_version.as_str().into());
        o.insert("platform", self.platform.as_str().into());
        o.insert("arch", self.arch.as_str().into());
        o.insert("os_major", Value::Number(self.os_major as f64));
        o.insert("surface", self.surface.as_str().into());
        o.insert("channel", self.channel.as_str().into());
        o
    }
}

/// Where the distinct id comes from: `None` whenever sending is not allowed.
pub type DistinctId = Box<dyn Fn() -> Option<String> + Send + Sync>;
/// Where internal failures are reported (never throws).
pub type InternalErrorSink = Box<dyn Fn(&TransportError) + Send + Sync>;

#[derive(Default)]
struct Flood {
    session_exceptions: u32,
    fingerprints: HashMap<String, u32>,
}

/// `createAnalyticsCore`.
pub struct AnalyticsCore {
    transport: Box<dyn CoreTransport>,
    distinct_id: DistinctId,
    super_properties: Option<Object>,
    limits: AnalyticsLimits,
    on_internal_error: Option<InternalErrorSink>,
    flood: Mutex<Flood>,
}

impl std::fmt::Debug for AnalyticsCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnalyticsCore").field("limits", &self.limits).finish_non_exhaustive()
    }
}

/// `AnalyticsCoreOptions`.
pub struct CoreOptions {
    /// The transport.
    pub transport: Box<dyn CoreTransport>,
    /// `getDistinctId`.
    pub distinct_id: DistinctId,
    /// Attached to every event; invalid super properties disable sending entirely.
    pub super_properties: SuperProperties,
    /// Flood control (defaults when `None`).
    pub limits: Option<AnalyticsLimits>,
    /// `onInternalError`.
    pub on_internal_error: Option<InternalErrorSink>,
}

const PERSONLESS: &str = "$process_person_profile";

impl AnalyticsCore {
    /// A core over `options`.
    pub fn new(options: CoreOptions) -> Self {
        let super_properties = pick_valid_props(SUPER_PROPERTIES, Some(&options.super_properties.to_object()));
        Self {
            transport: options.transport,
            distinct_id: options.distinct_id,
            super_properties,
            limits: options.limits.unwrap_or(DEFAULT_ANALYTICS_LIMITS),
            on_internal_error: options.on_internal_error,
            flood: Mutex::new(Flood::default()),
        }
    }

    fn report_internal(&self, error: &TransportError) {
        if let Some(sink) = &self.on_internal_error {
            let call = std::panic::AssertUnwindSafe(|| sink(error));
            // Analytics must never take the app down, including through its logger.
            let _ignored = std::panic::catch_unwind(call);
        }
    }

    /// `admitException`: the session cap and, for non-fatal reports, the per-fingerprint cap.
    fn admit_exception(&self, fingerprint: Option<&str>, fatal: bool) -> bool {
        let mut flood = match self.flood.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if flood.session_exceptions >= self.limits.max_exceptions_per_session {
            return false;
        }
        if let Some(fingerprint) = fingerprint
            && !fatal
        {
            let seen = flood.fingerprints.get(fingerprint).copied().unwrap_or(0);
            if seen >= self.limits.max_per_fingerprint {
                return false;
            }
            flood.fingerprints.insert(fingerprint.to_owned(), seen + 1);
        }
        flood.session_exceptions += 1;
        true
    }

    /// Validate and finish a message without sending it (the service sends some messages on
    /// their own request, such as `analytics_disabled`).
    pub fn prepare(&self, event: &str, props: Option<&Object>) -> Option<AnalyticsMessage> {
        let name = AnalyticsEventName::parse(event)?;
        let picked = pick_valid_props(name.props(), props)?;
        let super_properties = self.super_properties.as_ref()?;
        let distinct_id = (self.distinct_id)()?;
        if name == AnalyticsEventName::AppCrashed && !self.admit_exception(None, true) {
            return None;
        }
        let mut properties = picked;
        for (key, value) in super_properties {
            properties.insert(key.as_str(), value.clone());
        }
        properties.insert(PERSONLESS, Value::Bool(false));
        Some(AnalyticsMessage { distinct_id, event: event.to_owned(), properties, uuid: None, timestamp: None })
    }

    /// `track` for untyped call sites: unknown events, missing or invalid required props drop the
    /// event; unknown props never leave. Returns whether the transport accepted it.
    pub fn track_raw(&self, event: &str, props: Option<&Object>) -> bool {
        let Some(message) = self.prepare(event, props) else { return false };
        match self.transport.capture(message) {
            Ok(()) => true,
            Err(error) => {
                self.report_internal(&error);
                false
            }
        }
    }

    /// `track` for a typed event.
    pub fn track(&self, event: &crate::Event) -> bool {
        self.track_raw(event.name().as_str(), Some(&event.props()))
    }

    /// `resetSession`: flood control starts over.
    pub fn reset_session(&self) {
        let mut flood = match self.flood.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *flood = Flood::default();
    }
}

/// The properties allowed on `event`: its registry props, or `None` for anything else.
fn allowed_props(event: &str) -> Option<PropsSpec> {
    AnalyticsEventName::parse(event).map(AnalyticsEventName::props)
}

/// `validateOutgoingEvent`: the last line of defence, run on every outgoing message. Only registry
/// events, only their declared properties plus super properties, and never person, group or any
/// other `$` data (`$process_person_profile: false` is set). Returns the cleaned properties, or
/// `None` to drop the message. `$exception` is rejected until crash reports port (v0.3).
pub fn validate_outgoing_event(event: &str, properties: Option<&Object>) -> Option<Object> {
    if event == EXCEPTION_EVENT {
        return None;
    }
    let allowed = allowed_props(event)?;
    let mut cleaned = Object::new();
    for (key, value) in properties.into_iter().flatten() {
        if key.starts_with('$') {
            continue;
        }
        let spec = spec_of(allowed, key).or_else(|| spec_of(SUPER_PROPERTIES, key));
        if let Some(spec) = spec
            && is_valid_prop_value(&spec, value)
        {
            cleaned.insert(key.as_str(), value.clone());
        }
    }
    cleaned.insert(PERSONLESS, Value::Bool(false));
    Some(cleaned)
}
