//! port-of: main/services/mcp-config-lease.test.ts

use std::sync::{Arc, Mutex};

use aiden_mcp::config_lease::{
    McpConfigurationLeaseRegistry, invalidate_changed_mcp_configuration_leases, with_mcp_configuration_publication,
};
use aiden_mcp::exposure::McpExposure;
use aiden_mcp::server::{McpServer, McpTransport};

fn server(overrides: impl FnOnce(&mut McpServer)) -> McpServer {
    let mut server = McpServer {
        id: "server-1".to_owned(),
        name: "Server".to_owned(),
        enabled: true,
        transport: McpTransport::Http,
        url: Some("https://example.test/mcp".to_owned()),
        ..McpServer::default()
    };
    overrides(&mut server);
    server
}

/// ts: MCP configuration leases invalidate synchronously and epochs never revive
#[test]
fn mcp_configuration_leases_invalidate_synchronously_and_epochs_never_revive() {
    let registry = McpConfigurationLeaseRegistry::new();
    let first = registry.acquire("server-1").unwrap();
    first.assert_current().unwrap();
    registry.invalidate("server-1").unwrap();
    assert_eq!(first.signal.aborted(), true);
    assert!(first.assert_current().unwrap_err().contains("configuration changed"));

    let second = registry.acquire("server-1").unwrap();
    assert_eq!(second.epoch, first.epoch + 1);
    second.assert_current().unwrap();
    assert!(registry.acquire("").unwrap_err().contains("Invalid MCP server"));
}

/// ts: abort observers synchronously acquire the already-published replacement epoch
#[test]
fn abort_observers_synchronously_acquire_the_already_published_replacement_epoch() {
    let registry = McpConfigurationLeaseRegistry::new();
    let first = registry.acquire("server-1").unwrap();
    let acquired: Arc<Mutex<Option<aiden_mcp::config_lease::McpConfigurationLease>>> = Arc::new(Mutex::new(None));
    let slot = acquired.clone();
    let observer_registry = registry.clone();
    first.signal.on_abort(move || {
        *slot.lock().unwrap() = observer_registry.acquire("server-1").ok();
    });
    registry.invalidate("server-1").unwrap();
    let acquired = acquired.lock().unwrap().clone().unwrap();
    assert_eq!(acquired.epoch, first.epoch + 1);
    assert_eq!(acquired.signal.aborted(), false);
    acquired.assert_current().unwrap();
}

/// ts: epoch exhaustion is rejected before aborting the current lease
#[test]
fn epoch_exhaustion_is_rejected_before_aborting_the_current_lease() {
    let registry = McpConfigurationLeaseRegistry::new();
    registry.set_epoch_for_test("server-1", i64::MAX as u64);
    let lease = registry.acquire("server-1").unwrap();
    assert!(registry.invalidate("server-1").unwrap_err().contains("epoch was exhausted"));
    assert_eq!(lease.signal.aborted(), false);
    lease.assert_current().unwrap();
}

/// ts: runtime configuration reconciliation invalidates only changed servers
#[test]
fn runtime_configuration_reconciliation_invalidates_only_changed_servers() {
    let registry = McpConfigurationLeaseRegistry::new();
    let unchanged = registry.acquire("server-1").unwrap();
    let changed = registry.acquire("server-2").unwrap();
    invalidate_changed_mcp_configuration_leases(
        &[
            server(|_| {}),
            server(|server| {
                server.id = "server-2".to_owned();
                server.url = Some("https://old.test/mcp".to_owned());
            }),
        ],
        &[
            server(|_| {}),
            server(|server| {
                server.id = "server-2".to_owned();
                server.url = Some("https://new.test/mcp".to_owned());
            }),
        ],
        &registry,
    )
    .unwrap();
    unchanged.assert_current().unwrap();
    assert!(changed.assert_current().unwrap_err().contains("configuration changed"));
}

/// ts: an exposure-only change fences live leases; restating the default does not
#[test]
fn an_exposure_only_change_fences_live_leases_restating_the_default_does_not() {
    let registry = McpConfigurationLeaseRegistry::new();
    let hidden = registry.acquire("server-1").unwrap();
    let exposure = registry.acquire("server-2").unwrap();
    let untouched = registry.acquire("server-3").unwrap();
    invalidate_changed_mcp_configuration_leases(
        &[
            server(|_| {}),
            server(|server| server.id = "server-2".to_owned()),
            server(|server| server.id = "server-3".to_owned()),
        ],
        &[
            server(|server| server.hidden_tools = vec!["lookup".to_owned()]),
            server(|server| {
                server.id = "server-2".to_owned();
                server.exposure = McpExposure::Hidden;
            }),
            server(|server| {
                server.id = "server-3".to_owned();
                server.exposure = McpExposure::Auto;
                server.hidden_tools = Vec::new();
            }),
        ],
        &registry,
    )
    .unwrap();
    assert!(hidden.assert_current().unwrap_err().contains("configuration changed"));
    assert!(exposure.assert_current().unwrap_err().contains("configuration changed"));
    untouched.assert_current().unwrap();
}

/// ts: two-sided publication invalidates a lease acquired while commit awaits
#[tokio::test]
async fn two_sided_publication_invalidates_a_lease_acquired_while_commit_awaits() {
    let registry = McpConfigurationLeaseRegistry::new();
    let (release, paused) = tokio::sync::oneshot::channel::<()>();
    let publication = {
        let registry = registry.clone();
        tokio::spawn(async move {
            with_mcp_configuration_publication(&registry, "server-1", || async move {
                let _ = paused.await;
            })
            .await
        })
    };
    tokio::task::yield_now().await;
    let during_commit = registry.acquire("server-1").unwrap();
    during_commit.assert_current().unwrap();
    let _ = release.send(());
    publication.await.unwrap().unwrap();
    assert_eq!(during_commit.signal.aborted(), true);
    assert!(during_commit.assert_current().unwrap_err().contains("configuration changed"));
    registry.acquire("server-1").unwrap().assert_current().unwrap();
}

/// Main #1155: what is kept per configuration (the tool catalog) hears about every invalidation.
#[test]
fn invalidation_listeners_run_after_the_old_epoch_ends() {
    let registry = McpConfigurationLeaseRegistry::new();
    let lease = registry.acquire("server-1").unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    registry.on_invalidate(move |server_id| {
        sink.lock().unwrap().push((server_id.to_owned(), lease.assert_current().is_err()));
    });
    registry.clone().invalidate("server-1").unwrap();
    registry.invalidate("server-2").unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![("server-1".to_owned(), true), ("server-2".to_owned(), true)]);
}
