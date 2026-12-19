//! port-of: main/services/mcp-connector-client-boundary.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_json::Value;
use aiden_mcp::client_boundary::{
    ConnectorDiscoveryPorts, ConnectorSourceAttestations, admit_connector_discovery, existing_or_connect,
};
use aiden_mcp::connection::GenerationBoundConnectionCache;
use aiden_mcp::discovery::{Dependency, McpBuiltToolsMemo};
use aiden_mcp::inventory::{
    BotConnectorForegroundLifetime, BoundConnectorScope, bot_connector_inventory_cache_only,
    bot_connector_inventory_server, with_bot_connector_cached_inventory_scope, with_bot_connector_foreground_lifetime,
    with_bot_connector_inventory_scope,
};
use aiden_mcp::rpc::{AbortSignal, McpError};
use futures_util::FutureExt;
use tokio::sync::Notify;

struct Client {
    id: usize,
}

#[derive(Default)]
struct Fixture {
    cache: GenerationBoundConnectionCache<Client, McpError>,
    connections: Arc<AtomicUsize>,
}

impl Fixture {
    async fn connect(&self, id: &str) -> Result<Arc<Client>, McpError> {
        let connections = Arc::clone(&self.connections);
        let connect = self.cache.get_or_connect(
            id,
            move || Client { id: connections.fetch_add(1, Ordering::SeqCst) + 1 },
            |_, _, _| async { Ok(()) }.boxed(),
            |_| async {}.boxed(),
            None,
        );
        existing_or_connect(|| self.cache.peek_connected(id), connect).await
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

fn refused<T>(result: Result<T, McpError>, why: &str) {
    let Err(error) = result else { panic!("expected a refusal about {why}") };
    assert!(error.to_string().contains(why), "{error}");
}

/// ts: watch assembly uses approved live clients and cannot connect a cache-only second server
#[tokio::test]
async fn watch_assembly_uses_only_approved_live_clients() {
    let f = Fixture::default();
    let selected = f.connect("selected").await.unwrap();
    with_bot_connector_inventory_scope("selected", async {
        assert!(Arc::ptr_eq(&f.connect("selected").await?, &selected));
        refused(f.connect("other-catalog-only").await, "foreground");
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(f.connections(), 1);
    let other = f.connect("other-catalog-only").await.unwrap();
    assert_eq!(other.id, 2, "ordinary foreground assembly still connects another server");
}

/// ts: a watch does not join a foreground transport that is still awaiting approval
#[tokio::test]
async fn a_watch_does_not_join_a_pending_transport() {
    let cache = GenerationBoundConnectionCache::<Client, McpError>::default();
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let foreground = {
        let (cache, entered, release) = (cache.clone(), Arc::clone(&entered), Arc::clone(&release));
        tokio::spawn(async move {
            let connect = move |_, _, _| {
                async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(())
                }
                .boxed()
            };
            cache.get_or_connect("selected", || Client { id: 1 }, connect, |_| async {}.boxed(), None).await
        })
    };
    entered.notified().await;
    with_bot_connector_inventory_scope("selected", async {
        let join = async { panic!("a watch must not wait for the pending transport") };
        refused(existing_or_connect(|| cache.peek_connected("selected"), join).await, "foreground");
        Ok(())
    })
    .await
    .unwrap();
    release.notify_one();
    foreground.await.unwrap().unwrap();
    assert!(cache.peek_connected("selected").is_some());
}

/// ts: a tool or resource built for a watch retains the boundary when invoked after assembly
#[tokio::test]
async fn a_tool_built_for_a_watch_retains_the_boundary() {
    let f = Fixture::default();
    f.connect("selected").await.unwrap();
    let bound =
        with_bot_connector_inventory_scope("selected", async { Ok(BoundConnectorScope::capture()) }).await.unwrap();
    f.cache.close_idle("selected").await;
    refused(bound.run(f.connect("selected")).await, "foreground");
    assert_eq!(f.connections(), 1, "the escaped callback never starts a replacement transport");
    assert_eq!(f.connect("selected").await.unwrap().id, 2);
    let repaired = bound.run(f.connect("selected")).await.unwrap();
    assert_eq!(repaired.id, 2, "explicit foreground repair supplies a newly approved live session");
}

/// ts: built tool memo separates watch callbacks from an earlier attended context
#[tokio::test]
async fn the_built_tool_memo_separates_watch_callbacks() {
    let memo = McpBuiltToolsMemo::<BoundConnectorScope>::new();
    let identity = Dependency::identity(Arc::new(()));
    let keyed = |scope: Value| [identity.clone(), Dependency::equal(scope)];
    let set = |scope: Value, tool: BoundConnectorScope| memo.set("selected", &keyed(scope), Arc::new(|| true), tool);
    set(Value::Null, BoundConnectorScope::capture());
    let watch = with_bot_connector_inventory_scope("selected", async {
        assert!(memo.get("selected", &keyed("selected".into())).is_none());
        Ok(BoundConnectorScope::capture())
    })
    .await
    .unwrap();
    set("selected".into(), watch);
    let reused = memo.get("selected", &keyed("selected".into())).unwrap();
    assert!(memo.get("selected", &keyed(Value::Null)).is_none());
    let seen = reused.run(async { Ok(bot_connector_inventory_server()) }).await.unwrap();
    assert_eq!(seen.as_deref(), Some("selected"));
}

/// ts: Calendar source attestation never transfers to a replacement client or changed credential/configuration epoch
#[tokio::test]
async fn an_attestation_never_transfers_to_another_client_or_epoch() {
    let identities = ConnectorSourceAttestations::<Client>::default();
    let (original, replacement) = (Arc::new(Client { id: 1 }), Arc::new(Client { id: 2 }));
    let current = AtomicBool::new(true);
    let assert_current =
        || if current.load(Ordering::SeqCst) { Ok(()) } else { Err(McpError::io("approved session closed")) };
    let digest = "a".repeat(64);
    refused(identities.attest(&original, 1, &digest, assert_current), "foreground");
    let lifetime = BotConnectorForegroundLifetime {
        signal: AbortSignal::new(),
        assert_current: Arc::new(|| async { Ok(()) }.boxed()),
    };
    with_bot_connector_foreground_lifetime(lifetime, async {
        identities.attest(&original, 1, &digest, assert_current)
    })
    .await
    .unwrap();
    assert_eq!(identities.get(&original, 1, assert_current).unwrap(), Some(digest.clone()));
    assert_eq!(identities.get(&replacement, 1, assert_current).unwrap(), None);
    let changed = identities.get(&original, 2, assert_current).unwrap();
    assert_eq!(changed, None, "even the same still-closing client cannot authorize changed credentials");
    let bound = with_bot_connector_cached_inventory_scope("selected", async { Ok(BoundConnectorScope::capture()) })
        .await
        .unwrap();
    let callback = || {
        bound.run(async {
            assert!(bot_connector_inventory_cache_only());
            identities.get(&original, 1, assert_current)
        })
    };
    assert_eq!(callback().await.unwrap(), Some(digest));
    current.store(false, Ordering::SeqCst);
    refused(callback().await, "closed");
}

struct Ports {
    server_id: &'static str,
    live: AtomicBool,
    current: AtomicBool,
    admissions: AtomicUsize,
    keys: AtomicUsize,
    runs: AtomicUsize,
    barrier: Notify,
}

impl Ports {
    fn new(server_id: &'static str) -> Self {
        Self {
            server_id,
            live: AtomicBool::new(true),
            current: AtomicBool::new(true),
            admissions: AtomicUsize::new(0),
            keys: AtomicUsize::new(0),
            runs: AtomicUsize::new(0),
            barrier: Notify::new(),
        }
    }
}

impl ConnectorDiscoveryPorts<&'static str> for Ports {
    fn server_id(&self) -> &str {
        self.server_id
    }

    fn assert_existing(&self) -> Result<(), McpError> {
        if self.live.load(Ordering::SeqCst) { Ok(()) } else { Err(McpError::io("cold")) }
    }

    async fn assert_configured(&self) -> Result<(), McpError> {
        if self.current.load(Ordering::SeqCst) { Ok(()) } else { Err(McpError::io("config changed")) }
    }

    async fn run_existing(&self) -> Result<&'static str, McpError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok("cached current tool assembly")
    }

    async fn normal_admission(&self) -> Result<&'static str, McpError> {
        self.admissions.fetch_add(1, Ordering::SeqCst);
        self.barrier.notified().await;
        self.keys.fetch_add(1, Ordering::SeqCst);
        Ok("ordinary admitted tools")
    }
}

