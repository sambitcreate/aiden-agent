//! What a connection that fails, is refused to the model, or is still closing does to the rest of the
//! session: Settings' live status, the next connection, and quit.

use std::path::{Path, PathBuf};

use aiden_mcp::resources::mcp_resource_tool_name;

use super::tool_catalogs::{Service, call, listed_before, on_disk, session, state, tool, turn, wait_for};
use super::*;

/// `recordFailure` (main/services/mcp.ts:1079): a failed background discovery is shown in Settings,
/// whichever step failed, and is not tried again at once.
#[test]
fn a_failed_prewarm_shows_the_server_as_failed() {
    for step in ["initialize", "tools/list"] {
        let dir = tempfile::tempdir().unwrap();
        let service = Service::new(&tool("lookup", ""));
        service.refuse(Some(step));
        let manager = session(&service, vec![server()], dir.path());
        manager.prewarm(None);
        wait_for("the failure", || state(&manager) == Some(McpLiveState::Failed));
        let status = manager.status_registry().get(SERVER_ID).unwrap();
        assert!(status.error.as_deref().is_some_and(|error| error.contains("unreachable")), "{step}: {status:?}");

        service.refuse(None);
        let attempts = service.count("initialize");
        manager.prewarm(None);
        assert!(turn(&manager).is_empty(), "{step}: a turn does not wait on a server that just failed");
        assert_eq!(service.count("initialize"), attempts, "{step}");

        // Saving or resetting the server tries it again.
        manager.disconnect(SERVER_ID);
        manager.prewarm(None);
        wait_for("the retry", || state(&manager) == Some(McpLiveState::Connected));
    }
}

/// A turn that misses a server leaves the same failure in Settings.
#[test]
fn a_turn_whose_listing_fails_shows_the_server_as_failed() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    service.refuse(Some("tools/list"));
    let manager = session(&service, vec![server()], dir.path());
    assert!(turn(&manager).is_empty());
    assert_eq!(state(&manager), Some(McpLiveState::Failed));
}

/// `mcpAppToolVisibleToModel` (main/services/mcp.ts:1542, `mcp-manager-catalog.test.ts:567`).
#[test]
fn an_app_only_tool_is_never_offered_live_or_from_the_kept_listing() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&format!(
        "{},{}",
        tool("show_widget", r#","_meta":{"ui":{"visibility":["model","app"]}}"#),
        tool("internal_refresh", r#","_meta":{"ui":{"visibility":["app"]}}"#)
    ));
    let resources = mcp_resource_tool_name(&server());
    let expected = ["remote__show_widget", resources.as_str()];
    {
        let live = session(&service, vec![server()], dir.path());
        assert_eq!(names(&turn(&live)), expected);
        wait_for("the catalog", || on_disk(dir.path()).contains("internal_refresh"));
    }
    service.refuse(Some("initialize"));
    let kept = session(&service, vec![server()], dir.path());
    assert_eq!(names(&turn(&kept)), expected);
}

/// A tool call waits out nobody's back-off, but its own failure does not start one either.
#[test]
fn a_failed_call_does_not_hold_back_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    listed_before(&service, vec![server()], dir.path());
    service.refuse(Some("initialize"));
    let manager = session(&service, vec![server()], dir.path());
    let offered = turn(&manager);
    assert!(call(&offered[0]).unwrap_err().contains("unreachable"));
    service.refuse(None);
    assert!(call(&offered[0]).unwrap().contains("found it"));
}

/// A local server that answers `initialize` and `tools/list`, logs each start and its stop, and
/// ignores its closed stdin. `on_term` is what it does when asked to stop.
struct Stubborn {
    dir: tempfile::TempDir,
    server: McpServer,
}

impl Stubborn {
    fn new(on_term: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            r#"LOG='{log}'
trap '{on_term}' TERM
echo $$ >> "$LOG"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"local","version":"1"}}}}}}\n' "$id";;
    *'"tools/list"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{tool}]}}}}\n' "$id";;
  esac
