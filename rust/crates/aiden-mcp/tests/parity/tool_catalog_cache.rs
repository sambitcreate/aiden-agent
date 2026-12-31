//! The persisted MCP tool catalog (main #1155, `mcp-tool-catalog-cache-core.ts`).
//!
//! port-of: main/services/mcp-tool-catalog-cache.test.ts

use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_mcp::inventory::MCP_TOOL_INVENTORY_MAX_TOOLS;
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::tool_catalog_cache::{
    MCP_TOOL_CATALOG_CACHE_FILENAME, MCP_TOOL_CATALOG_REFRESH_MS, MCP_TOOL_CATALOG_TTL_MS, McpRetainedCatalogs,
    McpToolCatalogCacheStore, McpToolCatalogEntry, McpToolCatalogErrorHandler, McpToolCatalogLimits,
    McpToolCatalogOperation, is_mcp_server_catalog_cacheable, mcp_tool_catalog_fingerprint,
    sanitize_mcp_tool_catalog_tools,
};
use pretty_assertions::assert_eq;

const NOW: i64 = 1_700_000_000_000;
const DAY: i64 = 24 * 60 * 60 * 1000;

fn json(text: &str) -> Value {
    aiden_json::parse(text).unwrap()
}

fn server(id: &str) -> McpServer {
    McpServer {
        id: id.to_owned(),
        name: "Docs".to_owned(),
        enabled: true,
        transport: McpTransport::Http,
        url: Some("https://docs.example.test/mcp".to_owned()),
        ..McpServer::default()
    }
}

fn tool(name: &str, description: &str) -> Value {
    json(&format!(
        r#"{{"name":"{name}","inputSchema":{{"type":"object","properties":{{"query":{{"type":"string"}}}},"required":["query"]}},"title":"Search Docs","description":"{description}","annotations":{{"readOnlyHint":true}}}}"#
    ))
}

fn entry(server: &McpServer, updated_at: i64, tools: Vec<Value>) -> McpToolCatalogEntry {
    McpToolCatalogEntry {
        fingerprint: mcp_tool_catalog_fingerprint(server, None).unwrap(),
        updated_at,
        tools,
        resources: false,
        instructions: None,
    }
}

struct Clocked {
    now: Arc<AtomicI64>,
    errors: Arc<Mutex<Vec<(McpToolCatalogOperation, Option<String>)>>>,
}

impl Clocked {
    fn new() -> Self {
        Self { now: Arc::new(AtomicI64::new(NOW)), errors: Arc::default() }
    }

    fn advance(&self, ms: i64) -> i64 {
        self.now.fetch_add(ms, Ordering::SeqCst) + ms
    }

    /// A fresh store over `dir`, as after a restart.
    fn open(&self, dir: &Path, limits: McpToolCatalogLimits) -> McpToolCatalogCacheStore {
        let now = Arc::clone(&self.now);
        let errors = Arc::clone(&self.errors);
        let on_error: McpToolCatalogErrorHandler = Arc::new(move |operation, server_id, _message| {
            errors.lock().unwrap().push((operation, server_id.map(str::to_owned)));
        });
        McpToolCatalogCacheStore::new(dir, Arc::new(move || now.load(Ordering::SeqCst)), limits, Some(on_error))
    }
}

