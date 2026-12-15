//! port-of: main/services/gemini-live/display-capture-acceptance-core.test.ts

use std::collections::HashMap;

use aiden_live::gemini_live::display_capture_acceptance_core::{
    CaptureAcceptanceLaunch, CaptureAcceptanceLaunchInput, DisplayCaptureAcceptanceEvidence,
    GEMINI_LIVE_CAPTURE_ACCEPTANCE_ENV, GEMINI_LIVE_CAPTURE_ACCEPTANCE_PROFILE_ENV,
    GEMINI_LIVE_CAPTURE_ACCEPTANCE_SWITCH, GEMINI_LIVE_CAPTURE_ACCEPTANCE_TOKEN_ENV,
    evaluate_display_capture_acceptance, parse_capture_acceptance_launch,
};

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BUNDLE: &str = "/private/tmp/Aiden Agent.app";
const PROFILE: &str = "/private/tmp/aiden-capture-profile";

fn complete_launch() -> CaptureAcceptanceLaunchInput {
    let mut environment = HashMap::new();
    environment.insert(GEMINI_LIVE_CAPTURE_ACCEPTANCE_ENV.to_owned(), "1".to_owned());
    environment.insert(GEMINI_LIVE_CAPTURE_ACCEPTANCE_TOKEN_ENV.to_owned(), TOKEN.to_owned());
    environment.insert(GEMINI_LIVE_CAPTURE_ACCEPTANCE_PROFILE_ENV.to_owned(), PROFILE.to_owned());
    CaptureAcceptanceLaunchInput {
        argv: vec![format!("--{GEMINI_LIVE_CAPTURE_ACCEPTANCE_SWITCH}={TOKEN}")],
        environment,
        executable_path: format!("{BUNDLE}/Contents/MacOS/Aiden Agent"),
        app_path: format!("{BUNDLE}/Contents/Resources/app.asar"),
        is_packaged: true,
        platform: "darwin".to_owned(),
        user_data_path: PROFILE.to_owned(),
    }
}

/// ts: acceptance mode is absent from an ordinary Aiden launch
#[test]
fn acceptance_mode_is_absent_from_an_ordinary_aiden_launch() {
    let mut input = complete_launch();
    input.argv.clear();
    input.environment.clear();
    assert_eq!(parse_capture_acceptance_launch(&input), CaptureAcceptanceLaunch::NotRequested);
}

/// ts: acceptance requires correlated environment and command-line opt-ins
#[test]
fn acceptance_requires_correlated_environment_and_command_line_opt_ins() {
    assert_eq!(
        parse_capture_acceptance_launch(&complete_launch()),
        CaptureAcceptanceLaunch::Accepted { profile_path: PROFILE.to_owned(), token: TOKEN.to_owned() }
    );
    let mut no_arg = complete_launch();
    no_arg.argv.clear();
    let mut flag_off = complete_launch();
    flag_off.environment.insert(GEMINI_LIVE_CAPTURE_ACCEPTANCE_ENV.to_owned(), "0".to_owned());
    let mut wrong_token = complete_launch();
    wrong_token.environment.insert(GEMINI_LIVE_CAPTURE_ACCEPTANCE_TOKEN_ENV.to_owned(), "b".repeat(64));
    for input in [no_arg, flag_off, wrong_token] {
        match parse_capture_acceptance_launch(&input) {
            CaptureAcceptanceLaunch::Rejected(_) => {}
            other => panic!("expected rejected, got {other:?}"),
        }
    }
}

/// ts: acceptance fails closed outside the exact packaged Aiden bundle and isolated profile
#[test]
fn acceptance_fails_closed_outside_the_exact_packaged_aiden_bundle_and_isolated_profile() {
    let mut unpackaged = complete_launch();
    unpackaged.is_packaged = false;
    let mut linux = complete_launch();
    linux.platform = "linux".to_owned();
    let mut wrong_profile = complete_launch();
    wrong_profile.user_data_path = "/private/tmp/not-the-profile".to_owned();
    let mut electron = complete_launch();
    electron.executable_path = "/Applications/Electron.app/Contents/MacOS/Electron".to_owned();
    let mut other_app = complete_launch();
    other_app.app_path = "/private/tmp/other/app.asar".to_owned();
    for input in [unpackaged, linux, wrong_profile, electron, other_app] {
        match parse_capture_acceptance_launch(&input) {
            CaptureAcceptanceLaunch::Rejected(_) => {}
            other => panic!("expected rejected, got {other:?}"),
        }
    }
}

fn complete_evidence() -> DisplayCaptureAcceptanceEvidence {
    DisplayCaptureAcceptanceEvidence {
        display_permission_path: true,
        external_source_ended: true,
        native_fallback_requests: 0,
        navigation_rejected: true,
        picker_cancellation_error_name: Some("NotAllowedError".to_owned()),
        picker_cancelled: true,
        replacement_chooser_fallback_requests: 0,
        replacement_document_denied: true,
    }
}

/// ts: capture evidence requires chooser cancellation, external end, and replacement denial
#[test]
fn capture_evidence_requires_chooser_cancellation_external_end_and_replacement_denial() {
    assert!(evaluate_display_capture_acceptance(&complete_evidence()).0);
    let mut cases = Vec::new();
    let mut case = complete_evidence();
    case.external_source_ended = false;
    cases.push(case);
    let mut case = complete_evidence();
    case.picker_cancelled = false;
    cases.push(case);
    let mut case = complete_evidence();
    case.picker_cancellation_error_name = Some("NotReadableError".to_owned());
    cases.push(case);
    let mut case = complete_evidence();
    case.native_fallback_requests = 1;
    cases.push(case);
    let mut case = complete_evidence();
    case.replacement_document_denied = false;
    cases.push(case);
    let mut case = complete_evidence();
    case.replacement_chooser_fallback_requests = 1;
    cases.push(case);
    for evidence in cases {
        assert!(!evaluate_display_capture_acceptance(&evidence).0);
    }
}
