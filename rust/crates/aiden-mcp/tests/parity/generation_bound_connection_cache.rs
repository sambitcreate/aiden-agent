//! port-of: main/services/generation-bound-connection-cache.test.ts

use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::Value;
use aiden_mcp::connection::{
    ConnectionBounds, ConnectionCacheOptions, Current, GenerationBoundConnectionAttempts,
    GenerationBoundConnectionCache, OnClosed, close_again_after_settled,
};
use aiden_mcp::fetch_policy::{
    FetchBody, FetchHeaders, FetchResponse, FetchSend, McpFetch, McpFetchPolicy, McpFetchPolicyOptions,
};
use aiden_mcp::http_transport::McpHttpTransport;
use aiden_mcp::rpc::{CallOptions, McpClient, McpError, McpFuture, McpRequester};
use aiden_mcp::testing::{FixtureServer, ServerReply, in_memory_transport_pair, tools_capability};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use tokio::sync::{oneshot, watch};

/// A one-way barrier (`new Promise((resolve) => { release = resolve; })`).
#[derive(Clone)]
struct Gate(Arc<watch::Sender<bool>>);

impl Gate {
    fn new() -> Self {
        Self(Arc::new(watch::channel(false).0))
    }

    fn open(&self) {
        self.0.send_replace(true);
    }

    async fn wait(&self) {
        let mut receiver = self.0.subscribe();
        receiver.wait_for(|open| *open).await.ok();
    }
}

/// Let spawned work run until `condition` holds (the TS tests' `await` of a tick).
async fn until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("condition reached");
}

fn noop_close<T: Send + Sync + 'static>(_value: Arc<T>) -> BoxFuture<'static, ()> {
    async {}.boxed()
}

fn ok_connect<T: Send + Sync + 'static>(
    _value: Arc<T>,
    _current: Current,
    _closed: OnClosed,
) -> BoxFuture<'static, Result<(), String>> {
    async { Ok(()) }.boxed()
}

fn superseded<T>(result: Result<T, String>) {
    let Err(error) = result else { panic!("expected the attempt to be superseded") };
    assert!(error.contains("superseded"), "{error}");
}

struct ReadyValue {
    id: usize,
    transport_ready: AtomicBool,
    closed_after_ready: AtomicBool,
}

fn close_ready(value: Arc<ReadyValue>) -> BoxFuture<'static, ()> {
    async move {
        if value.transport_ready.load(Ordering::SeqCst) {
            value.closed_after_ready.store(true, Ordering::SeqCst);
        }
    }
    .boxed()
}

/// ts: disconnect invalidates an in-flight connection before it can populate the cache
#[tokio::test]
async fn disconnect_invalidates_an_in_flight_connection_before_it_can_populate_the_cache() {
    let cache: GenerationBoundConnectionCache<ReadyValue> = GenerationBoundConnectionCache::default();
    let created = Arc::new(AtomicUsize::new(0));
    let create = {
        let created = created.clone();
        move || ReadyValue {
            id: created.fetch_add(1, Ordering::SeqCst) + 1,
            transport_ready: AtomicBool::new(false),
            closed_after_ready: AtomicBool::new(false),
        }
    };
    let stale_value: Arc<Mutex<Option<Arc<ReadyValue>>>> = Arc::new(Mutex::new(None));
    let barrier = Gate::new();

    let stale = tokio::spawn({
        let cache = cache.clone();
        let create = create.clone();
        let stale_value = stale_value.clone();
        let barrier = barrier.clone();
        async move {
            cache
                .get_or_connect(
                    "server",
                    create,
                    move |value: Arc<ReadyValue>, _current, _closed| {
                        if value.id == 1 {
                            *stale_value.lock().unwrap() = Some(value.clone());
                        }
                        async move {
                            barrier.wait().await;
                            value.transport_ready.store(true, Ordering::SeqCst);
                            Ok(())
                        }
                        .boxed()
                    },
                    close_ready,
                    None,
                )
                .await
        }
    });
    until(|| cache.ids() == ["server"]).await;
    let generation = cache.generation("server");
    let disconnected = tokio::spawn({
        let cache = cache.clone();
        async move { cache.disconnect("server").await }
    });
    until(|| cache.generation("server") != generation).await;
    barrier.open();
    disconnected.await.unwrap();
    // Disconnect waits for the cancelled attempt's own teardown to finish.
    let stale_value = stale_value.lock().unwrap().clone().expect("stale value");
    assert_eq!(stale_value.closed_after_ready.load(Ordering::SeqCst), true);
    superseded(stale.await.unwrap());
    assert_eq!(created.load(Ordering::SeqCst), 1);

    let current = cache
        .get_or_connect(
            "server",
            create,
            |value: Arc<ReadyValue>, _current, _closed| {
                value.transport_ready.store(true, Ordering::SeqCst);
                async { Ok(()) }.boxed()
            },
            close_ready,
            None,
        )
        .await
        .unwrap();
    assert_eq!(current.id, 2);
    assert_eq!(current.closed_after_ready.load(Ordering::SeqCst), false);
    assert_eq!(cache.ids(), ["server"]);
    cache.disconnect("server").await;
    assert_eq!(current.closed_after_ready.load(Ordering::SeqCst), true);
    assert!(cache.ids().is_empty());
}

