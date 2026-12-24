//! port-of: main/services/aiden-remote-state.test.ts

use std::sync::Arc;
use std::sync::atomic::Ordering;

use aiden_json::{Value, json};
use aiden_profile::RuntimeProfileId;
use aiden_remote_host::lan_ports::{DEVELOPMENT_LAN_PORT, PRODUCTION_LAN_PORT};
use aiden_remote_host::state::{
    AgentAccess, BotsSupported, ConnectionMode, DataStoreStateStorage, DeviceType, IssueDeviceInput, McpServerSettings,
    PushDevice, StateDocument, StateRegistry, TailscaleOwnership, create_default_state, default_display_name,
    normalize_for_runtime_profile, parse_state_document, should_restore_at_startup,
};
use aiden_remote_proto::push::PushRegistration;
use aiden_remote_proto::{Capability, ErrorCode};

use crate::support::{
    Fixture, MemStorage, TestDeps, at, at_mut, capabilities, caps, default_doc, input, obj_mut, push_caps,
};

fn doc(fill: u8, name: Option<&str>) -> StateDocument {
    create_default_state(&mut |size| vec![fill; size], name, None).unwrap()
}

/// Polls `future` once and reports whether it is still pending.
async fn polls_pending<F: std::future::Future + Unpin>(future: &mut F) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(std::pin::Pin::new(&mut *future).poll(cx).is_pending())).await
}

fn err_text<T: std::fmt::Debug>(result: Result<T, aiden_remote_host::HostError>) -> String {
    result.unwrap_err().to_string()
}

/// ts: desktop device records round-trip without changing existing mobile grants
#[tokio::test]
async fn desktop_device_records_round_trip_without_changing_existing_mobile_grants() {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    for (name, ty) in [("mac", DeviceType::Mac), ("linux", DeviceType::Linux)] {
        state.issue(name, ty, "1").await;
    }
    let restored = Fixture::new(Some(state.stored()));
    restored.registry.initialize().await.unwrap();
    let types: Vec<DeviceType> =
        restored.registry.list_devices().await.unwrap().iter().map(|d| d.device_type).collect();
    assert_eq!(types, vec![DeviceType::Mac, DeviceType::Linux]);
    let stored = state.stored();
    assert!(
        at(&stored, "devices")
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d.get("acceptsBotCapabilities") == Some(&Value::Bool(false)))
    );
}

/// ts: remote device credentials persist only digests and authenticate with capability state
#[tokio::test]
async fn remote_device_credentials_persist_only_digests_and_authenticate_with_capability_state() {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    let issued = state.issue("Sambit’s iPhone", DeviceType::Iphone, "1.0").await;
    assert_eq!(issued.credential.len(), 43);
    let serialized = aiden_json::to_string(&state.stored());
    assert!(!serialized.contains(&issued.credential));
    assert!(serialized.contains("credentialDigest"));
    assert!(serialized.contains("lookupDigest"));
    assert_eq!(at(&state.stored(), "devices.0.acceptsBotCapabilities"), &Value::Bool(false));
    assert_eq!(issued.device.last_seen_at, 0);

    let authenticated = state.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert_eq!(authenticated.id, issued.device.id);
    assert!(!authenticated.revoked);
    assert!(authenticated.has(Capability::WorkspaceManage));
    assert!(!authenticated.has(Capability::BotRead));
    assert!(!authenticated.has(Capability::BotWrite));
    assert!(!authenticated.accepts_bot_capabilities);
    assert_eq!(state.registry.list_devices().await.unwrap()[0].last_seen_at, 1_000);
    assert_eq!(state.registry.authenticate(&"x".repeat(43)).await.unwrap(), None);
}

/// ts: paired device display names can refresh without changing device identity
#[tokio::test]
async fn paired_device_display_names_can_refresh_without_changing_device_identity() {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    let issued = state.issue("iPhone", DeviceType::Iphone, "1.0").await;
    let writes = state.writes();
    let updated = state.registry.update_device_name(&issued.device.id, "  Sambit’s   iPhone  ").await.unwrap().unwrap();
    assert_eq!(updated.id, issued.device.id);
    assert_eq!(updated.name, "Sambit’s iPhone");
    assert_eq!(at(&state.stored(), "devices.0.name").as_str(), Some("Sambit’s iPhone"));
    assert_eq!(state.writes(), writes + 1);
    let unchanged = state.registry.update_device_name(&issued.device.id, "Sambit’s iPhone").await.unwrap().unwrap();
    assert_eq!(unchanged.name, "Sambit’s iPhone");
    assert_eq!(state.writes(), writes + 1);
    assert_eq!(state.registry.update_device_name("device_missing", "Other iPhone").await.unwrap(), None);
    assert!(
        err_text(state.registry.update_device_name(&issued.device.id, "Bad\u{0}Name").await)
            .contains("visible characters")
    );
}

/// ts: Bot vocabulary negotiation persists independently from device authority
#[tokio::test]
async fn bot_vocabulary_negotiation_persists_independently_from_device_authority() {
    let state = Fixture::new(None);
    let issued = state
        .registry
        .issue_device(IssueDeviceInput {
            capabilities: Some(capabilities(&["server:read"])),
            accepts_bot_capabilities: true,
            ..input("Bot-aware iPhone", DeviceType::Iphone, "2.0")
        })
        .await
        .unwrap();
    assert_eq!(at(&state.stored(), "devices.0.acceptsBotCapabilities"), &Value::Bool(true));
    let authenticated = state.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert!(authenticated.accepts_bot_capabilities);
    assert_eq!(authenticated.capabilities, capabilities(&["server:read"]));
}

/// ts: Bot-aware devices preserve only coherent explicitly negotiated Bot grants
#[tokio::test]
async fn bot_aware_devices_preserve_only_coherent_explicitly_negotiated_bot_grants() {
    let state = Fixture::new(None);
    let issued = state
        .registry
        .issue_device(IssueDeviceInput {
            capabilities: Some(capabilities(&["server:read", "bot:read", "bot:write"])),
            accepts_bot_capabilities: true,
            ..input("Bot-authorized iPhone", DeviceType::Iphone, "2.0")
        })
        .await
        .unwrap();
    let authenticated = state.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert!(authenticated.accepts_bot_capabilities);
    assert_eq!(authenticated.capabilities, capabilities(&["server:read", "bot:read", "bot:write"]));
}

/// ts: post-pairing progress upgrades grant only the negotiated vocabulary
#[tokio::test]
async fn post_pairing_progress_upgrades_grant_only_the_negotiated_vocabulary() {
    let state = Fixture::new(None);
    let issued = state.issue("iPhone", DeviceType::Iphone, "1.0").await;
    let writes = state.writes();
    let upgraded = state
        .registry
        .upgrade_device_capabilities(&issued.device.id, &["tasks:read", "agents:read"])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        upgraded.capabilities[upgraded.capabilities.len() - 2..],
        capabilities(&["tasks:read", "agents:read"])[..]
    );
    assert_eq!(at(&state.stored(), "devices.0.acceptsProgressCapabilities"), &Value::Bool(true));
    assert_eq!(state.writes(), writes + 1);
    let authenticated = state.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert!(authenticated.has(Capability::TasksRead));
    assert!(authenticated.has(Capability::AgentsRead));
    assert!(!authenticated.has(Capability::BotRead));
    assert!(authenticated.accepts_progress_capabilities);
    assert!(!authenticated.accepts_bot_capabilities);
    let writes = state.writes();
    let unchanged =
        state.registry.upgrade_device_capabilities(&issued.device.id, &["tasks:read"]).await.unwrap().unwrap();
    assert_eq!(unchanged.id, issued.device.id);
    assert_eq!(state.writes(), writes);
}

