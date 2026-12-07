//! port-of: main/services/renderer-diagnostic-report.test.ts

use aiden_analytics::renderer_diagnostics::{
    MAX_RENDERER_ERROR_MESSAGE_LENGTH, MAX_RENDERER_ERROR_STACK_LENGTH, parse_renderer_report,
};
use aiden_json::{Object, Value, json};

fn base() -> Value {
    json!({ "kind": "global-error", "errorType": "TypeError", "context": "window", "referenceId": "RD-0123456789abcdef" })
}

fn report(value: Value) -> Object {
    parse_renderer_report(&value).unwrap().report
}

/// ts: the report the journal sees never holds the raw error, whatever the renderer sends
#[test]
fn the_report_the_journal_sees_never_holds_the_raw_error_whatever_the_renderer_sends() {
    let mut value = base();
    value
        .as_object_mut()
        .unwrap()
        .insert("error", json!({ "name": "TypeError", "message": "reply: hello", "stack": "at /Users/jane/x.js:1:1" }));
    value.as_object_mut().unwrap().insert("route", "/chats/123".into());
    value.as_object_mut().unwrap().insert("windowTitle", "Jane's taxes".into());
    value.as_object_mut().unwrap().insert("arguments", json!(["secret"]));

    let parsed = parse_renderer_report(&value).unwrap();
    assert_eq!(parsed.report, report(base()));
    assert_eq!(
        parsed.error_details.map(|details| details.to_value()),
        Some(
            json!({ "name": "TypeError", "message": "reply: hello", "stack": "at /Users/jane/x.js:1:1" })
                .as_object()
                .unwrap()
                .clone()
        )
    );
}

/// ts: a report with no raw error parses exactly as it always did
#[test]
fn a_report_with_no_raw_error_parses_exactly_as_it_always_did() {
    assert_eq!(parse_renderer_report(&base()).unwrap().report, report(base()));
    assert_eq!(parse_renderer_report(&base()).unwrap().error_details, None);
    let mut suppressed = base();
    suppressed.as_object_mut().unwrap().insert("suppressed", 4.into());
    assert_eq!(parse_renderer_report(&suppressed).unwrap().report, report(suppressed.clone()));
    assert_eq!(parse_renderer_report(&suppressed).unwrap().report.get("suppressed"), Some(&Value::from(4.0)));
}

/// ts: raw fields are bounded, keep only strings, and cannot reject the report
#[test]
fn raw_fields_are_bounded_keep_only_strings_and_cannot_reject_the_report() {
    let mut value = base();
    value.as_object_mut().unwrap().insert(
        "error",
        json!({
            "name": 7,
            "message": "m".repeat(100_000),
            "stack": "s".repeat(100_000),
            "cause": { "apiKey": "secret" },
        }),
    );
    let parsed = parse_renderer_report(&value).unwrap();
    let details = parsed.error_details.unwrap();
    assert_eq!(details.message.as_ref().unwrap().len(), MAX_RENDERER_ERROR_MESSAGE_LENGTH);
    assert_eq!(details.stack.as_ref().unwrap().len(), MAX_RENDERER_ERROR_STACK_LENGTH);
    let details_value = details.to_value();
    let mut keys: Vec<&str> = details_value.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["message", "stack"]);

    for error in [json!("a string"), json!(12), Value::Null, json!(["x"])] {
        let mut value = base();
        value.as_object_mut().unwrap().insert("error", error);
        assert_eq!(parse_renderer_report(&value).unwrap().report, report(base()));
        assert_eq!(parse_renderer_report(&value).unwrap().error_details, None);
    }
}

/// ts: a suppression summary describes no single error, so it carries none
#[test]
fn a_suppression_summary_describes_no_single_error_so_it_carries_none() {
    let mut value = base();
    value.as_object_mut().unwrap().insert("suppressed", 2.into());
    value.as_object_mut().unwrap().insert("error", json!({ "message": "x" }));
    let parsed = parse_renderer_report(&value).unwrap();
    let mut expected = base();
    expected.as_object_mut().unwrap().insert("suppressed", 2.into());
    assert_eq!(parsed.report, report(expected));
    assert_eq!(parsed.error_details, None);
}

/// ts: an invalid report is still rejected
#[test]
fn an_invalid_report_is_still_rejected() {
    let cases = [
        Value::Null,
        json!([]),
        {
            let mut value = base();
            value.as_object_mut().unwrap().insert("kind", "other".into());
            value
        },
        {
            let mut value = base();
            value.as_object_mut().unwrap().insert("errorType", "Secret".into());
            value
        },
        {
            let mut value = base();
            value.as_object_mut().unwrap().insert("context", "/route".into());
            value
        },
        {
            let mut value = base();
            value.as_object_mut().unwrap().insert("referenceId", "x".into());
            value
        },
        {
            let mut value = base();
            value.as_object_mut().unwrap().insert("suppressed", 0.into());
            value
        },
    ];
    for case in cases {
        assert!(parse_renderer_report(&case).is_err(), "{case:?}");
    }
}