/// ts: a failed connection attempt cannot remain cached as a rejected promise
#[tokio::test]
async fn a_failed_connection_attempt_cannot_remain_cached_as_a_rejected_promise() {
    let cache: GenerationBoundConnectionCache<usize> = GenerationBoundConnectionCache::default();
    let created = Arc::new(AtomicUsize::new(0));
    let create = {
        let created = created.clone();
        move || created.fetch_add(1, Ordering::SeqCst) + 1
    };
    let failed = cache
        .get_or_connect(
            "server",
            create.clone(),
            |_value, _current, _closed| async { Err("connect failed".to_owned()) }.boxed(),
            noop_close,
            None,
        )
        .await;
    assert!(failed.unwrap_err().contains("connect failed"));

    let retry = cache.get_or_connect("server", create, ok_connect, noop_close, None).await.unwrap();
    assert_eq!(*retry, 2);
}

/// ts: a retained OAuth-style lease stays current after connect until disconnect
#[tokio::test]
async fn a_retained_oauth_style_lease_stays_current_after_connect_until_disconnect() {
    let cache: GenerationBoundConnectionCache<AtomicUsize> = GenerationBoundConnectionCache::default();
    let connection_is_current: Arc<Mutex<Option<Current>>> = Arc::new(Mutex::new(None));
    let client = cache
        .get_or_connect(
            "oauth-server",
            || AtomicUsize::new(0),
            {
                let slot = connection_is_current.clone();
                move |_value, is_current, _closed| {
                    *slot.lock().unwrap() = Some(is_current);
                    async { Ok(()) }.boxed()
                }
            },
            noop_close,
            None,
        )
        .await
        .unwrap();

    let read_token_after_connect = || -> Result<(), String> {
        let current = connection_is_current.lock().unwrap().clone();
        if !current.is_some_and(|is_current| is_current()) {
            return Err("OAuth connection lease expired.".to_owned());
        }
        client.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };
    read_token_after_connect().unwrap();
    assert_eq!(client.load(Ordering::SeqCst), 1, "post-connect OAuth reads retain exact cache ownership");

    cache.disconnect("oauth-server").await;
    assert!(read_token_after_connect().unwrap_err().contains("lease expired"));
}

/// ts: a queue-admitted cache generation cannot start after invalidation
#[tokio::test]
async fn a_queue_admitted_cache_generation_cannot_start_after_invalidation() {
    let cache: GenerationBoundConnectionCache<usize> = GenerationBoundConnectionCache::default();
    let admitted_generation = cache.generation("server");
    cache.disconnect("server").await;
    let created = AtomicBool::new(false);

    superseded(
        cache
            .get_or_connect(
                "server",
                || {
                    created.store(true, Ordering::SeqCst);
                    1
                },
                ok_connect,
                noop_close,
                Some(admitted_generation),
            )
            .await,
    );
    assert_eq!(created.load(Ordering::SeqCst), false);
}