/// ts: progress upgrades reject non-negotiable capabilities and revoked devices
#[tokio::test]
async fn progress_upgrades_reject_non_negotiable_capabilities_and_revoked_devices() {
    let state = Fixture::new(None);
    let issued = state.issue("iPhone", DeviceType::Iphone, "1.0").await;
    let writes = state.writes();
    for accepts in [
        vec!["bot:read"],
        vec!["chat:write"],
        vec!["tasks:read", "bot:write"],
        vec!["tasks:read", "tasks:read"],
        vec!["tasks:read", "agents:read", "server:read"],
        vec!["unknown:read"],
    ] {
        assert_eq!(state.registry.upgrade_device_capabilities(&issued.device.id, &accepts).await.unwrap(), None);
    }
    assert_eq!(state.registry.upgrade_device_capabilities("device_missing", &["tasks:read"]).await.unwrap(), None);
    assert_eq!(state.writes(), writes);
    assert_eq!(at(&state.stored(), "devices.0.acceptsProgressCapabilities"), &Value::Bool(false));
    state.registry.revoke_device(&issued.device.id).await.unwrap();
    assert_eq!(state.registry.upgrade_device_capabilities(&issued.device.id, &["tasks:read"]).await.unwrap(), None);
}

/// ts: legacy devices cannot hold progress grants they never negotiated
#[tokio::test]
async fn legacy_devices_cannot_hold_progress_grants_they_never_negotiated() {
    let state = Fixture::new(None);
    let issued = state.issue("iPhone", DeviceType::Iphone, "1.0").await;
    let mut stored = state.stored();
    push_caps(&mut stored, 0, &["tasks:read"]);
    let restored = Fixture::new(Some(stored));
    restored.registry.initialize().await.unwrap();
    let authenticated = restored.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert!(!authenticated.has(Capability::TasksRead));
}

/// ts: Linux host policy removes persisted Bot negotiation and grants
#[tokio::test]
async fn linux_host_policy_removes_persisted_bot_negotiation_and_grants() {
    let darwin = Fixture::new(None);
    let bot_input = |name: &str| IssueDeviceInput {
        capabilities: Some(capabilities(&["server:read", "bot:read", "bot:write"])),
        accepts_bot_capabilities: true,
        ..input(name, DeviceType::Iphone, "2.0")
    };
    let issued = darwin.registry.issue_device(bot_input("Previously Bot-aware iPhone")).await.unwrap();
    let linux = Fixture::with_policy(Some(darwin.stored()), false);
    let initialized = linux.registry.initialize().await.unwrap();
    assert!(!initialized.devices[0].accepts_bot_capabilities);
    assert_eq!(initialized.devices[0].capabilities, capabilities(&["server:read"]));
    assert_eq!(linux.writes(), 1);
    let authenticated = linux.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert!(!authenticated.accepts_bot_capabilities);
    assert_eq!(authenticated.capabilities, capabilities(&["server:read"]));
    assert!(
        err_text(linux.registry.issue_device(bot_input("New Bot-aware iPhone")).await).contains("device capabilities")
    );
}

/// ts: device issuance checks pairing authorization inside the durable mutation
#[tokio::test]
async fn device_issuance_checks_pairing_authorization_inside_the_durable_mutation() {
    let state = Fixture::new(None);
    // `acceptsBotCapabilities: "yes"` is unrepresentable in Rust; a non-paired type is the
    // metadata failure that remains reachable.
    assert!(
        err_text(state.registry.issue_device(input("Invalid iPhone", DeviceType::Agent, "1")).await)
            .contains("device metadata")
    );
    let result = state
        .registry
        .issue_device(IssueDeviceInput {
            capabilities: Some(capabilities(&["server:read", "bot:write"])),
            accepts_bot_capabilities: true,
            ..input("Write-only Bot iPhone", DeviceType::Iphone, "2")
        })
        .await;
    assert!(err_text(result).contains("device capabilities"));
    let result = state
        .registry
        .issue_device(IssueDeviceInput {
            capabilities: Some(capabilities(&["server:read", "bot:read"])),
            accepts_bot_capabilities: false,
            ..input("Non-negotiating Bot iPhone", DeviceType::Iphone, "2")
        })
        .await;
    assert!(err_text(result).contains("device capabilities"));
    let result = state
        .registry
        .issue_device(IssueDeviceInput {
            authorize_commit: Some(Box::new(|| false)),
            ..input("Cancelled iPhone", DeviceType::Iphone, "1")
        })
        .await;
    assert_eq!(result.unwrap_err().code(), Some(ErrorCode::PairingClosed));
    assert!(state.registry.list_devices().await.unwrap().is_empty());
    assert_eq!(state.writes(), 0);
}

/// ts: revocation is durable and preserves the revoked classification
#[tokio::test]
async fn revocation_is_durable_and_preserves_the_revoked_classification() {
    let state = Fixture::new(None);
    let issued = state.issue("iPad", DeviceType::Ipad, "1").await;
    assert!(state.registry.revoke_device(&issued.device.id).await.unwrap());
    assert!(!state.registry.revoke_device(&issued.device.id).await.unwrap());
    assert!(state.registry.authenticate(&issued.credential).await.unwrap().unwrap().revoked);
    assert_eq!(state.registry.list_devices().await.unwrap()[0].revoked_at, Some(1_000));
}

/// ts: revocation fences new device work and waits for already-admitted work without blocking another device
#[tokio::test]
async fn revocation_fences_new_device_work_and_waits_for_already_admitted_work_without_blocking_another_device() {
    let state = Fixture::new(None);
    let first = state.issue("First iPhone", DeviceType::Iphone, "1").await;
    let second = state.issue("Second iPhone", DeviceType::Iphone, "1").await;
    let mut release_first = state.registry.acquire_device_authorization(&first.device.id, true).unwrap();
    let registry = Arc::clone(&state.registry);
    let id = first.device.id.clone();
    state.registry.begin_revocation(&id);
    let revocation = tokio::spawn(async move { registry.revoke_device(&id).await });
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(!revocation.is_finished());
    let snapshot = state.registry.snapshot().await.unwrap();
    assert!(snapshot.devices.iter().find(|d| d.id == first.device.id).unwrap().revoked_at.is_some());
    let denied = state.registry.acquire_device_authorization(&first.device.id, true);
    assert_eq!(denied.err().and_then(|e| e.code()), Some(ErrorCode::CredentialRevoked));
    let mut release_second = state.registry.acquire_device_authorization(&second.device.id, true).unwrap();
    release_second.release();
    release_first.release();
    assert!(revocation.await.unwrap().unwrap());
    assert!(state.registry.authenticate(&first.credential).await.unwrap().unwrap().revoked);
    assert!(!state.registry.authenticate(&second.credential).await.unwrap().unwrap().revoked);
}

/// ts: failed revocation persistence reopens authorization for the still-valid device
#[tokio::test]
async fn failed_revocation_persistence_reopens_authorization_for_the_still_valid_device() {
    let state = Fixture::new(None);
    let issued = state.issue("iPhone", DeviceType::Iphone, "1").await;
    state.fail_next_save();
    assert!(err_text(state.registry.revoke_device(&issued.device.id).await).contains("disk unavailable"));
    let mut release = state.registry.acquire_device_authorization(&issued.device.id, true).unwrap();
    release.release();
    assert!(!state.registry.authenticate(&issued.credential).await.unwrap().unwrap().revoked);
}