fn set(store: &McpToolCatalogCacheStore, server: &McpServer, entry: &McpToolCatalogEntry) -> bool {
    store.set(&server.id, entry, store.ticket(&server.id))
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// ts: persists fingerprinted catalogs with 0o600 compact JSON and never writes raw secrets
#[test]
fn a_catalog_survives_a_restart_in_an_owner_only_file_without_raw_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clocked::new();
    let docs = McpServer {
        headers: BTreeMap::from([("Authorization".to_owned(), "Bearer super-secret-header".to_owned())]),
        env: BTreeMap::from([("API_KEY".to_owned(), "super-secret-env".to_owned())]),
        ..server("docs")
    };
    let kept = McpToolCatalogEntry {
        resources: true,
        instructions: Some("Prefer exact keyword searches.".to_owned()),
        ..entry(&docs, NOW, vec![tool("search_docs", "Search documentation pages")])
    };
    assert!(set(&clock.open(dir.path(), McpToolCatalogLimits::default()), &docs, &kept));

    let path = dir.path().join(MCP_TOOL_CATALOG_CACHE_FILENAME);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.trim_end().contains('\n'), "a single line");
    assert!(!raw.contains("super-secret"), "{raw}");

    let restarted = clock.open(dir.path(), McpToolCatalogLimits::default());
    assert_eq!(restarted.get(&docs, None).as_deref(), Some(&kept));
}

/// ts: fingerprint changes invalidate persisted entries on URL, command, args, headers, env, hiddenTools, and OAuth grant changes
#[test]
fn any_connection_hidden_tool_or_grant_change_misses_the_catalog() {
    let base = McpServer {
        headers: BTreeMap::from([("Authorization".to_owned(), "Bearer a".to_owned())]),
        hidden_tools: vec!["admin_delete".to_owned(), "admin_delete".to_owned(), "b".to_owned()],
        ..server("docs")
    };
    let fingerprint = |server: &McpServer| mcp_tool_catalog_fingerprint(server, None);
    let reordered = McpServer {
        hidden_tools: vec!["b".to_owned(), "admin_delete".to_owned()],
        name: "Renamed".to_owned(),
        ..base.clone()
    };
    assert_eq!(fingerprint(&reordered), fingerprint(&base), "order, repeats and display names do not matter");
    let local = McpServer {
        transport: McpTransport::Stdio,
        url: None,
        command: Some("node".to_owned()),
        args: vec!["server.js".to_owned()],
        env: BTreeMap::from([("SECRET".to_owned(), "one".to_owned())]),
        ..server("local")
    };
    for (from, to) in [
        (&base, McpServer { url: Some("https://other.example.test/mcp".to_owned()), ..base.clone() }),
        (
            &base,
            McpServer {
                headers: BTreeMap::from([("Authorization".to_owned(), "Bearer b".to_owned())]),
                ..base.clone()
            },
        ),
        (&base, McpServer { hidden_tools: Vec::new(), ..base.clone() }),
        (&local, McpServer { command: Some("python3".to_owned()), ..local.clone() }),
        (&local, McpServer { args: vec!["server.js".to_owned(), "--v2".to_owned()], ..local.clone() }),
        (&local, McpServer { env: BTreeMap::from([("SECRET".to_owned(), "two".to_owned())]), ..local.clone() }),
    ] {
        assert_ne!(fingerprint(&to), fingerprint(from));
    }

    let provider = McpServer { auth_provider: Some("google".to_owned()), ..server("docs") };
    assert!(!is_mcp_server_catalog_cacheable(&provider));
    assert_eq!(fingerprint(&provider), None);

    let oauth = McpServer { oauth: true, ..server("docs") };
    assert_eq!(fingerprint(&oauth), None, "signed out: nothing to match");
    let grant = |marker| mcp_tool_catalog_fingerprint(&oauth, Some(marker));
    assert!(grant("grant-1").is_some());
    assert_ne!(grant("grant-1"), grant("grant-2"));
}

