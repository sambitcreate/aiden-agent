//! What an unattended check gets from `McpManager`: every server it names, live, or nothing
//! (`collectMcpAgentTools(servers, { strict: true })`), and the open connections tasks listen to.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::CancelSignal;
use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::scheduled_checks::ScheduledCheck;
use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_mcp::fetch_policy::{FetchResponse, FetchSend, McpFetch};
use aiden_mcp::rpc::{McpError, McpFuture};
use aiden_mcp::server::McpServer;
use aiden_mcp::status_events::McpLiveState;
use aiden_schedule::codemode::{ScheduledCodemodeOutcome, create_scheduled_codemode_binding};
use serde_json::json;

use crate::tool_catalogs::{Service, listed_before, session, tool};
use crate::{FakeService, SERVER_ID, ids, names, server};

fn manager_of(fake: &Arc<FakeService>, servers: Vec<McpServer>) -> (Arc<McpManager>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(McpManager::new(
        Arc::new(move || servers.clone()),
        dir.path().join("mcp-stdio-approvals.json"),
        EnvSnapshot::default(),
        Arc::new(SystemClock::default()),
    ));
    manager.install_http_fetch(Arc::clone(fake) as _);
    (manager, dir)
}

#[test]
fn a_check_gets_every_server_it_names_or_no_tools_at_all() {
    let fake = FakeService::new();
    let missing = McpServer { id: "gone".into(), name: "Gone".into(), url: Some("not a url".into()), ..server() };
    let kept =
        McpServer { id: "kept".into(), name: "Kept".into(), allowed_workspace_ids: vec!["ws-1".into()], ..server() };
    let shared =
        McpServer { id: "shared".into(), name: "Shared".into(), auth_provider: Some("openai".into()), ..server() };
    let (mcp, _dir) = manager_of(&fake, vec![server(), missing, kept, shared]);
    let tools = |scope: &[&str], workspace: Option<&str>| {
        mcp.strict_tools(Some(&ids(scope)), workspace, None).map(|found| found.tools)
    };
    assert_eq!(names(&tools(&[SERVER_ID], None).unwrap()), ["remote__lookup"]);
    assert!(tools(&[SERVER_ID, "gone"], None).is_err(), "one server that can't answer leaves the check without tools");
    let failed = mcp.status_registry().get("gone").expect("a status");
    assert_eq!(failed.state, Some(McpLiveState::Failed), "the failure shows in Settings: {failed:?}");
    assert!(tools(&["unknown"], None).is_err());
    assert_eq!(names(&tools(&["kept"], Some("ws-1")).unwrap()), ["kept__lookup"]);
    assert!(tools(&["kept"], None).is_err(), "kept for a workspace");
    let refused = tools(&["shared"], None).err().unwrap();
    assert_eq!(refused, "Provider-authenticated MCP servers need a workspace chat you have open in Aiden Agent.");
}

/// A service that refuses every request while it is down.
struct Outage {
    down: AtomicBool,
    service: Arc<FakeService>,
}

impl McpFetch for Outage {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        if self.down.load(Ordering::SeqCst) {
            return Box::pin(async { Err(McpError::io("connection refused")) });
        }
        self.service.fetch(request)
    }
}

/// `strict` in `discoverMcpServer` (mcp.ts:1723): work that was given exact connectors names the one
/// that is away, and tries it at once when asked again, while ordinary chats leave it alone for a
/// while after a failure.
#[test]
fn exact_connectors_are_named_when_away_and_never_wait_out_an_earlier_failure() {
    let fake = FakeService::new();
    let outage = Arc::new(Outage { down: AtomicBool::new(true), service: Arc::clone(&fake) });
    let (mcp, _dir) = manager_of(&fake, vec![server()]);
    mcp.install_http_fetch(Arc::clone(&outage) as _);
    let strict = || mcp.strict_tools(Some(&ids(&[SERVER_ID])), None, None);

    let refused = strict().map(drop).expect_err("the connector is away");
    assert!(refused.starts_with("MCP server \"Remote\" is unavailable: "), "{refused}");
    outage.down.store(false, Ordering::SeqCst);
    let chat = mcp.turn_tools(None, None, false);
    assert!(chat.tools.is_empty(), "a chat waits out the failure that was just remembered");
    assert_eq!(chat.unavailable.len(), 1);
    assert_eq!(fake.initializes(), 0);

    let found = strict().expect("the connector is back");
    assert_eq!(names(&found.tools), ["remote__lookup"]);
    let facts: Vec<_> = found.metadata.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(facts, ["remote__lookup"], "each tool comes with what its server says about it");
    assert!(found.metadata[0].descriptor.is_some());
    assert_eq!(mcp.turn_tools(None, None, false).tools.len(), 1, "and chats have it again too");
}

