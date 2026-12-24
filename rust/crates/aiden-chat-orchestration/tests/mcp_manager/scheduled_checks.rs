//! What an unattended check gets from `McpManager`: every server it names, live, or nothing
//! (`collectMcpAgentTools(servers, { strict: true })`), and the open connections tasks listen to.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::mcp::McpManager;
use aiden_chat_orchestration::scheduled_checks::ScheduledCheck;
use aiden_core::EnvSnapshot;
use aiden_mcp::server::McpServer;
use aiden_mcp::status_events::McpLiveState;
use aiden_schedule::codemode::{ScheduledCodemodeOutcome, create_scheduled_codemode_binding};
use serde_json::json;

use crate::{FakeService, SERVER_ID, ids, names, server};

fn manager_of(fake: &Arc<FakeService>, servers: Vec<McpServer>) -> (Arc<McpManager>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(McpManager::new(
        Arc::new(move || servers.clone()),
        dir.path().join("mcp-stdio-approvals.json"),
        EnvSnapshot::default(),
        Arc::new(aiden_core::SystemClock::default()),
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
    let tools = |scope: &[&str], workspace: Option<&str>| mcp.strict_tools(Some(&ids(scope)), workspace);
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
