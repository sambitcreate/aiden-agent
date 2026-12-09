//! Crash persistence and journal classification (`main/services/analytics/analytics-crash.ts`).
//!
//! A fatal main-process exception cannot be sent before the process dies, so the already-sanitized
//! exception is written to userData synchronously and sent on the next launch. A run marker,
//! removed on a clean quit, tells the next launch that the previous run ended without one.

use std::path::Path;
use std::sync::Arc;

use aiden_json::{Object, Value};

use crate::core::{ExceptionContext, ExceptionLevel, ExceptionOrigin, ExceptionProcessType, ExceptionSource};
use crate::events::{EXCEPTION_PROPERTIES, is_valid_prop_value, spec_of};
use crate::sanitize::{MAX_CAUSE_DEPTH, SanitizedError, SanitizedException, parse_sanitized_error};
use crate::time::{is_parseable_date, to_iso_string};

/// A crash record waiting for the next launch.
pub const PENDING_CRASH_FILE: &str = "analytics-pending-crash.json";
/// Present while a launch runs; left behind by a crash.
pub const RUN_MARKER_FILE: &str = "analytics-run.marker";
const PENDING_CRASH_VERSION: f64 = 1.0;
const MAX_PENDING_CRASH_BYTES: usize = 64 * 1024;

/// A crash waiting to be sent.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingCrash {
    /// One id for a crash sent twice.
    pub id: String,
    /// When the crash happened.
    pub captured_at: String,
    /// The install id the person had allowed sending under.
    pub install_id: Option<String>,
    /// The run that wrote it.
    pub run_id: Option<String>,
    /// The sanitized exception.
    pub exception: SanitizedException,
    /// Where and when it happened.
    pub context: ExceptionContext,
}

/// Ownership fields for a pending record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingCrashIdentity {
    /// The record id (a fresh UUID when absent).
    pub id: Option<String>,
    /// The install id.
    pub install_id: Option<String>,
    /// The run id.
    pub run_id: Option<String>,
}

/// What `begin_run` found and wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunStart {
    /// This run's id.
    pub run_id: Option<String>,
    /// Whether the previous launch left its marker.
    pub previous_run_unclean: bool,
    /// The previous run's id, when the marker held a UUID.
    pub previous_run_id: Option<String>,
}

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase(),
        })
}

fn is_fingerprint(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn record(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object)
}

fn context_value(context: &ExceptionContext) -> Value {
    let mut o = Object::new();
    o.insert("source", context.source.as_str().into());
    o.insert("level", context.level.as_str().into());
    if let Some(process_type) = context.process_type {
        o.insert("processType", process_type.as_str().into());
    }
    if let Some(origin) = context.origin {
        o.insert("origin", origin.as_str().into());
    }
    if let Some(seconds) = context.uptime_seconds {
        o.insert("uptimeSeconds", Value::Number(seconds));
    }
    if let Some(version) = &context.app_version {
        o.insert("appVersion", version.as_str().into());
    }
    Value::Object(o)
}

fn parse_context(raw: Option<&Value>) -> Option<ExceptionContext> {
    let context = record(raw)?;
    let source = match context.get("source")?.as_str()? {
        "main" => ExceptionSource::Main,
        "renderer" => ExceptionSource::Renderer,
        "server" => ExceptionSource::Server,
        _ => return None,
    };
    let level = match context.get("level")?.as_str()? {
        "fatal" => ExceptionLevel::Fatal,
        "error" => ExceptionLevel::Error,
        _ => return None,
    };
    let process_type = match context.get("processType") {
        None => None,
        Some(value) => Some(match value.as_str()? {
            "browser" => ExceptionProcessType::Browser,
            "renderer" => ExceptionProcessType::Renderer,
            "utility" => ExceptionProcessType::Utility,
            "server" => ExceptionProcessType::Server,
            _ => return None,
        }),
    };
    let origin = match context.get("origin") {
        None => None,
        Some(value) => Some(match value.as_str()? {
            "uncaught_exception" => ExceptionOrigin::UncaughtException,
            "unhandled_rejection" => ExceptionOrigin::UnhandledRejection,
            "window_error" => ExceptionOrigin::WindowError,
            "pending_crash" => ExceptionOrigin::PendingCrash,
            _ => return None,
        }),
    };
    // The same specs `parseContext` checks: required source/level, optional process/origin.
    let mut checked = Object::new();
    checked.insert("source", source.as_str().into());
    checked.insert("level", level.as_str().into());
    if let Some(process_type) = process_type {
        checked.insert("process_type", process_type.as_str().into());
    }
    if let Some(origin) = origin {
        checked.insert("origin", origin.as_str().into());
    }
    // Reject a value the registry would not accept, so a tampered record stays unread.
    for (key, value) in &checked {
        let spec = spec_of(EXCEPTION_PROPERTIES, key)?;
        if !is_valid_prop_value(&spec, value) {
            return None;
        }
    }
    let uptime_seconds = match context.get("uptimeSeconds") {
        None => None,
        Some(value) => {
            let seconds = value.as_f64()?;
            if !seconds.is_finite() || seconds < 0.0 {
                return None;
            }
            Some(seconds)
        }
    };
    let app_version = match context.get("appVersion") {
        None => None,
        Some(value) => {
            let version = value.as_str()?;
            if !crate::events::is_valid_version(version) {
                return None;
            }
            Some(version.to_owned())
        }
    };
    Some(ExceptionContext {
        source,
        level,
        process_type,
        origin,
        uptime_seconds,
        app_version,
        event_id: None,
        occurred_at: None,
    })
}