/// rust-only: a TS promise cannot be cancelled, but a dropped Rust revocation must not make every
/// later revocation of that device a silent no-op.
#[tokio::test]
async fn a_revocation_dropped_mid_write_does_not_stop_a_later_revocation_from_persisting() {
    let state = Fixture::new(None);
    let issued = state.issue("iPhone", DeviceType::Iphone, "1").await;
    state.storage.hang_next.store(true, Ordering::SeqCst);
    {
        let abandoned = state.registry.revoke_device(&issued.device.id);
        let joined = state.registry.revoke_device(&issued.device.id);
        tokio::pin!(abandoned);
        tokio::pin!(joined);
        // Both calls park on the hung write; then the caller abandons them.
        for _ in 0..4 {
            assert!(polls_pending(&mut abandoned).await);
            assert!(polls_pending(&mut joined).await);
        }
    }
    assert!(state.stored().get("devices").unwrap().as_array().unwrap()[0].get("revokedAt").is_none_or(Value::is_null));
    assert!(state.registry.revoke_device(&issued.device.id).await.unwrap());
    assert_eq!(at(&state.stored(), "devices.0.revokedAt"), &Value::from(1_000));
    assert!(state.registry.authenticate(&issued.credential).await.unwrap().unwrap().revoked);
}

/// rust-only: a joiner whose leader is dropped takes the revocation over instead of reporting
/// `false`.
#[tokio::test]
async fn a_joined_revocation_takes_over_when_its_leader_is_dropped() {
    let state = Fixture::new(None);
    let issued = state.issue("iPhone", DeviceType::Iphone, "1").await;
    state.storage.hang_next.store(true, Ordering::SeqCst);
    let leader = state.registry.revoke_device(&issued.device.id);
    let joined = state.registry.revoke_device(&issued.device.id);
    tokio::pin!(joined);
    {
        tokio::pin!(leader);
        assert!(polls_pending(&mut leader).await);
        assert!(polls_pending(&mut joined).await);
    }
    assert!(joined.await.unwrap());
    assert_eq!(at(&state.stored(), "devices.0.revokedAt"), &Value::from(1_000));
}

/// ts: state restore rejects excess keys, duplicate identities, and raw credentials
#[test]
fn state_restore_rejects_excess_keys_duplicate_identities_and_raw_credentials() {
    let base = default_doc(1, None);
    let mut extra = base.clone();
    extra.as_object_mut().unwrap().insert("extra", Value::Bool(true));
    assert!(err_text(parse_state_document(&extra, None)).contains("state is invalid"));
    let mut with_credential = base.clone();
    *at_mut(&mut with_credential, "devices") = aiden_json::json!([{
        "id": "device", "name": "Phone", "type": "iphone", "clientVersion": "1",
        "lookupDigest": "a".repeat(43), "credentialSalt": "b".repeat(43), "credentialDigest": "c".repeat(43),
        "capabilities": ["server:read"], "createdAt": 1, "lastSeenAt": 1, "credential": "must-not-be-retained"
    }]);
    assert!(err_text(parse_state_document(&with_credential, None)).contains("invalid device"));
}

/// ts: remote access is off by default and persists an explicit listen mode
#[tokio::test]
async fn remote_access_is_off_by_default_and_persists_an_explicit_listen_mode() {
    let state = Fixture::new(None);
    let initial = state.registry.initialize().await.unwrap();
    assert!(!initial.enabled);
    assert!(!initial.lan_port_committed);
    assert_eq!(state.registry.snapshot().await.unwrap().connection_mode, ConnectionMode::Lan);
    state.registry.set_connection_mode(ConnectionMode::Both).await.unwrap();
    assert_eq!(state.registry.snapshot().await.unwrap().connection_mode, ConnectionMode::Both);
}

/// ts: pending Tailscale outcomes are bounded and commit atomically with ownership
#[tokio::test]
async fn pending_tailscale_outcomes_are_bounded_and_commit_atomically_with_ownership() {
    let state = Fixture::new(None);
    let target = "http://127.0.0.1:49221/api/aiden/v1";
    let pending = aiden_json::json!({
        "operation": "connect", "target": target, "beforeFingerprint": "a".repeat(64),
        "preservedFingerprint": "b".repeat(64), "normalizeListenerScaffolding": true, "createdAt": 1000
    });
    state.registry.begin_tailscale_pending_outcome(&pending).await.unwrap();
    assert_eq!(at(&state.stored(), "tailscalePendingOutcome"), &pending);
    let mut disconnect = pending.clone();
    *at_mut(&mut disconnect, "operation") = "disconnect".into();
    assert!(
        err_text(state.registry.begin_tailscale_pending_outcome(&disconnect).await)
            .contains("tailscale_reconciliation_required")
    );
    let ownership = TailscaleOwnership { path: "/api/aiden/v1".into(), target: target.into() };
    state.registry.commit_tailscale_outcome(Some(ownership)).await.unwrap();
    assert_eq!(
        at(&state.stored(), "tailscaleOwnership"),
        &aiden_json::json!({ "path": "/api/aiden/v1", "target": target })
    );
    assert!(state.stored().get("tailscalePendingOutcome").is_none());
    let mut bad = state.stored();
    let mut outcome = pending.clone();
    *at_mut(&mut outcome, "beforeFingerprint") = "not-a-digest".into();
    bad.as_object_mut().unwrap().insert("tailscalePendingOutcome", outcome);
    assert!(err_text(parse_state_document(&bad, None)).contains("invalid pending Tailscale outcome"));
}

/// ts: legacy endpoint commitment is inferred conservatively and persisted
#[tokio::test]
async fn legacy_endpoint_commitment_is_inferred_conservatively_and_persisted() {
    let mut fresh_legacy = default_doc(2, None);
    obj_mut(&mut fresh_legacy, "").remove("lanPortCommitted");
    assert!(!parse_state_document(&fresh_legacy, None).unwrap().lan_port_committed);
    let mut enabled_legacy = fresh_legacy.clone();
    *at_mut(&mut enabled_legacy, "enabled") = Value::Bool(true);
    assert!(parse_state_document(&enabled_legacy, None).unwrap().lan_port_committed);

    let mut paired_legacy = default_doc(3, None);
    obj_mut(&mut paired_legacy, "").remove("lanPortCommitted");
    let paired = Fixture::new(Some(paired_legacy));
    paired.issue("Phone", DeviceType::Iphone, "1").await;
    let mut paired_document = paired.stored();
    obj_mut(&mut paired_document, "").remove("lanPortCommitted");
    assert!(parse_state_document(&paired_document, None).unwrap().lan_port_committed);

    let migrated = Fixture::new(Some(fresh_legacy));
    let initialized = migrated.registry.initialize().await.unwrap();
    assert!(!initialized.lan_port_committed);
    assert_eq!(at(&migrated.stored(), "lanPortCommitted"), &Value::Bool(false));
    assert_eq!(migrated.writes(), 1);
}

/// ts: development migrates the listener while retaining live Serve ownership
#[test]
fn development_migrates_the_listener_while_retaining_live_serve_ownership() {
    let mut legacy = doc(4, None);
    legacy.lan_port_committed = true;
    legacy.tailscale_ownership =
        Some(TailscaleOwnership { path: "/api/aiden/v1".into(), target: "http://127.0.0.1:49221/api/aiden/v1".into() });
    let migrated = normalize_for_runtime_profile(&legacy, RuntimeProfileId::Development);
    assert_eq!(migrated.lan_port, DEVELOPMENT_LAN_PORT);
    assert_eq!(migrated.tailscale_ownership.as_ref().unwrap().target, "http://127.0.0.1:49221/api/aiden/v1");
    assert_eq!(legacy.lan_port, PRODUCTION_LAN_PORT);
    assert_eq!(normalize_for_runtime_profile(&legacy, RuntimeProfileId::Production).lan_port, PRODUCTION_LAN_PORT);
    let custom = StateDocument { lan_port: 51_000, ..legacy.clone() };
    assert_eq!(normalize_for_runtime_profile(&custom, RuntimeProfileId::Development).lan_port, 51_000);
    let second = StateDocument { lan_port: 49_222, ..legacy };
    assert_eq!(normalize_for_runtime_profile(&second, RuntimeProfileId::Development).lan_port, 50_222);
}

