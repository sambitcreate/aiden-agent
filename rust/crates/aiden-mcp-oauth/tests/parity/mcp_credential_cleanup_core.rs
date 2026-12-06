//! port-of: main/services/mcp-credential-cleanup-core.test.ts

use std::cell::RefCell;

use aiden_mcp::exposure::McpExposure;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp_oauth::cleanup::{
    PendingCleanupKind, external_mcp_credential_cleanup_kind, mcp_credential_cleanup_after_config,
    mcp_credential_cleanup_snapshot, mcp_credential_connection_snapshot, mcp_preset_key_binding,
    mcp_runtime_connection_snapshot, parse_pending_mcp_credential_cleanup, pending_mcp_credential_cleanup_for_remove,
    pending_mcp_credential_cleanup_for_save, replace_mcp_credential_after_disconnect, same_mcp_credential_connection,
    same_mcp_runtime_connection,
};
use aiden_mcp_oauth::session::McpOAuthSession;

use crate::support::value;

fn base_server() -> McpServer {
    McpServer {
        id: "mcp-server".to_owned(),
        name: "MCP".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://mcp.example".to_owned()),
        enabled: true,
        oauth: true,
        ..McpServer::default()
    }
}

/// ts: preset credential replacement waits for connection invalidation
#[test]
fn preset_credential_replacement_waits_for_connection_invalidation() {
    let events = RefCell::new(Vec::new());
    let replacement = replace_mcp_credential_after_disconnect(
        || {
            events.borrow_mut().push("disconnect-start");
            events.borrow_mut().push("disconnect-end");
        },
        || {
            events.borrow_mut().push("replace");
            "done"
        },
    );
    assert_eq!(replacement, "done");
    assert_eq!(*events.borrow(), ["disconnect-start", "disconnect-end", "replace"]);
}

/// ts: MCP removal clears credentials only after the intended server is absent
#[test]
fn mcp_removal_clears_credentials_only_after_the_intended_server_is_absent() {
    let server = base_server();
    let pending = pending_mcp_credential_cleanup_for_remove(Some(&server), &server.id).unwrap();
    assert_eq!(pending.kind, PendingCleanupKind::Remove);
    let still_there = mcp_credential_cleanup_after_config(&pending, Some(&server));
    assert_eq!((still_there.resolved, still_there.clear_oauth, still_there.clear_preset_key), (true, false, false));
    let gone = mcp_credential_cleanup_after_config(&pending, None);
    assert_eq!((gone.resolved, gone.clear_oauth, gone.clear_preset_key), (true, true, true));
}

/// ts: same-id replacement after removal resolves by clearing old credentials
#[test]
fn same_id_replacement_after_removal_resolves_by_clearing_old_credentials() {
    let server = base_server();
    let pending = pending_mcp_credential_cleanup_for_remove(Some(&server), &server.id).unwrap();
    let replaced = McpServer { url: Some("https://other.example".to_owned()), ..server.clone() };
    let resolution = mcp_credential_cleanup_after_config(&pending, Some(&replaced));
    assert_eq!((resolution.resolved, resolution.clear_oauth, resolution.clear_preset_key), (true, true, true));
}

/// ts: OAuth disable clears tokens only after the exact new config is visible
#[test]
fn oauth_disable_clears_tokens_only_after_the_exact_new_config_is_visible() {
    let server = base_server();
    let disabled = McpServer { oauth: false, ..server.clone() };
    let pending = pending_mcp_credential_cleanup_for_save(Some(&server), &disabled).unwrap();
    assert_eq!(pending.kind, PendingCleanupKind::DisableOAuth);
    assert_eq!(mcp_credential_cleanup_after_config(&pending, Some(&server)).clear_oauth, false);
    assert_eq!(mcp_credential_cleanup_after_config(&pending, Some(&disabled)).clear_oauth, true);
    let moved = McpServer { url: Some("https://other.example".to_owned()), ..disabled.clone() };
    assert_eq!(
        mcp_credential_cleanup_after_config(&pending, Some(&moved)).clear_preset_key,
        true,
        "a second endpoint edit clears stale API-key credentials instead of wedging the journal"
    );
}

