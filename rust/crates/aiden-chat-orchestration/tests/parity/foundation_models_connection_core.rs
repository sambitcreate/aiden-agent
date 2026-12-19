//! port-of: main/services/foundation-models-connection-core.test.ts

use std::sync::Arc;

use aiden_chat_orchestration::foundation_models::{
    Availability, FoundationModels, HelperResult, HostSystem, PlatformGate, parse_foundation_models_response,
    platform_foundation_models_status,
};

fn host(arch: &str, version: &str) -> HostSystem {
    HostSystem { platform: "darwin".to_owned(), arch: arch.to_owned(), system_version: version.to_owned() }
}

fn accepted(text: &str) -> HelperResult {
    parse_foundation_models_response(text).unwrap().unwrap()
}

fn rejected(text: &str) -> String {
    let error = parse_foundation_models_response(text).unwrap_err();
    assert_eq!(error.code, "invalid_response");
    error.message
}

/// ts: parseFoundationModelsResponse accepts a success result carrying a title
#[test]
fn parse_accepts_a_success_result_carrying_a_title() {
    let result = accepted(r#"{"version":1,"ok":true,"result":{"title":"My Chat"}}"#);
    assert_eq!(result, HelperResult { state: None, title: Some("My Chat".to_owned()) });
}

/// ts: parseFoundationModelsResponse accepts a result with both state and title
#[test]
fn parse_accepts_a_result_with_both_state_and_title() {
    let result = accepted(r#"{"version":1,"ok":true,"result":{"state":"ready","title":"X"}}"#);
    assert_eq!(result, HelperResult { state: Some(Availability::Ready), title: Some("X".to_owned()) });
}

/// ts: parseFoundationModelsResponse accepts an availability state of unavailable
#[test]
fn parse_accepts_an_availability_state_of_unavailable() {
    let result = accepted(r#"{"version":1,"ok":true,"result":{"state":"unavailable"}}"#);
    assert_eq!(result, HelperResult { state: Some(Availability::Unavailable), title: None });
}

/// ts: parseFoundationModelsResponse rejects a non-object envelope root
#[test]
fn parse_rejects_a_non_object_envelope_root() {
    rejected(r#""just-a-string""#);
    rejected("null");
}

/// ts: parseFoundationModelsResponse rejects ok:true with a non-object result
#[test]
fn parse_rejects_ok_true_with_a_non_object_result() {
    assert!(rejected(r#"{"version":1,"ok":true,"result":"ready"}"#).contains("no result"));
}

/// ts: parseFoundationModelsResponse rejects ok:true with an empty result (no state, no title)
#[test]
fn parse_rejects_ok_true_with_an_empty_result_no_state_no_title() {
    assert!(rejected(r#"{"version":1,"ok":true,"result":{}}"#).contains("empty result"));
}

/// ts: parseFoundationModelsResponse rejects a non-string title
#[test]
fn parse_rejects_a_non_string_title() {
    assert!(rejected(r#"{"version":1,"ok":true,"result":{"title":42}}"#).contains("invalid title"));
}

/// ts: parseFoundationModelsResponse rejects ok:false without an error object
#[test]
fn parse_rejects_ok_false_without_an_error_object() {
    assert!(rejected(r#"{"version":1,"ok":false}"#).contains("no error details"));
}

/// ts: parseFoundationModelsResponse rejects ok:false with non-boolean retryable
#[test]
fn parse_rejects_ok_false_with_non_boolean_retryable() {
    let text = r#"{"version":1,"ok":false,"error":{"code":"x","message":"y","retryable":"yes"}}"#;
    assert!(rejected(text).contains("error details"));
}

fn blocked_state(host: &HostSystem) -> String {
    match platform_foundation_models_status(host) {
        PlatformGate::Blocked(status) => status.state,
        gate => panic!("expected a blocked Mac, got {gate:?}"),
    }
}

/// ts: platformFoundationModelsStatus reports unsupported_os for an unparseable system version
#[test]
fn platform_status_reports_unsupported_os_for_an_unparseable_system_version() {
    assert_eq!(blocked_state(&host("arm64", "abc")), "unsupported_os");
}

/// ts: platformFoundationModelsStatus reports unsupported_os when the major version is below 26
#[test]
fn platform_status_reports_unsupported_os_when_the_major_version_is_below_26() {
    assert_eq!(blocked_state(&host("arm64", "15.9.1")), "unsupported_os");
    // Boundary: 26 is the first supported major.
    assert_eq!(platform_foundation_models_status(&host("arm64", "26.0.0")), PlatformGate::Open);
}

/// ts: platformFoundationModelsStatus marks model_preparing availability as retryable via the connection factory
#[test]
fn platform_status_marks_model_preparing_availability_as_retryable_via_the_connection_factory() {
    let connection = FoundationModels::new(
        host("arm64", "26.0"),
        Arc::new(|| 0.0),
        Arc::new(|_, _, _| Ok(Ok(HelperResult { state: Some(Availability::ModelPreparing), title: None }))),
    );
    let status = connection.status(false).unwrap();
    assert_eq!((status.state.as_str(), status.retryable), ("model_preparing", true));
}