/// ts: development defers port migration while a Tailscale route outcome is unresolved
#[test]
fn development_defers_port_migration_while_a_tailscale_route_outcome_is_unresolved() {
    let mut legacy = doc(5, None);
    legacy.tailscale_pending_outcome = aiden_json::json!({
        "operation": "connect", "target": "http://127.0.0.1:49221/api/aiden/v1", "beforeFingerprint": "a".repeat(64),
        "preservedFingerprint": "b".repeat(64), "normalizeListenerScaffolding": false, "createdAt": 1000
    })
    .as_object()
    .cloned();
    assert_eq!(normalize_for_runtime_profile(&legacy, RuntimeProfileId::Development).lan_port, PRODUCTION_LAN_PORT);
}

/// ts: legacy devices default Bot vocabulary negotiation to false and persist the migration
#[tokio::test]
async fn legacy_devices_default_bot_vocabulary_negotiation_to_false_and_persist_the_migration() {
    let source = Fixture::new(None);
    let issued = source.issue("Legacy iPhone", DeviceType::Iphone, "1").await;
    let mut legacy = source.stored();
    push_caps(&mut legacy, 0, &["bot:write"]);
    obj_mut(&mut legacy, "devices.0").remove("acceptsBotCapabilities");
    let migrated = Fixture::new(Some(legacy));
    let initialized = migrated.registry.initialize().await.unwrap();
    assert!(!initialized.devices[0].accepts_bot_capabilities);
    assert!(!initialized.devices[0].capabilities.contains(&Capability::BotWrite));
    assert_eq!(at(&migrated.stored(), "devices.0.acceptsBotCapabilities"), &Value::Bool(false));
    assert!(!caps(&migrated.stored(), 0).contains(&"bot:write".to_owned()));
    assert_eq!(migrated.writes(), 1);
    let authenticated = migrated.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert!(!authenticated.accepts_bot_capabilities);
    assert!(!authenticated.has(Capability::BotWrite));

    let mut explicit = source.stored();
    push_caps(&mut explicit, 0, &["bot:read", "bot:write"]);
    *at_mut(&mut explicit, "devices.0.acceptsBotCapabilities") = Value::Bool(false);
    let sanitized = Fixture::new(Some(explicit));
    sanitized.registry.initialize().await.unwrap();
    assert_eq!(sanitized.writes(), 1);
    assert!(!caps(&sanitized.stored(), 0).iter().any(|c| c.starts_with("bot:")));

    let mut invalid = source.stored();
    *at_mut(&mut invalid, "devices.0.acceptsBotCapabilities") = "yes".into();
    assert!(err_text(parse_state_document(&invalid, None)).contains("invalid device"));
    let mut write_only = source.stored();
    *at_mut(&mut write_only, "devices.0.acceptsBotCapabilities") = Value::Bool(true);
    *at_mut(&mut write_only, "devices.0.capabilities") = aiden_json::json!(["server:read", "bot:write"]);
    assert!(err_text(parse_state_document(&write_only, None)).contains("invalid device"));
}

/// ts: legacy devices default progress vocabulary negotiation to false and persist the migration
#[tokio::test]
async fn legacy_devices_default_progress_vocabulary_negotiation_to_false_and_persist_the_migration() {
    let source = Fixture::new(None);
    source.issue("Legacy iPhone", DeviceType::Iphone, "1").await;
    let mut legacy = source.stored();
    push_caps(&mut legacy, 0, &["tasks:read"]);
    obj_mut(&mut legacy, "devices.0").remove("acceptsProgressCapabilities");
    let migrated = Fixture::new(Some(legacy));
    let initialized = migrated.registry.initialize().await.unwrap();
    assert!(!initialized.devices[0].accepts_progress_capabilities);
    assert!(!initialized.devices[0].capabilities.contains(&Capability::TasksRead));
    assert_eq!(at(&migrated.stored(), "devices.0.acceptsProgressCapabilities"), &Value::Bool(false));
    assert!(!caps(&migrated.stored(), 0).contains(&"tasks:read".to_owned()));
    assert_eq!(migrated.writes(), 1);

    let mut explicit = source.stored();
    push_caps(&mut explicit, 0, &["tasks:read", "agents:read"]);
    *at_mut(&mut explicit, "devices.0.acceptsProgressCapabilities") = Value::Bool(false);
    let sanitized = Fixture::new(Some(explicit));
    sanitized.registry.initialize().await.unwrap();
    assert_eq!(sanitized.writes(), 1);
    let stored = caps(&sanitized.stored(), 0);
    assert!(!stored.contains(&"tasks:read".to_owned()) && !stored.contains(&"agents:read".to_owned()));
}

/// ts: authentication revalidates Bot negotiation and capability implication
#[tokio::test]
async fn authentication_revalidates_bot_negotiation_and_capability_implication() {
    let bot_input = |name: &str, ty| IssueDeviceInput {
        capabilities: Some(capabilities(&["server:read", "bot:read", "bot:write"])),
        accepts_bot_capabilities: true,
        ..input(name, ty, "2")
    };
    let stripped = Fixture::new(None);
    let credential = stripped.registry.issue_device(bot_input("Bot iPhone", DeviceType::Iphone)).await.unwrap();
    let mut document = stripped.registry.snapshot().await.unwrap();
    document.devices[0].accepts_bot_capabilities = false;
    stripped.registry.replace_cached_document_for_test(document).await;
    let authenticated = stripped.registry.authenticate(&credential.credential).await.unwrap().unwrap();
    assert!(!authenticated.accepts_bot_capabilities);
    assert!(authenticated.has(Capability::ServerRead));
    assert!(!authenticated.has(Capability::BotRead));
    assert!(!authenticated.has(Capability::BotWrite));

    let rejected = Fixture::new(None);
    let credential = rejected.registry.issue_device(bot_input("Bot iPad", DeviceType::Ipad)).await.unwrap();
    let mut document = rejected.registry.snapshot().await.unwrap();
    document.devices[0].capabilities = capabilities(&["server:read", "bot:write"]);
    rejected.registry.replace_cached_document_for_test(document).await;
    assert_eq!(rejected.registry.authenticate(&credential.credential).await.unwrap(), None);
}

/// ts: committing an endpoint is durable, idempotent, and validates complete port pairs
#[tokio::test]
async fn committing_an_endpoint_is_durable_idempotent_and_validates_complete_port_pairs() {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    state.registry.commit_lan_port(50_200).await.unwrap();
    assert_eq!(at(&state.stored(), "lanPort").as_f64(), Some(50_200.0));
    assert_eq!(at(&state.stored(), "lanPortCommitted"), &Value::Bool(true));
    let writes = state.writes();
    state.registry.commit_lan_port(50_200).await.unwrap();
    assert_eq!(state.writes(), writes);
    assert!(err_text(state.registry.commit_lan_port(65_535).await).contains("listener port"));
    assert!(err_text(state.registry.commit_lan_port(50_201).await).contains("listener port"));
}

