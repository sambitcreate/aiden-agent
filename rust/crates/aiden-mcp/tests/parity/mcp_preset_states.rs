//! port-of: main/handlers/mcp-preset-states.test.ts

use aiden_mcp::catalog::ConnectorCatalogEntry;
use aiden_mcp::handlers::{McpPresetSignInState, McpPresetStatePorts, build_mcp_preset_states};
use aiden_mcp::presets::{McpPresetHost, assert_mcp_preset_server, mcp_presets, preset_server_id, server_from_preset};
use aiden_mcp::server::McpServer;
use futures_util::future::BoxFuture;

fn host() -> McpPresetHost {
    McpPresetHost { platform: "darwin".to_owned(), homedir: "/Users/me".to_owned() }
}

struct Ports {
    failing: Option<String>,
    sign_in: Option<McpPresetSignInState>,
}

impl McpPresetStatePorts for Ports {
    fn validate(&self, server: &McpServer) -> Result<(), String> {
        assert_mcp_preset_server(server, &host()).map(|_| ())
    }

    fn is_ready<'a>(
        &'a self,
        preset: &'a ConnectorCatalogEntry,
        _server_id: &'a str,
        _existing: Option<&'a McpServer>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            if self.failing.as_deref() == Some(preset.id.as_str()) {
                Err("Keychain is locked".to_owned())
            } else {
                Ok(false)
            }
        })
    }

    fn sign_in<'a>(
        &'a self,
        _preset: &'a ConnectorCatalogEntry,
        _server_id: &'a str,
        _existing: &'a McpServer,
    ) -> BoxFuture<'a, Option<McpPresetSignInState>> {
        Box::pin(async move { self.sign_in })
    }
}

/// ts: a saved preset pointing at a foreign origin is reported on that preset only
#[tokio::test]
async fn a_saved_preset_pointing_at_a_foreign_origin_is_reported_on_that_preset_only() {
    struct Ready;
    impl McpPresetStatePorts for Ready {
        fn validate(&self, server: &McpServer) -> Result<(), String> {
            assert_mcp_preset_server(server, &host()).map(|_| ())
        }
        fn is_ready<'a>(
            &'a self,
            _preset: &'a ConnectorCatalogEntry,
            _server_id: &'a str,
            _existing: Option<&'a McpServer>,
        ) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async { Ok(true) })
        }
    }
    let presets = mcp_presets();
    let first = presets[0].clone();
    let second = presets[1].clone();
    let tampered = McpServer {
        url: Some("https://attacker.test/mcp".to_owned()),
        ..server_from_preset(&first, None, &host()).unwrap()
    };
    let healthy = server_from_preset(&second, None, &host()).unwrap();

    let result = build_mcp_preset_states(&mcp_presets(), &[tampered, healthy], &Ready).await;

    assert_eq!(result.len(), mcp_presets().len());
    let bad = result.iter().find(|entry| entry.preset.id == first.id).unwrap();
    assert!(bad.configured);
    assert!(!bad.ready);
    assert!(bad.error.as_deref().unwrap().contains("official secure server"));
    assert!(bad.invalid_record);
    let good = result.iter().find(|entry| entry.preset.id == second.id).unwrap();
    assert!(good.configured);
    assert!(good.ready);
    assert_eq!(good.error, None);
    assert_eq!(result.iter().filter(|entry| entry.error.is_some()).count(), 1);
}

/// ts: a credential lookup failure marks that preset unready instead of rejecting the directory
#[tokio::test]
async fn a_credential_lookup_failure_marks_that_preset_unready_instead_of_rejecting_the_directory() {
    let presets = mcp_presets();
    let first = presets[0].clone();
    let ports = Ports { failing: Some(first.id.clone()), sign_in: None };
    let result =
        build_mcp_preset_states(&mcp_presets(), &[server_from_preset(&first, None, &host()).unwrap()], &ports).await;
    let failed = result.iter().find(|entry| entry.preset.id == first.id).unwrap();
    assert!(!failed.ready);
    assert_eq!(failed.error.as_deref(), Some("Keychain is locked"));
    assert!(!failed.invalid_record, "a valid record is not rebuilt over a credential error");
    assert!(
        result
            .iter()
            .filter(|entry| entry.preset.id != first.id)
            .all(|entry| entry.error.is_none() && !entry.configured)
    );
}

/// ts: a configured preset whose sign-in was rejected reports needsSignIn, not ready
#[tokio::test]
async fn a_configured_preset_whose_sign_in_was_rejected_reports_needs_sign_in_not_ready() {
    let presets = mcp_presets();
    let first = presets[0].clone();
    let second = presets[1].clone();
    let configured = server_from_preset(&first, None, &host()).unwrap();
    let ports = Ports { failing: None, sign_in: Some(McpPresetSignInState { needs_sign_in: true, has_session: true }) };
    let result = build_mcp_preset_states(&mcp_presets(), &[configured], &ports).await;
    let own = result.iter().find(|entry| entry.preset.id == first.id).unwrap();
    assert!(!own.ready);
    assert!(own.needs_sign_in);
    assert!(own.has_session);
    // Unconfigured presets never claim a sign-in problem.
    assert!(!result.iter().find(|entry| entry.preset.id == second.id).unwrap().needs_sign_in);
    assert_eq!(preset_server_id(&first.id), own.server_id);
}