/// `serializePendingCrash`.
pub fn serialize_pending_crash(
    exception: &SanitizedException,
    context: &ExceptionContext,
    now_ms: i64,
    identity: &PendingCrashIdentity,
) -> String {
    let mut o = Object::new();
    o.insert("version", Value::Number(PENDING_CRASH_VERSION));
    o.insert("id", identity.id.clone().unwrap_or_else(generated_id).as_str().into());
    o.insert("capturedAt", to_iso_string(now_ms).as_str().into());
    if let Some(install_id) = &identity.install_id {
        o.insert("installId", install_id.as_str().into());
    }
    if let Some(run_id) = &identity.run_id {
        o.insert("runId", run_id.as_str().into());
    }
    o.insert("exception", exception.to_value());
    o.insert("context", context_value(context));
    aiden_json::to_string(&Value::Object(o))
}

/// `parsePendingCrash`: a tampered or damaged record is discarded instead of sent.
pub fn parse_pending_crash(text: &str) -> Option<PendingCrash> {
    if text.len() > MAX_PENDING_CRASH_BYTES {
        return None;
    }
    let raw = aiden_json::parse(text).ok()?;
    let value = record(Some(&raw))?;
    if value.get("version").and_then(Value::as_f64) != Some(PENDING_CRASH_VERSION) {
        return None;
    }
    let id = value.get("id")?.as_str()?;
    if !is_uuid(id) {
        return None;
    }
    let captured_at = value.get("capturedAt")?.as_str()?;
    if !is_parseable_date(captured_at) {
        return None;
    }
    let install_id = match value.get("installId") {
        None => None,
        Some(raw) => {
            let text = raw.as_str()?;
            if !is_uuid(text) {
                return None;
            }
            Some(text.to_owned())
        }
    };
    let run_id = match value.get("runId") {
        None => None,
        Some(raw) => {
            let text = raw.as_str()?;
            if !is_uuid(text) {
                return None;
            }
            Some(text.to_owned())
        }
    };
    let exception = record(value.get("exception"))?;
    let fingerprint = exception.get("fingerprint")?.as_str()?;
    if !is_fingerprint(fingerprint) {
        return None;
    }
    let errors_raw = exception.get("errors")?.as_array()?;
    if errors_raw.is_empty() || errors_raw.len() > MAX_CAUSE_DEPTH + 1 {
        return None;
    }
    let mut errors: Vec<SanitizedError> = Vec::with_capacity(errors_raw.len());
    for raw_error in errors_raw {
        errors.push(parse_sanitized_error(Some(raw_error), false)?);
    }
    let context = parse_context(value.get("context"))?;
    Some(PendingCrash {
        id: id.to_owned(),
        captured_at: captured_at.to_owned(),
        install_id,
        run_id,
        exception: SanitizedException { errors, fingerprint: fingerprint.to_owned() },
        context,
    })
}

/// A UUID-free write the serializer received; the service always supplies one.
fn generated_id() -> String {
    // The service injects ids through `PendingCrashIdentity`; this is only the fallback for a
    // direct caller (the format is what the record validator accepts).
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::SeqCst) + 1;
    format!("00000000-0000-4000-8000-{n:012x}")
}

/// `writePendingCrashSync`: synchronous, atomic and swallows its own failures.
pub fn write_pending_crash_sync(
    directory: &Path,
    exception: &SanitizedException,
    context: &ExceptionContext,
    now_ms: i64,
    identity: &PendingCrashIdentity,
) -> bool {
    let target = directory.join(PENDING_CRASH_FILE);
    let temporary = directory.join(format!("{PENDING_CRASH_FILE}.{}.tmp", std::process::id()));
    let id = identity.id.clone().unwrap_or_else(generated_id);
    let identity = PendingCrashIdentity { id: Some(id), ..identity.clone() };
    let text = serialize_pending_crash(exception, context, now_ms, &identity);
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(text.as_bytes())?;
        std::fs::rename(&temporary, &target)
    };
    match write() {
        Ok(()) => true,
        Err(_) => {
            let _ignored = std::fs::remove_file(&temporary);
            false
        }
    }
}