/// ts: legacy state gains a bounded computer label without changing stable identity
#[tokio::test]
async fn legacy_state_gains_a_bounded_computer_label_without_changing_stable_identity() {
    let mut legacy = default_doc(4, None);
    let instance_id = at(&legacy, "instanceId").as_str().unwrap().to_owned();
    obj_mut(&mut legacy, "").remove("displayName");
    let migrated = parse_state_document(&legacy, Some("Sambit’s Mac Studio.local")).unwrap();
    assert_eq!(migrated.instance_id, instance_id);
    assert_eq!(migrated.display_name, "Sambit’s Mac Studio");
    assert_eq!(default_display_name("   "), "Aiden Agent");
    let persisted = Fixture::new(Some(legacy));
    let initialized = persisted.registry.initialize().await.unwrap();
    assert_eq!(initialized.instance_id, instance_id);
    assert_eq!(initialized.display_name, "Aiden Agent");
    assert_eq!(at(&persisted.stored(), "displayName").as_str(), Some("Aiden Agent"));
    assert_eq!(persisted.writes(), 1, "initialization durably writes the normalized legacy document");
}

/// ts: current state initialization is read-only when no migration is needed
#[tokio::test]
async fn current_state_initialization_is_read_only_when_no_migration_is_needed() {
    let state = Fixture::new(Some(default_doc(5, Some("Current Mac"))));
    let initialized = state.registry.initialize().await.unwrap();
    assert_eq!(initialized.display_name, "Current Mac");
    assert_eq!(state.writes(), 0);
}

/// ts: production-shaped storage durably seeds missing files and migrates legacy labels
#[tokio::test]
async fn production_shaped_storage_durably_seeds_missing_files_and_migrates_legacy_labels() {
    let root = tempfile::tempdir().unwrap();
    let filename = "aiden-remote-state.json";
    let make = || {
        let storage =
            DataStoreStateStorage::new(root.path(), filename, &doc(9, Some("Studio Mac")), "Studio Mac", None);
        StateRegistry::new(Arc::new(storage), Arc::new(TestDeps::new(1_000, None)), Arc::new(BotsSupported))
    };
    let read_disk = || aiden_json::parse(&std::fs::read_to_string(root.path().join(filename)).unwrap()).unwrap();
    let seeded = make().initialize().await.unwrap();
    let disk = read_disk();
    assert_eq!(at(&disk, "instanceId").as_str(), Some(seeded.instance_id.as_str()));
    assert_eq!(at(&disk, "displayName").as_str(), Some("Studio Mac"));
    assert_eq!(at(&disk, "lanPortCommitted"), &Value::Bool(false));

    let mut legacy = default_doc(3, Some("Old Name"));
    obj_mut(&mut legacy, "").remove("displayName");
    obj_mut(&mut legacy, "").remove("lanPortCommitted");
    std::fs::write(root.path().join(filename), aiden_json::to_string(&legacy)).unwrap();
    let migrated = make().initialize().await.unwrap();
    let disk = read_disk();
    assert_eq!(Some(migrated.instance_id.as_str()), at(&legacy, "instanceId").as_str());
    assert_eq!(at(&disk, "displayName").as_str(), Some("Studio Mac"));
    assert_eq!(at(&disk, "lanPortCommitted"), &Value::Bool(false));
}

/// ts: renaming a Mac label is durable and never rotates instance or device identity
#[tokio::test]
async fn renaming_a_mac_label_is_durable_and_never_rotates_instance_or_device_identity() {
    let state = Fixture::new(None);
    let before = state.registry.initialize().await.unwrap();
    let issued = state.issue("Phone", DeviceType::Iphone, "1").await;
    state.registry.set_display_name("  Studio   Mac  ").await.unwrap();
    let after = state.registry.snapshot().await.unwrap();
    assert_eq!(after.display_name, "Studio Mac");
    assert_eq!(after.instance_id, before.instance_id);
    assert_eq!(after.devices[0].id, issued.device.id);
    assert!(err_text(state.registry.set_display_name("\n").await).contains("display name"));
    assert!(err_text(state.registry.set_display_name(&"x".repeat(81)).await).contains("display name"));
}

/// ts: first authentication is durable, later last-seen writes are throttled, and revocation wins
#[tokio::test]
async fn first_authentication_is_durable_later_last_seen_writes_are_throttled_and_revocation_wins() {
    let state = Fixture::new(None);
    let issued = state.issue("Phone", DeviceType::Iphone, "1").await;
    let writes = state.writes();
    state.set_now(1_000 + 60_000);
    state.registry.authenticate(&issued.credential).await.unwrap();
    assert_eq!(state.writes(), writes + 1);
    state.registry.authenticate(&issued.credential).await.unwrap();
    assert_eq!(state.writes(), writes + 1);
    state.set_now(1_000 + 7 * 60_000);
    state.registry.authenticate(&issued.credential).await.unwrap();
    assert_eq!(state.writes(), writes + 2);
    state.registry.revoke_device(&issued.device.id).await.unwrap();
    state.set_now(1_000 + 12 * 60_000);
    assert!(state.registry.authenticate(&issued.credential).await.unwrap().unwrap().revoked);
}

/// ts: concurrent first authenticated requests produce one durable connection transition
#[tokio::test]
async fn concurrent_first_authenticated_requests_produce_one_durable_connection_transition() {
    let state = Fixture::new(None);
    let issued = state.issue("Phone", DeviceType::Iphone, "1").await;
    let writes = state.writes();
    state.set_now(2_000);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let registry = Arc::clone(&state.registry);
        let credential = issued.credential.clone();
        tasks.push(tokio::spawn(async move { registry.authenticate(&credential).await }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap().unwrap().id, issued.device.id);
    }
    assert_eq!(state.writes(), writes + 1);
    assert_eq!(state.registry.list_devices().await.unwrap()[0].last_seen_at, 2_000);
}

/// ts: a failed first-contact save remains pending and retries durably
#[tokio::test]
async fn a_failed_first_contact_save_remains_pending_and_retries_durably() {
    let state = Fixture::new(None);
    let issued = state.issue("Phone", DeviceType::Iphone, "1").await;
    state.set_now(2_000);
    state.fail_next_save();
    assert!(err_text(state.registry.authenticate(&issued.credential).await).contains("disk unavailable"));
    assert_eq!(state.registry.list_devices().await.unwrap()[0].last_seen_at, 0);
    assert!(!state.registry.authenticate(&issued.credential).await.unwrap().unwrap().revoked);
    assert_eq!(state.registry.list_devices().await.unwrap()[0].last_seen_at, 2_000);
}

/// ts: revocation completed during credential verification wins before authentication returns
#[tokio::test]
async fn revocation_completed_during_credential_verification_wins_before_authentication_returns() {
    let storage = Arc::new(MemStorage::default());
    *storage.stored.lock().unwrap() = default_doc(5, None);
    let deps = Arc::new(TestDeps::new(3_000, Some(9)));
    let state = Fixture::from_parts(storage, deps.clone(), true);
    let issued = state.issue("Phone", DeviceType::Iphone, "1").await;
    deps.block_digest.store(true, Ordering::SeqCst);
    let registry = Arc::clone(&state.registry);
    let credential = issued.credential.clone();
    let authentication = tokio::spawn(async move { registry.authenticate(&credential).await });
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(state.registry.revoke_device(&issued.device.id).await.unwrap());
    deps.gate.send_replace(true);
    assert!(authentication.await.unwrap().unwrap().unwrap().revoked);
    assert_eq!(state.registry.list_devices().await.unwrap()[0].last_seen_at, 0);
}