/// ts: invalidation during auth resolution prevents a late transport start
#[tokio::test]
async fn invalidation_during_auth_resolution_prevents_a_late_transport_start() {
    let cache: GenerationBoundConnectionCache<usize> = GenerationBoundConnectionCache::default();
    let started = Gate::new();
    let auth_barrier = Gate::new();
    let transport_started = Arc::new(AtomicBool::new(false));
    let pending = tokio::spawn({
        let cache = cache.clone();
        let started = started.clone();
        let auth_barrier = auth_barrier.clone();
        let transport_started = transport_started.clone();
        async move {
            cache
                .get_or_connect(
                    "server",
                    || 1,
                    move |_value, is_current, _closed| {
                        async move {
                            started.open();
                            auth_barrier.wait().await;
                            if !is_current() {
                                return Err("The MCP connection was superseded.".to_owned());
                            }
                            transport_started.store(true, Ordering::SeqCst);
                            Ok(())
                        }
                        .boxed()
                    },
                    noop_close,
                    None,
                )
                .await
        }
    });

    started.wait().await;
    let generation = cache.generation("server");
    let disconnected = tokio::spawn({
        let cache = cache.clone();
        async move { cache.disconnect("server").await }
    });
    until(|| cache.generation("server") != generation).await;
    auth_barrier.open();
    disconnected.await.unwrap();
    superseded(pending.await.unwrap());
    assert_eq!(transport_started.load(Ordering::SeqCst), false);
}

struct OneShotValue {
    ready: AtomicBool,
    closed_after_ready: AtomicBool,
}

/// ts: one-shot attempts close again after a cancelled connect becomes ready
#[tokio::test]
async fn one_shot_attempts_close_again_after_a_cancelled_connect_becomes_ready() {
    let attempts: Arc<GenerationBoundConnectionAttempts<OneShotValue>> =
        Arc::new(GenerationBoundConnectionAttempts::new());
    let generation = attempts.generation("server");
    let started = Gate::new();
    let connect_barrier = Gate::new();
    let used = Arc::new(AtomicBool::new(false));
    let created_value: Arc<Mutex<Option<Arc<OneShotValue>>>> = Arc::new(Mutex::new(None));
    let pending = tokio::spawn({
        let attempts = attempts.clone();
        let started = started.clone();
        let connect_barrier = connect_barrier.clone();
        let used = used.clone();
        let created_value = created_value.clone();
        async move {
            attempts
                .run(
                    "server",
                    generation,
                    || OneShotValue { ready: AtomicBool::new(false), closed_after_ready: AtomicBool::new(false) },
                    move |value: Arc<OneShotValue>, _current| {
                        *created_value.lock().unwrap() = Some(value.clone());
                        async move {
                            started.open();
                            connect_barrier.wait().await;
                            value.ready.store(true, Ordering::SeqCst);
                            Ok::<(), String>(())
                        }
                        .boxed()
                    },
                    move |_value, _current| {
                        async move {
                            used.store(true, Ordering::SeqCst);
                            Ok(())
                        }
                        .boxed()
                    },
                    |value: Arc<OneShotValue>| {
                        async move {
                            if value.ready.load(Ordering::SeqCst) {
                                value.closed_after_ready.store(true, Ordering::SeqCst);
                            }
                        }
                        .boxed()
                    },
                )
                .await
        }
    });

    started.wait().await;
    let disconnected = tokio::spawn({
        let attempts = attempts.clone();
        async move { attempts.disconnect("server").await }
    });
    until(|| attempts.generation("server") != generation).await;
    connect_barrier.open();
    disconnected.await.unwrap();
    superseded(pending.await.unwrap());
    assert_eq!(used.load(Ordering::SeqCst), false);
    let created_value = created_value.lock().unwrap().clone().expect("created value");
    assert_eq!(created_value.closed_after_ready.load(Ordering::SeqCst), true);
}

/// ts: post-settlement teardown runs after either resolve or reject
#[tokio::test]
async fn post_settlement_teardown_runs_after_either_resolve_or_reject() {
    for rejects in [false, true] {
        let (release, released) = oneshot::channel::<()>();
        let operation = async move {
            released.await.ok();
            if rejects { Err("failed".to_owned()) } else { Ok(()) }
        }
        .shared();
        let closes = Arc::new(AtomicUsize::new(0));
        let teardown = close_again_after_settled(operation.clone(), {
            let closes = closes.clone();
            move || {
                async move {
                    closes.fetch_add(1, Ordering::SeqCst);
                }
                .boxed()
            }
        });
        release.send(()).unwrap();
        let _settled: Result<(), String> = operation.await;
        teardown.await.unwrap();
        assert_eq!(closes.load(Ordering::SeqCst), 1);
    }
}

#[derive(Default)]
struct LeaseClient {
    id: usize,
    onclose: Mutex<Option<OnClosed>>,
    is_current: Mutex<Option<Current>>,
}

impl LeaseClient {
    fn onclose(&self) -> Option<OnClosed> {
        self.onclose.lock().unwrap().clone()
    }

    fn close_callback(&self) {
        if let Some(onclose) = self.onclose() {
            onclose();
        }
    }

