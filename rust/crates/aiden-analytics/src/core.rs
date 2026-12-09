//! The transport-agnostic heart of product analytics (`analytics-core.ts`): validate against the
//! registry, attach super properties, apply flood control, and hand a finished message to the
//! transport. It never panics into or fails the caller.
//!
//! Exception capture rebuilds the report from the [sanitizer](crate::sanitize) first and re-checks
//! it again at the outgoing guard, so a payload a call site forged never leaves the device.

use std::collections::HashMap;
use std::sync::Mutex;

use aiden_json::{Object, Value};

use crate::events::{
    AnalyticsEventName, EXCEPTION_EVENT, EXCEPTION_PROPERTIES, SUPER_PROPERTIES, is_valid_prop_value, pick_valid_props,
    spec_of,
};
use crate::sanitize::{
    ErrorInput, MAX_CAUSE_DEPTH, SanitizedError, SanitizedException, parse_sanitized_error, sanitize_exception,
    uptime_bucket,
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

/// `ExceptionContext["source"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionSource {
    /// The main process.
    Main,
    /// The renderer.
    Renderer,
    /// The headless server.
    Server,
}

impl ExceptionSource {
    /// The wire value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Renderer => "renderer",
            Self::Server => "server",
        }
    }
}

/// `ExceptionContext["level"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionLevel {
    /// The process died.
    Fatal,
    /// An uncaught error the process survived.
    Error,
}

impl ExceptionLevel {
    /// The wire value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fatal => "fatal",
            Self::Error => "error",
        }
    }
}

/// `ExceptionContext["processType"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionProcessType {
    /// The Electron browser process.
    Browser,
    /// A renderer.
    Renderer,
    /// A utility process.
    Utility,
    /// The headless server.
    Server,
}

impl ExceptionProcessType {
    /// The wire value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Renderer => "renderer",
            Self::Utility => "utility",
            Self::Server => "server",
        }
    }
}

/// `ExceptionContext["origin"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionOrigin {
    /// An uncaught exception.
    UncaughtException,
    /// An unhandled rejection.
    UnhandledRejection,
    /// A renderer `error` event.
    WindowError,
    /// A crash replayed on the next launch.
    PendingCrash,
}

impl ExceptionOrigin {
    /// The wire value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UncaughtException => "uncaught_exception",
            Self::UnhandledRejection => "unhandled_rejection",
            Self::WindowError => "window_error",
            Self::PendingCrash => "pending_crash",
        }
    }
}

/// `ExceptionContext`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExceptionContext {
    /// Where the error happened.
    pub source: ExceptionSource,
    /// Whether the process died.
    pub level: ExceptionLevel,
    /// Which process, when known.
    pub process_type: Option<ExceptionProcessType>,
    /// What raised it, when known.
    pub origin: Option<ExceptionOrigin>,
    /// Process uptime in fractional seconds.
    pub uptime_seconds: Option<f64>,
    /// A crash replayed on the next launch is reported against the version that crashed.
    pub app_version: Option<String>,
    /// One id for a crash sent twice, so the server keeps one copy.
    pub event_id: Option<String>,
    /// When a replayed crash happened, not when it was sent.
    pub occurred_at: Option<String>,
}

impl ExceptionContext {
    /// A context with only the required fields.
    pub fn new(source: ExceptionSource, level: ExceptionLevel) -> Self {
        Self {
            source,
            level,
            process_type: None,
            origin: None,
            uptime_seconds: None,
            app_version: None,
            event_id: None,
            occurred_at: None,
        }
    }

