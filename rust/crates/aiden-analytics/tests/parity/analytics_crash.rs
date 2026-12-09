//! port-of: main/services/analytics/analytics-crash.test.ts

use std::path::{Path, PathBuf};

use aiden_analytics::core::{ExceptionContext, ExceptionLevel, ExceptionOrigin, ExceptionProcessType, ExceptionSource};
use aiden_analytics::crash::{
    CrashDiagnosticDetail, CrashDiagnosticEvent, CrashSignal, PENDING_CRASH_FILE, RawError, acknowledge_pending_crash,
    begin_run, crash_signal_for, delete_pending_crash, end_run, parse_pending_crash, read_pending_crash,
    serialize_pending_crash, take_pending_crash, write_pending_crash_sync,
};
use aiden_analytics::sanitize::{ErrorInput, SanitizedException, sanitize_exception};
use aiden_json::{Object, Value, json};
use aiden_testkit::TempRoot;

const APP_ROOT: &str = "/Applications/Aiden.app/Contents/Resources/app.asar";
const NOW: i64 = 1_793_361_600_000;
const NOW_ISO: &str = "2026-10-30T12:00:00.000Z";

fn temp_dir() -> (TempRoot, PathBuf) {
    let root = TempRoot::new();
    let dir = root.path().join("crash");
    std::fs::create_dir_all(&dir).unwrap();
    (root, dir)
}

fn crash() -> SanitizedException {
    let error = ErrorInput::error(
        "TypeError",
        "Cannot read properties of undefined",
        format!("TypeError: Cannot read properties of undefined\n    at boot ({APP_ROOT}/dist/main/index.js:5:2)"),
    );
    sanitize_exception(&error, &[APP_ROOT.to_owned()])
}

fn context() -> ExceptionContext {
    ExceptionContext {
        source: ExceptionSource::Main,
        level: ExceptionLevel::Fatal,
        process_type: Some(ExceptionProcessType::Browser),
        origin: Some(ExceptionOrigin::UncaughtException),
        uptime_seconds: Some(4.0),
        app_version: Some("1.40.0".into()),
        event_id: None,
        occurred_at: None,
    }
}

fn write(
    dir: &Path,
    exception: &SanitizedException,
    context: &ExceptionContext,
    now_ms: i64,
    identity: &aiden_analytics::crash::PendingCrashIdentity,
) -> bool {
    write_pending_crash_sync(dir, exception, context, now_ms, identity)
}

/// ts: a fatal crash written during one run is read back once on the next
#[test]
fn a_fatal_crash_written_during_one_run_is_read_back_once_on_the_next() {
    let (_root, dir) = temp_dir();
    assert!(write(&dir, &crash(), &context(), NOW, &Default::default()));
    let pending = take_pending_crash(&dir).expect("a record");
    assert_eq!(pending.exception, crash());
    assert_eq!(pending.context, context());
    assert_eq!(pending.captured_at, NOW_ISO);
    assert!(take_pending_crash(&dir).is_none());
    assert!(!dir.join(PENDING_CRASH_FILE).exists());
}

/// ts: a crash with fractional process uptime survives the round trip
#[test]
fn a_crash_with_fractional_process_uptime_survives_the_round_trip() {
    let mut fractional = context();
    fractional.uptime_seconds = Some(12.345);
    let text = serialize_pending_crash(&crash(), &fractional, NOW, &Default::default());
    let pending = parse_pending_crash(&text).expect("parses");
    assert_eq!(pending.context.uptime_seconds, Some(12.345));
}

/// ts: a write that cannot reach the disk reports failure without throwing
#[test]
fn a_write_that_cannot_reach_the_disk_reports_failure_without_throwing() {
    assert!(!write(Path::new("/nonexistent/aiden/analytics"), &crash(), &context(), NOW, &Default::default()));
}