/// ts: simulator control is negotiable only by paired desktops and never implies progress grants
#[tokio::test]
async fn simulator_control_is_negotiable_only_by_paired_desktops_and_never_implies_progress_grants() {
    let state = Fixture::new(None);
    let mac = state.issue("Studio", DeviceType::Mac, "1").await;
    let phone = state.issue("iPhone", DeviceType::Iphone, "1").await;
    let writes = state.writes();
    assert_eq!(
        state.registry.upgrade_device_capabilities(&phone.device.id, &["simulators:control"]).await.unwrap(),
        None
    );
    assert_eq!(
        state
            .registry
            .upgrade_device_capabilities(&phone.device.id, &["tasks:read", "simulators:control"])
            .await
            .unwrap(),
        None
    );
    assert_eq!(state.writes(), writes);
    let upgraded =
        state.registry.upgrade_device_capabilities(&mac.device.id, &["simulators:control"]).await.unwrap().unwrap();
    assert!(upgraded.capabilities.contains(&Capability::SimulatorsControl));
    assert_eq!(at(&state.stored(), "devices.0.acceptsProgressCapabilities"), &Value::Bool(false));
    let authenticated = state.registry.authenticate(&mac.credential).await.unwrap().unwrap();
    assert_eq!(authenticated.device_type, DeviceType::Mac);
    assert!(authenticated.has(Capability::SimulatorsControl));
    assert!(!authenticated.has(Capability::TasksRead));
    let writes = state.writes();
    assert!(
        state.registry.upgrade_device_capabilities(&mac.device.id, &["simulators:control"]).await.unwrap().is_some()
    );
    assert_eq!(state.writes(), writes);
}

/// ts: a persisted phone record can never hold simulator control
#[tokio::test]
async fn a_persisted_phone_record_can_never_hold_simulator_control() {
    let state = Fixture::new(None);
    let phone = state.issue("iPhone", DeviceType::Iphone, "1").await;
    let mut stored = state.stored();
    push_caps(&mut stored, 0, &["simulators:control"]);
    let restored = Fixture::new(Some(stored));
    restored.registry.initialize().await.unwrap();
    let authenticated = restored.registry.authenticate(&phone.credential).await.unwrap().unwrap();
    assert!(!authenticated.has(Capability::SimulatorsControl));
}

/// ts: phones negotiate only the phone run subset; the host feed stays desktop-only
#[tokio::test]
async fn phones_negotiate_only_the_phone_run_subset_the_host_feed_stays_desktop_only() {
    let state = Fixture::new(None);
    let desktop = state.issue("Studio", DeviceType::Linux, "1").await;
    let phone = state.issue("iPhone", DeviceType::Iphone, "1").await;
    let writes = state.writes();
    let result = state
        .registry
        .issue_device(IssueDeviceInput {
            capabilities: Some(capabilities(&["server:read", "runs:observe"])),
            ..input("iPad", DeviceType::Ipad, "1")
        })
        .await;
    assert!(result.is_err());
    for accepts in
        [vec!["host:events"], vec!["host:events", "runs:observe"], vec!["simulators:control", "runs:control"]]
    {
        assert_eq!(state.registry.upgrade_device_capabilities(&phone.device.id, &accepts).await.unwrap(), None);
    }
    assert_eq!(state.writes(), writes);
    let phone_upgrade = state
        .registry
        .upgrade_device_capabilities(&phone.device.id, &["runs:observe", "runs:control"])
        .await
        .unwrap()
        .unwrap();
    assert!(phone_upgrade.capabilities.contains(&Capability::RunsObserve));
    assert!(phone_upgrade.capabilities.contains(&Capability::RunsControl));
    let upgraded = state
        .registry
        .upgrade_device_capabilities(&desktop.device.id, &["host:events", "runs:observe"])
        .await
        .unwrap()
        .unwrap();
    assert!(upgraded.capabilities.contains(&Capability::HostEvents));
    assert!(!upgraded.capabilities.contains(&Capability::RunsControl));
    assert!(state.registry.authenticate(&desktop.credential).await.unwrap().unwrap().has(Capability::RunsObserve));

    let mut stored = state.stored();
    push_caps(&mut stored, 1, &["host:events"]);
    let restored = Fixture::new(Some(stored));
    restored.registry.initialize().await.unwrap();
    let restored_phone = restored.registry.authenticate(&phone.credential).await.unwrap().unwrap();
    assert!(!restored_phone.has(Capability::HostEvents));
    assert!(restored_phone.has(Capability::RunsObserve));
    assert!(restored_phone.has(Capability::RunsControl));
    assert!(restored.registry.authenticate(&desktop.credential).await.unwrap().unwrap().has(Capability::HostEvents));
}

/// ts: Android device identity survives restart without gaining desktop authority
#[tokio::test]
async fn android_device_identity_survives_restart_without_gaining_desktop_authority() {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    let issued = state.issue("Pixel", DeviceType::Android, "1").await;
    let restored = Fixture::new(Some(state.stored()));
    restored.registry.initialize().await.unwrap();
    let authenticated = restored.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert_eq!(authenticated.device_type, DeviceType::Android);
    assert!(authenticated.has(Capability::ChatWrite));
    assert!(!authenticated.has(Capability::HostEvents));
    assert!(!authenticated.has(Capability::SimulatorsControl));
    assert_eq!(restored.registry.list_devices().await.unwrap()[0].device_type, DeviceType::Android);
}

/// ts: the phone simulator viewer grant is negotiated only by phones and never issued at pairing
#[tokio::test]
async fn the_phone_simulator_viewer_grant_is_negotiated_only_by_phones_and_never_issued_at_pairing() {
    let state = Fixture::new(None);
    let mac = state.issue("Studio", DeviceType::Mac, "1").await;
    let phone = state.issue("iPhone", DeviceType::Iphone, "1").await;
    let tablet = state.issue("iPad", DeviceType::Ipad, "1").await;
    let android = state.issue("Pixel", DeviceType::Android, "1").await;
    let writes = state.writes();
    let result = state
        .registry
        .issue_device(IssueDeviceInput {
            capabilities: Some(capabilities(&["server:read", "simulators:mobile"])),
            ..input("Phone", DeviceType::Iphone, "1")
        })
        .await;
    assert!(result.is_err());
    assert_eq!(state.registry.upgrade_device_capabilities(&mac.device.id, &["simulators:mobile"]).await.unwrap(), None);
    assert_eq!(
        state
            .registry
            .upgrade_device_capabilities(&phone.device.id, &["simulators:mobile", "simulators:control"])
            .await
            .unwrap(),
        None
    );
    assert_eq!(state.writes(), writes);
    for (index, device) in [(1, &phone), (2, &tablet), (3, &android)] {
        let upgraded = state
            .registry
            .upgrade_device_capabilities(&device.device.id, &["simulators:mobile"])
            .await
            .unwrap()
            .unwrap();
        assert!(upgraded.capabilities.contains(&Capability::SimulatorsMobile));
        let authenticated = state.registry.authenticate(&device.credential).await.unwrap().unwrap();
        assert!(authenticated.has(Capability::SimulatorsMobile));
        assert!(!authenticated.has(Capability::SimulatorsControl));
        assert_eq!(at(&state.stored(), &format!("devices.{index}.acceptsProgressCapabilities")), &Value::Bool(false));
    }
    let mut stored = state.stored();
    push_caps(&mut stored, 0, &["simulators:mobile"]);
    let restored = Fixture::new(Some(stored));
    restored.registry.initialize().await.unwrap();
    assert!(!restored.registry.authenticate(&mac.credential).await.unwrap().unwrap().has(Capability::SimulatorsMobile));
    assert!(
        restored.registry.authenticate(&phone.credential).await.unwrap().unwrap().has(Capability::SimulatorsMobile)
    );
}

/// ts: bot:activity is an opt-in any paired device may negotiate and keep
#[tokio::test]
async fn bot_activity_is_an_opt_in_any_paired_device_may_negotiate_and_keep() {
    let state = Fixture::new(None);
    let issued = state.issue("iPhone", DeviceType::Iphone, "1.0").await;
    let upgraded = state
        .registry
        .upgrade_device_capabilities(&issued.device.id, &["bot:cards", "bot:activity"])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        upgraded.capabilities[upgraded.capabilities.len() - 2..],
        capabilities(&["bot:cards", "bot:activity"])[..]
    );
    let authenticated = state.registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert!(authenticated.has(Capability::BotActivity));
    assert!(!authenticated.accepts_progress_capabilities, "an opt-in is not a progress grant");
}