    /// The properties this context contributes, validated by the registry.
    fn props(&self) -> Option<Object> {
        let mut o = Object::new();
        o.insert("source", self.source.as_str().into());
        o.insert("level", self.level.as_str().into());
        if let Some(process_type) = self.process_type {
            o.insert("process_type", process_type.as_str().into());
        }
        if let Some(origin) = self.origin {
            o.insert("origin", origin.as_str().into());
        }
        if let Some(seconds) = self.uptime_seconds {
            o.insert("uptime_bucket", uptime_bucket(seconds).into());
        }
        pick_valid_props(EXCEPTION_PROPERTIES, Some(&o))
    }
}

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
    app_roots: Vec<String>,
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
    /// Absolute paths or URL prefixes of the app bundle (`appRoots`).
    pub app_roots: Vec<String>,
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
            app_roots: options.app_roots,
            limits: options.limits.unwrap_or(DEFAULT_ANALYTICS_LIMITS),
            on_internal_error: options.on_internal_error,
            flood: Mutex::new(Flood::default()),
        }
    }

    /// `appRoots`: the paths the sanitizer rewrites frames under.
    pub fn app_roots(&self) -> &[String] {
        &self.app_roots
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

    /// `send`: attach super properties and the overrides, and hand the message to the transport.
    fn send(
        &self,
        event: &str,
        properties: Object,
        app_version: Option<&str>,
        event_id: Option<&str>,
        occurred_at: Option<&str>,
    ) -> Option<AnalyticsMessage> {
        let super_properties = self.super_properties.as_ref()?;
        let distinct_id = (self.distinct_id)()?;
        let app_version = match app_version {
            Some(version) => {
                let mut override_props = Object::new();
                override_props.insert("app_version", version.into());
                if pick_valid_props(&[("app_version", crate::events::VERSION)], Some(&override_props)).is_some() {
                    version.to_owned()
                } else {
                    super_properties.get("app_version").and_then(Value::as_str).unwrap_or_default().to_owned()
                }
            }
            None => super_properties.get("app_version").and_then(Value::as_str).unwrap_or_default().to_owned(),
        };
        let mut properties = properties;
        for (key, value) in super_properties {
            if key != "app_version" {
                properties.insert(key.as_str(), value.clone());
            }
        }
        properties.insert("app_version", app_version.into());
        properties.insert(PERSONLESS, Value::Bool(false));
        Some(AnalyticsMessage {
            distinct_id,
            event: event.to_owned(),
            properties,
            uuid: event_id.map(str::to_owned),
            timestamp: occurred_at.map(str::to_owned),
        })
    }

    /// Validate and finish a message without sending it (the service sends some messages on
    /// their own request, such as `analytics_disabled`).
    pub fn prepare(&self, event: &str, props: Option<&Object>) -> Option<AnalyticsMessage> {
        let name = AnalyticsEventName::parse(event)?;
        let picked = pick_valid_props(name.props(), props)?;
        if name == AnalyticsEventName::AppCrashed && !self.admit_exception(None, true) {
            return None;
        }
        self.send(event, picked, None, None, None)
    }

    /// `captureException`: sanitize a thrown error, then capture it.
    pub fn capture_exception(&self, error: &ErrorInput, context: &ExceptionContext) -> bool {
        let exception = sanitize_exception(error, &self.app_roots);
        self.capture_sanitized_exception(&exception, context)
    }

    /// Build the `$exception` message a capture would send, without sending it. The service uses
    /// this for a fatal crash, which must reach the disk before the transport sees anything.
    pub fn prepare_exception(
        &self,
        exception: &SanitizedException,
        context: &ExceptionContext,
    ) -> Option<AnalyticsMessage> {
        (self.distinct_id)()?;
        if !self.admit_exception(Some(&exception.fingerprint), context.level == ExceptionLevel::Fatal) {
            return None;
        }
        let mut properties = context.props()?;
        let list = exception_list(exception, context.source);
        properties.insert("$exception_list", Value::Array(list));
        properties.insert("$exception_level", context.level.as_str().into());
        properties.insert("$exception_fingerprint", exception.fingerprint.as_str().into());
        self.send(
            EXCEPTION_EVENT,
            properties,
            context.app_version.as_deref(),
            context.event_id.as_deref(),
            context.occurred_at.as_deref(),
        )
    }

    /// `captureSanitizedException`: one report per admitted failure, with PostHog's
    /// `$exception_list` (outermost caller first) and the sanitizer's fingerprint.
    pub fn capture_sanitized_exception(&self, exception: &SanitizedException, context: &ExceptionContext) -> bool {
        let Some(message) = self.prepare_exception(exception, context) else { return false };
        match self.transport.capture(message) {
            Ok(()) => true,
            Err(error) => {
                self.report_internal(&error);
                false
            }
        }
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

const EXCEPTION_PLATFORMS: &[&str] = &["node:javascript", "web:javascript"];
const EXCEPTION_LEVELS: &[&str] = &["fatal", "error"];

fn exception_platform(source: ExceptionSource) -> &'static str {
    match source {
        ExceptionSource::Renderer => "web:javascript",
        ExceptionSource::Main | ExceptionSource::Server => "node:javascript",
    }
}

fn build_exception_list(errors: &[SanitizedError], platform: &str, handled: bool) -> Vec<Value> {
    errors
        .iter()
        .enumerate()
        .map(|(index, error)| {
            let mut entry = Object::new();
            entry.insert("type", error.type_name.as_str().into());
            entry.insert("value", error.value.as_str().into());
            let mut mechanism = Object::new();
            if index == 0 {
                mechanism.insert("type", "generic".into());
                mechanism.insert("handled", handled.into());
                mechanism.insert("synthetic", false.into());
                mechanism.insert("exception_id", Value::Number(0.0));
            } else {
                mechanism.insert("type", "chained".into());
                mechanism.insert("source", "cause".into());
                mechanism.insert("synthetic", false.into());
                mechanism.insert("exception_id", Value::Number(index as f64));
                mechanism.insert("parent_id", Value::Number(index as f64 - 1.0));
            }
            entry.insert("mechanism", Value::Object(mechanism));
            let mut stacktrace = Object::new();
            stacktrace.insert("type", "raw".into());
            let frames = error
                .frames
                .iter()
                .rev()
                .map(|frame| {
                    let mut o = Object::new();
                    o.insert("platform", platform.into());
                    o.insert("filename", frame.filename.as_str().into());
                    o.insert("function", frame.function.as_str().into());
                    if let (Some(lineno), Some(colno)) = (frame.lineno, frame.colno) {
                        o.insert("lineno", Value::Number(lineno as f64));
                        o.insert("colno", Value::Number(colno as f64));
                    }
                    o.insert("in_app", frame.in_app.into());
                    Value::Object(o)
                })
                .collect();
            stacktrace.insert("frames", Value::Array(frames));
            entry.insert("stacktrace", Value::Object(stacktrace));
            Value::Object(entry)
        })
        .collect()
}

fn exception_list(exception: &SanitizedException, source: ExceptionSource) -> Vec<Value> {
    // Only crashes and uncaught errors are reported, so none was handled.
    build_exception_list(&exception.errors, exception_platform(source), false)
}

fn record_of(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object)
}