/// ts: prunes persisted entries older than 30 days on startup load and after writes
#[test]
fn entries_older_than_thirty_days_are_pruned_at_startup_and_by_later_writes() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clocked::new();
    let (old, fresh) = (server("old"), server("fresh"));
    let store = clock.open(dir.path(), McpToolCatalogLimits::default());
    assert!(set(&store, &old, &entry(&old, NOW, vec![tool("stale", "Old")])));
    clock.advance(MCP_TOOL_CATALOG_TTL_MS);
    assert!(store.get(&old, None).is_some(), "still kept at exactly 30 days");

    let now = clock.advance(DAY);
    let startup = clock.open(dir.path(), McpToolCatalogLimits::default());
    assert!(startup.load_and_prune().entries.is_empty());
    assert!(!std::fs::read_to_string(dir.path().join(MCP_TOOL_CATALOG_CACHE_FILENAME)).unwrap().contains("stale"));

    set(&startup, &old, &entry(&old, now - MCP_TOOL_CATALOG_TTL_MS - 1, vec![tool("stale", "Old")]));
    assert!(set(&startup, &fresh, &entry(&fresh, now, vec![tool("fresh", "New")])));
    let reloaded = clock.open(dir.path(), McpToolCatalogLimits::default());
    assert_eq!(reloaded.get(&old, None), None);
    assert_eq!(reloaded.get(&fresh, None).unwrap().tools[0].get("name").unwrap().as_str(), Some("fresh"));
}

/// ts: corrupt or oversized cache files fall back silently without leaving rescue files on disk
#[test]
fn an_unreadable_file_reads_as_empty_and_is_replaced_without_a_rescue_copy() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clocked::new();
    let docs = server("docs");
    let path = dir.path().join(MCP_TOOL_CATALOG_CACHE_FILENAME);
    let limits = McpToolCatalogLimits { max_bytes: 1024, ..McpToolCatalogLimits::default() };
    for contents in ["{not json".to_owned(), r#"{"schemaVersion":2,"entries":{}}"#.to_owned(), "x".repeat(4096)] {
        std::fs::write(&path, contents).unwrap();
        let store = clock.open(dir.path(), limits);
        assert!(store.load_and_prune().entries.is_empty());
        assert_eq!(store.get(&docs, None), None);
        assert!(set(&store, &docs, &entry(&docs, NOW, vec![tool("search", "Search")])));
        assert_eq!(files(dir.path()), vec![MCP_TOOL_CATALOG_CACHE_FILENAME.to_owned()]);
    }
}

