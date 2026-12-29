//! Kept tool catalogs (main #1155, `mcp-manager-catalog.test.ts`): a turn is offered a server's last
//! complete listing at once, the first call connects, and the live listing decides whether the call
//! may run.

use std::collections::BTreeMap;
use std::path::Path;

use aiden_agent_core::{AgentTool, CancelSignal, ToolUpdates};
use aiden_mcp::resources::mcp_resource_tool_name;
use aiden_mcp::tool_catalog_cache::MCP_TOOL_CATALOG_CACHE_FILENAME;
use aiden_mcp_oauth::app::McpOAuthServices;
use aiden_mcp_oauth::session::{McpOAuthSession, OAuthTokens};
use aiden_mcp_oauth::store::{McpOAuthSessionStore, McpOAuthStoreError};

use super::*;

/// The service's current behavior and what reached it.
pub(super) struct Service {
    tools: Mutex<String>,
    announces: bool,
    refuse: Mutex<Option<&'static str>>,
    seen: Mutex<Vec<String>>,
}

impl Service {
    pub(super) fn new(tools: &str) -> Arc<Self> {
        Self::announcing(tools, false)
    }

    pub(super) fn announcing(tools: &str, announces: bool) -> Arc<Self> {
        Arc::new(Self {
            tools: Mutex::new(tools.to_owned()),
            announces,
            refuse: Mutex::new(None),
            seen: Mutex::default(),
        })
    }

    pub(super) fn offer(&self, tools: &str) {
        *self.tools.lock().unwrap() = tools.to_owned();
    }

    /// Fail every later request for `method`, or none.
    pub(super) fn refuse(&self, method: Option<&'static str>) {
        *self.refuse.lock().unwrap() = method;
    }

    pub(super) fn count(&self, method: &str) -> usize {
        self.seen.lock().unwrap().iter().filter(|seen| *seen == method).count()
    }
}

impl McpFetch for Service {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        Box::pin(async move {
            match request.method.as_str() {
                "POST" => {}
                "DELETE" => return Ok(FakeService::empty(200)),
                _ => return Ok(FakeService::empty(405)),
            }
            let body = request.body.as_deref().map(String::from_utf8_lossy).unwrap_or_default();
            let message = aiden_json::parse(&body).unwrap_or(Value::Null);
            let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
            let Some(id) = message.get("id").cloned() else { return Ok(FakeService::empty(202)) };
            self.seen.lock().unwrap().push(method.clone());
            if *self.refuse.lock().unwrap() == Some(method.as_str()) {
                return Err(McpError::io("server unreachable"));
            }
            let result = match method.as_str() {
                "initialize" => format!(
                    r#"{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{"listChanged":{}}},"resources":{{}}}},"serverInfo":{{"name":"remote","version":"1"}},"instructions":"Prefer exact matches."}}"#,
                    self.announces
                ),
                "tools/list" => format!(r#"{{"tools":[{}]}}"#, self.tools.lock().unwrap()),
                "tools/call" => r#"{"content":[{"type":"text","text":"found it"}]}"#.to_owned(),
                _ => "{}".to_owned(),
            };
            Ok(FakeService::reply(id, aiden_json::parse(&result).unwrap()))
        })
    }
}

pub(super) fn tool(name: &str, extra: &str) -> String {
    format!(
        r#"{{"name":"{name}","description":"Look it up.","inputSchema":{{"type":"object","properties":{{}}}}{extra}}}"#
    )
}

/// One app session over the profile in `dir`; dropping it is the final shutdown.
pub(super) fn session(service: &Arc<Service>, servers: Vec<McpServer>, dir: &Path) -> Arc<McpManager> {
    let manager = Arc::new(McpManager::new(
        Arc::new(move || servers.clone()),
        dir.join("mcp-stdio-approvals.json"),
        EnvSnapshot::default(),
        Arc::new(aiden_core::SystemClock::default()),
    ));
    manager.install_http_fetch(service.clone());
    manager.install_tool_catalog_cache(dir);
    manager
}

/// Waits up to 10 s for work the manager finishes on its own threads, such as writing the catalog
/// after the turn has its tools.
pub(super) fn wait_for(what: &str, done: impl Fn() -> bool) {
    let (_open, never) = std::sync::mpsc::channel::<()>();
    for _ in 0..1000 {
        if done() {
            return;
        }
        never.recv_timeout(Duration::from_millis(10)).ok();
    }
    panic!("timed out waiting for {what}");
}

pub(super) fn on_disk(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(MCP_TOOL_CATALOG_CACHE_FILENAME)).unwrap_or_default()
}