    fn is_current(&self) -> Option<bool> {
        self.is_current.lock().unwrap().clone().map(|is_current| is_current())
    }
}

/// ts: transport closure evicts the client and expires its lease without revoking configuration
#[tokio::test]
async fn transport_closure_evicts_the_client_and_expires_its_lease_without_revoking_configuration() {
    let cache: GenerationBoundConnectionCache<LeaseClient> = GenerationBoundConnectionCache::default();
    let created = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let generation = cache.generation("server");
    let acquire = || {
        let created = created.clone();
        let closes = closes.clone();
        cache.get_or_connect(
            "server",
            move || LeaseClient { id: created.fetch_add(1, Ordering::SeqCst) + 1, ..LeaseClient::default() },
            |client: Arc<LeaseClient>, is_current, on_closed| {
                *client.onclose.lock().unwrap() = Some(on_closed);
                *client.is_current.lock().unwrap() = Some(is_current);
                async { Ok(()) }.boxed()
            },
            move |client: Arc<LeaseClient>| {
                closes.fetch_add(1, Ordering::SeqCst);
                client.close_callback();
                async {}.boxed()
            },
            Some(generation),
        )
    };

    let first = acquire().await.unwrap();
    assert!(Arc::ptr_eq(&acquire().await.unwrap(), &first));
    assert_eq!(first.is_current(), Some(true));
    assert!(first.onclose().is_some());
    first.close_callback();
    assert_eq!(first.is_current(), Some(false));
    assert!(cache.ids().is_empty());
    assert_eq!(closes.load(Ordering::SeqCst), 0, "an SDK close callback must not recursively close the client");
    assert_eq!(cache.generation("server"), generation);

    let (second, concurrent) = tokio::join!(acquire(), acquire());
    let (second, concurrent) = (second.unwrap(), concurrent.unwrap());
    assert_eq!(second.id, 2);
    assert!(Arc::ptr_eq(&concurrent, &second), "recovery deduplicates concurrent discovery");
    first.close_callback();
    assert!(Arc::ptr_eq(&acquire().await.unwrap(), &second), "a late old callback cannot evict its replacement");
    assert_eq!(second.is_current(), Some(true));
    cache.disconnect("server").await;
    assert_eq!(second.is_current(), Some(false));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    superseded(acquire().await);
}

type Releases = Arc<Mutex<Vec<oneshot::Sender<()>>>>;

fn acquire_held(
    cache: &GenerationBoundConnectionCache<LeaseClient>,
    created: &Arc<AtomicUsize>,
    clients: &Arc<Mutex<Vec<Arc<LeaseClient>>>>,
    releases: &Releases,
) -> impl Future<Output = Result<Arc<LeaseClient>, String>> + Send + 'static {
    let cache = cache.clone();
    let created = created.clone();
    let clients = clients.clone();
    let releases = releases.clone();
    async move {
        cache
            .get_or_connect(
                "server",
                move || LeaseClient { id: created.fetch_add(1, Ordering::SeqCst) + 1, ..LeaseClient::default() },
                move |client: Arc<LeaseClient>, _is_current, on_closed| {
                    *client.onclose.lock().unwrap() = Some(on_closed);
                    clients.lock().unwrap().push(client);
                    let (release, released) = oneshot::channel::<()>();
                    releases.lock().unwrap().push(release);
                    async move {
                        released.await.ok();
                        Ok(())
                    }
                    .boxed()
                },
                |client: Arc<LeaseClient>| {
                    client.close_callback();
                    async {}.boxed()
                },
                None,
            )
            .await
    }
}

/// ts: closure during connect cannot publish a dead client or remove a pending replacement
#[tokio::test]
async fn closure_during_connect_cannot_publish_a_dead_client_or_remove_a_pending_replacement() {
    let cache: GenerationBoundConnectionCache<LeaseClient> = GenerationBoundConnectionCache::default();
    let created = Arc::new(AtomicUsize::new(0));
    let clients: Arc<Mutex<Vec<Arc<LeaseClient>>>> = Arc::new(Mutex::new(Vec::new()));
    let releases: Releases = Arc::new(Mutex::new(Vec::new()));
    let client = |index: usize| clients.lock().unwrap()[index].clone();
    let release = |index: usize| {
        let sender = std::mem::replace(&mut releases.lock().unwrap()[index], oneshot::channel().0);
        sender.send(()).unwrap();
    };

    let first = tokio::spawn(acquire_held(&cache, &created, &clients, &releases));
    until(|| clients.lock().unwrap().len() == 1).await;
    assert!(client(0).onclose().is_some());
    client(0).close_callback();
    let second = tokio::spawn(acquire_held(&cache, &created, &clients, &releases));
    until(|| clients.lock().unwrap().len() == 2).await;
    assert_eq!(clients.lock().unwrap().len(), 2);
    client(0).close_callback();
    release(0);
    superseded(first.await.unwrap());
    release(1);
    let replacement = second.await.unwrap().unwrap();
    assert_eq!(replacement.id, 2);
    assert!(Arc::ptr_eq(&acquire_held(&cache, &created, &clients, &releases).await.unwrap(), &replacement));
    cache.disconnect("server").await;
}