/// ts: bot:handoffs, schedule:cards, chat:jobs, chat:new-worktree, chat:continue-in-new-chat, stream:snapshot-reasons, bot:needs-you, chat:agent-slider, live:voice, agents:worktrees, agents:background-v1, agents:control-v1, agents:questions-v1, agents:acceptance-v1, agents:custom-v1, agents:usage-v1, agents:watchdog-v1, agents:workflows-v1 and agents:workflow-resume-v1 are opt-ins pairing never issues and any paired device may negotiate and keep
#[tokio::test]
async fn bot_handoffs_schedule_cards_chat_jobs_chat_new_worktree_chat_continue_in_new_chat_stream_s() {
    for opt_in in [
        "bot:handoffs",
        "schedule:cards",
        "chat:jobs",
        "chat:new-worktree",
        "chat:continue-in-new-chat",
        "stream:snapshot-reasons",
        "bot:needs-you",
        "chat:agent-slider",
        "live:voice",
        "agents:worktrees",
        "agents:background-v1",
        "agents:control-v1",
        "agents:questions-v1",
        "agents:acceptance-v1",
        "agents:custom-v1",
        "agents:usage-v1",
        "agents:watchdog-v1",
        "agents:workflows-v1",
        "agents:workflow-resume-v1",
    ] {
        let capability = Capability::parse(opt_in).unwrap();
        let state = Fixture::new(None);
        let mut devices = Vec::new();
        for ty in [DeviceType::Iphone, DeviceType::Android, DeviceType::Mac] {
            let issued = state.issue(ty.as_str(), ty, "1.0").await;
            assert!(!issued.device.capabilities.contains(&capability), "{opt_in} {ty:?}: pairing never issues it");
            let upgraded =
                state.registry.upgrade_device_capabilities(&issued.device.id, &[opt_in]).await.unwrap().unwrap();
            assert!(upgraded.capabilities.contains(&capability), "{opt_in} {ty:?}");
            devices.push(issued);
        }
        let restored = Fixture::new(Some(state.stored()));
        restored.registry.initialize().await.unwrap();
        for issued in &devices {
            let authenticated = restored.registry.authenticate(&issued.credential).await.unwrap().unwrap();
            assert!(authenticated.has(capability), "{opt_in}: the grant is persisted");
            assert!(!authenticated.accepts_progress_capabilities, "an opt-in is not a progress grant");
        }
    }
}

/// ts: bot:activity survives a restart, dies with revocation, and an older stored state simply lacks it
#[tokio::test]
async fn bot_activity_survives_a_restart_dies_with_revocation_and_an_older_stored_state_simply_lack() {
    let state = Fixture::new(None);
    let issued = state.issue("iPhone", DeviceType::Iphone, "1.0").await;
    state.registry.upgrade_device_capabilities(&issued.device.id, &["bot:activity"]).await.unwrap();
    let restored = Fixture::new(Some(state.stored()));
    restored.registry.initialize().await.unwrap();
    assert!(restored.registry.authenticate(&issued.credential).await.unwrap().unwrap().has(Capability::BotActivity));
    assert!(state.registry.revoke_device(&issued.device.id).await.unwrap());
    assert!(state.registry.authenticate(&issued.credential).await.unwrap().unwrap().revoked);
    let repaired = state.issue("iPhone", DeviceType::Iphone, "1.0").await;
    assert!(!state.registry.authenticate(&repaired.credential).await.unwrap().unwrap().has(Capability::BotActivity));
    state.registry.upgrade_device_capabilities(&repaired.device.id, &["bot:activity"]).await.unwrap();
    assert!(state.registry.authenticate(&repaired.credential).await.unwrap().unwrap().has(Capability::BotActivity));

    let older = Fixture::new(None);
    let legacy = older.issue("iPhone", DeviceType::Iphone, "1.0").await;
    let reloaded = Fixture::new(Some(older.stored()));
    reloaded.registry.initialize().await.unwrap();
    assert!(!reloaded.registry.authenticate(&legacy.credential).await.unwrap().unwrap().has(Capability::BotActivity));
    reloaded.registry.upgrade_device_capabilities(&legacy.device.id, &["bot:activity"]).await.unwrap();
    assert!(reloaded.registry.authenticate(&legacy.credential).await.unwrap().unwrap().has(Capability::BotActivity));
}

/// ts: outside apps get only chat capabilities, never approvals, even from a tampered state file
#[tokio::test]
async fn outside_apps_get_only_chat_capabilities_never_approvals_even_from_a_tampered_state_file() {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    let (read, _) = state.registry.issue_agent_app("Codex", AgentAccess::Read).await.unwrap();
    let (supervised, supervised_app) =
        state.registry.issue_agent_app("Claude Code", AgentAccess::Supervised).await.unwrap();
    let sorted = |caps: Vec<Capability>| {
        let mut names: Vec<&str> = caps.iter().map(|c| c.as_str()).collect();
        names.sort_unstable();
        names
    };
    assert_eq!(
        sorted(state.registry.authenticate(&read).await.unwrap().unwrap().capabilities),
        vec!["chat:read", "server:read"]
    );
    assert_eq!(
        sorted(state.registry.authenticate(&supervised).await.unwrap().unwrap().capabilities),
        vec!["chat:read", "chat:write", "server:read"]
    );
    let mut tampered = state.stored();
    for index in 0..2 {
        push_caps(&mut tampered, index, &["approval:respond", "files:read", "files:write", "bots:write"]);
        *at_mut(&mut tampered, &format!("devices.{index}.acceptsBotCapabilities")) = Value::Bool(true);
    }
    let restored = Fixture::new(Some(tampered));
    restored.registry.initialize().await.unwrap();
    for credential in [&read, &supervised] {
        let app = restored.registry.authenticate(credential).await.unwrap().unwrap();
        assert_eq!(app.device_type, DeviceType::Agent);
        assert!(!app.has(Capability::ApprovalRespond));
        assert!(
            app.capabilities
                .iter()
                .all(|c| matches!(c, Capability::ServerRead | Capability::ChatRead | Capability::ChatWrite))
        );
    }
    assert!(!restored.registry.authenticate(&read).await.unwrap().unwrap().has(Capability::ChatWrite));
    assert_eq!(
        restored.registry.upgrade_device_capabilities(&supervised_app.id, &["approval:respond"]).await.unwrap(),
        None
    );
    assert_eq!(
        restored.registry.upgrade_device_capabilities(&supervised_app.id, &["chat:progress"]).await.unwrap(),
        None
    );
}