pub(super) fn turn(manager: &McpManager) -> Vec<Arc<dyn AgentTool>> {
    manager.turn_tools(None, None, false).tools
}

pub(super) fn call(tool: &Arc<dyn AgentTool>) -> Result<String, String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime
        .block_on(tool.execute("call", Object::new(), CancelSignal::new(), ToolUpdates::default()))
        .map(|result| format!("{:?}", result.content))
        .map_err(|error| error.0)
}

/// A session that listed `tools` live and quit.
pub(super) fn listed_before(service: &Arc<Service>, servers: Vec<McpServer>, dir: &Path) {
    let before = session(service, servers, dir);
    assert!(!turn(&before).is_empty());
    wait_for("the catalog", || on_disk(dir).contains("\"entries\":{\""));
}

pub(super) fn state(manager: &McpManager) -> Option<McpLiveState> {
    manager.status_registry().get(SERVER_ID).and_then(|status| status.state)
}

#[test]
fn a_restart_shows_and_offers_the_last_listing_without_a_connection_and_the_first_call_connects() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    listed_before(&service, vec![server()], dir.path());
    assert!(on_disk(dir.path()).contains("Prefer exact matches."));

    // Unreachable until the call: whatever this session shows came from the file.
    service.refuse(Some("initialize"));
    let connects = service.count("initialize");
    let after = session(&service, vec![server()], dir.path());
    after.hydrate_tool_catalogs();
    assert_eq!(service.count("initialize"), connects, "showing last-known tools contacts nothing");
    let status = after.status_registry().get(SERVER_ID).unwrap();
    assert_eq!((status.state, status.tool_count, status.resources), (Some(McpLiveState::Closed), Some(1), true));
    assert_eq!(after.tool_list(SERVER_ID).unwrap()[0].name, "lookup");

    let offered = after.turn_tools(None, None, false);
    let resources = mcp_resource_tool_name(&server());
    assert_eq!(names(&offered.tools), ["remote__lookup", resources.as_str()]);
    let discovery = offered.metadata[0].discovery.as_ref().unwrap();
    assert_eq!(discovery.instructions.as_deref(), Some("Prefer exact matches."));
    wait_for("the background attempt", || service.count("initialize") > connects);
    assert_ne!(state(&after), Some(McpLiveState::Connected), "last-known tools never claim a connection");

    wait_for("the recorded failure", || state(&after) == Some(McpLiveState::Failed));

    // Once the server is back, the first call to a kept tool connects in this same session: the
    // failed background attempt holds back only other background attempts.
    service.refuse(None);
    let connects = service.count("initialize");
    assert!(call(&offered.tools[0]).unwrap().contains("found it"));
    assert_eq!(service.count("initialize"), connects + 1);
    assert_eq!(service.count("tools/call"), 1);
    assert_eq!(state(&after), Some(McpLiveState::Connected));
}