/// ts: an immediate close at the end of connect is rejected instead of cached
#[tokio::test]
async fn an_immediate_close_at_the_end_of_connect_is_rejected_instead_of_cached() {
    let cache: GenerationBoundConnectionCache<()> = GenerationBoundConnectionCache::default();
    let closes = Arc::new(AtomicUsize::new(0));
    superseded(
        cache
            .get_or_connect(
                "server",
                || (),
                |_client, _is_current, on_closed| {
                    async move {
                        on_closed();
                        Ok(())
                    }
                    .boxed()
                },
                {
                    let closes = closes.clone();
                    move |_client| {
                        closes.fetch_add(1, Ordering::SeqCst);
                        async {}.boxed()
                    }
                },
                None,
            )
            .await,
    );
    assert!(cache.ids().is_empty());
    assert_eq!(closes.load(Ordering::SeqCst), 1, "failed setup retains its best-effort cleanup");
}

async fn first_tool_name(client: &McpClient) -> Result<String, McpError> {
    let listed = client.request("tools/list", None, CallOptions::default()).await?;
    let name = listed
        .get("tools")
        .and_then(Value::as_array)
        .and_then(|tools| tools.first())
        .and_then(|tool| tool.get("name"))
        .and_then(Value::as_str)
        .expect("tool name");
    Ok(name.to_owned())
}

/// ts: real server closure allows the next discovery to establish a fresh session
#[tokio::test]
async fn real_server_closure_allows_the_next_discovery_to_establish_a_fresh_session() {
    let cache: GenerationBoundConnectionCache<McpClient, McpError> = GenerationBoundConnectionCache::default();
    let servers: Arc<Mutex<Vec<Arc<FixtureServer>>>> = Arc::new(Mutex::new(Vec::new()));
    let acquire = || {
        let servers = servers.clone();
        cache.get_or_connect(
            "server",
            || McpClient::new("cache-regression", "1"),
            move |client: Arc<McpClient>, _is_current, on_closed| {
                async move {
                    client.on_close(on_closed);
                    let (client_side, server_side) = in_memory_transport_pair();
                    {
                        let mut servers = servers.lock().unwrap();
                        let session = servers.len() + 1;
                        let respond = move |method: String, _params: Option<Value>| {
                            let reply = (method == "tools/list").then(|| {
                                ServerReply::Result(aiden_json::json!({ "tools": [
                                    { "name": format!("session_{session}"), "inputSchema": { "type": "object" } },
                                ] }))
                            });
                            Box::pin(async move { reply }) as McpFuture<'static, Option<ServerReply>>
                        };
                        servers.push(Arc::new(FixtureServer::start(
                            server_side,
                            tools_capability(),
                            Arc::new(respond),
                        )));
                    }
                    client.connect(client_side).await
                }
                .boxed()
            },
            |client: Arc<McpClient>| {
                async move {
                    client.close().await.ok();
                }
                .boxed()
            },
            None,
        )
    };
    let server = |index: usize| servers.lock().unwrap()[index].clone();

    let first = acquire().await.unwrap();
    assert_eq!(first_tool_name(&first).await.unwrap(), "session_1");
    server(0).close().await;
    let closed = first_tool_name(&first).await.unwrap_err();
    assert!(closed.message().to_lowercase().contains("closed"), "{}", closed.message());
    let second = acquire().await.unwrap();
    assert!(!Arc::ptr_eq(&second, &first));
    assert_eq!(first_tool_name(&second).await.unwrap(), "session_2");
    assert_eq!(servers.lock().unwrap().len(), 2);

    // t.after
    cache.disconnect("server").await;
    let all: Vec<Arc<FixtureServer>> = servers.lock().unwrap().clone();
    futures_util::future::join_all(all.iter().map(|server| server.close())).await;
}

