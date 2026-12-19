//! port-of: renderer/shared/design-canvas/app-frame-errors.test.ts

use aiden_design_core::app_frame_errors::{
    AppFrameErrorReport, AppFrameErrorReportDetail, AppFrameErrorReportOrigin, DesignAppFrameErrorAt,
    LoadFailureReason, error_reference, load_failure_sentence, parse_app_frame_error_report, server_stopped_sentence,
};
use aiden_json::json;

/// ts: loadFailureSentence gives the fixed sentence for -102, -7, -324, -101 and http 404, and the code otherwise
#[test]
fn load_failure_sentence_gives_fixed_sentences_and_fallback_code() {
    assert_eq!(
        load_failure_sentence(LoadFailureReason::Network(-102), "/"),
        "The app's server refused the connection."
    );
    assert_eq!(load_failure_sentence(LoadFailureReason::Network(-7), "/"), "The page took too long to load.");
    assert_eq!(
        load_failure_sentence(LoadFailureReason::Network(-324), "/"),
        "The app's server sent an empty response."
    );
    assert_eq!(load_failure_sentence(LoadFailureReason::Network(-101), "/"), "The app's server closed the connection.");
    assert_eq!(load_failure_sentence(LoadFailureReason::Network(-100), "/"), "The app's server closed the connection.");
    assert_eq!(load_failure_sentence(LoadFailureReason::Http(404), "/pricing"), "The app answered 404 for /pricing.");
    assert_eq!(load_failure_sentence(LoadFailureReason::Network(-999), "/"), "The page didn't load (error -999).");
}

/// ts: an http failure on a 2 048-character route gives a sentence the error report accepts, with the route's start kept
#[test]
fn http_failure_on_2048_char_route_produces_valid_report_sentence() {
    let route = format!("/search?q={}", "x".repeat(2038));
    let message = load_failure_sentence(LoadFailureReason::Http(500), &route);
    assert!(message.starts_with("The app answered 500 for /search?q=xxx"));
    assert!(message.ends_with('.'));
    let report = parse_app_frame_error_report(Some(&json!({
        "frameId": "11111111-1111-4111-8111-111111111111",
        "route": route,
        "error": { "origin": "load", "message": message }
    })));
    assert_eq!(report.and_then(|r| r.error).map(|e| e.message), Some(message));
}

/// ts: serverStoppedSentence names the exit code or the signal
#[test]
fn server_stopped_sentence_names_the_exit_code_or_the_signal() {
    assert_eq!(server_stopped_sentence(Some(1), None), "The app's dev server stopped (exit code 1).");
    assert_eq!(server_stopped_sentence(None, Some("SIGKILL")), "The app's dev server stopped (signal SIGKILL).");
    assert_eq!(server_stopped_sentence(None, None), "The app's dev server stopped.");
}

/// ts: errorReference is one line, leaves out unknown parts and puts log lines below
#[test]
fn error_reference_is_one_line_leaves_out_unknown_parts_and_puts_log_lines_below() {
    assert_eq!(
        error_reference("Boom", Some("src/Probe.tsx:12"), Some("/probe"), &[]),
        "Boom · src/Probe.tsx:12 · /probe"
    );
    assert_eq!(error_reference("Boom", None, None, &[]), "Boom");
    assert_eq!(error_reference("Boom", None, Some("/"), &[]), "Boom · /");
    assert_eq!(
        error_reference("The app's dev server stopped (exit code 1).", None, None, &["error one", "error two"]),
        "The app's dev server stopped (exit code 1).\nerror one\nerror two"
    );
    assert!(!error_reference("a\nb", None, None, &[]).contains('\n'));
}

/// ts: parseAppFrameErrorReport refuses a server origin, a 501-character message and more than 10 000; null clears
#[test]
fn parse_app_frame_error_report_validates_fields_and_clears_on_null() {
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({ "frameId": "frame-1", "route": "/probe", "error": null }))),
        Some(AppFrameErrorReport { frame_id: "frame-1".to_owned(), route: "/probe".to_owned(), error: None })
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({
            "frameId": "frame-1",
            "route": "/probe",
            "error": { "origin": "page", "message": "Boom\u{202e}\nnow", "at": { "path": "src/Probe.tsx", "line": 12 }, "more": 3 }
        }))),
        Some(AppFrameErrorReport {
            frame_id: "frame-1".to_owned(),
            route: "/probe".to_owned(),
            error: Some(AppFrameErrorReportDetail {
                origin: AppFrameErrorReportOrigin::Page,
                message: "Boom now".to_owned(),
                at: Some(DesignAppFrameErrorAt { path: "src/Probe.tsx".to_owned(), line: Some(12) }),
                more: Some(3),
            }),
        })
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({
            "frameId": "frame-1",
            "route": "/probe",
            "error": { "origin": "load", "message": "The app answered 500 for /probe." }
        }))),
        Some(AppFrameErrorReport {
            frame_id: "frame-1".to_owned(),
            route: "/probe".to_owned(),
            error: Some(AppFrameErrorReportDetail {
                origin: AppFrameErrorReportOrigin::Load,
                message: "The app answered 500 for /probe.".to_owned(),
                at: None,
                more: None,
            }),
        })
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({
            "frameId": "frame-1",
            "route": "/probe",
            "error": { "origin": "page", "message": "x", "at": { "path": ".env", "line": 1 } }
        }))),
        Some(AppFrameErrorReport {
            frame_id: "frame-1".to_owned(),
            route: "/probe".to_owned(),
            error: Some(AppFrameErrorReportDetail {
                origin: AppFrameErrorReportOrigin::Page,
                message: "x".to_owned(),
                at: None,
                more: None,
            }),
        })
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({
            "frameId": "frame-1",
            "route": "/probe",
            "error": { "origin": "server", "message": "x" }
        }))),
        None
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({
            "frameId": "frame-1",
            "route": "/probe",
            "error": { "origin": "page", "message": "m".repeat(501) }
        }))),
        None
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({
            "frameId": "frame-1",
            "route": "/probe",
            "error": { "origin": "page", "message": "x", "more": 10_001 }
        }))),
        None
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({
            "frameId": "frame-1",
            "route": "/probe",
            "error": { "origin": "page", "message": "x", "more": -1 }
        }))),
        None
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({ "frameId": "a b", "route": "/probe", "error": null }))),
        None
    );
    assert_eq!(
        parse_app_frame_error_report(Some(&json!({ "frameId": "frame-1", "route": "pricing", "error": null }))),
        None
    );
    assert_eq!(parse_app_frame_error_report(Some(&json!({ "frameId": "frame-1", "route": "/probe" }))), None);
}