/// A Bot's catalog reads the kept listing too, with a connector app's own tools, and never waits for a
/// connector that is not up yet.
/// rust-only: main waits for a connection here (mcp.ts:382), without a window behind it
#[test]
fn a_bots_catalog_reads_the_kept_listing_before_the_connector_is_up() {
    let dir = tempfile::tempdir().unwrap();
    let app_only = tool("refresh", r#","annotations":{"readOnlyHint":true},"_meta":{"ui":{"visibility":["app"]}}"#);
    let service = Service::new(&format!("{},{app_only}", tool("lookup", "")));
    let before = session(&service, vec![server()], dir.path());
    let live = before.inspect_tools_for_bot_catalog(SERVER_ID, &|| false).unwrap();
    assert_eq!(live.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["lookup", "refresh"]);
    wait_for("the catalog", || on_disk(dir.path()).contains("refresh"));
    drop(before);

    service.refuse(Some("initialize"));
    let connects = service.count("initialize");
    let after = session(&service, vec![server()], dir.path());
    assert_eq!(
        after.inspect_tools_for_bot_catalog(SERVER_ID, &|| false).unwrap(),
        live,
        "the same entries, not connected"
    );
    wait_for("the background attempt", || service.count("initialize") > connects);
    wait_for("the recorded failure", || state(&after) == Some(McpLiveState::Failed));

    // Nothing kept and nothing up: an error, and the server is left alone for a while.
    let empty = tempfile::tempdir().unwrap();
    let unlisted = session(&service, vec![server()], empty.path());
    assert!(unlisted.inspect_tools_for_bot_catalog(SERVER_ID, &|| false).is_err());
    let connects = service.count("initialize");
    assert!(unlisted.inspect_tools_for_bot_catalog(SERVER_ID, &|| false).is_err());
    assert_eq!(service.count("initialize"), connects, "a failure moments ago is not repeated");
}

/// `closed` in `mcp.ts`: a shut-down manager offers and shows nothing it kept, and contacts nothing.
/// The file is for the next launch.
#[test]
fn a_shut_down_manager_offers_and_shows_no_kept_tools() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    listed_before(&service, vec![server()], dir.path());
    let requests = || service.seen.lock().unwrap().len();
    let before = requests();

    let unused = session(&service, vec![server()], dir.path());
    unused.shutdown();
    unused.hydrate_tool_catalogs();
    assert!(unused.live_statuses().is_empty(), "nothing is shown from the file");
    assert!(turn(&unused).is_empty(), "nothing is offered from the file");

    // Offered once from the kept listing, then refused: the copy in memory is gone too.
    service.refuse(Some("initialize"));
    let used = session(&service, vec![server()], dir.path());
    let offered = turn(&used);
    assert_eq!(names(&offered)[0], "remote__lookup");
    wait_for("the background attempt", || requests() > before);
    used.shutdown();
    service.refuse(None);
    let before = requests();
    assert!(turn(&used).is_empty());
    assert!(used.peek_built_tools(&[SERVER_ID.to_owned()]).is_empty());
    assert!(call(&offered[0]).is_err(), "a tool offered before the quit no longer runs");
    // A refresh would have connected by now.
    std::sync::mpsc::channel::<()>().1.recv_timeout(Duration::from_millis(200)).ok();
    assert_eq!(requests(), before);
    assert!(on_disk(dir.path()).contains("lookup"), "the next launch still has it");
}

/// `mcpLiveStatus.hydrate` in `agentContextFor`: a turn served from the file shows the same tools.
#[test]
fn a_turn_offered_kept_tools_shows_them_without_a_connection() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    listed_before(&service, vec![server()], dir.path());
    service.refuse(Some("initialize"));
    let after = session(&service, vec![server()], dir.path());
    assert!(!turn(&after).is_empty());
    assert_eq!(after.tool_list(SERVER_ID).unwrap()[0].name, "lookup");
    assert_eq!(after.status_registry().get(SERVER_ID).unwrap().tool_count, Some(1));
}

