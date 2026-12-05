//! port-of: renderer/shared/app-update.test.ts

use aiden_json::{Object, Value, json};
use aiden_testkit::assert_json_eq;
use aiden_updater::{IDLE_APP_UPDATE_SNAPSHOT, normalize_app_update_version, parse_app_update_snapshot};

fn parse(value: Value) -> Value {
    parse_app_update_snapshot(&value).to_value()
}

fn downloading(percent: f64, transferred: f64, total: f64) -> Value {
    let mut o = Object::new();
    o.insert("status", "downloading".into());
    o.insert("version", "0.28.32".into());
    o.insert("percent", percent.into());
    o.insert("transferred", transferred.into());
    o.insert("total", total.into());
    Value::Object(o)
}

/// ts: accepts a bounded downloaded update version
#[test]
fn accepts_a_bounded_downloaded_update_version() {
    assert_eq!(normalize_app_update_version(&json!(" 0.27.25 ")).as_deref(), Some("0.27.25"));
    assert_json_eq(
        &parse(json!({ "status": "ready", "version": "0.27.25" })),
        &json!({ "status": "ready", "version": "0.27.25" }),
    );
}

/// ts: accepts bounded checking, download progress, and recoverable error states
#[test]
fn accepts_bounded_checking_download_progress_and_recoverable_error_states() {
    assert_json_eq(
        &parse(json!({ "status": "checking", "version": null })),
        &json!({ "status": "checking", "version": null }),
    );
    assert_json_eq(
        &parse(json!({
            "status": "downloading",
            "version": "0.28.32",
            "percent": 48.25,
            "transferred": 96_500_000,
            "total": 200_000_000,
        })),
        &json!({
            "status": "downloading",
            "version": "0.28.32",
            "percent": 48.25,
            "transferred": 96_500_000,
            "total": 200_000_000,
        }),
    );
    assert_json_eq(
        &parse(json!({ "status": "error", "version": "0.28.32", "error": "download-failed" })),
        &json!({ "status": "error", "version": "0.28.32", "error": "download-failed" }),
    );
}

/// ts: drops hostile or inconsistent progress values without dropping a valid download
#[test]
fn drops_hostile_or_inconsistent_progress_values_without_dropping_a_valid_download() {
    let dropped = json!({
        "status": "downloading",
        "version": "0.28.32",
        "percent": null,
        "transferred": null,
        "total": null,
    });
    assert_json_eq(&parse(downloading(101.0, 201.0, 200.0)), &dropped);
    // Number.NaN, Number.MAX_SAFE_INTEGER + 1 and Infinity reach the parser from untyped IPC.
    assert_json_eq(&parse(downloading(f64::NAN, 9_007_199_254_740_992.0, f64::INFINITY)), &dropped);
}

/// ts: fails closed for malformed or non-ready update snapshots
#[test]
fn fails_closed_for_malformed_or_non_ready_update_snapshots() {
    let idle = IDLE_APP_UPDATE_SNAPSHOT.to_value();
    assert_json_eq(&parse(Value::Null), &idle);
    assert_json_eq(&parse(json!({ "status": "ready", "version": "0.27.25\nRestart now" })), &idle);
    assert_json_eq(&parse(json!({ "status": "ready", "version": "\n0.27.25" })), &idle);
    assert_json_eq(&parse(json!({ "status": "downloading", "version": null })), &idle);
    assert_json_eq(&parse(json!({ "status": "error", "version": "0.27.25", "error": "raw stack" })), &idle);
    assert_eq!(normalize_app_update_version(&json!("Aiden Agent 0.27.25")), None);
    assert_eq!(normalize_app_update_version(&json!("0.27.025")), None);
    assert_eq!(normalize_app_update_version(&json!("0.27.25\u{202e}")), None);
}
