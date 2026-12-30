//! port-of: renderer/shared/acp-harness.test.ts

use std::path::PathBuf;

use aiden_acp::installer::{AcpInstallProgress, AcpRuntimeState};
use aiden_acp::shared::{
    AcpHarnessBlockedSurface, AcpHarnessInstallPhase, AcpHarnessRuntimeStatus, AcpHarnessRuntimeView,
    AcpProviderReadiness, acp_harness_chat_reason, acp_harness_readiness_message, acp_harness_unavailable_reason,
    format_harness_bytes, harness_runtime_summary, harness_sign_in_hint, parse_acp_harness_status,
    unattended_fallback_provider_id,
};
use aiden_acp::status::project_runtime;
use aiden_json::json;

/// ts: main's projection of every install state survives the renderer parser
#[test]
fn mains_projection_of_every_install_state_survives_the_renderer_parser() {
    let states = vec![
        (
            AcpRuntimeState::Unsupported { reason: "No build for this computer.".into() },
            AcpHarnessRuntimeStatus::Unsupported,
        ),
        (
            AcpRuntimeState::NotInstalled {
                version: "1.3.0".into(),
                download_bytes: 111_456_962,
                required_bytes: 900_000_000,
            },
            AcpHarnessRuntimeStatus::NotInstalled,
        ),
        (
            AcpRuntimeState::Installing {
                version: "1.3.0".into(),
                progress: AcpInstallProgress {
                    phase: AcpHarnessInstallPhase::Downloading,
                    received_bytes: Some(10),
                    total_bytes: Some(20),
                },
            },
            AcpHarnessRuntimeStatus::Installing,
        ),
        (
            AcpRuntimeState::Installed { version: "1.3.0".into(), runtime_dir: PathBuf::from("/private/path") },
            AcpHarnessRuntimeStatus::Installed,
        ),
        (
            AcpRuntimeState::UpdateAvailable {
                installed_version: "1.2.1".into(),
                version: "1.3.0".into(),
                download_bytes: 1,
                required_bytes: 2,
            },
            AcpHarnessRuntimeStatus::UpdateAvailable,
        ),
        (
            AcpRuntimeState::Failed {
                version: "1.3.0".into(),
                message: "Disk full.".into(),
                download_bytes: 1,
                required_bytes: 2,
            },
            AcpHarnessRuntimeStatus::Failed,
        ),
    ];
    for (state, expected_status) in states {
        let projected = serde_json::to_value(project_runtime(&state, None)).unwrap();
        let parsed = parse_acp_harness_status(&json!({
            "providerId": "antigravity",
            "runtime": projected,
            "signedIn": false,
            "busy": false
        }))
        .expect("projected state must parse");
        assert_eq!(parsed.runtime.status, expected_status);
        let serialized = serde_json::to_string(&parsed).unwrap();
        assert!(!serialized.contains("/private/path"), "local paths never reach the renderer");
    }
}

/// ts: the parser rejects malformed or unknown status
#[test]
fn the_parser_rejects_malformed_or_unknown_status() {
    assert_eq!(parse_acp_harness_status(&json!(null)), None);
    assert_eq!(
        parse_acp_harness_status(&json!({
            "providerId": "Antigravity!",
            "runtime": { "status": "installed" },
            "signedIn": true,
            "busy": false
        })),
        None
    );
    assert_eq!(
        parse_acp_harness_status(&json!({
            "providerId": "antigravity",
            "runtime": { "status": "exploded" },
            "signedIn": true,
            "busy": false
        })),
        None
    );
    assert_eq!(
        parse_acp_harness_status(&json!({
            "providerId": "antigravity",
            "runtime": { "status": "installed" },
            "signedIn": "yes",
            "busy": false
        })),
        None
    );
    let parsed = parse_acp_harness_status(&json!({
        "providerId": "antigravity",
        "runtime": { "status": "installing", "phase": "teleporting", "receivedBytes": -1 },
        "signedIn": true,
        "busy": false
    }))
    .unwrap();
    assert_eq!(parsed.runtime, AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing));
}

/// ts: summaries describe sizes and progress in plain terms
#[test]
fn summaries_describe_sizes_and_progress_in_plain_terms() {
    assert_eq!(format_harness_bytes(111_456_962), "111 MB");
    assert_eq!(format_harness_bytes(1_234_000_000), "1.2 GB");
    assert_eq!(
        harness_runtime_summary(&AcpHarnessRuntimeView {
            status: AcpHarnessRuntimeStatus::Installing,
            phase: Some(AcpHarnessInstallPhase::Downloading),
            received_bytes: Some(50_000_000),
            total_bytes: Some(111_000_000),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing)
        }),
        "Downloading 50 MB of 111 MB…"
    );
    assert_eq!(
        harness_runtime_summary(&AcpHarnessRuntimeView {
            status: AcpHarnessRuntimeStatus::Installing,
            phase: Some(AcpHarnessInstallPhase::Validating),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing)
        }),
        "Starting it once to confirm it works…"
    );
    assert_eq!(
        harness_runtime_summary(&AcpHarnessRuntimeView {
            status: AcpHarnessRuntimeStatus::NotInstalled,
            download_bytes: Some(111_456_962),
            download_host: Some("dl.google.com".into()),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled)
        }),
        "Not installed."
    );
}

