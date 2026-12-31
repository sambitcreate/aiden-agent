//! port-of: main/services/mcp-status-events.test.ts

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_mcp::connection::{ConnectionCacheOptions, ConnectionLifecycleEvent, GenerationBoundConnectionCache};
use aiden_mcp::status_events::{
    McpLiveState, McpLiveStatus, McpLiveStatusRegistry, McpToolSummary, record_mcp_connection_lifecycle,
};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;

fn observed() -> (McpLiveStatusRegistry, Arc<Mutex<Vec<McpLiveStatus>>>, GenerationBoundConnectionCache<usize>) {
    let registry = McpLiveStatusRegistry::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    registry.subscribe(move |status| sink.lock().unwrap().push(status.clone()));
    let observed = registry.clone();
    let cache = GenerationBoundConnectionCache::new(ConnectionCacheOptions {
        on_lifecycle: Some(Arc::new(move |id: &str, event: ConnectionLifecycleEvent| {
            record_mcp_connection_lifecycle(&observed, id, &event);
        })),
        ..ConnectionCacheOptions::default()
    });
    (registry, events, cache)
}

fn noop_close(_value: Arc<usize>) -> BoxFuture<'static, ()> {
    async {}.boxed()
}

/// ts: a connection's lifecycle is pushed as connecting, connected, then closed on disconnect
#[tokio::test]
async fn a_connections_lifecycle_is_pushed_as_connecting_connected_then_closed_on_disconnect() {
    let (registry, events, cache) = observed();
    cache
        .get_or_connect("docs", || 1, |_value, _current, _closed| async { Ok(()) }.boxed(), noop_close, None)
        .await
        .unwrap();
    registry.inventory("docs", 4, true, None);
    cache.disconnect("docs").await;
    let seen: Vec<(Option<McpLiveState>, Option<usize>, bool)> =
        events.lock().unwrap().iter().map(|status| (status.state, status.tool_count, status.resources)).collect();
    assert_eq!(
        seen,
        vec![
            (Some(McpLiveState::Connecting), None, false),
            (Some(McpLiveState::Connected), None, false),
            (Some(McpLiveState::Connected), Some(4), true),
            (Some(McpLiveState::Closed), Some(4), true),
        ]
    );
}

/// ts: a failed connect reports its error; a transport loss after connecting reports closed
#[tokio::test]
async fn a_failed_connect_reports_its_error_a_transport_loss_after_connecting_reports_closed() {
    let (registry, _events, cache) = observed();
    let failed = cache
        .get_or_connect(
            "docs",
            || 1,
            |_value, _current, _closed| async { Err("401 Unauthorized".to_owned()) }.boxed(),
            noop_close,
            None,
        )
        .await;
    assert_eq!(failed.unwrap_err(), "401 Unauthorized");
    assert_eq!(
        registry.get("docs"),
        Some(McpLiveStatus {
            server_id: "docs".to_owned(),
            state: Some(McpLiveState::Failed),
            error: Some("401 Unauthorized".to_owned()),
            ..McpLiveStatus::default()
        })
    );

    let losses: Arc<Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = losses.clone();
    cache
        .get_or_connect(
            "docs",
            || 2,
            move |_value, _current, closed| {
                sink.lock().unwrap().push(closed);
                async { Ok(()) }.boxed()
            },
            noop_close,
            None,
        )
        .await
        .unwrap();
    assert_eq!(registry.get("docs").and_then(|status| status.state), Some(McpLiveState::Connected));
    let loss = losses.lock().unwrap()[0].clone();
    loss();
    assert_eq!(registry.get("docs").and_then(|status| status.state), Some(McpLiveState::Closed));
}

/// ts: a superseded attempt is closed, never reported as a failure
#[tokio::test]
async fn a_superseded_attempt_is_closed_never_reported_as_a_failure() {
    let (registry, _events, cache) = observed();
    let gate = Arc::new(tokio::sync::Notify::new());
    let connecting = {
        let gate = gate.clone();
        move |_value: Arc<usize>, _current: aiden_mcp::connection::Current, _closed: aiden_mcp::connection::OnClosed| {
            let gate = gate.clone();
            async move {
                gate.notified().await;
                Err("aborted".to_owned())
            }
            .boxed()
        }
    };
    let attempt = cache.get_or_connect("docs", || 1, connecting, noop_close, None);
    tokio::time::sleep(Duration::from_millis(10)).await;
    let disconnected = tokio::spawn({
        let cache = cache.clone();
        async move { cache.disconnect("docs").await }
    });
    gate.notify_one();
    assert!(attempt.await.is_err());
    disconnected.await.unwrap();
    assert_eq!(registry.get("docs").and_then(|status| status.state), Some(McpLiveState::Closed));
}