done
while [ -e "$0" ]; do sleep 0.05; done
"#,
            log = Self::log_in(dir.path()).display(),
            tool = tool("local_tool", ""),
        );
        let path = dir.path().join("server.sh");
        std::fs::write(&path, script).unwrap();
        let server = McpServer {
            transport: McpTransport::Stdio,
            url: None,
            command: Some("/bin/sh".to_owned()),
            args: vec![path.display().to_string()],
            ..super::server()
        };
        Self { dir, server }
    }

    fn log_in(dir: &Path) -> PathBuf {
        dir.join("log")
    }

    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(Self::log_in(self.dir.path())).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn connected(&self) -> Arc<McpManager> {
        let manager = session(&Service::new(""), vec![self.server.clone()], self.dir.path());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(manager.approvals().approve(&self.server)).unwrap();
        assert_eq!(names(&turn(&manager)), ["remote__local_tool"]);
        manager
    }
}

fn running(pid: &str) -> bool {
    let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let stat = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    !stat.is_empty() && !stat.starts_with('Z')
}

/// Save, Reset and sign-in all disconnect from the window's thread, and a local server may take
/// seconds to stop (`disconnecting` in main/services/mcp.ts).
#[test]
fn a_disconnect_never_waits_for_a_local_server_to_stop_but_the_next_connection_does() {
    let stubborn = Stubborn::new("sleep 0.5; echo stopped >> \"$LOG\"; exit 0");
    let manager = stubborn.connected();

    let started = tokio::time::Instant::now();
    manager.reconnect_all();
    assert!(started.elapsed() < Duration::from_millis(400), "Reset took {:?}", started.elapsed());
    assert_eq!(stubborn.log().len(), 1, "it is still stopping");
    assert!(!manager.has_existing_connector(SERVER_ID), "but nothing uses it any more");

    assert_eq!(names(&turn(&manager)), ["remote__local_tool"]);
    let log = stubborn.log();
    assert_eq!(log.len(), 3, "{log:?}");
    assert_eq!(log[1], "stopped", "the replacement starts once the old process has stopped: {log:?}");
}

/// `closeAllWithin(2_000)` (main/index.ts:1328): quit has a budget, and leaves nothing running.
#[test]
fn quit_does_not_wait_past_its_budget_for_a_server_that_ignores_every_request_to_stop() {
    let stubborn = Stubborn::new("");
    let manager = stubborn.connected();
    let pid = stubborn.log()[0].clone();
    assert!(running(&pid));
    let started = tokio::time::Instant::now();
    assert!(!manager.shutdown_within(Duration::from_millis(800)), "it did not stop in time");
    assert!(started.elapsed() < Duration::from_millis(1_600), "quit took {:?}", started.elapsed());
    wait_for("the kill", || !running(&pid));

    let nothing = session(&Service::new(""), Vec::new(), stubborn.dir.path());
    assert!(nothing.shutdown_within(Duration::from_millis(800)));
}

/// A server already closing when quit begins is part of the same budget.
#[test]
fn quit_also_ends_a_server_that_was_already_closing() {
    let stubborn = Stubborn::new("");
    let manager = stubborn.connected();
    let pid = stubborn.log()[0].clone();
    manager.disconnect(SERVER_ID);
    assert!(running(&pid));
    assert!(!manager.shutdown_within(Duration::from_millis(300)));
    wait_for("the kill", || !running(&pid));
}

/// Its event stream holds a system thread that nothing can end, as a name lookup does.
struct HoldsAThread {
    service: Arc<Service>,
    held: Mutex<Option<mpsc::Receiver<()>>>,
}

impl McpFetch for HoldsAThread {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        let held = if request.method == "GET" { self.held.lock().unwrap().take() } else { None };
        Box::pin(async move {
            if let Some(held) = held {
                tokio::task::spawn_blocking(move || held.recv()).await.ok();
            }
            self.service.fetch(request).await
        })
    }
}

/// rust-only: whoever drops the last handle to the connections does not wait for the system
#[test]
fn letting_go_of_the_connections_does_not_wait_for_a_thread_the_system_holds() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    let manager = session(&service, vec![server()], dir.path());
    let (release, held) = mpsc::channel();
    let fetch = Arc::new(HoldsAThread { service, held: Mutex::new(Some(held)) });
    manager.install_http_fetch(fetch.clone());
    assert_eq!(turn(&manager).len(), 2, "the tool, and the one that reads resources");
    wait_for("the event stream", || fetch.held.lock().unwrap().is_none());

    let (gone, dropped) = mpsc::channel();
    std::thread::spawn(move || {
        drop(manager);
        gone.send(()).ok();
    });
    let dropped = dropped.recv_timeout(Duration::from_secs(5));
    release.send(()).ok();
    dropped.expect("the connections are gone");
}