/// ts: a cleanup journal resolves safely when the portable file skips past its target
#[test]
fn a_cleanup_journal_resolves_safely_when_the_portable_file_skips_past_its_target() {
    let server = base_server();
    let target = McpServer { url: Some("https://target.example".to_owned()), ..server.clone() };
    let advanced = McpServer { url: Some("https://advanced.example".to_owned()), ..server.clone() };
    let pending = pending_mcp_credential_cleanup_for_save(Some(&server), &target).unwrap();
    let resolution = mcp_credential_cleanup_after_config(&pending, Some(&advanced));
    assert_eq!((resolution.resolved, resolution.clear_oauth, resolution.clear_preset_key), (true, true, true));
}

/// ts: pending MCP cleanup records are strict, bounded, and carry both snapshots
#[test]
fn pending_mcp_cleanup_records_are_strict_bounded_and_carry_both_snapshots() {
    let server = base_server();
    let pending = pending_mcp_credential_cleanup_for_remove(Some(&server), &server.id).unwrap();
    let parsed = parse_pending_mcp_credential_cleanup(&pending.to_value()).unwrap();
    assert_eq!(parsed, pending);
    let mut wrong_version = pending.to_value();
    if let Some(object) = wrong_version.as_object_mut() {
        object.insert("version".to_owned(), value("2"));
    }
    assert!(
        parse_pending_mcp_credential_cleanup(&wrong_version)
            .unwrap_err()
            .contains("Invalid pending MCP credential cleanup")
    );
    let mut wrong_id = pending.to_value();
    if let Some(object) = wrong_id.as_object_mut()
        && let Some(previous) = object.get_mut("previous").and_then(aiden_json::Value::as_object_mut)
    {
        previous.insert("id".to_owned(), value("\"different\""));
    }
    assert!(
        parse_pending_mcp_credential_cleanup(&wrong_id).unwrap_err().contains("Invalid pending MCP credential cleanup")
    );
}

/// ts: cleanup intent is derived from the configuration current inside mutation admission
#[test]
fn cleanup_intent_is_derived_from_the_configuration_current_inside_mutation_admission() {
    let server = base_server();
    let first_target = McpServer { url: Some("https://first.example".to_owned()), ..server.clone() };
    let second_target = McpServer { url: Some("https://second.example".to_owned()), ..server.clone() };
    let after_first_commit = pending_mcp_credential_cleanup_for_save(Some(&first_target), &second_target).unwrap();
    assert_eq!(after_first_commit.version, 1);
    assert_eq!(after_first_commit.kind, PendingCleanupKind::Replace);
    assert_eq!(after_first_commit.server_id, server.id);
    assert_eq!(after_first_commit.previous, Some(mcp_credential_cleanup_snapshot(&first_target)));
    assert_eq!(after_first_commit.target, Some(mcp_credential_cleanup_snapshot(&second_target)));
    assert_eq!(pending_mcp_credential_cleanup_for_save(Some(&second_target), &second_target), None);
    assert_eq!(pending_mcp_credential_cleanup_for_remove(None, &server.id), None);
    let removal = pending_mcp_credential_cleanup_for_remove(Some(&first_target), &server.id).unwrap();
    assert_eq!(removal.kind, PendingCleanupKind::Remove);
    assert_eq!(removal.previous, Some(mcp_credential_cleanup_snapshot(&first_target)));
    assert_eq!(removal.target, None);
    // Moving env/header values into the keychain is never a credential change.
    assert_eq!(pending_mcp_credential_cleanup_for_save(Some(&server), &server), None);
    assert_eq!(mcp_preset_key_binding(&server), mcp_preset_key_binding(&base_server()));
    assert_eq!(McpOAuthSession::default().tokens, None);
}

/// ts: runtime admission includes non-secret name and enabled changes
#[test]
fn runtime_admission_includes_non_secret_name_and_enabled_changes() {
    let server = base_server();
    let credential = mcp_credential_connection_snapshot(&server);
    let renamed = McpServer { name: "Renamed MCP".to_owned(), ..server.clone() };
    let disabled = McpServer { enabled: false, ..server.clone() };
    assert_eq!(
        same_mcp_credential_connection(Some(&credential), Some(&mcp_credential_connection_snapshot(&renamed))),
        true,
        "display-only changes do not trigger credential deletion"
    );
    assert_eq!(
        same_mcp_runtime_connection(
            Some(&mcp_runtime_connection_snapshot(&server)),
            Some(&mcp_runtime_connection_snapshot(&renamed))
        ),
        false
    );
    assert_eq!(
        same_mcp_runtime_connection(
            Some(&mcp_runtime_connection_snapshot(&server)),
            Some(&mcp_runtime_connection_snapshot(&disabled))
        ),
        false,
        "an in-flight enabled admission cannot survive an external disable"
    );
}