/// ts: actual source-scoped discovery bypasses an unrelated cleanup barrier and never invokes credential admission
#[tokio::test]
async fn source_scoped_discovery_bypasses_the_ordinary_admission() {
    let ports = Ports::new("selected");
    let mut ordinary = Box::pin(admit_connector_discovery(&ports));
    assert!((&mut ordinary).now_or_never().is_none(), "the ordinary discovery waits at the cleanup barrier");
    with_bot_connector_cached_inventory_scope("selected", async {
        assert_eq!(admit_connector_discovery(&ports).await?, "cached current tool assembly");
        refused(admit_connector_discovery(&Ports::new("other")).await, "another connector");
        ports.live.store(false, Ordering::SeqCst);
        refused(admit_connector_discovery(&ports).await, "cold");
        ports.live.store(true, Ordering::SeqCst);
        ports.current.store(false, Ordering::SeqCst);
        refused(admit_connector_discovery(&ports).await, "config changed");
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(ports.runs.load(Ordering::SeqCst), 1);
    assert_eq!(ports.admissions.load(Ordering::SeqCst), 1);
    assert_eq!(ports.keys.load(Ordering::SeqCst), 0, "the source path neither waits for cleanup nor reads a key");
    ports.barrier.notify_one();
    assert_eq!(ordinary.await.unwrap(), "ordinary admitted tools");
    assert_eq!(ports.keys.load(Ordering::SeqCst), 1);
}