/// ts: a tampered record is discarded instead of sent
#[test]
fn a_tampered_record_is_discarded_instead_of_sent() {
    let (_root, dir) = temp_dir();
    write(&dir, &crash(), &context(), NOW, &Default::default());
    let text = std::fs::read_to_string(dir.join(PENDING_CRASH_FILE)).unwrap();
    let record = aiden_json::parse(&text).unwrap();
    let base = record.as_object().unwrap().clone();
    let exception = base.get("exception").unwrap().as_object().unwrap().clone();
    let error = exception.get("errors").unwrap().as_array().unwrap()[0].as_object().unwrap().clone();
    let tampered = [
        {
            let mut record = base.clone();
            let mut exception = exception.clone();
            let mut error = error.clone();
            let mut frame = Object::new();
            frame.insert("filename", "/Users/jane/secret.js".into());
            frame.insert("function", "f".into());
            frame.insert("inApp", true.into());
            error.insert("frames", Value::Array(vec![Value::Object(frame)]));
            exception.insert("errors", Value::Array(vec![Value::Object(error)]));
            record.insert("exception", Value::Object(exception));
            record
        },
        {
            let mut record = base.clone();
            let mut exception = exception.clone();
            let mut error = error.clone();
            error.insert("value", "x".repeat(10_000).as_str().into());
            exception.insert("errors", Value::Array(vec![Value::Object(error)]));
            record.insert("exception", Value::Object(exception));
            record
        },
        {
            let mut record = base.clone();
            let mut exception = exception.clone();
            let mut error = error.clone();
            error.insert("type", "Error at /Users/jane".into());
            exception.insert("errors", Value::Array(vec![Value::Object(error)]));
            record.insert("exception", Value::Object(exception));
            record
        },
        {
            let mut record = base.clone();
            let mut context = record.get("context").unwrap().as_object().unwrap().clone();
            context.insert("origin", "/Users/jane".into());
            record.insert("context", Value::Object(context));
            record
        },
        {
            let mut record = base.clone();
            record.insert("version", Value::Number(2.0));
            record
        },
    ];
    for value in tampered {
        std::fs::write(dir.join(PENDING_CRASH_FILE), aiden_json::to_string(&Value::Object(value))).unwrap();
        assert!(take_pending_crash(&dir).is_none());
        assert!(!dir.join(PENDING_CRASH_FILE).exists());
    }
    assert!(parse_pending_crash("{not json").is_none());
}

/// ts: turning analytics off deletes a pending crash
#[test]
fn turning_analytics_off_deletes_a_pending_crash() {
    let (_root, dir) = temp_dir();
    write(&dir, &crash(), &context(), NOW, &Default::default());
    delete_pending_crash(&dir);
    assert!(take_pending_crash(&dir).is_none());
}

/// ts: serializing and parsing round-trip
#[test]
fn serializing_and_parsing_round_trip() {
    let id = "6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    let identity = aiden_analytics::crash::PendingCrashIdentity { id: Some(id.into()), ..Default::default() };
    let parsed = parse_pending_crash(&serialize_pending_crash(&crash(), &context(), NOW, &identity)).unwrap();
    assert_eq!(parsed.id, id);
}

/// ts: a record stays until the server acknowledges it, and only that record is removed
#[test]
fn a_record_stays_until_the_server_acknowledges_it_and_only_that_record_is_removed() {
    let (_root, dir) = temp_dir();
    let first = "6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    let newer = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    write(
        &dir,
        &crash(),
        &context(),
        NOW,
        &aiden_analytics::crash::PendingCrashIdentity { id: Some(first.into()), ..Default::default() },
    );
    assert_eq!(read_pending_crash(&dir).unwrap().id, first);
    assert_eq!(read_pending_crash(&dir).unwrap().id, first);

    write(
        &dir,
        &crash(),
        &context(),
        NOW,
        &aiden_analytics::crash::PendingCrashIdentity { id: Some(newer.into()), ..Default::default() },
    );
    acknowledge_pending_crash(&dir, first);
    assert_eq!(read_pending_crash(&dir).unwrap().id, newer);
    acknowledge_pending_crash(&dir, newer);
    assert!(!dir.join(PENDING_CRASH_FILE).exists());
}

/// ts: a damaged record is removed on read instead of being retried forever
#[test]
fn a_damaged_record_is_removed_on_read_instead_of_being_retried_forever() {
    let (_root, dir) = temp_dir();
    std::fs::write(dir.join(PENDING_CRASH_FILE), "{damaged").unwrap();
    assert!(read_pending_crash(&dir).is_none());
    assert!(!dir.join(PENDING_CRASH_FILE).exists());
}

/// ts: a record carries the install id it was captured under
#[test]
fn a_record_carries_the_install_id_it_was_captured_under() {
    let install_id = "0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b";
    let identity =
        aiden_analytics::crash::PendingCrashIdentity { install_id: Some(install_id.into()), ..Default::default() };
    assert_eq!(
        parse_pending_crash(&serialize_pending_crash(&crash(), &context(), NOW, &identity))
            .unwrap()
            .install_id
            .as_deref(),
        Some(install_id)
    );
    let bad =
        aiden_analytics::crash::PendingCrashIdentity { install_id: Some("/Users/jane".into()), ..Default::default() };
    assert!(parse_pending_crash(&serialize_pending_crash(&crash(), &context(), NOW, &bad)).is_none());
}

fn gone(event: &str, fields: Value, during_shutdown: bool) -> Option<CrashSignal> {
    let event = CrashDiagnosticEvent { event: event.to_owned(), fields: fields.as_object().cloned() };
    let detail = during_shutdown.then_some(CrashDiagnosticDetail { raw_error: None, during_shutdown: true });
    crash_signal_for(&event, detail.as_ref())
}

fn props(signal: Option<CrashSignal>) -> Object {
    match signal {
        Some(CrashSignal::ProcessGone { props }) => props,
        other => panic!("expected process_gone, got {other:?}"),
    }
}

fn downcast(value: &Option<RawError>) -> &Value {
    value.as_ref().unwrap().downcast_ref::<Value>().unwrap()
}