/// ts: a rejected refresh marks the server as needing sign-in until a sign-in succeeds
#[test]
fn a_rejected_refresh_marks_the_server_as_needing_sign_in_until_a_sign_in_succeeds() {
    let registry = McpLiveStatusRegistry::new();
    let events: Arc<Mutex<Vec<McpLiveStatus>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    registry.subscribe(move |status| sink.lock().unwrap().push(status.clone()));
    registry.inventory("linear", 2, false, None);
    registry.auth_failure("linear", aiden_mcp::status_events::McpAuthFailure::InvalidGrant);
    registry.auth_failure("linear", aiden_mcp::status_events::McpAuthFailure::InvalidGrant);
    assert!(registry.needs_sign_in("linear"));
    assert_eq!(registry.get("linear").map(|status| status.needs_sign_in), Some(true));
    // Later lifecycle events keep the flag until it is cleared.
    registry.connecting("linear");
    assert_eq!(registry.get("linear").map(|status| status.needs_sign_in), Some(true));
    registry.clear_auth_failure("linear");
    assert!(!registry.needs_sign_in("linear"));
    assert_eq!(registry.get("linear").map(|status| status.needs_sign_in), Some(false));
    let seen: Vec<bool> = events.lock().unwrap().iter().map(|event| event.needs_sign_in).collect();
    assert_eq!(seen, vec![false, true, true, false]);
}

/// ts: a background sign-in redirect flags only a server that had a stored sign-in
#[test]
fn a_background_sign_in_redirect_flags_only_a_server_that_had_a_stored_sign_in() {
    let registry = McpLiveStatusRegistry::new();
    let events: Arc<Mutex<Vec<McpLiveStatus>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    registry.subscribe(move |status| sink.lock().unwrap().push(status.clone()));
    // Prewarm of a server never signed in: no "expired or revoked" state.
    registry.background_sign_in_required("fresh", false);
    assert!(!registry.needs_sign_in("fresh"));
    assert_eq!(registry.get("fresh"), None);
    assert!(events.lock().unwrap().is_empty());
    // Stored tokens that no longer work: Settings must ask to sign in again.
    registry.background_sign_in_required("linear", true);
    assert!(registry.needs_sign_in("linear"));
    assert_eq!(registry.get("linear").map(|status| status.needs_sign_in), Some(true));
}

/// ts: identical updates are not re-sent, errors are capped, and removal is pushed once
#[test]
fn identical_updates_are_not_re_sent_errors_are_capped_and_removal_is_pushed_once() {
    let registry = McpLiveStatusRegistry::new();
    let events: Arc<Mutex<Vec<McpLiveStatus>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    registry.subscribe(move |status| sink.lock().unwrap().push(status.clone()));
    registry.failed("docs", &format!("boom {}", "x".repeat(1_000)));
    registry.failed("docs", &format!("boom {}", "x".repeat(1_000)));
    assert_eq!(events.lock().unwrap().len(), 1);
    assert!(events.lock().unwrap()[0].error.as_deref().unwrap().encode_utf16().count() <= 280);
    registry.forget("docs");
    registry.forget("docs");
    let last = events.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        last,
        McpLiveStatus {
            server_id: "docs".to_owned(),
            state: Some(McpLiveState::Closed),
            removed: true,
            ..McpLiveStatus::default()
        }
    );
    assert_eq!(events.lock().unwrap().len(), 2);
    assert!(registry.snapshot().is_empty());
}