/// Rebuilds a `$exception_list` from scratch, admitting only what `exception_list` could have
/// produced from a sanitized exception.
fn valid_exception_list(value: Option<&Value>, source: Option<&str>) -> Option<Vec<Value>> {
    let value = value?.as_array()?;
    if value.is_empty() || value.len() > MAX_CAUSE_DEPTH + 1 {
        return None;
    }
    let server = source == Some("server");
    let mut platform: Option<String> = None;
    let mut handled = true;
    let mut errors = Vec::with_capacity(value.len());
    for (index, raw) in value.iter().enumerate() {
        let entry = record_of(Some(raw))?;
        let frames = record_of(entry.get("stacktrace"))?.get("frames")?.as_array()?;
        if index == 0 {
            handled = record_of(entry.get("mechanism"))?.get("handled")?.as_bool()?;
        }
        let mut v8_frames = Vec::with_capacity(frames.len());
        for raw_frame in frames.iter().rev() {
            let frame = record_of(Some(raw_frame))?;
            let frame_platform = frame.get("platform")?.as_str()?;
            if !EXCEPTION_PLATFORMS.contains(&frame_platform) {
                return None;
            }
            if let Some(platform) = &platform
                && platform != frame_platform
            {
                return None;
            }
            platform = Some(frame_platform.to_owned());
            let mut v8 = Object::new();
            v8.insert("filename", frame.get("filename")?.clone());
            v8.insert("function", frame.get("function")?.clone());
            if let Some(lineno) = frame.get("lineno") {
                v8.insert("lineno", lineno.clone());
            }
            if let Some(colno) = frame.get("colno") {
                v8.insert("colno", colno.clone());
            }
            v8.insert("inApp", frame.get("in_app")?.clone());
            v8_frames.push(Value::Object(v8));
        }
        let mut error = Object::new();
        error.insert("type", entry.get("type")?.clone());
        error.insert("value", entry.get("value")?.clone());
        error.insert("frames", Value::Array(v8_frames));
        errors.push(parse_sanitized_error(Some(&Value::Object(error)), server)?);
    }
    let platform = platform
        .unwrap_or_else(|| if source == Some("renderer") { "web:javascript" } else { "node:javascript" }.to_owned());
    Some(build_exception_list(&errors, &platform, handled))
}

fn is_fingerprint(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// `validateOutgoingEvent`: the last line of defence, run on every outgoing message. Only registry
/// events, only their declared properties plus super properties, validated exception fields on
/// `$exception`, and never person, group or any other `$` data (`$process_person_profile: false`
/// is set). Returns the cleaned properties, or `None` to drop the message.
pub fn validate_outgoing_event(event: &str, properties: Option<&Object>) -> Option<Object> {
    let allowed = if let Some(name) = AnalyticsEventName::parse(event) {
        name.props()
    } else if event == EXCEPTION_EVENT {
        EXCEPTION_PROPERTIES
    } else {
        return None;
    };
    let source = properties.into_iter().flatten();
    let mut cleaned = Object::new();
    if event == EXCEPTION_EVENT {
        let lookup = |key: &str| properties.and_then(|p| p.get(key));
        let list = valid_exception_list(lookup("$exception_list"), lookup("source").and_then(Value::as_str))?;
        let level = lookup("$exception_level")?.as_str()?;
        if !EXCEPTION_LEVELS.contains(&level) {
            return None;
        }
        let fingerprint = lookup("$exception_fingerprint")?.as_str()?;
        if !is_fingerprint(fingerprint) {
            return None;
        }
        cleaned.insert("$exception_list", Value::Array(list));
        cleaned.insert("$exception_level", level.into());
        cleaned.insert("$exception_fingerprint", fingerprint.into());
    }
    for (key, value) in source {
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