/// `deletePendingCrash`.
pub fn delete_pending_crash(directory: &Path) {
    let _ignored = std::fs::remove_file(directory.join(PENDING_CRASH_FILE));
}

/// `readPendingCrash`: reads without removing; a damaged record is removed and `None` returned.
pub fn read_pending_crash(directory: &Path) -> Option<PendingCrash> {
    let text = std::fs::read_to_string(directory.join(PENDING_CRASH_FILE)).ok()?;
    let pending = parse_pending_crash(&text);
    if pending.is_none() {
        delete_pending_crash(directory);
    }
    pending
}

/// `acknowledgePendingCrash`: only that record is removed; a newer one stays.
pub fn acknowledge_pending_crash(directory: &Path, id: &str) {
    if read_pending_crash(directory).as_ref().is_some_and(|pending| pending.id == id) {
        delete_pending_crash(directory);
    }
}

/// `takePendingCrash`: reads and removes in one step.
pub fn take_pending_crash(directory: &Path) -> Option<PendingCrash> {
    let text = std::fs::read_to_string(directory.join(PENDING_CRASH_FILE)).ok()?;
    delete_pending_crash(directory);
    parse_pending_crash(&text)
}

/// `beginRun`: whether the previous run left its marker, then a fresh marker.
pub fn begin_run(directory: &Path, run_id: &str) -> RunStart {
    let marker = directory.join(RUN_MARKER_FILE);
    let previous = std::fs::read_to_string(&marker).ok();
    let previous_run_unclean = previous.is_some();
    let previous_run_id = previous.filter(|text| is_uuid(text));
    let _ignored = std::fs::create_dir_all(directory);
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&marker)?;
        file.write_all(run_id.as_bytes())
    };
    let _ignored = write();
    RunStart { run_id: Some(run_id.to_owned()), previous_run_unclean, previous_run_id }
}

/// `endRun`: a clean exit removes the marker.
pub fn end_run(directory: &Path) {
    let _ignored = std::fs::remove_file(directory.join(RUN_MARKER_FILE));
}

/// A raw error as the diagnostics journal carries it, never stringified here.
pub type RawError = Arc<dyn std::any::Any + Send + Sync>;

/// What one diagnostics journal event means for crash reporting.
#[derive(Debug, Clone)]
pub enum CrashSignal {
    /// The process is dying.
    Fatal {
        /// The error, when the journal attached it.
        error: Option<RawError>,
        /// What raised it.
        origin: ExceptionOrigin,
    },
    /// The process survives this one.
    MainRejection {
        /// The error, when the journal attached it.
        error: Option<RawError>,
    },
    /// A renderer error the process survived.
    RendererError {
        /// The error.
        error: RawError,
        /// What raised it.
        origin: ExceptionOrigin,
    },
    /// A process that went away without JavaScript raising anything.
    ProcessGone {
        /// The event properties.
        props: Object,
    },
    /// The process is ending through JavaScript.
    OrderlyExit,
}

/// One diagnostics journal event.
#[derive(Debug, Clone, PartialEq)]
pub struct CrashDiagnosticEvent {
    /// The journal event name.
    pub event: String,
    /// The journal fields.
    pub fields: Option<Object>,
}

/// What the journal knows beyond the event itself.
#[derive(Debug, Clone, Default)]
pub struct CrashDiagnosticDetail {
    /// Kept out of the journal; only an observer reads it.
    pub raw_error: Option<RawError>,
    /// The app is already shutting down.
    pub during_shutdown: bool,
}

type CrashReason = &'static str;

fn process_gone_reason(reason: &str) -> CrashReason {
    match reason {
        "abnormal-exit" => "abnormal_exit",
        "killed" => "killed",
        "crashed" => "crashed",
        "oom" => "oom",
        "launch-failed" => "launch_failed",
        "integrity-failure" => "integrity_failure",
        "memory-eviction" => "memory_eviction",
        _ => "other",
    }
}

fn process_gone(kind: &str, fields: Option<&Object>) -> Option<CrashSignal> {
    let reason = fields.and_then(|fields| fields.get("reason")).and_then(Value::as_str);
    // A process that exited with code zero did not crash.
    if reason == Some("clean-exit") {
        return None;
    }
    let mut props = Object::new();
    props.insert("kind", kind.into());
    if let Some(reason) = reason {
        props.insert("reason", process_gone_reason(reason).into());
    }
    if let Some(exit_code) = fields.and_then(|fields| fields.get("exitCode")).and_then(Value::as_f64) {
        props.insert("exit_code", Value::Number(exit_code));
    }
    Some(CrashSignal::ProcessGone { props })
}