/// ts: a same-count rediscovery with different tools is pushed with a new inventory revision
#[test]
fn a_same_count_rediscovery_with_different_tools_is_pushed_with_a_new_inventory_revision() {
    let registry = McpLiveStatusRegistry::new();
    let events: Arc<Mutex<Vec<McpLiveStatus>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    registry.subscribe(move |status| sink.lock().unwrap().push(status.clone()));
    registry.inventory(
        "docs",
        1,
        false,
        Some(&[McpToolSummary { name: "old_tool".to_owned(), title: None, read_only: None }]),
    );
    let first = events.lock().unwrap().last().unwrap().tools_revision.clone();
    registry.inventory(
        "docs",
        1,
        false,
        Some(&[McpToolSummary { name: "new_tool".to_owned(), title: None, read_only: None }]),
    );
    assert_eq!(events.lock().unwrap().len(), 2, "the replacement is pushed although the count is unchanged");
    let second = events.lock().unwrap().last().unwrap().tools_revision.clone();
    assert!(first.is_some() && second.is_some() && first != second);
    assert_eq!(
        registry.tools("docs"),
        Some(vec![McpToolSummary { name: "new_tool".to_owned(), title: None, read_only: None }])
    );

    // Reconnecting keeps the revision; an identical rediscovery is not re-sent.
    registry.connecting("docs");
    assert_eq!(events.lock().unwrap().last().unwrap().tools_revision, second);
    registry.inventory(
        "docs",
        1,
        false,
        Some(&[McpToolSummary { name: "new_tool".to_owned(), title: None, read_only: None }]),
    );
    let pushes = events.lock().unwrap().len();
    registry.inventory(
        "docs",
        1,
        false,
        Some(&[McpToolSummary { name: "new_tool".to_owned(), title: None, read_only: None }]),
    );
    assert_eq!(events.lock().unwrap().len(), pushes);
}

/// ts: the tool list keeps each server's read-only hint so Settings can group tools, and a changed hint is a new revision
/// rust-only
#[test]
fn read_only_tool_grouping_survives_inventory_and_changes_tools_revision() {
    let registry = McpLiveStatusRegistry::new();
    let events: Arc<Mutex<Vec<McpLiveStatus>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    registry.subscribe(move |status| sink.lock().unwrap().push(status.clone()));
    registry.inventory(
        "docs",
        1,
        false,
        Some(&[McpToolSummary { name: "search".to_owned(), title: Some("Search".to_owned()), read_only: Some(true) }]),
    );
    let rev_read = events.lock().unwrap().last().unwrap().tools_revision.clone();
    assert_eq!(
        registry.tools("docs"),
        Some(vec![McpToolSummary {
            name: "search".to_owned(),
            title: Some("Search".to_owned()),
            read_only: Some(true),
        }])
    );
    registry.inventory(
        "docs",
        1,
        false,
        Some(&[McpToolSummary { name: "search".to_owned(), title: Some("Search".to_owned()), read_only: Some(false) }]),
    );
    let rev_write = events.lock().unwrap().last().unwrap().tools_revision.clone();
    assert_ne!(rev_read, rev_write, "changing readOnly updates toolsRevision");
}

/// ts: hydrate populates last-known tool summaries without claiming connected state or overwriting live inventory
/// Main #1155: last-known tools never claim a connection or replace a live list.
#[test]
fn hydrated_tools_keep_the_state_and_never_replace_a_live_list() {
    let (registry, events, _cache) = observed();
    let tool = |name: &str, title: Option<&str>| McpToolSummary {
        name: name.to_owned(),
        title: title.map(str::to_owned),
        read_only: None,
    };
    registry.hydrate("docs", 2, true, &[tool("search", Some("Search")), tool("read", None)]);
    let docs = registry.get("docs").unwrap();
    assert_eq!((docs.state, docs.tool_count, docs.resources), (Some(McpLiveState::Closed), Some(2), true));
    assert_eq!(registry.tools("docs").unwrap(), vec![tool("search", Some("Search")), tool("read", None)]);
    registry.connecting("docs");
    let docs = registry.get("docs").unwrap();
    assert_eq!((docs.state, docs.tool_count), (Some(McpLiveState::Connecting), Some(2)));

    registry.failed("github", "unreachable");
    registry.hydrate("github", 1, false, &[tool("list_prs", None)]);
    let github = registry.get("github").unwrap();
    assert_eq!((github.state, github.tool_count), (Some(McpLiveState::Failed), Some(1)));
    assert_eq!(github.error.as_deref(), Some("unreachable"));

    registry.inventory("docs", 1, false, Some(&[tool("live", None)]));
    let pushed = events.lock().unwrap().len();
    registry.hydrate("docs", 5, true, &[tool("stale", None)]);
    assert_eq!(events.lock().unwrap().len(), pushed);
    assert_eq!(registry.tools("docs").unwrap(), vec![tool("live", None)]);
}