/// rust-only: a connector that connects but can't list its tools is named with its own error, although an
/// earlier listing is kept, and none of the kept tools is used. Main's strict discovery passes the kept
/// ones over too (mcp.ts:1723)
#[test]
fn a_failed_listing_is_named_with_its_own_error_although_an_earlier_one_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(&tool("lookup", ""));
    listed_before(&service, vec![server()], dir.path());
    let mcp = session(&service, vec![server()], dir.path());
    service.refuse(Some("tools/list"));
    for _ in 0..2 {
        let refused = mcp.strict_tools(Some(&ids(&[SERVER_ID])), None, None).map(drop).expect_err("no list came");
        assert_eq!(refused, "MCP server \"Remote\" is unavailable: server unreachable");
    }
    assert_eq!(names(&mcp.turn_tools(None, None, false).tools)[0], "remote__lookup", "a chat still gets the kept one");
    service.refuse(None);
    assert!(mcp.strict_tools(Some(&ids(&[SERVER_ID])), None, None).is_ok());
}

/// A service that takes requests and answers none until `answers` is set.
struct Silent {
    answers: tokio::sync::watch::Sender<bool>,
    /// Requests that somebody still waits for.
    open: Arc<AtomicUsize>,
    service: Arc<FakeService>,
}

struct Open(Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl McpFetch for Silent {
    fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
        self.open.fetch_add(1, Ordering::SeqCst);
        let open = Open(Arc::clone(&self.open));
        Box::pin(async move {
            let _open = open;
            self.answers.subscribe().wait_for(|answers| *answers).await.ok();
            self.service.fetch(request).await
        })
    }
}

fn silent_manager() -> (Arc<McpManager>, Arc<Silent>, tempfile::TempDir) {
    let service = FakeService::new();
    let (mcp, dir) = manager_of(&service, vec![server()]);
    let answers = tokio::sync::watch::channel(false).0;
    let silent = Arc::new(Silent { answers, open: Arc::default(), service });
    mcp.install_http_fetch(Arc::clone(&silent) as _);
    (mcp, silent, dir)
}

/// Long before a connector's own 10 s are over.
const SOON: Duration = Duration::from_secs(5);

fn soon(what: &str, met: impl Fn() -> bool) {
    let clock = SystemClock::new();
    while !met() {
        assert!(clock.monotonic() < SOON, "{what}");
        std::thread::park_timeout(Duration::from_millis(5));
    }
}

/// DECISIONS 193 (main passes no signal, bot-tool-sources-main.ts:460): a Stop ends the wait for a
/// connector that never answers, and the attempt to reach it.
#[test]
fn a_stop_ends_the_wait_for_a_silent_connector_and_the_attempt_itself() {
    let (mcp, silent, _dir) = silent_manager();
    let stop = CancelSignal::new();
    let clock = SystemClock::new();
    let refused = std::thread::scope(|scope| {
        let turn = scope.spawn(|| mcp.strict_tools(Some(&ids(&[SERVER_ID])), None, Some(&stop)).map(drop));
        soon("the connector is asked", || silent.open.load(Ordering::SeqCst) == 1);
        stop.cancel();
        turn.join().unwrap().expect_err("stopped")
    });
    assert!(clock.monotonic() < SOON, "{refused}");
    assert_eq!(refused, "This operation was aborted");
    soon("nothing goes on asking the connector", || silent.open.load(Ordering::SeqCst) == 0);
    let state = mcp.status_registry().get(SERVER_ID).and_then(|status| status.state);
    assert_ne!(state, Some(McpLiveState::Failed), "a Stop is no failure of the connector");
    assert_ne!(state, Some(McpLiveState::Connecting));

    silent.answers.send_replace(true);
    let found = mcp.strict_tools(Some(&ids(&[SERVER_ID])), None, None).expect("the next turn connects anew");
    assert_eq!(names(&found.tools), ["remote__lookup"]);
}

/// A look at what a server offers that nobody waits for any more (a Bot's catalog gave up on it).
#[test]
fn a_catalog_look_that_was_given_up_leaves_no_attempt_behind() {
    let (mcp, silent, _dir) = silent_manager();
    let given_up = std::sync::atomic::AtomicBool::new(false);
    let refused = std::thread::scope(|scope| {
        let look =
            scope.spawn(|| mcp.inspect_tools_for_bot_catalog(SERVER_ID, &|| given_up.load(Ordering::SeqCst)).map(drop));
        soon("the connector is asked", || silent.open.load(Ordering::SeqCst) == 1);
        given_up.store(true, Ordering::SeqCst);
        look.join().unwrap().expect_err("given up")
    });
    assert_eq!(refused.message(), "This operation was aborted");
    soon("nothing goes on asking the connector", || silent.open.load(Ordering::SeqCst) == 0);
    let state = mcp.status_registry().get(SERVER_ID).and_then(|status| status.state);
    assert_ne!(state, Some(McpLiveState::Failed), "giving up is no failure of the connector");
}