/// `crashSignalFor`: the single tap point; everything else in the journal is ignored.
pub fn crash_signal_for(event: &CrashDiagnosticEvent, detail: Option<&CrashDiagnosticDetail>) -> Option<CrashSignal> {
    let raw = detail.and_then(|detail| detail.raw_error.clone());
    let during_shutdown = detail.is_some_and(|detail| detail.during_shutdown);
    let fields = event.fields.as_ref();
    match event.event.as_str() {
        // Startup failed where Node raises no monitor event, such as a throw in an ES module's
        // top-level code.
        "bootstrap-import-failed" => {
            Some(CrashSignal::Fatal { error: raw, origin: ExceptionOrigin::UncaughtException })
        }
        "uncaught-exception" => {
            let origin = if fields.and_then(|fields| fields.get("origin")).and_then(Value::as_str)
                == Some("unhandledRejection")
            {
                ExceptionOrigin::UnhandledRejection
            } else {
                ExceptionOrigin::UncaughtException
            };
            Some(CrashSignal::Fatal { error: raw, origin })
        }
        "unhandled-rejection" => Some(CrashSignal::MainRejection { error: raw }),
        "renderer-global-error" | "renderer-react-uncaught" | "renderer-unhandled-rejection" => {
            // Present only while sending is allowed: a report without it is the content-free
            // form, which has nothing to send.
            let error = raw?;
            let origin = if event.event == "renderer-unhandled-rejection" {
                ExceptionOrigin::UnhandledRejection
            } else {
                ExceptionOrigin::WindowError
            };
            Some(CrashSignal::RendererError { error, origin })
        }
        "renderer-process-gone" => {
            if during_shutdown {
                None
            } else {
                process_gone("renderer", fields)
            }
        }
        "browser-tab-process-gone" => {
            if during_shutdown {
                None
            } else {
                process_gone("browser_tab", fields)
            }
        }
        "renderer-crash-loop" => {
            let mut props = Object::new();
            props.insert("kind", "renderer_loop".into());
            Some(CrashSignal::ProcessGone { props })
        }
        "child-process-gone" => {
            // Aiden stops its own utility processes on purpose, so a killed helper is not a crash.
            if during_shutdown
                || fields.and_then(|fields| fields.get("reason")).and_then(Value::as_str) == Some("killed")
            {
                return None;
            }
            let process_type = fields.and_then(|fields| fields.get("processType")).and_then(Value::as_str);
            let kind = match process_type {
                Some("GPU") => "gpu",
                Some("Utility") => "utility",
                _ => "other",
            };
            process_gone(kind, fields)
        }
        "process-exit" | "process-signal" => Some(CrashSignal::OrderlyExit),
        _ => None,
    }
}

/// Convert a journal raw error into the sanitizer's input without stringifying an object.
pub fn error_input(raw: Option<&RawError>) -> crate::sanitize::ErrorInput {
    use crate::sanitize::ErrorInput;
    let Some(raw) = raw else { return ErrorInput::NonString("undefined") };
    let any = raw.as_ref();
    if let Some(input) = any.downcast_ref::<ErrorInput>() {
        return input.clone();
    }
    if let Some(text) = any.downcast_ref::<String>() {
        return ErrorInput::Text(text.clone());
    }
    if let Some(text) = any.downcast_ref::<&'static str>() {
        return ErrorInput::Text((*text).to_owned());
    }
    if let Some(details) = any.downcast_ref::<crate::renderer_diagnostics::RendererErrorDetails>() {
        return ErrorInput::Error {
            name: details.name.clone(),
            message: details.message.clone().unwrap_or_default(),
            stack: details.stack.clone(),
            cause: None,
        };
    }
    if let Some(value) = any.downcast_ref::<Value>() {
        return match value {
            Value::Object(object) => {
                let name = object.get("name").and_then(Value::as_str).map(str::to_owned);
                let message = object.get("message").and_then(Value::as_str).unwrap_or_default();
                let stack = object.get("stack").and_then(Value::as_str).map(str::to_owned);
                ErrorInput::Error { name, message: message.to_owned(), stack, cause: None }
            }
            Value::String(text) => ErrorInput::Text(text.as_str().to_owned()),
            Value::Null => ErrorInput::NonString("undefined"),
            Value::Bool(_) => ErrorInput::NonString("boolean"),
            Value::Number(_) => ErrorInput::NonString("number"),
            Value::Array(_) => ErrorInput::NonString("object"),
        };
    }
    ErrorInput::NonString("object")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_are_strictly_lowercase() {
        assert!(is_uuid("6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d"));
        assert!(!is_uuid("6A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D"));
        assert!(!is_uuid("not-a-uuid"));
    }
}