/// ts: exposure changes move the runtime fence without touching credentials
#[test]
fn exposure_changes_move_the_runtime_fence_without_touching_credentials() {
    let server = base_server();
    let hidden = McpServer { exposure: McpExposure::Hidden, ..server.clone() };
    let hidden_tool = McpServer { hidden_tools: vec!["lookup".to_owned()], ..server.clone() };
    for changed in [hidden, hidden_tool] {
        assert_eq!(
            same_mcp_runtime_connection(
                Some(&mcp_runtime_connection_snapshot(&server)),
                Some(&mcp_runtime_connection_snapshot(&changed))
            ),
            false
        );
        assert_eq!(pending_mcp_credential_cleanup_for_save(Some(&server), &changed), None, "hiding never signs out");
    }
    let defaulted = McpServer { exposure: McpExposure::Auto, hidden_tools: Vec::new(), ..server.clone() };
    assert_eq!(mcp_runtime_connection_snapshot(&defaulted), mcp_runtime_connection_snapshot(&server));
    let sorted = McpServer { hidden_tools: vec!["b".to_owned(), "a".to_owned()], ..server.clone() };
    let already_sorted = McpServer { hidden_tools: vec!["a".to_owned(), "b".to_owned()], ..server.clone() };
    assert_eq!(mcp_runtime_connection_snapshot(&sorted), mcp_runtime_connection_snapshot(&already_sorted));
}

/// ts: changing OAuth metadata authority rotates the credential identity and survives cleanup journal parsing
#[test]
fn changing_oauth_metadata_authority_rotates_the_credential_identity_and_survives_cleanup_journal_parsing() {
    let server = base_server();
    let target =
        McpServer { auth_server_metadata_url: Some("https://identity.test/metadata".to_owned()), ..server.clone() };
    let pending = pending_mcp_credential_cleanup_for_save(Some(&server), &target).unwrap();
    assert_eq!(parse_pending_mcp_credential_cleanup(&pending.to_value()).unwrap(), pending);
    assert_eq!(
        same_mcp_runtime_connection(
            Some(&mcp_runtime_connection_snapshot(&server)),
            Some(&mcp_runtime_connection_snapshot(&target))
        ),
        false
    );
    let resolution = mcp_credential_cleanup_after_config(&pending, Some(&target));
    assert_eq!((resolution.resolved, resolution.clear_oauth, resolution.clear_preset_key), (true, true, true));
}

/// ts: a journal written before credentials stopped covering env/header values recovers an uncommitted edit without clearing anything
#[test]
fn a_journal_written_before_credentials_stopped_covering_env_header_values_recovers_an_uncommitted_edit_without_clearing_anything()
 {
    let configured = McpServer {
        id: "docs".to_owned(),
        name: "Docs".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://docs.example.test/mcp".to_owned()),
        headers: [("Authorization".to_owned(), "Bearer secret".to_owned())].into_iter().collect(),
        oauth: true,
        enabled: true,
        ..McpServer::default()
    };
    let moved = McpServer { url: Some("https://moved.example.test/mcp".to_owned()), ..configured.clone() };
    let persisted = value(&format!(
        r#"{{"version":1,"kind":"replace","serverId":"docs","previous":{},"target":{}}}"#,
        aiden_json::to_string(&mcp_credential_connection_snapshot(&configured).to_value()),
        aiden_json::to_string(&mcp_credential_connection_snapshot(&moved).to_value())
    ));
    assert!(
        aiden_json::to_string(&persisted.get("previous").cloned().unwrap()).contains("headersHash"),
        "the previous writer stored full snapshots"
    );
    let pending = parse_pending_mcp_credential_cleanup(&persisted).unwrap();
    let uncommitted = mcp_credential_cleanup_after_config(&pending, Some(&configured));
    assert_eq!((uncommitted.resolved, uncommitted.clear_oauth, uncommitted.clear_preset_key), (true, false, false));
    assert_eq!(mcp_credential_cleanup_after_config(&pending, Some(&moved)).clear_oauth, true);
    let _ = external_mcp_credential_cleanup_kind(&configured, Some(&moved));
}