/// ts: settled Settings attempts revoke their transport predicate before asynchronous close
#[tokio::test]
async fn settled_settings_attempts_revoke_their_transport_predicate_before_asynchronous_close() {
    let attempts: GenerationBoundConnectionAttempts<()> = GenerationBoundConnectionAttempts::new();
    let current: Arc<Mutex<Option<Current>>> = Arc::new(Mutex::new(None));
    let checked_during_close = Arc::new(AtomicBool::new(false));
    let is_current = {
        let current = current.clone();
        move || current.lock().unwrap().clone().expect("predicate captured")()
    };
    attempts
        .run(
            "settings",
            attempts.generation("settings"),
            || (),
            {
                let current = current.clone();
                move |_value, is_current| {
                    *current.lock().unwrap() = Some(is_current);
                    async { Ok::<(), String>(()) }.boxed()
                }
            },
            |_value, _is_current| async { Ok("status") }.boxed(),
            {
                let checked_during_close = checked_during_close.clone();
                let is_current = is_current.clone();
                move |_value| {
                    checked_during_close.store(true, Ordering::SeqCst);
                    assert_eq!(is_current(), false);
                    async {}.boxed()
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(checked_during_close.load(Ordering::SeqCst), true);
    assert_eq!(is_current(), false);
}

struct IdleValue {
    id: usize,
    closed: AtomicBool,
}

/// ts: idle close drops the connection but lets holders of the same generation reconnect
#[tokio::test]
async fn idle_close_drops_the_connection_but_lets_holders_of_the_same_generation_reconnect() {
    let cache: GenerationBoundConnectionCache<IdleValue> = GenerationBoundConnectionCache::default();
    let created = Arc::new(AtomicUsize::new(0));
    let generation = cache.generation("server");
    let connect = || {
        let created = created.clone();
        cache.get_or_connect(
            "server",
            move || IdleValue { id: created.fetch_add(1, Ordering::SeqCst) + 1, closed: AtomicBool::new(false) },
            ok_connect,
            |value: Arc<IdleValue>| {
                value.closed.store(true, Ordering::SeqCst);
                async {}.boxed()
            },
            Some(generation),
        )
    };
    let first = connect().await.unwrap();
    assert_eq!(cache.close_idle("server").await, true);
    assert_eq!(first.closed.load(Ordering::SeqCst), true);
    assert_eq!(cache.is_connected("server", &first), false);
    assert_eq!(cache.generation("server"), generation);

    let reconnected = connect().await.unwrap();
    assert_eq!(reconnected.id, 2);
    assert_eq!(cache.is_connected("server", &reconnected), true);
    assert_eq!(cache.close_idle("missing").await, false);
}

/// ts: forgetting a removed server prunes its bookkeeping without reviving stale generations
#[tokio::test]
async fn forgetting_a_removed_server_prunes_its_bookkeeping_without_reviving_stale_generations() {
    let cache: GenerationBoundConnectionCache<AtomicBool> = GenerationBoundConnectionCache::default();
    let attempts: GenerationBoundConnectionAttempts<AtomicBool> = GenerationBoundConnectionAttempts::new();
    let stale = cache.generation("removed");
    let stale_attempt = attempts.generation("removed");
    cache
        .get_or_connect(
            "removed",
            || AtomicBool::new(false),
            ok_connect,
            |value: Arc<AtomicBool>| {
                value.store(true, Ordering::SeqCst);
                async {}.boxed()
            },
            None,
        )
        .await
        .unwrap();
    cache.generation("kept");
    attempts.generation("kept");

    cache.forget("removed").await;
    attempts.forget("removed").await;
    assert_eq!(cache.tracked_id_count(), 1);
    assert_eq!(attempts.tracked_id_count(), 1);
    assert!(cache.ids().is_empty());

    // A caller admitted before removal must not connect the removed server.
    superseded(cache.get_or_connect("removed", || AtomicBool::new(false), ok_connect, noop_close, Some(stale)).await);
    superseded(
        attempts
            .run(
                "removed",
                stale_attempt,
                || AtomicBool::new(false),
                |_value, _current| async { Ok::<(), String>(()) }.boxed(),
                |_value, _current| async { Ok("used") }.boxed(),
                noop_close,
            )
            .await,
    );
}

/// A response stream that never carries a byte; it records being released (cancelled or dropped).
struct StalledStream {
    released: Arc<AtomicBool>,
}

impl FetchBody for StalledStream {
    fn next_chunk<'a>(&'a self) -> McpFuture<'a, Result<Option<Vec<u8>>, McpError>> {
        Box::pin(std::future::pending())
    }

    fn cancel(&self, _reason: McpError) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl Drop for StalledStream {
    fn drop(&mut self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

/// The initialize POST opens an event stream that never carries the response.
struct StalledFetch {
    streams: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
}

impl McpFetch for StalledFetch {
    fn fetch<'a>(&'a self, _request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        let released = Arc::new(AtomicBool::new(false));
        self.streams.lock().unwrap().push(released.clone());
        let mut headers = FetchHeaders::new();
        headers.set("content-type", "text/event-stream");
        Box::pin(async move {
            Ok(FetchResponse {
                status: 200,
                status_text: "OK".to_owned(),
                headers,
                body: Some(Arc::new(StalledStream { released })),
            })
        })
    }
}

/// ts: an initialize response stream that never answers times out the whole connect and drops the pending attempt
#[tokio::test]
async fn an_initialize_response_stream_that_never_answers_times_out_the_whole_connect_and_drops_the_pending_attempt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let cache: GenerationBoundConnectionCache<McpClient, McpError> =
            GenerationBoundConnectionCache::new(ConnectionCacheOptions {
                bounds: ConnectionBounds { connect_timeout_ms: Some(100), ..ConnectionBounds::default() },
                ..ConnectionCacheOptions::default()
            });
        let streams: Arc<Mutex<Vec<Arc<AtomicBool>>>> = Arc::new(Mutex::new(Vec::new()));
        let created = Arc::new(AtomicUsize::new(0));
        let acquire = || {
            let created = created.clone();
            let fetch: Arc<dyn McpFetch> = Arc::new(StalledFetch { streams: streams.clone() });
            cache.get_or_connect(
                "server",
                move || {
                    created.fetch_add(1, Ordering::SeqCst);
                    McpClient::new("stalled", "1")
                },
                move |client: Arc<McpClient>, is_current, on_closed| {
                    async move {
                        client.on_close(on_closed);
                        let mut options = McpFetchPolicyOptions::new("https://stalled.example/mcp", fetch);
                        options.is_current = Some(is_current);
                        // Name resolution is faked: no real network.
                        options.lookup = Some(Arc::new(|_: &str| {
                            Ok::<_, std::io::Error>(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
                        }));
                        let policy = McpFetchPolicy::new(options)?;
                        client.connect(McpHttpTransport::new("https://stalled.example/mcp", policy)).await
                    }
                    .boxed()
                },
                |client: Arc<McpClient>| {
                    async move {
                        client.close().await.ok();
                    }
                    .boxed()
                },
                None,
            )
        };
        let started = tokio::time::Instant::now();
        let error = acquire().await.unwrap_err();
        assert_eq!(error.class_name(), "TimeoutError", "{}", error.message());
        assert!(started.elapsed() < Duration::from_millis(2_000));
        assert!(cache.ids().is_empty(), "the timed-out attempt is not handed to later callers");
        assert_eq!(streams.lock().unwrap().len(), 1);
        assert_eq!(
            streams.lock().unwrap()[0].load(Ordering::SeqCst),
            true,
            "the stalled response stream was cancelled"
        );
        assert_eq!(acquire().await.unwrap_err().class_name(), "TimeoutError");
        assert_eq!(created.load(Ordering::SeqCst), 2, "a later caller starts a fresh attempt");
        cache.disconnect("server").await;
    })
    .await
    .expect("test timeout");
}

/// ts: disconnect waits for an in-flight attempt only up to its bound
#[tokio::test]
async fn disconnect_waits_for_an_in_flight_attempt_only_up_to_its_bound() {
    let bounds = ConnectionBounds { disconnect_wait_ms: 50, ..ConnectionBounds::default() };
    for kind in ["cache", "attempts"] {
        let closed: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        let close = {
            let closed = closed.clone();
            move |value: Arc<usize>| {
                closed.lock().unwrap().push(*value);
                async {}.boxed()
            }
        };
        let started = tokio::time::Instant::now();
        if kind == "cache" {
            let cache: GenerationBoundConnectionCache<usize> =
                GenerationBoundConnectionCache::new(ConnectionCacheOptions {
                    bounds,
                    ..ConnectionCacheOptions::default()
                });
            let pending = tokio::spawn({
                let cache = cache.clone();
                async move {
                    cache
                        .get_or_connect(
                            "server",
                            || 1,
                            |_value, _current, _closed| std::future::pending().boxed(),
                            close,
                            None,
                        )
                        .await
                }
            });
            until(|| !cache.ids().is_empty()).await;
            cache.disconnect("server").await;
            drop(pending);
        } else {
            let attempts: Arc<GenerationBoundConnectionAttempts<usize>> =
                Arc::new(GenerationBoundConnectionAttempts::with_bounds(bounds));
            let connecting = Arc::new(AtomicBool::new(false));
            let pending = tokio::spawn({
                let attempts = attempts.clone();
                let connecting = connecting.clone();
                async move {
                    attempts
                        .run(
                            "server",
                            attempts.generation("server"),
                            || 1,
                            move |_value, _current| {
                                connecting.store(true, Ordering::SeqCst);
                                std::future::pending::<Result<(), String>>().boxed()
                            },
                            |_value, _current| async { Ok(0) }.boxed(),
                            close,
                        )
                        .await
                }
            });
            until(|| connecting.load(Ordering::SeqCst)).await;
            attempts.disconnect("server").await;
            drop(pending);
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(40) && elapsed < Duration::from_millis(1_000),
            "{kind}: waited {elapsed:?}"
        );
        assert!(!closed.lock().unwrap().is_empty(), "{kind}: the attempt was closed");
    }
}

/// ts: after shutdown no connection or Settings attempt can start
#[tokio::test]
async fn after_shutdown_no_connection_or_settings_attempt_can_start() {
    let cache: GenerationBoundConnectionCache<usize> = GenerationBoundConnectionCache::default();
    let attempts: GenerationBoundConnectionAttempts<usize> = GenerationBoundConnectionAttempts::new();
    let release_connect = Gate::new();
    let racing = tokio::spawn({
        let cache = cache.clone();
        let release_connect = release_connect.clone();
        async move {
            cache
                .get_or_connect(
                    "server",
                    || 1,
                    move |_value, _current, _closed| {
                        async move {
                            release_connect.wait().await;
                            Ok(())
                        }
                        .boxed()
                    },
                    noop_close,
                    None,
                )
                .await
        }
    });
    until(|| !cache.ids().is_empty()).await;
    let generation = cache.generation("server");
    let shutting_down = tokio::spawn({
        let cache = cache.clone();
        async move { cache.shutdown().await }
    });
    until(|| cache.generation("server") != generation).await;
    release_connect.open();
    let (shut_down, (), raced) = tokio::join!(shutting_down, attempts.shutdown(), racing);
    shut_down.unwrap();
    superseded(raced.unwrap());
    let created = AtomicUsize::new(0);
    let refused = cache
        .get_or_connect("server", || created.fetch_add(1, Ordering::SeqCst) + 1, ok_connect, noop_close, None)
        .await
        .unwrap_err();
    assert!(refused.contains("shut down"), "{refused}");
    let refused = attempts
        .run(
            "server",
            attempts.generation("server"),
            || created.fetch_add(1, Ordering::SeqCst) + 1,
            |_value, _current| async { Ok::<(), String>(()) }.boxed(),
            |_value, _current| async { Ok(0) }.boxed(),
            noop_close,
        )
        .await
        .unwrap_err();
    assert!(refused.contains("shut down"), "{refused}");
    assert_eq!(created.load(Ordering::SeqCst), 0);
    assert!(cache.ids().is_empty());
}

/// ts: an existing-client probe never connects or revives an expired approval session
#[tokio::test]
async fn an_existing_client_probe_never_connects_or_revives_an_expired_approval_session() {
    let cache: GenerationBoundConnectionCache<usize> = GenerationBoundConnectionCache::default();
    let created = AtomicUsize::new(0);
    assert_eq!(cache.peek_connected("mail"), None);
    let approved = cache
        .get_or_connect("mail", || created.fetch_add(1, Ordering::SeqCst) + 1, ok_connect, noop_close, None)
        .await
        .unwrap();
    assert!(cache.peek_connected("mail").is_some_and(|peeked| Arc::ptr_eq(&peeked, &approved)));
    cache.close_idle("mail").await;
    assert_eq!(cache.peek_connected("mail"), None);
    assert_eq!(
        created.load(Ordering::SeqCst),
        1,
        "observing an absent session cannot start an approval-producing replacement"
    );
}