/// ts: outside apps are connected only through their own call, listed apart from paired devices, with their own quota
#[tokio::test]
async fn outside_apps_are_connected_only_through_their_own_call_listed_apart_from_paired_devices_wi() {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    assert!(
        err_text(state.registry.issue_device(input("Sneaky", DeviceType::Agent, "1")).await)
            .contains("Invalid pairing device metadata")
    );
    // `access: "full"` is unrepresentable: `AgentAccess` has only read and supervised.
    let phone = state.issue("iPhone", DeviceType::Iphone, "1").await;
    let mut issued = Vec::new();
    for index in 0..16 {
        issued.push(state.registry.issue_agent_app(&format!("App {index}"), AgentAccess::Read).await.unwrap());
    }
    assert!(
        err_text(state.registry.issue_agent_app("One too many", AgentAccess::Read).await)
            .contains("outside app capacity")
    );
    state.issue("iPad", DeviceType::Ipad, "1").await;
    let types: Vec<DeviceType> = state.registry.list_devices().await.unwrap().iter().map(|d| d.device_type).collect();
    assert_eq!(types, vec![DeviceType::Iphone, DeviceType::Ipad]);
    let apps = state.registry.list_agent_apps().await.unwrap();
    assert_eq!(apps.len(), 16);
    assert_eq!(apps[0].id, issued[0].1.id);
    assert_eq!(apps[0].name, "App 0");
    assert_eq!(apps[0].access, AgentAccess::Read);
    assert_eq!(apps[0].capabilities, capabilities(&["server:read", "chat:read"]));
    assert_eq!((apps[0].created_at, apps[0].last_seen_at, apps[0].revoked_at), (1_000, 0, None));
    assert!(!apps.iter().any(|app| app.id == phone.device.id));
    state.registry.revoke_device(&issued[3].1.id).await.unwrap();
    state.registry.issue_agent_app("Replacement", AgentAccess::Supervised).await.unwrap();
    let after = state.registry.list_agent_apps().await.unwrap();
    assert_eq!(after.iter().find(|app| app.id == issued[3].1.id).unwrap().revoked_at, Some(1_000));
    assert!(state.registry.authenticate(&issued[3].0).await.unwrap().unwrap().revoked);
}

/// ts: the MCP server is off by default and keeps its switch and port across restarts
#[tokio::test]
async fn the_mcp_server_is_off_by_default_and_keeps_its_switch_and_port_across_restarts() {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    assert_eq!(state.registry.mcp_server_settings().await.unwrap(), McpServerSettings { enabled: false, port: None });
    state.registry.set_mcp_server_enabled(true).await.unwrap();
    state.registry.commit_mcp_server_port(49_401).await.unwrap();
    assert!(err_text(state.registry.commit_mcp_server_port(80).await).contains("Invalid MCP server port"));
    let restored = Fixture::new(Some(state.stored()));
    restored.registry.initialize().await.unwrap();
    assert_eq!(
        restored.registry.mcp_server_settings().await.unwrap(),
        McpServerSettings { enabled: true, port: Some(49_401) }
    );
    restored.registry.set_mcp_server_enabled(false).await.unwrap();
    let again = Fixture::new(Some(restored.stored()));
    again.registry.initialize().await.unwrap();
    assert_eq!(
        again.registry.mcp_server_settings().await.unwrap(),
        McpServerSettings { enabled: false, port: Some(49_401) }
    );
}

/// ts: startup restore reads the state document Remote Access actually writes
#[test]
fn startup_restore_reads_the_state_document_remote_access_actually_writes() {
    let user_data = tempfile::tempdir().unwrap();
    assert!(!should_restore_at_startup(user_data.path()), "no state file: nothing to restore");
    let state_path = user_data.path().join("aiden-remote-v1.json");
    let pristine = doc(1, None).to_value();
    std::fs::write(&state_path, aiden_json::to_string(&pristine)).unwrap();
    assert!(!should_restore_at_startup(user_data.path()), "pristine off state skips the service");
    let mut enabled = pristine.clone();
    *at_mut(&mut enabled, "enabled") = Value::Bool(true);
    std::fs::write(&state_path, aiden_json::to_string(&enabled)).unwrap();
    assert!(should_restore_at_startup(user_data.path()), "enabled Remote Access restores at startup");
    let mut mcp = pristine.clone();
    mcp.as_object_mut().unwrap().insert("mcpServer", aiden_json::json!({ "enabled": true, "port": 47100 }));
    std::fs::write(&state_path, aiden_json::to_string(&mcp)).unwrap();
    assert!(should_restore_at_startup(user_data.path()), "an enabled MCP server restores at startup");
    std::fs::write(&state_path, "{not json").unwrap();
    assert!(should_restore_at_startup(user_data.path()), "a corrupt file restores so the service can log the repair");
    std::fs::write(&state_path, aiden_json::to_string(&pristine) + &" ".repeat(512 * 1_024)).unwrap();
    assert!(should_restore_at_startup(user_data.path()), "an oversized file goes to the service's repair path");
    let elsewhere = user_data.path().join("elsewhere.json");
    std::fs::write(&elsewhere, aiden_json::to_string(&pristine)).unwrap();
    std::fs::remove_file(&state_path).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &state_path).unwrap();
    assert!(should_restore_at_startup(user_data.path()), "a linked file goes to the service's repair path");
    std::fs::remove_file(&state_path).unwrap();
    let status = std::process::Command::new("mkfifo").arg(&state_path).status().unwrap();
    assert!(status.success());
    assert!(should_restore_at_startup(user_data.path()), "a FIFO goes to the service's repair path without blocking");
}

/// rust-only: a state document this build cannot parse loads as corrupt and stays
/// write-protected (TS `rejectCorruptWrite`/`rejectUnsafeWrite` on the production store).
#[tokio::test]
async fn an_unreadable_state_document_is_never_overwritten() {
    use aiden_remote_host::state::StateStorage as _;
    let root = tempfile::tempdir().unwrap();
    let filename = "aiden-remote-state.json";
    let unreadable = r#"{"version":99,"enabled":"maybe"}"#;
    std::fs::write(root.path().join(filename), unreadable).unwrap();
    let storage = DataStoreStateStorage::new(root.path(), filename, &doc(9, Some("Studio Mac")), "Studio Mac", None);
    let loaded = storage.load().await.unwrap();
    assert_eq!(loaded, doc(9, Some("Studio Mac")).to_value());
    assert!(storage.save(doc(4, Some("Other")).to_value()).await.is_err());
    assert_eq!(std::fs::read_to_string(root.path().join(filename)).unwrap(), unreadable);
}

/// ts: device push registration persists across reload, skips desktops, and clears on revoke
#[tokio::test]
async fn device_push_registration_persists_across_reload_skips_desktops_and_clears_on_revoke() {
    let push = |token: &str| {
        PushRegistration::parse(&json!({
            "platform": "ios",
            "apnsEnvironment": "production",
            "token": token.repeat(64),
            "previewKey": "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM=",
            "preferences": {
                "needsAnswer": true, "responseReady": true, "runFailed": true, "botNeedsMe": true,
                "scheduledTasks": true, "showMessageText": true
            }
        }))
        .unwrap()
    };
    let tokens = |devices: Vec<PushDevice>| {
        devices.into_iter().map(|device| (device.device_id, device.push.registration.token)).collect::<Vec<_>>()
    };
    let state = Fixture::new(None);
    let phone = state.issue("iPhone", DeviceType::Iphone, "1.0").await.device.id;
    let mac = state.issue("Mac", DeviceType::Mac, "1.0").await.device.id;
    assert!(state.registry.set_device_push(&mac, push("c")).await.is_err());
    assert_eq!(state.registry.set_device_push(&phone, push("c")).await.unwrap().registration, push("c"));

    let restored = Fixture::new(Some(state.stored()));
    restored.registry.initialize().await.unwrap();
    let registry = &restored.registry;
    assert_eq!(tokens(registry.list_push_devices().await.unwrap()), [(phone.clone(), "c".repeat(64))]);

    // A stale token clears nothing.
    registry.set_device_push(&phone, push("d")).await.unwrap();
    assert!(!registry.clear_device_push(&phone, Some(&"c".repeat(64))).await.unwrap());
    assert_eq!(tokens(registry.list_push_devices().await.unwrap()), [(phone.clone(), "d".repeat(64))]);
    assert!(registry.clear_device_push(&phone, Some(&"d".repeat(64))).await.unwrap());
    assert_eq!(registry.list_push_devices().await.unwrap(), []);

    registry.set_device_push(&phone, push("c")).await.unwrap();
    assert!(registry.revoke_device(&phone).await.unwrap());
    assert_eq!(registry.list_push_devices().await.unwrap(), []);
}