#[test]
fn a_kept_tool_never_runs_once_the_live_listing_changed_it_or_dropped_it() {
    for (live, refusal) in [
        (tool("lookup", r#","annotations":{"destructiveHint":true}"#), "changed. Refresh the connection"),
        (tool("lookup", r#","outputSchema":{"type":"object"}"#), "changed. Refresh the connection"),
        (tool("lookup", r#","_meta":{"ui":{"visibility":["app"]}}"#), "changed. Refresh the connection"),
        (tool("renamed", ""), "no longer offered"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let service = Service::new(&tool("lookup", ""));
        listed_before(&service, vec![server()], dir.path());
        service.offer(&live);
        let after = session(&service, vec![server()], dir.path());
        let offered = turn(&after);
        assert_eq!(offered[0].name(), "remote__lookup");
        let error = call(&offered[0]).unwrap_err();
        assert!(error.contains(refusal), "{live}: {error}");
        assert_eq!(service.count("tools/call"), 0, "{live}: refused before dispatch");
    }
}

#[test]
fn the_listing_refreshes_in_the_background_so_the_next_turn_is_live() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    listed_before(&service, vec![server()], dir.path());
    service.offer(&tool("search", ""));
    let after = session(&service, vec![server()], dir.path());
    assert_eq!(turn(&after)[0].name(), "remote__lookup");
    wait_for("the refreshed catalog", || on_disk(dir.path()).contains("\"search\""));
    assert_eq!(turn(&after)[0].name(), "remote__search");
}

/// `prewarmMcpServers()` (main/services/mcp.ts:1859): the launch connection needs no turn, and
/// leaves disabled and provider-key servers alone.
#[test]
fn prewarming_connects_enabled_servers_before_any_turn() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    let idle = session(
        &service,
        vec![
            McpServer { enabled: false, ..server() },
            McpServer { id: "keyed".to_owned(), auth_provider: Some("openai".to_owned()), ..server() },
        ],
        dir.path(),
    );
    idle.prewarm(None);
    let manager = session(&service, vec![server()], dir.path());
    manager.prewarm(None);
    wait_for("the launch connection", || manager.has_existing_connector(SERVER_ID));
    wait_for("the kept listing", || on_disk(dir.path()).contains("\"lookup\""));
    assert_eq!(service.count("initialize"), 1, "only the enabled server was contacted");
    // `prewarmMcpServers` runs the whole discovery, so the context meter counts the tools too.
    let built = || manager.peek_built_context_tools(&[SERVER_ID.to_owned()]);
    wait_for("the built tools", || !built().is_empty());
    assert_eq!(built().iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["remote__lookup"]);

    manager.shutdown();
    manager.prewarm(None);
    assert!(!manager.has_existing_connector(SERVER_ID));
    assert_eq!(service.count("initialize"), 1, "nothing connects after shutdown");
}

#[test]
fn a_failed_live_listing_falls_back_to_the_kept_one() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    // Without `listChanged` a listing is reused for 30 s only; a status probe does not refresh it.
    let clocked = Arc::new(aiden_core::FakeClock::new(1_700_000_000_000));
    let servers = vec![server()];
    let manager = McpManager::new(
        Arc::new(move || servers.clone()),
        dir.path().join("mcp-stdio-approvals.json"),
        EnvSnapshot::default(),
        clocked.clone(),
    );
    manager.install_http_fetch(service.clone());
    manager.install_tool_catalog_cache(dir.path());
    assert_eq!(turn(&manager)[0].name(), "remote__lookup");
    clocked.advance(31_000);
    service.refuse(Some("tools/list"));
    let lists = service.count("tools/list");
    assert_eq!(turn(&manager)[0].name(), "remote__lookup", "still offered after a failed listing");
    assert!(service.count("tools/list") > lists, "the live listing was tried first");
}

#[test]
fn an_unchanged_listing_never_rewrites_the_file() {
    use std::os::unix::fs::MetadataExt as _;
    let dir = tempfile::tempdir().unwrap();
    let service = Service::announcing(&tool("lookup", ""), true);
    let manager = session(&service, vec![server()], dir.path());
    let first = turn(&manager);
    wait_for("the catalog", || on_disk(dir.path()).contains("lookup"));
    let inode = || std::fs::metadata(dir.path().join(MCP_TOOL_CATALOG_CACHE_FILENAME)).unwrap().ino();
    let written = inode();
    for _ in 0..3 {
        call(&first[0]).unwrap();
        turn(&manager);
    }
    drop(manager);
    assert_eq!(inode(), written);
}

#[test]
fn a_configuration_change_a_disconnect_and_a_reset_each_drop_the_catalog() {
    type End = fn(&McpManager);
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    let ends: [(&str, End); 4] = [
        ("disconnect", |manager| manager.disconnect(SERVER_ID)),
        ("removal", |manager| manager.forget(SERVER_ID)),
        ("Reset connections", McpManager::reconnect_all),
        ("a credential change", |manager| {
            manager.publish_credential_change(SERVER_ID, || Ok(())).unwrap();
        }),
    ];
    for (what, end) in ends {
        listed_before(&service, vec![server()], dir.path());
        // A restart that never connected still drops the file's entry.
        end(&session(&service, vec![server()], dir.path()));
        assert!(!on_disk(dir.path()).contains("lookup"), "{what}: {}", on_disk(dir.path()));
        let after = session(&service, vec![server()], dir.path());
        after.hydrate_tool_catalogs();
        assert!(after.live_statuses().is_empty(), "{what}");
    }
    listed_before(&service, vec![server()], dir.path());
    let moved = McpServer { url: Some("http://127.0.0.1:10/mcp".to_owned()), ..server() };
    let after = session(&service, vec![moved], dir.path());
    after.hydrate_tool_catalogs();
    assert!(after.live_statuses().is_empty(), "a listing from another endpoint is never shown");
}

#[test]
fn a_local_commands_catalog_is_served_only_while_its_launch_is_approved() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("server.sh");
    let marker = dir.path().join("launched");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho x >> '{}'\nwhile read -r line; do\n  id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n  case \"$line\" in\n    *'\"initialize\"'*) printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"local\",\"version\":\"1\"}}}}}}\\n' \"$id\";;\n    *'\"tools/list\"'*) printf '{{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{{\"tools\":[{}]}}}}\\n' \"$id\";;\n  esac\ndone\n",
            marker.display(),
            tool("local_tool", "")
        ),
    )
    .unwrap();
    let local = McpServer {
        transport: McpTransport::Stdio,
        url: None,
        command: Some("/bin/sh".to_owned()),
        args: vec![script.display().to_string()],
        ..server()
    };
    let launches = || std::fs::read_to_string(&marker).unwrap_or_default().lines().count();
    let service = Service::new("");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

    let before = session(&service, vec![local.clone()], dir.path());
    runtime.block_on(before.approvals().approve(&local)).unwrap();
    assert_eq!(names(&turn(&before)), ["remote__local_tool"]);
    wait_for("the catalog", || on_disk(dir.path()).contains("local_tool"));
    drop(before);
    assert_eq!(launches(), 1);

    let approved = session(&service, vec![local.clone()], dir.path());
    approved.hydrate_tool_catalogs();
    assert_eq!(approved.tool_list(SERVER_ID).unwrap()[0].name, "local_tool");
    assert_eq!(launches(), 1, "showing the listing never launches the command");
    let built = || approved.peek_built_tools(&[SERVER_ID.to_owned()]).len();
    assert!(!turn(&approved).is_empty());
    assert_eq!(built(), 1);
    wait_for("the background connection", || state(&approved) == Some(McpLiveState::Connected));
    runtime.block_on(approved.approvals().forget(SERVER_ID)).unwrap();
    approved.hydrate_tool_catalogs();
    assert_eq!(built(), 0, "tools built under a revoked approval are dropped");
    let launched = launches();
    drop(approved);

    let revoked = session(&service, vec![local.clone()], dir.path());
    runtime.block_on(revoked.approvals().forget(SERVER_ID)).unwrap();
    revoked.hydrate_tool_catalogs();
    assert!(revoked.live_statuses().is_empty());
    assert!(turn(&revoked).is_empty(), "nothing is offered from the kept listing");
    assert_eq!(launches(), launched);
}

#[test]
fn a_listing_over_a_bound_is_offered_live_and_leaves_no_partial_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    listed_before(&service, vec![server()], dir.path());
    let huge = format!(r#"{{"name":"huge","description":"{}","inputSchema":{{"type":"object"}}}}"#, "x".repeat(20_000));
    service.offer(&format!("{},{huge}", tool("lookup", "")));
    let after = session(&service, vec![server()], dir.path());
    assert_eq!(turn(&after)[0].name(), "remote__lookup", "the last complete listing");
    wait_for("the eviction", || !on_disk(dir.path()).contains("lookup"));
    let resources = mcp_resource_tool_name(&server());
    assert_eq!(names(&turn(&after)), ["remote__lookup", "remote__huge", resources.as_str()]);
}

#[derive(Default)]
struct Sessions(Mutex<BTreeMap<String, McpOAuthSession>>);

impl McpOAuthSessionStore for Sessions {
    fn get(&self, id: &str, _: &dyn Fn() -> bool) -> Result<McpOAuthSession, McpOAuthStoreError> {
        Ok(self.0.lock().unwrap().get(id).cloned().unwrap_or_default())
    }

    fn set(&self, id: &str, session: &McpOAuthSession, _: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.0.lock().unwrap().insert(id.to_owned(), session.clone());
        Ok(())
    }

    fn clear(&self, id: &str, _: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}

#[test]
fn an_oauth_connectors_catalog_belongs_to_the_grant_that_listed_it() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    let signed_in = McpServer { oauth: true, ..server() };
    let binding = aiden_mcp_oauth::identity::mcp_oauth_binding_for_server(&signed_in).unwrap();
    let grant = |id: &str, access: &str| McpOAuthSession {
        grant_id: Some(id.to_owned()),
        tokens: Some(OAuthTokens::bearer(access)),
        ..McpOAuthSession::bound(binding.clone())
    };
    let sessions = Arc::new(Sessions::default());
    let open = || {
        let manager = session(&service, vec![signed_in.clone()], dir.path());
        let options = manager.oauth_options(sessions.clone(), Arc::new(|_| Ok(())), "test".to_owned());
        manager.install_oauth_services(McpOAuthServices::new(options));
        manager.install_http_fetch(service.clone());
        manager
    };
    let shown = || {
        let manager = open();
        manager.hydrate_tool_catalogs();
        manager.tool_list(SERVER_ID).is_some()
    };
    let set = |session| sessions.set(SERVER_ID, &session, &|| true).unwrap();
    set(grant("grant-1", "access-1"));
    {
        let manager = open();
        assert!(!turn(&manager).is_empty());
        wait_for("the catalog", || on_disk(dir.path()).contains("lookup"));
    }
    assert!(!on_disk(dir.path()).contains("access-1"));
    set(grant("grant-1", "access-2"));
    assert!(shown(), "a token refresh keeps the grant");
    set(grant("grant-2", "access-3"));
    assert!(!shown(), "another authorization");
    set(McpOAuthSession::default());
    assert!(!shown(), "signed out");
}