/// ts: the publisher and download host reach the renderer only as plain names
#[test]
fn the_publisher_and_download_host_reach_the_renderer_only_as_plain_names() {
    let runtime_json = serde_json::to_value(project_runtime(
        &AcpRuntimeState::NotInstalled { version: "1.3.0".into(), download_bytes: 1, required_bytes: 2 },
        Some("dl.google.com"),
    ))
    .unwrap();
    let parsed = parse_acp_harness_status(&json!({
        "providerId": "antigravity",
        "publisher": "Google",
        "runtime": runtime_json,
        "signedIn": false,
        "busy": false
    }))
    .unwrap();
    assert_eq!(parsed.publisher.as_deref(), Some("Google"));
    assert_eq!(parsed.runtime.download_host.as_deref(), Some("dl.google.com"));

    for bad_host in [
        json!("https://dl.google.com/x.zip"),
        json!("user@dl.google.com"),
        json!("dl.google.com/agy"),
        json!(""),
        json!(42),
    ] {
        let rejected = parse_acp_harness_status(&json!({
            "providerId": "antigravity",
            "runtime": { "status": "not_installed", "downloadHost": bad_host },
            "signedIn": false,
            "busy": false
        }))
        .unwrap();
        assert_eq!(rejected.runtime.download_host, None, "{bad_host:?}");
    }
    let long_pub = "x".repeat(65);
    let parsed_long = parse_acp_harness_status(&json!({
        "providerId": "antigravity",
        "publisher": long_pub,
        "runtime": { "status": "installed" },
        "signedIn": false,
        "busy": false
    }))
    .unwrap();
    assert_eq!(parsed_long.publisher, None);
}

/// ts: unattended surfaces never inherit an agent-backed last-used provider
#[test]
fn unattended_surfaces_never_inherit_an_agent_backed_last_used_provider() {
    assert_eq!(unattended_fallback_provider_id(Some("antigravity")), None);
    assert_eq!(unattended_fallback_provider_id(Some("openai")), Some("openai"));
    assert_eq!(unattended_fallback_provider_id(None), None);
    assert!(
        acp_harness_unavailable_reason(Some("antigravity"))
            .unwrap_or_default()
            .starts_with("Google Antigravity runs only in chats")
    );
    assert_eq!(acp_harness_unavailable_reason(Some("openai")), None);
}

/// ts: the sign-in hint tells the user what the runtime still needs, and only that
#[test]
fn the_sign_in_hint_tells_the_user_what_the_runtime_still_needs_and_only_that() {
    assert_eq!(
        harness_sign_in_hint(Some(&AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled))),
        Some("Install the runtime above before signing in.")
    );
    assert_eq!(
        harness_sign_in_hint(Some(&AcpHarnessRuntimeView {
            message: Some("Disk full.".into()),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Failed)
        })),
        Some("Install the runtime above before signing in.")
    );
    assert_eq!(
        harness_sign_in_hint(Some(&AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::UpdateAvailable))),
        Some("Update the runtime above before signing in.")
    );
    assert_eq!(
        harness_sign_in_hint(Some(&AcpHarnessRuntimeView {
            phase: Some(AcpHarnessInstallPhase::Extracting),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing)
        })),
        Some("You can sign in when the installation finishes.")
    );
    assert_eq!(
        harness_sign_in_hint(Some(&AcpHarnessRuntimeView {
            message: Some("No build for this computer.".into()),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Unsupported)
        })),
        Some("Sign-in needs the runtime, which isn't available for this computer.")
    );
    assert_eq!(harness_sign_in_hint(None), None);
    assert_eq!(
        harness_sign_in_hint(Some(&AcpHarnessRuntimeView {
            version: Some("1.3.0".into()),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installed)
        })),
        None
    );
}

/// ts: Assistant and Bot chats explain up front that an agent-backed model cannot answer there
#[test]
fn assistant_and_bot_chats_explain_up_front_that_an_agent_backed_model_cannot_answer_there() {
    assert_eq!(
        acp_harness_chat_reason(Some("antigravity"), "Google Antigravity", Some(AcpHarnessBlockedSurface::Assistant))
            .as_deref(),
        Some(
            "Google Antigravity runs only in ordinary chats in Aiden Agent, not in Assistant chats. Choose another model."
        )
    );
    assert_eq!(
        acp_harness_chat_reason(Some("antigravity"), "Google Antigravity", Some(AcpHarnessBlockedSurface::Bot))
            .as_deref(),
        Some("Google Antigravity runs only in ordinary chats in Aiden Agent, not in Bot chats. Choose another model.")
    );
    assert_eq!(acp_harness_chat_reason(Some("antigravity"), "Google Antigravity", None), None);
    assert_eq!(acp_harness_chat_reason(Some("openai"), "OpenAI", Some(AcpHarnessBlockedSurface::Assistant)), None);
    assert_eq!(acp_harness_chat_reason(None, "", Some(AcpHarnessBlockedSurface::Bot)), None);
}

/// ts: a signed-out agent model explains the surface first, then asks for a sign-in, never an API key
#[test]
fn a_signed_out_agent_model_explains_the_surface_first_then_asks_for_a_sign_in_never_an_api_key() {
    let signed_out =
        AcpProviderReadiness { id: "antigravity", label: "Google Antigravity", has_key: false, needs_key: true };
    assert_eq!(
        acp_harness_readiness_message(signed_out, Some(AcpHarnessBlockedSurface::Assistant)).as_deref(),
        Some(
            "Google Antigravity runs only in ordinary chats in Aiden Agent, not in Assistant chats. Choose another model."
        )
    );
    assert_eq!(
        acp_harness_readiness_message(signed_out, None).as_deref(),
        Some("Sign in to Google Antigravity in Settings → Models & Providers → Providers to use it.")
    );
    assert_eq!(acp_harness_readiness_message(AcpProviderReadiness { has_key: true, ..signed_out }, None), None);
    assert_eq!(
        acp_harness_readiness_message(
            AcpProviderReadiness { id: "openai", label: "OpenAI", has_key: false, needs_key: true },
            Some(AcpHarnessBlockedSurface::Assistant)
        ),
        None
    );
}