/// ts: sanitizes tools fail-closed: rejects invalid inputSchema, duplicates, oversized fields, and > MCP_TOOL_INVENTORY_MAX_TOOLS without presenting a dropped subset
#[test]
fn a_listing_with_any_unusable_tool_is_refused_whole() {
    let names = |tools: &[Value]| {
        sanitize_mcp_tool_catalog_tools(tools).map(|tools| {
            tools.iter().map(|tool| tool.get("name").unwrap().as_str().unwrap().to_owned()).collect::<Vec<_>>()
        })
    };
    let good = tool("good", "Fine");
    assert_eq!(names(&[good.clone(), tool("second", "Fine")]), Some(vec!["good".to_owned(), "second".to_owned()]));
    let cases = [
        ("a schema whose root is not an object", json(r#"{"name":"bad","inputSchema":{"type":"string"}}"#)),
        ("a repeated name", good.clone()),
        ("an oversized description", tool("huge", &"x".repeat(20_000))),
        ("a title that is not text", json(r#"{"name":"t","title":4,"inputSchema":{"type":"object"}}"#)),
        (
            "an output schema that is not an object",
            json(r#"{"name":"o","outputSchema":[],"inputSchema":{"type":"object"}}"#),
        ),
        (
            "an oversized schema",
            json(&format!(r#"{{"name":"s","inputSchema":{{"type":"object","title":"{}"}}}}"#, "x".repeat(300 * 1024))),
        ),
    ];
    for (why, bad) in cases {
        assert_eq!(names(&[good.clone(), bad]), None, "{why}");
    }
    let many: Vec<Value> = (0..=MCP_TOOL_INVENTORY_MAX_TOOLS).map(|n| tool(&format!("tool_{n}"), "Many")).collect();
    assert_eq!(names(&many), None);
    assert_eq!(names(&many[1..]).map(|names| names.len()), Some(MCP_TOOL_INVENTORY_MAX_TOOLS));
}

/// ts: evicts oldest entries to stay under maxBytes instead of freezing, and surfaces errors via onError
#[test]
fn a_full_file_drops_its_oldest_entries_and_refuses_one_that_never_fits() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clocked::new();
    // Room for two entries of about 600 bytes, not three.
    let limits = McpToolCatalogLimits { max_bytes: 1_500, ..McpToolCatalogLimits::default() };
    let store = clock.open(dir.path(), limits);
    let (a, b, c, huge) = (server("a"), server("b"), server("c"), server("huge"));
    for (at, server) in [&a, &b, &c].into_iter().enumerate() {
        let kept = entry(server, NOW + at as i64 * 1_000, vec![tool("padded", &"d".repeat(300))]);
        assert!(set(&store, server, &kept), "{}", server.id);
    }
    assert!(clock.errors.lock().unwrap().is_empty());
    let reloaded = clock.open(dir.path(), limits);
    assert_eq!(reloaded.get(&a, None), None, "the oldest made room");
    assert!(reloaded.get(&b, None).is_some() && reloaded.get(&c, None).is_some());
    assert!(std::fs::metadata(dir.path().join(MCP_TOOL_CATALOG_CACHE_FILENAME)).unwrap().len() <= 1_500);

    assert!(!set(&store, &huge, &entry(&huge, NOW, vec![tool("huge", &"z".repeat(2_000))])));
    assert_eq!(*clock.errors.lock().unwrap(), vec![(McpToolCatalogOperation::Set, Some("huge".to_owned()))]);
    assert!(store.get(&c, None).is_some(), "a refused write leaves the others");
}

/// ts: skips redundant disk rewrites when catalog content is unchanged within refreshIntervalMs
#[test]
fn an_unchanged_catalog_is_rewritten_at_most_once_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clocked::new();
    let docs = server("docs");
    let store = clock.open(dir.path(), McpToolCatalogLimits::default());
    let path = dir.path().join(MCP_TOOL_CATALOG_CACHE_FILENAME);
    let write_at = |now: i64, description: &str| {
        assert!(set(&store, &docs, &entry(&docs, now, vec![tool("search", description)])));
        std::fs::metadata(&path).unwrap().ino()
    };
    let first = write_at(NOW, "Search");
    assert_eq!(write_at(clock.advance(5 * 60 * 1000), "Search"), first, "no rewrite");
    let changed = write_at(clock.advance(1), "Search better");
    assert_ne!(changed, first, "new content is written at once");
    let refreshed_at = clock.advance(MCP_TOOL_CATALOG_REFRESH_MS + 1);
    assert_ne!(write_at(refreshed_at, "Search better"), changed);
    assert_eq!(store.get(&docs, None).unwrap().updated_at, refreshed_at);
}

/// ts: evict removes persisted entries and prevents stale in-flight writes from resurrecting them
#[test]
fn an_eviction_deletes_the_entry_and_refuses_writes_admitted_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Clocked::new();
    let (docs, other) = (server("docs"), server("other"));
    let store = clock.open(dir.path(), McpToolCatalogLimits::default());
    let kept = entry(&docs, NOW, vec![tool("search", "Search")]);
    assert!(set(&store, &docs, &kept));
    assert!(set(&store, &other, &entry(&other, NOW, vec![tool("search", "Search")])));

    let before = store.ticket(&docs.id);
    store.evict(&docs.id);
    assert!(!store.set(&docs.id, &kept, before), "a write in flight cannot bring it back");
    let restarted = clock.open(dir.path(), McpToolCatalogLimits::default());
    assert_eq!(restarted.get(&docs, None), None);
    assert!(restarted.get(&other, None).is_some(), "other servers keep theirs");

    let before = store.ticket(&other.id);
    store.evict_all();
    assert!(!store.set(&other.id, &kept, before));
    assert!(clock.open(dir.path(), McpToolCatalogLimits::default()).load_and_prune().entries.is_empty());
    assert!(clock.errors.lock().unwrap().is_empty(), "a refused stale write is not an error");
}

/// ts: retained catalog survives unexpected close, idle expiry, and 45s McpRecentFailures window until fingerprint change, TTL expiry, or explicit eviction
#[test]
fn a_retained_catalog_ends_with_its_configuration_its_age_or_an_eviction() {
    let docs = server("docs");
    let moved = McpServer { url: Some("https://changed.example.test/mcp".to_owned()), ..docs.clone() };
    let kept = Arc::new(entry(&docs, NOW, vec![tool("search", "Search")]));
    let mut retained = McpRetainedCatalogs::default();
    retained.set(&docs.id, Arc::clone(&kept));
    assert!(Arc::ptr_eq(&retained.get(&docs, None, NOW).unwrap(), &kept), "the same catalog every time");
    assert_eq!(retained.get(&moved, None, NOW), None);
    assert_eq!(retained.get(&docs, None, NOW), None, "the mismatch dropped it");
    retained.set(&docs.id, Arc::clone(&kept));
    assert_eq!(retained.get(&docs, None, NOW + MCP_TOOL_CATALOG_TTL_MS + 1), None);
    retained.set(&docs.id, kept);
    retained.evict(&docs.id);
    assert_eq!(retained.peek(&docs.id, NOW), None);
}

/// ts: lazy reconnect executes unchanged cached tool and fails closed on live schema or annotation drift
/// Main #1155: a call from a kept listing fails closed once `_meta` visibility or an MCP App resource
/// drifts.
#[tokio::test]
async fn a_live_call_fails_closed_when_tool_meta_drifts() {
    use aiden_mcp::inventory::{McpToolCallParams, call_mcp_tool_on_live_client, create_mcp_tool_call_guard};
    use aiden_mcp::testing::{ServerReply, connected_fixture, tools_capability};

    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let (client, _server) = connected_fixture(tools_capability(), move |method, _| {
        if method == "tools/call" {
            seen.fetch_add(1, Ordering::SeqCst);
        }
        Box::pin(async { Some(ServerReply::Result(aiden_json::json!({ "content": [] }))) })
    })
    .await;
    let guard = |meta: Value| {
        let tool = aiden_json::json!({ "name": "open", "inputSchema": { "type": "object" }, "_meta": { "ui": meta } });
        create_mcp_tool_call_guard(&[tool], None).unwrap()
    };
    let shown = aiden_json::json!({ "resourceUri": "ui://open/1", "visibility": ["model"] });
    let kept = guard(shown.clone());
    let run = |live| {
        call_mcp_tool_on_live_client(
            &kept,
            async move { Ok(live) },
            McpToolCallParams { name: "open".to_owned(), arguments: None },
            client.as_ref(),
            Default::default(),
        )
    };
    for drifted in [
        aiden_json::json!({ "resourceUri": "ui://open/1", "visibility": ["app"] }),
        aiden_json::json!({ "resourceUri": "ui://open/2", "visibility": ["model"] }),
    ] {
        let error = run(guard(drifted)).await.unwrap_err();
        assert!(error.message().contains("changed"), "{}", error.message());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    run(guard(shown)).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// A kept tool's first call and the background refresh list the same new connection at once: equal
/// listings that finish together leave both guards usable.
#[test]
fn equal_listings_that_finish_together_keep_both_guards_current() {
    use aiden_mcp::inventory::read_guarded_mcp_inventory;
    const FIRST_CLIENT: usize = 7_000_001;
    for round in 0..500 {
        let together = std::sync::Barrier::new(2);
        let read = || {
            let listing = async {
                together.wait();
                Ok(vec![tool("search", "Search")])
            };
            let read = read_guarded_mcp_inventory(FIRST_CLIENT + round, listing, Arc::new(|| Ok(())));
            futures_util::FutureExt::now_or_never(read).expect("nothing to wait for").unwrap()
        };
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(read);
            (read(), left.join().unwrap())
        });
        left.guard.assert_callable("search").unwrap();
        right.guard.assert_callable("search").unwrap();
    }
}