/// The same for work that is dropped instead of signalled (a schedule, a check, a Bot's turn).
#[tokio::test]
async fn work_that_no_longer_waits_leaves_no_attempt_behind() {
    let (mcp, silent, _dir) = silent_manager();
    let asked = async {
        while silent.open.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let scope = ids(&[SERVER_ID]);
    tokio::select! {
        found = mcp.strict_tools_or_drop(Some(&scope), None) => panic!("{:?}", found.map(drop)),
        () = asked => {}
    }
    let ended = async {
        while silent.open.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(SOON, ended).await.expect("nothing goes on asking the connector");
}

/// A Stop leaves the attempt that others wait for: the one a save in Settings started, or another
/// turn's.
#[test]
fn a_stop_leaves_the_attempt_that_somebody_else_waits_for() {
    let (mcp, silent, _dir) = silent_manager();
    mcp.prewarm(Some(SERVER_ID));
    soon("the connector is asked", || silent.open.load(Ordering::SeqCst) == 1);
    let stop = CancelSignal::new();
    std::thread::scope(|scope| {
        let turn = scope.spawn(|| mcp.strict_tools(Some(&ids(&[SERVER_ID])), None, Some(&stop)).map(drop));
        stop.cancel();
        turn.join().unwrap().expect_err("stopped");
    });
    silent.answers.send_replace(true);
    soon("the connector connects for the one who saved it", || mcp.has_existing_connector(SERVER_ID));
    assert_eq!(silent.service.initializes(), 1, "in the attempt it had");
}

/// `selectedMcpServers`: a server that is off or gone is refused with its own reason and never started.
#[test]
fn an_exact_connector_that_was_turned_off_is_refused_without_starting_it() {
    let fake = FakeService::new();
    let off = McpServer { enabled: false, ..server() };
    let hidden = McpServer {
        id: "hidden".into(),
        name: "Hidden".into(),
        exposure: aiden_mcp::exposure::McpExposure::Hidden,
        ..server()
    };
    let (mcp, _dir) = manager_of(&fake, vec![off, hidden]);
    let refused = |id: &str| mcp.strict_tools(Some(&ids(&[id])), None, None).map(drop).expect_err("refused");
    assert_eq!(refused(SERVER_ID), "MCP server \"Remote\" is disabled.");
    assert_eq!(
        refused("hidden"),
        "MCP server \"Hidden\" is off for the model. Turn it on in Settings → Skills & Connectors → Connectors or edit this task."
    );
    assert_eq!(refused("gone"), "The approved MCP server \"gone\" no longer exists.");
    assert_eq!(fake.contacts(), 0);
}

#[test]
fn a_task_hears_of_a_new_connection_and_can_keep_it_open() {
    let fake = FakeService::new();
    let (mcp, _dir) = manager_of(&fake, vec![server()]);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&heard);
    let stop = mcp.on_connected(Arc::new(move |id: &str| log.lock().unwrap().push(id.to_owned())));
    assert!(mcp.retain_existing_connector(SERVER_ID).is_none(), "nothing is connected, and asking connects nothing");
    assert_eq!(fake.initializes(), 0);
    mcp.turn_tools(None, None, false);
    assert_eq!(*heard.lock().unwrap(), [SERVER_ID]);
    let release = mcp.retain_existing_connector(SERVER_ID).expect("connected");
    release();
    stop();
    mcp.disconnect(SERVER_ID);
    mcp.turn_tools(None, None, false);
    assert_eq!(heard.lock().unwrap().len(), 1, "no longer listening");
}

/// `runScheduledCodemodeCheck` over real tools: the code runs in QuickJS, gets each call's whole
/// result, and a tool no check may have is not there for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_runs_its_code_with_the_tools_it_was_given() {
    use aiden_agent_core::SpecTool;
    use aiden_tools::seam::{ToolResult, ToolSpec};
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let read = ToolSpec::new(
        "read_file",
        Arc::new(move |call, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(ToolResult::text(format!("read {}", aiden_json::to_string(&call.arguments))))
        }),
    );
    let schedule = ToolSpec::new("schedule_task", Arc::new(|_, _| Ok(ToolResult::text("scheduled"))));
    let tools =
        vec![Arc::new(SpecTool(read)) as Arc<dyn aiden_agent_core::AgentTool>, Arc::new(SpecTool(schedule)) as _];
    let check = |code: &str| ScheduledCheck {
        code: code.to_owned(),
        binding: create_scheduled_codemode_binding(code, 1).ok(),
        state: Some(json!({ "n": 1 })),
        runs: 4,
        ..ScheduledCheck::default()
    };
    let code = "const r = await tools.read_file({ path: 'a' }); return { state: { n: state.n + runs }, wake: { prompt: r.content[0].text } };";
    let ScheduledCodemodeOutcome::Ok { woke, state, wake_prompt, .. } = check(code).run(tools.clone()).await else {
        panic!("the check runs")
    };
    assert_eq!((woke, state, calls.load(Ordering::SeqCst)), (true, Some(json!({ "n": 5 })), 1));
    assert_eq!(wake_prompt.as_deref(), Some(r#"read {"path":"a"}"#));

    let unapproved =
        ScheduledCheck { binding: create_scheduled_codemode_binding("return null;", 1).ok(), ..check(code) };
    let outcome = unapproved.run(tools.clone()).await;
    assert!(matches!(outcome, ScheduledCodemodeOutcome::Err { unavailable: false, .. }), "{outcome:?}");
    let missing = check("return await tools.write_file({});").run(tools).await;
    assert!(matches!(missing, ScheduledCodemodeOutcome::Err { .. }), "{missing:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