/// ts: process deaths map to crash events; clean exits, intended stops and quitting do not
#[test]
fn process_deaths_map_to_crash_events_clean_exits_intended_stops_and_quitting_do_not() {
    assert_eq!(
        props(gone("renderer-process-gone", json!({ "reason": "oom", "exitCode": 9 }), false)),
        json!({ "kind": "renderer", "reason": "oom", "exit_code": 9 }).as_object().unwrap().clone()
    );
    assert_eq!(
        props(gone("child-process-gone", json!({ "processType": "GPU", "reason": "crashed", "exitCode": 5 }), false)),
        json!({ "kind": "gpu", "reason": "crashed", "exit_code": 5 }).as_object().unwrap().clone()
    );
    assert_eq!(
        props(gone("browser-tab-process-gone", json!({ "reason": "launch-failed", "exitCode": 1 }), false)),
        json!({ "kind": "browser_tab", "reason": "launch_failed", "exit_code": 1 }).as_object().unwrap().clone()
    );
    assert_eq!(
        props(gone("child-process-gone", json!({ "processType": "Zygote", "reason": "abnormal-exit" }), false)),
        json!({ "kind": "other", "reason": "abnormal_exit" }).as_object().unwrap().clone()
    );
    assert_eq!(
        props(gone("renderer-crash-loop", json!({ "crashCount": 4 }), false)),
        json!({ "kind": "renderer_loop" }).as_object().unwrap().clone()
    );

    assert!(gone("renderer-process-gone", json!({ "reason": "clean-exit", "exitCode": 0 }), false).is_none());
    assert!(
        gone("child-process-gone", json!({ "processType": "Utility", "reason": "clean-exit", "exitCode": 0 }), false)
            .is_none()
    );
    assert!(
        gone("child-process-gone", json!({ "processType": "Utility", "reason": "killed", "exitCode": 15 }), false)
            .is_none()
    );
    assert!(gone("renderer-process-gone", json!({ "reason": "killed", "exitCode": 15 }), true).is_none());
    assert!(gone("child-process-gone", json!({ "processType": "GPU", "reason": "crashed" }), true).is_none());
}

/// ts: soft failures in the journal are not crashes
#[test]
fn soft_failures_in_the_journal_are_not_crashes() {
    for name in [
        "provider-failed",
        "renderer-react-caught",
        "renderer-route-error",
        "renderer-react-recoverable",
        "mcp-failed",
        "store-write-failed",
    ] {
        let event = CrashDiagnosticEvent { event: name.to_owned(), fields: None };
        let raw: RawError = std::sync::Arc::new(Value::from("handled"));
        let detail = CrashDiagnosticDetail { raw_error: Some(raw), during_shutdown: false };
        assert!(crash_signal_for(&event, Some(&detail)).is_none(), "{name}");
    }
}

/// ts: a renderer report without raw fields has nothing to send
#[test]
fn a_renderer_report_without_raw_fields_has_nothing_to_send() {
    let event = |name: &str| CrashDiagnosticEvent { event: name.to_owned(), fields: None };
    assert!(crash_signal_for(&event("renderer-global-error"), None).is_none());
    let raw: RawError = std::sync::Arc::new(Value::from("x"));
    let detail = CrashDiagnosticDetail { raw_error: Some(raw), during_shutdown: false };
    match crash_signal_for(&event("unhandled-rejection"), Some(&detail)).unwrap() {
        CrashSignal::MainRejection { error } => assert_eq!(downcast(&error), &Value::from("x")),
        other => panic!("{other:?}"),
    }
    match crash_signal_for(&event("bootstrap-import-failed"), Some(&detail)).unwrap() {
        CrashSignal::Fatal { error, origin } => {
            assert_eq!(downcast(&error), &Value::from("x"));
            assert_eq!(origin, ExceptionOrigin::UncaughtException);
        }
        other => panic!("{other:?}"),
    }
    let object: RawError = std::sync::Arc::new(json!({}));
    let detail = CrashDiagnosticDetail { raw_error: Some(object), during_shutdown: false };
    match crash_signal_for(&event("renderer-unhandled-rejection"), Some(&detail)).unwrap() {
        CrashSignal::RendererError { error, origin } => {
            assert_eq!(downcast(&Some(error)), &json!({}));
            assert_eq!(origin, ExceptionOrigin::UnhandledRejection);
        }
        other => panic!("{other:?}"),
    }
}

/// ts: a run that ends without a clean quit is reported on the next launch
#[test]
fn a_run_that_ends_without_a_clean_quit_is_reported_on_the_next_launch() {
    let (_root, dir) = temp_dir();
    let first = begin_run(&dir, "00000000-0000-4000-8000-000000000001");
    assert!(!first.previous_run_unclean);
    let second = begin_run(&dir, "00000000-0000-4000-8000-000000000002");
    assert!(second.previous_run_unclean);
    assert_eq!(second.previous_run_id, first.run_id);
    end_run(&dir);
    assert!(!begin_run(&dir, "00000000-0000-4000-8000-000000000003").previous_run_unclean);
}
